//! Approval of a project's resolved effects (R-CLI-31).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, Read as _, Write as _};
use std::path::Path;

use velme_builtins::send::Method;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_runtime::send::Placement;
use velme_runtime::{
    APPROVALS_LOCK, APPROVALS_TEMP, ApprovalDocument, EffectConfig, FetchAuthBinding, FetchAuthPlacement, ProjectConfig,
};

use crate::user_store;
#[cfg(unix)]
use velme_runtime::APPROVALS_FILE;

pub fn consent(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

const LEGACY_CONTEXT: &str = "velme 2026 effect approval v1";
const SEND_CONTEXT: &str = "velme 2026 send approval v1";
const SEND_ENTRY_V1: &str = "send/1:";
const PIN_CONTEXT: &[u8] = b"velme 2026 private send route pin v1\0";

pub type Unattended = BTreeSet<(String, Method)>;

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct Store {
    #[serde(skip_serializing_if = "Option::is_none")]
    send_pin_key: Option<String>,
    #[serde(flatten)]
    projects: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SendEntry {
    hash: String,
    #[serde(deserialize_with = "decode_pairs")]
    unattended: Unattended,
    #[serde(default)]
    pins: BTreeMap<String, String>,
}

pub struct ApprovedSend {
    entry: SendEntry,
    key: Option<ring::hmac::Key>,
    root: String,
    project: ProjectConfig,
}

pub enum SavedApproval {
    Legacy,
    Send(Box<ApprovedSend>),
}

fn wire_pairs(unattended: &Unattended) -> Vec<(&str, &str)> {
    let mut pairs: Vec<_> = unattended
        .iter()
        .map(|(label, method)| (label.as_str(), method.as_str()))
        .collect();
    pairs.sort_unstable();
    pairs
}

/// Canonical JSON excludes record policy and private values. Legacy grants retain their exact bytes (D-266).
fn document(config: &ProjectConfig, unattended: &Unattended) -> io::Result<String> {
    let grant = ApprovalDocument::resolved(config);
    if config.send.destinations.is_empty() {
        return velme_ir::to_canonical_string(&grant).map_err(io::Error::other);
    }

    #[derive(serde::Serialize)]
    struct SendApproval<'a> {
        grant: ApprovalDocument<'a>,
        unattended: Vec<(&'a str, &'a str)>,
    }

    let unattended = wire_pairs(unattended);
    velme_ir::to_canonical_string(&SendApproval { grant, unattended }).map_err(io::Error::other)
}

fn encode_send(hash: &str, unattended: &Unattended, pins: &BTreeMap<String, String>) -> io::Result<String> {
    let payload = serde_json::json!({ "hash": hash, "unattended": wire_pairs(unattended), "pins": pins });
    let json = velme_ir::to_canonical_string(&payload).map_err(io::Error::other)?;
    Ok(format!("{SEND_ENTRY_V1}{json}"))
}

fn decode_pairs<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Unattended, D::Error> {
    use serde::{Deserialize, de::Error};

    let mut unattended = Unattended::new();
    for (label, wire_method) in Vec::<(String, String)>::deserialize(deserializer)? {
        let method = Method::parse(&wire_method).ok_or_else(|| D::Error::custom("invalid send method"))?;
        if !unattended.insert((label, method)) {
            return Err(D::Error::custom("duplicate unattended pair"));
        }
    }
    Ok(unattended)
}

fn decode_send(saved: &str) -> io::Result<Option<SendEntry>> {
    let Some(payload) = saved.strip_prefix(SEND_ENTRY_V1) else {
        return Ok(None);
    };
    serde_json::from_str(payload).map(Some).map_err(|_| invalid_store())
}

fn hash(config: &ProjectConfig, unattended: &Unattended) -> io::Result<String> {
    let json = document(config, unattended)?;
    let context = if config.send.destinations.is_empty() {
        LEGACY_CONTEXT
    } else {
        SEND_CONTEXT
    };
    Ok(blake3::Hash::from(blake3::derive_key(context, json.as_bytes()))
        .to_hex()
        .to_string())
}

fn invalid_store() -> io::Error {
    // TOML and hex parser errors can quote the pin key or a stored digest.
    io::Error::new(io::ErrorKind::InvalidData, "the approval store has invalid data")
}

fn decode_hex(text: &str) -> io::Result<blake3::Hash> {
    blake3::Hash::from_hex(text).map_err(|_| invalid_store())
}

fn key(store: &Store) -> io::Result<Option<ring::hmac::Key>> {
    store
        .send_pin_key
        .as_deref()
        .map(|encoded| {
            Ok(ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                decode_hex(encoded)?.as_bytes(),
            ))
        })
        .transpose()
}

