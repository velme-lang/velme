//! Volatile browser store. A build can read the published generation while it prepares the next one.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use velme_builtins::limits::MIB;
use velme_ir::{Fingerprint, ValidIr};

use crate::artifact::{Artifact, Manifest};
use crate::files::{MAX_PATH_BYTES, component_refusal, fold};
use crate::lock::{Lock, LockError, MAX_LOCK_BYTES};
use crate::store::{ArtifactReader, BuildStore, LoadError, PublishError, StoreError, decode, encode};

/// Terminal browser refusal when the outgoing generation exceeds its envelope (D-295).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserResourceLimit;

impl BrowserResourceLimit {
    /// Wire tag shared with browser admission (RFC 0008 §2).
    pub const TAG: &str = "browser_resource_limit";
}

/// Maximum browser project path depth (RFC 0008 §2).
pub const MAX_PATH_COMPONENTS: usize = 32;
/// Maximum browser project or message size in either direction (D-295).
pub const MAX_MESSAGE_BYTES: usize = 32 * MIB as usize;
/// Length prefix for a browser project section (RFC 0008 §2).
pub const SECTION_BYTES: usize = 4;
/// Four project buffer lengths and the artifact count (RFC 0008 §2).
pub const PROJECT_HEADER_BYTES: usize = 5 * SECTION_BYTES;
/// Artifact fingerprint and buffer length (RFC 0008 §2).
pub const ARTIFACT_HEADER_BYTES: usize = 32 + SECTION_BYTES;

/// Checks the browser path caps before UTF-8 decoding (D-295).
pub fn path_fits(path: &[u8]) -> bool {
    path.len() <= MAX_PATH_BYTES && path.split(|&byte| byte == b'/').count() <= MAX_PATH_COMPONENTS
}

/// Checks the spelling of a browser source path after admission limits (RFC 0008 §2).
pub fn valid_source_path(path: &str) -> bool {
    path.ends_with(".velme")
        && path
            .split('/')
            .all(|part| !part.is_empty() && component_refusal(part).is_none() && fold(part) != ".velme")
}

/// In-memory artifacts and their last published lock, shared by concurrent callers.
#[derive(Clone, Debug)]
pub struct MemoryStore(Arc<Mutex<State>>);

#[derive(Debug)]
struct State {
    revision: u64,
    active: Option<Active>,
    lock: Option<Lock>,
    artifacts: BTreeMap<Fingerprint, Stored>,
}

#[derive(Debug)]
struct Stored {
    manifest: Manifest,
    text: String,
}

#[derive(Debug)]
struct Active {
    ticket: BuildTicket,
    staged: BTreeMap<Fingerprint, Stored>,
}

/// Identifies a single build, even when several builds use the same revision in succession.
#[derive(Clone, Debug)]
pub struct BuildTicket(Arc<()>);

/// Exclusive publication rights for one build. Dropping it discards any unpublished work.
#[derive(Debug)]
pub struct MemoryBuild {
    store: MemoryStore,
    ticket: BuildTicket,
}

impl MemoryStore {
    /// Rehydrate an isolated build generation from the host's bounded snapshot.
    pub fn restore<'a>(
        revision: u64,
        lock: Option<Lock>,
        artifacts: impl Iterator<Item = (Fingerprint, &'a [u8])>,
    ) -> Result<Self, LoadError> {
        let store = Self::new(revision);
        {
            let mut state = store.state();
            state.lock = lock;
            for (id, bytes) in artifacts {
                let text = crate::store::read_text(id, bytes.to_vec())?;
                let manifest = crate::store::decode_manifest(id, &text)?;
                state.artifacts.insert(id, Stored { manifest, text });
            }
        }
        Ok(store)
    }

    /// Seed additional volatile store entries without failing on corrupt cache items.
    pub fn seed_cache<'a>(&self, artifacts: impl Iterator<Item = (Fingerprint, &'a [u8])>) {
        let mut state = self.state();
        for (id, bytes) in artifacts {
            if state.artifacts.contains_key(&id) {
                continue;
            }
            if let Ok(text) = crate::store::read_text(id, bytes.to_vec())
                && let Ok(manifest) = crate::store::decode_manifest(id, &text)
            {
                state.artifacts.insert(id, Stored { manifest, text });
            }
        }
    }

    /// Copy only committed artifacts. A failed build never exposes its staged entries.
    pub fn snapshot(&self) -> Vec<(Fingerprint, String)> {
        self.state()
            .artifacts
            .iter()
            .map(|(id, entry)| (*id, entry.text.clone()))
            .collect()
    }

    /// An empty store at the given source revision.
    pub fn new(revision: u64) -> Self {
        Self(Arc::new(Mutex::new(State {
            revision,
            active: None,
            lock: None,
            artifacts: BTreeMap::new(),
        })))
    }

    /// Grants publication rights if this is the current revision and no other build owns them.
    pub fn begin(&self, revision: u64) -> Option<MemoryBuild> {
        let mut state = self.state();
        if state.revision != revision || state.active.is_some() {
            return None;
        }
        let ticket = BuildTicket(Arc::new(()));
        state.active = Some(Active {
            ticket: ticket.clone(),
            staged: BTreeMap::new(),
        });
        Some(MemoryBuild {
            store: self.clone(),
            ticket,
        })
    }

    /// A newer edit invalidates the active build and discards its staging area.
    pub fn advance_revision(&self, revision: u64) -> bool {
        let mut state = self.state();
        if state.revision >= revision {
            return false;
        }
        state.revision = revision;
        state.active = None;
        true
    }

    /// Revokes this build's rights and discards its staging area, if it still owns one.
    pub fn cancel(&self, ticket: &BuildTicket) -> bool {
        let mut state = self.state();
        if !state.owns(ticket) {
            return false;
        }
        state.active = None;
        true
    }

    /// The last published lock, if any.
    pub fn lock(&self) -> Option<Lock> {
        self.state().lock.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl State {
    fn owns(&self, ticket: &BuildTicket) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.ticket.0, &ticket.0))
    }
}

