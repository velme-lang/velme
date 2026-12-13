//! Shared run record values (R-RUN-38).

use crate::events::canonical;
use velme_ir::Fingerprint;
use velme_sema::hir::{GoalId, Program};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
/// The digest and encoded length of a run value.
pub struct ValueDigest {
    /// Fingerprint over the canonical encoding.
    pub digest: Fingerprint,
    /// Length of the canonical encoding in bytes.
    pub bytes: usize,
}

impl ValueDigest {
    /// Fingerprints a value that can be encoded canonically.
    pub fn of(value: &velme_builtins::Value) -> Option<Self> {
        let text = canonical(value).ok()?;
        Some(Self::of_text(&text))
    }

    /// Fingerprints an already canonical encoding.
    pub fn of_text(text: &str) -> Self {
        Self {
            digest: Fingerprint::of_bytes(text.as_bytes()),
            bytes: text.len(),
        }
    }
}

/// Capabilities declared by the root or any of its transitive callees.
pub fn transitive_effects(program: &Program, root: GoalId) -> std::collections::BTreeSet<&str> {
    let mut pending = vec![root];
    let mut visited = std::collections::HashSet::new();
    let mut effects = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.0) {
            continue;
        }
        if let Some(goal) = program.goals.get(id.0) {
            effects.extend(goal.effects.iter().map(String::as_str));
            pending.extend(goal.bindings.iter().map(|binding| binding.callee));
        }
    }
    effects
}

/// Credential screening retained for publication, excluded from value equality.
#[derive(Debug, Clone)]
pub struct RecordCredentials(pub std::sync::Arc<dyn crate::redaction::Redaction>);

impl PartialEq for RecordCredentials {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for RecordCredentials {}
