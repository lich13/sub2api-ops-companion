pub mod account_creation;
pub mod account_locks;
pub mod account_templates;
pub mod account_usage;
pub mod actions;
pub mod api;
pub mod audit;
pub mod bark;
pub mod capacity_alerts;
pub mod compat;
pub(crate) mod config_service;
pub mod credit;
pub mod db;
pub(crate) mod degradation_rechecks;
pub mod detection_dispatch;
pub mod detection_logs;
pub(crate) mod detection_quota;
pub(crate) mod detection_schedule;
pub(crate) mod detection_tick;
pub mod error;
pub mod error_evidence;
// Only what lm_detector still reads by this path; to move there.
pub(crate) mod fingerprint_bank {
    use std::time::Duration;
    pub(crate) const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
    pub(crate) const IDLE_MATRIX_TTL: Duration = Duration::from_secs(15 * 60);
}
pub mod keepalive;
pub(crate) mod key_quota;
pub mod lm_detector;
mod manual_actions;
mod model_candidates;
pub mod model_detection;
pub mod model_directory;
pub mod model_target;
pub(crate) mod model_test_run;
pub mod model_test_stream;
pub mod model_tests;
pub mod model_verdict;
pub mod oauth_admission;
pub mod oauth_daily;
pub(crate) mod oauth_early_reset;
pub(crate) mod oauth_monitor;
pub mod oauth_native;
pub mod oauth_queries;
pub(crate) mod oauth_reauthorization;
pub mod oauth_state;
pub mod operations;
pub mod priority_orders;
pub mod proxy_diagnostics;
pub(crate) mod proxy_management;
pub mod queries;
pub mod quota;
mod quota_refresh;
pub mod recovery_events;
pub(crate) mod recovery_models;
pub mod recovery_rules;
pub(crate) mod recovery_verification;
#[doc(hidden)]
pub mod request_schema;
pub mod runtime;
mod runtime_hooks;
pub mod security;
pub mod settings;
pub mod settlement;
pub mod settlement_admin;
mod snapshot;
pub mod sql;
pub mod store;
pub mod sub2api_config;
pub mod supervision;
pub mod tasks;
mod tokenizer;
pub mod upstream;
pub mod usage;
pub mod usage_records;
pub mod validation;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_REVISION: &str = match option_env!("SUB2OPS_BUILD_REVISION") {
    Some(value) => value,
    None => "development",
};
