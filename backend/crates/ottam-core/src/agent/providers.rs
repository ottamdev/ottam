//! Core's choice of harness implementations. The registry and everything
//! above it see only [`ottam_agent::AdapterFactory`]; this is the one place
//! that names a concrete provider.

#[cfg(test_seams)]
use super::native_test::NativeTestAdapter;
use ottam_acp::AcpHarnessAdapter;
use ottam_agent::{
    AdapterFactory, AdapterServices, AgentDefinition, AgentRegistry, HarnessAdapter,
    UpdateExtensions,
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
        if definition.agent_id.0 == ottam_agent::TEST_NATIVE_AGENT_ID {
            return Arc::new(NativeTestAdapter::new(definition, generation));
        }
        Arc::new(AcpHarnessAdapter::with_generation_and_permission_broker(
            definition,
            generation,
            services.permission_broker,
        ))
    }

    fn read_extensions(&self, payload: &serde_json::Value) -> UpdateExtensions {
        read_acp_extensions(payload)
    }
}

pub(crate) fn read_acp_extensions(payload: &serde_json::Value) -> UpdateExtensions {
    let mut signal = ottam_acp::metadata::session_signal(payload);
    if let Some(signal) = &mut signal {
        ottam_acp::reword_refresh_lock_failure(signal);
    }
    UpdateExtensions {
        signal,
        ends_own_cycle: ottam_acp::metadata::autonomous_origin(payload),
        unknown: ottam_acp::metadata::has_unknown_extensions(payload),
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
    probe: Arc<dyn ottam_agent::RuntimeProbe>,
) -> AgentRegistry {
    AgentRegistry::with_components(
        ottam_agent::built_in_definitions(),
        probe,
        Arc::new(CoreAdapterFactory),
    )
}
