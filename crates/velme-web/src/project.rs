//! Admission and the read-only view of an incoming project snapshot.

use std::collections::BTreeMap;
use std::str;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use velme_diagnostics::Diagnostic;
use velme_ir::Fingerprint;
use velme_runtime_core::artifact::{Artifact, Manifest};
use velme_runtime_core::config::{PROJECT_FILE, ProjectConfig};
use velme_runtime_core::files::{MAX_PATH_BYTES, component_refusal, fold};
use velme_runtime_core::input::MAX_INPUT_BYTES;
use velme_runtime_core::lock::{Lock, MAX_LOCK_BYTES};
use velme_runtime_core::locked::source_contradictions;
use velme_runtime_core::store::{self, ArtifactReader, LoadError, MAX_ARTIFACT_BYTES, ValidationReservation};
use velme_sema::hir::{Budget, Program};
use velme_syntax::SourceFile;

use crate::HostTag::{self, BrowserResourceLimit, MalformedProtocol};

pub(super) const MAX_PATH_COMPONENTS: usize = 32;
const MAX_SOURCE_BYTES: usize = 256 * 1024;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
pub(super) const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_JSON_FRAMES: usize = 128;
const JSON_SLOT_BYTES: usize = 96;
const MAX_LIVE_BYTES: usize = 128 * 1024 * 1024;
const FIXED_BYTES: usize = 4 * 1024 * 1024;
// A terminal host reply still fits when the data message or working-memory allowance is spent.
pub(super) const TERMINAL_REPLY_BYTES: usize = 256;
pub(super) const WORKING_BYTES: usize = MAX_LIVE_BYTES - FIXED_BYTES - TERMINAL_REPLY_BYTES;

// A frame length, operation tag and two correlation IDs, followed by length-prefixed sections.
pub(super) const SECTION_BYTES: usize = 4;
const FRAME_HEADER_BYTES: usize = 4 + 1 + 2 * 8;
const REQUEST_HEADER_BYTES: usize = FRAME_HEADER_BYTES + 2 * SECTION_BYTES;
const PROJECT_HEADER_BYTES: usize = 5 * SECTION_BYTES; // Four project buffers and an artifact count.
const RUN_HEADER_BYTES: usize = 8 + 1 + SECTION_BYTES; // Handle, options and input length.
const ARTIFACT_HEADER_BYTES: usize = 32 + SECTION_BYTES;
pub(super) const REPORT_HEADER_BYTES: usize = FRAME_HEADER_BYTES + SECTION_BYTES;

pub(super) fn request_header_bytes(build_id: &str) -> usize {
    REQUEST_HEADER_BYTES + crate::PROTOCOL.len() + build_id.len()
}
const SOURCE_RESERVE_PER_BYTE: usize = 32;

/// An exact artifact address and immutable bytes as stored by the native CLI.
#[derive(Debug, Clone, Copy)]
pub struct ArtifactBytes<'a> {
    /// Address from the project lock.
    pub id: Fingerprint,
    /// Exact artifact file bytes.
    pub bytes: &'a [u8],
}

/// A single source file and the support files available at its project root.
#[derive(Debug, Clone, Copy)]
pub struct Project<'a> {
    /// Normalized slash path of the source, relative to the project root.
    pub path: &'a [u8],
    /// UTF-8 bytes of the source file.
    pub source: &'a [u8],
    /// Optional UTF-8 bytes of the project’s velme.toml.
    pub config: Option<&'a [u8]>,
    /// Optional UTF-8 bytes of the project’s velme.lock.
    pub lock: Option<&'a [u8]>,
    /// Immutable artifacts supplied by address.
    pub artifacts: &'a [ArtifactBytes<'a>],
}

/// A standalone request owns its wire buffers. Worker operations borrow sections
/// of the same already reserved frame, including across inspection and acceptance.
#[derive(Clone, Copy, Default)]
pub(super) struct Working {
    pub(super) outer: Option<usize>,
    pub(super) retained: usize,
}

impl Working {
    pub(super) fn available(self, wire: usize) -> Result<usize, HostTag> {
        let mut remaining = WORKING_BYTES;
        spend(&mut remaining, self.outer.unwrap_or(wire))?;
        spend(&mut remaining, self.retained)?;
        Ok(remaining)
    }
}

