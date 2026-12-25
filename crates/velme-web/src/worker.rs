//! One immutable Worker inspection. Sections are little-endian u32 length + bytes.
//! Only the bounded control header is JSON. Source, lock, config, input, artifacts
//! virtual files and fixtures stay borrowed through admission, in that order.
//! Each fixture has a URL, body, then one pair of sections per ordered header.

use super::*;
use HostTag::{BrowserResourceLimit, MalformedProtocol};
use velme_ir::Fingerprint;
use velme_runtime_core::clock::RunSnapshot;
use velme_runtime_core::questions::MAX_QUESTIONS;

pub(crate) const MAX_HEADER: usize = 64 * 1024;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Header<'a> {
    pub(crate) protocol: &'a str,
    pub(crate) build: &'a str,
    pub(crate) path: &'a str,
    #[serde(default)]
    pub(crate) lock_path: Option<&'a str>,
    pub(crate) goal: &'a str,
    pub(crate) artifacts: Vec<Fingerprint>,
    pub(crate) files: usize,
    pub(crate) trace: bool,
    pub(crate) preview: bool,
    #[serde(default)]
    pub(crate) load_only: bool,
    /// How many questions about the locked program are wanted instead of a run (R-WEB-21). The input section is then
    /// the inputs already asked about, as a JSON array, or empty.
    #[serde(default)]
    pub(crate) questions: Option<usize>,
    pub(crate) fetch: Vec<&'a str>,
    pub(crate) send: Vec<&'a str>,
    pub(crate) read: Vec<&'a str>,
    pub(crate) write: Vec<&'a str>,
    pub(crate) fixtures: Vec<(u16, usize)>,
    #[cfg(feature = "parity")]
    #[serde(default)]
    probe: crate::parity::Probe,
}

// Gallery identifiers include the directory containing velme.lock. Validate
// the entire identifier before resolving the file relative to that lock.
pub(crate) fn source_path<'a>(path: &'a str, lock: Option<&str>) -> Result<&'a str, HostTag> {
    use velme_runtime_core::memory::{path_fits, valid_source_path};

    let Some(lock) = lock else {
        return Ok(path);
    };
    if !path_fits(path.as_bytes()) || !path_fits(lock.as_bytes()) {
        return Err(BrowserResourceLimit);
    }
    let (dir, file) = path.rsplit_once('/').ok_or(MalformedProtocol)?;
    if !valid_source_path(path) || lock.rsplit_once('/') != Some((dir, velme_runtime_core::lock::LOCK_FILE)) {
        return Err(MalformedProtocol);
    }
    Ok(file)
}

pub(crate) use crate::fence::section;

pub(crate) fn text<'a>(frame: &mut &'a [u8]) -> Result<&'a str, HostTag> {
    project::utf8(section(frame)?)
}

// Charge section views and outgoing buffers before allocating them.
fn buffer<T>(left: &mut usize, count: usize) -> Result<Vec<T>, HostTag> {
    project::spend(left, count.checked_mul(size_of::<T>()).ok_or(BrowserResourceLimit)?)?;
    let mut values = Vec::new();
    values.try_reserve_exact(count).map_err(|_| BrowserResourceLimit)?;
    Ok(values)
}

// The inspection payload and scheduler have dropped. The adapter, original frame,
// old and new files and serialized report still overlap the outgoing buffer.
fn reply(report: Vec<u8>, adapter: &Adapter, imported: &Arc<Files>) -> Result<Vec<u8>, HostTag> {
    let mut working = adapter.working().available(0)?;
    if !Arc::ptr_eq(imported, &adapter.files) {
        project::spend(&mut working, imported.additional_bytes(&adapter.files))?;
    }
    let mut left = project::MAX_MESSAGE_BYTES;
    project::spend(&mut left, project::SECTION_BYTES + report.len())?;
    for file in adapter.files.changed_since(imported) {
        project::spend(
            &mut left,
            2 * project::SECTION_BYTES + file.path.len() + file.text.len(),
        )?;
    }
    let size = project::MAX_MESSAGE_BYTES - left;
    // The report is dropped before the WASM return buffer is copied into JS.
    project::spend(&mut working, report.capacity().max(size))?;
    let mut bytes = buffer::<u8>(&mut working, size)?;
    let mut section = |field: &[u8]| -> Result<(), HostTag> {
        let len = u32::try_from(field.len()).map_err(|_| BrowserResourceLimit)?;
        bytes.extend(len.to_le_bytes());
        bytes.extend_from_slice(field);
        Ok(())
    };
    section(&report)?;
    for file in adapter.files.changed_since(imported) {
        section(file.path.as_bytes())?;
        section(file.text.as_bytes())?;
    }
    Ok(bytes)
}

