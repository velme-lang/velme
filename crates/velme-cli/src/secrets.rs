//! Resolve a live run's credentials before entering a goal (R-SEC-20, R-RUN-41).

use std::collections::{BTreeMap, btree_map::Entry};
use std::ffi::OsString;
#[cfg(unix)]
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use velme_builtins::send::Method;
use velme_runtime::{
    ProjectConfig,
    send::{Binding, Destination, Placement, SendConfig},
};

use velme_diagnostics::{Code, Diagnostic, Span};
use velme_runtime::{FetchAuthBinding, FetchAuthPlacement, FetchCredentials, SECRETS_FILE};

use crate::approval::ApprovedSend;

const ENV_PREFIX: &str = "VELME_SECRET_";
#[cfg(unix)]
const MAX_STORE_BYTES: u64 = 512 * 1024;
#[cfg(unix)]
const MAX_STORE_ENTRIES: usize = 256;

/// Why a run can't start with the secrets it needs.
#[derive(Debug)]
pub struct Unresolved {
    pub diagnostic: Box<Diagnostic>,
    /// Masks what a run that started would have masked. It has no binding, so nothing can be sent or fetched with it.
    pub mask: FetchCredentials,
}

pub fn snapshot(
    bindings: &BTreeMap<String, FetchAuthBinding>,
    root: &Path,
    config_file: Option<&Path>,
) -> Result<Option<FetchCredentials>, Unresolved> {
    resolve(bindings, root, config_file, |name| std::env::var_os(name))
}

