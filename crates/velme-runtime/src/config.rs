//! `velme.toml` and the user-level config file, read and validated (`tooling/40` §5.1, R-CLI-11, R-CLI-25, D-105). This
//! module only parses text; finding the files and reading them is the CLI's, so every message about a bad value is
//! composed here (R-CLI-09) and names the key, the file, what was expected and what was found.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use velme_diagnostics::{Code, Diagnostic, Span};
use velme_sema::LanguageVersion;
use velme_synth::{ReplyFormat, RetryHistory, SchemaInPrompt};

/// The file name a project's configuration has (`tooling/40` §5.1), which also marks the project root.
pub const PROJECT_FILE: &str = "velme.toml";

/// The most `max_calls_per_build` any config may name.
const MAX_CALLS: i64 = 100_000;
/// The most `timeout_secs` (and `external_timeout_secs`) any config may name.
const MAX_TIMEOUT: i64 = 3_600;
/// The most `max_output_tokens` any config may name.
const MAX_TOKENS: i64 = 1_000_000;

/// The project's `[budget]`: defaults that can only tighten the system caps (D-8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BudgetConfig {
    /// `cpu`, in milliseconds.
    pub cpu_ms: Option<u64>,
    /// `memory`, in bytes.
    pub memory_bytes: Option<u64>,
    /// `calls`.
    pub calls: Option<u64>,
    /// `depth`.
    pub depth: Option<u64>,
}

impl BudgetConfig {
    /// The limits a goal's `budget` line lowers: the system caps, lowered by this `[budget]` and never raised past them
    /// (D-8, R-ART-23).
    pub fn effective(&self) -> velme_sema::hir::Budget {
        use velme_builtins::limits::FUEL_PER_MS;
        let system = velme_sema::hir::Budget::SYSTEM;
        let lower = |own: Option<u64>, cap: u64| own.map_or(cap, |own| own.min(cap));
        velme_sema::hir::Budget {
            max_fuel: lower(self.cpu_ms.map(|ms| ms.saturating_mul(FUEL_PER_MS)), system.max_fuel),
            max_memory: lower(self.memory_bytes, system.max_memory),
            max_goal_calls: lower(self.calls, system.max_goal_calls),
            max_call_depth: lower(self.depth, system.max_call_depth),
        }
    }
}

/// What a project's `velme.toml` sets (`tooling/40` §5.1). Every setting is optional; the service URLs are never here
/// (R-CLI-13).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectConfig {
    /// The project's resolved effect grant, limits and options (R-CLI-30).
    pub effects: EffectConfig,
    /// Named fetch credentials, separate from the effect config written to v1 records.
    pub fetch_auth: BTreeMap<String, FetchAuthBinding>,
    /// Outbound grants, separate from the legacy effect config written to v1 records.
    pub send: crate::send::SendConfig,
    /// `[synthesis] provider`.
    pub provider: Option<String>,
    /// `[synthesis] model`.
    pub model: Option<String>,
    /// `[synthesis] retry_model`.
    pub retry_model: Option<String>,
    /// `[synthesis] max_retries`, 0..=3.
    pub max_retries: Option<u32>,
    /// `[synthesis] timeout_secs`.
    pub timeout_secs: Option<u64>,
    /// `[synthesis] max_output_tokens`.
    pub max_output_tokens: Option<u32>,
    /// `[synthesis] max_calls_per_build`.
    pub max_calls_per_build: Option<u32>,
    /// `[synthesis] replay_dir`, relative and inside the project (R-CLI-18).
    pub replay_dir: Option<String>,
    /// `[synthesis] prompt_cache`.
    pub prompt_cache: Option<bool>,
    /// `[synthesis] schema_in_prompt`.
    pub schema_in_prompt: Option<SchemaInPrompt>,
    /// `[synthesis] reply_format`.
    pub reply_format: Option<ReplyFormat>,
    /// `[synthesis] retry_history`.
    pub retry_history: Option<RetryHistory>,
    /// `[synthesis] stop_on_repeat`.
    pub stop_on_repeat: Option<bool>,
    /// `[synthesis] max_prompt_examples`, 0..=64.
    pub max_prompt_examples: Option<usize>,
    /// `[budget]`.
    pub budget: BudgetConfig,
}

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

/// The canonical document shared by effect approval and run records.
#[derive(serde::Serialize)]
pub struct ApprovalDocument<'a> {
    #[serde(flatten)]
    effects: std::borrow::Cow<'a, EffectConfig>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) fetch_auth: &'a std::collections::BTreeMap<String, FetchAuthBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    send: Option<&'a BTreeMap<String, crate::send::Destination>>,
}

impl<'a> ApprovalDocument<'a> {
    /// The legacy GET/read grant shape used by /1 and /2 records, without record policy.
    pub fn new(
        effects: &'a EffectConfig,
        fetch_auth: &'a std::collections::BTreeMap<String, FetchAuthBinding>,
    ) -> Self {
        Self {
            effects: std::borrow::Cow::Borrowed(effects),
            fetch_auth,
            send: None,
        }
    }

    /// The complete resolved grant for approval and send records, including outbound limits.
    pub fn resolved(project: &'a ProjectConfig) -> Self {
        Self::with_send(&project.effects, &project.fetch_auth, &project.send)
    }

    pub(crate) fn with_send(
        effects: &'a EffectConfig,
        fetch_auth: &'a BTreeMap<String, FetchAuthBinding>,
        send: &'a crate::send::SendConfig,
    ) -> Self {
        let mut document = Self::new(effects, fetch_auth);
        if !send.destinations.is_empty() {
            document.effects.to_mut().limits.extend(send.limits.clone());
            document.send = Some(&send.destinations);
        }
        document
    }
}

/// Fetch credential metadata in config and approvals (RFC 0006 §§1, 6).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FetchAuthBinding {
    secret: String,
    #[serde(rename = "as")]
    placement: FetchAuthPlacement,
}

impl FetchAuthBinding {
    pub(crate) fn from_canonical(secret: &str, field: &str) -> Option<Self> {
        let placement = FetchAuthPlacement::parse(field)?;
        (Self::valid_name(secret) && placement.to_string() == field).then(|| Self {
            secret: secret.to_owned(),
            placement,
        })
    }

    /// The configured secret name (R-CLI-30).
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// The field the credential is bound to (R-CLI-30).
    pub fn placement(&self) -> &FetchAuthPlacement {
        &self.placement
    }

    /// The HTTPS host and port, and whether the grant permits the cleartext fixture (R-CLI-30).
    pub fn origin(grant: &str) -> Option<(&str, u16, bool)> {
        let Some((host, raw)) = grant.split_once(':') else {
            return Some((grant, HTTPS_PORT, false));
        };
        let port = raw
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0 && port.to_string() == raw)?;
        Some((host, port, matches!(host, "localhost" | "127.0.0.1")))
    }

    /// Whether a secret name has the grammar used by config and the store (R-CLI-30, R-SEC-20).
    pub fn valid_name(name: &str) -> bool {
        name.len() <= 63
            && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }
}

/// Origin constraints shared by project config and the recorded approval document.
#[derive(Default)]
pub(crate) struct FetchAuthDestinations(BTreeSet<(String, u16)>);

