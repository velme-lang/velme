//! One accepted Worker snapshot. Sections are little-endian u32 length + bytes.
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

/// Execute an accepted, immutable Worker frame with host-supplied sources (R-RUN-44).
pub fn execute_frame(
    build_id: &str,
    mut frame: &[u8],
    clock: Arc<dyn Clock>,
    snapshot: RunSnapshot,
) -> Result<Vec<u8>, HostTag> {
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
    let mut dispatch = |operation| {
        request_id += 1;
        match adapter
            .dispatch(Request {
                protocol: h.protocol,
                build_id: h.build,
                request_id,
                revision: 1,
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
            dispatch(Operation::ImportFiles {
                file_generation: 0,
                files: &files
            })?,
            Outcome::FilesImported
        )
    {
        return Err(MalformedProtocol);
    }
    let project = Project {
        path: h.path.as_bytes(),
        source,
        lock: Some(lock),
        config: (!config.is_empty()).then_some(config),
        artifacts: &artifacts,
    };
    let handle = match dispatch(Operation::LoadLocked {
        project,
        goal: h.goal,
        purpose: if h.preview {
            HandlePurpose::Preview
        } else {
            HandlePurpose::Run
        },
    })? {
        Outcome::Loaded(handle) => handle,
        Outcome::Report(bytes) => return reply(bytes, &adapter, &files),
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
    let inspection = dispatch(Operation::Inspect {
        handle: &handle,
        input: (!input.is_empty()).then_some(input),
        options: RunOptions { trace: h.trace },
        effects: EffectSnapshot {
            file_generation: u64::from(!files.is_empty()),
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
    })?;
    let outcome = match inspection {
        Outcome::Scope(ticket) => dispatch(Operation::Accept(ticket))?,
        other => other,
    };
    #[cfg(feature = "parity")]
    if adapter.probe.unchanged
        && (adapter.file_generation() != u64::from(!files.is_empty())
            || !adapter
                .virtual_files()
                .map(|f| (f.path, f.text))
                .eq(files.iter().map(|f| (f.path, f.text))))
    {
        return Err(MalformedProtocol);
    }
    match outcome {
        Outcome::Report(bytes) => reply(bytes, &adapter, &files),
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

    /// Return the canonical report section, followed by committed path/text sections.
    #[wasm_bindgen]
    pub fn execute(build_id: &str, frame: &[u8]) -> Result<Vec<u8>, String> {
        execute_frame(build_id, frame, Arc::new(Host), RunSnapshot::capture(&Host))
            .map_err(|tag| tag.as_str().to_owned())
    }
}
