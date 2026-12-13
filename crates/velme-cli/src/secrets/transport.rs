//! Prepared outbound requests. Only this module holds the exact wire URL.

use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::IpAddr,
    time::{Duration, Instant},
};

use serde::Serialize;

use velme_builtins::{
    effect::StopCheck,
    execution::Error,
    send::{self, CAPABILITY, Method},
};
use velme_runtime::{
    FetchCredentials, ProjectConfig,
    send::{Param, Placement, Route, vet_addresses},
};

use super::{OutboundSnapshot, SendHost};

mod dns;
mod response;
#[cfg(unix)]
mod socket;

pub(crate) use response::Response;

pub(super) fn screening(project: &ProjectConfig, snapshot: &OutboundSnapshot) -> Option<FetchCredentials> {
    let mut additional: Vec<_> = snapshot.original.clone().into_iter().collect();
    for (label, url) in &snapshot.send {
        let destination = project.send.destinations.get(label)?;
        if !destination
            .binding()
            .is_some_and(|binding| binding.placement == Placement::Url)
        {
            continue;
        }
        let (prefix, _) = destination.path().rsplit_once('/')?;
        let suffix = url
            .strip_prefix(destination.origin())?
            .strip_prefix(prefix)?
            .strip_prefix('/')?;
        additional.extend(
            std::iter::once(url.as_str())
                .chain(std::iter::once(suffix))
                .chain(suffix.split('/'))
                .map(|spelling| ("private-route".to_owned(), spelling.to_owned())),
        );
    }
    snapshot
        .fetch
        .clone()
        .unwrap_or_else(|| FetchCredentials::new(BTreeMap::new(), BTreeMap::new()))
        .with_mixed_screening(additional)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SendDisplay {
    pub label: String,
    pub method: Method,
    pub origin: String,
    pub template: String,
    pub substitutions: BTreeMap<String, Substitution>,
    pub public_path: Option<String>,
    pub private_route_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Substitution {
    kind: Param,
    value: serde_json::Value,
}

#[derive(Clone, Copy)]
pub enum SendBody<'a> {
    Json(&'a str),
    Text(&'a str),
}

impl<'a> SendBody<'a> {
    pub fn as_str(self) -> &'a str {
        match self {
            Self::Json(text) | Self::Text(text) => text,
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Json(_) => "application/json",
            Self::Text(_) => "text/plain; charset=utf-8",
        }
    }
}

pub struct PreparedSend {
    display: SendDisplay,
    wire_url: String,
    credential: Option<(String, String)>,
    body: Option<(&'static str, String)>,
}

impl PreparedSend {
    pub fn display(&self) -> &SendDisplay {
        &self.display
    }

    pub fn body(&self) -> Option<SendBody<'_>> {
        self.body.as_ref().map(|(media_type, text)| {
            if *media_type == SendBody::Json("").media_type() {
                SendBody::Json(text)
            } else {
                SendBody::Text(text)
            }
        })
    }

    pub(crate) fn attempt(
        &self,
        immediate: bool,
        body_limit: usize,
        screening: &FetchCredentials,
        deadline: &Deadline<'_>,
        connector: &dyn Connector,
    ) -> Attempt {
        let label = &self.display.label;
        let fail = |reason| Error::effect_failed("send to", label, reason, None);
        let before = || deadline.remaining().map(|_| ()).map_err(|_| fail("the send stopped"));
        let mut started = false;
        let mut may_have_sent = false;
        let answer = (|| {
            before()?;
            let host = self
                .display
                .origin
                .strip_prefix("https://")
                .ok_or_else(|| fail("invalid approved origin"))?;
            // The URL and its credentials came from the same verified snapshot as the display.
            let path = self
                .wire_url
                .strip_prefix(&self.display.origin)
                .ok_or_else(|| fail("invalid approved route"))?;
            check_floor(host)?;
            started = true;
            let addresses = connector.resolve(host, deadline).map_err(fail)?;
            before()?;
            let address = vet_addresses(host, &addresses)?;
            let mut stream = connector.open(address, host, deadline).map_err(fail)?;
            before()?;
            vet_addresses(host, &[address])?;
            let body = self.body.as_ref().map_or("", |(_, body)| body.as_str());
            let mut head = format!(
                "{} {path} HTTP/1.1\r\nHost: {host}\r\nAccept-Encoding: identity\r\nConnection: close\r\nContent-Length: {}\r\n",
                self.display.method.as_str(),
                body.len()
            );
            if let Some((media_type, _)) = &self.body {
                head.push_str(&format!("Content-Type: {media_type}\r\n"));
            }
            if let Some((name, value)) = &self.credential {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            before()?;
            let written = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(body.as_bytes()))
                .and_then(|()| stream.flush());
            may_have_sent = stream.may_have_sent();
            written.map_err(|_| fail("request write failed"))?;
            let screen_location = |location: &str| {
                let resolved = url::Url::parse(&self.wire_url)
                    .and_then(|base| base.join(location))
                    .map_err(|_| "invalid response Location")?;
                if screening.contains_bytes(resolved.as_str().as_bytes()) {
                    return Err(response::REFLECTION);
                }
                Ok(())
            };
            response::read(stream, immediate, body_limit, screening, &screen_location).map_err(fail)
        })();
        Attempt {
            started,
            may_have_sent,
            answer,
        }
    }
}

pub struct Attempt {
    pub started: bool,
    pub may_have_sent: bool,
    pub answer: Result<Response, Error>,
}

fn check_floor(host: &str) -> Result<(), Error> {
    velme_runtime::send::vet_host(host)
}

pub struct Deadline<'a> {
    started: Instant,
    timeout: Duration,
    wait: Duration,
    watchdog: Duration,
    stopped: &'a StopCheck<'a>,
    clock: &'a dyn Fn() -> Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expired {
    Watchdog,
    Wait,
    Attempt,
}

impl<'a> Deadline<'a> {
    pub fn new(started: Instant, timeout: Duration, wait: Duration, stopped: &'a StopCheck<'a>) -> Self {
        Self {
            started,
            timeout,
            wait,
            watchdog: Duration::MAX,
            stopped,
            clock: &Instant::now,
        }
    }

    pub fn with_watchdog(mut self, deadline: Option<Instant>) -> Self {
        self.watchdog = deadline.map_or(Duration::MAX, |deadline| {
            deadline.saturating_duration_since(self.started)
        });
        self
    }

    pub fn with_clock(mut self, clock: &'a dyn Fn() -> Instant) -> Self {
        self.clock = clock;
        self
    }

    pub fn elapsed(&self) -> Duration {
        (self.clock)().saturating_duration_since(self.started)
    }

    fn first(&self) -> (Duration, Expired) {
        if self.watchdog <= self.wait && self.watchdog <= self.timeout {
            (self.watchdog, Expired::Watchdog)
        } else if self.wait <= self.timeout {
            (self.wait, Expired::Wait)
        } else {
            (self.timeout, Expired::Attempt)
        }
    }

    pub fn expired(&self) -> Option<Expired> {
        let (limit, reason) = self.first();
        let stopped = (self.stopped)();
        if stopped && self.watchdog == Duration::MAX {
            return Some(Expired::Watchdog);
        }
        (self.elapsed() >= limit)
            .then_some(reason)
            .or(stopped.then_some(Expired::Watchdog))
    }

    pub(crate) fn remaining(&self) -> io::Result<Duration> {
        if self.expired().is_some() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(self
                .first()
                .0
                .saturating_sub(self.elapsed())
                .max(Duration::from_nanos(1)))
        }
    }

    fn slice(&self) -> io::Result<Duration> {
        self.remaining().map(|time| time.min(Duration::from_millis(10)))
    }
}

