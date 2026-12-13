//! Effect handlers supplied to the execution backends (R-RUN-05).

/// The `fetch` capability's HTTP client, built only with the `fetch` feature (`tooling/41` R-SEC-14, R-REL-03).
#[cfg(feature = "fetch")]
mod fetch;

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::Failure;

use crate::scope::Grants;

/// A call received by a stub effect handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectCall {
    /// The path from the entry goal.
    pub path: Vec<InvocationStep>,
    /// This invocation's operation ordinal.
    pub ordinal: u64,
    /// Operation name.
    pub operation: String,
    /// Evaluated arguments.
    pub args: Vec<Value>,
}

/// A handler that records calls and answers with a supplied value or failure.
#[derive(Debug)]
pub struct StubEffectHandler {
    answer: Result<Value, Failure>,
    calls: Mutex<Vec<EffectCall>>,
}

impl StubEffectHandler {
    /// A stub returning `answer` on each call.
    pub fn new(answer: Result<Value, Failure>) -> Self {
        Self {
            answer,
            calls: Mutex::new(Vec::new()),
        }
    }

    /// The calls observed so far, including calls whose answer failed.
    pub fn calls(&self) -> Vec<EffectCall> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl EffectHandler for StubEffectHandler {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        _stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(EffectCall {
                path: path.to_vec(),
                ordinal,
                operation: operation.to_owned(),
                args: args.to_vec(),
            });
        EffectOutcome {
            result: self.answer.clone(),
            retries: 0,
            proxied: false,
        }
    }
}

/// Proxy settings captured by the caller for one run. Proxy URLs are never included in debug output.
#[derive(Clone, Default)]
pub struct ProxyEnvironment {
    /// HTTPS proxy URL, if configured.
    pub https_proxy: Option<String>,
    /// Hosts excluded from the proxy.
    pub no_proxy: Option<String>,
}

impl std::fmt::Debug for ProxyEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProxyEnvironment { redacted }")
    }
}

/// A host-side snapshot of a run's resolved fetch credentials (R-RUN-41).
#[cfg(feature = "fetch")]
#[derive(Clone)]
pub struct FetchCredentials {
    bindings: std::collections::BTreeMap<String, crate::FetchAuthBinding>,
    values: Arc<std::collections::BTreeMap<String, Arc<str>>>,
    display_values: Arc<std::collections::BTreeMap<Arc<str>, String>>,
    pub(crate) mixed_matcher: Option<Arc<aho_corasick::AhoCorasick>>,
}

#[cfg(feature = "fetch")]
impl FetchCredentials {
    pub(crate) fn values(&self) -> impl Iterator<Item = (&str, &str)> {
        self.display_values
            .iter()
            .map(|(value, name)| (name.as_str(), value.as_ref()))
    }

    /// Take ownership of the validated bindings and their once-resolved values (R-RUN-41).
    pub fn new(
        bindings: std::collections::BTreeMap<String, crate::FetchAuthBinding>,
        values: std::collections::BTreeMap<String, String>,
    ) -> Self {
        let mut display_values = std::collections::BTreeMap::new();
        let values = values
            .into_iter()
            .map(|(name, value)| {
                let value: Arc<str> = value.into();
                if !value.is_empty() {
                    // The lexically first name supplies the placeholder for identical values.
                    display_values.entry(Arc::clone(&value)).or_insert_with(|| name.clone());
                }
                (name, value)
            })
            .collect();
        Self {
            bindings,
            values: Arc::new(values),
            display_values: Arc::new(display_values),
            mixed_matcher: None,
        }
    }

    /// Screen all preflight values in a mixed outbound run without changing which bindings a GET attaches.
    pub fn with_mixed_screening(mut self, additional: impl IntoIterator<Item = (String, String)>) -> Option<Self> {
        let display = Arc::make_mut(&mut self.display_values);
        for (name, value) in additional {
            if !value.is_empty() {
                display.entry(value.into()).or_insert(name);
            }
        }
        if !display.is_empty() {
            self.mixed_matcher = Some(Arc::new(
                aho_corasick::AhoCorasick::new(display.keys().map(|value| value.as_bytes())).ok()?,
            ));
        }
        Some(self)
    }
}

