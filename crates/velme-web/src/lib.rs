//! Transport-free Worker adapter for the locked browser host (RFC 0008 §2).

#![forbid(unsafe_code)]

mod admission;
mod browser_effects;
#[cfg(any(test, target_arch = "wasm32"))]
mod draft;
mod fence;
#[cfg(feature = "parity")]
mod parity;
mod preview;
mod project;
pub mod provider_exchange;
#[cfg(any(test, target_arch = "wasm32"))]
mod pure;
mod reports;
pub mod state;
mod virtual_files;
#[cfg(any(test, target_arch = "wasm32", feature = "parity"))]
mod worker;
#[cfg(feature = "parity")]
pub use worker::execute_frame;

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use admission::Evaluation;
use browser_effects::{BrowserEffects, ProjectEffects};
#[cfg(test)]
use project::WORKING_BYTES;
use project::{Admitted, Prepared, Working};
use serde_json::value::RawValue;
use velme_builtins::Value;
use velme_builtins::execution::HostBudget;
use velme_diagnostics::{Code, Diagnostic};
use velme_runtime_core::clock::Clock;
use velme_runtime_core::config::ProjectConfig;
use velme_runtime_core::input::{decode_inputs, find_goal};
use velme_runtime_core::locked;
use velme_runtime_core::questions;
use velme_runtime_core::registry::Registry;
use velme_runtime_core::run_record::transitive_effects;
use velme_runtime_core::sched::{self, GoalRun, Options};
use velme_runtime_core::wave::SerialWaveExecutor;
use velme_sema::hir::{GoalId, Program};
use virtual_files::{Files, MergeError};

pub use admission::{EffectiveScope, PublicRoute, Scope, Snapshot};
pub use browser_effects::{EffectSnapshot, FetchFixture};
pub use project::{ArtifactBytes, Project};
pub use virtual_files::VirtualFile;

/// The message protocol selected before any operation is dispatched.
pub const PROTOCOL: &str = "velme-web/1";
/// Package version for display and release metadata.
pub const RELEASE: &str = env!("CARGO_PKG_VERSION");

/// One request to an adapter. A newer revision invalidates the previous handle.
#[derive(Debug)]
pub struct Request<'a> {
    /// Protocol tag understood by both ends.
    pub protocol: &'a str,
    /// Exact runtime build selected by the controller.
    pub build_id: &'a str,
    /// Request ID, increasing within the revision of a Worker.
    pub request_id: u64,
    /// Monotonically increasing project revision.
    pub revision: u64,
    /// Request tag and its payload.
    pub operation: Operation<'a>,
}

/// The locked operations available to a browser Worker (R-RUN-44).
#[derive(Debug)]
pub enum Operation<'a> {
    /// Analyze the source and validate any applicable pins.
    Check(Project<'a>),
    /// Validate the entire locked closure of a root goal.
    LoadLocked {
        /// Source and locked artifacts.
        project: Project<'a>,
        /// Name of the root goal.
        goal: &'a str,
        /// Operation for which the validated root may be used.
        purpose: HandlePurpose,
    },
    /// Evaluate a previously validated pure root goal.
    Run {
        /// Handle issued by this adapter for the current revision.
        handle: &'a Handle,
        /// Optional UTF-8 JSON input object.
        input: Option<&'a [u8]>,
        /// Options for this evaluation.
        options: RunOptions,
    },
    /// Preflight a locked Run or Preview and display the exact scope for acceptance.
    Inspect {
        /// The locked root, including the intended operation.
        handle: &'a Handle,
        /// Optional UTF-8 JSON input object.
        input: Option<&'a [u8]>,
        /// Options bound to this evaluation.
        options: RunOptions,
        /// Offline fixtures and virtual file generation.
        effects: EffectSnapshot<'a>,
        /// Host-selected subset of the project's grants.
        scope: Scope<'a>,
    },
    /// Accept a displayed Run or Preview. No evaluation payload can change here.
    Accept(Box<Snapshot>),
    /// Replace the committed virtual namespace with an imported snapshot (R-RUN-44).
    ImportFiles {
        /// Generation this import may replace.
        file_generation: u64,
        /// Complete replacement files.
        files: &'a [VirtualFile<'a>],
    },
    /// Release the active validated root.
    Release {
        /// The active handle.
        handle: &'a Handle,
    },
    /// Clear the active root.
    Reset,
    /// Cancel the pending request in this Worker and revision.
    Cancel {
        /// ID of the request that should resolve as cancelled.
        target_request_id: u64,
    },
}

