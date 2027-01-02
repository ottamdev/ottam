//! The coordinator over two providers and nothing else of Core: its
//! interfaces are the in-memory fakes, its agents memory harnesses. That it
//! builds here is the point, as much as what it checks. The scenarios over
//! the real store are in `tests/orchestration.rs`.

use super::attribution::SessionAttribution;
use super::conversation_runner::{ConversationRunCoordinator, CoordinatorParts};
use super::events::{AgentUpdateForwarders, ConversationUpdateSink};
use super::fakes::{MemoryConversations, MemoryDelegationHost, NoAttention, NoClient};
use super::permission::ServerPermissionBroker;
use super::ports::{Attention, Client, Limits};
use crate::server::deferred::DeferredLane;
use ottam_agent::memory_harness::{MemoryCall, MemoryHarnessFactory};
use ottam_agent::{
    AgentDefinition, AgentId, AgentRegistry, AgentRuntimeStatus, HarnessSessionId,
    HarnessStopReason, HarnessUpdateKind, ModelCatalogService, PlanUsageService, RuntimeProbe,
};
use ottam_orchestrator::{AgentCaller, Delegate, DelegateTarget};
use ottam_protocol::{
    ConversationID, ConversationRunStatus, ConversationRunSummary, ConversationStartRunParams,
    DelegationNoteState, EngineID, RunInputStatus, WorkspaceID,
};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

struct ReadyProbe;

impl RuntimeProbe for ReadyProbe {
    fn probe(&self, _: &AgentDefinition) -> AgentRuntimeStatus {
        AgentRuntimeStatus::ready("v25.0.0", "11.0.0")
    }
}

fn coordinator(
    factory: &Arc<MemoryHarnessFactory>,
    chats: &MemoryConversations,
) -> Arc<ConversationRunCoordinator> {
    let registry = Arc::new(AgentRegistry::with_components(
        ["claude", "codex"].map(AgentDefinition::for_test).into(),
        Arc::new(ReadyProbe),
        factory.clone(),
    ));
    let client: Arc<dyn Client> = Arc::new(NoClient);
    let attention: Arc<dyn Attention> = Arc::new(NoAttention);
    let attribution = SessionAttribution::new(Limits::TEST);
    let permissions = Arc::new(ServerPermissionBroker::new(
        client.clone(),
        attribution.clone(),
    ));
    let coordinator = Arc::new_cyclic(|this: &Weak<ConversationRunCoordinator>| {
        let sink: Weak<dyn ConversationUpdateSink> = this.clone();
        let forwarders = Arc::new(AgentUpdateForwarders::new(
            client.clone(),
            sink,
            attribution.clone(),
        ));
        ConversationRunCoordinator::new(
            CoordinatorParts {
                registry: registry.clone(),
                client,
                attention,
                plan_usage: PlanUsageService::new(registry, Arc::new(|_| {})),
                limits: Limits::TEST,
                regular_lane: DeferredLane::new(8),
                forwarders,
                attribution,
            },
            permissions.clone(),
            this.clone(),
        )
    });
    permissions.bind_follow_ups(&coordinator);
    coordinator.install_delegation(
        Arc::new(MemoryDelegationHost(chats.clone())),
        Arc::new(ModelCatalogService::load(None)),
    );
    coordinator
}

/// The conversation's `count`th run, once its agent holds the turn, and the
/// session it holds it on.
async fn held_turn(
    factory: &MemoryHarnessFactory,
    chats: &MemoryConversations,
    conversation: &ConversationID,
    count: usize,
) -> (ConversationRunSummary, HarnessSessionId) {
    eventually("the agent holds the turn", || {
        let run = chats.runs_of(conversation).into_iter().nth(count - 1)?;
        let session = HarnessSessionId::new(run.agent_session_id.clone()?.0);
        factory
            .harness(&run.engine_id.0)?
            .is_prompting(&session)
            .then_some((run, session))
    })
    .await
}

async fn eventually<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(value) = probe() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: never happened"))
}

