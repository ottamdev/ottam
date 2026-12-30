//! Ottam's harness-neutral agent runtime: the registry of agents and their
//! instances, installs of adapters and the managed Node runtime, sign-in,
//! model discovery, and the contract every execution provider implements.
//!
//! This crate names no provider. Core injects the [`AdapterFactory`] that
//! builds concrete harness adapters, the services those adapters borrow, the
//! Ottam home it resolved, and the terminal host a sign-in runs in. Storage
//! records and wire responses are converted in Core, so neither storage nor a
//! provider's protocol is a dependency here.

mod adapter_install;
mod agent_install_service;
mod auth;
mod catalog_probe;
pub mod diagnostics;
/// Forms as questions, shared by the harness adapters and Core's MCP client,
/// whose upstream servers send the same forms.
pub mod elicitation;
mod harness;
mod instances;
mod launch_env;
mod managed_node;
#[cfg(any(test, feature = "test-support"))]
pub mod memory_harness;
mod model_catalog;
mod net;
mod node_resolver;
mod plan_usage;
mod refresh_lock;
mod registry;
mod runtime_install;
mod setup_detection;
mod types;

pub use agent_install_service::{
    AcceptedAgentInstall, AgentInstallEventSink, AgentInstallService, InstallOutcome,
    RemovalOperationGuard,
};
pub use auth::{
    AgentSignInRemovalGuard, AgentSignInService, AuthEventSink, AuthTerminalFuture,
    AuthTerminalHost, AuthTerminalRequest, AuthTerminalRoot, AuthTerminalSession, SignedInSink,
};
pub use catalog_probe::ProbeCleanup;
pub use harness::*;
pub use instances::{
    existing_setup, AgentInstance, AgentInstanceId, ExistingSetup, HarnessDefinition, HarnessId,
    HomeLayout, EXISTING_SETUP_HARNESSES,
};
use launch_env::launch_unset_variables;
pub use launch_env::{definition_unset_variables, unset_variables};
pub use model_catalog::{
    pinned_adapter_package, CatalogChangeSink, ModelCatalogService, PersistedFeatureNames,
};
pub use plan_usage::{PlanUsageService, PlanUsageSink};
pub use refresh_lock::{
    is_refreshing, wait_for_release, wait_for_release_within, CLAUDE_REFRESH_LOCK,
    MANAGED_REFRESH_WAIT,
};
/// The in-process test engine Core's factory builds; only the test seams
/// register it.
#[cfg(test_seams)]
pub use registry::TEST_NATIVE_AGENT_ID;
pub use registry::{
    built_in_definitions, AgentRegistry, ConversationAdapterLease, ReplayAdmission, RuntimeProbe,
    ShutdownOperation, SystemRuntimeProbe, CLAUDE_AGENT_ID, OMP_AGENT_ID,
};
pub use runtime_install::{AcceptedInstall, RuntimeInstallEventSink, RuntimeInstallService};
pub use setup_detection::{
    detect as detect_existing_setup, read_config, summary as existing_setup_summary, DetectedSetup,
    MAX_CONFIG_BYTES,
};
pub use types::*;

/// Fixtures for Core's unit tests of the providers it injects. Only
/// dev-dependencies enable `test-support`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::auth::select_auth_method;
    pub use crate::refresh_lock::fixture::{abandoned_refresh, legacy_lock};
    pub use crate::registry::managed_fixture_launches;
}