/// Operation authorized by a locked handle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HandlePurpose {
    /// Execute a locked goal.
    #[default]
    Run,
    /// Use the validated root for Preview.
    Preview,
}

/// Options for one serial interpreter run.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunOptions {
    /// Include the native trace object for Run. Clear this flag when switching to Preview
    /// after a send refusal. A traced Preview is a malformed request.
    pub trace: bool,
}

/// Authority to run the locked root loaded by this adapter at this revision.
#[derive(Clone)]
pub struct Handle(Arc<()>);

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handle")
    }
}

/// The correlation fields and terminal outcome for one request.
#[derive(Debug)]
pub struct Reply {
    /// Caller-supplied request ID echoed in the reply.
    pub request_id: u64,
    /// Monotonically increasing project revision.
    pub revision: u64,
    /// Result of processing the request.
    pub outcome: Outcome,
}

/// Terminal outcomes of the Rust protocol.
#[derive(Debug)]
pub enum Outcome {
    /// Canonical `velme-cli/1` bytes, including the trailing newline.
    Report(Vec<u8>),
    /// A complete validated root is active.
    Loaded(Handle),
    /// Effective authority and single-use evaluation returned by Inspect.
    Scope(Box<Snapshot>),
    /// The virtual file import was committed (R-RUN-44).
    FilesImported,
    /// The active root was released.
    Released,
    /// Clear the active root.
    Reset,
    /// The host refused or stopped the request.
    Host(HostTag),
}

/// Terminal conditions belonging to the browser host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostTag {
    /// The protocol, release or supplied envelope could not be admitted.
    MalformedProtocol,
    /// The revision or handle is no longer active on this adapter.
    StaleHandle,
    /// The supplied virtual file generation is no longer committed (R-RUN-44).
    StaleFiles,
    /// A browser byte, working-memory or stack limit was crossed.
    BrowserResourceLimit,
    /// The complete report reply exceeds the message cap.
    ReportTooLarge,
    /// The caller cancelled the active request or handle.
    Cancelled,
    /// The host watchdog expired.
    WatchdogStop,
    /// The validated root needs a capability this adapter cannot execute.
    EffectsUnavailable,
}

impl HostTag {
    /// Stable tag for a transport to attach to the terminal reply.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MalformedProtocol => "malformed_protocol",
            Self::StaleHandle => "stale_handle",
            Self::StaleFiles => "stale_files",
            Self::BrowserResourceLimit | Self::ReportTooLarge => velme_runtime_core::memory::BrowserResourceLimit::TAG,
            Self::Cancelled => "cancelled",
            Self::WatchdogStop => "watchdog_stop",
            Self::EffectsUnavailable => "effects_unavailable",
        }
    }

    /// Learner-facing message for an oversized report.
    pub const fn report_message(self) -> Option<&'static str> {
        match self {
            Self::ReportTooLarge => Some("This report is too large for the Playground. No files were saved."),
            Self::MalformedProtocol
            | Self::StaleHandle
            | Self::StaleFiles
            | Self::BrowserResourceLimit
            | Self::Cancelled
            | Self::WatchdogStop
            | Self::EffectsUnavailable => None,
        }
    }
}

/// A single Worker's revision and active locked root.
pub struct Adapter {
    outer: Option<usize>,
    #[cfg(feature = "parity")]
    probe: parity::Probe,
    clock: Arc<dyn Clock>,
    build_id: Box<str>,
    revision: Option<u64>,
    latest_request: Option<u64>,
    pending: Option<Pending>,
    active: Option<Loaded>,
    inspected: Weak<Mutex<Option<Evaluation>>>,
    files: Arc<Files>,
    file_generation: u64,
}

struct Pending {
    ticket: Arc<()>,
    reply: Reply,
    update: Update,
    file_generation: u64,
}