enum Inspection {
    Report(Vec<u8>),
    Ready(Box<Inspected>),
}

struct Inspected {
    adapter: Adapter,
    snapshot: Box<Snapshot>,
    revision: u64,
    request_id: u64,
}

impl Inspected {
    fn accept(mut self) -> Result<Vec<u8>, HostTag> {
        #[cfg(all(target_arch = "wasm32", feature = "parity"))]
        wasm::observe_accept();
        let imported = Arc::clone(&self.adapter.files);
        let build = self.adapter.build_id.clone();
        let outcome = self
            .adapter
            .dispatch(Request {
                protocol: PROTOCOL,
                build_id: &build,
                request_id: self.request_id,
                revision: self.revision,
                operation: Operation::Accept(self.snapshot),
            })
            .ok_or(MalformedProtocol)?
            .outcome;
        #[cfg(feature = "parity")]
        if self.adapter.probe.unchanged && !Arc::ptr_eq(&imported, &self.adapter.files) {
            return Err(MalformedProtocol);
        }
        match outcome {
            Outcome::Report(bytes) => reply(bytes, &self.adapter, &imported),
            Outcome::Host(tag) => Err(tag),
            _ => Err(MalformedProtocol),
        }
    }
}

/// Native parity driver for an explicitly accepted dossier case (AC-RUN-67).
#[cfg(feature = "parity")]
pub fn execute_frame(
    build_id: &str,
    frame: &[u8],
    clock: Arc<dyn Clock>,
    snapshot: RunSnapshot,
) -> Result<Vec<u8>, HostTag> {
    match inspect_frame(build_id, frame, frame.len(), clock, snapshot, (1, 0), false)? {
        Inspection::Report(bytes) => Ok(bytes),
        Inspection::Ready(inspection) => inspection.accept(),
    }
}