/// A parent on one provider delegates to a child on the other, and gets the
/// child's report in its own session once its turn ends.
#[tokio::test]
async fn a_parent_hears_from_a_child_on_the_other_provider() {
    for (parent_agent, child_agent) in [("claude", "codex"), ("codex", "claude")] {
        let workspace = WorkspaceID("workspace".to_owned());
        let chats = MemoryConversations::new(workspace.clone());
        let factory = Arc::new(MemoryHarnessFactory::default());
        let coordinator = coordinator(&factory, &chats);
        let prompts_with = |agent: &str, text: &str| -> Vec<HarnessSessionId> {
            factory
                .harness(agent)
                .into_iter()
                .flat_map(|harness| harness.calls())
                .filter_map(|call| match call {
                    MemoryCall::Prompt(session, prompt) if prompt.contains(text) => Some(session),
                    _ => None,
                })
                .collect()
        };
        let answer = |agent: &str, session: &HarnessSessionId, text: &str| {
            let harness = factory.harness(agent).expect("the agent runs");
            assert!(harness.send_update(
                session,
                HarnessUpdateKind::AgentMessageChunk(text.into(), None),
            ));
            assert!(harness.settle(session, Ok(HarnessStopReason::EndTurn)));
        };

        let (parent, input) = chats.create("Release", "Plan the release");
        coordinator
            .start_conversation_run(
                ConversationStartRunParams {
                    workspace_id: workspace.clone(),
                    conversation_id: parent.clone(),
                    engine_id: EngineID(parent_agent.to_owned()),
                    model_id: None,
                    mode_id: None,
                    thought_level_id: None,
                    run_input_id: input.clone(),
                },
                chats.conversations(),
                PathBuf::from("/memory/workspace"),
                None,
            )
            .await
            .expect("the parent's turn starts");
        let (_, parent_session) = held_turn(&factory, &chats, &parent, 1).await;

        let child = coordinator
            .ottam_tools()
            .delegate(
                AgentCaller::for_validated_session(
                    workspace,
                    parent.clone(),
                    AgentId(parent_agent.to_owned()),
                    Some(parent_session.clone()),
                ),
                Delegate {
                    target: DelegateTarget::Agent {
                        engine: Some(child_agent.to_owned()),
                        model: None,
                        mode: None,
                    },
                    title: None,
                    prompt: "Audit the changelog".to_owned(),
                    worktree: false,
                },
            )
            .await
            .expect("delegates");
        let (child_run, child_session) =
            held_turn(&factory, &chats, &child.conversation_id, 1).await;
        assert_eq!(child_run.engine_id.0, child_agent);
        assert_eq!(
            prompts_with(child_agent, "Audit the changelog"),
            vec![child_session.clone()]
        );

        // The parent still works, so the report waits for its turn to end.
        answer(child_agent, &child_session, "Two fixes are missing");
        let note = eventually("the child reports", || {
            chats.notes_in(&parent).into_iter().next()
        })
        .await;
        assert_eq!(note.0.child_conversation_id, child.conversation_id);
        assert_eq!(note.0.state, DelegationNoteState::Completed);
        assert_eq!(note.0.excerpt, "Two fixes are missing");
        assert!(!note.1, "nothing has carried the report yet");
        assert!(prompts_with(parent_agent, "Two fixes are missing").is_empty());

        answer(parent_agent, &parent_session, "Waiting on the audit");
        let (delivery, delivery_session) = held_turn(&factory, &chats, &parent, 2).await;
        assert_eq!(delivery_session, parent_session);
        assert_eq!(
            prompts_with(parent_agent, "Two fixes are missing"),
            vec![parent_session.clone()]
        );
        answer(parent_agent, &parent_session, "Noted");
        eventually("the delivery ends", || {
            let run = chats.runs_of(&parent).pop()?;
            (run.run_id == delivery.run_id && run.status == ConversationRunStatus::Completed)
                .then_some(())
        })
        .await;

        assert_eq!(chats.notes_in(&parent).len(), 1);
        assert!(chats.notes_in(&parent)[0].1, "the report was delivered");
        assert_eq!(
            chats.input_status(&parent, &input),
            Some(RunInputStatus::Delivered)
        );
        assert_eq!(chats.runs_of(&child.conversation_id).len(), 1);
        coordinator.shutdown_runs().await;
    }
}