fn resolve(
    bindings: &BTreeMap<String, FetchAuthBinding>,
    root: &Path,
    config_file: Option<&Path>,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<FetchCredentials>, Unresolved> {
    let mut resolver = Resolver::new(root, config_file, environment);
    resolver.fetch(bindings).map_err(|diagnostic| Unresolved {
        diagnostic: Box::new(diagnostic),
        mask: resolver.mask(bindings),
    })
}

struct OutboundSnapshot {
    fetch: Option<FetchCredentials>,
    send: BTreeMap<String, String>,
    // RFC 0007 §7 screens both the original spelling and the canonical private route.
    original: BTreeMap<String, String>,
}

fn outbound_snapshot(
    project: &ProjectConfig,
    live_fetch: bool,
    root: &Path,
    config_file: Option<&Path>,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<OutboundSnapshot, Unresolved> {
    let mut resolver = Resolver::new(root, config_file, environment);
    let mut resolve = || {
        let fetch = if live_fetch {
            resolver.fetch(&project.fetch_auth)?
        } else {
            None
        };
        let send = resolver.send(&project.send, false)?;
        if !live_fetch {
            resolver.check_resolved_fetch(&project.fetch_auth)?;
        }
        Ok((fetch, send))
    };
    match resolve() {
        Ok((fetch, send)) => Ok(OutboundSnapshot {
            fetch,
            send,
            original: resolver.values(),
        }),
        Err(diagnostic) => {
            if live_fetch {
                resolver.load_all(&project.fetch_auth);
            }
            // A private route is masked by its parts too, which only an accepted value has: a rejected one is masked as
            // it is written, no further.
            let mut send = BTreeMap::new();
            for (label, destination) in &project.send.destinations {
                if let Some(binding) = destination.binding()
                    && let Ok(value) = resolver.send_value(label, destination, binding)
                {
                    send.insert(label.clone(), value);
                }
            }
            let mask = mask(project, send, resolver.values());
            Err(Unresolved {
                diagnostic: Box::new(diagnostic),
                mask,
            })
        }
    }
}

/// The masker of these values, with no binding to send or fetch with.
fn mask(
    project: &ProjectConfig,
    send: BTreeMap<String, String>,
    original: BTreeMap<String, String>,
) -> FetchCredentials {
    let snapshot = OutboundSnapshot {
        fetch: None,
        send,
        original,
    };
    transport::screening(project, &snapshot).unwrap_or_else(|| masker(&snapshot.original))
}

/// The masker of these values alone, with no binding to send or fetch with.
fn masker(values: &BTreeMap<String, String>) -> FetchCredentials {
    let new = |values| FetchCredentials::new(BTreeMap::new(), values);
    // The fallback keeps one spelling for each name: the last, which every other one contains.
    new(BTreeMap::new())
        .with_mixed_screening(spellings(values))
        .unwrap_or_else(|| new(spellings(values).collect()))
}

/// What to mask of these values: each as it is set, then without the whitespace around it. A value rejected for a stray
/// line end still holds the credential. A blank one holds none, and would mask every space of a report.
fn spellings(values: &BTreeMap<String, String>) -> impl Iterator<Item = (String, String)> {
    values
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .flat_map(|(name, value)| [value, value.trim()].map(|spelling| (name.clone(), spelling.to_owned())))
}

/// The approved grant and the one credential snapshot whose private routes match its pins.
pub struct SendHost {
    approval: Box<ApprovedSend>,
    snapshot: OutboundSnapshot,
    screening: FetchCredentials,
}

impl SendHost {
    pub fn preflight(
        approval: Box<ApprovedSend>,
        live_fetch: bool,
        config_file: Option<&Path>,
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, Unresolved> {
        let snapshot = outbound_snapshot(
            approval.project(),
            live_fetch,
            approval.root(),
            config_file,
            environment,
        )?;
        if !approval.verify_pins(|label| snapshot.send.get(label).map(String::as_str)) {
            return Err(Unresolved {
                diagnostic: Box::new(crate::send_pin_refusal()),
                mask: mask(approval.project(), snapshot.send, snapshot.original),
            });
        }
        let Some(screening) = transport::screening(approval.project(), &snapshot) else {
            return Err(Unresolved {
                diagnostic: Box::new(Diagnostic::internal_error()),
                mask: mask(approval.project(), snapshot.send, snapshot.original),
            });
        };
        Ok(Self {
            approval,
            snapshot,
            screening,
        })
    }

    pub fn credentials(&self) -> FetchCredentials {
        self.screening.clone()
    }

    pub fn preview_limit(&self) -> Option<u64> {
        self.approval.project().send.limits.get("send_max_ops").copied()
    }

    pub fn body_limit(&self) -> Option<u64> {
        self.approval.project().send.limits.get("send_max_bytes").copied()
    }

    pub fn limit(&self, key: &str) -> u64 {
        self.approval
            .project()
            .send
            .limits
            .get(key)
            .copied()
            .unwrap_or_default()
    }

    pub fn is_unattended(&self, label: &str, method: Method) -> bool {
        self.approval.is_unattended(label, method)
    }
}

pub(super) mod transport;
pub use transport::{SendBody, SendDisplay};

pub fn private_routes(
    project: &ProjectConfig,
    root: &Path,
    config_file: Option<&Path>,
) -> Result<BTreeMap<String, String>, Diagnostic> {
    let mut resolver = Resolver::new(root, config_file, |name: &str| std::env::var_os(name));
    let routes = resolver.send(&project.send, true)?;
    resolver.check_resolved_fetch(&project.fetch_auth)?;
    for (label, destination) in &project.send.destinations {
        let Some(binding) = destination.binding() else { continue };
        if binding.placement != Placement::Url && resolver.resolved.contains_key(&binding.secret) {
            resolver.send_value(label, destination, binding)?;
        }
    }
    Ok(routes)
}

struct Resolver<'a, F> {
    root: &'a Path,
    path: Option<PathBuf>,
    environment: F,
    store: Option<BTreeMap<String, String>>,
    resolved: BTreeMap<String, (Option<String>, bool)>,
}

impl<'a, F: Fn(&str) -> Option<OsString>> Resolver<'a, F> {
    fn new(root: &'a Path, config_file: Option<&Path>, environment: F) -> Self {
        Self {
            root,
            path: config_file.map(|path| path.with_file_name(SECRETS_FILE)),
            environment,
            store: None,
            resolved: BTreeMap::new(),
        }
    }

    /// Reads the secret `name` once: its value if it is set anywhere, usable or not, and whether the environment set it.
    /// A value that isn't UTF-8 reads as empty and can't be masked, nor can it be quoted from a source file.
    fn load(&mut self, name: &str) -> Result<&(Option<String>, bool), Diagnostic> {
        match self.resolved.entry(name.to_owned()) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => {
                let source = match (self.environment)(&env_name(name)) {
                    Some(value) => (Some(value.into_string().unwrap_or_default()), true),
                    None => {
                        if self.store.is_none() {
                            self.store = Some(store(self.path.as_deref(), self.root)?);
                        }
                        (self.store.as_ref().and_then(|store| store.get(name)).cloned(), false)
                    }
                };
                Ok(entry.insert(source))
            }
        }
    }

    /// Reads what `bindings` name that wasn't read before a failure. A store that can't be read has nothing to mask.
    fn load_all(&mut self, bindings: &BTreeMap<String, FetchAuthBinding>) {
        for binding in bindings.values() {
            let _ = self.load(binding.secret());
        }
    }

    /// Every value read, a rejected one included.
    fn values(&self) -> BTreeMap<String, String> {
        let set = |(name, (value, _)): (&String, &(Option<String>, bool))| Some((name.clone(), value.clone()?));
        self.resolved.iter().filter_map(set).collect()
    }

    /// The masker of every secret `bindings` name and of every other value read, with no binding to fetch with.
    fn mask(&mut self, bindings: &BTreeMap<String, FetchAuthBinding>) -> FetchCredentials {
        self.load_all(bindings);
        masker(&self.values())
    }

    fn value(
        &mut self,
        name: &str,
        binding: impl FnOnce(&FetchCredentials) -> String,
        validate: impl FnOnce(&str) -> Option<String>,
    ) -> Result<String, Diagnostic> {
        let (value, from_env) = self.load(name)?;
        if let Some(validated) = value.as_deref().and_then(validate) {
            return Ok(validated);
        }
        let (from_env, unusable) = (*from_env, value.is_some());
        let screening = masker(&self.values());
        Err(unavailable(
            &binding(&screening),
            name,
            &env_name(name),
            self.path.as_deref(),
            from_env,
            unusable,
            &screening,
        ))
    }

    fn fetch(&mut self, bindings: &BTreeMap<String, FetchAuthBinding>) -> Result<Option<FetchCredentials>, Diagnostic> {
        if bindings.is_empty() {
            return Ok(None);
        }
        let mut values = BTreeMap::new();
        for (grant, binding) in bindings {
            values.insert(binding.secret().to_owned(), self.fetch_value(grant, binding)?);
        }
        Ok(Some(FetchCredentials::new(bindings.clone(), values)))
    }

    fn fetch_value(&mut self, grant: &str, binding: &FetchAuthBinding) -> Result<String, Diagnostic> {
        self.value(
            binding.secret(),
            |screening| format!("Fetch binding `{}`", metadata(screening, grant)),
            |value| usable(value, binding.placement() == &FetchAuthPlacement::Bearer).then(|| value.to_owned()),
        )
    }

    fn check_resolved_fetch(&mut self, bindings: &BTreeMap<String, FetchAuthBinding>) -> Result<(), Diagnostic> {
        for (grant, binding) in bindings {
            if self.resolved.contains_key(binding.secret()) {
                self.fetch_value(grant, binding)?;
            }
        }
        Ok(())
    }

    fn send(&mut self, config: &SendConfig, urls_only: bool) -> Result<BTreeMap<String, String>, Diagnostic> {
        let mut values = BTreeMap::new();
        for (label, destination) in &config.destinations {
            let Some(binding) = destination.binding() else { continue };
            if urls_only && binding.placement != Placement::Url {
                continue;
            }
            values.insert(label.clone(), self.send_value(label, destination, binding)?);
        }
        Ok(values)
    }

    fn send_value(&mut self, label: &str, destination: &Destination, binding: &Binding) -> Result<String, Diagnostic> {
        self.value(
            &binding.secret,
            |screening| {
                let route = format!("{}{}", destination.origin(), destination.path());
                format!(
                    "Send binding `{}` at `{}`",
                    metadata(screening, label),
                    metadata(screening, &route)
                )
            },
            |value| match binding.placement {
                Placement::Url => destination.canonical_private_url(value),
                Placement::Bearer | Placement::Header(_) => {
                    usable(value, binding.placement == Placement::Bearer).then(|| value.to_owned())
                }
            },
        )
    }
}

fn env_name(name: &str) -> String {
    format!("{ENV_PREFIX}{}", name.to_ascii_uppercase())
}

fn usable(value: &str, bearer: bool) -> bool {
    if !(1..=4096).contains(&value.len()) || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return false;
    }
    if bearer {
        let token = value.trim_end_matches('=');
        return !token.is_empty()
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte));
    }
    true
}

