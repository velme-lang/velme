//! Approval of a project's resolved effects (R-CLI-31).

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use velme_runtime::{EffectConfig, FetchAuthBinding, FetchAuthPlacement, ProjectConfig};

pub fn consent(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[derive(serde::Serialize)]
struct ApprovalDocument<'a> {
    #[serde(flatten)]
    effects: &'a EffectConfig,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    fetch_auth: &'a BTreeMap<String, FetchAuthBinding>,
}

/// Hash canonical JSON with lexically sorted object keys, omitting an empty binding map (D-266);
/// all limits and options include defaults, sizes are bytes, times milliseconds, and arrays retain their order.
/// Recording settings and the project root are excluded. Hash the UTF-8 JSON bytes using BLAKE3 derive-key context `velme 2026 effect approval v1`.
/// Bump the context when a release widens what an unchanged value reaches.
fn hash(config: &ProjectConfig) -> io::Result<String> {
    let document = ApprovalDocument {
        effects: &config.effects,
        fetch_auth: &config.fetch_auth,
    };
    let json = velme_ir::to_canonical_string(&document).map_err(io::Error::other)?;
    Ok({
        let mut hasher = blake3::Hasher::new_derive_key("velme 2026 effect approval v1");
        hasher.update(json.as_bytes());
        hasher.finalize().to_hex().to_string()
    })
}

#[cfg(unix)]
fn trusted(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("untrusted approval path: {}", path.display()),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn trusted(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn root_key(root: &Path) -> io::Result<&str> {
    root.to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "project root is not UTF-8"))
}

fn read(path: &Path) -> io::Result<BTreeMap<String, String>> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing approval directory"))?;
    match trusted(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        other => other?,
    }
    match trusted(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        other => other?,
    }
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

pub fn approved(path: &Path, root: &Path, config: &ProjectConfig) -> io::Result<bool> {
    Ok(read(path)?.get(root_key(root)?) == Some(&hash(config)?))
}

