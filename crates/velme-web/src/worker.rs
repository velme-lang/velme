//! One immutable Worker inspection. Sections are little-endian u32 length + bytes.
//! Only the bounded control header is JSON. Source, lock, config, input, artifacts
//! virtual files and fixtures stay borrowed through admission, in that order.
//! Each fixture has a URL, body, then one pair of sections per ordered header.

use super::*;
use HostTag::{BrowserResourceLimit, MalformedProtocol};
use velme_ir::Fingerprint;
use velme_runtime_core::clock::RunSnapshot;

const MAX_HEADER: usize = 64 * 1024;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Header<'a> {
    protocol: &'a str,
    build: &'a str,
    path: &'a str,
    goal: &'a str,
    artifacts: Vec<Fingerprint>,
    files: usize,
    trace: bool,
    preview: bool,
    fetch: Vec<&'a str>,
    send: Vec<&'a str>,
    read: Vec<&'a str>,
    write: Vec<&'a str>,
    fixtures: Vec<(u16, usize)>,
    #[cfg(feature = "parity")]
    #[serde(default)]
    probe: crate::parity::Probe,
}

fn section<'a>(frame: &mut &'a [u8]) -> Result<&'a [u8], HostTag> {
    let (size, rest) = frame.split_first_chunk::<4>().ok_or(MalformedProtocol)?;
    let (bytes, rest) = rest
        .split_at_checked(u32::from_le_bytes(*size) as usize)
        .ok_or(MalformedProtocol)?;
    *frame = rest;
    Ok(bytes)
}

fn text<'a>(frame: &mut &'a [u8]) -> Result<&'a str, HostTag> {
    std::str::from_utf8(section(frame)?).map_err(|_| MalformedProtocol)
}