fn waiting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

#[cfg(unix)]
pub(crate) fn poll(
    fd: &impl rustix::fd::AsFd,
    flags: rustix::event::PollFlags,
    deadline: &Deadline<'_>,
) -> io::Result<()> {
    use rustix::{
        event::{PollFd, Timespec, poll},
        io::Errno,
    };
    loop {
        let timeout = deadline.slice()?;
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: timeout.subsec_nanos().into(),
        };
        match poll(&mut [PollFd::new(fd, flags)], Some(&timeout)) {
            Ok(n) if n != 0 => return deadline.remaining().map(|_| ()),
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

pub(crate) trait Wire: Read + Write {
    fn may_have_sent(&self) -> bool;
}

pub(crate) trait Connector: Send + Sync {
    fn resolve(&self, host: &str, deadline: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str>;
    fn open<'a>(
        &'a self,
        address: IpAddr,
        host: &str,
        deadline: &'a Deadline<'a>,
    ) -> Result<Box<dyn Wire + 'a>, &'static str>;
}

pub(crate) struct Network;

impl Connector for Network {
    fn resolve(&self, host: &str, deadline: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
        dns::resolve(host, deadline)
    }

    fn open<'a>(
        &'a self,
        _address: IpAddr,
        _host: &str,
        _deadline: &'a Deadline<'a>,
    ) -> Result<Box<dyn Wire + 'a>, &'static str> {
        #[cfg(unix)]
        return socket::open(_address, _host, _deadline);
        #[cfg(not(unix))]
        Err("send transport is unavailable")
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    struct Stub<'a> {
        log: Mutex<Vec<String>>,
        sent: Mutex<Vec<u8>>,
        reply: &'static [u8],
        stop_in_dns: Option<&'a AtomicBool>,
        stop_in_write: Option<&'a AtomicBool>,
        slow_body: bool,
    }

    struct Connection<'a, 'b> {
        stub: &'a Stub<'a>,
        input: Cursor<&'static [u8]>,
        deadline: &'b Deadline<'b>,
    }

    impl io::Read for Connection<'_, '_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.stub.slow_body && self.input.position() == self.stub.reply.len() as u64 {
                std::thread::sleep(Duration::from_millis(20));
                self.deadline.remaining()?;
            }
            if self.stub.reply.is_empty() {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            self.input.read(out)
        }
    }

    impl io::Write for Connection<'_, '_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(stop) = self.stub.stop_in_write {
                stop.store(true, Ordering::Relaxed);
            }
            self.deadline.remaining()?;
            self.stub.sent.lock().expect("writes").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Wire for Connection<'_, '_> {
        fn may_have_sent(&self) -> bool {
            !self.stub.sent.lock().expect("writes").is_empty()
        }
    }

    impl Connector for Stub<'_> {
        fn resolve(&self, host: &str, deadline: &Deadline<'_>) -> Result<Vec<IpAddr>, &'static str> {
            self.log.lock().expect("log").push(format!("resolve {host}"));
            if let Some(stop) = self.stop_in_dns {
                stop.store(true, Ordering::Relaxed);
                deadline.remaining().map_err(|_| "DNS cancelled")?;
            }
            Ok(vec![[8, 8, 8, 8].into(), [9, 9, 9, 9].into()])
        }

        fn open<'a>(
            &'a self,
            address: IpAddr,
            host: &str,
            deadline: &'a Deadline<'a>,
        ) -> Result<Box<dyn Wire + 'a>, &'static str> {
            self.log.lock().expect("log").push(format!("open {address} for {host}"));
            Ok(Box::new(Connection {
                stub: self,
                input: Cursor::new(self.reply),
                deadline,
            }))
        }
    }

    fn prepared(method: Method) -> PreparedSend {
        PreparedSend {
            display: SendDisplay {
                label: "updates".into(),
                method,
                origin: "https://api.example.net".into(),
                template: "/events".into(),
                substitutions: BTreeMap::new(),
                public_path: Some("/events".into()),
                private_route_verified: false,
            },
            wire_url: "https://api.example.net/events".into(),
            credential: None,
            body: None,
        }
    }

    fn screening() -> FetchCredentials {
        FetchCredentials::new(Default::default(), Default::default())
    }

    #[test]
    fn single_pinned_attempt_has_no_reset_or_http_status_retry() {
        for method in [Method::Post, Method::Put, Method::Patch, Method::Delete] {
            for immediate in [false, true] {
                for (reply, status) in [
                    (&b""[..], None),
                    (&b"HTTP/1.1 429\r\nContent-Length: 0\r\n\r\n"[..], Some(429)),
                    (&b"HTTP/1.1 503\r\nContent-Length: 0\r\n\r\n"[..], Some(503)),
                ] {
                    let stub = Stub {
                        log: Mutex::default(),
                        sent: Mutex::default(),
                        reply,
                        stop_in_dns: None,
                        stop_in_write: None,
                        slow_body: false,
                    };
                    let timeout = Duration::from_secs(1);
                    let deadline = Deadline::new(Instant::now(), timeout, timeout, &|| false);
                    let attempt = prepared(method).attempt(immediate, 16, &screening(), &deadline, &stub);
                    assert!(attempt.started && attempt.may_have_sent);
                    assert_eq!(attempt.answer.ok().map(|response| response.status), status);
                    assert_eq!(
                        *stub.log.lock().expect("log"),
                        ["resolve api.example.net", "open 8.8.8.8 for api.example.net"]
                    );
                    let sent = stub.sent.lock().expect("writes");
                    let sent = std::str::from_utf8(&sent).expect("request");
                    assert!(sent.starts_with(&format!("{} /events HTTP/1.1\r\n", method.as_str())));
                    assert_eq!(sent.matches("Accept-Encoding: identity\r\n").count(), 1);
                }
            }
        }
    }

    #[test]
    fn response_location_reflection_after_resolution_leaves_delivery_uncertain() {
        let mut request = prepared(Method::Post);
        request.wire_url.push_str("/private-value");
        let credentials = FetchCredentials::new(
            Default::default(),
            [("private-route".into(), request.wire_url.clone())].into(),
        );
        let timeout = Duration::from_secs(1);
        for immediate in [false, true] {
            let stub = Stub {
                log: Mutex::default(),
                sent: Mutex::default(),
                reply: b"HTTP/1.1 103\r\nLocation: #next\r\n\r\nHTTP/1.1 200\r\nContent-Length: 0\r\n\r\n",
                stop_in_dns: None,
                stop_in_write: None,
                slow_body: false,
            };
            let deadline = Deadline::new(Instant::now(), timeout, timeout, &|| false);
            let attempt = request.attempt(immediate, 16, &credentials, &deadline, &stub);
            assert!(attempt.started && attempt.may_have_sent);
            let error = attempt.answer.err().expect("reflected private URL");
            let diagnostic =
                velme_builtins::execution::Failure::from(error).diagnostic("Main", velme_diagnostics::Span::default());
            assert_eq!(diagnostic.code.as_str(), "VL0608");
            assert!(diagnostic.message.contains(response::REFLECTION));
            assert!(!diagnostic.message.contains("private-value"));
        }
    }

    #[test]
    fn watchdog_deadline_is_not_shortened_by_late_sampling() {
        use std::cell::Cell;

        let started = Instant::now();
        let now = Cell::new(started + Duration::from_millis(15));
        let clock = || now.get();
        let deadline = Deadline::new(started, Duration::from_millis(90), Duration::from_secs(1), &|| false)
            .with_watchdog(Some(started + Duration::from_millis(100)))
            .with_clock(&clock);
        now.set(started + Duration::from_millis(87));
        assert_eq!(deadline.expired(), None);
        assert_eq!(
            deadline.remaining().expect("3 ms before attempt expiry"),
            Duration::from_millis(3)
        );
        now.set(started + Duration::from_millis(90));
        assert_eq!(deadline.expired(), Some(Expired::Attempt));
    }

    #[test]
    fn stops_in_dns_and_body_enforce_deadline_precedence() {
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Relaxed);
        let timeout = Duration::from_secs(1);
        let request = prepared(Method::Delete);
        let deadline = Deadline::new(Instant::now(), timeout, timeout, &stopped);
        let dns = Stub {
            log: Mutex::default(),
            sent: Mutex::default(),
            reply: b"",
            stop_in_dns: Some(&stop),
            stop_in_write: None,
            slow_body: false,
        };
        let attempt = request.attempt(true, 16, &screening(), &deadline, &dns);
        assert!(attempt.started && !attempt.may_have_sent && attempt.answer.is_err());
        assert_eq!(*dns.log.lock().expect("log"), ["resolve api.example.net"]);
        assert_eq!(deadline.expired(), Some(Expired::Watchdog));

        let slow = Stub {
            log: Mutex::default(),
            sent: Mutex::default(),
            reply: b"HTTP/1.1 200\r\nContent-Length: 1\r\n\r\n",
            stop_in_dns: None,
            stop_in_write: None,
            slow_body: true,
        };
        let started = Instant::now();
        let deadline = Deadline::new(started, Duration::from_millis(10), timeout, &|| false);
        let attempt = request.attempt(true, 16, &screening(), &deadline, &slow);
        assert!(attempt.started && attempt.may_have_sent && attempt.answer.is_err());
        assert_eq!(deadline.expired(), Some(Expired::Attempt));
        assert_eq!(slow.log.lock().expect("log").len(), 2);
        assert_eq!(
            Deadline::new(started, Duration::ZERO, Duration::ZERO, &|| false).expired(),
            Some(Expired::Wait)
        );
        assert_eq!(
            Deadline::new(started, Duration::ZERO, Duration::ZERO, &stopped).expired(),
            Some(Expired::Watchdog)
        );
        assert_eq!(
            Deadline::new(started, Duration::ZERO, Duration::ZERO, &stopped)
                .with_watchdog(Some(started + Duration::from_millis(1)))
                .expired(),
            Some(Expired::Wait)
        );
        assert_eq!(
            Deadline::new(started, timeout, Duration::ZERO, &|| false)
                .with_watchdog(Some(started))
                .expired(),
            Some(Expired::Watchdog)
        );
    }

    #[test]
    fn stopped_first_socket_write_leaves_delivery_unsent() {
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Relaxed);
        let limit = Duration::from_secs(1);
        let deadline = Deadline::new(Instant::now(), limit, limit, &stopped);
        let stub = Stub {
            log: Mutex::default(),
            sent: Mutex::default(),
            reply: b"",
            stop_in_dns: None,
            stop_in_write: Some(&stop),
            slow_body: false,
        };
        let attempt = prepared(Method::Delete).attempt(true, 1, &screening(), &deadline, &stub);
        assert!(attempt.started && attempt.answer.is_err());
        assert_eq!(deadline.expired(), Some(Expired::Watchdog));
        assert!(!attempt.may_have_sent);
        assert!(stub.sent.lock().expect("socket bytes").is_empty());
    }

    #[test]
    fn malformed_chunk_extension_fails_with_uncertain_delivery() {
        let limit = Duration::from_secs(1);
        let deadline = Deadline::new(Instant::now(), limit, limit, &|| false);
        let stub = Stub {
            log: Mutex::default(),
            sent: Mutex::default(),
            reply: b"HTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n1;\r\nx\r\n0\r\n\r\n",
            stop_in_dns: None,
            stop_in_write: None,
            slow_body: false,
        };
        let attempt = prepared(Method::Delete).attempt(true, 1, &screening(), &deadline, &stub);
        assert!(attempt.started && attempt.may_have_sent);
        let failure = velme_builtins::execution::Failure::from(attempt.answer.err().expect("invalid chunk"));
        assert_eq!(failure.code().as_str(), "VL0608");
    }
}