pub(super) struct Admitted<'a> {
    path: &'a str,
    source: &'a str,
    config: Option<&'a str>,
    lock: Option<&'a str>,
    store: Store<'a>,
}

impl<'a> Admitted<'a> {
    pub(super) fn new(project: Project<'a>, goal: Option<&str>, held: Working, frame: usize) -> Result<Self, HostTag> {
        let config = project.config.unwrap_or_default();
        let lock = project.lock.unwrap_or_default();
        path_caps(project.path)?;
        cap(project.source.len(), MAX_SOURCE_BYTES)?;
        cap(config.len(), MAX_CONFIG_BYTES)?;
        cap(lock.len(), MAX_LOCK_BYTES as usize)?;
        let mut remaining = MAX_MESSAGE_BYTES;
        for bytes in [
            frame,
            PROJECT_HEADER_BYTES,
            goal.map_or(0, |_| SECTION_BYTES + 1), // Goal length and handle purpose.
            project.path.len(),
            project.source.len(),
            config.len(),
            lock.len(),
            goal.unwrap_or_default().len(),
        ] {
            spend(&mut remaining, bytes)?;
        }
        for artifact in project.artifacts {
            cap(artifact.bytes.len(), MAX_ARTIFACT_BYTES as usize)?;
            spend(&mut remaining, ARTIFACT_HEADER_BYTES)?;
            spend(&mut remaining, artifact.bytes.len())?;
        }
        // Keep room for the input buffers, fixed WASM stack/data, parsing and the handle's decoded registry.
        let mut live = held.available(MAX_MESSAGE_BYTES - remaining)?;
        spend(&mut live, source_reserve(project.source.len()))?;
        spend(
            &mut live,
            crate::browser_effects::CONFIG_RESERVE + config.len() * 8 + lock.len() * 4,
        )?;
        spend(&mut live, project.artifacts.len() * 96)?;

        let path = utf8(project.path)?;
        path_check(path)?;
        if !path.ends_with(".velme") || path.split('/').any(|part| fold(part) == ".velme") {
            return Err(MalformedProtocol);
        }
        let source = utf8(project.source)?;
        let config = project.config.map(utf8).transpose()?;
        let lock = project.lock.map(utf8).transpose()?;
        let mut artifacts = BTreeMap::new();
        for artifact in project.artifacts {
            if artifacts.insert(artifact.id, artifact.bytes).is_some() {
                return Err(MalformedProtocol);
            }
        }
        Ok(Self {
            path,
            source,
            config,
            lock,
            store: Store {
                artifacts,
                remaining: AtomicUsize::new(live),
                initial: live,
                refused: AtomicBool::new(false),
                keep_validated: false,
            },
        })
    }

    pub(super) fn prepare(mut self, check: bool) -> Prepared<'a> {
        self.store.keep_validated = !check;
        let config = self
            .config
            .map(|text| ProjectConfig::parse(text, PROJECT_FILE))
            .transpose();
        let defaults = config
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map_or(Budget::SYSTEM, |config| config.budget.effective());
        let file = SourceFile::new(self.path, self.source);
        let (mut program, mut diagnostics) = velme_sema::analyze_with(&file, defaults);
        if let Some(program) = program
            .as_ref()
            .filter(|_| !diagnostics.iter().any(Diagnostic::is_error))
        {
            diagnostics.extend(velme_synth::domain_passes(program, self.source));
        }
        let effects = match config {
            Ok(config) if !check => config.map(|config| {
                let mut effects = crate::browser_effects::ProjectEffects::from(config);
                effects.reserve = self.config.map_or(0, str::len) * 8;
                effects
            }),
            Ok(_) => None,
            Err(diagnostic) => {
                diagnostics.push(diagnostic);
                None
            }
        };
        if check
            && !diagnostics.iter().any(Diagnostic::is_error)
            && let Some(program) = &program
        {
            diagnostics.extend(source_contradictions(program, self.source));
        }
        if diagnostics.iter().any(Diagnostic::is_error) {
            program = None;
        }
        Prepared {
            path: self.path,
            source: self.source,
            lock: self.lock,
            store: self.store,
            program,
            diagnostics,
            effects,
            config_bytes: self.config.map_or(0, str::len),
        }
    }
}

