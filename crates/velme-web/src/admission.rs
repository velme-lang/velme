//! Immutable authority presented before a Run or Preview gesture (R-RUN-44).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use velme_builtins::Value;
use velme_builtins::execution::HostBudget;
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::Node;
use velme_runtime_core::fetch::{
    credential_grant_matches, grant_refusal, granted_authority, public_fetch_host, request_host, request_uri,
    selects_metadata_host,
};
use velme_runtime_core::send::{Destination, Param, SendConfig};

use crate::browser_effects::{BrowserEffects, ProjectEffects};
use crate::project::{MAX_MESSAGE_BYTES, SECTION_BYTES, spend};
use crate::virtual_files::{MAX_FILE_BYTES, MAX_FILES, Roots};
use crate::{Handle, HandlePurpose, HostTag, Loaded, RunOptions};

/// A host allowlist of project grants. Omitted capabilities are disabled.
#[derive(Default, Clone, Copy)]
pub struct Scope<'a> {
    /// Fetch grant names as written in the project.
    pub fetch: &'a [&'a str],
    /// Outbound destination labels.
    pub send: &'a [&'a str],
    /// Granted virtual read directories.
    pub read: &'a [&'a str],
    /// Granted virtual write directories.
    pub write: &'a [&'a str],
    /// Fixed clock reading, in Unix milliseconds.
    pub now_ms: Option<u64>,
    /// Fixed run seed.
    pub seed: Option<u64>,
    /// Optional tighter effect limits, in bytes, counts or milliseconds.
    pub limits: &'a [(&'a str, u64)],
    /// Native approvals have no authority in the browser. A supplied import is rejected.
    pub native_approvals: Option<&'a [u8]>,
}

impl std::fmt::Debug for Scope<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scope").finish_non_exhaustive()
    }
}

impl Scope<'_> {
    pub(super) fn measure(&self, frame: usize) -> Result<usize, HostTag> {
        let mut left = MAX_MESSAGE_BYTES;
        spend(&mut left, frame + 6 * SECTION_BYTES + 2 * size_of::<u64>())?;
        for name in self.fetch.iter().chain(self.send).chain(self.read).chain(self.write) {
            spend(&mut left, SECTION_BYTES + name.len())?;
        }
        for (key, _) in self.limits {
            spend(&mut left, SECTION_BYTES + key.len() + size_of::<u64>())?;
        }
        spend(&mut left, self.native_approvals.map_or(0, <[u8]>::len))?;
        Ok(MAX_MESSAGE_BYTES - left)
    }
}

/// One single-use evaluation. The locked handle identifies the root, revision, Worker and lock.
pub struct Snapshot {
    pub(super) handle: Handle,
    pub(super) goal: String,
    pub(super) purpose: HandlePurpose,
    pub(super) generation: u64,
    pub(super) payload: Arc<Mutex<Option<Evaluation>>>,
}

pub(super) struct Evaluation {
    pub(super) inputs: Vec<Value>,
    pub(super) flags: RunOptions,
    pub(super) host: Arc<HostBudget>,
    pub(super) browser: Arc<BrowserEffects>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("purpose", &self.purpose)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Snapshot {
    /// Name of the locked root.
    pub fn goal(&self) -> &str {
        &self.goal
    }
    /// The accepted virtual file generation.
    pub fn file_generation(&self) -> u64 {
        self.generation
    }
    /// Whether acceptance runs or previews the root.
    pub fn purpose(&self) -> HandlePurpose {
        self.purpose
    }
    /// The grants for this inspection, while it is still current on the Worker.
    pub fn display(&self) -> Option<EffectiveScope> {
        let payload = self.payload.lock().ok()?;
        Some(EffectiveScope(Arc::clone(&payload.as_ref()?.browser.project)))
    }

    pub(super) fn take(self) -> Result<Evaluation, HostTag> {
        self.payload
            .lock()
            .map_err(|_| HostTag::MalformedProtocol)?
            .take()
            .ok_or(HostTag::StaleHandle)
    }
}

/// Effective grants and limits for display before acceptance.
pub struct EffectiveScope(Arc<ProjectEffects>);

/// Screened, public fields of one granted outbound route.
#[derive(Debug, serde::Serialize)]
pub struct PublicRoute<'a> {
    /// Destination label used by the goal.
    pub label: &'a str,
    /// Public origin without credentials.
    pub origin: &'a str,
    /// Path before parameter substitution.
    pub template: &'a str,
    /// Parameter names and types in the template.
    pub params: &'a BTreeMap<String, Param>,
    /// Permitted HTTP methods.
    pub methods: &'a BTreeSet<velme_builtins::send::Method>,
}