impl SendHost {
    pub fn prepare(
        &self,
        label: &str,
        method: Method,
        path_args: &str,
        body: Option<SendBody<'_>>,
    ) -> Result<PreparedSend, Error> {
        let config = &self.approval.project().send;
        let matched = |text: &str| self.screening.contains_in(text);
        let sensitive = || {
            Error::out_of_scope(
                CAPABILITY,
                "send operands",
                "the request contains sensitive material",
                None,
            )
        };
        let route = config.prepare_route(label, method, path_args);
        if [label, path_args].into_iter().any(matched) {
            return Err(sensitive());
        }
        if let Some(body) = body {
            let mut contains_sensitive = matched(body.as_str());
            if !contains_sensitive
                && let SendBody::Json(json) = body
                && !send::visit_json_strings(json, |text| contains_sensitive |= matched(text))
            {
                return Err(Error::Builtin(velme_builtins::Error::Internal));
            }
            if contains_sensitive {
                return Err(Error::out_of_scope(
                    CAPABILITY,
                    "send operands",
                    "the request contains sensitive material",
                    Some("Remove the sensitive value from the body.".to_owned()),
                ));
            }
        }
        let route = route?;
        let destination = config
            .destinations
            .get(label)
            .ok_or_else(|| Error::out_of_scope(CAPABILITY, "destination", "the label is not granted", None))?;
        let read_args: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(path_args).map_err(|_| Error::Builtin(velme_builtins::Error::Internal))?;
        let substitutions = read_args
            .into_iter()
            .map(|(name, value)| {
                let kind = *destination
                    .params()
                    .get(&name)
                    .ok_or(Error::Builtin(velme_builtins::Error::Internal))?;
                Ok((name, Substitution { kind, value }))
            })
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        let origin = destination.origin();
        let template = destination.path();
        if [origin, template, &format!("{origin}{template}")]
            .into_iter()
            .any(matched)
            || substitutions
                .iter()
                .any(|(name, arg)| matched(name) || arg.value.as_str().is_some_and(matched))
        {
            return Err(sensitive());
        }
        let (wire_url, public_path) = match route {
            Route::Public(path) => {
                let url = format!("{origin}{path}");
                if matched(&path) || matched(&url) {
                    return Err(sensitive());
                }
                (url, Some(path))
            }
            Route::Private => {
                let url =
                    self.snapshot.send.get(label).map(String::as_str).ok_or_else(|| {
                        Error::out_of_scope(CAPABILITY, label, "the private route is unavailable", None)
                    })?;
                (url.to_owned(), None)
            }
        };
        let display = SendDisplay {
            label: label.to_owned(),
            method,
            origin: destination.origin().to_owned(),
            template: destination.path().to_owned(),
            substitutions,
            private_route_verified: public_path.is_none(),
            public_path,
        };
        let credential = destination.binding().and_then(|binding| {
            let value = self.snapshot.send.get(label)?;
            match &binding.placement {
                Placement::Bearer => Some(("Authorization".to_owned(), format!("Bearer {value}"))),
                Placement::Header(name) => Some((name.clone(), value.clone())),
                Placement::Url => None,
            }
        });
        Ok(PreparedSend {
            display,
            wire_url,
            credential,
            body: body.map(|body| (body.media_type(), body.as_str().to_owned())),
        })
    }
}