fn metadata<'a>(screening: &FetchCredentials, text: &'a str) -> &'a str {
    match screening.redact(text) {
        std::borrow::Cow::Borrowed(text) => text,
        std::borrow::Cow::Owned(_) => "«redacted»",
    }
}

fn unavailable(
    binding: &str,
    name: &str,
    env: &str,
    path: Option<&Path>,
    from_env: bool,
    unusable: bool,
    screening: &FetchCredentials,
) -> Diagnostic {
    let name = metadata(screening, name);
    let env = metadata(screening, env);
    let store = path.map_or_else(
        || SECRETS_FILE.to_owned(),
        |path| metadata(screening, &path.to_string_lossy()).to_owned(),
    );
    let (reason, help) = if from_env {
        (
            format!("is unusable in `{env}`"),
            format!("Set `{env}` to a usable value, or unset it to use the user store if available."),
        )
    } else if cfg!(unix) && path.is_some() {
        let reason = if unusable {
            format!("is unusable in `{store}`")
        } else {
            format!("isn't set in `{env}` or `{store}`")
        };
        (
            reason,
            format!("Set the environment variable `{env}`, or set `{name} = \"…\"` under `[secrets]` in `{store}`."),
        )
    } else {
        (
            format!("isn't set in `{env}`"),
            format!(
                "Set the environment variable `{env}`. The user secret store can't be read on this platform or without a user config directory."
            ),
        )
    };
    Diagnostic::new(Code::SecretMissing, Span::default(), format!("`{name}` isn't set."))
        .with_note(format!("{binding}: secret `{name}` {reason}."))
        .with_help(help)
}