impl EffectiveScope {
    /// Effective fetch grants.
    pub fn fetch(&self) -> &[String] {
        &self.0.config.fetch
    }
    /// Effective outbound labels and public route templates.
    pub fn send(&self) -> impl ExactSizeIterator<Item = PublicRoute<'_>> {
        self.0.send.destinations.iter().map(|(label, route)| PublicRoute {
            label,
            origin: route.origin(),
            template: route.path(),
            params: route.params(),
            methods: route.methods(),
        })
    }
    /// Effective virtual read roots.
    pub fn read(&self) -> impl Iterator<Item = &str> {
        self.0.read.iter()
    }
    /// Effective virtual write roots.
    pub fn write(&self) -> impl Iterator<Item = &str> {
        self.0.write.iter()
    }
    /// Effective effect limits.
    pub fn limits(&self) -> &BTreeMap<String, u64> {
        &self.0.config.limits
    }
    /// Fixed clock reading when granted.
    pub fn now_ms(&self) -> Option<u64> {
        self.0.now_ms
    }
    /// Fixed run seed when granted.
    pub fn seed(&self) -> Option<u64> {
        self.0.seed
    }
}

impl ProjectEffects {
    pub(super) fn restrict(&mut self, declared: &BTreeSet<&str>, scope: Scope<'_>) {
        let config = &mut self.config;
        config
            .fetch
            .retain(|s| declared.contains("fetch") && scope.fetch.contains(&s.as_str()));
        config.fetch.sort();
        config.fetch.dedup();
        config
            .read
            .retain(|s| declared.contains("read") && scope.read.contains(&s.as_str()));
        config
            .write
            .retain(|s| declared.contains("write") && scope.write.contains(&s.as_str()));
        self.read = Roots::new(&config.read);
        self.write = Roots::new(&config.write);
        self.send
            .destinations
            .retain(|label, _| declared.contains("send") && scope.send.contains(&label.as_str()));
        self.now_ms = scope.now_ms.filter(|_| config.clock && declared.contains("clock"));
        self.seed = scope.seed.filter(|_| config.random && declared.contains("random"));
        config.limits.append(&mut self.send.limits);
        let ceilings = [
            ("write_max_files", MAX_FILES as u64),
            ("write_max_bytes", MAX_FILE_BYTES as u64),
            ("read_max_bytes", MAX_FILE_BYTES as u64),
            ("fetch_max_bytes", crate::browser_effects::FIXTURE_BYTES as u64),
        ];
        for &(key, value) in ceilings.iter().chain(scope.limits) {
            if let Some(limit) = config.limits.get_mut(key) {
                *limit = value.min(*limit);
            }
        }
    }

