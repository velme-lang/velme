//! Live outbound consent, delivery state and the report for a single run.

use std::fmt::{self, Write as _};
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use velme_builtins::{
    Value,
    effect::{InvocationStep, StopCheck},
    execution::{Error, Failure},
    send,
};
use velme_runtime::{
    FetchCredentials, GoalRun,
    send::{
        Approval, ApprovalUnavailable, Authority, Delivery, DispatchFact, Invocation, LiveSend, SendAnswer,
        SendRefusal, Stop,
    },
};

use crate::{
    preview::{self, PathStep},
    secrets::{
        SendBody, SendDisplay, SendHost,
        transport::{Connector, Deadline, Expired, Network, PreparedSend},
    },
};

pub struct Outbound {
    host: SendHost,
    goal: String,
    credentials: FetchCredentials,
    connector: Box<dyn Connector>,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    state: Mutex<Run>,
}

impl fmt::Debug for Outbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Outbound")
    }
}

struct Run {
    terminal: Result<Option<Box<dyn Terminal>>, SendRefusal>,
    requests: Vec<Request>,
    staged: Vec<Staged>,
    approval: Approval,
    remaining: u64,
    attempts: usize,
    waited: Duration,
    suppress_record: bool,
}

struct Staged {
    path: Vec<InvocationStep>,
    index: usize,
    wire: PreparedSend,
}

#[derive(Serialize)]
pub struct Report {
    requests: Vec<Request>,
    approval: Approval,
}

#[derive(Serialize)]
struct Request {
    invocation: Vec<PathStep>,
    ordinal: u64,
    encounter_index: usize,
    mode: &'static str,
    operation: String,
    #[serde(flatten)]
    destination: SendDisplay,
    request_digest: String,
    state: Delivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt_index: Option<usize>,
    authority: Option<Authority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<SendRefusal>,
    #[serde(skip)]
    unattended_charge: bool,
    #[serde(skip)]
    staged_index: Option<usize>,
}

fn delivery_text(state: Delivery) -> &'static str {
    match state {
        Delivery::Acknowledged => "acknowledged",
        Delivery::Rejected => "rejected",
        Delivery::Unknown => "delivery uncertain",
        Delivery::NotSent => "not sent",
    }
}

fn authority_text(authority: Authority) -> &'static str {
    match authority {
        Authority::Unattended => "unattended",
        Authority::Confirmed => "confirmed",
    }
}

pub(crate) type TerminalOpen = io::Result<Option<std::fs::File>>;

impl Outbound {
    pub fn new(host: SendHost, terminal: TerminalOpen, goal: String) -> Self {
        let credentials = host.credentials();
        let goal = credentials.redact(&goal).into_owned();
        let remaining = host.limit("send_unattended_max_ops").min(host.limit("send_max_ops"));
        Self {
            host,
            goal,
            credentials,
            connector: Box::new(Network),
            clock: Box::new(Instant::now),
            state: Mutex::new(Run {
                terminal: terminal
                    .map(|file| file.map(|file| Box::new(file) as Box<dyn Terminal>))
                    .map_err(|_| SendRefusal::Failed),
                requests: Vec::new(),
                staged: Vec::new(),
                approval: Approval::NotReached,
                remaining,
                attempts: 0,
                waited: Duration::ZERO,
                suppress_record: false,
            }),
        }
    }

    pub fn report(&self) -> Report {
        let mut run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Report {
            requests: std::mem::take(&mut run.requests),
            approval: run.approval,
        }
    }

    fn immediate(
        &self,
        run: &mut Run,
        index: usize,
        wire: &PreparedSend,
        shown: &str,
        gate_closed: bool,
        stop: Stop<'_>,
    ) -> Result<Value, Failure> {
        let stopped = stop.check;
        let request = run.requests.get_mut(index).ok_or(velme_builtins::Error::Internal)?;
        if gate_closed {
            request.reason = Some(SendRefusal::GateClosed);
            return Err(refused(SendRefusal::GateClosed).into());
        }
        if stopped() {
            return Err(Error::Interrupted.into());
        }
        let display = wire.display();
        let authority = if self.host.is_unattended(&display.label, display.method) {
            if run.remaining == 0 {
                request.reason = Some(SendRefusal::UnattendedCap);
                return Err(refused(SendRefusal::UnattendedCap).into());
            }
            run.remaining -= 1;
            request.unattended_charge = true;
            Authority::Unattended
        } else {
            let answer = terminal_consent(&mut run.terminal, shown, true, stopped);
            if stopped() {
                return Err(Error::Interrupted.into());
            }
            match answer {
                Ok(()) => Authority::Confirmed,
                Err(reason) => {
                    request.reason = Some(reason);
                    return Err(consent_error(reason).into());
                }
            }
        };
        request.authority = Some(authority);
        self.attempt(run, index, wire, true, stop)
    }

    fn attempt(
        &self,
        run: &mut Run,
        index: usize,
        wire: &PreparedSend,
        immediate: bool,
        stop: Stop<'_>,
    ) -> Result<Value, Failure> {
        let started = (self.clock)();
        let max_wait = self.host.limit("send_max_wait");
        let deadline = Deadline::new(
            started,
            Duration::from_millis(self.host.limit("send_timeout")),
            Duration::from_millis(max_wait).saturating_sub(run.waited),
            stop.check,
        )
        .with_watchdog(stop.deadline)
        .with_clock(self.clock.as_ref());
        let cap = self.host.limit("send_max_response_bytes") as usize;
        let attempt = wire.attempt(immediate, cap, &self.credentials, &deadline, self.connector.as_ref());
        let expired = deadline.expired();
        if attempt.started {
            run.waited += deadline.elapsed();
        }
        let request = run.requests.get_mut(index).ok_or(velme_builtins::Error::Internal)?;
        if attempt.started {
            request.attempt_index = Some(run.attempts);
            run.attempts += 1;
        }
        if attempt.may_have_sent {
            request.state = Delivery::Unknown;
        }
        let failure = |reason| Error::effect_failed("send to", &request.destination.label, reason, None);
        match expired {
            Some(Expired::Watchdog) => return Err(Error::Interrupted.into()),
            Some(Expired::Wait) => return Err(Error::SendWaitExceeded { limit_ms: max_wait }.into()),
            Some(Expired::Attempt) => return Err(failure("the attempt reached send_timeout").into()),
            None => {}
        }
        let response = attempt.answer?;
        let status = response.status;
        request.status = Some(status);
        let success = (200..300).contains(&status);
        request.state = if success {
            Delivery::Acknowledged
        } else {
            Delivery::Rejected
        };
        if immediate {
            Ok(response.value())
        } else if success {
            Ok(Value::Boolean(true))
        } else {
            Err(failure("the service returned a non-2xx status").into())
        }
    }
}

impl LiveSend for Outbound {
    fn body_limit(&self) -> u64 {
        self.host.limit("send_max_bytes")
    }

    fn operation_limit(&self) -> u64 {
        self.host.limit("send_max_ops")
    }

    fn perform(&self, call: Invocation<'_>, stop: Stop<'_>) -> SendAnswer {
        let prepared = (|| {
            let (label, method, route, body) = preview::decode_send(call.operation, call.args)?;
            let wire = self.host.prepare(label, method, route, body)?;
            Ok::<_, Failure>((wire, (label, method, route, body)))
        })();
        let mut run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (wire, body, event) = match prepared.and_then(|(wire, (label, method, route, body))| {
            let event = velme_runtime::send::request_event(
                call.operation,
                (label, method, route, body.map(SendBody::as_str)),
                &wire.display().substitutions,
                run.requests.len(),
            )?;
            Ok((wire, body, event))
        }) {
            Ok(prepared) => prepared,
            Err(error) => {
                if matches!(&error.error, Error::EffectOutOfScope(f) if f.reason == crate::secrets::transport::SENSITIVE_OPERANDS)
                {
                    run.suppress_record = true;
                }
                return SendAnswer {
                    result: Err(error),
                    prepared: None,
                    refusal: None,
                };
            }
        };
        let index = event.encounter_index;
        let immediate = call.operation == send::REQUEST;
        let request = Request {
            invocation: preview::invocation(call.path, &self.credentials),
            ordinal: call.ordinal,
            encounter_index: index,
            mode: event.mode,
            operation: call.operation.to_owned(),
            destination: wire.display().clone(),
            request_digest: event.request_digest.clone(),
            state: Delivery::NotSent,
            status: None,
            attempt_index: None,
            authority: None,
            reason: None,
            unattended_charge: false,
            staged_index: None,
        };
        let shown = if immediate && !call.gate_closed {
            consent_description(&request, body, &self.goal)
        } else {
            String::new()
        };
        run.requests.push(request);
        let result = if immediate {
            self.immediate(&mut run, index, &wire, &shown, call.gate_closed, stop)
        } else {
            run.staged.push(Staged {
                path: call.path.to_vec(),
                index,
                wire,
            });
            Ok(Value::Boolean(true))
        };
        let refusal = run.requests.get(index).and_then(|request| request.reason);
        SendAnswer {
            result,
            prepared: Some(event),
            refusal,
        }
    }

    fn admit(&self, evaluated: &GoalRun, stopped: &StopCheck<'_>) -> Result<bool, Failure> {
        let mut run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if stopped() {
            run.approval = Approval::Unavailable {
                reason: ApprovalUnavailable::Watchdog,
            };
            return Err(Error::Interrupted.into());
        }
        if run.staged.is_empty() {
            run.approval = Approval::NotNeeded;
            return Ok(false);
        }
        let paths = velme_runtime::send::invocation_order(evaluated);
        let mut batch = std::mem::take(&mut run.staged);
        batch.sort_by_key(|item| {
            (
                paths.iter().position(|path| *path == item.path).unwrap_or(usize::MAX),
                run.requests.get(item.index).map_or(u64::MAX, |request| request.ordinal),
            )
        });
        let unattended = batch.iter().all(|item| {
            let display = item.wire.display();
            self.host.is_unattended(&display.label, display.method)
        });
        let shown = if run.terminal.as_ref().is_ok_and(Option::is_some) {
            let mut shown = format!(
                "Staged outbound requests (local files staged: {})\n",
                if evaluated.had_staged_files { "yes" } else { "no" },
            );
            for item in &batch {
                let request = run.requests.get(item.index).ok_or(velme_builtins::Error::Internal)?;
                shown.push_str(&consent_description(request, item.wire.body(), &self.goal));
            }
            shown
        } else {
            String::new()
        };
        let consent = terminal_consent(&mut run.terminal, &shown, !unattended, stopped);
        let admission = match consent {
            _ if stopped() => Err(SendRefusal::Watchdog),
            Err(reason) => Err(reason),
            Ok(()) if unattended && batch.len() as u64 > run.remaining => Err(SendRefusal::UnattendedCap),
            Ok(()) if unattended => {
                run.remaining -= batch.len() as u64;
                Ok(Authority::Unattended)
            }
            Ok(()) => Ok(Authority::Confirmed),
        };
        for (staged_index, item) in batch.iter().enumerate() {
            let request = run
                .requests
                .get_mut(item.index)
                .ok_or(velme_builtins::Error::Internal)?;
            request.staged_index = Some(staged_index);
            match admission {
                Ok(authority) => {
                    request.authority = Some(authority);
                    request.unattended_charge = matches!(authority, Authority::Unattended);
                }
                Err(reason) => request.reason = Some(reason),
            }
        }
        run.staged = batch;
        run.approval = match admission {
            Ok(Authority::Confirmed) => Approval::Confirmed,
            Ok(Authority::Unattended) => Approval::Unattended,
            Err(SendRefusal::Declined) => Approval::Declined,
            Err(reason) => Approval::Unavailable {
                reason: match reason {
                    SendRefusal::Unavailable => ApprovalUnavailable::Unavailable,
                    SendRefusal::Failed => ApprovalUnavailable::Failed,
                    SendRefusal::UnattendedCap => ApprovalUnavailable::UnattendedCap,
                    SendRefusal::Watchdog => ApprovalUnavailable::Watchdog,
                    SendRefusal::Declined | SendRefusal::GateClosed => {
                        return Err(velme_builtins::Error::Internal.into());
                    }
                },
            },
        };
        admission.map(|_| true).map_err(|reason| consent_error(reason).into())
    }

    fn dispatch(&self, stop: Stop<'_>) -> Result<(), Failure> {
        let mut run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for item in std::mem::take(&mut run.staged) {
            self.attempt(&mut run, item.index, &item.wire, false, stop)?;
        }
        Ok(())
    }

    fn suppress_record(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).suppress_record
    }

    fn dispatch_facts(&self) -> (Approval, Vec<DispatchFact>) {
        let run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let facts = run
            .requests
            .iter()
            .map(|request| DispatchFact {
                encounter_index: request.encounter_index,
                attempt_index: request.attempt_index,
                unattended_charge: request.unattended_charge,
                state: request.state,
                status: request.status,
                authority: request.authority,
                reason: request.reason,
                staged_index: request.staged_index,
            })
            .collect();
        (run.approval, facts)
    }
}

fn refused(reason: SendRefusal) -> Error {
    Error::SendRefused {
        reason: reason.as_str(),
    }
}

fn consent_error(reason: SendRefusal) -> Error {
    if reason == SendRefusal::Watchdog {
        Error::Interrupted
    } else {
        refused(reason)
    }
}

trait Terminal: Send {
    fn available(&self) -> bool {
        true
    }