fn pin_input(root: &str, hash: &str, label: &str, url: &str) -> Vec<u8> {
    let mut bytes = PIN_CONTEXT.to_vec();
    for field in [root, hash, label, url] {
        bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
        bytes.extend_from_slice(field.as_bytes());
    }
    bytes
}

fn pin_matches(key: &ring::hmac::Key, pin: &str, input: &[u8]) -> io::Result<bool> {
    Ok(ring::hmac::verify(key, input, decode_hex(pin)?.as_bytes()).is_ok())
}

fn root_key(root: &Path) -> io::Result<&str> {
    root.to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "project root is not UTF-8"))
}

fn store_dir<'a>(path: &'a Path, root: &Path) -> io::Result<&'a Path> {
    user_store::outside_project(path, root)?;
    #[cfg(windows)]
    user_store::reject_reparse(path)?;
    path.parent()
        .ok_or_else(|| io::Error::other("missing approval directory"))
}

fn validate_path<'a>(path: &'a Path, root: &Path, config: &ProjectConfig) -> io::Result<&'a Path> {
    let dir = store_dir(path, root)?;
    if !cfg!(unix) && (!config.fetch_auth.is_empty() || !config.send.destinations.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "approval store ownership and write access can't be verified on this platform",
        ));
    }
    Ok(dir)
}

fn read(file: io::Result<std::fs::File>) -> io::Result<Store> {
    let mut file = match file {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
        file => file?,
    };
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    parse_store(&text)
}

fn parse_store(text: &str) -> io::Result<Store> {
    toml::from_str(text).map_err(|_| {
        // TOML errors quote source lines. Keep that detail only for a flat, legacy path-to-scalar store.
        let legacy = toml::from_str::<toml::Table>(text).is_ok_and(|table| {
            table.iter().all(|(root, value)| {
                Path::new(root).is_absolute()
                    && !matches!(value, toml::Value::Array(_) | toml::Value::Table(_))
                    && !value.as_str().is_some_and(|value| value.starts_with("send/"))
            })
        });
        if legacy && let Err(error) = toml::from_str::<BTreeMap<String, String>>(text) {
            return io::Error::new(io::ErrorKind::InvalidData, error);
        }
        invalid_store()
    })
}

#[cfg(unix)]
fn open(path: &Path, dir: &Path) -> io::Result<std::fs::File> {
    let dir = user_store::directory(dir, false)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("missing approval name"))?;
    user_store::open_regular(&dir, name, rustix::fs::OFlags::RDONLY, 0o066)
}

#[cfg(not(unix))]
fn open(path: &Path, _dir: &Path) -> io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the approval store isn't a regular file",
        ));
    }
    Ok(file)
}

pub fn approved(path: &Path, root: &Path, config: &ProjectConfig) -> io::Result<Option<SavedApproval>> {
    let dir = validate_path(path, root, config)?;
    let store = read(open(path, dir))?;
    let root = root_key(root)?;
    let Some(saved) = store.projects.get(root) else {
        return Ok(None);
    };
    if config.send.destinations.is_empty() {
        return Ok((saved == &hash(config, &Unattended::new())?).then_some(SavedApproval::Legacy));
    }
    let Some(entry) = decode_send(saved)? else {
        return Ok(None);
    };
    if entry.hash != hash(config, &entry.unattended)?
        || !entry
            .unattended
            .iter()
            .all(|(label, method)| grants_pair(config, label, *method))
    {
        return Ok(None);
    }
    for (label, pin) in &entry.pins {
        if !url_labels(config).any(|route| route == label) {
            return Err(invalid_store());
        }
        decode_hex(pin)?;
    }
    let key = key(&store)?;
    Ok(Some(SavedApproval::Send(Box::new(ApprovedSend {
        entry,
        key,
        root: root.to_owned(),
        project: config.clone(),
    }))))
}