#[cfg(all(test, unix))]
#[test]
fn verified_host_binds_transport_and_consent_to_one_snapshot_and_hides_private_url_from_display() {
    use std::cell::Cell;
    use std::path::PathBuf;

    use velme_runtime::ProjectConfig;

    use crate::approval::{self, SavedApproval};

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir()
        .canonicalize()
        .expect("canonical temporary directory")
        .join(format!("velme-send-host-{}", std::process::id()));
    std::fs::create_dir(&path).expect("scratch directory");
    let scratch = Scratch(path);
    let project_root = scratch.0.join("project");
    std::fs::create_dir(&project_root).expect("project directory");
    let store = scratch.0.join("user/approvals.toml");
    let config = ProjectConfig::parse(
        r#"[effects.send]
alerts = { origin = "https://hooks.example.net", path = "/hooks/{secret_path}", methods = ["POST", "PUT"], secret = "hook", as = "url" }
events = { origin = "https://api.example.net", path = "/events/{id}", params = { id = "uint" }, methods = ["POST", "DELETE"] }
"#,
        "velme.toml",
    )
    .expect("project");
    let original = "HTTPS://HOOKS.EXAMPLE.NET:443/hooks/private-test";
    let canonical = "https://hooks.example.net/hooks/private-test";
    let routes = BTreeMap::from([("alerts".into(), canonical.into())]);
    let pairs = approval::select_pairs(&["alerts:POST".into(), "events:DELETE".into()], &config).expect("opt-in");
    approval::save(&store, &project_root, &config, pairs, &routes).expect("save approval");
    let approved = || {
        let Some(SavedApproval::Send(approval)) = approval::approved(&store, &project_root, &config).expect("store")
        else {
            panic!("send should have approval");
        };
        approval
    };

    let value = Cell::new(original);
    let count = Cell::new(0);
    let env = |name: &str| {
        assert_eq!(name, "VELME_SECRET_HOOK");
        count.set(count.get() + 1);
        Some(value.get().into())
    };
    let host = SendHost::preflight(approved(), false, None, env)
        .expect("credentials")
        .expect("matching pin");
    value.set("https://hooks.example.net/hooks/rotated");
    assert!(host.is_unattended("alerts", Method::Post));
    assert!(!host.is_unattended("alerts", Method::Put));
    assert!(!host.is_unattended("events", Method::Post));
    let request = host
        .prepare("alerts", Method::Post, "{}", Some(SendBody::Json("{}")))
        .expect("prepare from pinned snapshot");
    assert_eq!(request.wire_url, canonical);
    let display = request.display();
    assert_eq!(display.origin, "https://hooks.example.net");
    assert_eq!(display.template, "/hooks/{secret_path}");
    assert!(display.private_route_verified);
    assert!(!format!("{display:?}").contains("private-test"));

    for body in [original, canonical, "private-test", "%70rivate-test"] {
        let Err(Error::EffectOutOfScope(failure)) =
            host.prepare("alerts", Method::Post, "{}", Some(SendBody::Text(body)))
        else {
            panic!("preview accepted sensitive material");
        };
        assert_eq!(failure.reason, "the request contains sensitive material");
        assert_eq!(failure.at.target, "send operands");
    }

    #[derive(Debug)]
    struct TrapTransport;

    impl velme_builtins::effect::EffectHandler for TrapTransport {
        fn perform_with_stop(
            &self,
            _: &[velme_builtins::effect::InvocationStep],
            _: u64,
            _: &str,
            _: &[velme_builtins::Value],
            _: &velme_builtins::effect::StopCheck<'_>,
        ) -> velme_builtins::effect::EffectOutcome {
            panic!("preview dispatched an outbound request");
        }
    }

    let public = host
        .prepare("events", Method::Post, r#"{"id":3}"#, Some(SendBody::Json("{}")))
        .expect("public route");
    assert_eq!(public.wire_url, "https://api.example.net/events/3");
    assert_eq!(public.display().public_path.as_deref(), Some("/events/3"));

    // The screening inputs retain the original spelling while pinning and transport use the canonical URL.
    assert_eq!(host.snapshot.original["hook"], original);
    assert_eq!(host.snapshot.send["alerts"], canonical);
    assert_eq!(count.get(), 1);
    use velme_builtins::{Value, effect::EffectHandler};
    let preview_host = SendHost::preflight(approved(), false, None, |_| Some(original.into()))
        .expect("credentials")
        .expect("matching pin");
    let preview = crate::preview::Preview::new(preview_host, std::sync::Arc::new(TrapTransport));
    assert_eq!(
        preview.perform(
            &[],
            0,
            "notify",
            &[Value::text("alerts"), Value::text("{}"), Value::text("hello")]
        ),
        Ok(Value::Boolean(true))
    );
    assert_eq!(
        preview.perform(&[], 1, "delete", &[Value::text("events"), Value::text(r#"{"id":3}"#)]),
        Ok(Value::Boolean(true))
    );
    let immediate = preview.perform(
        &[],
        2,
        "request",
        &[
            Value::text("alerts"),
            Value::text("POST"),
            Value::text("{}"),
            Value::text("{}"),
        ],
    );
    assert!(matches!(
        immediate.expect_err("no immediate response").error,
        Error::PreviewImmediate
    ));
    use velme_runtime::send::{Invocation, LiveSend, Stop};
    let stop = Stop {
        check: &|| false,
        deadline: None,
    };
    let live = crate::outbound::Outbound::new(host, Ok(None), "Main".into());
    for json in [r#"{"value":"\u0070rivate-test"}"#, r#"{"\u0070rivate-test":1}"#] {
        let args = [Value::text("alerts"), Value::text("{}"), Value::text(json)];
        let preview_failure = preview
            .perform(&[], 3, "post_json", &args)
            .expect_err("screened in preview");
        let answer = live.perform(
            Invocation {
                path: &[],
                ordinal: 3,
                operation: "post_json",
                args: &args,
                gate_closed: false,
            },
            stop,
        );
        assert_eq!(preview_failure, answer.result.expect_err("screened in a live run"));
        assert!(answer.prepared.is_none());
    }
    let delete = [
        Value::text("events"),
        Value::text("DELETE"),
        Value::text(r#"{"id":3}"#),
        Value::text(""),
    ];
    let blocked = live.perform(
        Invocation {
            path: &[],
            ordinal: 4,
            operation: "request",
            args: &delete,
            gate_closed: true,
        },
        stop,
    );
    assert!(matches!(
        blocked.result.expect_err("closed gate").error,
        Error::SendRefused { reason: "gate_closed" }
    ));
    assert!(blocked.prepared.is_some());
    let report = serde_json::to_value(live.report()).expect("report");
    assert_eq!(report["requests"][0]["state"], "not_sent");
    assert_eq!(report["requests"][0]["reason"], "gate_closed");
    assert!(report["requests"][0].get("attempt_index").is_none());
    assert!(
        SendHost::preflight(approved(), false, None, env)
            .expect("credentials")
            .is_none()
    );
}