#[cfg(unix)]
fn store(path: Option<&Path>, root: &Path) -> Result<BTreeMap<String, String>, Diagnostic> {
    let Some(path) = path else {
        return Ok(BTreeMap::new());
    };
    let shown = path.display().to_string();
    let invalid = || {
        Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            "The user secret store should contain only a `[secrets]` table mapping secret names to strings.",
        )
        .with_file(&shown)
    };
    let unreadable = || {
        Diagnostic::new(
            Code::FileError,
            Span::default(),
            "I couldn't read the user secret store. Check its ownership, permissions, location and size.",
        )
        .with_file(&shown)
    };
    let open = || -> io::Result<std::fs::File> {
        crate::user_store::outside_project(path, root)?;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("missing secret directory"))?;
        let dir = crate::user_store::directory(dir, false)?;
        crate::user_store::open_regular(&dir, SECRETS_FILE, rustix::fs::OFlags::RDONLY, 0o066)
    };
    let file = match open() {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(_) => return Err(unreadable()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(unreadable());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let mut table: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
    let Some(toml::Value::Table(entries)) = table.remove("secrets") else {
        return Err(invalid());
    };
    if entries.len() > MAX_STORE_ENTRIES {
        return Err(unreadable());
    }
    if !table.is_empty() {
        return Err(invalid());
    }
    entries
        .into_iter()
        .map(|(name, value)| match value {
            toml::Value::String(value) if FetchAuthBinding::valid_name(&name) => Ok((name, value)),
            _ => Err(invalid()),
        })
        .collect()
}

#[cfg(not(unix))]
fn store(_path: Option<&Path>, _root: &Path) -> Result<BTreeMap<String, String>, Diagnostic> {
    Ok(BTreeMap::new())
}

#[cfg(test)]
mod tests {
    use super::{resolve, usable};
    use std::{cell::Cell, path::Path};
    use velme_runtime::{FetchCredentials, ProjectConfig};

    #[test]
    fn a_shared_name_is_read_once_and_the_snapshot_debug_is_redacted() {
        let project = ProjectConfig::parse(
            r#"[effects]
fetch = ["a.example", "b.example"]
[effects.fetch_auth]
"a.example" = { secret = "shared", as = "header:X-Key" }
"b.example" = { secret = "shared", as = "bearer" }
"#,
            "velme.toml",
        )
        .expect("config");
        let calls = Cell::new(0);
        let snapshot = resolve(&project.fetch_auth, Path::new("."), None, |key| {
            assert_eq!(key, "VELME_SECRET_SHARED");
            calls.set(calls.get() + 1);
            Some(if calls.get() == 1 { "credential-fixture" } else { "" }.into())
        })
        .expect("secret snapshot");
        assert_eq!(calls.get(), 1);
        assert_eq!(format!("{snapshot:?}"), "Some(FetchCredentials([redacted]))");
    }

    #[test]
    fn secret_values_use_visible_ascii_and_only_bearer_requires_b64token() {
        assert!(usable("!", false));
        assert!(usable(&"!".repeat(4096), false));
        for value in ["", "a b", "a\n", "a\x7f", "café", &"a".repeat(4097)] {
            assert!(!usable(value, false), "{value:?}");
        }
        assert!(usable("a0-._~+/==", true));
        for value in ["==", "a=b", "a:b", "!"] {
            assert!(!usable(value, true), "{value:?}");
        }
    }

    #[test]
    fn send_uses_one_snapshot_across_fetch_and_all_destinations() {
        let project = ProjectConfig::parse(
            r#"[effects]
fetch = ["a.example"]
[effects.fetch_auth]
"a.example" = { secret = "shared", as = "header:X-Key" }
[effects.send]
events = { origin = "https://a.example", path = "/events", secret = "shared", as = "bearer" }
updates = { origin = "https://a.example", path = "/updates", secret = "shared", as = "header:X-Key" }
unused = { origin = "https://a.example", path = "/unused", secret = "second", as = "header:X-Key" }
"#,
            "velme.toml",
        )
        .expect("config");
        let calls = Cell::new(0);
        let snapshot = super::outbound_snapshot(&project, true, Path::new("."), None, |key| {
            calls.set(calls.get() + 1);
            Some(
                match key {
                    "VELME_SECRET_SHARED" => "shared-token",
                    "VELME_SECRET_SECOND" => "second-token",
                    _ => panic!("unexpected lookup: {key}"),
                }
                .into(),
            )
        })
        .expect("one value per name");
        assert_eq!(calls.get(), 2);
        assert!(snapshot.fetch.is_some());
        assert_eq!(snapshot.send.len(), 3);
        assert_eq!(snapshot.send.get("unused").map(String::as_str), Some("second-token"));
    }

    #[test]
    fn send_checks_both_placements_of_a_shared_name_without_loading_unrelated_fetch_bindings() {
        let project = ProjectConfig::parse(
            r#"[effects]
fetch = ["a.example", "b.example"]
[effects.fetch_auth]
"a.example" = { secret = "shared", as = "bearer" }
"b.example" = { secret = "unrelated", as = "bearer" }
[effects.send]
events = { origin = "https://a.example", path = "/events", secret = "shared", as = "header:X-Key" }
"#,
            "velme.toml",
        )
        .expect("config");
        let calls = Cell::new(0);
        let resolve = |value: &str| {
            super::outbound_snapshot(&project, false, Path::new("."), None, |name| {
                assert_eq!(name, "VELME_SECRET_SHARED");
                calls.set(calls.get() + 1);
                Some(value.into())
            })
        };
        let approved = resolve("shared-token").expect("valid for both placements");
        assert!(approved.fetch.is_none());
        assert_eq!(approved.send.get("events").map(String::as_str), Some("shared-token"));
        let Err(error) = resolve("not!a!bearer") else {
            panic!("a shared value must also satisfy the fetch placement");
        };
        assert_eq!(error.diagnostic.code, super::Code::SecretMissing);
        assert_eq!(calls.get(), 2);
    }

    /// The masks of a fetch-only run and of one that can also send, both stopped by a secret set to `value`.
    fn masks_of_rejected(value: &str) -> [FetchCredentials; 2] {
        let project = ProjectConfig::parse(
            r#"[effects]
fetch = ["a.example"]
[effects.fetch_auth]
"a.example" = { secret = "shared", as = "header:X-Key" }
[effects.send]
events = { origin = "https://b.example", path = "/events", secret = "shared", as = "header:X-Key" }
"#,
            "velme.toml",
        )
        .expect("config");
        let root = Path::new(".");
        let fetch = resolve(&project.fetch_auth, root, None, |_| Some(value.into())).err();
        let send = super::outbound_snapshot(&project, true, root, None, |_| Some(value.into())).err();
        [fetch, send].map(|stopped| {
            let stopped = stopped.expect("a rejected value");
            assert_eq!(stopped.diagnostic.code, super::Code::SecretMissing);
            stopped.mask
        })
    }

    #[test]
    fn p12_gate_review_1_a_value_rejected_for_whitespace_around_it_is_masked_without_it_too() {
        for value in [
            "kept-4711\n",
            "kept-4711\r",
            "kept-4711\r\n",
            " kept-4711",
            "\tkept-4711 ",
            "\u{a0}kept-4711\u{a0}",
        ] {
            for mask in masks_of_rejected(value) {
                assert_eq!(mask.redact("a/kept-4711."), "a/«shared».", "{value:?}");
                assert_eq!(mask.redact(&format!("a{value}.")), "a«shared».", "{value:?}");
                assert!(mask.contains_in("kept-4711"), "{value:?}");
            }
        }
        // Whitespace inside a value is part of it.
        for value in ["kept 4711", "kept\n4711"] {
            for mask in masks_of_rejected(value) {
                assert_eq!(mask.redact(value), "«shared»");
                assert_eq!(mask.redact("kept, 4711"), "kept, 4711");
            }
        }
    }

    #[test]
    fn p12_gate_review_2_a_blank_value_masks_nothing() {
        for value in ["", " ", "\t", "\n", "\r\n", "  ", "\u{a0}"] {
            for mask in masks_of_rejected(value) {
                let text = format!("a b{value}\tc\r\n");
                assert_eq!(mask.redact(&text), text, "{value:?}");
                assert!(!mask.contains_in(&text), "{value:?}");
            }
        }
    }
}