    // Walk validated bodies once per reachable goal, including conditional bindings.
    pub(super) fn screen(&self, loaded: &Loaded) -> Result<(), Diagnostic> {
        let mut checked_fetch = false;
        let mut checked_send = false;
        let mut pending = vec![loaded.goal];
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            // Visit on pop so a later occurrence cannot displace the first invocation.
            if !seen.insert(id.0) {
                continue;
            }
            let Some(goal) = loaded.program.goals.get(id.0) else {
                continue;
            };
            pending.extend(goal.bindings.iter().rev().map(|binding| binding.callee));
            let Some(artifact) = loaded.registry.get(id) else {
                continue;
            };
            let mut routes = BTreeSet::new();
            velme_ir::mutate::walk_body(&artifact.ir.goal().body, |node, _| {
                if let Node::Effect { op, args } = node {
                    let literal = match args.first() {
                        Some(Node::Literal { value, .. }) => value.json().as_str(),
                        _ => None,
                    };
                    if velme_builtins::send::is_operation(op) {
                        routes.insert(("send", literal));
                    } else if matches!(op.as_str(), "fetch" | "fetch_text") {
                        routes.insert(("fetch", literal));
                    }
                }
                Ok(())
            })?;
            for (kind, literal) in routes {
                let refuse = |target: &str, reason: &str| {
                    Diagnostic::new(
                        Code::EffectOutOfScope,
                        goal.span,
                        format!("Cannot use {kind} route `{target}`: {reason}."),
                    )
                };
                if kind == "send" {
                    if let Some(label) = literal {
                        // An excluded project route may be in an untaken arm. Only selection refuses it.
                        if self.send.destinations.contains_key(label)
                            || !loaded
                                .effects
                                .as_ref()
                                .is_some_and(|project| project.send.destinations.contains_key(label))
                        {
                            screen_send(&self.send, label).map_err(|reason| refuse(label, reason))?;
                        }
                    } else if !checked_send {
                        checked_send = true;
                        for label in self.send.destinations.keys() {
                            screen_send(&self.send, label).map_err(|reason| refuse(label, reason))?;
                        }
                    }
                } else if let Some(url) = literal {
                    let uri = request_uri(url).map_err(|reason| refuse("URL", reason))?;
                    let host = request_host(&uri).ok_or_else(|| refuse("URL", "the URL has no host"))?;
                    if granted_authority(&self.config.fetch, &uri, host) {
                        self.screen_fetch(url).map_err(|reason| refuse("URL", reason))?;
                    }
                } else if !checked_fetch {
                    checked_fetch = true;
                    for grant in &self.config.fetch {
                        self.screen_fetch_grant(grant).map_err(|reason| refuse(grant, reason))?;
                    }
                }
            }
        }
        // Literal calls need not refer to every grant. Screen the remaining display authority
        // after selectable routes, preserving the first refusal in invocation order.
        if let Some(root) = loaded.program.goals.get(loaded.goal.0) {
            let refuse = |kind: &str, target: &str, reason: &str| {
                Diagnostic::new(
                    Code::EffectOutOfScope,
                    root.span,
                    format!("Cannot use {kind} route `{target}`: {reason}."),
                )
            };
            if !checked_fetch {
                for grant in &self.config.fetch {
                    self.screen_fetch_grant(grant)
                        .map_err(|reason| refuse("fetch", grant, reason))?;
                }
            }
            if !checked_send {
                for label in self.send.destinations.keys() {
                    screen_send(&self.send, label).map_err(|reason| refuse("send", label, reason))?;
                }
            }
        }
        Ok(())
    }

    fn screen_fetch_grant(&self, grant: &String) -> Result<(), &'static str> {
        if selects_metadata_host(grant) {
            return Err("the host is refused by the browser floor");
        }
        let host = grant.replacen("*.", "route.", 1);
        self.screen_fetch(&format!("https://{host}/"))?;
        // A broad grant can also select a bound subdomain or an explicit port.
        for binding in &self.bound_fetch {
            let uri = request_uri(&format!("https://{binding}/"))?;
            if let Some(host) = request_host(&uri)
                && granted_authority(std::slice::from_ref(grant), &uri, host)
                && credential_grant_matches(binding, &uri)
            {
                return Err("credential-bound fetch is unavailable in the browser");
            }
        }
        Ok(())
    }

    pub(super) fn screen_fetch(&self, url: &str) -> Result<(), &'static str> {
        let uri = request_uri(url)?;
        let host = request_host(&uri).ok_or("the URL has no host")?;
        let scheme = uri.scheme_str().ok_or("the URL has no scheme")?;
        if let Some(reason) = grant_refusal(&self.config.fetch, &uri, scheme, host) {
            return Err(reason);
        }
        if !public_fetch_host(&uri) {
            return Err("the host is refused by the browser floor");
        }
        if self.bound_fetch.iter().any(|key| credential_grant_matches(key, &uri)) {
            return Err("credential-bound fetch is unavailable in the browser");
        }
        Ok(())
    }
}

pub(super) fn screen_send<'a>(send: &'a SendConfig, label: &str) -> Result<&'a Destination, &'static str> {
    let dest = send.destinations.get(label).ok_or("the label is not granted")?;
    if dest.binding().is_some() {
        return Err("credential-bound send is unavailable in the browser");
    }
    if !public_fetch_host(&request_uri(dest.origin())?) {
        return Err("the host is refused by the browser floor");
    }
    Ok(dest)
}
