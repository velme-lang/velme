//! Volatile browser store. A build can read the published generation while it prepares the next one.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use velme_ir::{Fingerprint, ValidIr};

use crate::artifact::{Artifact, Manifest};
use crate::lock::{Lock, LockError};
use crate::store::{ArtifactReader, BuildStore, LoadError, StoreError, decode, encode};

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

    fn publish(&mut self, lock: &Lock, _changed: bool, successful: bool) -> io::Result<bool> {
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
            return Err(io::Error::other("the build lock references an unavailable artifact"));
        }
        let changed = state.lock.as_ref() != Some(lock);
        state.artifacts.extend(active.staged);
        if changed {
            state.lock = Some(lock.clone());
        }
        Ok(changed)
    }
}

fn inactive() -> io::Error {
    io::Error::other("the build no longer holds publication rights")
}