/// An opaque ticket for a Worker result awaiting acceptance by the controller.
#[derive(Clone)]
pub struct Completion(Arc<()>);

enum Update {
    Keep,
    Clear,
    Replace(Box<Loaded>),
    Files { generation: u64, snapshot: Arc<Files> },
}

struct Loaded {
    handle: Handle,
    purpose: HandlePurpose,
    file: String,
    source: String,
    diagnostics: Vec<Diagnostic>,
    program: Program,
    goal: GoalId,
    registry: Registry,
    retained_bytes: usize,
    effects: Option<Arc<ProjectEffects>>,
}

impl Adapter {
    fn injected_timeout(&self) -> bool {
        #[cfg(feature = "parity")]
        return self.probe.timeout;
        #[cfg(not(feature = "parity"))]
        false
    }

    /// Starts an empty adapter for an exact runtime build and the host's monotonic watchdog clock.
    pub fn new(clock: Arc<dyn Clock>, build_id: impl Into<Box<str>>) -> Self {
        Self {
            #[cfg(feature = "parity")]
            probe: parity::Probe::default(),
            outer: None,
            clock,
            build_id: build_id.into(),
            revision: None,
            latest_request: None,
            pending: None,
            active: None,
            inspected: Weak::new(),
            files: Arc::default(),
            file_generation: 0,
        }
    }

    /// Generation of the committed virtual namespace (R-RUN-44).
    pub fn file_generation(&self) -> u64 {
        self.file_generation
    }