impl FetchAuthDestinations {
    pub(crate) fn new(count: usize) -> Result<Self, String> {
        if count > FETCH_AUTH_LIMIT {
            return Err(format!("at most {FETCH_AUTH_LIMIT} bindings"));
        }
        Ok(Self::default())
    }

    pub(crate) fn insert(&mut self, grant: &str, granted: bool) -> Result<(), (&'static str, String)> {
        if !granted || grant.starts_with("*.") || has_forbidden_chars(grant) || !valid_effect_host(grant) {
            return Err(("an exact non-wildcard fetch grant", format!("{grant:?}")));
        }
        let (host, port, _) = FetchAuthBinding::origin(grant)
            .ok_or_else(|| ("a canonical decimal port from 1 to 65535", format!("{grant:?}")))?;
        if !self.0.insert((host.to_ascii_lowercase(), port)) {
            return Err(("a distinct credential destination", format!("{host}:{port}")));
        }
        Ok(())
    }
}

/// Supported fields for a fetch credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchAuthPlacement {
    /// Authorization bearer token.
    Bearer,
    /// Lowercase HTTP header name.
    Header(String),
    /// Case-sensitive URL query parameter.
    Query(String),
}

impl FetchAuthPlacement {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        if text == "bearer" {
            return Some(Self::Bearer);
        }
        let (kind, name) = text.split_once(':')?;
        if !(1..=64).contains(&name.len()) {
            return None;
        }
        match kind {
            "header" if name.bytes().all(is_header_token_byte) => {
                let name = name.to_ascii_lowercase();
                let reserved = matches!(
                    name.as_str(),
                    "host"
                        | "content-length"
                        | "transfer-encoding"
                        | "connection"
                        | "user-agent"
                        | "cookie"
                        | "accept"
                        | "accept-encoding"
                        | "te"
                        | "trailer"
                        | "upgrade"
                        | "keep-alive"
                        | "expect"
                        | "via"
                        | "forwarded"
                ) || name.starts_with("proxy-")
                    || name.starts_with("x-forwarded-");
                (!reserved).then_some(Self::Header(name))
            }
            "query" if name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) => {
                Some(Self::Query(name.into()))
            }
            _ => None,
        }
    }
}

impl fmt::Display for FetchAuthPlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bearer => f.write_str("bearer"),
            Self::Header(name) => write!(f, "header:{name}"),
            Self::Query(name) => write!(f, "query:{name}"),
        }
    }
}

impl serde::Serialize for FetchAuthPlacement {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

fn is_header_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&byte)
}

const FETCH_AUTH_LIMIT: usize = 64;
const HTTPS_PORT: u16 = 443;

const FETCH_MAX_WAIT_CEILING: u64 = 3_600_000;

const EFFECT_LIMITS: &[(&str, u64, u64, &str)] = &[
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

/// User-level provider settings, build ceilings and outbound origin ceiling (D-105, D-284).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserConfig {
    /// `external_url`.
    pub external_url: Option<String>,
    /// `external_ca_file`, an absolute path.
    pub external_ca_file: Option<String>,
    /// `external_timeout_secs`.
    pub external_timeout_secs: Option<u64>,
    /// `ollama_url`.
    pub ollama_url: Option<String>,
    /// `allowed_models`.
    pub allowed_models: Option<Vec<String>>,
    /// The ceiling on `max_calls_per_build`.
    pub max_calls_per_build: Option<u32>,
    /// The ceiling on `max_retries`.
    pub max_retries: Option<u32>,
    /// The ceiling on `max_output_tokens`.
    pub max_output_tokens: Option<u32>,
    /// Optional ceiling on origins a project may be approved to send to (D-284).
    pub send_allowed_origins: Option<Vec<String>>,
}

impl ProjectConfig {
    /// The settings in `text`, the content of the file shown as `file`; `VL0902` for bad TOML, an unknown key, a wrong type
    /// or an out-of-range value, and for a service URL, which only the user may name (R-CLI-13).
    pub fn parse(text: &str, file: &str) -> Result<ProjectConfig, Diagnostic> {
        let mut r = Reader::new(text, file)?;
        let mut config = r.effects()?;
        let mut project = r.table("project")?;
        if let Some(lang) = r.string(&mut project, "project", "language")?
            && LanguageVersion::parse_setting(&lang).is_none()
        {
            let mut diag = r.bad(
                "project.language",
                &format!("one of {}", LanguageVersion::supported_settings()),
                &format!("{lang:?}"),
            );
            if LanguageVersion::is_legacy_setting(&lang) {
                diag = diag.with_help(format!(
                    "Change `project.language` to `velme/{}` and rebuild the lock.",
                    LanguageVersion::LATEST.as_str()
                ));
            }
            return Err(diag);
        }
        r.finish(&project, "project")?;
        let mut s = r.table("synthesis")?;
        for url in ["external_url", "ollama_url"] {
            if s.contains_key(url) {
                return Err(r.service_url(url));
            }
        }
        config.provider = r
            .choice(
                &mut s,
                "synthesis",
                "provider",
                // `scripted` is flag-only: a test double a project file may not name (D-111).
                &[
                    ("anthropic", "anthropic"),
                    ("ollama", "ollama"),
                    ("external", "external"),
                    ("replay", "replay"),
                ],
            )?
            .map(str::to_owned);
        config.model = r.string(&mut s, "synthesis", "model")?;
        config.retry_model = r.string(&mut s, "synthesis", "retry_model")?;
        config.max_retries = r.int(&mut s, "synthesis", "max_retries", 0, 3)?.map(to_u32);
        config.timeout_secs = r.int(&mut s, "synthesis", "timeout_secs", 1, MAX_TIMEOUT)?.map(to_u64);
        config.max_output_tokens = r
            .int(&mut s, "synthesis", "max_output_tokens", 1, MAX_TOKENS)?
            .map(to_u32);
        config.max_calls_per_build = r
            .int(&mut s, "synthesis", "max_calls_per_build", 1, MAX_CALLS)?
            .map(to_u32);
        config.replay_dir = r.inside(&mut s, "synthesis", "replay_dir")?;
        config.prompt_cache = r.boolean(&mut s, "synthesis", "prompt_cache")?;
        config.schema_in_prompt = r.choice(
            &mut s,
            "synthesis",
            "schema_in_prompt",
            &[("summary", SchemaInPrompt::Summary), ("full", SchemaInPrompt::Full)],
        )?;
        if matches!(s.get("reply_format"), Some(toml::Value::String(text)) if text == "compact") {
            let found = describe(&toml::Value::String("compact".to_owned()));
            return Err(r
                .bad("synthesis.reply_format", "one of ir-json or notation", &found)
                .with_help("`compact` was removed in 0.2; remove the setting to use `notation`, or set `ir-json`."));
        }
        config.reply_format = r.choice(
            &mut s,
            "synthesis",
            "reply_format",
            &[("ir-json", ReplyFormat::IrJson), ("notation", ReplyFormat::Notation)],
        )?;
        config.retry_history = r.choice(
            &mut s,
            "synthesis",
            "retry_history",
            &[("latest", RetryHistory::Latest), ("all", RetryHistory::All)],
        )?;
        config.stop_on_repeat = r.boolean(&mut s, "synthesis", "stop_on_repeat")?;
        config.max_prompt_examples = r
            .int(&mut s, "synthesis", "max_prompt_examples", 0, 64)?
            .map(|n| usize::try_from(n).unwrap_or(0));
        r.finish(&s, "synthesis")?;
        let mut b = r.table("budget")?;
        config.budget = BudgetConfig {
            cpu_ms: r.quantity(&mut b, "cpu", &[("ms", 1)])?,
            memory_bytes: r.quantity(&mut b, "memory", &[("kb", 1024), ("mb", 1024 * 1024)])?,
            calls: r.int(&mut b, "budget", "calls", 1, i64::MAX)?.map(to_u64),
            depth: r.int(&mut b, "budget", "depth", 1, i64::MAX)?.map(to_u64),
        };
        r.finish(&b, "budget")?;
        let mut a = r.table("artifacts")?;
        if let Some(dir) = a.remove("dir") {
            // The store stays at `.velme/artifacts` (R-CLI-18); a path outside the project is wrong before it is unavailable.
            if let toml::Value::String(text) = &dir
                && !inside_project(text)
            {
                return Err(r.bad("artifacts.dir", "a relative path inside the project", &describe(&dir)));
            }
            return Err(Diagnostic::new(
                Code::InvalidInput,
                Span::default(),
                format!("`artifacts.dir` in `{}` isn't available yet.", r.file),
            )
            .with_help("artifacts are kept in `.velme/artifacts`; remove the key"));
        }
        r.finish(&a, "artifacts")?;
        r.finish_root()?;
        Ok(config)
    }
}

