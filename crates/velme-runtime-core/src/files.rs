//! Scoped write and publication ports (R-RUN-33, R-RUN-34).

use unicode_normalization::UnicodeNormalization;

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
