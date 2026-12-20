//! Offline fixture evaluation and virtual write staging (R-RUN-33, R-RUN-44).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure, HostBudget};
use velme_diagnostics::{Diagnostic, Span};
use velme_runtime_core::config::{EffectConfig, ProjectConfig, effect_limit_help};
use velme_runtime_core::effects::EffectLimits;
use velme_runtime_core::fetch::{
    MAX_RESPONSE_HEADER_BYTES, MAX_RESPONSE_HEADERS, SET_COOKIE, content_encoding, fixture_request_identity,
    request_uri, safe_fetch_target, valid_response_header,
};
use velme_runtime_core::files::{Publication, RunFiles, StagedFile};
use velme_runtime_core::sched::Options;

use crate::HostTag::{self, BrowserResourceLimit, MalformedProtocol};
use crate::project::{MAX_MESSAGE_BYTES, SECTION_BYTES, spend};
use crate::virtual_files::{Files, Roots};

pub(super) const FIXTURE_BYTES: usize = 16 * 1024 * 1024;
const FIXTURE_ENTRY_BYTES: usize = 256;
const FIXTURE_HEADER_BYTES: usize = 256;
// Fixed effect settings, including defaults, alongside the parsed config buffer reservation.
pub(super) const CONFIG_RESERVE: usize = 4096;
const NO_FIXTURE: &str = "No offline fixture for this request";

/// One offline GET response supplied by the browser host (R-RUN-44).
#[derive(Clone, Copy)]
pub struct FetchFixture<'a> {
    /// Fetch URL before credentials or transport.
    pub url: &'a str,
    /// Final HTTP status.
    pub status: u16,
    /// Response headers in encounter order.
    pub headers: &'a [(&'a str, &'a str)],
    /// Response body bytes, required to be UTF-8.
    pub body: &'a [u8],
}

impl std::fmt::Debug for FetchFixture<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchFixture")
            .field("status", &self.status)
            .field("headers", &self.headers.len())
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Immutable fixture input and the expected committed file generation (R-RUN-44).
#[derive(Debug, Clone, Copy)]
pub struct EffectSnapshot<'a> {
    /// Generation observed by the controller when it accepted the Run.
    pub file_generation: u64,
    /// Offline responses available only to this Run.
    pub fixtures: &'a [FetchFixture<'a>],
}

impl EffectSnapshot<'_> {
    pub(super) fn measure(&self, mut frame: usize) -> Result<(usize, usize), HostTag> {
        frame += size_of::<u64>() + SECTION_BYTES;
        let mut message = MAX_MESSAGE_BYTES;
        spend(&mut message, frame)?;
        let mut fixture_bytes = FIXTURE_BYTES;
        let mut retained = 0;
        for fixture in self.fixtures {
            let payload = fixture.url.len().saturating_add(fixture.body.len());
            spend(&mut fixture_bytes, payload)?;
            spend(&mut message, 3 * SECTION_BYTES + size_of::<u16>())?;
            spend(&mut message, payload)?;
            retained += FIXTURE_ENTRY_BYTES + 2 * fixture.url.len() + fixture.body.len();
            for (name, value) in fixture.headers {
                let fields = name.len().saturating_add(value.len());
                spend(&mut fixture_bytes, fields)?;
                spend(&mut message, 2 * SECTION_BYTES)?;
                spend(&mut message, fields)?;
                retained += FIXTURE_HEADER_BYTES + fields;
            }
        }
        Ok((MAX_MESSAGE_BYTES - message, retained))
    }
}

#[derive(Debug, Clone)]
pub(super) struct ProjectEffects {
    pub(super) reserve: usize,
    pub(super) config: EffectConfig,
    pub(super) send: velme_runtime_core::send::SendConfig,
    pub(super) now_ms: Option<u64>,
    pub(super) seed: Option<u64>,
    pub(super) bound_fetch: BTreeSet<String>,
    pub(super) read: Roots,
    pub(super) write: Roots,
}