pub(super) struct Prepared<'a> {
    pub(super) path: &'a str,
    pub(super) source: &'a str,
    pub(super) program: Option<Program>,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) store: Store<'a>,
    lock: Option<&'a str>,
    pub(super) effects: Option<crate::browser_effects::ProjectEffects>,
    config_bytes: usize,
}

impl Prepared<'_> {
    pub(super) fn retained_bytes(&self) -> usize {
        source_reserve(self.source.len()) + self.store.initial - self.store.remaining()
            + self
                .effects
                .as_ref()
                .map_or(0, |_| crate::browser_effects::CONFIG_RESERVE + self.config_bytes * 8)
    }

    pub(super) fn lock(&self) -> Result<Result<Option<Lock>, Diagnostic>, HostTag> {
        let Some(text) = self.lock else {
            return Ok(Ok(None));
        };
        let lock = match Lock::parse(text) {
            Ok(lock) => lock,
            Err(error) => return Ok(Err(error.diagnostic())),
        };
        // The current source path was validated at admission, and the closure only reads pins for that file.
        let selected = fold(self.path);
        if lock
            .entries
            .entries()
            .iter()
            .any(|entry| entry.file != self.path && fold(&entry.file) == selected)
        {
            return Err(MalformedProtocol);
        }
        Ok(Ok(Some(lock)))
    }
}

pub(super) fn run_input(bytes: Option<&[u8]>, frame: usize) -> Result<Option<&str>, HostTag> {
    let mut remaining = MAX_MESSAGE_BYTES;
    for size in [frame, RUN_HEADER_BYTES, bytes.map_or(0, <[u8]>::len)] {
        spend(&mut remaining, size)?;
    }
    bytes
        .map(|bytes| {
            cap(bytes.len(), MAX_INPUT_BYTES as usize)?;
            utf8(bytes)
        })
        .transpose()
}

pub(super) fn input_reserve(text: &str) -> Result<usize, HostTag> {
    let slots = json_slots(text, MAX_JSON_FRAMES).ok_or(BrowserResourceLimit)?;
    Ok(text.len() * 3 + slots * JSON_SLOT_BYTES)
}

fn source_reserve(bytes: usize) -> usize {
    bytes * SOURCE_RESERVE_PER_BYTE
}

fn path_caps(path: &[u8]) -> Result<(), HostTag> {
    cap(path.len(), MAX_PATH_BYTES)?;
    cap(path.split(|&byte| byte == b'/').count(), MAX_PATH_COMPONENTS)
}

fn path_check(path: &str) -> Result<(), HostTag> {
    if path
        .split('/')
        .any(|part| part.is_empty() || component_refusal(part).is_some())
    {
        return Err(MalformedProtocol);
    }
    Ok(())
}

fn utf8(bytes: &[u8]) -> Result<&str, HostTag> {
    str::from_utf8(bytes).map_err(|_| MalformedProtocol)
}

fn cap(actual: usize, limit: usize) -> Result<(), HostTag> {
    (actual <= limit).then_some(()).ok_or(BrowserResourceLimit)
}

pub(super) fn spend(remaining: &mut usize, bytes: usize) -> Result<(), HostTag> {
    *remaining = remaining.checked_sub(bytes).ok_or(BrowserResourceLimit)?;
    Ok(())
}

pub(super) struct Store<'a> {
    artifacts: BTreeMap<Fingerprint, &'a [u8]>,
    remaining: AtomicUsize,
    initial: usize,
    refused: AtomicBool,
    keep_validated: bool,
}

impl Store<'_> {
    fn text(&self, id: Fingerprint) -> Result<&str, LoadError> {
        let bytes = self.artifacts.get(&id).ok_or(LoadError::Unavailable { id })?;
        store::checked_text(id, bytes)
    }

    fn footprint(&self, id: Fingerprint, text: &str) -> Result<usize, LoadError> {
        json_slots(text, MAX_JSON_FRAMES)
            .map(|slots| text.len() * 4 + slots * JSON_SLOT_BYTES)
            .ok_or_else(|| self.refuse(id))
    }

    fn refuse(&self, id: Fingerprint) -> LoadError {
        self.refused.store(true, Relaxed);
        LoadError::Unavailable { id }
    }

    fn reserve(&self, id: Fingerprint, bytes: usize, retained: usize) -> Result<ArtifactSpace<'_>, LoadError> {
        self.remaining
            .fetch_update(Relaxed, Relaxed, |remaining| remaining.checked_sub(bytes))
            .map_err(|_| self.refuse(id))?;
        Ok(ArtifactSpace {
            store: self,
            bytes,
            retained,
        })
    }

    pub(super) fn remaining(&self) -> usize {
        self.remaining.load(Relaxed)
    }

    pub(super) fn release_registry(&self) {
        // Registry::load already dropped each validated goal when the closure was incomplete.
        self.remaining.store(self.initial, Relaxed);
    }

    pub(super) fn check_limit(&self) -> Result<(), HostTag> {
        (!self.refused.load(Relaxed)).then_some(()).ok_or(BrowserResourceLimit)
    }
}

