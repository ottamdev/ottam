//! The Agent Client Protocol harness adapter: the one crate that uses the ACP
//! SDK. It implements the harness contract `ottam-agent` owns, so no SDK type
//! is in its public surface, and Core only constructs the adapter and reads
//! what ACP's payloads and capability matrix mean.

// Core's stdout is its protocol stream.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod actor;
mod adapter;
mod async_tasks;
mod child_sessions;
mod features;
/// What the adapters' `_meta` extensions mean for transcripts and runs.
pub mod metadata;
mod prompt;
mod protocol;
mod session_config;
mod shared_transport;
mod steering;
mod subagent_sessions;
mod xd_devices;

#[cfg(test)]
mod tests;

pub use adapter::AcpHarnessAdapter;
pub use features::{
    compatibility, is_acp_feature_name, AcpFeature, AcpFeatureGroup, ClientSupport,
    FeatureCompatibility, SdkStatus,
};
pub use protocol::reword_refresh_lock_failure;
pub use xd_devices::DEVICE_CALL_STAMP;

/// Recorded adapter traffic for Core's transcript tests, decoded as the
/// adapter decodes it. Only dev-dependencies enable `test-support`.
#[cfg(feature = "test-support")]
pub mod test_support {
    use ottam_agent::{HarnessSessionId, HarnessUpdateKind};
    use serde_json::Value;

    /// One `session/update`'s params, or `None` for an update Core drops.
    pub fn decode_session_update(
        agent: &str,
        params: &Value,
    ) -> Option<(HarnessSessionId, HarnessUpdateKind)> {
        crate::protocol::decode_session_update(agent, params)
    }
}
