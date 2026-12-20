//! Scoped write and publication ports (R-RUN-33, R-RUN-34).

use unicode_normalization::UnicodeNormalization;
use velme_builtins::execution::{Error, Failure};

/// Host-independent failures while reading text (R-RUN-32, AC-RUN-67).
pub enum ReadFailure {
    /// The path names the read grant itself.
    GrantRoot,
    /// The entry below the grant is not a regular file.
    NotRegular,
    /// The file exceeds the configured read limit.
    TooLarge(u64),
}

impl ReadFailure {
    /// Construct the same VL0608 diagnostic and trace reason on both hosts (AC-RUN-67).
    pub fn failure(self, path: &str) -> Failure {
        let failed = |reason: &str, help| Error::effect_failed("read", path, reason, help).into();
        match self {
            Self::GrantRoot => failed("it's a directory, not a file", None),
            Self::NotRegular => failed(
                "it isn't a regular file (only regular files are read, never a FIFO, device, socket or directory)",
                None,
            ),
            Self::TooLarge(limit) => failed(
                &format!("it's bigger than `read_max_bytes` ({})", read_size(limit)),
                crate::config::effect_limit_help("read_max_bytes"),
            ),
        }
    }
}

/// Host-independent failures while listing a directory (R-RUN-32, AC-RUN-67).
pub enum ListFailure {
    /// No such directory in the committed snapshot.
    Missing,
    /// The target or an ancestor is a file.
    NotDirectory,
    /// The total entry-name bytes exceed the configured read limit.
    NamesTooLarge(u64),
}

impl ListFailure {
    /// Construct the same VL0608 diagnostic and trace reason on both hosts (AC-RUN-67).
    pub fn failure(self, path: &str) -> Failure {
        let failed = |reason: &str, help| Error::effect_failed("list", path, reason, help).into();
        match self {
            Self::Missing => failed("it doesn't exist", None),
            Self::NotDirectory => failed("it isn't a directory", None),
            Self::NamesTooLarge(limit) => failed(
                &format!(
                    "its file names together are bigger than `read_max_bytes` ({})",
                    read_size(limit)
                ),
                crate::config::effect_limit_help("read_max_bytes"),
            ),
        }
    }
}

/// `bytes` in the units `[effects.limits]` takes.
pub fn read_size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    const KIB: u64 = 1 << 10;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB && bytes.is_multiple_of(KIB) {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// The local publication boundary of an evaluated live send root (D-288).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    /// Evaluation or consent prevented publication.
    NotStarted,
    /// Publication reached its commit point, even if cleanup failed.
    Committed,
    /// Publication failed before commit and recovery restored the prior state.
    RolledBack,
    /// Precommit recovery left unresolved paths.
    Incomplete,
}

impl PublicationState {
    /// Stable report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Committed => "committed",
            Self::RolledBack => "rolled_back",
            Self::Incomplete => "incomplete",
        }
    }
}

/// `text` under NFKC and Unicode default case folding, then NFKC again: how protected names and staged paths are
/// compared, so no spelling a case-insensitive file system treats as the same name gets past (D-201).
pub fn fold(text: &str) -> String {
    let normal: String = text.nfkc().collect();
    caseless::default_case_fold_str(&normal).nfkc().collect()
}

use std::sync::Arc;
use velme_diagnostics::{Diagnostic, Span};

/// A staged output path, paired with the text to publish (R-RUN-33).
pub type StagedFile = (String, Arc<str>);

/// The host's scoped output files (R-RUN-33, R-RUN-34).
pub trait RunFiles: std::fmt::Debug + Send + Sync {
    /// Checks a path against grants and returns its staging spelling.
    fn stage_path(&self, path: &str, goal: &str, span: Span) -> Result<String, Diagnostic>;

    /// Observes an admitted batch before any attempt at publication.
    fn staged(&self, _files: &[StagedFile]) {}

    /// Publishes one validated, deduplicated batch.
    fn publish(
        &self,
        files: &[StagedFile],
        goal: &str,
        span: Span,
        for_send: bool,
        stopped: &velme_builtins::effect::StopCheck<'_>,
    ) -> Publication;
}

/// Report of a host publication attempt (R-RUN-34).
pub struct Publication {
    /// Boundary state if this run has a live send gate.
    pub state: Option<PublicationState>,
    /// Destinations saved in staging order.
    pub saved: Vec<String>,
    /// A publication failure and its optional redacted rendering.
    pub failed: Option<(Diagnostic, Option<Diagnostic>)>,
}

/// The most bytes an operation path may have (R-SEC-14).
pub const MAX_PATH_BYTES: usize = 1024;

/// Why the lexical floor refuses a path component (R-SEC-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathComponentRefusal {
    /// The name contains a forbidden character.
    Characters,
    /// The name has special meaning on Windows.
    WindowsName,
}

/// Whether a write to `parts` names a protected file: `velme.toml`, `velme.lock`, anything under `.velme/` or a `*.velme`
/// file, compared under [`fold`] (R-SEC-14, D-200, D-201).
pub fn protected(parts: &[impl AsRef<str>]) -> bool {
    let last = parts.last().map(|part| fold(part.as_ref())).unwrap_or_default();
    protected_directory(parts) || last == "velme.toml" || last == "velme.lock" || last.ends_with(".velme")
}

/// Whether a directory path enters Velme's reserved `.velme/` namespace (R-SEC-14).
pub fn protected_directory(parts: &[impl AsRef<str>]) -> bool {
    parts.iter().any(|part| fold(part.as_ref()) == ".velme")
}

/// Why the path component `part` is refused on its own, if it is: a character a path can't hold, or a name Windows reads
/// differently. Applied on every platform, so a path means the same everywhere (D-201).
pub fn component_refusal(part: &str) -> Option<PathComponentRefusal> {
    if part.contains(['\\', ':', '<', '>', '"', '|', '?', '*']) || crate::config::has_forbidden_chars(part) {
        return Some(PathComponentRefusal::Characters);
    }
    if part.ends_with(['.', ' ']) || device_name(part) {
        return Some(PathComponentRefusal::WindowsName);
    }
    None
}

/// Whether `part` is a Windows device name, with or without an extension: `CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`,
/// `LPT0`–`LPT9` (superscript digits too), `CONIN$` or `CONOUT$`, in any case.
fn device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut chars = n.chars();
            matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}