// Encode the canonical report and changed path/text pairs as length-prefixed sections.
// Charge the complete reply before making room for any file payload.
fn reply(mut report: Vec<u8>, adapter: &Adapter, imported: &[VirtualFile<'_>]) -> Result<Vec<u8>, HostTag> {
    let changes = adapter
        .virtual_files()
        .filter(|file| {
            imported
                .binary_search_by_key(&file.path, |entry| entry.path)
                .ok()
                .and_then(|i| imported.get(i))
                .is_none_or(|old| old.text != file.text)
        })
        .collect::<Vec<_>>();
    let mut left = project::MAX_MESSAGE_BYTES;
    project::spend(&mut left, 4 + report.len())?;
    for file in &changes {
        project::spend(&mut left, 8 + file.path.len() + file.text.len())?;
    }
    let size = report.len();
    report
        .try_reserve_exact(project::MAX_MESSAGE_BYTES - left - size)
        .map_err(|_| BrowserResourceLimit)?;
    report.resize(size + 4, 0);
    report.copy_within(..size, 4);
    *report.first_chunk_mut::<4>().ok_or(MalformedProtocol)? =
        u32::try_from(size).map_err(|_| BrowserResourceLimit)?.to_le_bytes();
    for file in changes {
        for field in [file.path, file.text] {
            report.extend(
                u32::try_from(field.len())
                    .map_err(|_| BrowserResourceLimit)?
                    .to_le_bytes(),
            );
            report.extend_from_slice(field.as_bytes());
        }
    }
    Ok(report)
}

enum Inspection {
    Refused(Vec<u8>),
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
        let files = imported.iter().collect::<Vec<_>>();
        #[cfg(feature = "parity")]
        if self.adapter.probe.unchanged && !Arc::ptr_eq(&imported, &self.adapter.files) {
            return Err(MalformedProtocol);
        }
        match outcome {
            Outcome::Report(bytes) => reply(bytes, &self.adapter, &files),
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
    match inspect_frame(build_id, frame, clock, snapshot, 1, 0)? {
        Inspection::Refused(bytes) => Ok(bytes),
        Inspection::Ready(inspection) => inspection.accept(),
    }
}

fn inspect_frame(
    build_id: &str,
    mut frame: &[u8],
    clock: Arc<dyn Clock>,
    snapshot: RunSnapshot,
    revision: u64,
    generation: u64,
) -> Result<Inspection, HostTag> {
    if frame.len() > project::MAX_MESSAGE_BYTES {
        return Err(BrowserResourceLimit);
    }
    let header = section(&mut frame)?;
    if header.len() > MAX_HEADER {
        return Err(BrowserResourceLimit);
    }
    let h: Header<'_> = serde_json::from_slice(header).map_err(|_| MalformedProtocol)?;
    if h.files > virtual_files::MAX_FILES {
        return Err(BrowserResourceLimit);
    }
    let source = section(&mut frame)?;
    let lock = section(&mut frame)?;
    let config = section(&mut frame)?;
    let input = section(&mut frame)?;
    let artifacts = h
        .artifacts
        .into_iter()
        .map(|id| {
            Ok(ArtifactBytes {
                id,
                bytes: section(&mut frame)?,
            })
        })
        .collect::<Result<Vec<_>, HostTag>>()?;
    let mut files = (0..h.files)
        .map(|_| {
            let path = text(&mut frame)?;
            let text = text(&mut frame)?;
            Ok(VirtualFile { path, text })
        })
        .collect::<Result<Vec<_>, HostTag>>()?;
    let mut responses = Vec::new();
    for (status, count) in h.fixtures {
        if count > velme_runtime_core::fetch::MAX_RESPONSE_HEADERS {
            return Err(BrowserResourceLimit);
        }
        let url = text(&mut frame)?;
        let body = section(&mut frame)?;
        let headers = (0..count)
            .map(|_| Ok((text(&mut frame)?, text(&mut frame)?)))
            .collect::<Result<Vec<_>, HostTag>>()?;
        responses.push((url, status, headers, body));
    }
    if !frame.is_empty() {
        return Err(MalformedProtocol);
    }

    let mut adapter = Adapter::new(clock, build_id);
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
        path: h.path.as_bytes(),
        source,
        lock: Some(lock),
        config: (!config.is_empty()).then_some(config),
        artifacts: &artifacts,
    };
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
        Outcome::Report(bytes) => return reply(bytes, &adapter, &files).map(Inspection::Refused),
        _ => return Err(MalformedProtocol),
    };
    let fixtures = responses
        .iter()
        .map(|(url, status, headers, body)| FetchFixture {
            url,
            status: *status,
            headers,
            body,
        })
        .collect::<Vec<_>>();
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
        Outcome::Report(bytes) => reply(bytes, &adapter, &files).map(Inspection::Refused),
        _ => Err(MalformedProtocol),
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::*;
    use velme_runtime_core::clock::RunSources;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[cfg(feature = "parity")]
        #[wasm_bindgen(js_namespace = velmeHost)]
        pub(super) fn observe_accept();
        #[wasm_bindgen(js_namespace = velmeHost)]
        fn monotonic() -> f64;
        #[wasm_bindgen(js_namespace = velmeHost)]
        fn utc() -> f64;
        #[wasm_bindgen(js_namespace = velmeHost)]
        fn entropy() -> f64;
    }

    #[derive(Debug)]
    struct Host;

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

    fn tag(error: HostTag) -> String {
        error.as_str().to_owned()
    }

    /// An owned Worker inspection, retained until replacement or acceptance (R-RUN-44).
    #[wasm_bindgen]
    pub struct WorkerInspection(Inspection);

    /// Preflight a complete snapshot without executing its goal (R-RUN-44).
    #[wasm_bindgen]
    pub fn inspect(build_id: &str, frame: &[u8], revision: u64, generation: u64) -> Result<WorkerInspection, String> {
        inspect_frame(
            build_id,
            frame,
            Arc::new(Host),
            RunSnapshot::capture(&Host),
            revision,
            generation,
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
            let projection = serde_json::json!({
                "goal": snapshot.goal(),
                "preview": snapshot.purpose() == HandlePurpose::Preview,
                "fetch": scope.fetch(),
                "send": scope.send().collect::<Vec<_>>(),
                "read": scope.read().collect::<Vec<_>>(),
                "write": scope.write().collect::<Vec<_>>(),
                "limits": scope.limits(),
                "now_ms": scope.now_ms(),
                "seed": scope.seed(),
            })
            .to_string();
            if projection.len() > project::MAX_MESSAGE_BYTES {
                return Err(tag(BrowserResourceLimit));
            }
            Ok(Some(projection))
        }

        /// Consume a terminal preflight report without issuing a ticket (R-RUN-44).
        pub fn refusal(self) -> Result<Vec<u8>, String> {
            match self.0 {
                Inspection::Refused(bytes) => Ok(bytes),
                Inspection::Ready(_) => Err(tag(MalformedProtocol)),
            }
        }

        /// Consume this inspection once and return the report and file changes (R-RUN-44).
        pub fn accept(self) -> Result<Vec<u8>, String> {
            match self.0 {
                Inspection::Ready(inspection) => inspection.accept().map_err(tag),
                Inspection::Refused(_) => Err(tag(MalformedProtocol)),
            }
        }
    }
}
