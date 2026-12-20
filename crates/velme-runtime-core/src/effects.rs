//! Portable clock and random derivation and effect limits (R-RUN-05, R-RUN-31).

use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::Failure;

/// Interpret the run's single clock reading as a UTC calendar date (R-BLT-38).
pub fn today(now_ms: velme_builtins::Number) -> Result<Value, Failure> {
    velme_builtins::Date::from_clock_ms(now_ms)
        .map(Value::Date)
        .ok_or_else(|| {
            velme_builtins::execution::Error::effect_failed(
                "read",
                "the UTC date",
                "the clock is outside the Date range 0001 through 9999",
                None,
            )
            .into()
        })
}

/// `fresh_seed()` at `path` and `ordinal` in a run seeded with `run_seed` (`runtime/30` R-RUN-05, `language/14` §6): the
/// first 8 bytes of the BLAKE3 of the canonical `{"n": k, "path": P, "run_seed": S}`, read as a little-endian `u64` and
/// shifted right by 1, so a whole number in [0, 2⁶³).
pub fn fresh_seed(run_seed: u64, path: &[InvocationStep], ordinal: u64) -> Option<u64> {
    let path: Vec<serde_json::Value> = path
        .iter()
        .map(|step| match step {
            InvocationStep::Binding(name) => serde_json::Value::from(name.as_str()),
            InvocationStep::Index(index) => serde_json::Value::from(*index),
        })
        .collect();
    let document = serde_json::json!({"n": ordinal, "path": path, "run_seed": run_seed});
    // Whole numbers below 2⁶⁴ and texts always have a canonical form; `None` would be a bug of ours (`VL0607`).
    let canonical = velme_ir::to_canonical_string(&document).ok()?;
    let hash = blake3::hash(canonical.as_bytes());
    let first: [u8; 8] = hash.as_bytes().get(..8)?.try_into().ok()?;
    Some(u64::from_le_bytes(first) >> 1)
}

/// Run-wide effect ceilings (`runtime/30` R-RUN-31). The live fetch handler meters wait time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectLimits {
    /// `read_text` and `list_files` calls per run.
    pub read_max_ops: u64,
    /// `fetch` and `fetch_text` calls per run.
    pub fetch_max_ops: u64,
    /// Total fetch wait per run in milliseconds (R-RUN-32).
    pub fetch_max_wait: u64,
    /// Staged files per run.
    pub write_max_files: u64,
    /// Staged bytes per run.
    pub write_max_bytes: u64,
}

impl EffectLimits {
    /// Counters for one verification case (D-178).
    pub fn ceilings() -> Self {
        Self::of(&crate::EffectConfig::ceilings())
    }

    /// The limits `config` resolves to.
    pub fn of(config: &crate::EffectConfig) -> EffectLimits {
        let get = |key: &str| config.limits.get(key).copied().unwrap_or(u64::MAX);
        EffectLimits {
            read_max_ops: get("read_max_ops"),
            fetch_max_ops: get("fetch_max_ops"),
            fetch_max_wait: get("fetch_max_wait"),
            write_max_files: get("write_max_files"),
            write_max_bytes: get("write_max_bytes"),
        }
    }
}

impl Default for EffectLimits {
    /// The defaults of R-RUN-31's table.
    fn default() -> Self {
        EffectLimits::of(&crate::EffectConfig::default())
    }
}

/// Rejects effects when no host handler is supplied (R-RUN-06).
#[derive(Debug)]
pub struct DenyEffectHandler;

impl EffectHandler for DenyEffectHandler {
    fn perform_with_stop(
        &self,
        _path: &[InvocationStep],
        _ordinal: u64,
        operation: &str,
        _args: &[Value],
        _stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        EffectOutcome {
            result: Err(velme_builtins::execution::Error::EffectUnavailable {
                operation: operation.to_owned(),
            }
            .into()),
            retries: 0,
            proxied: false,
        }
    }
}