    fn show(&mut self, text: &str, deadline: &Deadline<'_>) -> io::Result<()>;
    fn discard(&mut self) -> io::Result<()>;
    fn byte(&mut self, deadline: &Deadline<'_>) -> io::Result<Option<u8>>;
}

fn terminal_consent(
    terminal: &mut Result<Option<Box<dyn Terminal>>, SendRefusal>,
    description: &str,
    prompt: bool,
    stopped: &StopCheck<'_>,
) -> Result<(), SendRefusal> {
    let terminal = terminal.as_mut().map_err(|reason| *reason)?;
    consent(terminal.as_deref_mut(), description, prompt, stopped)
}

fn consent(
    terminal: Option<&mut (dyn Terminal + 'static)>,
    shown: &str,
    prompt: bool,
    stopped: &StopCheck<'_>,
) -> Result<(), SendRefusal> {
    if stopped() {
        return Err(SendRefusal::Watchdog);
    }
    let Some(terminal) = terminal else {
        return if prompt { Err(SendRefusal::Unavailable) } else { Ok(()) };
    };
    if !terminal.available() {
        return Err(SendRefusal::Unavailable);
    }
    let timeout = Duration::from_secs(60);
    let deadline = Deadline::new(Instant::now(), timeout, timeout, stopped);
    let result = (|| {
        terminal.show(shown, &deadline).map_err(|_| SendRefusal::Failed)?;
        if !prompt {
            return Ok(());
        }
        terminal
            .show("Send these requests? Type y or yes.\n", &deadline)
            .map_err(|_| SendRefusal::Failed)?;
        terminal.discard().map_err(|_| SendRefusal::Failed)?;
        let mut line = Vec::with_capacity(8);
        for _ in 0..8 {
            deadline.remaining().map_err(|_| SendRefusal::Failed)?;
            let byte = terminal
                .byte(&deadline)
                .map_err(|_| SendRefusal::Failed)?
                .ok_or(SendRefusal::Declined)?;
            if byte == b'\n' {
                return match line.as_slice() {
                    b"y" | b"yes" => Ok(()),
                    _ => Err(SendRefusal::Declined),
                };
            }
            line.push(byte);
        }
        Err(SendRefusal::Declined)
    })();
    match deadline.expired() {
        Some(Expired::Watchdog) => Err(SendRefusal::Watchdog),
        Some(_) => Err(SendRefusal::Failed),
        None => result,
    }
}

#[cfg(test)]
mod consent_tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct TerminalStub {
        fresh: VecDeque<u8>,
        queued: VecDeque<u8>,
        calls: Vec<&'static str>,
        fail: bool,
        background: bool,
        stop: Option<std::sync::Arc<AtomicBool>>,
    }

    impl Terminal for TerminalStub {
        fn available(&self) -> bool {
            !self.background
        }

        fn show(&mut self, _: &str, _: &Deadline<'_>) -> io::Result<()> {
            self.calls.push("write and flush");
            if self.fail {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(())
            }
        }
        fn discard(&mut self) -> io::Result<()> {
            self.calls.push("discard");
            self.queued.clear();
            Ok(())
        }
        fn byte(&mut self, _: &Deadline<'_>) -> io::Result<Option<u8>> {
            self.calls.push("read");
            if let Some(stop) = &self.stop {
                stop.store(true, Ordering::Relaxed);
            }
            Ok(self.queued.pop_front().or_else(|| self.fresh.pop_front()))
        }
    }

    #[test]
    fn background_consent_refuses_without_touching_terminal_io() {
        let mut terminal = TerminalStub {
            background: true,
            fresh: b"yes\n".to_vec().into(),
            ..TerminalStub::default()
        };
        for prompt in [true, false] {
            let reason = consent(Some(&mut terminal), "request", prompt, &|| false).expect_err("background");
            assert_eq!(reason, SendRefusal::Unavailable);
            assert_eq!(Failure::from(consent_error(reason)).code().as_str(), "VL0805");
            assert!(terminal.calls.is_empty());
        }
    }

    #[test]
    fn consent_flushes_then_discards_and_requires_a_fresh_exact_answer() {
        for (answer, expected) in [
            ("y\n", Ok(())),
            ("yes\n", Ok(())),
            ("", Err(SendRefusal::Declined)),
            ("no\n", Err(SendRefusal::Declined)),
            ("Y\n", Err(SendRefusal::Declined)),
            ("yes     \n", Err(SendRefusal::Declined)),
        ] {
            let mut terminal = TerminalStub {
                fresh: answer.bytes().collect(),
                queued: b"yes\n".iter().copied().collect(),
                ..Default::default()
            };
            assert_eq!(consent(Some(&mut terminal), "batch", true, &|| false), expected);
            assert_eq!(
                terminal.calls.get(..3),
                Some(&["write and flush", "write and flush", "discard"][..])
            );
            assert!(terminal.queued.is_empty());
        }
        let mut terminal = TerminalStub::default();
        assert_eq!(consent(Some(&mut terminal), "opted-in batch", false, &|| false), Ok(()));
        assert_eq!(terminal.calls, ["write and flush"]);
        assert_eq!(consent(None, "opted-in batch", false, &|| false), Ok(()));
        assert_eq!(consent(None, "batch", true, &|| false), Err(SendRefusal::Unavailable));
        terminal.fail = true;
        assert_eq!(
            consent(Some(&mut terminal), "batch", true, &|| false),
            Err(SendRefusal::Failed)
        );
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let mut terminal = TerminalStub {
            fresh: b"y\n".iter().copied().collect(),
            stop: Some(stop.clone()),
            ..Default::default()
        };
        assert_eq!(
            consent(Some(&mut terminal), "batch", true, &|| stop.load(Ordering::Relaxed)),
            Err(SendRefusal::Watchdog)
        );
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::expect_used)]
#[path = "../tests/support/send_fixture.rs"]
mod send_fixture;

#[cfg(all(test, unix))]
#[allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod live_tests {
    use super::*;
    use std::io::{Cursor, Read, Write};
    use std::net::IpAddr;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use serde_json::json;
    use velme_runtime::{Grants, Lock, Options, ProjectConfig, Registry, Store, run_goal};
    use velme_test_support::{goal_id, install, program};

    use crate::approval::{self, SavedApproval};
    use crate::secrets::transport::Wire;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Published {
        file: PathBuf,
        dialed: Arc<Mutex<Vec<u8>>>,
    }

    struct Reply<'a> {
        bytes: Cursor<&'a [u8]>,
        dialed: Arc<Mutex<Vec<u8>>>,
    }
    impl Read for Reply<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.bytes.read(buffer)
        }
    }
    impl Write for Reply<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.dialed.lock().expect("writes").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Wire for Reply<'_> {
        fn may_have_sent(&self) -> bool {
            !self.dialed.lock().expect("writes").is_empty()
        }
    }
    impl Connector for Published {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            assert_eq!(
                std::fs::read_to_string(&self.file).expect("already published"),
                "published"
            );
            Ok(vec![[8, 8, 8, 8].into()])
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            Ok(Box::new(Reply {
                bytes: Cursor::new(b"HTTP/1.1 503\r\nContent-Length: 0\r\n\r\n"),
                dialed: self.dialed.clone(),
            }))
        }
    }

    fn config_text(operations: u64, allowance: u64, binding: &str, limits: &str) -> String {
        format!(
            r#"
[effects]
write = ["out"]
[effects.send]
events = {{ origin = "https://api.example.net", path = "/events/{{id}}", params = {{ id = "uint" }}, methods = ["POST", "DELETE"]{binding} }}
[effects.limits]
send_max_ops = {operations}
send_unattended_max_ops = {allowance}
{limits}
"#
        )
    }

    fn approval_store(root: &Path) -> PathBuf {
        root.with_file_name("user").join("approvals.toml")
    }

    fn save_approval(root: &Path, config: &ProjectConfig, opt_ins: &[&str]) {
        let pairs = opt_ins.iter().map(|pair| (*pair).to_owned()).collect::<Vec<_>>();
        let pairs = approval::select_pairs(&pairs, config).expect("valid opt-ins");
        approval::save(&approval_store(root), root, config, pairs, &Default::default()).expect("save approval");
    }

    fn preflight(root: &Path, config: &ProjectConfig, lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> SendHost {
        let Some(SavedApproval::Send(approval)) =
            approval::approved(&approval_store(root), root, config).expect("read approval")
        else {
            panic!("missing send approval");
        };
        SendHost::preflight(approval, false, None, lookup)
            .expect("preflight")
            .expect("pins")
    }

    fn approved(root: &Path, operations: u64, allowance: u64) -> (SendHost, ProjectConfig) {
        let config =
            ProjectConfig::parse(&config_text(operations, allowance, "", ""), "velme.toml").expect("configuration");
        save_approval(root, &config, &["events:POST", "events:DELETE"]);
        (preflight(root, &config, |_| None), config)
    }

    fn scratch(name: &str) -> Scratch {
        let base = std::env::temp_dir().canonicalize().expect("canonical temp");
        Scratch(base.join(format!("velme-send-{name}-{}", std::process::id())))
    }

    fn failed_immediate_attempt_charges_unattended_allowance_and_total_wait_bars_dns() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct FailingDns(Arc<AtomicUsize>);
        impl Connector for FailingDns {
            fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err("injected DNS failure")
            }

            fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
                panic!("failed DNS must stop before connection");
            }
        }

        let base = std::env::temp_dir().canonicalize().expect("canonical temp");
        let scratch = Scratch(base.join(format!("velme-send-bounds-{}", std::process::id())));
        let root = scratch.0.join("project");
        std::fs::create_dir_all(&root).expect("project directory");
        let (host, _) = approved(&root, 4, 1);
        let queries = Arc::new(AtomicUsize::new(0));
        let mut handler = Outbound::new(host, Ok(None), "Main".into());
        handler.connector = Box::new(FailingDns(queries.clone()));
        let args = ["events", "POST", r#"{"id":1}"#, "{}"].map(Value::text);
        let call = |ordinal| Invocation {
            path: &[],
            ordinal,
            operation: send::REQUEST,
            args: &args,
            gate_closed: false,
        };
        let stop = Stop {
            check: &|| false,
            deadline: None,
        };
        let first = handler.perform(call(0), stop);
        assert_eq!(first.result.expect_err("DNS failed").code().as_str(), "VL0608");
        assert!(first.prepared.is_some());
        let next = handler.perform(call(1), stop);
        assert_eq!(next.result.expect_err("allowance charged").code().as_str(), "VL0805");
        assert!(next.prepared.is_some());
        assert_eq!(queries.load(Ordering::Relaxed), 1);
        let max_wait = handler.host.limit("send_max_wait");
        let run = handler.state.get_mut().expect("run state");
        run.remaining = 1;
        run.waited = Duration::from_millis(max_wait);
        let exhausted = handler.perform(call(2), stop);
        assert_eq!(
            exhausted.result.expect_err("total wait exhausted").code().as_str(),
            "VL0609"
        );
        assert_eq!(queries.load(Ordering::Relaxed), 1);
        let report = handler.report();
        let [attempted, capped, exhausted] = report.requests.as_slice() else {
            panic!("expected three prepared requests");
        };
        assert_eq!(attempted.attempt_index, Some(0));
        assert_eq!(capped.reason, Some(SendRefusal::UnattendedCap));
        assert_eq!(exhausted.attempt_index, None);
    }

    use super::send_fixture::{FILE, install_batch};

    fn load(root: &Path, program: &velme_sema::hir::Program) -> (velme_sema::hir::GoalId, Registry) {
        let goal = goal_id(program, "Main");
        let lock = Lock::read(root).expect("lock").expect("installed");
        let registry = Registry::load(program, goal, FILE, &lock, &Store::new(root)).expect("registry");
        (goal, registry)
    }

    fn staged_batch_admits_wholly_before_publication_and_stops_after_first_dispatch_failure(name: &str) {
        let scratch = scratch(name);
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let (goal, registry) = load(root, &program);
        let mut reference = None;
        for (operations, allowance, jobs) in [(1, 2, 8), (4, 1, 8), (4, 2, 1), (4, 2, 8)] {
            let file = root.join("out/report");
            std::fs::write(&file, "old").expect("original");
            let (host, config) = approved(root, operations, allowance);
            let dialed = Arc::new(Mutex::new(Vec::new()));
            let mut handler = Outbound::new(host, Ok(None), "Main".into());
            handler.connector = Box::new(Published {
                file: file.clone(),
                dialed: dialed.clone(),
            });
            let handler = Arc::new(handler);
            let grants = Arc::new(Grants::new(config.effects, root.clone()));
            let mut options = Options::default().with_jobs(jobs).with_effects(grants, 0, 0);
            options.live_send = Some(handler.clone());
            let result = run_goal(&program, goal, source, &registry, Vec::new(), options);
            let report = handler.report();
            let sent = dialed.lock().expect("writes");
            let code = result.outcome.as_ref().expect_err("refusal or dispatch failure").code();
            if operations == 1 {
                assert_eq!(code.map(|code| code.as_str()), Some("VL0611"));
                assert_eq!(report.approval, Approval::NotReached);
                let [prepared] = report.requests.as_slice() else {
                    panic!("expected one prepared request");
                };
                assert_eq!(prepared.state, Delivery::NotSent);
                assert_eq!(std::fs::read_to_string(file).expect("original kept"), "old");
                assert!(sent.is_empty());
                assert!(result.saved.is_empty());
            } else if allowance == 1 {
                assert_eq!(code.map(|code| code.as_str()), Some("VL0805"));
                assert_eq!(
                    report.approval,
                    Approval::Unavailable {
                        reason: ApprovalUnavailable::UnattendedCap
                    }
                );
                assert!(report.requests.iter().all(|request| request.state == Delivery::NotSent));
                assert_eq!(std::fs::read_to_string(file).expect("original kept"), "old");
                assert!(sent.is_empty());
                assert!(result.saved.is_empty());
            } else {
                assert_eq!(code.map(|code| code.as_str()), Some("VL0608"));
                assert_eq!(report.approval, Approval::Unattended);
                assert_eq!(result.saved, ["out/report"]);
                assert_eq!(
                    result.local_publication,
                    Some(velme_runtime::PublicationState::Committed)
                );
                let [child, root] = report.requests.as_slice() else {
                    panic!("expected two prepared requests");
                };
                assert_eq!(child.state, Delivery::NotSent);
                assert_eq!(root.status, Some(503));
                assert_eq!(root.attempt_index, Some(0));
                assert!(sent.starts_with(b"POST /events/2 HTTP/1.1\r\n"));
                assert!(!sent.windows(9).any(|bytes| bytes == b"/events/1"));
                let shown = report.render("Main", true);
                assert!(shown.contains("rejected") && shown.contains("Check the service before running again."));
                let json = serde_json::to_string(&report).expect("outbound report");
                if let Some(reference) = &reference {
                    assert_eq!(reference, &json);
                } else {
                    reference = Some(json);
                }
            }
        }
    }
    struct NoDial;
    impl Connector for NoDial {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            panic!("no DNS before dispatch");
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            panic!("no socket before dispatch");
        }
    }

    struct ConsentTerminal {
        shown: Arc<Mutex<String>>,
        answer: Cursor<&'static [u8]>,
        original: Option<PathBuf>,
        discarded: bool,
    }
    impl Terminal for ConsentTerminal {
        fn show(&mut self, text: &str, _: &Deadline<'_>) -> io::Result<()> {
            if let Some(file) = &self.original {
                assert_eq!(std::fs::read_to_string(file)?, "old", "consent precedes publication");
            }
            self.shown.lock().expect("terminal output").push_str(text);
            Ok(())
        }
        fn discard(&mut self) -> io::Result<()> {
            self.discarded = true;
            Ok(())
        }
        fn byte(&mut self, _: &Deadline<'_>) -> io::Result<Option<u8>> {
            assert!(
                self.discarded,
                "queued input must be discarded before reading the answer"
            );
            let mut byte = [0];
            Ok((self.answer.read(&mut byte)? == 1).then_some(byte[0]))
        }
    }

    fn attach_terminal(handler: &mut Outbound, answer: &'static [u8], file: Option<PathBuf>) -> Arc<Mutex<String>> {
        let shown = Arc::new(Mutex::new(String::new()));
        handler.state.get_mut().expect("run state").terminal = Ok(Some(Box::new(ConsentTerminal {
            shown: shown.clone(),
            answer: Cursor::new(answer),
            original: file,
            discarded: false,
        })));
        shown
    }

    fn run_code(run: &GoalRun) -> &'static str {
        run.outcome
            .as_ref()
            .expect_err("run failure")
            .code()
            .expect("diagnostic code")
            .as_str()
    }

    fn with_live(mut options: Options, root: &Path, config: &ProjectConfig, handler: Arc<Outbound>) -> Options {
        let grants = Arc::new(Grants::new(config.effects.clone(), root.to_path_buf()));
        options = options.with_effects(grants, 0, 0);
        options.live_send = Some(handler);
        options
    }

    fn gated_delete_after_required_failure() {
        let scratch = scratch("gate");
        let root = &scratch.0.join("project");
        std::fs::create_dir_all(root).expect("project directory");
        for (check, argument, code) in [
            (
                "    check:\n        - result == \"success\"\n",
                "failure".to_owned(),
                "VL0501",
            ),
            ("", "x".repeat(1_100_000), "VL0606"),
        ] {
            let source = format!(
                r#"language: velme/0.5

goal Required(text: Text) -> Text:
    plan: "Return text."
{check}
goal Erase() -> HttpResponse:
    effects send
    plan: "Delete an event."

goal Main(text: Text) -> Boolean:
    effects send
    call:
        checked = Required(text)
        erased = Erase()
    plan: "Return true."
"#
            );
            let program = program(&source);
            let text = json!({"t": "Text"});
            let boolean = json!({"t": "Boolean"});
            let response = json!({"t": "Record", "name": "HttpResponse"});
            let send_types = json!({
                "HttpHeader": {"fields": [["name", text], ["value", text]]},
                "HttpResponse": {"fields": [["status", {"t": "Number"}], ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", text]]}
            });
            let literal = |value: &str| json!({"kind": "literal", "type": text, "value": value});
            for (name, effects, types, inputs, output, body) in [
                (
                    "Required",
                    json!([]),
                    json!({}),
                    json!([["text", text]]),
                    text.clone(),
                    velme_test_support::ir_json::input("text"),
                ),
                (
                    "Erase",
                    json!(["send"]),
                    send_types.clone(),
                    json!([]),
                    response,
                    json!({"kind": "effect", "op": "request",
                        "args": (["events", "DELETE", r#"{"id":1}"#, ""].map(literal))}),
                ),
                (
                    "Main",
                    json!(["send"]),
                    send_types,
                    json!([["text", text]]),
                    boolean.clone(),
                    json!({"kind": "literal", "type": boolean, "value": true}),
                ),
            ] {
                let calls = velme_check::calls(&program, goal_id(&program, name)).expect("calls");
                let version = if name == "Required" { "0.4" } else { "0.5" };
                let ir = json!({"ir_version": "0.4", "builtins_version": version, "goal": name,
                    "effects": effects, "types": types, "domains": {}, "inputs": inputs, "output": output,
                    "calls": calls, "body": body});
                install(root, FILE, &program, &ir.to_string());
            }
            let (goal, registry) = load(root, &program);
            for jobs in [1, 8] {
                let (host, config) = approved(root, 4, 2);
                let mut handler = Outbound::new(host, Ok(None), "Main".into());
                handler.connector = Box::new(NoDial);
                let terminal = attach_terminal(&mut handler, b"", None);
                let handler = Arc::new(handler);
                let mut options = with_live(Options::default().with_jobs(jobs), root, &config, handler.clone());
                options.record_events = true;
                let run = run_goal(
                    &program,
                    goal,
                    &source,
                    &registry,
                    vec![Value::text(&argument)],
                    options,
                );
                assert_eq!(run_code(&run), code);
                let report = handler.report();
                let [request] = report.requests.as_slice() else {
                    panic!("one prepared DELETE");
                };
                assert_eq!(request.destination.method.as_str(), "DELETE");
                assert_eq!(request.state, Delivery::NotSent);
                assert_eq!(request.reason, Some(SendRefusal::GateClosed));
                assert_eq!(request.attempt_index, None);
                assert!(request.authority.is_none());
                assert!(terminal.lock().expect("terminal output").is_empty());
                assert_eq!(handler.state.lock().expect("run state").remaining, 2);
                let record = record_run(&run, &program, &registry, goal, "Main", &config);
                let handler = run_record(&record).expect("decodable record").handler(&program, None);
                let handler = Arc::new(handler);
                let options = handler
                    .options(Options::default().with_jobs(jobs))
                    .expect("replay options");
                let mut replayed = run_goal(
                    &program,
                    goal,
                    &source,
                    &registry,
                    vec![Value::text(&argument)],
                    options,
                );
                handler.finish(&mut replayed).expect("matching replay");
                assert_eq!(run_code(&replayed), code);
                let event = &replayed.record_events[0];
                assert_eq!(event.ordinal, run.record_events[0].ordinal);
                assert!(matches!(
                    event.outcome,
                    Err(velme_runtime::EventFailure::SendRefused(SendRefusal::GateClosed))
                ));
                reject_record(
                    &record,
                    "/historical_send/gate_closure/next_encounter_index",
                    json!(2),
                    "gate closure",
                );
                reject_record(
                    &record,
                    "/historical_send/gate_closure/next_encounter_index",
                    json!(1),
                    "gate closure",
                );
                let mut delivery = record["send_outcomes"][0]["historical_delivery"].clone();
                delivery["attempt_index"] = json!(0);
                reject_record(
                    &record,
                    "/send_outcomes/0/historical_delivery",
                    delivery,
                    "inconsistent delivery",
                );
                let mut moved = record;
                moved["historical_send"]["gate_closure"]["invocation"] = json!(["erased", 0]);
                let handler = Arc::new(
                    run_record(&moved)
                        .expect("decodable closure mutation")
                        .handler(&program, None),
                );
                let mut replayed = run_goal(
                    &program,
                    goal,
                    &source,
                    &registry,
                    vec![Value::text(&argument)],
                    handler
                        .options(Options::default().with_jobs(jobs))
                        .expect("replay options"),
                );
                assert!(
                    handler
                        .finish(&mut replayed)
                        .expect_err("changed gate closure")
                        .message
                        .contains("gate closure")
                );
            }
        }
    }

    #[derive(Debug)]
    struct StopAfterReplacement(PathBuf);
    impl velme_runtime::Clock for StopAfterReplacement {
        fn now(&self) -> Duration {
            if std::fs::read_to_string(&self.0).is_ok_and(|contents| contents == "published") {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            }
        }
    }

    #[test]
    fn ac_run_63_live_gate_and_staged_consent_publication_dispatch_and_rollback() {
        gated_delete_after_required_failure();
        staged_batch_admits_wholly_before_publication_and_stops_after_first_dispatch_failure("gate-batch");

        let scratch = scratch("publication-stop");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, true);
        let (goal, registry) = load(root, &program);
        for jobs in [1, 8] {
            let file = root.join("out/report");
            std::fs::write(&file, "old").expect("original");
            let original = std::fs::File::open(&file).expect("keep original open");
            let (host, config) = approved(root, 4, 3);
            let mut handler = Outbound::new(host, Ok(None), "Main".into());
            handler.connector = Box::new(NoDial);
            let terminal = attach_terminal(&mut handler, b"", Some(file.clone()));
            let handler = Arc::new(handler);
            let mut options = with_live(Options::default().with_jobs(jobs), root, &config, handler.clone());
            options.clock = Arc::new(StopAfterReplacement(file.clone()));
            options.max_wall_clock = Duration::from_millis(1);
            let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
            assert_eq!(run_code(&run), "VL0603");
            assert_eq!(run.local_publication, Some(velme_runtime::PublicationState::RolledBack));
            assert!(run.saved.is_empty());
            assert_eq!(std::fs::read_to_string(&file).expect("rolled back"), "old");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(
                    original.metadata().expect("original inode").ino(),
                    file.metadata().expect("restored inode").ino()
                );
            }
            #[cfg(not(unix))]
            drop(original);
            let shown = terminal.lock().expect("terminal output");
            assert!(shown.contains("local files staged: yes"));
            assert!(shown.find("Path /events/2").expect("root") < shown.find("Path /events/1").expect("child"));
            let report = handler.report();
            assert_eq!(report.approval, Approval::Unattended);
            assert_eq!(report.requests.len(), 3);
            assert_eq!(
                report
                    .requests
                    .iter()
                    .map(|request| request.ordinal)
                    .collect::<Vec<_>>(),
                [0, 0, 1]
            );
            let paths = shown
                .lines()
                .filter(|line| line.starts_with("  Path "))
                .collect::<Vec<_>>();
            assert_eq!(paths, ["  Path /events/2", "  Path /events/4", "  Path /events/1"]);
            assert!(
                report
                    .requests
                    .iter()
                    .all(|request| request.state == Delivery::NotSent && request.attempt_index.is_none())
            );
        }
    }

    #[derive(Debug)]
    struct StepClock {
        base: Instant,
        milliseconds: std::sync::atomic::AtomicU64,
    }
    impl velme_runtime::Clock for StepClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.milliseconds.load(std::sync::atomic::Ordering::Relaxed))
        }
        fn instant_at(&self, reading: Duration) -> Option<Instant> {
            self.base.checked_add(reading)
        }
    }
    impl StepClock {
        fn advance_to(&self, milliseconds: u64) {
            self.milliseconds
                .store(milliseconds, std::sync::atomic::Ordering::Relaxed);
        }
        fn instant(&self) -> Instant {
            self.base + velme_runtime::Clock::now(self)
        }
    }

    struct TimedReplies {
        clock: Arc<StepClock>,
        resolutions: Arc<Mutex<Vec<u64>>>,
        writes: Arc<Mutex<Vec<u8>>>,
    }
    impl Connector for TimedReplies {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            let mut resolutions = self.resolutions.lock().expect("resolutions");
            let elapsed = velme_runtime::Clock::now(&*self.clock).as_millis() as u64;
            resolutions.push(elapsed);
            self.clock.advance_to(if resolutions.len() == 1 { 20 } else { 60 });
            Ok(vec![[8, 8, 8, 8].into()])
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            Ok(Box::new(Reply {
                bytes: Cursor::new(b"HTTP/1.1 204\r\n\r\n"),
                dialed: self.writes.clone(),
            }))
        }
    }

    #[test]
    fn ac_run_64_live_bounds_and_deadline_ties_across_attempts() {
        failed_immediate_attempt_charges_unattended_allowance_and_total_wait_bars_dns();
        staged_batch_admits_wholly_before_publication_and_stops_after_first_dispatch_failure("bounded-batch");

        let scratch = scratch("deadline-ties");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let (goal, registry) = load(root, &program);
        for (wait, watchdog, code) in [(60, 60, "VL0603"), (60, 100, "VL0609"), (70, 100, "VL0608")] {
            let config = ProjectConfig::parse(
                &config_text(
                    4,
                    2,
                    "",
                    &format!(
                        r#"send_timeout = "40ms"
send_max_wait = "{wait}ms""#
                    ),
                ),
                "velme.toml",
            )
            .expect("short attempt and cumulative limits");
            save_approval(root, &config, &["events:POST"]);
            let host = preflight(root, &config, |_| None);
            let clock = Arc::new(StepClock {
                base: Instant::now(),
                milliseconds: 0.into(),
            });
            let mut handler = Outbound::new(host, Ok(None), "Main".into());
            let clock_for_transport = clock.clone();
            handler.clock = Box::new(move || clock_for_transport.instant());
            let resolutions = Arc::new(Mutex::new(Vec::new()));
            let writes = Arc::new(Mutex::new(Vec::new()));
            handler.connector = Box::new(TimedReplies {
                clock: clock.clone(),
                resolutions: resolutions.clone(),
                writes: writes.clone(),
            });
            let handler = Arc::new(handler);
            let mut options = with_live(Options::default(), root, &config, handler.clone());
            options.clock = clock;
            options.max_wall_clock = Duration::from_millis(watchdog);
            options.record_events = true;
            let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
            assert_eq!(run_code(&run), code);
            let report = handler.report();
            let json = serde_json::to_value(&report).expect("outbound report");
            assert_report_indices(json["requests"].as_array().expect("requests"));
            let [child, root] = report.requests.as_slice() else {
                panic!("two requests");
            };
            assert_eq!(root.state, Delivery::Acknowledged);
            assert_eq!(root.attempt_index, Some(0));
            assert_eq!(child.state, Delivery::NotSent);
            assert_eq!(child.attempt_index, Some(1));
            assert_eq!(*resolutions.lock().expect("attempt starts"), [0, 20]);
            let writes = writes.lock().expect("attempt writes");
            assert!(writes.starts_with(b"POST /events/2 HTTP/1.1\r\n"));
            assert!(!writes.windows(9).any(|bytes| bytes == b"/events/1"));
            let record = record_run(&run, &program, &registry, goal, "Main", &config);
            assert_eq!(record["outcome"]["failure_phase"], "dispatch");
            let replay = Arc::new(run_record(&record).expect("decodable record").handler(&program, None));
            let mut replayed = run_goal(
                &program,
                goal,
                source,
                &registry,
                Vec::new(),
                replay.options(Options::default()).expect("replay options"),
            );
            replay.finish(&mut replayed).expect("matching replay");
            assert_eq!(run_code(&replayed), code);
            assert!(replayed.saved.is_empty());
        }
        live_response_cap(root);
    }

    #[cfg(unix)]
    #[test]
    fn postcommit_cleanup_failure_keeps_saved_files_and_bars_dispatch() {
        #[derive(Debug)]
        struct InterfereWithBackup(PathBuf);
        impl velme_runtime::Clock for InterfereWithBackup {
            fn now(&self) -> Duration {
                let moved = self.0.join("moved");
                let target = self.0.join("report");
                if !moved.exists() && std::fs::read_to_string(target).as_deref().ok() == Some("published") {
                    let backup = std::fs::read_dir(&self.0)
                        .expect("output directory")
                        .map(|entry| entry.expect("output entry").path())
                        .find(|path| path.extension().is_some_and(|ext| ext == "tmp"))
                        .expect("set-aside");
                    std::fs::rename(&backup, moved).expect("move original backup");
                    std::fs::create_dir(&backup).expect("interfere with cleanup");
                }
                Duration::ZERO
            }
        }

        let scratch = scratch("cleanup-failure");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let (goal, registry) = load(root, &program);
        let out = root.join("out");
        std::fs::write(out.join("report"), "old").expect("original contents");
        let (host, config) = approved(root, 4, 2);
        let mut handler = Outbound::new(host, Ok(None), "Main".into());
        handler.connector = Box::new(NoDial);
        let handler = Arc::new(handler);
        let mut options = with_live(Options::default(), root, &config, handler.clone());
        options.clock = Arc::new(InterfereWithBackup(out.clone()));
        options.record_events = true;
        let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
        assert_eq!(run_code(&run), "VL0608");
        assert!(run.commit_failed);
        assert_eq!(run.local_publication, Some(velme_runtime::PublicationState::Committed));
        assert_eq!(run.saved, ["out/report"]);
        assert_eq!(
            run.outcome.as_ref().expect_err("cleanup failure").diagnostics()[0].message,
            "Files were saved. Cleanup did not finish."
        );
        assert_eq!(
            std::fs::read_to_string(out.join("report")).expect("saved contents"),
            "published"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("moved")).expect("original backup"),
            "old"
        );
        let execution = run.send_execution.as_ref().expect("dispatch facts");
        assert_eq!(execution.approval, Approval::Unattended);
        assert_eq!(execution.dispatch.len(), 2);
        assert!(
            execution
                .dispatch
                .iter()
                .all(|fact| fact.unattended_charge && fact.attempt_index.is_none())
        );
        let report = handler.report();
        assert_eq!(report.requests.len(), 2);
        assert!(report.requests.iter().all(|request| request.state == Delivery::NotSent));
        let record = record_run(&run, &program, &registry, goal, "Main", &config);
        assert_eq!(record["outcome"]["failure_phase"], "local_commit");
        assert_eq!(record["historical_send"]["local_publication"], "committed");
        // S4b findings 3 and 5: screen the phase itself, and reject impossible commit diagnostics and states.
        let meta = velme_runtime::RecordMeta {
            goal: "Main",
            execution_id: velme_runtime::execution_id_of(&program, &registry, goal).expect("execution ID"),
            config: &config.effects,
            fetch_auth: &config.fetch_auth,
            send: &config.send,
            policy: velme_runtime::RecordPolicy::of(&config.effects),
        };
        let record_path = root.join("run.json");
        std::fs::write(&record_path, "previous record").expect("previous record");
        let credentials = velme_runtime::FetchCredentials::new(Default::default(), Default::default())
            .with_mixed_screening([("credential".into(), "local_commit".into())])
            .expect("credential matcher");
        let error = velme_runtime::check_record_credentials(&run, &meta, &credentials)
            .and_then(|()| {
                crate::record::write(&record_path, &velme_runtime::HostFiles::default(), |out| {
                    velme_runtime::write_record(&run, &meta, out)
                })
            })
            .expect_err("sensitive failure phase");
        assert!(error.to_string().contains("would contain a fetch credential"));
        assert_eq!(
            std::fs::read_to_string(record_path).expect("preserved record"),
            "previous record"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("report")).expect("published file"),
            "published"
        );
        let mut impossible = record.clone();
        impossible["outcome"]["code"] = json!("VL0805");
        impossible["outcome"]["failure"]["code"] = json!("VL0805");
        assert!(
            run_record(&impossible)
                .expect_err("consent code after commit")
                .message
                .contains("consent and publication disagree")
        );
        reject_record(
            &record,
            "/historical_send/local_publication",
            json!("not_started"),
            "consent and publication disagree",
        );
        let replay = Arc::new(run_record(&record).expect("decodable record").handler(&program, None));
        let mut replayed = run_goal(
            &program,
            goal,
            source,
            &registry,
            Vec::new(),
            replay.options(Options::default()).expect("replay options"),
        );
        replay.finish(&mut replayed).expect("matching replay");
        assert_eq!(run_code(&replayed), "VL0608");
        assert!(replayed.saved.is_empty());
    }

    struct FixedResponse {
        response: Vec<u8>,
        writes: Arc<Mutex<Vec<u8>>>,
    }
    impl Connector for FixedResponse {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            Ok(vec![[8, 8, 8, 8].into()])
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            Ok(Box::new(Reply {
                bytes: Cursor::new(&self.response),
                dialed: self.writes.clone(),
            }))
        }
    }

    struct PrivateDns;
    impl Connector for PrivateDns {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            Ok(vec![[127, 0, 0, 1].into()])
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            panic!("DNS policy must refuse the connection");
        }
    }

    fn live_response_cap(root: &Path) {
        let config = ProjectConfig::parse(&config_text(4, 2, "", r#"send_max_response_bytes = 1"#), "velme.toml")
            .expect("response limit");
        save_approval(root, &config, &["events:POST"]);
        let mut handler = Outbound::new(preflight(root, &config, |_| None), Ok(None), "Main".into());
        let writes = Arc::new(Mutex::new(Vec::new()));
        handler.connector = Box::new(FixedResponse {
            response: b"HTTP/1.1 200\r\nContent-Length: 2\r\n\r\nxx".to_vec(),
            writes,
        });
        let args = ["events", "POST", r#"{"id":1}"#, "{}"].map(Value::text);
        let call = Invocation {
            path: &[],
            ordinal: 0,
            operation: send::REQUEST,
            args: &args,
            gate_closed: false,
        };
        let answer = handler.perform(
            call,
            Stop {
                check: &|| false,
                deadline: None,
            },
        );
        assert_eq!(answer.result.expect_err("response ceiling").code().as_str(), "VL0608");
        let report = handler.report();
        assert_eq!(
            report.requests.first().expect("prepared request").state,
            Delivery::Unknown
        );
    }

    #[test]
    fn ac_run_64_invalid_wire_header_value_keeps_the_transport_diagnostic() {
        let scratch = scratch("invalid-wire-header");
        let root = &scratch.0.join("project");
        install_batch(root, false);
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("config");
        save_approval(root, &config, &["events:POST"]);
        for bad in *b"\x01\x7f" {
            let mut handler = Outbound::new(preflight(root, &config, |_| None), Ok(None), "Main".into());
            let mut response = b"HTTP/1.1 200\r\nContent-Type: text/plain".to_vec();
            response.push(bad);
            response.extend_from_slice(b"\r\nContent-Length: 0\r\n\r\n");
            handler.connector = Box::new(FixedResponse {
                response,
                writes: Arc::default(),
            });
            let args = ["events", "POST", r#"{"id":1}"#, "{}"].map(Value::text);
            let answer = handler.perform(
                Invocation {
                    path: &[],
                    ordinal: 0,
                    operation: send::REQUEST,
                    args: &args,
                    gate_closed: false,
                },
                Stop {
                    check: &|| false,
                    deadline: None,
                },
            );
            let error = answer.result.expect_err("invalid wire header value");
            assert_eq!(error.code().as_str(), "VL0608");
            assert!(
                format!("{error:?}").contains("invalid response header value"),
                "{error:?}"
            );
            assert_eq!(handler.report().requests[0].state, Delivery::Unknown);
        }
    }

    fn command(
        root: &Path,
        config: &ProjectConfig,
        goal: &str,
        flags: &[&str],
        make_outbound: impl FnOnce(SendHost, TerminalOpen, String) -> Outbound,
    ) -> (u8, String) {
        invoke("run", root, config, goal, flags, || Ok(None), make_outbound)
    }

    fn invoke(
        verb: &str,
        root: &Path,
        config: &ProjectConfig,
        goal: &str,
        flags: &[&str],
        open_terminal: fn() -> TerminalOpen,
        make_outbound: impl FnOnce(SendHost, TerminalOpen, String) -> Outbound,
    ) -> (u8, String) {
        let args = [
            verb,
            root.join(FILE).to_str().expect("UTF-8 fixture path"),
            "--goal",
            goal,
            "--locked",
            "--color",
            "never",
            "-q",
        ]
        .into_iter()
        .chain(flags.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let crate::args::Parsed::Run(cli) = crate::args::parse(&args).expect("command-line flags") else {
            panic!("run command");
        };
        let mut stdout = String::new();
        let code = crate::run_with_outbound(
            &cli,
            verb == "trace",
            |cli| {
                crate::analyze_with_config(cli, |_, _| {
                    Ok(crate::config::Settings {
                        project: config.clone(),
                        user_path: Some(approval_store(root).with_file_name("config.toml")),
                        ..Default::default()
                    })
                })
            },
            open_terminal,
            make_outbound,
            |analyzed, outcome, cli| {
                crate::print_outcome_to(analyzed, outcome, cli, Vec::new(), |text| {
                    stdout.push_str(text);
                })
            },
        );
        (code, stdout)
    }

    fn replay_file(root: &Path, config: &ProjectConfig, goal: &str, name: &str, live: bool) -> (u8, String) {
        let path = root.join(name);
        let mut flags = vec!["--json", "--replay", path.to_str().expect("UTF-8 path")];
        if live {
            flags.push("--live");
        }
        invoke(
            "trace",
            root,
            config,
            goal,
            &flags,
            || panic!("replay must not open a terminal"),
            |_, _, _| panic!("replay must not construct a sender"),
        )
    }

    fn record_run(
        run: &GoalRun,
        program: &velme_sema::hir::Program,
        registry: &Registry,
        goal: velme_sema::hir::GoalId,
        name: &str,
        config: &ProjectConfig,
    ) -> serde_json::Value {
        let meta = velme_runtime::RecordMeta {
            goal: name,
            execution_id: velme_runtime::execution_id_of(program, registry, goal).expect("execution ID"),
            config: &config.effects,
            fetch_auth: &config.fetch_auth,
            send: &config.send,
            policy: velme_runtime::RecordPolicy::of(&config.effects),
        };
        let text = velme_runtime::record_text(run, &meta).expect("run record");
        serde_json::from_str(&text).expect("record JSON")
    }

    fn run_record(value: &serde_json::Value) -> Result<Arc<velme_runtime::RunRecord>, velme_diagnostics::Diagnostic> {
        velme_runtime::RunRecord::parse(&value.to_string()).map(Arc::new)
    }

    fn reject_record(record: &serde_json::Value, path: &str, bad: serde_json::Value, reason: &str) {
        let mut edited = record.clone();
        *edited.pointer_mut(path).unwrap_or_else(|| panic!("missing {path}")) = bad;
        let diagnostic = run_record(&edited).expect_err(path);
        assert_eq!(diagnostic.code.as_str(), "VL0904", "{path}");
        assert!(diagnostic.message.contains(reason), "{path}: {}", diagnostic.message);
    }

    #[test]
    fn ac_run_42_replay_consent_respects_frozen_per_pair_opt_ins() {
        let scratch = scratch("frozen-opt-ins");
        let root = &scratch.0.join("project");
        install_batch(root, false);
        let make_record = |goal, cap, pairs: &[&str], answer, status| {
            let config = ProjectConfig::parse(&config_text(8, cap, "", ""), "velme.toml").expect("config");
            save_approval(root, &config, pairs);
            let record_path = root.join("run.json");
            let (code, shown) = command(
                root,
                &config,
                goal,
                &["--record", record_path.to_str().expect("UTF-8 path"), "--json"],
                |host, _, goal| {
                    let mut handler = Outbound::new(host, Ok(None), goal);
                    attach_terminal(&mut handler, answer, None);
                    handler.connector = Box::new(FixedResponse {
                        response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
                        writes: Arc::default(),
                    });
                    handler
                },
            );
            assert_eq!(code, status, "{shown}");
            let bytes = std::fs::read(record_path).expect("record");
            serde_json::from_slice::<serde_json::Value>(&bytes).expect("record JSON")
        };
        let mark_opt_in = |delivery: &mut serde_json::Value, opted_in| {
            delivery["authority"] = json!(if opted_in { "unattended" } else { "confirmed" });
            delivery["unattended_charge"] = json!(opted_in);
        };
        let capped = make_record("ReplayTimeout", 1, &["events:DELETE"], b"", 3);
        run_record(&capped).expect("cap refusal for the opted-in pair");
        assert_eq!(
            capped["send_outcomes"][1]["historical_delivery"]["reason"],
            "unattended_cap"
        );
        let mut contradictory = capped.clone();
        contradictory["effect_config"]["limits"]["send_unattended_max_ops"] = json!(0);
        mark_opt_in(&mut contradictory["send_outcomes"][0]["historical_delivery"], false);
        let error = run_record(&contradictory).expect_err("confirmed attempt followed by a cap refusal");
        assert_eq!(error.code.as_str(), "VL0904");
        assert!(
            error
                .message
                .contains("authority changes for the same label and method"),
            "{error:?}"
        );
        for reason in ["declined", "unavailable", "failed"] {
            let mut refused = capped.clone();
            refused["events"][1]["failure"]["reason"] = json!(reason);
            refused["send_outcomes"][1]["historical_delivery"]["reason"] = json!(reason);
            let error = run_record(&refused).expect_err("an opted-in immediate send cannot need terminal consent");
            assert_eq!(error.code.as_str(), "VL0904");
            assert!(
                error
                    .message
                    .contains("authority changes for the same label and method"),
                "{reason}: {error:?}"
            );
            mark_opt_in(&mut refused["send_outcomes"][0]["historical_delivery"], false);
            run_record(&refused).expect("an opted-out immediate send can be refused by the terminal");
        }

        for (answer, state, status) in [(&b"yes\nyes\n"[..], "confirmed", 0), (&b"yes\nno\n"[..], "declined", 3)] {
            let mixed = make_record("ConsentBatch", 8, &["events:DELETE"], answer, status);
            assert_eq!(mixed["historical_send"]["approval"]["state"], state);
            assert_eq!(mixed["send_outcomes"].as_array().expect("receipts").len(), 4);
            run_record(&mixed).expect("mixed opt-in staged batch");
            if state == "confirmed" {
                let mut unattended = mixed.clone();
                unattended["historical_send"]["approval"] = json!({"state": "unattended"});
                for receipt in &mut unattended["send_outcomes"].as_array_mut().expect("receipts")[2..] {
                    mark_opt_in(&mut receipt["historical_delivery"], true);
                }
                let error = run_record(&unattended).expect_err("a mixed batch needs terminal consent");
                assert_eq!(error.code.as_str(), "VL0904");
                assert!(
                    error
                        .message
                        .contains("authority changes for the same label and method"),
                    "{error:?}"
                );
                mark_opt_in(&mut unattended["send_outcomes"][1]["historical_delivery"], true);
                run_record(&unattended).expect("a fully opted-in batch can proceed unattended");
            }
            let mut all_opted_in = mixed;
            mark_opt_in(&mut all_opted_in["send_outcomes"][1]["historical_delivery"], true);
            let error = run_record(&all_opted_in).expect_err("a fully opted-in staged batch needs no consent");
            assert_eq!(error.code.as_str(), "VL0904");
            assert!(
                error
                    .message
                    .contains("staged consent requires a request without unattended opt-in"),
                "{error:?}"
            );
            if state == "declined" {
                for reason in ["unavailable", "failed", "watchdog", "unattended_cap"] {
                    let mut unadmitted = all_opted_in.clone();
                    unadmitted["historical_send"]["approval"] = json!({"state": "unavailable", "reason": reason});
                    for receipt in &mut unadmitted["send_outcomes"].as_array_mut().expect("receipts")[2..] {
                        receipt["historical_delivery"]["reason"] = json!(reason);
                    }
                    if reason == "watchdog" {
                        unadmitted["outcome"]["code"] = json!("VL0603");
                        unadmitted["outcome"]["failure"]["code"] = json!("VL0603");
                    }
                    if reason == "unattended_cap" {
                        unadmitted["effect_config"]["limits"]["send_unattended_max_ops"] = json!(2);
                        run_record(&unadmitted).expect("a fully opted-in batch can be capped");
                        mark_opt_in(&mut unadmitted["send_outcomes"][1]["historical_delivery"], false);
                        unadmitted["effect_config"]["limits"]["send_unattended_max_ops"] = json!(1);
                        let error = run_record(&unadmitted).expect_err("a mixed batch cannot be capped");
                        assert_eq!(error.code.as_str(), "VL0904");
                        assert!(
                            error
                                .message
                                .contains("authority changes for the same label and method"),
                            "{error:?}"
                        );
                    } else {
                        run_record(&unadmitted).expect("terminal failure and watchdog give no evidence about opt-in");
                    }
                }
            }
        }
    }

    #[test]
    #[allow(clippy::print_stderr)]
    fn ac_cli_39_replay_summarizes_ten_historical_sends() {
        fn json_tokens(value: &serde_json::Value) -> usize {
            match value {
                serde_json::Value::Object(entries) => {
                    2 + entries.len().saturating_sub(1)
                        + entries.values().map(|value| 2 + json_tokens(value)).sum::<usize>()
                }
                serde_json::Value::Array(items) => {
                    2 + items.len().saturating_sub(1) + items.iter().map(json_tokens).sum::<usize>()
                }
                _ => 1,
            }
        }

        let scratch = scratch("ten-historical-sends");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let (host, config) = approved(root, 10, 10);
        let mut handler = Outbound::new(host, Ok(None), "TenSends".into());
        handler.connector = Box::new(FixedResponse {
            response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
            writes: Arc::default(),
        });
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let goal = goal_id(&program, "TenSends");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
        let mut options = with_live(Options::default(), root, &config, Arc::new(handler));
        options.record_events = true;
        let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
        assert!(run.outcome.is_ok(), "{:?}", run.outcome);
        let record = record_run(&run, &program, &registry, goal, "TenSends", &config);
        let replay = Arc::new(run_record(&record).expect("valid record").handler(&program, None));
        let mut replayed = run_goal(
            &program,
            goal,
            source,
            &registry,
            Vec::new(),
            replay.options(Options::default()).expect("replay options"),
        );
        replay.finish(&mut replayed).expect("matching replay");
        let before = replay.historical_send_details().expect("original JSON projection");
        let after = replay.historical_send().expect("trimmed JSON projection");
        assert_eq!(before["send_outcomes"].as_array().expect("receipts").len(), 10);
        assert_eq!(before["send_outcomes"][0]["substitutions"]["state"], "available");
        assert_eq!(record["send_outcomes"][0]["substitutions"]["state"], "unavailable");
        assert_eq!(
            after,
            json!({
                "approval": {"state": "unattended"}, "local_publication": "committed",
                "requests": (0..10).map(|i| json!({
                    "encounter_index": i, "state": "acknowledged", "authority": "unattended", "attempt_index": i,
                })).collect::<Vec<_>>(),
            })
        );
        let (old_tokens, new_tokens) = (json_tokens(&before), json_tokens(&after));
        assert!(new_tokens < old_tokens / 2);
        eprintln!(
            "10 sends: {old_tokens} → {new_tokens} JSON tokens, {} → {} bytes",
            before.to_string().len(),
            after.to_string().len()
        );
    }

    #[test]
    fn send_records_round_trip_offline_and_recite_staged_failures() {
        let scratch = scratch("send-record-round-trip");
        let root = &scratch.0.join("project");
        install_batch(root, true);
        let response_size = 64 * 1024;
        let config_text = config_text(8, 4, "", "send_max_response_bytes = 65536");
        let config = ProjectConfig::parse(&config_text, "velme.toml").expect("config");
        let mut escaped = format!("HTTP/1.1 200\r\nContent-Length: {response_size}\r\n\r\n").into_bytes();
        escaped.resize(escaped.len() + response_size, 1);
        // Round 2: a raw Latin-1 field fits the parser but expands past the normalized bound.
        let mut wide_header = b"HTTP/1.1 200\r\nContent-Type: ".to_vec();
        wide_header.resize(wide_header.len() + 9 * 1024, 0xff);
        wide_header.extend_from_slice(b"\r\nContent-Length: 0\r\n\r\n");
        for (goal, name, status, response, consent, phase) in [
            (
                "Erase",
                "erase.json",
                0,
                &b"HTTP/1.1 418\r\nContent-Length: 9\r\n\r\nresponse!"[..],
                b"yes\n".as_slice(),
                None,
            ),
            ("Erase", "escaped.json", 0, escaped.as_slice(), b"yes\n", None),
            (
                "Erase",
                "wide-header.json",
                3,
                wide_header.as_slice(),
                b"yes\n",
                Some("immediate_dispatch"),
            ),
            (
                "Erase",
                "dns-immediate.json",
                3,
                b"",
                b"yes\n",
                Some("immediate_dispatch"),
            ),
            ("Main", "dns-staged.json", 3, b"", b"yes\n", Some("dispatch")),
            ("Erase", "refused.json", 3, b"", b"no\n", Some("evaluation")),
            ("Main", "main.json", 0, b"HTTP/1.1 204\r\n\r\n", b"yes\n", None),
            ("Main", "unattended.json", 0, b"HTTP/1.1 204\r\n\r\n", b"", None),
            ("Main", "declined.json", 3, b"", b"no\n", Some("consent")),
            (
                "Main",
                "dispatch.json",
                3,
                b"HTTP/1.1 418\r\nContent-Length: 0\r\n\r\n",
                b"yes\n",
                Some("dispatch"),
            ),
            ("Invalid", "invalid.json", 3, b"", b"", Some("evaluation")),
            ("Empty", "empty.json", 0, b"", b"", None),
        ] {
            save_approval(
                root,
                &config,
                if name == "unattended.json" {
                    &["events:POST"]
                } else {
                    &[]
                },
            );
            let record_path = root.join(name);
            let (code, report) = invoke(
                "trace",
                root,
                &config,
                goal,
                &["--json", "--record", record_path.to_str().expect("UTF-8 path")],
                || Ok(None),
                |host, terminal, goal| {
                    let mut handler = Outbound::new(host, terminal, goal);
                    attach_terminal(&mut handler, consent, None);
                    if name.starts_with("dns-") {
                        handler.connector = Box::new(PrivateDns);
                    } else if response.is_empty() {
                        handler.connector = Box::new(NoDial);
                    } else {
                        handler.connector = Box::new(FixedResponse {
                            response: response.to_vec(),
                            writes: Arc::default(),
                        });
                    }
                    handler
                },
            );
            assert_eq!(code, status, "{name}: {report}");
            let bytes = std::fs::read_to_string(&record_path).expect("record");
            let record: serde_json::Value = serde_json::from_str(&bytes).expect("JSON record");
            assert_eq!(record["format"], "velme-run/3");
            // Round 2: /3 identifies the selected send catalog.
            assert_eq!(record["versions"]["builtins_version"], "0.5");
            if name.starts_with("dns-") {
                assert_eq!(record["outcome"]["code"], "VL0803");
                assert_eq!(record["send_outcomes"][0]["historical_delivery"]["state"], "not_sent");
                assert!(!bytes.contains("127.0.0.1"));
                if name == "dns-immediate.json" {
                    assert_eq!(
                        record["events"][0]["failure"]["reason"],
                        "the destination failed the DNS address policy"
                    );
                }
            }
            if name == "wide-header.json" {
                assert_eq!(record["outcome"]["code"], "VL0608");
                assert_eq!(
                    record["events"][0]["failure"]["reason"],
                    "the normalized response headers exceed their bound"
                );
                assert_eq!(record["send_outcomes"][0]["historical_delivery"]["state"], "unknown");
                let mut edited = record.clone();
                edited["outcome"]["failure_phase"] = json!("evaluation");
                std::fs::write(root.join("forged-phase.json"), edited.to_string()).expect("write forged phase");
                let (status, output) = replay_file(root, &config, goal, "forged-phase.json", false);
                assert_eq!(status, 70, "{output}");
                assert!(
                    output.contains("VL0607") && output.contains("phase changed"),
                    "{output}"
                );
            }
            if name == "erase.json" {
                let mut edited = record.clone();
                edited["versions"]["builtins_version"] = json!("0.4");
                std::fs::write(root.join("wrong-catalog.json"), edited.to_string()).expect("write wrong catalog");
                let (status, output) = replay_file(root, &config, goal, "wrong-catalog.json", false);
                assert_eq!(status, 64, "{output}");
                assert!(output.contains("VL0904") && output.contains("builtin"), "{output}");
            }
            assert_eq!(
                record["outcome"]
                    .get("failure_phase")
                    .and_then(serde_json::Value::as_str),
                phase
            );
            velme_test_support::schema::assert_run_record(&record);
            for sentinel in [
                "api.example.net/events/",
                "/events/1",
                "/events/2",
                "/events/3",
                "request_body",
                r#"{\"id\""#,
                r#""value":"body""#,
            ] {
                assert!(!bytes.contains(sentinel), "{sentinel}: {bytes}");
            }
            if name == "erase.json" {
                assert_eq!(record["events"][0]["result"]["body"], "response!");
                assert_eq!(record["events"][0]["result"]["status"], 418);
            }
            if name == "escaped.json" {
                assert_eq!(
                    record["events"][0]["result"]["body"].as_str(),
                    Some("\x01".repeat(response_size).as_str())
                );
                assert!(bytes.len() >= 6 * response_size);
            }
            let decoded = run_record(&record).expect("decodable live record");
            if !record["send_outcomes"].as_array().expect("send outcomes").is_empty() {
                assert!(
                    decoded
                        .check_send_root(false, true)
                        .expect_err("send record cannot replay live")
                        .message
                        .contains("live replay cannot")
                );
            }
            send_decoder_rejections(name, &record);
            if root.join("out/report").exists() {
                std::fs::write(root.join("out/report"), "left after live run").expect("write sentinel");
            }
            for _ in 0..2 {
                let (replayed, shown) = replay_file(root, &ProjectConfig::default(), goal, name, false);
                assert_eq!(replayed, status, "{name}: {shown}");
                let replay: serde_json::Value = serde_json::from_str(&shown).expect("JSON replay");
                velme_test_support::schema::assert_cli_envelope(&replay);
                if name == "erase.json" {
                    assert_eq!(replay["results"][0]["trust"]["grants"], json!(["send:events:replayed"]));
                }
                let history = &replay["results"][0]["historical_send"];
                assert_eq!(history["approval"], record["historical_send"]["approval"]);
                assert!(replay["results"][0].get("outbound").is_none());
                assert!(replay["results"][0].get("local_publication").is_none());
                let live: serde_json::Value = serde_json::from_str(&report).expect("JSON live run");
                assert_eq!(
                    history["local_publication"],
                    record["historical_send"]["local_publication"]
                );
                assert_eq!(
                    history.get("gate_closure"),
                    record["historical_send"].get("gate_closure")
                );
                let requests: Vec<_> = live["results"][0]["outbound"]["requests"]
                    .as_array()
                    .expect("live requests")
                    .iter()
                    .map(|request| {
                        let mut summary = json!({
                            "encounter_index": request["encounter_index"],
                            "state": request["state"],
                            "authority": request["authority"],
                        });
                        if let Some(index) = request.get("attempt_index") {
                            summary["attempt_index"] = index.clone();
                        }
                        summary
                    })
                    .collect();
                assert_eq!(history["requests"], json!(requests));
                assert!(history.get("send_outcomes").is_none());
                assert_eq!(replay["results"][0]["result"], live["results"][0]["result"]);
                if record["outcome"]["code"] == "VL0805" && goal == "Erase" {
                    assert_eq!(
                        replay["results"][0]["trace"]["goal"]["effects"][0]["failure"]["reason"],
                        "declined"
                    );
                }
                assert_eq!(
                    std::fs::read_to_string(&record_path).expect("read unchanged record"),
                    bytes
                );
                if root.join("out/report").exists() {
                    assert_eq!(
                        std::fs::read_to_string(root.join("out/report")).expect("read sentinel"),
                        "left after live run"
                    );
                }
            }
            let (replayed, shown) = replay_file(root, &ProjectConfig::default(), goal, name, true);
            assert_eq!(replayed, 64, "{shown}");
            assert!(
                shown.contains("VL0904") && shown.contains("live replay cannot"),
                "{shown}"
            );
        }
    }

    fn send_decoder_rejections(name: &str, record: &serde_json::Value) {
        let digest = format!("b3:{}", "0".repeat(64));
        let cases: &[(&str, serde_json::Value, &str)] = match name {
            "erase.json" => &[
                (
                    "/events",
                    json!([record["events"][0], record["events"][0]]),
                    "encounter index is repeated",
                ),
                ("/events/0/encounter_index", json!(1), "no matching send outcome"),
                ("/events/0/request_bytes", json!(0), "schema"),
                ("/send_outcomes", json!([]), "no matching send outcome"),
                ("/events", json!([]), "no matching prepared event"),
                ("/send_outcomes/0/encounter_index", json!(1), "different identity"),
                ("/send_outcomes/0/invocation", json!(["other", 0]), "different identity"),
                ("/send_outcomes/0/ordinal", json!(1), "different identity"),
                ("/send_outcomes/0/operation", json!("delete"), "different identity"),
                ("/send_outcomes/0/mode", json!("staged"), "different identity"),
                ("/send_outcomes/0/request_digest", json!(digest), "different identity"),
                ("/send_outcomes/0/method", json!("POST"), "different identity"),
                ("/send_outcomes/0/label", json!("another"), "different identity"),
                ("/events/0/label", json!("another"), "violates its grant"),
                ("/events/0/method", json!("PUT"), "violates its grant"),
                ("/events/0/result/body", json!("different"), "response bounds"),
                ("/events/0/result/status", json!(199), "HttpResponse"),
                ("/events/0/result_digest/bytes", json!(0), "response bounds"),
                (
                    "/effect_config/limits/send_max_response_bytes",
                    json!(1),
                    "response bounds",
                ),
                ("/effect_config/limits/send_max_ops", json!(0), "limits do not match"),
                (
                    "/effect_config/send/events/origin",
                    json!("https://api.example.net/path"),
                    "destination is invalid",
                ),
                ("/precommit_result/digest", json!(digest), "precommit result"),
                (
                    "/historical_send/local_publication",
                    json!("incomplete"),
                    "consent and publication disagree",
                ),
                (
                    "/send_outcomes/0/historical_delivery/status",
                    json!(204),
                    "HttpResponse",
                ),
                (
                    "/send_outcomes/0/historical_delivery/unattended_charge",
                    json!(true),
                    "inconsistent delivery",
                ),
                (
                    "/send_outcomes/0/historical_delivery/authority",
                    json!(null),
                    "inconsistent delivery",
                ),
                (
                    "/send_outcomes/0/historical_delivery/attempt_index",
                    json!(1),
                    "not contiguous",
                ),
            ],
            "refused.json" => &[
                ("/events/0/failure/reason", json!("bogus"), "schema"),
                (
                    "/events/0/failure/reason",
                    json!("unavailable"),
                    "disagrees with its event",
                ),
                ("/events/0/failure/kind", json!("not_a_refusal"), "schema"),
            ],
            "main.json" => &[
                (
                    "/send_outcomes/1/historical_delivery/staged_index",
                    record["send_outcomes"][0]["historical_delivery"]["staged_index"].clone(),
                    "approved attempt prefix",
                ),
                ("/effect_config/limits/send_max_ops", json!(1), "exceeds send_max_ops"),
            ],
            "unattended.json" => &[
                (
                    "/effect_config/limits/send_unattended_max_ops",
                    json!(1),
                    "cumulative cap",
                ),
                (
                    "/send_outcomes/0/historical_delivery/unattended_charge",
                    json!(false),
                    "inconsistent delivery",
                ),
            ],
            "declined.json" => &[
                ("/outcome/failure_phase", json!("evaluation"), "precommit result"),
                (
                    "/historical_send/local_publication",
                    json!("committed"),
                    "consent and publication disagree",
                ),
            ],
            _ => &[],
        };
        for (path, value, reason) in cases {
            reject_record(record, path, value.clone(), reason);
        }
        if name == "erase.json" {
            // A5: a matching digest and checked status cannot certify a non-normalized response.
            for (status, state, body, header) in [
                (204, "acknowledged", "body", "ok"),
                (304, "rejected", "body", "ok"),
                (200, "acknowledged", "body", "bad\x01value"),
                (200, "acknowledged", "body", "bad\x7fvalue"),
            ] {
                let mut edited = record.clone();
                let response =
                    json!({"status": status, "body": body, "headers":[{"name":"content-type","value":header}]});
                let canonical = velme_ir::to_canonical_string(&response).expect("canonical response");
                edited["events"][0]["result"] = response;
                edited["events"][0]["result_digest"] = json!({
                    "digest": velme_ir::Fingerprint::of_bytes(canonical.as_bytes()).to_string(), "bytes": canonical.len(),
                });
                edited["send_outcomes"][0]["historical_delivery"]["status"] = json!(status);
                edited["send_outcomes"][0]["historical_delivery"]["state"] = json!(state);
                let error = run_record(&edited).expect_err("invalid normalized immediate response");
                assert_eq!(error.code.as_str(), "VL0904");
                assert!(error.message.contains("response bounds"), "{error:?}");
            }
            // Round 2: neither a Boolean with a valid digest nor an unchecked response can stand in for HttpResponse.
            let mut missing_status = record.clone();
            missing_status["send_outcomes"][0]["historical_delivery"]
                .as_object_mut()
                .expect("delivery fact")
                .remove("status");
            let error = run_record(&missing_status).expect_err("immediate result without checked status");
            assert!(
                error.message.contains("ordinal 0") && error.message.contains("HttpResponse"),
                "{error:?}"
            );
            let mut boolean = missing_status;
            boolean["send_outcomes"][0]["historical_delivery"]["state"] = json!("unknown");
            boolean["events"][0]["result"] = json!(true);
            boolean["events"][0]["result_digest"] = json!({
                "digest": velme_ir::Fingerprint::of_bytes(b"true").to_string(), "bytes": 4,
            });
            let error = run_record(&boolean).expect_err("Boolean immediate result");
            assert_eq!(error.code.as_str(), "VL0904");
            assert!(
                error.message.contains("ordinal 0") && error.message.contains("HttpResponse"),
                "{error:?}"
            );

            // Round 2: opt-in authority for a label and method cannot change between immediate calls.
            let mut edited = record.clone();
            let mut event = record["events"][0].clone();
            event["encounter_index"] = json!(1);
            event["ordinal"] = json!(1);
            edited["events"].as_array_mut().expect("effect events").push(event);
            let mut receipt = record["send_outcomes"][0].clone();
            receipt["encounter_index"] = json!(1);
            receipt["ordinal"] = json!(1);
            receipt["historical_delivery"]["attempt_index"] = json!(1);
            receipt["historical_delivery"]["authority"] = json!("unattended");
            receipt["historical_delivery"]["unattended_charge"] = json!(true);
            edited["send_outcomes"]
                .as_array_mut()
                .expect("send outcomes")
                .push(receipt);
            let error = run_record(&edited).expect_err("authority changed");
            assert!(
                error
                    .message
                    .contains("authority changes for the same label and method"),
                "{error:?}"
            );
        }
        if name == "dispatch.json" {
            // Round 2: a checked staged rejection can only fail dispatch with VL0608.
            let mut edited = record.clone();
            edited["outcome"]["code"] = json!("VL0609");
            edited["outcome"]["failure"]["code"] = json!("VL0609");
            let error = run_record(&edited).expect_err("rejection claimed as a wait failure");
            assert!(error.message.contains("first incomplete delivery"), "{error:?}");
        }
        if name == "invalid.json" {
            // Round 2: preparation failures use the same operation allowance as prepared events.
            let mut edited = record.clone();
            edited["effect_config"]["limits"]["send_max_ops"] = json!(1);
            edited["effect_config"]["limits"]["send_unattended_max_ops"] = json!(1);
            run_record(&edited).expect("one refusal fits");
            let mut extra = edited["events"][0].clone();
            extra["ordinal"] = json!(1);
            edited["events"].as_array_mut().expect("effect events").push(extra);
            let error = run_record(&edited).expect_err("refusals exceed operation limit");
            assert!(
                error.message.contains("send_max_ops, including preparation refusals"),
                "{error:?}"
            );
        }
        if name == "empty.json" {
            // S4b finding 4: an empty staged batch cannot prompt or refuse unattended consent.
            for approval in [
                json!({"state": "declined"}),
                json!({"state": "unavailable", "reason": "unavailable"}),
                json!({"state": "unavailable", "reason": "failed"}),
                json!({"state": "unavailable", "reason": "unattended_cap"}),
            ] {
                let mut edited = record.clone();
                edited["outcome"] = json!({"code": "VL0805", "failure": {"code": "VL0805", "message": "refused"}, "failure_phase": "consent"});
                edited["historical_send"] = json!({"approval": approval, "local_publication": "not_started"});
                let diagnostic = run_record(&edited).expect_err("refused empty batch");
                assert_eq!(diagnostic.code.as_str(), "VL0904");
                assert!(
                    diagnostic.message.contains("batch does not match its consent state"),
                    "{diagnostic:?}"
                );
            }
        }
        if name == "erase.json" {
            // S4b finding 7: matching digests cannot make a body observable for 204 or 304.
            for status in [204, 304] {
                let mut edited = record.clone();
                edited["events"][0]["result"]["status"] = json!(status);
                let receipt = &mut edited["send_outcomes"][0]["historical_delivery"];
                receipt["state"] = json!(if status == 204 { "acknowledged" } else { "rejected" });
                receipt["status"] = json!(status);
                let result = velme_ir::to_canonical_string(&edited["events"][0]["result"]).expect("canonical response");
                edited["events"][0]["result_digest"] = json!({"digest": velme_ir::Fingerprint::of_bytes(result.as_bytes()).to_string(), "bytes": result.len()});
                edited["precommit_result"] = edited["events"][0]["result_digest"].clone();
                edited["outcome"]["result"] = edited["precommit_result"].clone();
                let diagnostic = run_record(&edited).expect_err("nonempty bodyless response");
                assert_eq!(diagnostic.code.as_str(), "VL0904");
                assert!(diagnostic.message.contains("response bounds"), "{diagnostic:?}");
            }
            let mut edited = record.clone();
            let mut event = record["events"][0].clone();
            let mut receipt = record["send_outcomes"][0].clone();
            event["encounter_index"] = json!(1);
            receipt["encounter_index"] = json!(1);
            receipt["historical_delivery"]["attempt_index"] = json!(1);
            edited["events"].as_array_mut().expect("events").push(event);
            edited["send_outcomes"].as_array_mut().expect("receipts").push(receipt);
            assert!(
                run_record(&edited)
                    .expect_err("duplicate effect identity")
                    .message
                    .contains("event key is repeated")
            );
        }
        if name == "dispatch.json" {
            let mut edited = record.clone();
            let rest = edited["send_outcomes"]
                .as_array_mut()
                .expect("receipts")
                .iter_mut()
                .find(|entry| entry["historical_delivery"]["staged_index"] == 1)
                .expect("second staged delivery");
            rest["historical_delivery"]["attempt_index"] = json!(1);
            assert!(
                run_record(&edited)
                    .expect_err("attempt after a staged failure")
                    .message
                    .contains("approved attempt prefix")
            );
        }
    }

    #[test]
    fn send_record_screens_wire_bytes_and_mixed_reads_keep_their_policy() {
        let scratch = scratch("send-record-wire");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        std::fs::write(root.join("out/data"), "read payload").expect("write fixture");
        let credential = "wire-only-sentinel-639155";
        let goal = goal_id(&program, "Mixed");
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");

        for policy in ["full", "digest"] {
            let config = config_text(4, 2, r#", secret = "shared", as = "bearer""#, "")
                .replace("write =", "read = [\"out\"]\nwrite =")
                + &format!("[effects.record]\nread = \"{policy}\"\n");
            let config = ProjectConfig::parse(&config, "velme.toml").expect("config");
            save_approval(root, &config, &["events:POST"]);
            for secret in [credential, "body"] {
                let host = preflight(root, &config, |_| Some(secret.into()));
                let mut handler = Outbound::new(host, Ok(None), "Mixed".into());
                let writes = Arc::default();
                handler.connector = if secret == credential {
                    Box::new(FixedResponse {
                        response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
                        writes: Arc::clone(&writes),
                    })
                } else {
                    Box::new(NoDial)
                };
                let handler = Arc::new(handler);
                let mut options = with_live(Options::default(), root, &config, handler.clone());
                options.record_events = true;
                options.record_policy = velme_runtime::RecordPolicy::of(&config.effects);
                let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
                handler.report();
                let meta = velme_runtime::RecordMeta {
                    goal: "Mixed",
                    execution_id: velme_runtime::execution_id_of(&program, &registry, goal).expect("execution ID"),
                    config: &config.effects,
                    fetch_auth: &config.fetch_auth,
                    send: &config.send,
                    policy: velme_runtime::RecordPolicy::of(&config.effects),
                };
                let path = root.join("run.json");
                if secret != credential {
                    assert_eq!(run_code(&run), "VL0803");
                    std::fs::write(&path, "previous record").expect("write previous record");
                    let error = crate::record::write(&path, &velme_runtime::HostFiles::default(), |out| {
                        velme_runtime::write_record(&run, &meta, out)
                    })
                    .expect_err("sensitive preparation must suppress the record");
                    assert!(error.to_string().contains("sensitive material"));
                    assert_eq!(
                        std::fs::read_to_string(path).expect("read previous record"),
                        "previous record"
                    );
                    continue;
                }
                assert!(run.outcome.is_ok());
                let wire = writes.lock().expect("wire writes");
                let wire = std::str::from_utf8(&wire).expect("HTTP request text");
                assert!(wire.contains(credential) && wire.contains("/events/7") && wire.ends_with("body"));
                velme_runtime::check_record_credentials(&run, &meta, &handler.credentials).expect("screened record");
                let bytes = velme_runtime::record_text(&run, &meta).expect("run record");
                for sentinel in [
                    credential,
                    "api.example.net/events/7",
                    "/events/7",
                    r#"\"id\":7"#,
                    r#""body""#,
                ] {
                    assert!(!bytes.contains(sentinel), "{sentinel}: {bytes}");
                }
                std::fs::write(&path, bytes).expect("write run record");
                let (code, output) = replay_file(root, &config, "Mixed", "run.json", false);
                if policy == "digest" {
                    assert_eq!(code, 64, "{output}");
                    assert!(output.contains("VL0904") && output.contains("audit-only"), "{output}");
                } else {
                    assert_eq!(code, 0, "{output}");
                }
            }
        }
    }

    #[test]
    fn send_record_screens_credentials_before_hashing_effects_and_outcomes() {
        let scratch = scratch("send-record-prehash");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let previous = root.join("previous.json");
        std::fs::write(&previous, "previous record").expect("existing record");
        let sentinel = "short-read-secret";
        std::fs::write(root.join("out/data"), sentinel).expect("read fixture");
        for (goal_name, policy, credential, class) in [
            ("Mixed", "digest", sentinel, "effect result"),
            ("Mixed", "none", sentinel, "effect result"),
            ("Mixed", "digest", "out/data", "effect operands"),
            ("File", "none", "published", "final result"),
            ("File", "none", "published", "precommit result"),
        ] {
            if class == "precommit result" {
                std::fs::remove_file(root.join("out/report")).expect("remove committed fixture");
                std::fs::create_dir(root.join("out/report")).expect("force publication failure");
            }
            let config = config_text(4, 2, "", "").replace("write =", "read = [\"out\"]\nwrite =")
                + &format!("[effects.record]\nread = \"{policy}\"\n");
            let config = ProjectConfig::parse(&config, "velme.toml").expect("config");
            save_approval(root, &config, &["events:POST"]);
            let host = preflight(root, &config, |_| None);
            let mut handler = Outbound::new(host, Ok(None), goal_name.into());
            handler.connector = Box::new(FixedResponse {
                response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
                writes: Arc::default(),
            });
            let goal = goal_id(&program, goal_name);
            let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
            let meta = velme_runtime::RecordMeta {
                goal: goal_name,
                execution_id: velme_runtime::execution_id_of(&program, &registry, goal).expect("execution ID"),
                config: &config.effects,
                fetch_auth: &config.fetch_auth,
                send: &config.send,
                policy: velme_runtime::RecordPolicy::of(&config.effects),
            };
            let mut options = with_live(Options::default(), root, &config, Arc::new(handler));
            options.record_events = true;
            options.record_policy = meta.policy;
            options.fetch_credentials = velme_runtime::FetchCredentials::new(Default::default(), Default::default())
                .with_mixed_screening([("bound".into(), credential.into())]);
            let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
            assert_eq!(run.outcome.is_err(), class == "precommit result", "{class}");
            if class.starts_with("effect") {
                assert!(run.record_events.iter().all(|event| event.op != "read_text"));
            }
            // Round 2: the runtime writer must suppress unsafe records even without an explicit caller check.
            let error = crate::record::write(&previous, &velme_runtime::HostFiles::default(), |out| {
                velme_runtime::write_record(&run, &meta, out)
            })
            .expect_err(class)
            .to_string();
            assert!(error.contains(class) && !error.contains(credential), "{error}");
            assert_eq!(
                std::fs::read_to_string(&previous).expect("previous record"),
                "previous record"
            );
        }
    }

    #[test]
    fn ac_run_41_trace_only_screens_read_and_fetch_before_hashing() {
        use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};

        #[derive(Debug)]
        struct WithFetch(Arc<dyn EffectHandler>, &'static str);
        impl EffectHandler for WithFetch {
            fn perform_with_stop(
                &self,
                path: &[InvocationStep],
                ordinal: u64,
                op: &str,
                args: &[Value],
                stop: &StopCheck<'_>,
            ) -> EffectOutcome {
                if op == "fetch_text" {
                    assert_eq!(args, [Value::text("https://fetch.example/data")]);
                    return EffectOutcome {
                        result: Ok(Value::text(self.1)),
                        retries: 0,
                        proxied: false,
                    };
                }
                self.0.perform_with_stop(path, ordinal, op, args, stop)
            }
        }

        let scratch = scratch("send-trace-prehash");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let config = config_text(4, 2, "", "").replace("write =", "read = [\"out\"]\nwrite =")
            + "\n[effects.record]\nread = \"digest\"\nfetch = \"digest\"\n";
        let config = ProjectConfig::parse(&config, "velme.toml").expect("config");
        save_approval(root, &config, &["events:POST"]);
        let sentinel = "trace-only-credential";
        for (goal_name, op, operand) in [
            ("Mixed", "read_text", "out/data"),
            ("FetchMixed", "fetch_text", "https://fetch.example/data"),
        ] {
            let goal = goal_id(&program, goal_name);
            let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
            for credential in [None, Some(sentinel), Some(operand)] {
                let mut handler = Outbound::new(preflight(root, &config, |_| None), Ok(None), goal_name.into());
                handler.connector = Box::new(FixedResponse {
                    response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
                    writes: Arc::default(),
                });
                std::fs::write(root.join("out/data"), sentinel).expect("read fixture");
                let mut options = with_live(Options::default(), root, &config, Arc::new(handler));
                options.effects = Arc::new(WithFetch(options.effects, sentinel));
                options.keep_events = true;
                options.record_policy = velme_runtime::RecordPolicy::of(&config.effects);
                if let Some(credential) = credential {
                    options.fetch_credentials =
                        velme_runtime::FetchCredentials::new(Default::default(), Default::default())
                            .with_mixed_screening([("bound".into(), credential.into())]);
                }
                let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
                assert!(matches!(run.outcome, Ok(Value::Boolean(true))), "{:?}", run.outcome);
                let trace = serde_json::to_value(run.trace(FILE)).expect("trace JSON");
                let shown = trace.to_string();
                let canonical = serde_json::to_string(sentinel).expect("canonical text");
                let digest = velme_ir::Fingerprint::of_bytes(canonical.as_bytes()).to_string();
                let events = &trace["goal"]["effects"];
                let event = events.as_array().into_iter().flatten().find(|event| event["op"] == op);
                if credential.is_some() {
                    assert!(event.is_none() && !shown.contains(&digest), "{op}: {shown}");
                } else {
                    let event = event.expect("unscreened event");
                    assert!(event.to_string().contains(&digest), "{op}: {event}");
                    assert!(
                        event.to_string().contains(&format!("\"bytes\":{}", canonical.len())),
                        "{event}"
                    );
                }
            }
        }
    }

    #[test]
    fn ac_cli_38_record_overflow_keeps_the_previous_record_and_committed_output() {
        let scratch = scratch("record-overflow");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("config");
        let goal = goal_id(&program, "File");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
        let grants = Arc::new(Grants::new(config.effects.clone(), root.to_path_buf()));
        let run = run_goal(
            &program,
            goal,
            source,
            &registry,
            Vec::new(),
            Options::default().with_effects(grants, 0, 0),
        );
        assert!(run.outcome.is_ok());
        let meta = velme_runtime::RecordMeta {
            goal: "File",
            execution_id: velme_runtime::execution_id_of(&program, &registry, goal).expect("execution ID"),
            config: &config.effects,
            fetch_auth: &config.fetch_auth,
            send: &config.send,
            policy: velme_runtime::RecordPolicy::of(&config.effects),
        };
        let record = || velme_runtime::prepare_record(&run, &meta).expect("checked record");
        let mut expected = Vec::new();
        record().write(&mut expected).expect("serialize");
        assert_eq!(expected.last(), Some(&b'\n'));
        let path = root.join("previous.json");
        std::fs::write(&path, "previous record").expect("existing record");
        let error = crate::record::write(&path, &velme_runtime::HostFiles::default(), |out| {
            record().write_with_limit(out, expected.len() - 1)
        })
        .expect_err("the trailing newline counts");
        let diagnostic = crate::record::write_diagnostic("previous.json".into(), &error);
        assert_eq!(diagnostic.code.as_str(), "VL0901");
        assert_eq!(
            std::fs::read_to_string(&path).expect("previous record"),
            "previous record"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("out/report")).expect("committed output"),
            "published"
        );
        assert!(std::fs::read_dir(root).expect("project").all(|entry| {
            !entry
                .expect("project entry")
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        crate::record::write(&path, &velme_runtime::HostFiles::default(), |out| {
            record().write_with_limit(out, expected.len())
        })
        .expect("record at the exact limit");
        assert_eq!(std::fs::read(&path).expect("record"), expected);
    }

    #[test]
    fn send_record_omits_the_private_url_and_approval_pin() {
        let scratch = scratch("send-record-pin");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let config = ProjectConfig::parse(
            r#"[effects.send]
alerts = { origin = "https://hooks.example.net", path = "/hooks/{secret_path}", methods = ["POST"], secret = "hook", as = "url" }
"#,
            "velme.toml",
        )
        .expect("private URL configuration");
        let private_url = "https://hooks.example.net/hooks/private-path-sentinel";
        let routes = std::collections::BTreeMap::from([("alerts".into(), private_url.into())]);
        let pairs = approval::select_pairs(&["alerts:POST".into()], &config).expect("unattended pair");
        let store = approval_store(root);
        approval::save(&store, root, &config, pairs, &routes).expect("save pinned approval");
        let approval = std::fs::read_to_string(store).expect("approval file");
        let approval: toml::Table = toml::from_str(&approval).unwrap_or_else(|_| panic!("invalid approval TOML"));
        let entry = approval
            .values()
            .filter_map(toml::Value::as_str)
            .find_map(|entry| entry.strip_prefix("send/1:"))
            .expect("saved pinned grant");
        let entry: serde_json::Value = serde_json::from_str(entry).expect("saved grant JSON");
        let pin = entry["pins"]["alerts"].as_str().expect("route pin");
        let host = preflight(root, &config, |_| Some(private_url.into()));
        let writes = Arc::default();
        let mut handler = Outbound::new(host, Ok(None), "Hook".into());
        handler.connector = Box::new(FixedResponse {
            response: b"HTTP/1.1 204\r\n\r\n".to_vec(),
            writes: Arc::clone(&writes),
        });
        let handler = Arc::new(handler);
        let goal = goal_id(&program, "Hook");
        let lock = Lock::read(root).expect("read lock").expect("project lock");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
        let mut options = with_live(Options::default(), root, &config, handler);
        options.record_events = true;
        let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
        assert!(run.outcome.is_ok());
        let record = record_run(&run, &program, &registry, goal, "Hook", &config);
        let bytes = record.to_string();
        let wire = writes.lock().expect("wire writes");
        assert!(
            std::str::from_utf8(&wire)
                .expect("HTTP request text")
                .contains("/hooks/private-path-sentinel")
        );
        for sentinel in [private_url, "private-path-sentinel", pin, "pin_check", "pins"] {
            assert!(!bytes.contains(sentinel), "private transport data persisted");
        }
        let path = root.join("hook.json");
        std::fs::write(path, bytes).expect("write screened record");
        let (code, output) = replay_file(root, &ProjectConfig::default(), "Hook", "hook.json", false);
        assert_eq!(code, 0, "{output}");
    }

    fn request_blocks(output: &str, heading: &str) -> Vec<(String, Vec<String>)> {
        let mut blocks = output
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let request = line.strip_prefix(heading)?;
                let (identity, _) = request.split_once(" (")?;
                let lines = output
                    .lines()
                    .skip(index + 1)
                    .take_while(|line| line.starts_with("  "))
                    .filter(|line| !line.contains("Later checks cannot undo") && !line.trim_start().starts_with("b3:"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                Some((identity.to_owned(), lines))
            })
            .collect::<Vec<_>>();
        blocks.sort();
        blocks
    }

    fn assert_report_indices(requests: &[serde_json::Value]) {
        let mut identities = std::collections::BTreeSet::new();
        let mut attempts = Vec::new();
        for (encounter, request) in requests.iter().enumerate() {
            assert_eq!(request["encounter_index"], encounter);
            assert!(identities.insert((request["invocation"].to_string(), request["ordinal"].as_u64())));
            if let Some(attempt) = request.get("attempt_index") {
                attempts.push(attempt.as_u64().expect("numeric attempt"));
            }
        }
        attempts.sort_unstable();
        assert!(
            attempts
                .into_iter()
                .enumerate()
                .all(|(expected, attempt)| attempt == expected as u64)
        );
    }

    #[test]
    fn staged_consent_distinguishes_an_unreached_gate_from_an_empty_batch() {
        let scratch = scratch("staged-approval-states");
        let root = &scratch.0.join("project");
        install_batch(root, false);
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("configuration");
        save_approval(root, &config, &[]);

        for (goal, state, reason, publication, prepared, open_failed) in [
            ("BeforeGate", "not_reached", None, "not_started", 1, false),
            ("Empty", "not_needed", None, "committed", 0, false),
            ("Empty", "not_needed", None, "committed", 0, true),
            ("Main", "unavailable", Some("unavailable"), "not_started", 2, false),
            ("Main", "unavailable", Some("failed"), "not_started", 2, true),
            ("Main", "declined", None, "not_started", 2, false),
        ] {
            let open_terminal: fn() -> TerminalOpen = if open_failed {
                || Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                || Ok(None)
            };
            let (code, shown) = invoke(
                "run",
                root,
                &config,
                goal,
                &["--json"],
                open_terminal,
                |host, terminal, goal| {
                    let mut handler = Outbound::new(host, terminal, goal);
                    handler.connector = Box::new(NoDial);
                    if state == "declined" {
                        attach_terminal(&mut handler, b"no\n", None);
                    }
                    handler
                },
            );
            assert_eq!(code == 0, state == "not_needed", "{shown}");
            let envelope: serde_json::Value = serde_json::from_str(&shown).expect("JSON report");
            velme_test_support::schema::assert_cli_envelope(&envelope);
            let result = &envelope["results"][0];
            let approval = &result["outbound"]["approval"];
            assert_eq!(approval["state"], state);
            assert_eq!(approval.get("reason").and_then(serde_json::Value::as_str), reason);
            assert_eq!(result["local_publication"], publication);
            let requests = result["outbound"]["requests"].as_array().expect("requests");
            assert_eq!(requests.len(), prepared);
            assert_report_indices(requests);
            for request in requests {
                assert_eq!(request["state"], "not_sent");
                assert!(request["authority"].is_null());
                assert!(request.get("attempt_index").is_none());
            }
        }
    }

    #[test]
    fn trace_preserves_minimal_preparation_refusals_and_typed_prepared_refusals() {
        let scratch = scratch("send-trace-refusals");
        let root = &scratch.0.join("project");
        install_batch(root, false);
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("configuration");
        save_approval(root, &config, &[]);
        for (goal, expected) in [("Invalid", "VL0803"), ("Erase", "VL0805")] {
            let (code, shown) = invoke(
                "trace",
                root,
                &config,
                goal,
                &["--json"],
                || Ok(None),
                |host, terminal, goal| {
                    assert!(matches!(terminal, Ok(None)));
                    let mut handler = Outbound::new(host, terminal, goal);
                    handler.connector = Box::new(NoDial);
                    handler
                },
            );
            assert_ne!(code, 0, "{shown}");
            let envelope: serde_json::Value = serde_json::from_str(&shown).expect("JSON trace");
            velme_test_support::schema::assert_cli_envelope(&envelope);
            let result = &envelope["results"][0];
            let event = &result["trace"]["goal"]["effects"][0];
            assert_eq!(event["failure"]["code"], expected, "{event}");
            if goal == "Invalid" {
                assert_eq!(
                    event,
                    &json!({"path":[],"ordinal":0,"op":"notify","failure":{"code":expected}})
                );
                assert_eq!(result["outbound"]["requests"], json!([]));
            } else {
                assert_eq!(event["failure"]["reason"], "unavailable");
                let request = &result["outbound"]["requests"][0];
                for (event_key, report_key) in [
                    ("path", "invocation"),
                    ("ordinal", "ordinal"),
                    ("op", "operation"),
                    ("mode", "mode"),
                    ("method", "method"),
                    ("label", "label"),
                    ("encounter_index", "encounter_index"),
                    ("request_digest", "request_digest"),
                ] {
                    assert_eq!(event[event_key], request[report_key]);
                }
                let canonical = br#"["request","DELETE","events",{"id":{"kind":"uint","value":3}},"{\"id\":3}",null]"#;
                assert_eq!(event["request_bytes"], canonical.len());
                assert_eq!(
                    event["request_digest"],
                    format!("b3:{}", blake3::hash(canonical).to_hex())
                );
                for field in ["args", "args_digest", "body", "substitutions", "stopped"] {
                    assert!(event.get(field).is_none(), "{event}");
                }
            }
        }
    }

    #[test]
    fn prepared_stop_and_dispatch_facts_survive_report_draining() {
        use velme_runtime::{EventFailure, EventResult};
        let scratch = scratch("send-trace-stop");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let goal = goal_id(&program, "Erase");
        let lock = Lock::read(root).expect("lock").expect("installed");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(root)).expect("registry");
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("configuration");
        save_approval(root, &config, &["events:DELETE"]);
        for (wall_ms, expected_stop) in [(20, true), (100, false)] {
            let clock = Arc::new(StepClock {
                base: Instant::now(),
                milliseconds: 0.into(),
            });
            let mut handler = Outbound::new(preflight(root, &config, |_| None), Ok(None), "Erase".into());
            let transport_clock = clock.clone();
            handler.clock = Box::new(move || transport_clock.instant());
            handler.connector = Box::new(TimedReplies {
                clock: clock.clone(),
                resolutions: Arc::default(),
                writes: Arc::default(),
            });
            let handler = Arc::new(handler);
            let mut options = with_live(Options::default(), root, &config, handler.clone());
            options.keep_events = true;
            options.clock = clock;
            options.max_wall_clock = Duration::from_millis(wall_ms);
            let run = run_goal(&program, goal, source, &registry, vec![], options);
            let report = serde_json::to_value(handler.report()).expect("outbound report");
            assert_report_indices(report["requests"].as_array().expect("requests"));
            let execution = run.send_execution.as_ref().expect("retained facts");
            assert_eq!(
                execution.dispatch,
                vec![DispatchFact {
                    encounter_index: 0,
                    attempt_index: Some(0),
                    unattended_charge: true,
                    state: if expected_stop {
                        Delivery::NotSent
                    } else {
                        Delivery::Acknowledged
                    },
                    status: (!expected_stop).then_some(204),
                    authority: Some(Authority::Unattended),
                    reason: None,
                    staged_index: None,
                }]
            );
            let event = &run.record_events[0];
            let mut record = record_run(&run, &program, &registry, goal, "Erase", &config);
            if expected_stop {
                // A later gate-closed effect in the stopped record need not be reached during replay.
                let mut later_event = record["events"][0].clone();
                let mut later_receipt = record["send_outcomes"][0].clone();
                later_event["ordinal"] = json!(1);
                later_event["encounter_index"] = json!(1);
                later_event.as_object_mut().expect("event fields").remove("stopped");
                later_event["failure"] = json!({"kind": "send_refused", "code": "VL0805", "reason": "gate_closed"});
                later_receipt["ordinal"] = json!(1);
                later_receipt["encounter_index"] = json!(1);
                later_receipt["historical_delivery"] = json!({
                    "state": "not_sent", "authority": null, "unattended_charge": false, "reason": "gate_closed",
                });
                record["events"].as_array_mut().expect("events").push(later_event);
                record["send_outcomes"]
                    .as_array_mut()
                    .expect("receipts")
                    .push(later_receipt);
            }
            let handler = Arc::new(run_record(&record).expect("decodable record").handler(&program, None));
            let mut replayed = run_goal(
                &program,
                goal,
                source,
                &registry,
                vec![],
                handler.options(Options::default()).expect("replay options"),
            );
            handler.finish(&mut replayed).expect("matching replay");
            if expected_stop {
                assert_eq!(run_code(&replayed), run_code(&run));
                let history = handler.historical_send_details().expect("human replay history");
                assert_eq!(history["send_outcomes"][0]["substitutions"]["state"], "available");
                assert_eq!(
                    history["send_outcomes"][1]["substitutions"],
                    json!({"state": "unavailable"})
                );
                assert_eq!(history["send_outcomes"][1]["label"], "events");
                assert_eq!(
                    history["send_outcomes"][1]["request_digest"],
                    record["send_outcomes"][1]["request_digest"]
                );
            } else {
                assert_eq!(
                    replayed.outcome.as_ref().expect("replayed outcome"),
                    run.outcome.as_ref().expect("live outcome")
                );
            }
            assert_eq!(replayed.record_events[0].outcome, event.outcome);
            if expected_stop {
                reject_record(&record, "/outcome/code", json!("VL0608"), "precommit result");
            }
            let trace = run.trace(FILE).to_json();
            let rendered = &trace["goal"]["effects"][0];
            if expected_stop {
                assert_eq!(run_code(&run), "VL0603");
                assert_eq!(event.outcome, Err(EventFailure::SendStopped));
                assert_eq!(rendered["stopped"], true);
                assert!(rendered.get("failure").is_none());
                let closure = execution.gate_closure.as_ref().expect("first required failure");
                assert!(closure.path.is_empty());
                assert_eq!(closure.next_encounter_index, 1);
            } else {
                let value = run.outcome.as_ref().expect("successful goal");
                assert!(
                    matches!(&event.outcome, Ok(EventResult::SendResponse { value: retained, .. }) if retained == value)
                );
                assert_eq!(rendered["status"], 204);
                assert!(rendered["digest"]["digest"].is_string());
                assert!(rendered.get("result").is_none());
                assert!(execution.gate_closure.is_none());
            }
        }
    }

    #[test]
    fn ac_cli_52_preview_matches_consent_and_quiet_reports_keep_saved_files() {
        let scratch = scratch("cli-report");
        let root = &scratch.0.join("project");
        install_batch(root, false);
        let file = root.join("out/report");
        std::fs::write(&file, "old").expect("original");
        let config = ProjectConfig::parse(&config_text(4, 2, "", ""), "velme.toml").expect("configuration");
        save_approval(root, &config, &[]);

        let (code, json) = command(root, &config, "Main", &["--dry-run", "--json"], |_, _, _| {
            panic!("preview cannot dial")
        });
        assert_eq!(code, 0);
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let trust = &doc["results"][0]["trust"];
        assert_eq!(trust["effective_limits"]["send_max_ops"], 4);
        // P9d3 R1 F4/F5: preview has a send ceiling but never dispatches.
        assert!(
            trust["grants"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| !v.as_str().unwrap().starts_with("send:"))
        );
        let (code, staged_preview) = command(root, &config, "Main", &["--dry-run"], |_, _, _| {
            panic!("preview cannot dial")
        });
        assert_eq!(code, 0);
        assert_eq!(std::fs::read_to_string(&file).expect("preview cannot publish"), "old");

        let (code, immediate_preview) = command(root, &config, "Erase", &["--dry-run"], |_, _, _| {
            panic!("preview cannot dial")
        });
        assert_ne!(code, 0, "preview stops at the immediate request");
        let mut immediate_consent = None;
        let (code, refused) = command(root, &config, "Erase", &[], |host, _, goal| {
            let mut handler = Outbound::new(host, Ok(None), goal);
            handler.connector = Box::new(NoDial);
            immediate_consent = Some(attach_terminal(&mut handler, b"no\n", None));
            handler
        });
        assert_ne!(code, 0);
        assert!(
            refused.contains("not sent") && refused.contains("declined"),
            "{refused}"
        );
        let terminal = immediate_consent
            .as_ref()
            .expect("immediate terminal")
            .lock()
            .expect("terminal output");
        assert!(terminal.contains("Later checks cannot undo this request."));
        assert!(terminal.contains("DELETE events") && terminal.contains("Path /events/3"));
        assert_eq!(
            request_blocks(&terminal, "Request "),
            request_blocks(&immediate_preview, "Preview ")
        );

        for json in [false, true] {
            let mut reference = None;
            for jobs in ["1", "8"] {
                std::fs::write(&file, "old").expect("original");
                let mut flags = vec!["--jobs", jobs];
                if json {
                    flags.push("--json");
                }
                let mut consent = None;
                let dialed = Arc::new(Mutex::new(Vec::new()));
                let (code, shown) = command(root, &config, "Main", &flags, |host, _, goal| {
                    let mut handler = Outbound::new(host, Ok(None), goal);
                    handler.connector = Box::new(Published {
                        file: file.clone(),
                        dialed: dialed.clone(),
                    });
                    consent = Some(attach_terminal(&mut handler, b"yes\n", Some(file.clone())));
                    handler
                });
                assert_ne!(code, 0);
                assert_eq!(
                    std::fs::read_to_string(&file).expect("saved after failed dispatch"),
                    "published"
                );
                let terminal = consent
                    .as_ref()
                    .expect("batch terminal")
                    .lock()
                    .expect("terminal output");
                assert!(terminal.contains("local files staged: yes"));
                assert!(
                    terminal.find("Path /events/2").expect("root request")
                        < terminal.find("Path /events/1").expect("child request")
                );
                assert_eq!(
                    request_blocks(&terminal, "Request "),
                    request_blocks(&staged_preview, "Preview ")
                );
                if json {
                    let output: serde_json::Value = serde_json::from_str(&shown).expect("JSON report");
                    velme_test_support::schema::assert_cli_envelope(&output);
                    let result = &output["results"][0];
                    assert_eq!(result["saved"], json!([{"path":"out/report"}]));
                    assert_eq!(result["local_publication"], "committed");
                    assert_eq!(result["outbound"]["approval"]["state"], "confirmed");
                    let requests = result["outbound"]["requests"].as_array().expect("requests");
                    assert_eq!(requests.len(), 2);
                    assert_report_indices(requests);
                    assert_eq!(requests[0]["encounter_index"], 0);
                    assert_eq!(requests[0]["substitutions"]["id"], json!({"kind":"uint","value":1}));
                    assert_eq!(requests[0]["state"], "not_sent");
                    assert!(requests[0].get("attempt_index").is_none());
                    assert_eq!(requests[1]["encounter_index"], 1);
                    assert_eq!(requests[1]["substitutions"]["id"], json!({"kind":"uint","value":2}));
                    assert_eq!(requests[1]["state"], "rejected");
                    assert_eq!(requests[1]["status"], 503);
                    assert_eq!(requests[1]["attempt_index"], 0);
                } else {
                    assert!(shown.contains("Saved out/report"), "{shown}");
                    assert!(shown.contains("Local publication: committed"), "{shown}");
                    assert!(shown.contains("Staged outbound approval: confirmed"), "{shown}");
                    assert!(
                        shown.find("Path /events/1").expect("first encountered")
                            < shown.find("Path /events/2").expect("second encountered")
                    );
                    assert!(shown.contains("not sent") && shown.contains("rejected"));
                    assert!(shown.contains("Check the service before running again."));
                }
                if let Some(reference) = &reference {
                    assert_eq!(reference, &shown);
                } else {
                    reference = Some(shown);
                }
            }
        }
    }

    #[test]
    fn consent_redacts_a_goal_named_after_a_bound_bearer_credential_in_both_modes() {
        let scratch = scratch("prompt-credential");
        let root = &scratch.0.join("project");
        let (source, program) = install_batch(root, false);
        let (goal, registry) = load(root, &program);
        let config = ProjectConfig::parse(
            &config_text(4, 2, r#", secret = "shared", as = "bearer""#, ""),
            "velme.toml",
        )
        .expect("bearer binding");
        save_approval(root, &config, &[]);
        for immediate in [true, false] {
            let goal_name = if immediate { "Erase" } else { "Main" };
            let host = preflight(root, &config, |key| {
                assert_eq!(key, "VELME_SECRET_SHARED");
                Some(goal_name.into())
            });
            let mut handler = Outbound::new(host, Ok(None), goal_name.into());
            handler.connector = Box::new(NoDial);
            let shown = attach_terminal(&mut handler, b"no\n", None);
            if immediate {
                let args = ["events", "DELETE", r#"{"id":3}"#, ""].map(Value::text);
                let call = Invocation {
                    path: &[],
                    ordinal: 0,
                    operation: send::REQUEST,
                    args: &args,
                    gate_closed: false,
                };
                let answer = handler.perform(
                    call,
                    Stop {
                        check: &|| false,
                        deadline: None,
                    },
                );
                assert_eq!(answer.result.expect_err("declined").code().as_str(), "VL0805");
            } else {
                let options = with_live(Options::default(), root, &config, Arc::new(handler));
                let result = run_goal(&program, goal, source, &registry, Vec::new(), options);
                assert_eq!(run_code(&result), "VL0805");
            }
            let shown = shown.lock().expect("terminal output");
            assert!(shown.contains("«shared»"), "{shown}");
            assert!(!shown.contains(goal_name), "{shown}");
        }
    }
}

#[cfg(unix)]
impl Terminal for std::fs::File {
    fn available(&self) -> bool {
        foreground(self).is_ok()
    }

    fn show(&mut self, text: &str, deadline: &Deadline<'_>) -> io::Result<()> {
        use io::Write as _;
        use rustix::event::PollFlags;
        let mut bytes = text.as_bytes();
        while !bytes.is_empty() {
            foreground(self)?;
            crate::secrets::transport::poll(self, PollFlags::OUT, deadline)?;
            match terminal_io(self, |mut file| file.write(bytes)) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = bytes.get(n..).ok_or(io::ErrorKind::InvalidData)?,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        terminal_io(self, |mut file| file.flush())
    }

    fn discard(&mut self) -> io::Result<()> {
        terminal_io(self, |file| {
            rustix::termios::tcflush(file, rustix::termios::QueueSelector::IFlush).map_err(Into::into)
        })
    }

    fn byte(&mut self, deadline: &Deadline<'_>) -> io::Result<Option<u8>> {
        use io::Read as _;
        use rustix::event::PollFlags;
        let mut byte = [0];
        loop {
            foreground(self)?;
            crate::secrets::transport::poll(self, PollFlags::IN, deadline)?;
            match terminal_io(self, |mut file| file.read(&mut byte)) {
                Ok(count) => return Ok((count != 0).then_some(byte[0])),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(unix)]
fn foreground(file: &std::fs::File) -> io::Result<()> {
    if rustix::termios::tcgetpgrp(file)? == rustix::process::getpgrp() {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[cfg(unix)]
fn terminal_io<T>(file: &std::fs::File, operation: impl FnOnce(&std::fs::File) -> io::Result<T>) -> io::Result<T> {
    let _mask = JobControlMask::block()?;
    foreground(file)?;
    let result = operation(file);
    foreground(file)?;
    result
}

#[cfg(unix)]
struct JobControlMask(libc::sigset_t);

#[cfg(unix)]
impl JobControlMask {
    #[allow(unsafe_code)] // The workspace has no wrapper for the POSIX thread signal mask.
    fn block() -> io::Result<Self> {
        use std::mem::MaybeUninit;
        let mut blocked = MaybeUninit::uninit();
        let mut previous = MaybeUninit::uninit();
        // SAFETY: sigemptyset initializes blocked before use. pthread_sigmask initializes previous on success.
        unsafe {
            if libc::sigemptyset(blocked.as_mut_ptr()) != 0
                || libc::sigaddset(blocked.as_mut_ptr(), libc::SIGTTIN) != 0
                || libc::sigaddset(blocked.as_mut_ptr(), libc::SIGTTOU) != 0
            {
                return Err(io::Error::last_os_error());
            }
            let error = libc::pthread_sigmask(libc::SIG_BLOCK, blocked.as_ptr(), previous.as_mut_ptr());
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            Ok(Self(previous.assume_init()))
        }
    }
}

#[cfg(unix)]
impl Drop for JobControlMask {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: this guard remains on the calling thread and holds its initialized previous mask.
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut()) };
    }
}

#[cfg(all(test, unix))]
#[test]
#[allow(unsafe_code)]
fn consent_terminal_io_masks_job_control_signals_and_restores_the_thread_mask() {
    fn job_control_is_blocked() -> (bool, bool) {
        let mut mask = std::mem::MaybeUninit::uninit();
        // SAFETY: a null input leaves the mask unchanged and success initializes the output.
        unsafe {
            let code = libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), mask.as_mut_ptr());
            assert_eq!(code, 0);
            let mask = mask.assume_init();
            (
                libc::sigismember(&mask, libc::SIGTTIN) == 1,
                libc::sigismember(&mask, libc::SIGTTOU) == 1,
            )
        }
    }

    let before = job_control_is_blocked();
    {
        let _guard = JobControlMask::block().expect("mask job-control signals");
        assert_eq!(job_control_is_blocked(), (true, true));
    }
    assert_eq!(job_control_is_blocked(), before);
}

#[cfg(not(unix))]
impl Terminal for std::fs::File {
    fn show(&mut self, _: &str, _: &Deadline<'_>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn discard(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn byte(&mut self, _: &Deadline<'_>) -> io::Result<Option<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn consent_description(request: &Request, body: Option<SendBody<'_>>, goal: &str) -> String {
    let mut shown = String::new();
    describe(request, "Request", &mut shown, goal);
    if let Some(body) = body {
        let _ = writeln!(shown, "  {}, {} bytes", body.media_type(), body.as_str().len());
        let _ = writeln!(shown, "  | \"{}\"", body.as_str().escape_debug());
    } else {
        shown.push_str("  No body\n");
    }
    if request.mode == "immediate" {
        shown.push_str("  Later checks cannot undo this request.\n");
    }
    shown
}

fn describe(request: &Request, heading: &str, shown: &mut String, goal: &str) {
    let destination = &request.destination;
    let path = preview::invocation_name(goal, &request.invocation);
    let _ = writeln!(
        shown,
        "{heading} {} {} ({} {}, encounter {}, operation {} {})",
        destination.method.as_str(),
        destination.label,
        path,
        request.mode,
        request.encounter_index,
        request.ordinal,
        request.operation,
    );
    let _ = writeln!(
        shown,
        "  Origin {}, template {}",
        destination.origin, destination.template
    );
    for (name, value) in &destination.substitutions {
        let _ = writeln!(shown, "  {name} = {}", serde_json::to_string(value).unwrap_or_default());
    }
    if let Some(path) = &destination.public_path {
        let _ = writeln!(shown, "  Path {path}");
    } else {
        shown.push_str("  Private route verified\n");
    }
    let _ = writeln!(shown, "  {}", request.request_digest);
}

impl Report {
    pub fn render(&self, goal: &str, failed: bool) -> String {
        let mut shown = String::new();
        let _ = writeln!(shown, "Staged outbound approval: {}", self.approval.as_str());
        if let Approval::Unavailable { reason } = self.approval {
            let _ = writeln!(shown, "Staged consent reason: {}", reason.as_str());
        }
        for request in &self.requests {
            describe(request, "Outbound", &mut shown, goal);
            let state = if failed
                && request.mode == "immediate"
                && matches!(request.state, Delivery::Acknowledged | Delivery::Rejected)
            {
                if request.state == Delivery::Rejected {
                    "rejected, already sent"
                } else {
                    "already sent"
                }
            } else {
                delivery_text(request.state)
            };
            let _ = write!(shown, "  {state}");
            if let Some(status) = request.status {
                let _ = write!(shown, ", HTTP {status}");
            }
            if let Some(index) = request.attempt_index {
                let _ = write!(shown, ", attempt {index}");
            }
            if let Some(authority) = request.authority {
                let _ = write!(shown, ", {}", authority_text(authority));
            }
            if let Some(reason) = request.reason {
                let _ = write!(shown, " ({})", reason.as_str());
            }
            shown.push('\n');
            if request.state == Delivery::Unknown {
                let _ = writeln!(shown, "  Delivery to `{}` is uncertain.", request.destination.label);
            }
            if matches!(request.state, Delivery::Rejected | Delivery::Unknown) {
                shown.push_str("  Check the service before running again.\n");
            }
        }
        shown
    }
}
