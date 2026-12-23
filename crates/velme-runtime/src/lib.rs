#![cfg(not(target_arch = "wasm32"))]

//! Velme `runtime` crate: see `compiler/20` §2 for its responsibility.
#![forbid(unsafe_code)]

mod artifact;
mod backend;
mod build;
mod clock;
mod config;
#[cfg(feature = "fetch")]
mod credentials;
#[cfg(all(test, feature = "fetch"))]
mod effect_stack_tests;
mod effects;
mod events;
mod explain;
mod host_files;
mod input;
mod leaf;
mod lock;
mod locked;
mod mutation;
mod plan;
mod record;
mod registry;
mod replay;
mod sched;
mod scope;
/// Outbound grant validation and preparation.
pub mod send;
mod shortcuts;
mod store;
mod synth_log;
mod trace;
mod verification;

pub use artifact::{ARTIFACT_FORMAT, Artifact, ArtifactFormat, Child, Kind, Manifest, Verification};
pub use backend::{Backend, MAX_WASM_RUNS, Unrun, Wasm, eval_leaf, eval_leaf_after};
pub use build::{BuildInput, BuildReport, GoalOutcome, Mode, Source, Status, Summary, build, build_with_lock_guard};
pub use clock::{Clock, SystemClock};
pub use config::{
    ApprovalDocument, BudgetConfig, EffectConfig, FetchAuthBinding, FetchAuthPlacement, PROJECT_FILE, ProjectConfig,
    UserConfig, inside_project, project_relative_grant,
};
#[cfg(feature = "fetch")]
pub use effects::FetchCredentials;
pub use effects::{EffectCall, EffectLimits, ProxyEnvironment, RealEffectHandler, StubEffectHandler, fresh_seed};
#[cfg(feature = "fetch")]
pub use effects::{FetchClock, FetchResolver};
pub use events::{
    Collecting, EffectEvent, EncodeError, EventArgs, EventFailure, EventResult, Policy, RecordPolicy, SendEvent,
};
pub use explain::explain;
pub use host_files::{
    APPROVALS_FILE, APPROVALS_LOCK, APPROVALS_TEMP, HostFiles, SECRETS_FILE, resolve as resolve_host_path,
};
pub use input::{MAX_INPUT_BYTES, decode_inputs, find_goal, read_input};
pub use leaf::{Tested, test_goal};
pub use lock::{Entry, LOCK_FILE, LOCK_VERSION, Lock, LockError, MAX_LOCK_BYTES};
pub use locked::{Cause, EntryError, LockedGoal, RecordChange, Versioned, load};
pub use mutation::{
    BranchCoverage, BranchKind, BranchSite, MUTATION_WALL_CLOCK, MutationCase, MutationCounts, MutationFailure,
    MutationReport, MutationResult, MutationVerdict, test_mutants, test_mutants_with_details,
};
#[cfg(feature = "fetch")]
pub use record::check_record_credentials;
pub use record::{
    CheckedRecord, MAX_RECORD_BYTES, RUN_FORMAT, RecordMeta, execution_id_of, prepare_record, record_text,
    transitive_effects, write_record,
};
pub use registry::Registry;
pub use replay::{Replay, RunRecord, oversized_record};
pub use sched::{
    CallRun, CallStatus, CheckRun, Failed, GateRun, GoalRun, NotTaken, Options, Timing, run_goal, run_goal_peak,
    run_goal_unchecked,
};
pub use scope::{Grants, PublicationState};
pub use shortcuts::{PassedShortcut, Shortcut, ShortcutDifference, ShortcutReport, test_shortcuts};
pub use store::{ARTIFACTS_DIR, GC_MIN_AGE, LoadError, MAX_ARTIFACT_BYTES, Store, StoreError, TMP_DIR, VELME_DIR};
pub use synth_log::SYNTH_LOG_FILE;
#[cfg(feature = "fetch")]
pub use trace::DisplayValue;
pub use trace::{OrderedValue, TRACE_VERSION, Trace};
pub use velme_runtime_core::clock::{RunSnapshot, RunSources};