impl From<ProjectConfig> for ProjectEffects {
    fn from(project: ProjectConfig) -> Self {
        Self {
            read: Roots::new(&project.effects.read),
            write: Roots::new(&project.effects.write),
            reserve: 0,
            config: project.effects,
            send: project.send,
            now_ms: None,
            seed: None,
            bound_fetch: project.fetch_auth.into_keys().collect(),
        }
    }
}

impl ProjectEffects {
    pub(super) fn directories(&self) -> impl Iterator<Item = &str> {
        self.read.iter().chain(self.write.iter())
    }
}

#[derive(Debug)]
struct Response {
    status: u16,
    headers: Value,
    body: Arc<str>,
}

impl Response {
    fn screen(fixture: FetchFixture<'_>, limit: u64) -> Result<Self, Cow<'static, str>> {
        if fixture.body.len() as u64 > limit {
            return Err("the body exceeds `fetch_max_bytes`".into());
        }
        if !(200..=599).contains(&fixture.status) {
            return Err("the response has an invalid final status".into());
        }
        if !fixture.body.is_empty() && !velme_builtins::send::response_has_body(fixture.status.into()) {
            return Err("this response status cannot have a body".into());
        }
        let body = std::str::from_utf8(fixture.body).map_err(|_| "the response body is not UTF-8")?;
        let mut bytes = 0;
        if fixture.headers.len() > MAX_RESPONSE_HEADERS {
            return Err("response headers exceed the limit".into());
        }
        let mut headers = Vec::new();
        for &(name, value) in fixture.headers {
            let value = value.trim_matches([' ', '\t']);
            bytes += name.len() + value.len();
            if bytes > MAX_RESPONSE_HEADER_BYTES {
                return Err("response headers exceed the limit".into());
            }
            if !valid_response_header(name, value) {
                return Err("the response has an invalid header".into());
            }
            if !name.eq_ignore_ascii_case(SET_COOKIE) {
                headers.push(Value::record(
                    "HttpHeader",
                    vec![
                        ("name".into(), Value::text(&name.to_ascii_lowercase())),
                        ("value".into(), Value::text(value)),
                    ],
                ));
            }
        }
        let encodings = fixture
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-encoding"))
            .map(|(_, value)| *value);
        content_encoding(encodings).map_err(|encoding| format!("unsupported Content-Encoding: {encoding}"))?;
        Ok(Self {
            status: fixture.status,
            headers: Value::list(headers),
            body: Arc::from(body),
        })
    }

    fn value(&self, operation: &str, target: &str) -> Result<Value, Failure> {
        if operation == "fetch_text" {
            return match self.status {
                404 | 410 => Ok(Value::Nothing),
                200..=299 => Ok(Value::Text(Arc::clone(&self.body))),
                status => Err(Error::effect_failed("fetch", target, &format!("HTTP status {status}"), None).into()),
            };
        }
        Ok(Value::record(
            "HttpResponse",
            vec![
                ("status".into(), Value::Number(u64::from(self.status).into())),
                ("headers".into(), self.headers.clone()),
                ("body".into(), Value::Text(Arc::clone(&self.body))),
            ],
        ))
    }
}

#[derive(Debug)]
pub(super) struct BrowserEffects {
    pub(super) evidence: velme_runtime_core::trust::Observations,
    #[cfg(feature = "parity")]
    replay: bool,
    pub(super) project: Arc<ProjectEffects>,
    files: Arc<Files>,
    fixtures: BTreeMap<Vec<u8>, Result<Response, Cow<'static, str>>>,
    pub(super) preview: Option<crate::preview::Requests>,
    staged: Mutex<Vec<StagedFile>>,
    host: Arc<HostBudget>,
}

impl BrowserEffects {
    pub(super) fn new(
        project: Arc<ProjectEffects>,
        files: Arc<Files>,
        snapshot: EffectSnapshot<'_>,
        preview: bool,
        #[cfg(feature = "parity")] replay: bool,
        host: Arc<HostBudget>,
    ) -> Result<Arc<Self>, HostTag> {
        let limit = project
            .config
            .limits
            .get("fetch_max_bytes")
            .copied()
            .ok_or(MalformedProtocol)?;
        let mut fixtures = BTreeMap::new();
        for &fixture in snapshot.fixtures {
            let uri = request_uri(fixture.url).map_err(|_| MalformedProtocol)?;
            if uri.scheme().is_none() || uri.host().is_none() {
                return Err(MalformedProtocol);
            }
            let key = fixture_request_identity(fixture.url).to_vec();
            match fixtures.entry(key) {
                std::collections::btree_map::Entry::Occupied(_) => return Err(MalformedProtocol),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Response::screen(fixture, limit));
                }
            }
        }
        Ok(Arc::new(Self {
            evidence: Default::default(),
            #[cfg(feature = "parity")]
            replay,
            project,
            files,
            fixtures,
            preview: preview.then(crate::preview::Requests::default),
            staged: Mutex::new(Vec::new()),
            host,
        }))
    }

    pub(super) fn options(
        self: &Arc<Self>,
        clock: Arc<dyn velme_runtime_core::clock::Clock>,
        trace: bool,
        write: bool,
    ) -> Options {
        let mut options = Options::new(clock, Arc::new(crate::ZeroClock), Arc::new(crate::ZeroClock));
        options.keep_events = trace;
        options.record_policy = velme_runtime_core::events::RecordPolicy::of(&self.project.config);
        options.host_budget = Some(Arc::clone(&self.host));
        if self.preview.is_some() {
            options.commit_writes = false;
            options.preview_send_limit = Some(
                self.project
                    .config
                    .limits
                    .get("send_max_ops")
                    .copied()
                    .unwrap_or(velme_builtins::send::MAX_OPS),
            );
        }

        options.effects = self.clone();
        options.now_ms = self.project.now_ms;
        options.run_seed = self.project.seed;
        options.effect_limits = EffectLimits::of(&self.project.config);
        if write {
            options.writes = Some(self.clone());
        }
        options
    }

    pub(super) fn take_staged(&self) -> Result<Vec<StagedFile>, HostTag> {
        let mut staged = self.staged.lock().map_err(|_| BrowserResourceLimit)?;
        Ok(std::mem::take(&mut *staged))
    }

    fn fetch(&self, operation: &str, url: &str) -> Result<Value, Failure> {
        let target = safe_fetch_target(url);
        let key = fixture_request_identity(url);
        let failed = |reason| {
            let help = (reason == "the body exceeds `fetch_max_bytes`")
                .then(|| effect_limit_help("fetch_max_bytes"))
                .flatten();
            Error::effect_failed("fetch", &target, reason, help)
        };
        let response = self.fixtures.get(key).ok_or_else(|| failed(NO_FIXTURE))?;
        response
            .as_ref()
            .map_err(|reason| failed(reason))?
            .value(operation, &target)
    }

    fn perform(
        &self,
        invocation: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> Result<Value, Failure> {
        // Log a logical access only after authorization, even when its result will be rejected.
        let access = |name| match &self.preview {
            Some(log) => log.access(&self.host, invocation, ordinal, name),
            None => Ok(()),
        };
        let Some(Value::Text(text)) = args.first() else {
            return Err(velme_builtins::Error::Internal.into());
        };
        match operation {
            "fetch" | "fetch_text" => {
                self.project
                    .screen_fetch(text)
                    .map_err(|reason| Error::out_of_scope("fetch", &safe_fetch_target(text), reason, None))?;
                access("GET")?;
                self.fetch(operation, text)
            }
            "read_text" | "list_files" => {
                let limit = self
                    .project
                    .config
                    .limits
                    .get("read_max_bytes")
                    .copied()
                    .ok_or(velme_builtins::Error::Internal)?;
                let read = operation == "read_text";
                let mode = "live";
                #[cfg(feature = "parity")]
                let mode = if self.replay { "replayed" } else { mode };
                self.evidence.effect(operation, mode);
                let path = self.project.read.authorize(if read { "read" } else { "list" }, text)?;
                access(if read { "read_text" } else { "list_files" })?;
                for entry in &self.project.config.read {
                    if Roots::admits_read(entry, &path) {
                        self.evidence.grant("read", entry, mode);
                    }
                }
                if read {
                    self.files.read(&path, &self.project.read, limit)
                } else {
                    self.files.list(&path, &self.project.read, limit)
                }
            }
            _ => Err(velme_builtins::Error::Internal.into()),
        }
    }
}

