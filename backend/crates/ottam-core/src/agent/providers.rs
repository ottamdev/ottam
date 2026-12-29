//! Core's choice of harness implementations. The registry and everything
//! above it see only [`crate::agent::AdapterFactory`]; this is the one place
//! that names a concrete provider.

use super::acp::AcpHarnessAdapter;
#[cfg(test_seams)]
use super::native_test::NativeTestAdapter;
use crate::agent::{
    AdapterFactory, AdapterServices, AgentDefinition, AgentRegistry, HarnessAdapter,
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
        if definition.agent_id.0 == crate::agent::TEST_NATIVE_AGENT_ID {
            return Arc::new(NativeTestAdapter::new(definition, generation));
        }
        Arc::new(AcpHarnessAdapter::with_generation_and_permission_broker(
            definition,
            generation,
            services.permission_broker,
        ))
    }
}

/// The built-in agents over Core's providers, with no user to answer their
/// requests and no Ottam home.
pub fn unattended_registry() -> AgentRegistry {
    AgentRegistry::built_in(
        Arc::new(CoreAdapterFactory),
        AdapterServices::unattended(),
        None,
    )
}

/// The built-in agents over Core's providers, checked with `probe`.
#[cfg(test)]
pub(crate) fn registry_with_runtime_probe(
    probe: Arc<dyn crate::agent::RuntimeProbe>,
) -> AgentRegistry {
    AgentRegistry::with_components(
        crate::agent::built_in_definitions(),
        probe,
        Arc::new(CoreAdapterFactory),
    )
}