fn url_labels(config: &ProjectConfig) -> impl Iterator<Item = &String> {
    config.send.destinations.iter().filter_map(|(label, destination)| {
        destination
            .binding()
            .filter(|binding| binding.placement == Placement::Url)
            .map(|_| label)
    })
}

impl ApprovedSend {
    pub fn root(&self) -> &Path {
        Path::new(&self.root)
    }

    pub fn project(&self) -> &ProjectConfig {
        &self.project
    }

    pub fn has_pins(&self) -> bool {
        url_labels(&self.project).all(|label| self.key.is_some() && self.entry.pins.contains_key(label))
    }

    #[allow(dead_code, reason = "send consent uses the verified pair when dispatch is enabled")]
    pub fn is_unattended(&self, label: &str, method: Method) -> bool {
        self.entry
            .unattended
            .iter()
            .any(|(saved, verb)| saved == label && *verb == method)
    }

    pub fn verify_pins<'a>(&self, canonical_route: impl Fn(&str) -> Option<&'a str>) -> bool {
        url_labels(&self.project).all(|label| {
            let (Some(key), Some(pin), Some(url)) = (&self.key, self.entry.pins.get(label), canonical_route(label))
            else {
                return false;
            };
            pin_matches(key, pin, &pin_input(&self.root, &self.entry.hash, label, url)).is_ok_and(|matches| matches)
        })
    }
}

pub fn route_status(
    path: &Path,
    root: &Path,
    config: &ProjectConfig,
    routes: &BTreeMap<String, String>,
) -> io::Result<String> {
    let dir = validate_path(path, root, config)?;
    if routes.is_empty() {
        return Ok(String::new());
    }
    let store = read(open(path, dir))?;
    let root = root_key(root)?;
    let key = key(&store)?;
    let prior = store
        .projects
        .get(root)
        .map(|entry| decode_send(entry))
        .transpose()?
        .flatten();
    let mut result = String::new();
    let mut verify = false;
    for (label, url) in routes {
        let status = match prior
            .as_ref()
            .and_then(|entry| entry.pins.get(label).map(|pin| (entry, pin)))
        {
            Some((entry, pin)) => {
                let unchanged = key
                    .as_ref()
                    .map(|key| pin_matches(key, pin, &pin_input(root, &entry.hash, label, url)))
                    .transpose()?
                    .unwrap_or(false);
                if unchanged { "unchanged" } else { "changed" }
            }
            None => "new",
        };
        verify |= status != "unchanged";
        let _ = writeln!(result, "Private route {label}: {status}");
    }
    if verify {
        result.push_str("Verify new or changed private routes in your secret store before approving.\n");
    }
    Ok(result)
}

pub fn save(
    path: &Path,
    root: &Path,
    config: &ProjectConfig,
    unattended: Unattended,
    routes: &BTreeMap<String, String>,
) -> io::Result<()> {
    let dir = validate_path(path, root, config)?;
    let root = root_key(root)?;
    let hash = hash(config, &unattended)?;
    update(path, dir, |mut store| {
        let entry = if config.send.destinations.is_empty() {
            hash
        } else {
            let mut pins = BTreeMap::new();
            if !routes.is_empty() {
                let key = match key(&store)? {
                    Some(key) => key,
                    None => {
                        use ring::rand::SecureRandom as _;
                        let mut bytes = [0; 32];
                        ring::rand::SystemRandom::new()
                            .fill(&mut bytes)
                            .map_err(|_| io::Error::other("couldn't generate an approval pin key"))?;
                        store.send_pin_key = Some(blake3::Hash::from(bytes).to_hex().to_string());
                        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &bytes)
                    }
                };
                for (label, url) in routes {
                    let pin = ring::hmac::sign(&key, &pin_input(root, &hash, label, url));
                    let bytes: [u8; 32] = pin.as_ref().try_into().map_err(io::Error::other)?;
                    pins.insert(label.clone(), blake3::Hash::from(bytes).to_hex().to_string());
                }
            }
            encode_send(&hash, &unattended, &pins)?
        };
        store.projects.insert(root.to_owned(), entry);
        toml::to_string(&store).map_err(|_| invalid_store())
    })
}

pub fn revoke(path: &Path, root: &Path) -> io::Result<()> {
    let dir = store_dir(path, root)?;
    let root = root_key(root)?;
    if !read(open(path, dir))?.projects.contains_key(root) {
        return Ok(());
    }
    update(path, dir, |mut store| {
        store.projects.remove(root);
        toml::to_string(&store).map_err(|_| invalid_store())
    })
}

