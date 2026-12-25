//! The goals a build has to ask a provider for, worked out before anything is disclosed (R-WEB-10, R-WEB-11).
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use velme_ir::{Fingerprint, ValidIr};
use velme_runtime_core::artifact::{Artifact, Manifest};
use velme_runtime_core::build::{self, BuildInput, Mode, Status, SynthesisTiming, VerificationHost};
use velme_runtime_core::lock::{Lock, LockError};
use velme_runtime_core::memory::{BrowserResourceLimit, MemoryBuild, MemoryStore};
use velme_runtime_core::store::{ArtifactReader, BuildStore, LoadError, PublishError, StoreError};
use velme_sema::hir::GoalKind;

use crate::HostTag;

/// The planned goals of `input` that neither the lock nor a recheck of its artifacts settles (`runtime/32` R-ART-22,
/// R-ART-31), the callers of such a goal included, in build order. It runs `input` as an offline build that has no
/// provider and publishes nothing, so a goal whose lock entry or recheck passes is verified here and again in the build
/// itself.
pub(super) fn goals_to_build(
    input: &BuildInput<'_>,
    store: &MemoryStore,
    revision: u64,
    host: &dyn VerificationHost,
    timing: SynthesisTiming,
) -> Result<Vec<String>, HostTag> {
    let tx = Unpublished(store.begin(revision).ok_or(HostTag::MalformedProtocol)?);
    let offline = BuildInput {
        program: input.program,
        source: input.source,
        file: input.file,
        mode: Mode::Offline,
        backend: None,
        options: input.options.clone(),
    };
    let mut no_contact = || {};
    let run = pin!(build::build(&offline, tx, host, timing, &mut no_contact));
    let planned = |name: &str| {
        let mut goals = input.program.goals.iter();
        goals.any(|g| g.name == name && g.kind != GoalKind::Wired)
    };
    Ok(match run.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Ok((report, _))) => report
            .goals
            .into_iter()
            .filter(|g| !matches!(g.status, Status::Built(_)) && planned(&g.goal))
            .map(|g| g.goal)
            .collect(),
        _ => {
            let goals = input.program.goals.iter();
            goals.filter(|g| planned(&g.name)).map(|g| g.name.clone()).collect()
        }
    })
}

/// A build whose stored artifacts are dropped with it.
struct Unpublished(MemoryBuild);

impl ArtifactReader for Unpublished {
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.0.get(id)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        self.0.manifest(id)
    }
}

impl BuildStore for Unpublished {
    type Rejection = BrowserResourceLimit;

    fn lock(&self) -> Result<Option<Lock>, LockError> {
        self.0.lock()
    }

    fn candidates(&self, key: Fingerprint) -> Vec<Fingerprint> {
        self.0.candidates(key)
    }

    fn touch(&self, _: Fingerprint) {}

    fn stage(&mut self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError> {
        self.0.stage(manifest, ir)
    }

    fn publish(&mut self, _: &Lock, _: bool, _: bool) -> Result<bool, PublishError<Self::Rejection>> {
        Ok(false)
    }
}