    /// Committed regular files, in path byte order (R-RUN-44).
    pub fn virtual_files(&self) -> impl Iterator<Item = VirtualFile<'_>> {
        self.files.iter()
    }

    /// Runs a request and accepts its completion synchronously.
    /// Duplicate requests and cancellations of finished requests produce no reply.
    pub fn dispatch(&mut self, request: Request<'_>) -> Option<Reply> {
        match self.prepare(request) {
            Ok(completion) => self.complete(completion),
            Err(reply) => reply,
        }
    }

    /// Stages a request result and its handle update for publication.
    /// Admission failures and cancellations resolve immediately. A duplicate has no reply.
    pub fn prepare(&mut self, request: Request<'_>) -> Result<Completion, Option<Reply>> {
        let reply = |outcome| Reply {
            request_id: request.request_id,
            revision: request.revision,
            outcome,
        };
        if request.protocol != PROTOCOL || request.build_id != self.build_id.as_ref() {
            return Err(Some(reply(Outcome::Host(HostTag::MalformedProtocol))));
        }
        let control_bytes = match request.operation {
            Operation::Release { .. } | Operation::Cancel { .. } => size_of::<u64>(),
            _ => 0,
        };
        let frame = project::request_header_bytes(request.build_id) + control_bytes;
        if frame > project::MAX_MESSAGE_BYTES {
            return Err(Some(reply(Outcome::Host(HostTag::BrowserResourceLimit))));
        }
        if self.revision.is_some_and(|revision| request.revision < revision) {
            return Err(Some(reply(Outcome::Host(HostTag::StaleHandle))));
        }
        if let Operation::Cancel { target_request_id } = request.operation {
            return Err(self.cancel(request.revision, request.request_id, target_request_id));
        }
        if self.revision != Some(request.revision) {
            self.discard_inspection();
            self.active = None;
            self.pending = None;
            self.revision = Some(request.revision);
            self.latest_request = None;
        }
        if self.latest_request.is_some_and(|id| request.request_id <= id) {
            return Err(None);
        }
        if self.pending.is_some() {
            return Err(Some(reply(Outcome::Host(HostTag::MalformedProtocol))));
        }
        self.latest_request = Some(request.request_id);
        let ticket = Arc::new(());
        let (outcome, update) = self
            .execute(request.operation, frame)
            .unwrap_or_else(|tag| (Outcome::Host(tag), Update::Keep));
        self.pending = Some(Pending {
            ticket: Arc::clone(&ticket),
            reply: reply(outcome),
            update,
            file_generation: self.file_generation,
        });
        Ok(Completion(ticket))
    }

    /// Compare and publish the pending result and its virtual file update together (R-RUN-44).
    pub fn complete(&mut self, completion: Completion) -> Option<Reply> {
        let pending = self.pending.take_if(|p| Arc::ptr_eq(&p.ticket, &completion.0))?;
        if self.revision != Some(pending.reply.revision) || self.file_generation != pending.file_generation {
            return None;
        }
        match pending.update {
            Update::Keep => {}
            Update::Clear => self.active = None,
            Update::Replace(loaded) => self.active = Some(*loaded),
            Update::Files { generation, snapshot } => {
                self.files = snapshot;
                self.file_generation = generation;
            }
        }
        Some(pending.reply)
    }

    fn cancel(&mut self, revision: u64, request_id: u64, target_request_id: u64) -> Option<Reply> {
        if self.revision != Some(revision) || self.latest_request.is_some_and(|id| request_id <= id) {
            return None;
        }
        self.latest_request = Some(request_id);
        if self.pending.as_ref()?.reply.request_id != target_request_id {
            return None;
        }
        self.pending = None;
        self.active = None;
        Some(Reply {
            request_id: target_request_id,
            revision,
            outcome: Outcome::Host(HostTag::Cancelled),
        })
    }

    fn discard_inspection(&mut self) {
        if let Some(payload) = std::mem::take(&mut self.inspected).upgrade() {
            payload.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
    }

    fn working(&self) -> Working {
        Working {
            outer: self.outer,
            retained: self.files.retained_bytes() + self.active.as_ref().map_or(0, |loaded| loaded.retained_bytes),
        }
    }

    fn execute(&mut self, operation: Operation<'_>, frame: usize) -> Result<(Outcome, Update), HostTag> {
        // Release the previous inspection before allocating another request's working budget.
        // Only the client ticket keeps the payload alive between requests.
        if !matches!(operation, Operation::Accept(_)) {
            self.discard_inspection();
        }
        let held = self.working();
        let keep = Update::Keep;
        match operation {
            Operation::Check(project) => Ok((check(project, held, frame)?, keep)),
            Operation::LoadLocked { project, goal, purpose } => load(project, goal, purpose, &self.files, held, frame),
            Operation::Run { handle, input, options } => {
                let active = self.active(handle)?;
                if active.purpose != HandlePurpose::Run {
                    return Err(HostTag::StaleHandle);
                }
                match active.inspect(input, options, self, frame, None, Scope::default())? {
                    Outcome::Scope(snapshot) => self.accept(*snapshot),
                    failure => Ok((failure, keep)),
                }
            }
            Operation::Inspect {
                handle,
                input,
                options,
                effects,
                scope,
            } => {
                let active = self.active(handle)?;
                if active.purpose == HandlePurpose::Preview && options.trace {
                    return Err(HostTag::MalformedProtocol);
                }
                let outcome = active.inspect(input, options, self, scope.measure(frame)?, Some(effects), scope)?;
                if let Outcome::Scope(ticket) = &outcome {
                    self.inspected = Arc::downgrade(&ticket.payload);
                }
                Ok((outcome, keep))
            }
            Operation::Accept(snapshot) => self.accept(*snapshot),
            Operation::ImportFiles { file_generation, files } => {
                self.check_generation(file_generation)?;
                let (files, working) = Files::import(files, held, frame)?;
                if let Some(loaded) = &self.active
                    && let Some(diagnostic) = root_obstruction(&files, loaded.effects.as_deref(), working)?
                {
                    let mut report = loaded.report(working)?;
                    report.diagnostics(&[diagnostic])?;
                    return Ok((report.finish()?, keep));
                }
                Ok((Outcome::FilesImported, self.file_update(files)?))
            }
            Operation::Release { handle } => {
                self.active(handle)?;
                Ok((Outcome::Released, Update::Clear))
            }
            Operation::Reset => Ok((Outcome::Reset, Update::Clear)),
            Operation::Cancel { .. } => Err(HostTag::MalformedProtocol),
        }
    }

    /// The questions to ask about the locked root of `handle`, at most `wanted` (R-WEB-21): `{"questions": […]}`.
    /// `asked` is a JSON array of the inputs already asked about, or empty.
    fn questions(&self, handle: &Handle, wanted: usize, asked: &[u8]) -> Result<Vec<u8>, HostTag> {
        let loaded = self.active(handle)?;
        let mut working = self.working().available(asked.len())?;
        // The search holds a copy of the bodies and each of its runs one of the project.
        for bytes in [
            loaded.retained_bytes,
            loaded.retained_bytes,
            questions::SEARCH_MEMORY as usize,
        ] {
            project::spend(&mut working, bytes)?;
        }
        let mut known = Vec::new();
        if !asked.is_empty() {
            let asked = project::run_input(Some(asked), 0)?.unwrap_or_default();
            project::spend(&mut working, project::input_reserve(asked)?)?;
            let asked: Vec<&RawValue> = serde_json::from_str(asked).map_err(|_| HostTag::MalformedProtocol)?;
            // Inputs that don't fit the goal any more can't be found again either.
            let decode = |json: &&RawValue| decode_inputs(&loaded.program, loaded.goal, Some(json.get()), &[]).ok();
            known.extend(asked.iter().filter_map(decode));
        }
        let search = questions::Search {
            program: &loaded.program,
            source: &loaded.source,
            root: loaded.goal,
            registry: &loaded.registry,
            wanted,
            asked: &known,
        };
        #[derive(serde::Serialize)]
        struct Answer {
            questions: Vec<questions::Question>,
        }
        let questions = match questions::find(search) {
            Ok(questions) => questions,
            Err(diagnostic) => {
                let target = loaded.program.goals.get(loaded.goal.0).ok_or(HostTag::StaleHandle)?;
                let mut report = loaded.report(working)?;
                report.failed(&target.name, &[diagnostic])?;
                return match report.finish()? {
                    Outcome::Report(bytes) => Ok(bytes),
                    _ => Err(HostTag::MalformedProtocol),
                };
            }
        };
        serde_json::to_vec(&Answer { questions }).map_err(|_| HostTag::BrowserResourceLimit)
    }

    fn accept(&self, snapshot: Snapshot) -> Result<(Outcome, Update), HostTag> {
        let active = self.active(&snapshot.handle)?;
        self.check_generation(snapshot.generation)?;
        let (outcome, files) = active.run(snapshot.take()?, self)?;
        Ok((
            outcome,
            files.map_or(Ok(Update::Keep), |files| self.file_update(files))?,
        ))
    }

    fn check_generation(&self, generation: u64) -> Result<(), HostTag> {
        if generation == self.file_generation {
            Ok(())
        } else {
            Err(HostTag::StaleFiles)
        }
    }

    fn file_update(&self, files: Files) -> Result<Update, HostTag> {
        let generation = self
            .file_generation
            .checked_add(1)
            .ok_or(HostTag::BrowserResourceLimit)?;
        Ok(Update::Files {
            generation,
            snapshot: Arc::new(files),
        })
    }

    fn active(&self, handle: &Handle) -> Result<&Loaded, HostTag> {
        self.active
            .as_ref()
            .filter(|loaded| Arc::ptr_eq(&loaded.handle.0, &handle.0))
            .ok_or(HostTag::StaleHandle)
    }
}