fn grants_pair(config: &ProjectConfig, label: &str, method: Method) -> bool {
    config
        .send
        .destinations
        .get(label)
        .is_some_and(|destination| destination.methods().contains(&method))
}

pub fn select_pairs(values: &[String], config: &ProjectConfig) -> Result<Unattended, Diagnostic> {
    let mut pairs = Unattended::new();
    let bad = |reason| Diagnostic::new(Code::InvalidInput, Span::default(), reason);
    for value in values {
        let Some((label, method)) = value
            .split_once(':')
            .and_then(|(label, method)| Some((label, Method::parse(method)?)))
        else {
            return Err(bad("--unattended needs a granted LABEL:METHOD pair."));
        };
        if !grants_pair(config, label, method) {
            return Err(bad("--unattended names a label or method without a send grant."));
        }
        if !pairs.insert((label.to_owned(), method)) {
            return Err(bad("--unattended repeats a label and method."));
        }
    }
    Ok(pairs)
}

#[cfg(unix)]
fn update(_path: &Path, parent: &Path, fill: impl FnOnce(Store) -> io::Result<String>) -> io::Result<()> {
    use rustix::fs::{AtFlags, OFlags, renameat, unlinkat};
    let dir = user_store::directory(parent, true)?;
    // Keep the lock so concurrent writers always lock the same inode.
    // Darwin can fail a concurrent O_CREAT in a just-created directory with ENOENT although the directory is live
    // (reproduced outside Velme with 8 processes); retry a bounded number of times. Other errors return at once.
    let mut attempts = 0;
    let lock = loop {
        match user_store::open_regular(&dir, APPROVALS_LOCK, OFlags::RDWR | OFlags::CREATE, 0o066) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && attempts < 16 => {
                attempts += 1;
                std::thread::yield_now();
            }
            result => break result?,
        }
    };
    lock.lock()?;
    let data = fill(read(user_store::open_regular(
        &dir,
        APPROVALS_FILE,
        OFlags::RDONLY,
        0o066,
    ))?)?;
    match unlinkat(&dir, APPROVALS_TEMP, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => (),
        Err(e) => return Err(e.into()),
    }
    let mut file = user_store::open_regular(
        &dir,
        APPROVALS_TEMP,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        0o077,
    )?;
    let result = file
        .write_all(data.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| renameat(&dir, APPROVALS_TEMP, &dir, APPROVALS_FILE).map_err(Into::into));
    if result.is_err() {
        let _ = unlinkat(&dir, APPROVALS_TEMP, AtFlags::empty());
    }
    result
}