/// Whether grant text is confined to the project, independent of host OS.
pub fn project_relative_grant(entry: &str) -> bool {
    let bytes = entry.as_bytes();
    !entry.starts_with(['/', '\\'])
        && !matches!(bytes, [drive, b':', ..] if drive.is_ascii_alphabetic())
        && !entry.split(['/', '\\']).any(|part| part == "..")
}

pub(crate) fn has_forbidden_chars(entry: &str) -> bool {
    entry.chars().any(|c| c.is_control() || matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'))
}

fn valid_effect_host(host: &str) -> bool {
    let (wildcard, rest) = host.strip_prefix("*.").map_or((false, host), |s| (true, s));
    let (name, port) = rest.split_once(':').map_or((rest, None), |(n, p)| (n, Some(p)));
    if let Some(port) = port
        && (wildcard
            || !(name == "localhost" || name.ends_with(".localhost") || name == "127.0.0.1")
            || port.is_empty()
            || !port.bytes().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    let labels: Vec<_> = name.split('.').collect();
    (!wildcard || labels.len() >= 2)
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

impl UserConfig {
    /// The settings in `text`, the content of the user-level file shown as `file`; the same `VL0902` as
    /// [`ProjectConfig::parse`], including unknown keys (D-105, D-284).
    pub fn parse(text: &str, file: &str) -> Result<UserConfig, Diagnostic> {
        let mut r = Reader::new(text, file)?;
        let mut s = r.table("synthesis")?;
        let send_section = velme_builtins::send::CAPABILITY;
        let mut send = r.table(send_section)?;
        let send_allowed_origins = r.strings(&mut send, send_section, "allowed_origins")?;
        if send_allowed_origins
            .iter()
            .flatten()
            .any(|origin| !crate::send::valid_origin(origin))
        {
            return Err(r.bad(
                "send.allowed_origins",
                "HTTPS origins with lowercase DNS names and implicit port 443",
                "an invalid origin",
            ));
        }
        r.finish(&send, send_section)?;
        let config = UserConfig {
            external_url: r.string(&mut s, "synthesis", "external_url")?,
            external_ca_file: r.absolute(&mut s, "synthesis", "external_ca_file")?,
            external_timeout_secs: r
                .int(&mut s, "synthesis", "external_timeout_secs", 1, MAX_TIMEOUT)?
                .map(to_u64),
            ollama_url: r.string(&mut s, "synthesis", "ollama_url")?,
            allowed_models: r.strings(&mut s, "synthesis", "allowed_models")?,
            max_calls_per_build: r
                .int(&mut s, "synthesis", "max_calls_per_build", 1, MAX_CALLS)?
                .map(to_u32),
            max_retries: r.int(&mut s, "synthesis", "max_retries", 0, 3)?.map(to_u32),
            max_output_tokens: r
                .int(&mut s, "synthesis", "max_output_tokens", 1, MAX_TOKENS)?
                .map(to_u32),
            send_allowed_origins,
        };
        r.finish(&s, "synthesis")?;
        r.finish_root()?;
        Ok(config)
    }
}

/// A range-checked integer as `u32`: the checks keep it in range, so the fallback is never used.
fn to_u32(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A range-checked integer as `u64`.
fn to_u64(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// The parsed file and its name, for the messages.
struct Reader<'a> {
    file: &'a str,
    root: toml::Table,
}

impl<'a> Reader<'a> {
    fn effects(&mut self) -> Result<ProjectConfig, Diagnostic> {
        let mut table = self.table("effects")?;
        let mut config = EffectConfig {
            clock: self.boolean(&mut table, "effects", "clock")?.unwrap_or(false),
            random: self.boolean(&mut table, "effects", "random")?.unwrap_or(false),
            read: self.strings(&mut table, "effects", "read")?.unwrap_or_default(),
            write: self.strings(&mut table, "effects", "write")?.unwrap_or_default(),
            fetch: self.strings(&mut table, "effects", "fetch")?.unwrap_or_default(),
            ..EffectConfig::default()
        };
        for (key, paths) in [("read", &config.read), ("write", &config.write)] {
            for path in paths {
                if path.is_empty()
                    || has_forbidden_chars(path)
                    || path
                        .split(['/', '\\'])
                        .any(|part| part == "." || part == ".." || part.eq_ignore_ascii_case(".velme"))
                {
                    return Err(self.bad(
                        &format!("effects.{key}"),
                        "directories without `.`, `..` or `.velme` components",
                        &format!("{path:?}"),
                    ));
                }
            }
        }
        for host in &config.fetch {
            if has_forbidden_chars(host) || !valid_effect_host(host) {
                return Err(self.bad(
                    "effects.fetch",
                    "host names or `*.example.com` wildcards",
                    &format!("{host:?}"),
                ));
            }
        }
        let destinations = self.send(&mut table)?;
        let mut limits = self.subtable(&mut table, "limits")?;
        for &(key, _, ceiling, kind) in EFFECT_LIMITS {
            if let Some(value) = limits.remove(key) {
                config
                    .limits
                    .insert(key.into(), self.effect_limit(key, &value, ceiling, kind)?);
            }
        }
        let mut send_limits = BTreeMap::new();
        for &(key, default, ceiling, kind) in crate::send::LIMITS {
            let value = match limits.remove(key) {
                Some(_) if destinations.is_empty() => {
                    return Err(self.bad(
                        &format!("effects.limits.{key}"),
                        "a nonempty [effects.send] table before setting this limit",
                        "no destinations",
                    ));
                }
                Some(value) => self.effect_limit(key, &value, ceiling, kind)?,
                None if destinations.is_empty() => continue,
                None => default,
            };
            send_limits.insert(key.to_owned(), value);
        }
        self.finish(&limits, "effects.limits")?;
        let mut options = self.subtable(&mut table, "options")?;
        for key in ["read_follow_symlinks", "write_follow_symlinks"] {
            if let Some(value) = self.boolean(&mut options, "effects.options", key)? {
                config.options.insert(key.into(), serde_json::Value::Bool(value));
            }
        }
        for (key, words) in [
            ("fetch_redirects", &["none", "same-host", "granted-hosts"][..]),
            ("fetch_proxy", &["none", "env"][..]),
        ] {
            if let Some(value) = self.string(&mut options, "effects.options", key)? {
                if !words.contains(&value.as_str()) {
                    return Err(self.bad(
                        &format!("effects.options.{key}"),
                        &format!("one of {}", words.join(", ")),
                        &format!("{value:?}"),
                    ));
                }
                config.options.insert(key.into(), serde_json::Value::String(value));
            }
        }
        if let Some(value) = self.int(&mut options, "effects.options", "fetch_max_redirects", 0, 10)? {
            config
                .options
                .insert("fetch_max_redirects".into(), serde_json::Value::Number(value.into()));
        }
        self.finish(&options, "effects.options")?;
        let mut record = self.subtable(&mut table, "record")?;
        for key in ["read", "fetch"] {
            if let Some(value) = self.string(&mut record, "effects.record", key)? {
                if !["full", "digest", "none"].contains(&value.as_str()) {
                    return Err(self.bad(
                        &format!("effects.record.{key}"),
                        "full, digest or none",
                        &format!("{value:?}"),
                    ));
                }
                config.record.insert(key.into(), value);
            }
        }
        self.finish(&record, "effects.record")?;
        let fetch_auth = self.fetch_auth(&mut table, &config.fetch)?;
        self.finish(&table, "effects")?;
        Ok(ProjectConfig {
            effects: config,
            fetch_auth,
            send: crate::send::SendConfig {
                destinations,
                limits: send_limits,
            },
            ..ProjectConfig::default()
        })
    }

    fn effect_limit(&self, key: &str, value: &toml::Value, ceiling: u64, kind: &str) -> Result<u64, Diagnostic> {
        let floor = u64::from(kind != "retries");
        effect_quantity(value, kind)
            .filter(|n| (floor..=ceiling).contains(n))
            .ok_or_else(|| {
                let format_value = |value| effect_unit(value, kind);
                let mut error = self.bad(
                    &format!("effects.limits.{key}"),
                    &format!("a value from {} to {}", format_value(floor), format_value(ceiling)),
                    &describe(value),
                );
                if matches!(kind, "size" | "time") {
                    error = error.with_help("Use B, KiB, MiB or GiB for sizes; ms, s or min for times.");
                }
                error
            })
    }

    fn send(&self, effects: &mut toml::Table) -> Result<BTreeMap<String, crate::send::Destination>, Diagnostic> {
        use crate::send::{Binding, Destination, Param, Placement, valid_origin};
        use velme_builtins::send::{CAPABILITY, Method, valid_label};

        let table = self.subtable(effects, CAPABILITY)?;
        if table.len() > 32 {
            return Err(self.bad(
                "effects.send",
                "at most 32 destination labels",
                &format!("{} labels", table.len()),
            ));
        }
        let mut destinations = BTreeMap::new();
        let mut routes = BTreeSet::new();
        for (label, value) in table {
            let key = format!("effects.send.{label:?}");
            if !valid_label(&label) {
                return Err(self.bad(
                    &key,
                    "a lowercase destination label of at most 63 ASCII bytes",
                    "an invalid label",
                ));
            }
            let toml::Value::Table(mut fields) = value else {
                return Err(self.bad(&key, "a destination table", &describe(&value)));
            };
            let origin = self
                .string(&mut fields, &key, "origin")?
                .filter(|origin| valid_origin(origin))
                .ok_or_else(|| {
                    self.bad(
                        &format!("{key}.origin"),
                        "an HTTPS origin with a lowercase DNS name and implicit port 443",
                        "a missing or invalid origin",
                    )
                })?;
            let path = self
                .string(&mut fields, &key, "path")?
                .ok_or_else(|| self.bad(&format!("{key}.path"), "an absolute path template", "a missing key"))?;
            let mut params = BTreeMap::new();
            let fields_params = match fields.remove("params") {
                None => toml::Table::new(),
                Some(toml::Value::Table(params)) => params,
                Some(value) => {
                    return Err(self.bad(
                        &format!("{key}.params"),
                        "a table of parameter types",
                        &describe(&value),
                    ));
                }
            };
            for (name, kind) in fields_params {
                let kind = kind.as_str().and_then(Param::parse).ok_or_else(|| {
                    self.bad(
                        &format!("{key}.params"),
                        "uint or text parameter types",
                        "an invalid type",
                    )
                })?;
                params.insert(name, kind);
            }
            let mut methods = BTreeSet::new();
            for method in self.strings(&mut fields, &key, "methods")?.unwrap_or_default() {
                if !Method::parse(&method).is_some_and(|method| methods.insert(method)) {
                    return Err(self.bad(
                        &format!("{key}.methods"),
                        "unique methods from POST, PUT, PATCH and DELETE",
                        "an unknown or repeated method",
                    ));
                }
            }
            let secret = self.string(&mut fields, &key, "secret")?;
            let placement = self.string(&mut fields, &key, "as")?;
            let binding = match (secret, placement) {
                (None, None) => None,
                (Some(secret), Some(placement)) if FetchAuthBinding::valid_name(&secret) => {
                    let placement = Placement::parse(&placement).ok_or_else(|| {
                        self.bad(
                            &format!("{key}.as"),
                            "bearer, header:<Name> with an unreserved header, or url",
                            "an invalid placement",
                        )
                    })?;
                    Some(Binding { secret, placement })
                }
                _ => {
                    return Err(self.bad(
                        &key,
                        "a valid secret name and as together",
                        "an incomplete or invalid binding",
                    ));
                }
            };
            self.finish(&fields, &key)?;
            if !routes.insert((origin.clone(), path.clone())) {
                return Err(self.bad(&key, "a unique origin and path template pair", "a repeated route"));
            }
            let destination = Destination::new(origin, path, params, methods, binding).map_err(|expected| {
                self.bad(&format!("{key}.path"), expected, "an invalid template or parameter map")
            })?;
            destinations.insert(label, destination);
        }
        Ok(destinations)
    }

    fn fetch_auth(
        &self,
        effects: &mut toml::Table,
        grants: &[String],
    ) -> Result<BTreeMap<String, FetchAuthBinding>, Diagnostic> {
        let table = self.subtable(effects, "fetch_auth")?;
        let mut destinations = FetchAuthDestinations::new(table.len())
            .map_err(|expected| self.bad("effects.fetch_auth", &expected, &format!("{} bindings", table.len())))?;
        let mut bindings = BTreeMap::new();
        for (grant, value) in table {
            let key = format!("effects.fetch_auth.{grant:?}");
            destinations
                .insert(&grant, grants.contains(&grant))
                .map_err(|(expected, found)| self.bad(&key, expected, &found))?;
            let toml::Value::Table(mut fields) = value else {
                return Err(self.bad(&key, "a table with secret and as", &describe(&value)));
            };
            let secret = self
                .string(&mut fields, &key, "secret")?
                .ok_or_else(|| self.bad(&format!("{key}.secret"), "a secret name", "a missing key"))?;
            if !FetchAuthBinding::valid_name(&secret) {
                return Err(self.bad(
                    &format!("{key}.secret"),
                    "a name matching [a-z][a-z0-9_]{0,62}",
                    &format!("{secret:?}"),
                ));
            }
            let raw = self
                .string(&mut fields, &key, "as")?
                .ok_or_else(|| self.bad(&format!("{key}.as"), "a credential placement", "a missing key"))?;
            let placement = FetchAuthPlacement::parse(&raw).ok_or_else(|| {
                self.bad(
                    &format!("{key}.as"),
                    "bearer, header:<Name> or query:<param>",
                    &format!("{raw:?}"),
                )
            })?;
            self.finish(&fields, &key)?;
            bindings.insert(grant, FetchAuthBinding { secret, placement });
        }
        Ok(bindings)
    }

    fn subtable(&self, table: &mut toml::Table, key: &str) -> Result<toml::Table, Diagnostic> {
        match table.remove(key) {
            None => Ok(toml::Table::new()),
            Some(toml::Value::Table(table)) => Ok(table),
            Some(other) => Err(self.bad(&format!("effects.{key}"), "a table", &describe(&other))),
        }
    }

    fn new(text: &str, file: &'a str) -> Result<Self, Diagnostic> {
        match text.parse::<toml::Table>() {
            Ok(root) => Ok(Reader { file, root }),
            Err(error) => {
                let line = error
                    .span()
                    .map(|span| text.get(..span.start).unwrap_or_default().matches('\n').count() + 1);
                let key = line.map_or_else(|| "the file".to_owned(), |line| format!("line {line}"));
                let found = format!("\"{}\"", error.message());
                Err(Self::bad_at(file, &key, "valid TOML", &found))
            }
        }
    }

    fn bad_at(file: &str, key: &str, expected: &str, found: &str) -> Diagnostic {
        Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            format!("`{key}` in `{file}` should be {expected}, but got {found}."),
        )
    }

    fn bad(&self, key: &str, expected: &str, found: &str) -> Diagnostic {
        Self::bad_at(self.file, key, expected, found)
    }

    /// The table `name` of the root (empty if there is none), taken out of it.
    fn table(&mut self, name: &str) -> Result<toml::Table, Diagnostic> {
        match self.root.remove(name) {
            None => Ok(toml::Table::new()),
            Some(toml::Value::Table(table)) => Ok(table),
            Some(other) => Err(self.bad(name, "a table", &describe(&other))),
        }
    }

    /// An error for any key left in `table`, the first in name order.
    fn finish(&self, table: &toml::Table, name: &str) -> Result<(), Diagnostic> {
        match table.keys().next() {
            None => Ok(()),
            Some(key) => Err(self.bad(&format!("{name}.{key}"), "a setting Velme knows", "an unknown key")),
        }
    }

    fn finish_root(&self) -> Result<(), Diagnostic> {
        match self.root.keys().next() {
            None => Ok(()),
            Some(key) => Err(self.bad(key, "a section Velme knows", "an unknown key")),
        }
    }

    /// The `VL0902` for a service URL in a project's file: only the user may name where plans go (R-CLI-13, D-105).
    fn service_url(&self, key: &str) -> Diagnostic {
        self.bad(&format!("synthesis.{key}"), "left out of a project's file", "a value")
            .with_help(
                "a project can't say where your plans go: use the flag, the environment variable or your user-level config",
            )
    }

    fn string(&self, table: &mut toml::Table, section: &str, key: &str) -> Result<Option<String>, Diagnostic> {
        match table.remove(key) {
            None => Ok(None),
            Some(toml::Value::String(text)) if !text.trim().is_empty() => Ok(Some(text)),
            Some(other) => Err(self.bad(&format!("{section}.{key}"), "a non-empty string", &describe(&other))),
        }
    }

    /// A string that is an absolute path.
    fn absolute(&self, table: &mut toml::Table, section: &str, key: &str) -> Result<Option<String>, Diagnostic> {
        let Some(text) = self.string(table, section, key)? else {
            return Ok(None);
        };
        if std::path::Path::new(&text).is_absolute() || text.starts_with('/') {
            Ok(Some(text))
        } else {
            Err(self.bad(
                &format!("{section}.{key}"),
                "an absolute path",
                &describe(&toml::Value::String(text)),
            ))
        }
    }

    /// A string that is a relative path staying inside the project (R-CLI-18).
    fn inside(&self, table: &mut toml::Table, section: &str, key: &str) -> Result<Option<String>, Diagnostic> {
        let Some(text) = self.string(table, section, key)? else {
            return Ok(None);
        };
        if inside_project(&text) {
            Ok(Some(text))
        } else {
            Err(self.bad(
                &format!("{section}.{key}"),
                "a relative path inside the project",
                &describe(&toml::Value::String(text)),
            ))
        }
    }

    fn strings(&self, table: &mut toml::Table, section: &str, key: &str) -> Result<Option<Vec<String>>, Diagnostic> {
        let path = format!("{section}.{key}");
        match table.remove(key) {
            None => Ok(None),
            Some(toml::Value::Array(items)) => {
                let mut out = Vec::new();
                for item in items {
                    match item {
                        toml::Value::String(text) if !text.trim().is_empty() => out.push(text),
                        other => return Err(self.bad(&path, "a list of non-empty strings", &describe(&other))),
                    }
                }
                Ok(Some(out))
            }
            Some(other) => Err(self.bad(&path, "a list of non-empty strings", &describe(&other))),
        }
    }

    fn boolean(&self, table: &mut toml::Table, section: &str, key: &str) -> Result<Option<bool>, Diagnostic> {
        match table.remove(key) {
            None => Ok(None),
            Some(toml::Value::Boolean(b)) => Ok(Some(b)),
            Some(other) => Err(self.bad(&format!("{section}.{key}"), "true or false", &describe(&other))),
        }
    }

    fn int(
        &self,
        table: &mut toml::Table,
        section: &str,
        key: &str,
        min: i64,
        max: i64,
    ) -> Result<Option<i64>, Diagnostic> {
        let path = format!("{section}.{key}");
        match table.remove(key) {
            None => Ok(None),
            Some(toml::Value::Integer(n)) if (min..=max).contains(&n) => Ok(Some(n)),
            Some(toml::Value::Integer(n)) => {
                let expected = if max == i64::MAX {
                    format!("a whole number of at least {min}")
                } else {
                    format!("a whole number from {min} to {max}")
                };
                Err(self.bad(&path, &expected, &n.to_string()))
            }
            Some(other) => Err(self.bad(&path, "a whole number", &describe(&other))),
        }
    }

    /// The word among `words` that `key` holds.
    fn choice<T: Copy>(
        &self,
        table: &mut toml::Table,
        section: &str,
        key: &str,
        words: &[(&str, T)],
    ) -> Result<Option<T>, Diagnostic> {
        let Some(text) = self.string(table, section, key)? else {
            return Ok(None);
        };
        match words.iter().find(|(word, _)| *word == text) {
            Some((_, value)) => Ok(Some(*value)),
            None => {
                let list: Vec<&str> = words.iter().map(|(word, _)| *word).collect();
                let list = match list.split_last() {
                    Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
                    _ => list.join(""),
                };
                Err(self.bad(
                    &format!("{section}.{key}"),
                    &format!("one of {list}"),
                    &describe(&toml::Value::String(text)),
                ))
            }
        }
    }

    /// A budget value such as `"50ms"`: digits and one of `units`, as bytes or milliseconds (D-8, D-78).
    fn quantity(&self, table: &mut toml::Table, key: &str, units: &[(&str, u64)]) -> Result<Option<u64>, Diagnostic> {
        let path = format!("budget.{key}");
        let names: Vec<String> = units.iter().map(|(unit, _)| format!("`{unit}`")).collect();
        let expected = format!(
            "a whole number with the unit {}, such as \"16{}\"",
            names.join(" or "),
            first(units)
        );
        match table.remove(key) {
            None => Ok(None),
            Some(toml::Value::String(text)) => {
                let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
                let unit = text.get(digits.len()..).unwrap_or_default();
                let scale = units.iter().find(|(u, _)| *u == unit).map(|(_, scale)| *scale);
                match (digits.parse::<u64>(), scale) {
                    (Ok(n), Some(scale)) if n >= 1 && digits.bytes().all(|b| b.is_ascii_digit()) => {
                        n.checked_mul(scale).map(Some).ok_or_else(|| {
                            self.bad(
                                &path,
                                "a quantity Velme can hold",
                                &describe(&toml::Value::String(text.clone())),
                            )
                        })
                    }
                    _ => Err(self.bad(&path, &expected, &describe(&toml::Value::String(text)))),
                }
            }
            Some(other) => Err(self.bad(&path, &expected, &describe(&other))),
        }
    }
}

pub(crate) fn effect_limit_help(key: &str) -> Option<String> {
    let (_, _, ceiling, kind) = EFFECT_LIMITS.iter().find(|(name, _, _, _)| *name == key)?;
    Some(format!(
        "Raise `{key}` in `[effects.limits]`, up to {}.",
        effect_unit(*ceiling, kind)
    ))
}

pub(crate) fn fetch_wait_ceiling() -> String {
    effect_unit(FETCH_MAX_WAIT_CEILING, "time")
}

pub(crate) fn effect_unit(value: u64, kind: &str) -> String {
    let units: &[(u64, &str)] = match kind {
        "size" => &[(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB"), (1, "B")],
        "time" => &[(60_000, "min"), (1_000, "s"), (1, "ms")],
        _ => return value.to_string(),
    };
    let (scale, unit) = units
        .iter()
        .find(|(scale, _)| value.is_multiple_of(*scale))
        .copied()
        .unwrap_or((1, ""));
    format!("{} {unit}", value / scale)
}

fn effect_quantity(value: &toml::Value, kind: &str) -> Option<u64> {
    match value {
        toml::Value::Integer(n) => u64::try_from(*n)
            .ok()?
            .checked_mul(if kind == "time" { 1000 } else { 1 }),
        toml::Value::String(text) if matches!(kind, "size" | "time") => {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let number = text[..digits].parse::<u64>().ok()?;
            let unit = text[digits..].strip_prefix(' ').unwrap_or(&text[digits..]);
            let multiplier = match (kind, unit) {
                ("size", "B") | ("time", "ms") => 1,
                ("size", "KiB") => 1 << 10,
                ("size", "MiB") => 1 << 20,
                ("size", "GiB") => 1 << 30,
                ("time", "s") => 1000,
                ("time", "min") => 60_000,
                _ => return None,
            };
            number.checked_mul(multiplier)
        }
        _ => None,
    }
}

fn first(units: &[(&str, u64)]) -> &'static str {
    match units.first() {
        Some(("ms", _)) => "ms",
        _ => "mb",
    }
}

/// Whether `path` is relative and stays inside the project: no leading `/` or `\`, no drive, no `..` (R-CLI-18).
pub fn inside_project(path: &str) -> bool {
    let p = std::path::Path::new(path);
    !path.is_empty()
        && !p.is_absolute()
        && !path.starts_with(['/', '\\'])
        && path.as_bytes().get(1) != Some(&b':')
        && path.split(['/', '\\']).all(|part| part != "..")
}

/// What a value is, in words for a message.
fn describe(value: &toml::Value) -> String {
    match value {
        toml::Value::String(text) => format!("{text:?}"),
        toml::Value::Integer(n) => n.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(_) => "a date".to_owned(),
        toml::Value::Array(_) => "a list".to_owned(),
        toml::Value::Table(_) => "a table".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_language_does_not_enable_send() {
        let error = ProjectConfig::parse("[project]\nlanguage = \"velme/0.5\"", "velme.toml").unwrap_err();
        assert!(error.message.contains("one of `velme/0.3` and `velme/0.4`"));
    }

    fn fetch_auth_config(grants: &[&str], bindings: &str) -> String {
        format!("[effects]\nfetch = {grants:?}\n[effects.fetch_auth]\n{bindings}")
    }

    fn assert_bad_fetch_auth(config: &str, key: &str) {
        let error = ProjectConfig::parse(config, "velme.toml").expect_err(config);
        assert_eq!(error.code, Code::InvalidInput, "{config}");
        assert!(
            error
                .message
                .starts_with(&format!("`{key}` in `velme.toml` should be "))
                && error.message.contains(", but got "),
            "{config}: {}",
            error.message
        );
    }

    #[test]
    fn fetch_auth_rejects_bad_keys_ports_duplicates_and_shape() {
        let binding = r#"{ secret = "rates", as = "bearer" }"#;
        for (grants, key) in [
            (&["rates.example"][..], "other.example"),
            (&["rates.example"][..], "RATES.example"),
            (&["*.example.com"][..], "*.example.com"),
        ] {
            assert_bad_fetch_auth(
                &fetch_auth_config(grants, &format!("{key:?} = {binding}")),
                &format!("effects.fetch_auth.{key:?}"),
            );
        }
        for key in [
            "bücher.example",
            "rates.example.",
            "rates%2eexample",
            "user@rates.example",
        ] {
            assert_bad_fetch_auth(
                &fetch_auth_config(&[key], &format!("{key:?} = {binding}")),
                "effects.fetch",
            );
        }
        for key in [
            "localhost:0",
            "localhost:0443",
            "localhost:65536",
            "localhost:999999999999",
        ] {
            assert_bad_fetch_auth(
                &fetch_auth_config(&[key], &format!("{key:?} = {binding}")),
                &format!("effects.fetch_auth.{key:?}"),
            );
        }
        for key in ["localhost:+443", "localhost:-1", "localhost:", "localhost:0x1"] {
            assert_bad_fetch_auth(
                &fetch_auth_config(&[key], &format!("{key:?} = {binding}")),
                "effects.fetch",
            );
        }
        assert_bad_fetch_auth("[effects]\nfetch_auth = []", "effects.fetch_auth");
        let entry = r#"effects.fetch_auth."rates.example""#;
        for (value, field) in [
            ("true", ""),
            ("{}", ".secret"),
            (r#"{ as = "bearer" }"#, ".secret"),
            (r#"{ secret = "rates" }"#, ".as"),
            (r#"{ secret = 42, as = "bearer" }"#, ".secret"),
            (r#"{ secret = "rates", as = [] }"#, ".as"),
            (r#"{ secret = "rates", as = "bearer", value = true }"#, ".value"),
        ] {
            assert_bad_fetch_auth(
                &fetch_auth_config(&["rates.example"], &format!(r#""rates.example" = {value}"#)),
                &format!("{entry}{field}"),
            );
        }
        let duplicate = format!("\"rates.example\" = {binding}\n\"rates.example\" = {binding}");
        assert_bad_fetch_auth(&fetch_auth_config(&["rates.example"], &duplicate), "line 5");
        let overlap = format!("\"localhost\" = {binding}\n\"localhost:443\" = {binding}");
        assert_bad_fetch_auth(
            &fetch_auth_config(&["localhost", "localhost:443"], &overlap),
            r#"effects.fetch_auth."localhost:443""#,
        );
    }

    #[test]
    fn fetch_auth_validates_names_placements_and_limits() {
        let config = |name: &str, placement: &str| {
            fetch_auth_config(
                &["xn--bcher-kva.example"],
                &format!(r#""xn--bcher-kva.example" = {{ secret = {name:?}, as = {placement:?} }}"#),
            )
        };
        for name in ["", "Rates", "0rates", "_rates", "rate-key", "rätés", &"x".repeat(64)] {
            assert_bad_fetch_auth(
                &config(name, "bearer"),
                r#"effects.fetch_auth."xn--bcher-kva.example".secret"#,
            );
        }
        for placement in [
            "",
            "Bearer",
            "basic",
            "header:",
            "header:X Name",
            "header:x:y",
            "header:x/n",
            "header:é",
            "query:",
            "query:a&b",
            "query:a=b",
            "query:a+b",
            "query:a%20b",
            "query:é",
            &format!("header:{}", "x".repeat(65)),
            &format!("query:{}", "x".repeat(65)),
        ] {
            assert_bad_fetch_auth(
                &config("rates", placement),
                r#"effects.fetch_auth."xn--bcher-kva.example".as"#,
            );
        }
        for name in [
            "HoSt",
            "Content-Length",
            "Transfer-Encoding",
            "Connection",
            "User-Agent",
            "Cookie",
            "Accept",
            "Accept-Encoding",
            "TE",
            "Trailer",
            "Upgrade",
            "Keep-Alive",
            "Expect",
            "Via",
            "Forwarded",
            "Proxy-Authorization",
            "X-Forwarded-Host",
        ] {
            assert_bad_fetch_auth(
                &config("rates", &format!("header:{name}")),
                r#"effects.fetch_auth."xn--bcher-kva.example".as"#,
            );
        }
        for placement in [
            "bearer",
            "header:Authorization",
            "header:a!#$%&'*+-.^`_|~",
            "query:Access_Key.0-beta",
            &format!("header:{}", "a".repeat(64)),
            &format!("query:{}", "a".repeat(64)),
        ] {
            let parsed = ProjectConfig::parse(&config(&"a".repeat(63), placement), "velme.toml").expect(placement);
            assert_eq!(
                FetchAuthBinding::origin(parsed.fetch_auth.keys().next().expect("grant")),
                Some(("xn--bcher-kva.example", 443, false))
            );
        }
        let hosts: Vec<_> = (0..65).map(|i| format!("host{i}.example")).collect();
        let grants: Vec<_> = hosts.iter().map(String::as_str).collect();
        let entries: Vec<_> = hosts
            .iter()
            .map(|host| format!(r#"{host:?} = {{ secret = "rates", as = "bearer" }}"#))
            .collect();
        let max = fetch_auth_config(&grants, &entries[..64].join("\n"));
        assert_eq!(
            ProjectConfig::parse(&max, "velme.toml")
                .expect("64 bindings")
                .fetch_auth
                .len(),
            64
        );
        assert_bad_fetch_auth(&fetch_auth_config(&grants, &entries.join("\n")), "effects.fetch_auth");
    }

    #[test]
    fn fetch_auth_respects_explicit_port_bounds_and_cleartext_floor() {
        let config = fetch_auth_config(
            &["localhost", "localhost:1", "127.0.0.1:65535", "dev.localhost:443"],
            r#"
"localhost" = { secret = "shared", as = "bearer" }
"localhost:1" = { secret = "shared", as = "bearer" }
"127.0.0.1:65535" = { secret = "shared", as = "bearer" }
"dev.localhost:443" = { secret = "shared", as = "bearer" }
"#,
        );
        let bindings = ProjectConfig::parse(&config, "velme.toml")
            .expect("bindings")
            .fetch_auth;
        for (key, port, fixture) in [
            ("localhost", 443, false),
            ("localhost:1", 1, true),
            ("127.0.0.1:65535", 65535, true),
            ("dev.localhost:443", 443, false),
        ] {
            let (host, actual_port, actual_fixture) =
                FetchAuthBinding::origin(bindings.get_key_value(key).expect("binding").0).expect("origin");
            assert_eq!(host, key.split(':').next().expect("host"));
            assert_eq!(actual_port, port);
            assert_eq!(actual_fixture, fixture);
        }
    }

    #[test]
    fn p4l_review_2_arch_f1_f6_f7_grant_validation() {
        for path in ["/x", "\\x", "C:/x", "C:x", "\\\\host\\share", "a/../b"] {
            assert!(!project_relative_grant(path), "{path:?}");
        }
        assert!(project_relative_grant("data/files"));
        for host in [
            "API.example.com",
            "a..com",
            "*.com",
            "bad:80",
            "a.example.com.",
            "bücher.de",
            "evil\u{202e}.com",
            "evil\r.com",
        ] {
            assert!(!valid_effect_host(host) || has_forbidden_chars(host), "{host:?}");
        }
        for host in ["api.example.com", "*.example.com", "localhost:8080", "127.0.0.1:1"] {
            assert!(valid_effect_host(host), "{host:?}");
        }
        for setting in [
            "write = [\"a/.VelMe/b\"]",
            "read = [\"bad\\u202Epath\"]",
            "fetch = [\"API.example.com\"]",
        ] {
            assert!(
                ProjectConfig::parse(&format!("[effects]\n{setting}"), "velme.toml").is_err(),
                "{setting}"
            );
        }
    }

    #[test]
    fn ac_cli_31_effect_limits_validate_units_floors_and_ceilings() {
        for (key, value) in [
            ("read_max_bytes", "\"16 MiB\""),
            ("fetch_timeout", "\"500ms\""),
            ("fetch_retries", "0"),
            ("read_max_bytes", "42"),
            ("fetch_timeout", "2"),
        ] {
            let config =
                ProjectConfig::parse(&format!("[effects.limits]\n{key} = {value}"), "velme.toml").expect("valid limit");
            let expected = match value {
                "\"16 MiB\"" => 16 << 20,
                "\"500ms\"" => 500,
                "2" => 2000,
                "42" => 42,
                _ => 0,
            };
            assert_eq!(config.effects.limits[key], expected);
        }
        for setting in [
            "read_max_bytes = \"65 MiB\"",
            "fetch_timeout = \"0ms\"",
            "fetch_retries = 6",
            "wrong = 1",
            "read_max_bytes = \"16MB\"",
            "read_max_bytes = \"16\"",
        ] {
            let error =
                ProjectConfig::parse(&format!("[effects.limits]\n{setting}"), "velme.toml").expect_err("invalid limit");
            assert_eq!(error.code, Code::InvalidInput);
            assert!(error.message.contains("should be") && error.message.contains("but got"));
            if setting.contains("16MB") || setting.ends_with("\"16\"") {
                assert!(error.help.as_deref().unwrap_or_default().contains("KiB"));
            }
        }
    }

    #[test]
    fn effect_config_rejects_invalid_grants_options_and_record_settings() {
        for text in [
            "[effects]\nread = [\"\"]",
            "[effects]\nread = [\"a/../b\"]",
            "[effects]\nwrite = [\".velme/data\"]",
            "[effects]\nfetch = [\"api.*.example.com\"]",
            "[effects]\nunknown = true",
            "[effects.options]\nfetch_redirects = \"anywhere\"",
            "[effects.options]\nfetch_max_redirects = 11",
            "[effects.record]\nfetch = \"everything\"",
            "[effects.record]\nwrite = \"full\"",
        ] {
            let error = ProjectConfig::parse(text, "velme.toml").expect_err("invalid effect config");
            assert_eq!(error.code, Code::InvalidInput, "{text}");
        }
    }

    fn message(result: Result<impl std::fmt::Debug, Diagnostic>) -> String {
        result.expect_err("an error").message
    }

    /// Gate F8: `compact` gets the generic VL0902 wording plus migration help, like `velme/0.1` does (D-170).
    #[test]
    fn gate_f8_compact_reply_format_has_migration_help() {
        let error =
            ProjectConfig::parse("[synthesis]\nreply_format = \"compact\"\n", "velme.toml").expect_err("removed");
        assert_eq!(error.code, velme_diagnostics::Code::InvalidInput);
        assert!(error.message.contains("one of ir-json or notation"), "{error:?}");
        let help = error.help.as_deref().unwrap_or_default();
        assert!(help.contains("`compact` was removed") && help.contains("`notation`") && help.contains("`ir-json`"));
        // Another unknown word keeps the plain message.
        let other = ProjectConfig::parse("[synthesis]\nreply_format = \"xml\"\n", "velme.toml").expect_err("unknown");
        assert_eq!(other.help, None);
    }

    #[test]
    fn an_empty_file_sets_nothing() {
        assert_eq!(ProjectConfig::parse("", "velme.toml"), Ok(ProjectConfig::default()));
        assert_eq!(UserConfig::parse("", "config.toml"), Ok(UserConfig::default()));
    }

    #[test]
    fn the_documented_project_file_is_read() {
        let text = "[project]\nlanguage = \"velme/0.3\"\n[synthesis]\nprovider = \"ollama\"\nmodel = \"m\"\nmax_retries = 2\n\
                    reply_format = \"ir-json\"\nmax_prompt_examples = 4\n[budget]\ncpu = \"50ms\"\nmemory = \"16mb\"\n\
                    calls = 128\n";
        let config = ProjectConfig::parse(text, "velme.toml").expect("valid");
        assert_eq!(config.provider.as_deref(), Some("ollama"));
        assert_eq!(config.max_retries, Some(2));
        assert_eq!(config.reply_format, Some(ReplyFormat::IrJson));
        assert_eq!(config.budget.cpu_ms, Some(50));
        assert_eq!(config.budget.memory_bytes, Some(16 * 1024 * 1024));
    }

    /// `[budget]` only lowers the system caps, and a quantity too big to hold is `VL0902`, not unset.
    #[test]
    fn a_budget_lowers_the_caps_and_never_raises_them() {
        let system = velme_sema::hir::Budget::SYSTEM;
        assert_eq!(BudgetConfig::default().effective(), system);
        let big = BudgetConfig {
            cpu_ms: Some(u64::MAX),
            memory_bytes: Some(u64::MAX),
            calls: Some(u64::MAX),
            depth: Some(u64::MAX),
        };
        assert_eq!(big.effective(), system);
        let small = BudgetConfig {
            calls: Some(2),
            ..BudgetConfig::default()
        };
        assert_eq!(small.effective().max_goal_calls, 2);
        assert_eq!(small.effective().max_fuel, system.max_fuel);
        assert!(
            message(ProjectConfig::parse(
                "[budget]\nmemory = \"99999999999999999mb\"\n",
                "velme.toml"
            ))
            .starts_with("`budget.memory` in `velme.toml` should be")
        );
    }

    #[test]
    fn a_wrong_type_or_range_says_what_it_expected_and_found() {
        let wrong = |text| message(ProjectConfig::parse(text, "velme.toml"));
        assert_eq!(
            wrong("[synthesis]\nmax_retries = 9\n"),
            "`synthesis.max_retries` in `velme.toml` should be a whole number from 0 to 3, but got 9."
        );
        assert_eq!(
            wrong("[synthesis]\nmodel = 4\n"),
            "`synthesis.model` in `velme.toml` should be a non-empty string, but got 4."
        );
        assert_eq!(
            wrong("[synthesis]\nprovider = \"scripted\"\n"),
            "`synthesis.provider` in `velme.toml` should be one of anthropic, ollama, external or replay, but got \"scripted\"."
        );
        assert_eq!(
            wrong("[synthesis]\nreply_format = \"xml\"\n"),
            "`synthesis.reply_format` in `velme.toml` should be one of ir-json or notation, but got \"xml\"."
        );
        // D-170: `compact` was removed, so it is an unknown value like any other.
        assert_eq!(
            wrong("[synthesis]\nreply_format = \"compact\"\n"),
            "`synthesis.reply_format` in `velme.toml` should be one of ir-json or notation, but got \"compact\"."
        );
        assert_eq!(
            wrong("[synthesis]\nnope = 1\n"),
            "`synthesis.nope` in `velme.toml` should be a setting Velme knows, but got an unknown key."
        );
        assert_eq!(
            wrong("[synthesis\n"),
            "`line 1` in `velme.toml` should be valid TOML, but got \"unclosed table, expected `]`\"."
        );
    }

    #[test]
    fn a_service_url_in_a_project_is_refused() {
        for key in ["external_url", "ollama_url"] {
            let error = ProjectConfig::parse(&format!("[synthesis]\n{key} = \"http://127.0.0.1\"\n"), "velme.toml")
                .expect_err("refused");
            assert!(error.message.contains(&format!("synthesis.{key}")), "{}", error.message);
        }
    }

    #[test]
    fn artifact_and_replay_paths_stay_inside_the_project() {
        assert!(inside_project(".velme/artifacts") && inside_project("tests/fixtures/synth"));
        for path in ["/etc", "../outside", "a/../../b", "\\share", "C:/x", ""] {
            assert!(!inside_project(path), "{path}");
        }
    }

    #[test]
    fn the_user_file_holds_only_its_eight_keys() {
        let text = "[synthesis]\nexternal_url = \"https://x.example\"\nexternal_ca_file = \"/etc/ca.pem\"\n\
                    external_timeout_secs = 5\nollama_url = \"http://localhost:1\"\nallowed_models = [\"a\", \"b\"]\n\
                    max_calls_per_build = 3\nmax_retries = 1\nmax_output_tokens = 100\n";
        let config = UserConfig::parse(text, "config.toml").expect("valid");
        assert_eq!(config.allowed_models, Some(vec!["a".to_owned(), "b".to_owned()]));
        assert_eq!(config.max_output_tokens, Some(100));
        assert!(UserConfig::parse("[synthesis]\nmodel = \"x\"\n", "config.toml").is_err());
        assert!(UserConfig::parse("[project]\n", "config.toml").is_err());
        assert!(UserConfig::parse("[synthesis]\nexternal_ca_file = \"rel.pem\"\n", "config.toml").is_err());
    }
}
