//! Resolved effect grants and limit definitions (R-RUN-31, R-CLI-31).

/// Resolved effect settings; record settings are intentionally separate from approval (R-CLI-31).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EffectConfig {
    /// Clock capability grant.
    pub clock: bool,
    /// Random capability grant.
    pub random: bool,
    /// Read directory grants.
    pub read: Vec<String>,
    /// Fetch host grants.
    pub fetch: Vec<String>,
    /// Write directory grants.
    pub write: Vec<String>,
    /// Resolved limits in bytes, milliseconds, or operation counts.
    pub limits: std::collections::BTreeMap<String, u64>,
    /// Resolved effect options.
    pub options: std::collections::BTreeMap<String, serde_json::Value>,
    /// Recording settings, excluded from approval.
    #[serde(skip)]
    pub record: std::collections::BTreeMap<String, String>,
}

/// Maximum duration of a fetch request in milliseconds.
pub const FETCH_MAX_WAIT_CEILING: u64 = 3_600_000;

/// Defaults, ceilings and units of the effect limits (R-RUN-31).
pub const EFFECT_LIMITS: &[(&str, u64, u64, &str)] = &[
    ("read_max_bytes", 1 << 20, 64 << 20, "size"),
    ("read_max_ops", 256, 10_000, "count"),
    ("fetch_max_bytes", 1 << 20, 64 << 20, "size"),
    ("fetch_max_ops", 256, 10_000, "count"),
    ("fetch_timeout", 10_000, 120_000, "time"),
    ("fetch_max_wait", 120_000, FETCH_MAX_WAIT_CEILING, "time"),
    ("fetch_retries", 2, 5, "retries"),
    ("write_max_files", 1_000, 100_000, "count"),
    ("write_max_bytes", 16 << 20, 1 << 30, "size"),
];

impl EffectConfig {
    /// Every verification case uses the effect ceilings, independently of project grants (D-178).
    pub fn ceilings() -> Self {
        Self {
            limits: EFFECT_LIMITS
                .iter()
                .map(|(key, _, ceiling, _)| ((*key).to_owned(), *ceiling))
                .collect(),
            ..Self::default()
        }
    }
}

impl Default for EffectConfig {
    fn default() -> Self {
        Self {
            clock: false,
            random: false,
            read: Vec::new(),
            fetch: Vec::new(),
            write: Vec::new(),
            limits: EFFECT_LIMITS
                .iter()
                .map(|(key, value, _, _)| ((*key).to_owned(), *value))
                .collect(),
            options: [
                ("read_follow_symlinks", serde_json::Value::Bool(false)),
                ("write_follow_symlinks", serde_json::Value::Bool(false)),
                ("fetch_redirects", serde_json::Value::String("same-host".into())),
                ("fetch_max_redirects", serde_json::Value::Number(5.into())),
                ("fetch_proxy", serde_json::Value::String("none".into())),
            ]
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
            record: [("read".into(), "digest".into()), ("fetch".into(), "digest".into())].into(),
        }
    }
}

mod project;
pub use project::*;