pub fn save(path: &Path, root: &Path, config: &ProjectConfig) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing approval directory"))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    trusted(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Keep the lock file so concurrent writers always lock the same inode. A stale
    // temporary file from a crashed writer can be removed once this lock is held.
    let lock = options.open(dir.join(".approvals.lock"))?;
    lock.lock()?;
    let mut entries = read(path)?;
    entries.insert(root_key(root)?.to_owned(), hash(config)?);
    let data = toml::to_string(&entries).map_err(io::Error::other)?;
    let temp = dir.join(".approvals.tmp");
    match std::fs::remove_file(&temp) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    options.create_new(true).truncate(false);
    let mut file = options.open(&temp)?;
    let result = (|| {
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

pub fn display(project: &ProjectConfig, root: &Path) -> String {
    let config = &project.effects;
    let mut result = format!("clock: {}\nrandom: {}\n", config.clock, config.random);
    for (name, values) in [
        ("read", &config.read),
        ("write", &config.write),
        ("fetch", &config.fetch),
    ] {
        for value in values {
            let detail = if value.starts_with("*.") {
                " (wildcard: all subdomains, excluding the base host)"
            } else if !velme_runtime::project_relative_grant(value)
                && !Path::new(value).starts_with(root)
                && name != "fetch"
            {
                " (outside project)"
            } else {
                ""
            };
            result.push_str(&format!("{name}: {value}{detail}\n"));
        }
    }
    for binding in project.fetch_auth.values() {
        let field = match &binding.placement {
            FetchAuthPlacement::Bearer => "bearer token".into(),
            FetchAuthPlacement::Header(name) => format!("header `{name}`"),
            FetchAuthPlacement::Query(name) => format!("query parameter `{name}`"),
        };
        let authority = format!("{}:{}", binding.host, binding.port);
        result.push_str(&format!(
            "sends secret `{}` to `https://{authority}` as {field}",
            binding.secret
        ));
        if binding.cleartext_fixture {
            result.push_str(&format!(" (also permits cleartext fixture `http://{authority}`)"));
        }
        result.push('\n');
    }
    let defaults = EffectConfig::default();
    for (key, value) in &config.limits {
        if defaults.limits.get(key) != Some(value) {
            let units: &[(u64, &str)] = if key.ends_with("_bytes") {
                &[(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB"), (1, "B")]
            } else if key == "fetch_timeout" || key == "fetch_max_wait" {
                &[(60_000, "min"), (1000, "s"), (1, "ms")]
            } else {
                &[(1, "")]
            };
            let (scale, unit) = units
                .iter()
                .find(|(scale, _)| value % scale == 0)
                .copied()
                .unwrap_or((1, ""));
            result.push_str(&format!(
                "{key}: {}{}{}\n",
                value / scale,
                if unit.is_empty() { "" } else { " " },
                unit
            ));
        }
    }
    for (key, value) in &config.options {
        if defaults.options.get(key) != Some(value) {
            result.push_str(&format!("{key}: {value}\n"));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{consent, hash};

    #[cfg(unix)]
    #[test]
    fn p4l_arch_f10_non_utf8_root_key_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff]));
        assert!(super::root_key(&path).is_err());
    }

    #[test]
    fn p4l_arch_f5_hash_uses_versioned_derive_key() {
        let config = velme_runtime::ProjectConfig::default();
        let json = velme_ir::to_canonical_string(&config.effects).expect("json");
        let expected = blake3::derive_key("velme 2026 effect approval v1", json.as_bytes());
        assert_eq!(
            hash(&config).expect("hash"),
            blake3::Hash::from(expected).to_hex().to_string()
        );
        assert_ne!(
            hash(&config).expect("hash"),
            blake3::hash(json.as_bytes()).to_hex().to_string()
        );
    }

    #[test]
    fn fetch_auth_hash_goldens() {
        use velme_runtime::ProjectConfig;

        let grants = "[effects]\nfetch = [\"rates.example\", \"localhost:8080\"]\n";
        let bindings = r#"[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "header:X-API-Key" }
"localhost:8080" = { secret = "shared", as = "query:Access_Key" }
"#;
        let reordered_bindings = r#"[effects.fetch_auth]
"localhost:8080" = { as = "query:Access_Key", secret = "shared" }
"rates.example" = { as = "header:X-API-Key", secret = "rates" }
"#;
        let reordered_grants = "[effects]\nfetch = [\"localhost:8080\", \"rates.example\"]\n";
        let absent = ProjectConfig::parse(grants, "velme.toml").expect("legacy config");
        let legacy_json = velme_ir::to_canonical_string(&absent.effects).expect("legacy JSON");
        let original = blake3::derive_key("velme 2026 effect approval v1", legacy_json.as_bytes());
        let digest = |grants: &str, bindings: &str| {
            let config = ProjectConfig::parse(&format!("{grants}{bindings}"), "velme.toml").expect("config");
            hash(&config).expect("hash")
        };
        let empty = digest(grants, "[effects.fetch_auth]\n");
        assert_eq!(empty, blake3::Hash::from(original).to_hex().as_str());
        let canonical = digest(grants, bindings);
        let header_case = digest(grants, &bindings.replace("X-API-Key", "x-api-key"));
        assert_eq!(header_case, canonical);
        let table_order = digest(grants, reordered_bindings);
        assert_eq!(table_order, canonical);
        let query_case = digest(grants, &bindings.replace("Access_Key", "access_key"));
        let grant_order = digest(reordered_grants, bindings);
        let changed = digest(grants, &bindings.replace("shared", "alternate"));
        let record_policy = digest(grants, &format!("{bindings}[effects.record]\nfetch = \"full\""));
        assert_eq!(record_policy, canonical);
        for different in [&empty, &query_case, &grant_order, &changed] {
            assert_ne!(different, &canonical);
        }

        let mut legacy: serde_json::Value = serde_json::from_str(&legacy_json).expect("legacy document");
        legacy["fetch_auth"] = serde_json::json!({
            "localhost:8080": {"as": "query:Access_Key", "secret": "shared"},
            "rates.example": {"as": "header:x-api-key", "secret": "rates"},
        });
        let bound_json = velme_ir::to_canonical_string(&legacy).expect("bound JSON");
        let expected = blake3::derive_key("velme 2026 effect approval v1", bound_json.as_bytes());
        assert_eq!(canonical, blake3::Hash::from(expected).to_hex().as_str());
        insta::assert_snapshot!(format!(
            "absent: {}\nempty: {empty}\nbound: {canonical}\nheader case: {header_case}\nquery case: {query_case}\n\
             table order: {table_order}\ngrant order: {grant_order}\nchanged binding: {changed}\nrecord policy: {record_policy}",
            hash(&absent).expect("legacy hash")
        ));
    }

    #[test]
    fn ac_cli_43_terminal_consent_requires_yes() {
        for answer in ["y", "Y\n", " yes "] {
            assert!(consent(answer));
        }
        for answer in ["", "\n", "n", "no", "yes please"] {
            assert!(!consent(answer));
        }
    }
}
