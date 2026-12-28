//! Core's choice of harness implementations. The registry and everything
//! above it see only [`crate::agent::AdapterFactory`]; this is the one place
//! that names a concrete provider.

use super::acp::AcpHarnessAdapter;
#[cfg(test_seams)]
use super::native_test::NativeTestAdapter;
use super::registry::built_in_definitions;
use crate::agent::{
    AdapterFactory, AdapterServices, AgentDefinition, AgentRegistry, HarnessAdapter, RuntimeProbe,
};
use std::sync::Arc;

/// Builds every built-in agent over ACP, plus the in-process test engine
/// when the process-test gate registers it.
#[derive(Debug, Default)]
pub struct CoreAdapterFactory;

impl AdapterFactory for CoreAdapterFactory {
    fn create(
        &self,
        definition: AgentDefinition,
        generation: u64,
        services: AdapterServices,
    ) -> Arc<dyn HarnessAdapter> {
        #[cfg(test_seams)]
        if definition.agent_id.0 == super::registry::TEST_NATIVE_AGENT_ID {
            return Arc::new(NativeTestAdapter::new(definition, generation));
        }
        Arc::new(AcpHarnessAdapter::with_generation_and_permission_broker(
            definition,
            generation,
            services.permission_broker,
        ))
    }
}

impl Default for AgentRegistry {
    /// The built-in agents over Core's providers, with no user to answer
    /// their requests and no Ottam home.
    fn default() -> Self {
        Self::built_in(
            Arc::new(CoreAdapterFactory),
            AdapterServices::unattended(),
            None,
        )
    }
}

impl AgentRegistry {
    /// The built-in agents over Core's providers, checked with `probe`.
    pub fn with_runtime_probe(probe: Arc<dyn RuntimeProbe>) -> Self {
        Self::with_components(built_in_definitions(), probe, Arc::new(CoreAdapterFactory))
    }
}
