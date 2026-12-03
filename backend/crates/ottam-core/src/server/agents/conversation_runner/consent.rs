//! The runs the computer-use consent gate asks in.

use super::ConversationRunCoordinator;
use crate::agent::{AgentId, HarnessSessionId};
use crate::server::computer_use::{ConsentRun, ConsentRuns};
use ottam_protocol::ConversationRunID;
use std::sync::{Arc, Weak};

struct CoordinatorRuns {
    coordinator: Weak<ConversationRunCoordinator>,
}

impl ConsentRuns for CoordinatorRuns {
    fn run(&self, agent_id: &AgentId, session_id: &HarnessSessionId) -> Option<ConsentRun> {
        let coordinator = self.coordinator.upgrade()?;
        let context = coordinator
            .attribution
            .running_context(&(agent_id.0.clone(), session_id.0.clone()))?;
        // The product, not the setup's label: a chat has one agent, and the
        // label ("Claude Code — Your setup") reads badly in a sentence.
        let agent = match coordinator.registry.definition(agent_id) {
            Ok(definition) => definition.presentation.product_name.to_owned(),
            Err(_) => agent_id.0.clone(),
        };
        Some(ConsentRun {
            conversation_id: context.conversation_id,
            run_id: context.run_id,
            agent,
        })
    }

    fn is_running(&self, run_id: &ConversationRunID) -> bool {
        self.coordinator
            .upgrade()
            .is_some_and(|coordinator| coordinator.attribution.holds_run(run_id))
    }
}

impl ConversationRunCoordinator {
    pub(in crate::server::agents) fn consent_runs(&self) -> Arc<dyn ConsentRuns> {
        Arc::new(CoordinatorRuns {
            coordinator: self.this.clone(),
        })
    }
}