#[cfg(feature = "fetch")]
impl std::fmt::Debug for FetchCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FetchCredentials([redacted])")
    }
}

/// The production handler (`runtime/30` R-RUN-05, `language/14` §6): the run's one clock reading and seed, and the
/// project's grants for host operations.
#[derive(Debug)]
pub struct RealEffectHandler {
    grants: Arc<Grants>,
    #[cfg(feature = "fetch")]
    proxy: ProxyEnvironment,
    #[cfg(feature = "fetch")]
    credentials: Option<FetchCredentials>,
    run_seed: u64,
    now_ms: u64,
    #[cfg(feature = "fetch")]
    fetch_wait: fetch::Wait,
    #[cfg(feature = "fetch")]
    fetch_resolver: Arc<dyn fetch::FetchResolver>,
}

impl RealEffectHandler {
    /// The handler of one run: `grants` the approved grant, `run_seed` the run seed (`--seed N` or the operating
    /// system's RNG) and `now_ms` the clock, read once for the whole run.
    #[cfg(feature = "test-hooks")]
    pub fn new(grants: Arc<Grants>, run_seed: u64, now_ms: u64) -> Self {
        Self::for_run(grants, run_seed, now_ms)
    }

    pub(crate) fn for_run(grants: Arc<Grants>, run_seed: u64, now_ms: u64) -> Self {
        Self {
            grants,
            #[cfg(feature = "fetch")]
            proxy: ProxyEnvironment::default(),
            #[cfg(feature = "fetch")]
            credentials: None,
            run_seed,
            now_ms,
            #[cfg(feature = "fetch")]
            fetch_wait: fetch::Wait::default(),
            #[cfg(feature = "fetch")]
            fetch_resolver: Arc::new(fetch::SystemResolver),
        }
    }

    /// Use proxy settings captured once by the caller for this run.
    #[cfg(feature = "fetch")]
    pub fn with_proxy_environment(mut self, proxy: ProxyEnvironment) -> Self {
        self.proxy = proxy;
        self
    }

    #[cfg(feature = "fetch")]
    pub(crate) fn with_credentials(mut self, credentials: Option<FetchCredentials>) -> Self {
        self.credentials = credentials;
        self
    }

    /// Use a supplied resolver for fetch targets.
    #[cfg(feature = "fetch")]
    pub fn with_fetch_resolver(mut self, resolver: Arc<dyn fetch::FetchResolver>) -> Self {
        self.fetch_resolver = resolver;
        self
    }

    /// Use a supplied clock for fetch wait accounting and retry backoff.
    #[cfg(feature = "fetch")]
    pub fn with_fetch_clock(mut self, clock: Arc<dyn fetch::FetchClock>) -> Self {
        self.fetch_wait = fetch::Wait::new(clock);
        self
    }
}

#[cfg(feature = "fetch")]
pub use fetch::{FetchClock, FetchResolver};