impl EffectHandler for BrowserEffects {
    fn send_body_limit(&self) -> Option<u64> {
        self.project.config.limits.get("send_max_bytes").copied()
    }

    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        let result = if stopped() {
            Err(Error::RunStopped.into())
        } else if velme_builtins::send::is_operation(operation) {
            match &self.preview {
                Some(log) => log.prepare(&self.project.send, &self.host, path, ordinal, operation, args),
                None => Err(velme_builtins::Error::Internal.into()),
            }
        } else if matches!(operation, "now_ms" | "today" | "fresh_seed") {
            let denied = || Error::out_of_scope(operation, operation, "not granted in the accepted snapshot", None);
            match operation {
                "fresh_seed" => self
                    .project
                    .seed
                    .and_then(|seed| velme_runtime_core::effects::fresh_seed(seed, path, ordinal))
                    .map(|seed| Value::Number(seed.into()))
                    .ok_or_else(|| denied().into()),
                _ => match self.project.now_ms {
                    Some(ms) if operation == "today" => velme_runtime_core::effects::today(ms.into()),
                    Some(ms) => Ok(Value::Number(ms.into())),
                    None => Err(denied().into()),
                },
            }
        } else {
            self.perform(path, ordinal, operation, args)
        };
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}

impl RunFiles for BrowserEffects {
    fn stage_path(&self, path: &str, goal: &str, span: Span) -> Result<String, Diagnostic> {
        self.project
            .write
            .authorize("write", path)
            .map_err(|error| Failure::from(error).diagnostic(goal, span))
    }