#[cfg(not(unix))]
fn update(path: &Path, parent: &Path, fill: impl FnOnce(Store) -> io::Result<String>) -> io::Result<()> {
    std::fs::create_dir_all(parent)?;
    let lock_path = parent.join(APPROVALS_LOCK);
    #[cfg(windows)]
    user_store::reject_reparse(&lock_path)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    let data = fill(read(open(path, parent))?)?;
    let temp = parent.join(APPROVALS_TEMP);
    match std::fs::remove_file(&temp) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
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
    for (grant, binding) in &project.fetch_auth {
        let Some((host, port, cleartext_fixture)) = FetchAuthBinding::origin(grant) else {
            continue;
        };
        let field = match binding.placement() {
            FetchAuthPlacement::Bearer => "bearer token".into(),
            FetchAuthPlacement::Header(name) => format!("header `{name}`"),
            FetchAuthPlacement::Query(name) => format!("query parameter `{name}`"),
        };
        let authority = format!("{host}:{port}");
        result.push_str(&format!(
            "sends secret `{}` to `https://{authority}` as {field}",
            binding.secret()
        ));
        if cleartext_fixture {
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

pub fn send_display(project: &ProjectConfig, unattended: &Unattended) -> String {
    if project.send.destinations.is_empty() {
        return String::new();
    }
    let mut result = String::from("Can send data outside this computer\n");
    for (label, destination) in &project.send.destinations {
        let _ = writeln!(result, "{label}: {}{}", destination.origin(), destination.path());
        for (name, kind) in destination.params() {
            let _ = writeln!(result, "  {{{name}}}: {}", kind.as_str());
        }
        let methods = destination.methods();
        let names = methods
            .iter()
            .map(|method| method.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            result,
            "  methods: {}",
            if methods.is_empty() { "none" } else { &names }
        );
        for method in methods {
            let media = match method {
                Method::Delete => "no body",
                Method::Patch | Method::Put => "application/json",
                Method::Post => "application/json, text/plain; charset=utf-8",
            };
            let _ = writeln!(result, "  {}: {media}", method.as_str());
        }
        if let Some(binding) = destination.binding() {
            let _ = writeln!(result, "  secret `{}` as {}", binding.secret, binding.placement);
        }
    }
    for (key, resolved, default) in project.send.displayed_limits() {
        let _ = writeln!(result, "{key}: {resolved} (default {default})");
    }
    result.push_str("Immediate requests can leave before checks. Unattended pairs can send without a preview.\n");
    if unattended.is_empty() {
        result.push_str("Unattended pairs: none\n");
    }
    for (label, method) in unattended {
        let _ = writeln!(result, "Unattended pair: {label}:{}", method.as_str());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Unattended, consent};

    fn hash(config: &velme_runtime::ProjectConfig) -> std::io::Result<String> {
        super::hash(config, &Unattended::new())
    }

    #[test]
    fn ac_art_30_older_locks_keys_and_approvals_survive_and_api_units_are_checked() {
        use velme_runtime::{BuildInput, Lock, Mode, Registry, Store, build};
        use velme_synth::{ReplyFormat, Scripted, SynthOptions};
        use velme_test_support::{goal_id, program};

        // Approval bytes depend on the configured grants alone, independent of source headers.
        pre_send_approval_bytes_and_hash();
        send_approval_v1_golden_freezes_wire_order_and_resolved_grant();
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../../velme-runtime/tests/older-locks.json")).expect("old locks");
        const FILE: &str = "game.velme";
        for (case, header, effects) in [
            ("default", "", ""),
            ("03", "language: velme/0.3\n", ""),
            ("04", "language: velme/0.4\n", ""),
            ("05", "language: velme/0.5\n", ""),
            ("06", "language: velme/0.6\n", ""),
            ("send", "language: velme/0.5\n", "    effects send\n"),
        ] {
            let text = format!(
                "{header}goal Child(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - result == n

goal Parent(n: Number) -> Number:
{effects}    call:
        child = Child(n)
    plan: \"Return child.\"
    check:
        - result == n
"
            );
            let scratch = tempfile::tempdir().expect("project");
            let dir = scratch.path();
            let p = program(&text);
            let provider = Scripted::replies([
                r#"{"body":{"kind":"input","name":"n"}}"#,
                r#"{"body":{"kind":"local","name":"child"}}"#,
            ]);
            let input = BuildInput {
                mode: Mode::Build,
                program: &p,
                source: &text,
                project: dir,
                file: FILE,
                backend: Some(&provider),
                options: SynthOptions {
                    reply_format: ReplyFormat::IrJson,
                    ..Default::default()
                },
                run: Default::default(),
            };
            let _ = build(&input, &mut || {});
            let lock = Lock::read(dir).expect("read").expect("lock");
            let store = Store::new(dir);
            let parent = goal_id(&p, "Parent");
            Registry::load(&p, parent, FILE, &lock, &store).expect("fresh tree");
            if case != "06" {
                assert_eq!(
                    golden[case]["lock"],
                    std::fs::read_to_string(dir.join("velme.lock")).expect("lock bytes")
                );
                for name in ["Child", "Parent"] {
                    let entry = lock.entry(FILE, name).expect("entry");
                    let m = store.get(entry.artifact).expect("artifact").manifest;
                    assert_eq!(golden[case][name], serde_json::json!([m.contract_key, m.synthesis_key]));
                }
            } else {
                // Even if only the manifest disagrees, a valid IR body cannot rescue this stored unit.
                let entry = lock.entry(FILE, "Parent").expect("entry");
                let mut bad = store.get(entry.artifact).expect("artifact");
                bad.manifest.ir_version = "0.4".into();
                let bytes = velme_ir::to_canonical_string(&bad).expect("artifact bytes");
                let id = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
                std::fs::write(store.path(id), bytes).expect("store");
                let mut changed = lock.clone();
                changed.insert(velme_runtime::Entry {
                    artifact: id,
                    ..entry.clone()
                });
                assert!(Registry::load(&p, parent, FILE, &changed, &store).is_err());
            }
        }
    }

    #[test]
    fn pre_send_approval_bytes_and_hash() {
        use velme_runtime::ProjectConfig;

        let legacy = "[effects]\nfetch = [\"rates.example\"]\n";
        let auth = "[effects.fetch_auth]\n\"rates.example\" = { secret = \"rates\", as = \"header:X-API-Key\" }\n";
        for (name, suffix) in [("legacy", ""), ("legacy_fetch_auth", auth)] {
            let config = ProjectConfig::parse(&format!("{legacy}{suffix}"), "velme.toml").expect("config");
            let json = super::document(&config, &super::Unattended::new()).expect("canonical JSON");
            let hash = hash(&config).expect("approval hash");
            let empty = ProjectConfig::parse(&format!("{legacy}{suffix}[effects.send]\n"), "velme.toml")
                .expect("empty send table");
            assert_eq!(
                super::document(&empty, &super::Unattended::new()).expect("canonical JSON"),
                json
            );
            assert_eq!(self::hash(&empty).expect("approval hash"), hash);
            insta::assert_snapshot!(name, format!("{json}\n{hash}"));
        }
    }

    #[test]
    fn malformed_legacy_store_keeps_its_diagnostic_and_send_store_errors_redact_pins() {
        let root = std::env::current_dir().expect("absolute project path");
        let root = root.to_str().expect("UTF-8 project path");
        let legacy = format!("{root:?} = 7\n");
        let old = toml::from_str::<std::collections::BTreeMap<String, String>>(&legacy).expect_err("invalid hash");
        let Err(error) = super::parse_store(&legacy) else {
            panic!("a legacy hash must be a string");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), old.to_string());

        let send = format!(
            "send_pin_key = 'key-marker'\n[{root:?}]\nhash = 'hash'\nunattended = []\npins = {{ route = ['pin-marker'] }}\n"
        );
        let bad_pin_syntax = send.replace("['pin-marker']", "['pin-marker'");
        for text in [send.as_str(), &bad_pin_syntax, "send_pin_key = ['key-marker']"] {
            let Err(error) = super::parse_store(text) else {
                panic!("the send store is malformed");
            };
            assert_eq!(error.to_string(), super::invalid_store().to_string());
        }
        let Err(error) = super::decode_send(r#"send/1:{"pins":{"route":"pin-marker"}}"#) else {
            panic!("the send entry is missing fields");
        };
        assert_eq!(error.to_string(), super::invalid_store().to_string());
    }

    #[test]
    fn send_approval_v1_golden_freezes_wire_order_and_resolved_grant() {
        use velme_runtime::ProjectConfig;

        let text = r#"[effects.send]
updates = { origin = "https://api.example.net", path = "/v1/{sort}/{id}", params = { sort = "text", id = "uint" }, methods = ["PUT", "POST", "DELETE", "PATCH"], secret = "updates_key", as = "header:X-API-Key" }
events = { origin = "https://api.example.net", path = "/events", methods = ["POST"] }
[effects.limits]
send_timeout = "6s"
send_max_bytes = "20 KiB"
"#;
        let config = ProjectConfig::parse(text, "velme.toml").expect("grant");
        let pairs = super::select_pairs(
            &[
                "updates:PUT".into(),
                "updates:DELETE".into(),
                "events:POST".into(),
                "updates:PATCH".into(),
            ],
            &config,
        )
        .expect("pairs");
        let json = super::document(&config, &pairs).expect("approval bytes");
        let hash = super::hash(&config, &pairs).expect("send hash");
        insta::assert_snapshot!("send_v1", format!("{json}\n{hash}"));
        let reordered = text
            .replace(
                "\"PUT\", \"POST\", \"DELETE\", \"PATCH\"",
                "\"PATCH\", \"PUT\", \"POST\", \"DELETE\"",
            )
            .replace("X-API-Key", "x-api-key");
        let config = ProjectConfig::parse(&reordered, "velme.toml").expect("equivalent grant");
        assert_eq!(super::hash(&config, &pairs).expect("equivalent hash"), hash);
        assert_ne!(
            super::hash(&config, &super::Unattended::new()).expect("plain hash"),
            hash
        );
    }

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
