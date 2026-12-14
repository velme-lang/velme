//! Native facade for portable project and user config decoding.

pub use velme_runtime_core::config::{
    ApprovalDocument, BudgetConfig, EffectConfig, FetchAuthBinding, FetchAuthDestinations, FetchAuthPlacement,
    PROJECT_FILE, ProjectConfig, UserConfig, effect_limit_help, fetch_wait_ceiling, has_forbidden_chars,
    inside_project, project_relative_grant,
};