fn check(project: Project<'_>, held: Working, frame: usize) -> Result<Outcome, HostTag> {
    check_prepared(Admitted::new(project, None, held, frame)?.prepare(true))
}

impl Prepared<'_> {
    fn report(&self) -> Result<reports::Report<'_>, HostTag> {
        reports::Report::new(self.path, self.source, &self.diagnostics, self.store.remaining())
    }
}

fn check_prepared(prepared: Prepared<'_>) -> Result<Outcome, HostTag> {
    let lock = prepared.program.as_ref().map(|_| prepared.lock()).transpose()?;
    let (mut loaded, mut failures) = (Vec::new(), Vec::new());
    if let (Some(program), Some(Ok(Some(lock)))) = (&prepared.program, &lock) {
        (loaded, failures) = locked::check_pins(program, prepared.path, &lock.entries, &prepared.store);
    }
    prepared.store.check_limit()?;
    let mut report = prepared.report()?;
    if let Some(Err(diagnostic)) = lock {
        report.diagnostics(&[diagnostic])?;
    }
    for (name, diagnostic) in failures {
        report.failed(name, &[diagnostic])?;
    }
    if let Some(program) = &prepared.program {
        report.signature(program, prepared.source, &loaded);
    }
    report.finish()
}

fn load(
    project: Project<'_>,
    goal: &str,
    purpose: HandlePurpose,
    files: &Files,
    held: Working,
    frame: usize,
) -> Result<(Outcome, Update), HostTag> {
    let prepared = Admitted::new(project, Some(goal), held, frame)?.prepare(false);
    let mut root = prepare_root(&prepared, goal)?;
    if root.is_ok()
        && let Some(diagnostic) = root_obstruction(files, prepared.effects.as_ref(), prepared.store.remaining())?
    {
        root = Err((Some(goal), vec![diagnostic]));
    }
    match root {
        Ok((id, registry)) => {
            let handle = Handle(Arc::new(()));
            let loaded = Loaded {
                retained_bytes: prepared.retained_bytes(),
                handle: handle.clone(),
                purpose,
                file: prepared.path.to_owned(),
                source: prepared.source.to_owned(),
                diagnostics: prepared.diagnostics,
                program: prepared.program.ok_or(HostTag::MalformedProtocol)?,
                goal: id,
                registry,
                effects: prepared.effects.map(Arc::new),
            };
            Ok((Outcome::Loaded(handle), Update::Replace(Box::new(loaded))))
        }
        Err((goal, diagnostics)) => {
            let mut report = prepared.report()?;
            if let Some(goal) = goal {
                report.failed(goal, &diagnostics)?;
            } else {
                report.diagnostics(&diagnostics)?;
            }
            Ok((report.finish()?, Update::Keep))
        }
    }
}