    fn publish(
        &self,
        files: &[StagedFile],
        goal: &str,
        span: Span,
        _for_send: bool,
        stopped: &StopCheck<'_>,
    ) -> Publication {
        let mut publication = Publication {
            state: None,
            saved: Vec::new(),
            failed: None,
        };
        if stopped() {
            publication.failed = Some((Failure::from(Error::Interrupted).diagnostic(goal, span), None));
        } else if self.host.reserve(
            files
                .iter()
                .map(|(path, _)| size_of::<StagedFile>() + path.len())
                .sum::<usize>() as u64,
        ) && let Ok(mut staged) = self.staged.lock()
        {
            // The scheduler has checked the batch. The controller owns the actual publication.
            *staged = files.to_vec();
        } else {
            publication.failed = Some((
                Failure::from(velme_builtins::Error::Internal).diagnostic(goal, span),
                None,
            ));
        }
        publication
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // P7b2c finding 8: inspect the actual scheduler boundary, independent of the JSON report.
    #[test]
    fn preview_has_no_dispatch_host() {
        let browser = BrowserEffects::new(
            Arc::new(ProjectConfig::default().into()),
            Arc::default(),
            EffectSnapshot {
                file_generation: 0,
                fixtures: &[],
            },
            true,
            #[cfg(feature = "parity")]
            false,
            Arc::new(HostBudget::new(crate::WORKING_BYTES as u64, 128)),
        )
        .expect("offline effects");
        let options = browser.options(Arc::new(crate::ZeroClock), false, true);
        assert!(options.preview_send_limit.is_some());
        assert!(options.live_send.is_none());
        assert!(!options.record_events && !options.commit_writes);
    }
}