impl MemoryBuild {
    /// A handle the controller can use to cancel this build.
    pub fn ticket(&self) -> BuildTicket {
        self.ticket.clone()
    }
}

impl Drop for MemoryBuild {
    fn drop(&mut self) {
        self.store.cancel(&self.ticket);
    }
}

impl ArtifactReader for MemoryStore {
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        let text = self
            .state()
            .artifacts
            .get(&id)
            .ok_or(LoadError::Unavailable { id })?
            .text
            .clone();
        decode(id, &text)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        let state = self.state();
        let stored = state.artifacts.get(&id).ok_or(LoadError::Unavailable { id })?;
        Ok(stored.manifest.clone())
    }
}

impl ArtifactReader for MemoryBuild {
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.store.get(id)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        self.store.manifest(id)
    }
}

impl BuildStore for MemoryBuild {
    type Rejection = BrowserResourceLimit;

    fn lock(&self) -> Result<Option<Lock>, LockError> {
        Ok(self.store.lock())
    }

    fn candidates(&self, key: Fingerprint) -> Vec<Fingerprint> {
        self.store
            .state()
            .artifacts
            .iter()
            .filter(|(_, stored)| stored.manifest.synthesis_key == key)
            .map(|(&id, _)| id)
            .collect()
    }

    fn touch(&self, _id: Fingerprint) {}

    fn stage(&mut self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError> {
        let (id, text) = encode(manifest, ir)?;
        let mut state = self.store.state();
        let active = state
            .active
            .as_mut()
            .filter(|active| Arc::ptr_eq(&active.ticket.0, &self.ticket.0))
            .ok_or_else(|| StoreError::Io(inactive()))?;
        active.staged.insert(
            id,
            Stored {
                manifest: manifest.clone(),
                text,
            },
        );
        Ok(id)
    }

    fn publish(
        &mut self,
        lock: &Lock,
        _changed: bool,
        successful: bool,
    ) -> Result<bool, PublishError<Self::Rejection>> {
        let mut state = self.store.state();
        let active = state
            .active
            .take_if(|active| Arc::ptr_eq(&active.ticket.0, &self.ticket.0))
            .ok_or_else(inactive)?;
        if !successful {
            return Ok(false);
        }
        if lock
            .entries
            .entries()
            .iter()
            .any(|pin| !active.staged.contains_key(&pin.artifact) && !state.artifacts.contains_key(&pin.artifact))
        {
            return Err(io::Error::other("the build lock references an unavailable artifact").into());
        }
        generation_fits(lock, &state.artifacts, &active.staged).map_err(PublishError::Host)?;
        validate_paths(lock)?;
        let changed = state.lock.as_ref() != Some(lock);
        state.artifacts.extend(active.staged);
        if changed {
            state.lock = Some(lock.clone());
        }
        Ok(changed)
    }
}

fn validate_paths(lock: &Lock) -> io::Result<()> {
    // Pins are sorted by file and goal. Several goals in one file share a single path.
    let mut paths = BTreeSet::new();
    for pins in lock.entries.entries().chunk_by(|a, b| a.file == b.file) {
        let Some(pin) = pins.first() else {
            continue;
        };
        if !path_fits(pin.file.as_bytes()) {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "a lock path exceeds the browser path limit",
            ));
        }
        if !valid_source_path(&pin.file) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid browser source path in the lock",
            ));
        }
        if !paths.insert(fold(&pin.file)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "two lock paths match after case folding",
            ));
        }
    }

    Ok(())
}

fn generation_fits(
    lock: &Lock,
    committed: &BTreeMap<Fingerprint, Stored>,
    staged: &BTreeMap<Fingerprint, Stored>,
) -> Result<(), BrowserResourceLimit> {
    let lock_bytes = lock.to_text().len();
    if lock_bytes > MAX_LOCK_BYTES as usize {
        return Err(BrowserResourceLimit);
    }
    // Charge the merged store exactly as it will be committed, counting restaged artifacts once.
    let retained = committed
        .iter()
        .filter(|(id, _)| !staged.contains_key(id))
        .map(|(_, artifact)| artifact);
    let mut remaining = MAX_MESSAGE_BYTES - PROJECT_HEADER_BYTES - lock_bytes;
    for artifact in retained.chain(staged.values()) {
        remaining = remaining
            .checked_sub(ARTIFACT_HEADER_BYTES + artifact.text.len())
            .ok_or(BrowserResourceLimit)?;
    }
    Ok(())
}

fn inactive() -> io::Error {
    io::Error::other("the build no longer holds publication rights")
}