fn root_obstruction(
    files: &Files,
    effects: Option<&ProjectEffects>,
    working: usize,
) -> Result<Option<Diagnostic>, HostTag> {
    let Some(effects) = effects else { return Ok(None) };
    Ok(files
        .root_obstruction(effects.directories(), working)?
        .map(|(file, root)| {
            Diagnostic::new(
                Code::EffectFailed,
                Default::default(),
                format!("The virtual file `{file}` blocks the granted directory `{root}`."),
            )
        }))
}

type RootResult<'a> = Result<(GoalId, Registry), (Option<&'a str>, Vec<Diagnostic>)>;

fn prepare_root<'a>(prepared: &Prepared<'_>, goal: &'a str) -> Result<RootResult<'a>, HostTag> {
    let Some(program) = &prepared.program else {
        return Ok(Err((None, Vec::new())));
    };
    let id = match find_goal(program, goal) {
        Ok(id) => id,
        Err(diagnostic) => return Ok(Err((None, vec![diagnostic]))),
    };
    let pins = match prepared.lock()? {
        Ok(lock) => lock.map(|lock| lock.entries).unwrap_or_default(),
        Err(diagnostic) => return Ok(Err((Some(goal), vec![diagnostic]))),
    };
    let registry = Registry::load(program, id, prepared.path, &pins, &prepared.store);
    if registry.is_err() {
        prepared.store.release_registry();
    }
    prepared.store.check_limit()?;
    Ok(registry
        .map(|registry| (id, registry))
        .map_err(|diagnostics| (Some(goal), diagnostics)))
}

