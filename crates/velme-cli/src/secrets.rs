//! Resolve a live run's credentials before entering a goal (R-SEC-20, R-RUN-41).

use std::collections::{BTreeMap, btree_map::Entry};
use std::ffi::OsString;
#[cfg(unix)]
use std::io::{self, Read as _};
use std::path::Path;

use velme_diagnostics::{Code, Diagnostic, Span};
use velme_runtime::{FetchAuthBinding, FetchAuthPlacement, FetchCredentials, SECRETS_FILE};

const ENV_PREFIX: &str = "VELME_SECRET_";
#[cfg(unix)]
const MAX_STORE_BYTES: u64 = 512 * 1024;
#[cfg(unix)]
const MAX_STORE_ENTRIES: usize = 256;

pub fn snapshot(
    bindings: &BTreeMap<String, FetchAuthBinding>,
    root: &Path,
    config_file: Option<&Path>,
) -> Result<Option<FetchCredentials>, Diagnostic> {
    resolve(bindings, root, config_file, |name| std::env::var_os(name))
}

fn resolve(
    bindings: &BTreeMap<String, FetchAuthBinding>,
    root: &Path,
    config_file: Option<&Path>,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<FetchCredentials>, Diagnostic> {
    if bindings.is_empty() {
        return Ok(None);
    }
    let path = config_file.map(|path| path.with_file_name(SECRETS_FILE));
    let mut loaded = None;
    let mut resolved = BTreeMap::new();
    let mut values = BTreeMap::new();
    for (grant, binding) in bindings {
        let name = binding.secret();
        let env = format!("{ENV_PREFIX}{}", name.to_ascii_uppercase());
        let (value, from_env) = match resolved.entry(name) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let source = match environment(&env) {
                    Some(value) => (Some(value.into_string().unwrap_or_default()), true),
                    None => {
                        if loaded.is_none() {
                            loaded = Some(store(path.as_deref(), root)?);
                        }
                        (loaded.as_ref().and_then(|store| store.get(name)).cloned(), false)
                    }
                };
                entry.insert(source)
            }
        };
        if let Some(value) = value.as_deref().filter(|value| usable(value, binding.placement())) {
            if let Entry::Vacant(entry) = values.entry(name.to_owned()) {
                entry.insert(value.to_owned());
            }
        } else {
            return Err(unavailable(
                grant,
                name,
                &env,
                path.as_deref(),
                *from_env,
                value.is_some(),
            ));
        }
    }
    Ok(Some(FetchCredentials::new(bindings.clone(), values)))
}

fn usable(value: &str, placement: &FetchAuthPlacement) -> bool {
    if !(1..=4096).contains(&value.len()) || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return false;
    }
    if *placement == FetchAuthPlacement::Bearer {
        let token = value.trim_end_matches('=');
        return !token.is_empty()
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte));
    }
    true
}

fn unavailable(grant: &str, name: &str, env: &str, path: Option<&Path>, from_env: bool, unusable: bool) -> Diagnostic {
    let store = path.map_or_else(|| SECRETS_FILE.to_owned(), |path| path.display().to_string());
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
        .with_note(format!("Fetch binding `{grant}`: secret `{name}` {reason}."))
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
    use super::{FetchAuthPlacement, resolve, usable};
    use std::{cell::Cell, path::Path};
    use velme_runtime::ProjectConfig;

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
        let header = FetchAuthPlacement::Header("x-key".into());
        let bearer = FetchAuthPlacement::Bearer;
        assert!(usable("!", &header));
        assert!(usable(&"!".repeat(4096), &header));
        for value in ["", "a b", "a\n", "a\x7f", "café", &"a".repeat(4097)] {
            assert!(!usable(value, &header), "{value:?}");
        }
        assert!(usable("a0-._~+/==", &bearer));
        for value in ["==", "a=b", "a:b", "!"] {
            assert!(!usable(value, &bearer), "{value:?}");
        }
    }
}