struct ArtifactSpace<'a> {
    store: &'a Store<'a>,
    bytes: usize,
    retained: usize,
}

impl Drop for ArtifactSpace<'_> {
    fn drop(&mut self) {
        self.store.remaining.fetch_add(self.bytes, Relaxed);
    }
}

impl ValidationReservation for ArtifactSpace<'_> {
    fn retain(mut self: Box<Self>) {
        if self.store.keep_validated {
            self.bytes -= self.retained;
        }
    }
}

impl ArtifactReader for Store<'_> {
    fn reserve_validation(&self, id: Fingerprint) -> Result<Option<Box<dyn ValidationReservation + '_>>, LoadError> {
        let Ok(text) = self.text(id) else {
            return Ok(None);
        };
        let retained = self.footprint(id, text)?;
        // The decoded IR, validator's canonical round trip and the validated IR can overlap.
        let space = self.reserve(id, retained * 3, retained)?;
        Ok(Some(Box::new(space)))
    }

    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        let text = self.text(id)?;
        let bytes = self.footprint(id, text)? + text.len() * 4;
        let _scratch = self.reserve(id, bytes, 0)?;
        store::decode(id, text)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        let text = self.text(id)?;
        let bytes = self.footprint(id, text)?;
        let _scratch = self.reserve(id, bytes, 0)?;
        store::decode_manifest(id, text)
    }
}

