//! Core's agent providers over the harness-neutral runtime in `ottam-agent`:
//! the ACP harness adapter, the in-process test engine, and the factory that
//! chooses between them.

mod acp;
pub(crate) mod metadata;
#[cfg(test_seams)]
mod native_test;
mod providers;

// Keeps Core's `crate::agent::` paths while the ACP adapter still lives here.
pub use ottam_agent::*;

pub(crate) use acp::elicitation;
pub(crate) use acp::reword_refresh_lock_failure;
pub(crate) use acp::DEVICE_CALL_STAMP;
pub use acp::{
    compatibility, is_acp_feature_name, AcpFeature, AcpFeatureGroup, ClientSupport,
    FeatureCompatibility, SdkStatus, CLIENT_FEATURES,
};
#[cfg(test)]
pub(crate) use providers::registry_with_runtime_probe;
pub use providers::{unattended_registry, CoreAdapterFactory};

/// The longest a Stop that closes the agent's sessions may take before it
/// gives up and fails (`acp/actor.rs::close_background_tree`). The runner's
/// wait for [`HarnessAdapter::cancel_out_of_turn`] sits between this and its
/// cancel grace, so a slow close still reaches the run. Runner tests drive a
/// fake adapter, so the test value only has to outlast the actor's own tests.
#[cfg(not(test))]
pub const OUT_OF_TURN_STOP_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(test)]
pub const OUT_OF_TURN_STOP_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);