fn inspect_frame(
    build_id: &str,
    mut frame: &[u8],
    backing_bytes: usize,
    clock: Arc<dyn Clock>,
    snapshot: RunSnapshot,
    (revision, generation): (u64, u64),
    check: bool,
) -> Result<Inspection, HostTag> {
    let backing_bytes = backing_bytes.max(frame.len());
    if backing_bytes > project::MAX_MESSAGE_BYTES {
        return Err(BrowserResourceLimit);
    }
    // Keep the JS backing store and the wasm-bindgen input copy charged across
    // dispatches. A subarray may own more storage than its visible frame.
    let mut left = project::WORKING_BYTES;
    project::spend(&mut left, backing_bytes)?;
    project::spend(&mut left, frame.len())?;
    project::spend(&mut left, build_id.len())?;
    let header = section(&mut frame)?;
    if header.len() > MAX_HEADER {
        return Err(BrowserResourceLimit);
    }
    // Borrowed string arrays can use two pointer pairs per three JSON bytes
    // during growth. Include the header's other vectors and decoder scratch.
    const HEADER_RESERVE_PER_BYTE: usize = 16;
    project::spend(&mut left, header.len() * HEADER_RESERVE_PER_BYTE)?;
    let h: Header<'_> = serde_json::from_slice(header).map_err(|_| MalformedProtocol)?;
    if h.files > virtual_files::MAX_FILES {
        return Err(BrowserResourceLimit);
    }
    let source = section(&mut frame)?;
    let lock = section(&mut frame)?;
    let config = section(&mut frame)?;
    let input = section(&mut frame)?;
    let mut artifacts = buffer(&mut left, h.artifacts.len())?;
    for id in h.artifacts {
        artifacts.push(ArtifactBytes {
            id,
            bytes: section(&mut frame)?,
        });
    }
    let mut files = buffer(&mut left, h.files)?;
    for _ in 0..h.files {
        files.push(VirtualFile {
            path: text(&mut frame)?,
            text: text(&mut frame)?,
        });
    }
    let mut responses = buffer(&mut left, h.fixtures.len())?;
    let mut fixtures = buffer(&mut left, h.fixtures.len())?;
    for (status, count) in h.fixtures {
        if count > velme_runtime_core::fetch::MAX_RESPONSE_HEADERS {
            return Err(BrowserResourceLimit);
        }
        let url = text(&mut frame)?;
        let body = section(&mut frame)?;
        let mut headers = buffer(&mut left, count)?;
        for _ in 0..count {
            headers.push((text(&mut frame)?, text(&mut frame)?));
        }
        responses.push((url, status, headers, body));
    }
    // Questions run nothing live and show nothing of a run, so they go with no other mode.
    let mixed = h.questions.is_some() && (check || h.load_only || h.preview || h.trace);
    let uncounted = h.questions.is_some_and(|wanted| !(1..=MAX_QUESTIONS).contains(&wanted));
    if mixed || uncounted || !frame.is_empty() || h.protocol != PROTOCOL || h.build != build_id {
        return Err(MalformedProtocol);
    }

    // Only an admitted frame supersedes the ticket. Free it before loading
    // another project against the same working-memory allowance (AC-CMP-13).
    #[cfg(target_arch = "wasm32")]
    wasm::admit_inspection();
    let mut adapter = Adapter::new(clock, build_id);
    adapter.outer = Some(project::WORKING_BYTES - left);
    #[cfg(feature = "parity")]
    {
        adapter.probe = h.probe;
    }
    files.sort_unstable_by_key(|file| file.path);
    let mut request_id = 0;
    let mut dispatch = |adapter: &mut Adapter, operation| {
        request_id += 1;
        match adapter
            .dispatch(Request {
                protocol: h.protocol,
                build_id: h.build,
                request_id,
                revision,
                operation,
            })
            .ok_or(MalformedProtocol)?
            .outcome
        {
            Outcome::Host(tag) => Err(tag),
            outcome => Ok(outcome),
        }
    };
    if !files.is_empty()
        && !matches!(
            dispatch(
                &mut adapter,
                Operation::ImportFiles {
                    file_generation: 0,
                    files: &files
                }
            )?,
            Outcome::FilesImported
        )
    {
        return Err(MalformedProtocol);
    }
    // Import reconstructs the controller's committed generation, without a new edit.
    adapter.file_generation = generation;
    let project = Project {
        path: source_path(h.path, h.lock_path)?.as_bytes(),
        source,
        lock: Some(lock),
        config: (!config.is_empty()).then_some(config),
        artifacts: &artifacts,
    };
    if check {
        return match dispatch(&mut adapter, Operation::Check(project))? {
            Outcome::Report(bytes) => reply(bytes, &adapter, &adapter.files).map(Inspection::Report),
            _ => Err(MalformedProtocol),
        };
    }
    let handle = match dispatch(
        &mut adapter,
        Operation::LoadLocked {
            project,
            goal: h.goal,
            purpose: if h.preview {
                HandlePurpose::Preview
            } else {
                HandlePurpose::Run
            },
        },
    )? {
        Outcome::Loaded(handle) => handle,
        Outcome::Report(bytes) => return reply(bytes, &adapter, &adapter.files).map(Inspection::Report),
        _ => return Err(MalformedProtocol),
    };
    if let Some(wanted) = h.questions {
        let report = adapter.questions(&handle, wanted, input)?;
        return reply(report, &adapter, &adapter.files).map(Inspection::Report);
    }
    // D-332: import verifies the locked program without preparing an invocation.
    if h.load_only {
        return reply(b"admitted".to_vec(), &adapter, &adapter.files).map(Inspection::Report);
    }
    for (url, status, headers, body) in &responses {
        fixtures.push(FetchFixture {
            url,
            status: *status,
            headers,
            body,
        });
    }
    let inspection = dispatch(
        &mut adapter,
        Operation::Inspect {
            handle: &handle,
            input: (!input.is_empty()).then_some(input),
            options: RunOptions { trace: h.trace },
            effects: EffectSnapshot {
                file_generation: generation,
                fixtures: &fixtures,
            },
            scope: Scope {
                now_ms: Some(snapshot.now_ms),
                seed: Some(snapshot.seed),
                fetch: &h.fetch,
                read: &h.read,
                write: &h.write,
                send: &h.send,
                ..Scope::default()
            },
        },
    )?;
    match inspection {
        Outcome::Scope(snapshot) => Ok(Inspection::Ready(Box::new(Inspected {
            adapter,
            snapshot,
            revision,
            request_id: request_id + 1,
        }))),
        Outcome::Report(bytes) => reply(bytes, &adapter, &adapter.files).map(Inspection::Report),
        _ => Err(MalformedProtocol),
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) mod wasm {
    use super::*;
    use velme_runtime_core::clock::RunSources;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = velmeHost)]
        pub(super) fn admit_inspection();
        #[cfg(feature = "parity")]
        #[wasm_bindgen(js_namespace = velmeHost)]
        pub(super) fn observe_accept();
        #[wasm_bindgen(js_namespace = velmeHost)]
        fn monotonic() -> f64;
        #[wasm_bindgen(js_namespace = velmeHost)]
        pub(crate) fn utc() -> f64;
        #[wasm_bindgen(js_namespace = velmeHost)]
        fn entropy() -> f64;
    }

    #[derive(Debug)]
    pub(crate) struct Host;

    impl Clock for Host {
        fn now(&self) -> std::time::Duration {
            std::time::Duration::from_secs_f64(monotonic() / 1000.0)
        }
    }

    impl RunSources for Host {
        fn seed(&self) -> u64 {
            entropy() as u64
        }
        fn unix_millis(&self) -> u64 {
            utc() as u64
        }
    }

    pub(crate) fn tag(error: HostTag) -> String {
        error.as_str().to_owned()
    }

    // Serialize borrowed fields directly. Count the exact escaped size before
    // allocating the scope string alongside the retained inspection.
    #[derive(serde::Serialize)]
    struct Projection<'a> {
        goal: &'a str,
        preview: bool,
        fetch: &'a [String],
        send: Vec<PublicRoute<'a>>,
        read: Vec<&'a str>,
        write: Vec<&'a str>,
        limits: &'a std::collections::BTreeMap<String, u64>,
        now_ms: Option<u64>,
        seed: Option<u64>,
    }

    #[derive(Default)]
    struct Count(usize);

    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn project_scope(snapshot: &Snapshot, scope: &EffectiveScope) -> Result<String, HostTag> {
        let payload = snapshot.payload.lock().map_err(|_| MalformedProtocol)?;
        let mut left = payload.as_ref().ok_or(HostTag::StaleHandle)?.host.remaining() as usize;
        let mut send = buffer(&mut left, scope.send().len())?;
        let mut read = buffer(&mut left, scope.read().count())?;
        let mut write = buffer(&mut left, scope.write().count())?;
        send.extend(scope.send());
        read.extend(scope.read());
        write.extend(scope.write());
        let projection = Projection {
            goal: snapshot.goal(),
            preview: snapshot.purpose() == HandlePurpose::Preview,
            fetch: scope.fetch(),
            send,
            read,
            write,
            limits: scope.limits(),
            now_ms: scope.now_ms(),
            seed: scope.seed(),
        };
        let mut count = Count::default();
        serde_json::to_writer(&mut count, &projection).map_err(|_| MalformedProtocol)?;
        if count.0 > project::MAX_MESSAGE_BYTES {
            return Err(BrowserResourceLimit);
        }
        // The JS string can take two bytes per UTF-8 input byte while copying.
        project::spend(&mut left, 2 * count.0)?;
        let mut bytes = buffer(&mut left, count.0)?;
        serde_json::to_writer(&mut bytes, &projection).map_err(|_| MalformedProtocol)?;
        String::from_utf8(bytes).map_err(|_| MalformedProtocol)
    }

    /// An owned Worker inspection, retained until replacement or acceptance (R-RUN-44).
    #[wasm_bindgen]
    pub struct WorkerInspection(Inspection);

    /// Identify the protocol of the instantiated module (R-WEB-02).
    #[wasm_bindgen]
    pub fn protocol() -> String {
        PROTOCOL.to_owned()
    }

    /// Check or inspect the transferred project without executing it (R-WEB-02).
    #[wasm_bindgen]
    pub fn inspect(
        build_id: &str,
        frame: &[u8],
        revision: u64,
        generation: u64,
        backing_bytes: usize,
        check: bool,
    ) -> Result<WorkerInspection, String> {
        inspect_frame(
            build_id,
            frame,
            backing_bytes,
            Arc::new(Host),
            RunSnapshot::capture(&Host),
            (revision, generation),
            check,
        )
        .map(WorkerInspection)
        .map_err(tag)
    }

    #[wasm_bindgen]
    impl WorkerInspection {
        /// Project only the accepted root and its effective public grants (R-RUN-44).
        pub fn scope(&self) -> Result<Option<String>, String> {
            let Inspection::Ready(inspection) = &self.0 else {
                return Ok(None);
            };
            let snapshot = &inspection.snapshot;
            let scope = snapshot.display().ok_or_else(|| tag(HostTag::StaleHandle))?;
            project_scope(snapshot, &scope).map(Some).map_err(tag)
        }

        /// Consume a terminal preflight report without issuing a ticket (R-RUN-44).
        pub fn refusal(self) -> Result<Vec<u8>, String> {
            match self.0 {
                Inspection::Report(bytes) => Ok(bytes),
                Inspection::Ready(_) => Err(tag(MalformedProtocol)),
            }
        }

        /// Consume this inspection once and return the report and file changes (R-RUN-44).
        pub fn accept(self) -> Result<Vec<u8>, String> {
            match self.0 {
                Inspection::Ready(inspection) => inspection.accept().map_err(tag),
                Inspection::Report(_) => Err(tag(MalformedProtocol)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use velme_runtime_core::lock::{LOCK_FILE, Lock};

    #[test]
    fn p7p1b_r3_2_validate_before_resolving_the_lock_relative_path() {
        let path = "examples/math/main.v2.velme";
        assert_eq!(source_path(path, None), Ok(path));
        assert_eq!(source_path(path, Some("examples/math/velme.lock")), Ok("main.v2.velme"));
        assert_eq!(source_path(path, Some("examples/velme.lock")), Err(MalformedProtocol));
        for dir in ["..", "CON"] {
            assert_eq!(
                source_path(
                    &format!("examples/{dir}/main.velme"),
                    Some(&format!("examples/{dir}/velme.lock"))
                ),
                Err(MalformedProtocol)
            );
        }
    }

    #[test]
    fn ac_sec_22_build_check_has_no_execution_ticket() {
        let header = serde_json::json!({
            "protocol":PROTOCOL, "build":RELEASE, "path":"example.velme", "goal":"Main",
            "trace":false, "preview":false, "files":0, "fetch":[], "send":[], "read":[], "write":[],
            "artifacts":[], "fixtures":[]
        })
        .to_string();
        let mut frame = Vec::new();
        for field in [header.as_bytes(), b"bad source", b"", b"", b"{}"] {
            frame.extend(u32::try_from(field.len()).expect("length").to_le_bytes());
            frame.extend(field);
        }
        let Inspection::Report(bytes) = inspect_frame(
            RELEASE,
            &frame,
            frame.len(),
            Arc::new(ZeroClock),
            RunSnapshot { now_ms: 0, seed: 1 },
            (1, 0),
            true,
        )
        .expect("check") else {
            panic!("Check admitted execution")
        };
        let mut reply = bytes.as_slice();
        let report: serde_json::Value = serde_json::from_slice(section(&mut reply).expect("report")).expect("JSON");
        assert!(report["results"].as_array().expect("results").is_empty());
        assert!(!report["diagnostics"].as_array().expect("diagnostics").is_empty());
        assert!(reply.is_empty());
    }

    /// One locked example goal as a frame, with `change` made to its header and its source.
    fn questions_frame(asked: &str, change: impl FnOnce(&mut serde_json::Value, &mut String)) -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/playground");
        let (file, goal) = ("form.velme", "FormCommit");
        let mut source = fs::read_to_string(dir.join(file)).expect("source");
        let lock = fs::read_to_string(dir.join(LOCK_FILE)).expect("lock");
        let parsed = Lock::parse(&lock).expect("valid lock");
        let pins = parsed.entries.entries().iter().filter(|entry| entry.file == file);
        let ids: Vec<Fingerprint> = pins.map(|entry| entry.artifact).collect();
        let mut header = serde_json::json!({
            "protocol":PROTOCOL, "build":RELEASE, "path":file, "goal":goal, "questions":3,
            "trace":false, "preview":false, "files":0, "fetch":[], "send":[], "read":[], "write":[],
            "artifacts":ids, "fixtures":[]
        });
        change(&mut header, &mut source);
        let header = header.to_string();
        let mut frame = Vec::new();
        let mut section = |bytes: &[u8]| {
            frame.extend(u32::try_from(bytes.len()).expect("length").to_le_bytes());
            frame.extend(bytes);
        };
        for bytes in [header.as_str(), &source, &lock, "", asked] {
            section(bytes.as_bytes());
        }
        for id in ids {
            section(&fs::read(dir.join(format!(".velme/artifacts/b3-{}.json", id.hex()))).expect("artifact"));
        }
        frame
    }

    fn ask(frame: &[u8], check: bool) -> Result<serde_json::Value, HostTag> {
        let clock = Arc::new(ZeroClock);
        let snapshot = RunSnapshot { now_ms: 0, seed: 1 };
        match inspect_frame(RELEASE, frame, frame.len(), clock, snapshot, (1, 0), check)? {
            Inspection::Report(bytes) => {
                let mut reply = bytes.as_slice();
                let report = serde_json::from_slice(section(&mut reply)?).expect("JSON");
                assert!(reply.is_empty());
                Ok(report)
            }
            Inspection::Ready(_) => panic!("questions leave no ticket"),
        }
    }

    #[test]
    fn ac_web_21_the_worker_answers_with_questions() {
        let answer = ask(&questions_frame("", |_, _| {}), false).expect("an answer");
        let questions = answer["questions"].as_array().expect("questions");
        assert_eq!(questions.len(), 3, "{answer}");
        for question in questions {
            assert!(question["inputs"].as_str().is_some_and(|text| text.starts_with('{')));
            assert!(!question["took"].as_array().expect("branches").is_empty());
        }
        // What was asked about isn't asked again, and fewer can be wanted.
        let first = questions[0]["inputs"].as_str().expect("text");
        let one = |asked: &str| {
            let frame = questions_frame(asked, |header, _| header["questions"] = 1.into());
            ask(&frame, false).expect("an answer")["questions"].clone()
        };
        assert_eq!(one("")[0], questions[0]);
        assert_eq!(one(&format!("[{first}]"))[0], questions[1]);
        // Inputs of another signature are no mistake.
        assert_eq!(one(r#"[{"gone":1}]"#)[0], questions[0]);
    }

    #[test]
    fn ac_web_21_a_stale_or_missing_lock_gives_the_report_of_a_run() {
        // Another plan for a goal with a lock entry, and a file without one.
        let edits: [fn(&mut serde_json::Value, &mut String); 2] = [
            |_, source| *source = source.replace("plan: |\n        ", "plan: |\n        Now "),
            |header, _| header["path"] = "other.velme".into(),
        ];
        for edit in edits {
            let report = ask(&questions_frame("", edit), false).expect("a report");
            assert_eq!(report["results"][0]["diagnostics"][0]["code"], "VL0702");
            let run = questions_frame("", |header, source| {
                edit(header, source);
                header.as_object_mut().expect("header").remove("questions");
            });
            assert_eq!(report, ask(&run, false).expect("a report"));
        }
    }

    #[test]
    fn ac_web_21_questions_go_with_no_other_mode() {
        for mode in ["load_only", "preview", "trace"] {
            let frame = questions_frame("", |header, _| header[mode] = true.into());
            assert_eq!(ask(&frame, false), Err(MalformedProtocol), "{mode}");
        }
        // Finding 6: a number R-WEB-21 doesn't allow isn't clamped.
        for wanted in [0, 4, 1000] {
            let frame = questions_frame("", |header, _| header["questions"] = wanted.into());
            assert_eq!(ask(&frame, false), Err(MalformedProtocol), "{wanted}");
        }
        assert_eq!(ask(&questions_frame("", |_, _| {}), true), Err(MalformedProtocol));
        assert_eq!(ask(&questions_frame("[", |_, _| {}), false), Err(MalformedProtocol));
    }

    #[test]
    fn p7b_g8_5_aggregate_frame_and_reply() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/beginner");
        let file = "double_then_add_one.velme";
        let mut source = fs::read(dir.join(file)).expect("source");
        source.resize(256 * 1024, b' ');
        let lock = fs::read_to_string(dir.join(LOCK_FILE)).expect("lock");
        let parsed = Lock::parse(&lock).expect("valid lock");
        let id = parsed.entries.entry(file, "Double").expect("Double pin").artifact;
        let artifact = fs::read(dir.join(format!(".velme/artifacts/b3-{}.json", id.hex()))).expect("artifact");
        let header = serde_json::json!({
            "protocol":PROTOCOL, "build":RELEASE, "path":file, "goal":"Double",
            "trace":false, "preview":false, "files":1, "fetch":[], "send":[], "read":[], "write":[],
            "artifacts":[id], "fixtures":[[200,0]]
        })
        .to_string();
        let mut frame = Vec::with_capacity(project::MAX_MESSAGE_BYTES);
        for bytes in [
            header.as_bytes(),
            &source,
            lock.as_bytes(),
            b"[effects.limits]\nfetch_max_bytes = \"16 MiB\"\n",
            br#"{"x":3.5}"#,
            &artifact,
            b"data/file",
        ] {
            frame.extend(u32::try_from(bytes.len()).expect("section").to_le_bytes());
            frame.extend_from_slice(bytes);
        }
        frame.extend(
            u32::try_from(virtual_files::MAX_FILE_BYTES)
                .expect("file size")
                .to_le_bytes(),
        );
        frame.resize(frame.len() + virtual_files::MAX_FILE_BYTES, b'x');
        let url = b"https://rates.example/";
        frame.extend(u32::try_from(url.len()).expect("url").to_le_bytes());
        frame.extend(url);
        let body = project::MAX_MESSAGE_BYTES - frame.len() - project::SECTION_BYTES;
        frame.extend(u32::try_from(body).expect("body").to_le_bytes());
        frame.resize(project::MAX_MESSAGE_BYTES, b'x');
        let inspect = |backing| {
            inspect_frame(
                RELEASE,
                &frame,
                backing,
                Arc::new(ZeroClock),
                RunSnapshot { now_ms: 0, seed: 1 },
                (1, 0),
                false,
            )
        };
        assert!(matches!(inspect(frame.len() + 1), Err(BrowserResourceLimit)));
        let ready = || match inspect(frame.len()).expect("full frame fits") {
            Inspection::Ready(request) => request,
            Inspection::Report(bytes) => panic!("refused {:?}", String::from_utf8_lossy(&bytes)),
        };
        let request = ready();
        let Inspected { adapter, snapshot, .. } = *request;
        let retained = 2 * frame.len() + virtual_files::MAX_FILE_BYTES;
        {
            let payload = snapshot.payload.lock().expect("inspection");
            let live = payload.as_ref().expect("payload").host.remaining() as usize;
            assert!(live < project::WORKING_BYTES - retained - body - source.len());
        }
        drop(snapshot);
        // The original frame and imported files survive through the last reply copy.
        let remaining = adapter.working().available(0).expect("retained state");
        assert!(remaining < project::WORKING_BYTES - retained);
        let limit = remaining / 2;
        assert!((16 * 1024 * 1024..project::MAX_MESSAGE_BYTES).contains(&limit));
        let encode = |size| {
            let mut report = vec![b' '; size - project::SECTION_BYTES];
            report[..2].copy_from_slice(b"{}");
            reply(report, &adapter, &adapter.files)
        };
        assert_eq!(encode(limit).expect("last fitting reply").len(), limit);
        assert!(matches!(encode(limit + 1), Err(BrowserResourceLimit)));
        drop(adapter);
        let reply = ready().accept().expect("run");
        let mut bytes = reply.as_slice();
        let report: serde_json::Value = serde_json::from_slice(section(&mut bytes).expect("report")).expect("JSON");
        assert_eq!(report["results"][0]["result"], 7);
        assert!(bytes.is_empty());
    }
}
