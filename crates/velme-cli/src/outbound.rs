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
    FetchCredentials, GoalRun, SendEvent,
    send::{Approval, ApprovalUnavailable, DispatchFact, Invocation, LiveSend, SendAnswer, SendRefusal, Stop},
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
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Acknowledged,
    Rejected,
    Unknown,
    NotSent,
}

impl Delivery {
    fn as_str(self) -> &'static str {
        match self {
            Self::Acknowledged => "acknowledged",
            Self::Rejected => "rejected",
            Self::Unknown => "delivery uncertain",
            Self::NotSent => "not sent",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Authority {
    Unattended,
    Confirmed,
}

impl Authority {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unattended => "unattended",
            Self::Confirmed => "confirmed",
        }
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
            let canonical = velme_ir::to_canonical_string(&(
                call.operation,
                method,
                label,
                &wire.display().substitutions,
                route,
                body.map(SendBody::as_str),
            ))
            .map_err(|_| Error::Builtin(velme_builtins::Error::Internal))?;
            Ok::<_, Failure>((wire, body, canonical))
        })();
        let (wire, body, canonical) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return SendAnswer {
                    result: Err(error),
                    prepared: None,
                    refusal: None,
                };
            }
        };
        let mut run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let index = run.requests.len();
        let immediate = call.operation == send::REQUEST;
        let mode = if immediate { "immediate" } else { "staged" };
        let destination = wire.display().clone();
        let request_digest = format!("b3:{}", blake3::hash(canonical.as_bytes()).to_hex());
        let event = SendEvent {
            mode,
            method: destination.method,
            label: destination.label.clone(),
            encounter_index: index,
            request_digest: request_digest.clone(),
            request_bytes: canonical.len(),
        };
        let request = Request {
            invocation: preview::invocation(call.path, &self.credentials),
            ordinal: call.ordinal,
            encounter_index: index,
            mode,
            operation: call.operation.to_owned(),
            destination,
            request_digest,
            state: Delivery::NotSent,
            status: None,
            attempt_index: None,
            authority: None,
            reason: None,
            unattended_charge: false,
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
        let mut paths = Vec::new();
        invocation_order(evaluated, &mut Vec::new(), &mut paths);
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
        for item in &batch {
            let request = run
                .requests
                .get_mut(item.index)
                .ok_or(velme_builtins::Error::Internal)?;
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

    fn dispatch_facts(&self) -> (Approval, Vec<DispatchFact>) {
        let run = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let facts = run
            .requests
            .iter()
            .filter(|request| request.attempt_index.is_some() || request.unattended_charge)
            .map(|request| DispatchFact {
                encounter_index: request.encounter_index,
                attempt_index: request.attempt_index,
                unattended_charge: request.unattended_charge,
            })
            .collect();
        (run.approval, facts)
    }
}

fn invocation_order(run: &GoalRun, path: &mut Vec<InvocationStep>, paths: &mut Vec<Vec<InvocationStep>>) {
    paths.push(path.clone());
    for call in &run.calls {
        if let Some(child) = &call.run {
            let length = path.len();
            path.push(InvocationStep::Binding(call.binding.clone()));
            if let Some(index) = call.index {
                path.push(InvocationStep::Index(index));
            }
            invocation_order(child, path, paths);
            path.truncate(length);
        }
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
#[allow(clippy::expect_used, clippy::panic)]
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

    struct Reply {
        bytes: Cursor<&'static [u8]>,
        dialed: Arc<Mutex<Vec<u8>>>,
    }
    impl Read for Reply {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.bytes.read(buffer)
        }
    }
    impl Write for Reply {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.dialed.lock().expect("writes").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Wire for Reply {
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

    const FILE: &str = "send.velme";

    fn install_batch(root: &Path, extra_ordinal: bool) -> (&'static str, velme_sema::hir::Program) {
        use velme_check::calls;

        let source = r#"language: velme/0.5

goal Prepare() -> Boolean:
    effects send
    plan: "Send one."

goal File() -> OutputFile:
    effects write
    plan: "Write a file."

goal Main() -> Boolean:
    effects send, write
    call:
        sent = Prepare()
        file = File()
    plan: "Send two."

goal Erase() -> HttpResponse:
    effects send
    plan: "Send immediately."

goal Empty() -> Boolean:
    effects send
    plan: "No outgoing requests."

goal BeforeGate() -> Boolean:
    effects send
    call:
        prepared = Prepare()
    plan: "Fail after queuing a request."
    check:
        - result == false

goal Invalid() -> Boolean:
    effects send
    plan: "Use an invalid route parameter."
"#;
        std::fs::create_dir_all(root.join("out")).expect("out directory");
        std::fs::write(root.join(FILE), source).expect("goal source");
        let program = program(source);
        let text = json!({"t": "Text"});
        let bool_type = json!({"t": "Boolean"});
        let file_type = json!({"t": "Record", "name": "OutputFile"});
        let file_types = json!({"OutputFile": {"fields": [["path", text], ["text", text]]}});
        let send_types = json!({
            "HttpHeader": {"fields": [["name", text], ["value", text]]},
            "HttpResponse": {"fields": [["status", {"t": "Number"}], ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", text]]}
        });
        let mut all_types = send_types.clone();
        all_types
            .as_object_mut()
            .expect("send types")
            .extend(file_types.as_object().expect("output file types").clone());
        let literal = |value: &str| json!({"kind": "literal", "type": text, "value": value});
        let notify = |path: &str| json!({"kind": "effect", "op": "notify", "args": [literal("events"), literal(path), literal("body")]});
        for (goal, effects, types, output, version, body) in [
            (
                "Prepare",
                json!(["send"]),
                send_types.clone(),
                bool_type.clone(),
                "0.5",
                notify(r#"{"id":1}"#),
            ),
            (
                "File",
                json!(["write"]),
                file_types.clone(),
                file_type,
                "0.4",
                json!({"kind": "record", "type": "OutputFile", "fields": {"path": literal("out/report"), "text": literal("published")}}),
            ),
            (
                "Main",
                json!(["send", "write"]),
                all_types,
                bool_type.clone(),
                "0.5",
                if extra_ordinal {
                    json!({"kind": "let", "bind": [["first", notify(r#"{"id":2}"#)]],
                        "body": notify(r#"{"id":4}"#)})
                } else {
                    notify(r#"{"id":2}"#)
                },
            ),
            (
                "Erase",
                json!(["send"]),
                send_types.clone(),
                json!({"t": "Record", "name": "HttpResponse"}),
                "0.5",
                json!({"kind": "effect", "op": "request",
                    "args": (["events", "DELETE", r#"{"id":3}"#, ""].map(literal))}),
            ),
            (
                "Empty",
                json!(["send"]),
                send_types.clone(),
                bool_type.clone(),
                "0.5",
                json!({"kind": "literal", "type": bool_type, "value": true}),
            ),
            (
                "BeforeGate",
                json!(["send"]),
                send_types.clone(),
                bool_type.clone(),
                "0.5",
                json!({"kind": "literal", "type": bool_type, "value": true}),
            ),
            (
                "Invalid",
                json!(["send"]),
                send_types.clone(),
                bool_type.clone(),
                "0.5",
                notify(r#"{"invalid":2}"#),
            ),
        ] {
            let calls = calls(&program, goal_id(&program, goal)).expect("calls");
            let ir = json!({"ir_version": "0.4", "builtins_version": version, "goal": goal, "effects": effects,
                "types": types, "domains": {}, "inputs": [], "output": output, "calls": calls, "body": body});
            install(root, FILE, &program, &ir.to_string());
        }
        (source, program)
    }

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
                let options = with_live(Options::default().with_jobs(jobs), root, &config, handler.clone());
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
        let execution = run.send_execution.expect("dispatch facts");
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
    }

    struct FixedResponse {
        response: &'static [u8],
        writes: Arc<Mutex<Vec<u8>>>,
    }
    impl Connector for FixedResponse {
        fn resolve(&self, _: &str, _: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            Ok(vec![[8, 8, 8, 8].into()])
        }
        fn open<'a>(&'a self, _: IpAddr, _: &str, _: &'a Deadline<'a>) -> Result<Box<dyn Wire + 'a>, &'static str> {
            Ok(Box::new(Reply {
                bytes: Cursor::new(self.response),
                dialed: self.writes.clone(),
            }))
        }
    }

    fn live_response_cap(root: &Path) {
        let config = ProjectConfig::parse(&config_text(4, 2, "", r#"send_max_response_bytes = 1"#), "velme.toml")
            .expect("response limit");
        save_approval(root, &config, &["events:POST"]);
        let mut handler = Outbound::new(preflight(root, &config, |_| None), Ok(None), "Main".into());
        let writes = Arc::new(Mutex::new(Vec::new()));
        handler.connector = Box::new(FixedResponse {
            response: b"HTTP/1.1 200\r\nContent-Length: 2\r\n\r\nxx",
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
                }]
            );
            let event = &run.record_events[0];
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
                request.state.as_str()
            };
            let _ = write!(shown, "  {state}");
            if let Some(status) = request.status {
                let _ = write!(shown, ", HTTP {status}");
            }
            if let Some(index) = request.attempt_index {
                let _ = write!(shown, ", attempt {index}");
            }
            if let Some(authority) = request.authority {
                let _ = write!(shown, ", {}", authority.as_str());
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
