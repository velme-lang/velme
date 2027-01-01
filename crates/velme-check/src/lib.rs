//! Velme checks: `check` items, `examples` and domain conditions lowered to IR and evaluated on the reference
//! interpreter, with the failure reports of `language/13` §5 (D-80); the membership walk the runtime calls around each
//! body, and the source-literal membership pass (D-164).
#![forbid(unsafe_code)]

mod gate;
mod literals;
mod lower;
mod membership;
mod run;
mod weak;

pub use gate::{calls, condition, wired_goal};
pub use literals::check_literals;
pub use lower::{Lowered, lower_check, lower_example, result_local};
#[cfg(feature = "test-hooks")]
pub use membership::predicate_versions;
pub use membership::{DOMAIN_VISIT_FUEL, Membership, Outside, Refused};
pub use run::{Checked, ExampleCase, GoalChecks, Invocation, ItemReport, Part, Stopped};
pub use weak::{NoticeSource, Strength, WeakCheck, WeakKind};
