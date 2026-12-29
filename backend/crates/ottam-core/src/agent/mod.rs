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

pub(crate) use acp::reword_refresh_lock_failure;
pub(crate) use acp::DEVICE_CALL_STAMP;
pub use acp::{
    compatibility, is_acp_feature_name, AcpFeature, AcpFeatureGroup, ClientSupport,
    FeatureCompatibility, SdkStatus, CLIENT_FEATURES,
};
#[cfg(test)]
pub(crate) use providers::registry_with_runtime_probe;
pub use providers::{unattended_registry, CoreAdapterFactory};