impl Loaded {
    fn report(&self, working: usize) -> Result<reports::Report<'_>, HostTag> {
        reports::Report::new(&self.file, &self.source, &self.diagnostics, working)
    }

    fn inspect(
        &self,
        input: Option<&[u8]>,
        flags: RunOptions,
        adapter: &Adapter,
        frame: usize,
        snapshot: Option<EffectSnapshot<'_>>,
        scope: Scope<'_>,
    ) -> Result<Outcome, HostTag> {
        let (frame, fixture_reserve) = snapshot.map_or(Ok((frame, 0)), |snapshot| snapshot.measure(frame))?;
        let input = project::run_input(input, frame)?;
        let input_working = input.map_or(Ok(0), project::input_reserve)?;
        let mut working = adapter.working().available(frame + input.map_or(0, str::len))?;
        project::spend(&mut working, input_working)?;
        let decode_scratch = input_working;
        project::spend(&mut working, decode_scratch)?;
        let target = self.program.goals.get(self.goal.0).ok_or(HostTag::StaleHandle)?;
        let goal = &target.name;
        let inputs = decode_inputs(&self.program, self.goal, input, &[]);
        working += decode_scratch;
        let failed = |working, diagnostics: &[Diagnostic]| {
            let mut report = self.report(working)?;
            report.failed(goal, diagnostics)?;
            let locked = self.registry.get(self.goal).ok_or(HostTag::StaleHandle)?;
            let trust = velme_runtime_core::trust::Trust {
                examples_rerun: Some(false),
                compiler_version: Some(locked.manifest.compiler_version.clone()),
                validation_cached: Some(false),
                effects: Some(Vec::new()),
                grants: Some(Vec::new()),
                ..Default::default()
            };
            report.trust(&trust)?;
            report.finish()
        };
        let inputs = match inputs {
            Ok(inputs) => inputs,
            Err(diagnostics) => return failed(working, &diagnostics),
        };
        let effects = transitive_effects(&self.program, self.goal);
        if self.purpose == HandlePurpose::Run && effects.contains("send") {
            return failed(
                working,
                &[Diagnostic::new(
                    Code::EffectNotAllowed,
                    target.span,
                    "This goal can send a request. Choose Preview to see what it would send.",
                )],
            );
        }
        if !effects.is_empty() && snapshot.is_none() {
            return Err(HostTag::EffectsUnavailable);
        }
        let snapshot = snapshot.unwrap_or(EffectSnapshot {
            file_generation: adapter.file_generation,
            fixtures: &[],
        });
        adapter.check_generation(snapshot.file_generation)?;
        if scope
            .seed
            .is_some_and(|seed| seed > velme_runtime_core::clock::MAX_SEED)
        {
            return Err(HostTag::MalformedProtocol);
        }
        if scope.native_approvals.is_some() {
            return failed(
                working,
                &[Diagnostic::new(
                    Code::EffectOutOfScope,
                    target.span,
                    "Native approvals cannot be imported into a browser run.",
                )],
            );
        }
        project::spend(&mut working, fixture_reserve)?;
        project::spend(
            &mut working,
            browser_effects::CONFIG_RESERVE + self.effects.as_ref().map_or(0, |e| e.reserve),
        )?;
        let mut project = self
            .effects
            .as_deref()
            .cloned()
            .unwrap_or_else(|| ProjectConfig::default().into());
        project.restrict(&effects, scope);
        if let Err(diagnostic) = project.screen(self) {
            return failed(working, &[diagnostic]);
        }
        let frames = 128;
        #[cfg(feature = "parity")]
        let (working, frames) = adapter.probe.tighten(working, frames);
        let host = Arc::new(HostBudget::new(working as u64, frames));
        let browser = BrowserEffects::new(
            Arc::new(project),
            Arc::clone(&adapter.files),
            snapshot,
            self.purpose == HandlePurpose::Preview,
            #[cfg(feature = "parity")]
            adapter.probe.replay,
            Arc::clone(&host),
        )?;
        Ok(Outcome::Scope(Box::new(Snapshot {
            handle: self.handle.clone(),
            goal: goal.clone(),
            purpose: self.purpose,
            generation: snapshot.file_generation,
            payload: Arc::new(Mutex::new(Some(Evaluation {
                inputs,
                flags,
                host,
                browser,
            }))),
        })))
    }

    fn run(&self, snapshot: Evaluation, adapter: &Adapter) -> Result<(Outcome, Option<Files>), HostTag> {
        let Evaluation {
            inputs,
            flags,
            host,
            browser,
        } = snapshot;
        let target = self.program.goals.get(self.goal.0).ok_or(HostTag::StaleHandle)?;
        let goal = &target.name;
        let effects = transitive_effects(&self.program, self.goal);
        let mut options = browser.options(Arc::clone(&adapter.clock), flags.trace, effects.contains("write"));
        #[cfg(feature = "parity")]
        adapter.probe.lower(&mut options);
        if let Some(requests) = &browser.preview {
            let outcome = reports::preview(
                &self.file,
                &self.source,
                &self.diagnostics,
                goal,
                requests,
                &host,
                || self.schedule(inputs, options, &host, adapter),
            )?;
            return Ok((outcome, None));
        }
        let locked = self.registry.get(self.goal).ok_or(HostTag::StaleHandle)?;
        let mut trust = velme_runtime_core::trust::Trust::for_run(target, &locked.manifest.compiler_version, &options);
        let log = browser.evidence.clone();
        options.evidence = Some(log.clone());
        let mut run = self.schedule(inputs, options, &host, adapter)?;
        if effects.iter().all(|effect| *effect == "read") {
            log.finish(&mut trust);
        } else {
            trust.effects = None;
            trust.grants = None;
        }
        if host.exhausted() {
            return Err(HostTag::BrowserResourceLimit);
        }
        if !run.reproducible() && !adapter.injected_timeout() {
            return Err(HostTag::WatchdogStop);
        }
        let mut remaining = host.remaining() as usize;
        let mut batch = browser.take_staged()?;
        let files = if run.outcome.is_ok() && !batch.is_empty() {
            let merged = match adapter.files.merge(&batch, &mut remaining) {
                Ok(files) => match root_obstruction(&files, self.effects.as_deref(), remaining)? {
                    Some(diagnostic) => Err(diagnostic),
                    None => Ok(files),
                },
                Err(MergeError::Limit) => return Err(HostTag::BrowserResourceLimit),
                Err(MergeError::Collision) => Err(Diagnostic::new(
                    Code::WriteConflict,
                    target.span,
                    "The saved paths conflict with the virtual files. No files were saved.",
                )),
                Err(MergeError::Obstructed { file, descendant }) => Err(Diagnostic::new(
                    Code::EffectFailed,
                    target.span,
                    format!(
                        "The virtual file `{file}` blocks a directory needed for `{descendant}`. No files were saved."
                    ),
                )),
            };
            match merged {
                Ok(files) => {
                    project::spend(
                        &mut remaining,
                        batch.iter().map(|(path, _)| size_of::<String>() + path.len()).sum(),
                    )?;
                    run.saved = batch.drain(..).map(|(path, _)| path).collect();
                    Some(files)
                }
                Err(diagnostic) => {
                    run.outcome = Err(sched::Failed::new(goal, vec![diagnostic]));
                    None
                }
            }
        } else {
            None
        };
        let mut report = self.report(remaining)?;
        #[cfg(feature = "parity")]
        adapter.probe.before_report(&mut run);
        report.run(goal, &run, flags.trace)?;
        report.trust(&trust)?;
        #[cfg(feature = "parity")]
        report.tighten(&adapter.probe);
        Ok((report.finish()?, files))
    }

    fn schedule(
        &self,
        inputs: Vec<Value>,
        options: Options,
        host: &Arc<HostBudget>,
        _adapter: &Adapter,
    ) -> Result<GoalRun, HostTag> {
        // A browser run must never enter a dispatch-capable or recording scheduler.
        if options.live_send.is_some() || options.record_events {
            return Err(HostTag::EffectsUnavailable);
        }
        // The scheduler owns a second copy of the loaded project only during evaluation.
        let scheduler_copy = self.retained_bytes as u64;
        if !host.reserve(scheduler_copy) {
            return Err(HostTag::BrowserResourceLimit);
        }
        #[cfg(not(feature = "parity"))]
        let executor = Arc::new(SerialWaveExecutor);
        #[cfg(feature = "parity")]
        let (executor, options) = _adapter.probe.schedule(options);
        let run = sched::run_goal(
            &executor,
            &self.program,
            self.goal,
            &self.source,
            &self.registry,
            inputs,
            options,
        );
        host.release(scheduler_copy);
        #[cfg(feature = "parity")]
        executor.check_admission()?;
        if run.send_execution.is_some() {
            return Err(HostTag::EffectsUnavailable);
        }
        Ok(run)
    }
}

#[derive(Debug)]
struct ZeroClock;

impl Clock for ZeroClock {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

impl velme_synth::WallClock for ZeroClock {
    fn unix_millis(&self) -> i64 {
        0
    }
}