fn json_slots(text: &str, limit: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut slots = 0usize;
    let mut string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                string = false;
            }
        } else {
            match byte {
                b'"' => string = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > limit {
                        return None;
                    }
                    slots += 1;
                }
                b'}' | b']' => depth = depth.saturating_sub(1),
                b',' => slots += 1,
                _ => {}
            }
        }
    }
    Some(slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Outcome;
    use std::{fs, path::PathBuf};
    use velme_runtime_core::{lock, locked};

    const EXAMPLE: &str = "double_then_add_one.velme";

    fn example() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/beginner")
    }

    fn example_artifact(id: Fingerprint) -> String {
        fs::read_to_string(example().join(format!(".velme/artifacts/b3-{}.json", id.hex()))).expect("example artifact")
    }

    fn example_lock() -> Lock {
        Lock::parse(&fs::read_to_string(example().join(lock::LOCK_FILE)).expect("example lock")).expect("valid lock")
    }

    fn project() -> Project<'static> {
        Project {
            path: b"main.velme",
            source: b"",
            config: None,
            lock: None,
            artifacts: &[],
        }
    }

    fn admit(project: Project<'_>) -> Result<(), HostTag> {
        Admitted::new(project, None, Default::default(), request_header_bytes("test-build")).map(|_| ())
    }

    #[test]
    fn path_byte_and_component_caps() {
        for n in [MAX_PATH_BYTES - 1, MAX_PATH_BYTES, MAX_PATH_BYTES + 1] {
            let path = format!("{}.velme", "n".repeat(n - ".velme".len()));
            assert_eq!(
                admit(Project {
                    path: path.as_bytes(),
                    ..project()
                }),
                cap(n, MAX_PATH_BYTES)
            );
        }
        for n in [MAX_PATH_COMPONENTS - 1, MAX_PATH_COMPONENTS, MAX_PATH_COMPONENTS + 1] {
            let path = format!("{}main.velme", "p/".repeat(n - 1));
            assert_eq!(
                admit(Project {
                    path: path.as_bytes(),
                    ..project()
                }),
                cap(n, MAX_PATH_COMPONENTS)
            );
        }
    }

    #[test]
    fn source_config_lock_artifact_and_input_caps() {
        for (limit, admit) in [
            (
                MAX_SOURCE_BYTES,
                (|bytes| {
                    admit(Project {
                        source: bytes,
                        ..project()
                    })
                }) as fn(&[u8]) -> _,
            ),
            (MAX_CONFIG_BYTES, |bytes| {
                admit(Project {
                    config: Some(bytes),
                    ..project()
                })
            }),
            (MAX_LOCK_BYTES as usize, |bytes| {
                admit(Project {
                    lock: Some(bytes),
                    ..project()
                })
            }),
            (MAX_ARTIFACT_BYTES as usize, |bytes| {
                let files = [ArtifactBytes {
                    id: Fingerprint::of_bytes(b"address"),
                    bytes,
                }];
                admit(Project {
                    artifacts: &files,
                    ..project()
                })
            }),
            (MAX_INPUT_BYTES as usize, |bytes| {
                run_input(Some(bytes), request_header_bytes("test-build")).map(|_| ())
            }),
        ] {
            for n in [limit - 1, limit, limit + 1] {
                assert_eq!(admit(&vec![b' '; n]), cap(n, limit), "{limit}: {n}");
            }
        }
    }

    #[test]
    fn aggregate_bytes_are_checked_before_any_decoding() {
        let payload = vec![b'x'; MAX_ARTIFACT_BYTES as usize];
        for n in [MAX_MESSAGE_BYTES - 1, MAX_MESSAGE_BYTES, MAX_MESSAGE_BYTES + 1] {
            let mut left = n - b"main.velme".len() - request_header_bytes("test-build") - PROJECT_HEADER_BYTES;
            let mut artifacts = Vec::new();
            while left > 0 {
                let bytes = (left - ARTIFACT_HEADER_BYTES).min(payload.len());
                artifacts.push(ArtifactBytes {
                    id: Fingerprint::of_bytes(&artifacts.len().to_ne_bytes()),
                    bytes: &payload[..bytes],
                });
                left -= bytes + ARTIFACT_HEADER_BYTES;
            }
            assert_eq!(
                admit(Project {
                    artifacts: &artifacts,
                    ..project()
                }),
                cap(n, MAX_MESSAGE_BYTES)
            );
            if n > MAX_MESSAGE_BYTES {
                assert_eq!(
                    admit(Project {
                        path: b"main.velm\xff",
                        artifacts: &artifacts,
                        ..project()
                    }),
                    Err(BrowserResourceLimit),
                );
            }
        }
    }

    #[test]
    fn rejects_aliases_traversal_duplicate_artifacts_and_bad_utf8() {
        for path in [
            "/a.velme",
            "./a.velme",
            "a/../b.velme",
            "a//b.velme",
            "a\\b.velme",
            "C:/a.velme",
            "a./b.velme",
            "COM¹/a.velme",
            ".VELME/a.velme",
            "a.txt",
        ] {
            assert_eq!(
                admit(Project {
                    path: path.as_bytes(),
                    ..project()
                }),
                Err(MalformedProtocol),
                "{path}"
            );
        }
        for malformed in [
            Project {
                path: b"\xff.velme",
                ..project()
            },
            Project {
                source: b"\xff",
                ..project()
            },
            Project {
                config: Some(b"\xff"),
                ..project()
            },
            Project {
                lock: Some(b"\xff"),
                ..project()
            },
        ] {
            assert_eq!(admit(malformed), Err(MalformedProtocol));
        }
        assert_eq!(
            run_input(Some(b"\xff"), request_header_bytes("test-build")),
            Err(MalformedProtocol)
        );
        let file = ArtifactBytes {
            id: Fingerprint::of_bytes(b"bytes"),
            bytes: b"bytes",
        };
        assert_eq!(
            admit(Project {
                artifacts: &[file, file],
                ..project()
            }),
            Err(MalformedProtocol)
        );
    }

    #[test]
    fn path_component_cap_precedes_utf8_decoding() {
        let mut path = b"d/".repeat(MAX_PATH_COMPONENTS);
        path.extend_from_slice(b"\xff.velme");
        assert_eq!(
            admit(Project {
                path: &path,
                ..project()
            }),
            Err(BrowserResourceLimit)
        );
        assert_eq!(
            admit(Project {
                path: &path[2..],
                ..project()
            }),
            Err(MalformedProtocol)
        );
    }

    #[test]
    fn artifact_structural_and_working_caps_apply_before_decoding() {
        let text = |depth| format!("{}\"[\\\"{{]\"{}", "[".repeat(depth), "]".repeat(depth));
        for depth in [MAX_JSON_FRAMES - 1, MAX_JSON_FRAMES, MAX_JSON_FRAMES + 1] {
            assert_eq!(
                json_slots(&text(depth), MAX_JSON_FRAMES),
                (depth <= MAX_JSON_FRAMES).then_some(depth)
            );
        }
        assert_eq!(json_slots(r#"[0,",",{}]"#, MAX_JSON_FRAMES), Some(4));
        let bytes = b"{invalid JSON}";
        let id = Fingerprint::of_bytes(bytes);
        let artifacts = [ArtifactBytes { id, bytes }];
        let needed = bytes.len() * 8 + JSON_SLOT_BYTES;
        for remaining in [needed - 1, needed, needed + 1] {
            let project = Admitted::new(
                Project {
                    artifacts: &artifacts,
                    ..project()
                },
                None,
                Default::default(),
                request_header_bytes("test-build"),
            )
            .expect("admitted");
            project.store.remaining.store(remaining, Relaxed);
            let actual = project.store.get(id).expect_err("not an artifact");
            assert_eq!(project.store.check_limit(), cap(needed, remaining));
            assert_eq!(matches!(actual, LoadError::Unavailable { .. }), remaining < needed);
            assert_eq!(project.store.remaining(), remaining);
        }
    }

    #[test]
    fn diagnostic_only_read_refusal_preserves_stale_check_verdict() {
        let source = fs::read(example().join(EXAMPLE)).expect("example source");
        let original = example_lock();
        let mut pin = original.entries.entry(EXAMPLE, "Double").expect("Double pin").clone();
        let mut artifact = store::decode(pin.artifact, &example_artifact(pin.artifact)).expect("decoded artifact");
        artifact.manifest.language_version = "0.1".into();
        pin.contract_key = Fingerprint::of_bytes(b"outdated contract");
        let text = velme_ir::to_canonical_string(&artifact).expect("canonical artifact");
        pin.artifact = Fingerprint::of_bytes(text.as_bytes());
        let artifacts = [ArtifactBytes {
            id: pin.artifact,
            bytes: text.as_bytes(),
        }];
        let mut pins = lock::Pins::default();
        pins.insert(pin);
        let lock = lock::encode(&original.language, &pins);
        let project = Project {
            path: EXAMPLE.as_bytes(),
            source: &source,
            lock: Some(lock.as_bytes()),
            config: None,
            artifacts: &artifacts,
        };
        let prepare = |project| {
            Admitted::new(project, None, Default::default(), request_header_bytes("test-build"))
                .expect("admitted")
                .prepare(true)
        };
        let Outcome::Report(bytes) = crate::check_prepared(prepare(project)).expect("staleness report") else {
            panic!("expected a staleness report");
        };
        let report = str::from_utf8(&bytes).expect("UTF-8 report");
        assert!(report.contains("VL0702"));
        assert!(report.contains("built for language 0.1"), "{report}");
        let limited = prepare(project);
        let id = artifacts[0].id;
        let retained = limited.store.footprint(id, &text).expect("artifact footprint");
        limited.store.remaining.store(retained * 3, Relaxed);
        assert!(matches!(crate::check_prepared(limited), Err(BrowserResourceLimit)));
        let missing = prepare(Project {
            artifacts: &[],
            ..project
        });
        let Outcome::Report(bytes) = crate::check_prepared(missing).expect("native source-change fallback") else {
            panic!("expected a report without staleness context");
        };
        assert!(!str::from_utf8(&bytes).expect("UTF-8 report").contains("VL0702"));
    }

    #[test]
    fn sequential_checks_release_decoder_and_validation_reservations() {
        let source = fs::read(example().join(EXAMPLE)).expect("example source");
        let lock = example_lock();
        let ids =
            ["Main", "Double", "AddOne"].map(|name| lock.entries.entry(EXAMPLE, name).expect("example pin").artifact);
        let texts = ids.map(example_artifact);
        let artifacts = ids
            .iter()
            .zip(&texts)
            .map(|(&id, text)| ArtifactBytes {
                id,
                bytes: text.as_bytes(),
            })
            .collect::<Vec<_>>();
        let lock_text = lock::encode(&lock.language, &lock.entries);
        let prepared = Admitted::new(
            Project {
                path: EXAMPLE.as_bytes(),
                source: &source,
                config: None,
                lock: Some(lock_text.as_bytes()),
                artifacts: &artifacts,
            },
            None,
            Default::default(),
            request_header_bytes("test-build"),
        )
        .expect("admitted")
        .prepare(true);
        let peak = ids
            .iter()
            .zip(&texts)
            .map(|(&id, text)| 4 * (prepared.store.footprint(id, text).expect("footprint") + text.len()))
            .max()
            .expect("artifact peak");
        prepared.store.remaining.store(peak, Relaxed);
        let program = prepared.program.as_ref().expect("example program");
        let (loaded, failures) = locked::check_pins(program, EXAMPLE, &lock.entries, &prepared.store);
        assert_eq!(loaded, 3, "{failures:?}");
        assert!(failures.is_empty());
        assert_eq!(prepared.store.check_limit(), Ok(()));
        assert_eq!(prepared.store.remaining(), peak);
    }

    #[test]
    fn run_releases_the_scheduler_project_copy_before_reporting() {
        use crate::{HandlePurpose, HostBudget, Options, Update, ZeroClock};
        use std::sync::Arc;

        let source = fs::read(example().join(EXAMPLE)).expect("example source");
        let lock = example_lock();
        let id = lock.entries.entry(EXAMPLE, "Double").expect("Double pin").artifact;
        let text = example_artifact(id);
        let lock_text = lock::encode(&lock.language, &lock.entries);
        let project = Project {
            path: EXAMPLE.as_bytes(),
            source: &source,
            config: None,
            lock: Some(lock_text.as_bytes()),
            artifacts: &[ArtifactBytes {
                id,
                bytes: text.as_bytes(),
            }],
        };
        let (_, Update::Replace(loaded)) = crate::load(
            project,
            "Double",
            HandlePurpose::Run,
            &crate::Files::default(),
            Default::default(),
            request_header_bytes("test-build"),
        )
        .expect("example load") else {
            panic!("expected a loaded handle");
        };
        let input =
            crate::decode_inputs(&loaded.program, loaded.goal, Some(r#"{"x":3.5}"#), &[]).expect("example inputs");
        let copy = loaded.retained_bytes as u64;
        let host = Arc::new(HostBudget::new(copy * 2, 128));
        let mut options = Options::new(Arc::new(ZeroClock), Arc::new(ZeroClock), Arc::new(ZeroClock));
        options.keep_events = true;
        options.host_budget = Some(Arc::clone(&host));
        let run = loaded
            .schedule(
                input,
                options,
                &host,
                &crate::Adapter::new(Arc::new(ZeroClock), "test-build"),
            )
            .expect("evaluation fits alongside the copy");
        assert!(run.outcome.is_ok(), "{:?}", run.outcome);
        assert!(host.remaining() > copy, "the scheduler's copy remained charged");
    }

    #[test]
    fn incomplete_closure_releases_validated_roots_before_reporting() {
        let source = fs::read(example().join(EXAMPLE)).expect("example source");
        let lock = example_lock();
        let id = lock.entries.entry(EXAMPLE, "Main").expect("Main pin").artifact;
        let text = example_artifact(id);
        let lock_text = lock::encode(&lock.language, &lock.entries);
        let project = Project {
            path: EXAMPLE.as_bytes(),
            source: &source,
            config: None,
            lock: Some(lock_text.as_bytes()),
            artifacts: &[ArtifactBytes {
                id,
                bytes: text.as_bytes(),
            }],
        };
        let prepared = Admitted::new(
            project,
            Some("Main"),
            Default::default(),
            request_header_bytes("test-build"),
        )
        .expect("admitted")
        .prepare(false);
        let remaining = prepared.store.remaining();
        assert!(matches!(
            crate::prepare_root(&prepared, "Main"),
            Ok(Err((Some("Main"), _)))
        ));
        assert_eq!(prepared.store.remaining(), remaining);
    }
}