/// Interpret the run's single clock reading as a UTC calendar date (R-BLT-38).
pub(crate) fn today(now_ms: velme_builtins::Number) -> Result<Value, Failure> {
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

/// The run counters of `[effects.limits]` (`runtime/30` R-RUN-31): how many reads, fetches, staged files and staged
/// bytes a whole run may have. The scheduler meters them, whatever handler performs the operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectLimits {
    /// `read_text` and `list_files` calls per run.
    pub read_max_ops: u64,
    /// `fetch` and `fetch_text` calls per run.
    pub fetch_max_ops: u64,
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

#[derive(Debug)]
pub(crate) struct DenyEffectHandler;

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

impl EffectHandler for RealEffectHandler {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        self.perform_with_access(path, ordinal, operation, args, stopped).0
    }

    fn perform_with_access(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> (EffectOutcome, bool) {
        // Only a fetch waits between requests or retries.
        #[cfg(not(feature = "fetch"))]
        let _ = stopped;
        #[cfg_attr(not(feature = "fetch"), allow(unused_mut))]
        let mut retries = 0;
        let proxied = std::sync::atomic::AtomicBool::new(false);
        let accessed = Cell::new(false);
        let result = (|| -> Result<Value, Failure> {
            let text = || match args.first() {
                Some(Value::Text(text)) => Ok(text.clone()),
                _ => Err(Failure::from(velme_builtins::Error::Internal)),
            };
            if matches!(operation, "now_ms" | "today" | "fresh_seed") {
                let (capability, granted) = if matches!(operation, "now_ms" | "today") {
                    ("clock", self.grants.config.clock)
                } else {
                    ("random", self.grants.config.random)
                };
                if !granted {
                    return Err(velme_builtins::execution::Error::out_of_scope(
                        "use",
                        capability,
                        &format!("`{capability}` isn't granted in `velme.toml`"),
                        Some(format!("Set `{capability} = true` under `[effects]`")),
                    )
                    .into());
                }
            }
            match operation {
                "now_ms" => Ok(Value::Number(self.now_ms.into())),
                "today" => today(self.now_ms.into()),
                "fresh_seed" => fresh_seed(self.run_seed, path, ordinal)
                    .map(|seed| Value::Number(seed.into()))
                    .ok_or_else(|| Failure::from(velme_builtins::Error::Internal)),
                "read_text" => self.grants.read_text(&text()?, &accessed),
                "list_files" => self.grants.list_files(&text()?, &accessed),
                // Without the `fetch` feature these fall through to `EffectUnavailable` below.
                #[cfg(feature = "fetch")]
                "fetch" | "fetch_text" => {
                    let url = text()?;
                    fetch::check_fetch_target(&self.grants, &url)?;
                    {
                        let wait = self.fetch_wait.enter(self.grants.limit("fetch_max_wait"));
                        let result = fetch::text(
                            &self.grants,
                            &url,
                            operation,
                            &wait,
                            &fetch::Net {
                                resolver: &self.fetch_resolver,
                                proxy: &self.proxy,
                                proxied: &proxied,
                                accessed: &accessed,
                                credentials: self.credentials.as_ref(),
                            },
                            &mut retries,
                            stopped,
                        );
                        if stopped() {
                            return Err(velme_builtins::execution::Error::RunStopped.into());
                        }
                        // Only an unfinished attempt fails with VL0609: a completed response and a VL0803 keep
                        // their outcome (D-202 (8)).
                        let unfinished = result.as_ref().is_err_and(|failure| {
                            !matches!(failure.error, velme_builtins::execution::Error::EffectOutOfScope(_))
                                && !fetch::is_reflection(failure)
                        });
                        if unfinished && wait.expired() {
                            return Err(velme_builtins::execution::Error::EffectLimitExceeded {
                                cap_ms: self.grants.limit("fetch_max_wait"),
                                ceiling: crate::config::fetch_wait_ceiling(),
                            }
                            .into());
                        }
                        result
                    }
                }
                _ => Err(velme_builtins::execution::Error::EffectUnavailable {
                    operation: operation.to_owned(),
                }
                .into()),
            }
        })();
        (
            EffectOutcome {
                result,
                retries,
                proxied: proxied.load(std::sync::atomic::Ordering::SeqCst),
            },
            accessed.get(),
        )
    }
}

#[cfg(test)]
mod proxy_environment_tests {
    use super::ProxyEnvironment;

    #[test]
    fn proxy_environment_debug_does_not_disclose_credentials() {
        let environment = ProxyEnvironment {
            https_proxy: Some("http://secret:password@example.test".into()),
            no_proxy: Some("private.example.test".into()),
        };
        let debug = format!("{environment:?}");
        assert!(!debug.contains("secret"));
        assert!(!debug.contains("password"));
        assert!(!debug.contains("private.example.test"));
    }
}
