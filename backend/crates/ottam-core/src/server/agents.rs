use super::attention::Attention;
use super::client_link::ClientLink;
use super::deferred::{DeferredLane, DeferredResponseTasks};
use super::outbound::{ConnectionId, OutboundSink};
use crate::agent::CoreAdapterFactory;
use crate::core_error::CoreError;
use ottam_agent::{
    AdapterServices, AgentDefinition, AgentId, AgentInstallService, AgentRegistry,
    AgentSignInService, AuthEventSink, AuthTerminalHost, HarnessAuthState, HarnessError,
    HarnessErrorKind, HarnessPermissionBroker, ModelCatalogService, RuntimeInstallService,
    SignedInSink,
};

use super::chat::ChatService;
use super::worktrees::WorktreeHost;
use ottam_storage::Database;
use ottam_protocol::{
    AgentAdapterInstallState, AgentAdapterPackage, AgentRuntimeStatus, AgentSignInEventParams,
    AgentUpdateStatus,
    ConversationCancelRunResult, ConversationDeleteResult, ConversationID, ConversationRunID,
    ConversationRunInputID, ConversationSetModeParams, ConversationSetModeResult,
    ConversationStartRunParams, ConversationStartRunResult, ConversationSteerRunParams,
    ConversationSteerRunResult, ConversationStopBackgroundTaskParams,
    ConversationStopBackgroundTaskResult, ProjectID, ProtocolNotification, RequestID,
    RunInputStatus, WorkspaceID, METHOD_AGENT_SIGN_IN_EVENT,
};
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

mod attribution;
mod conversation_recorder;
mod conversation_runner;
mod events;
#[cfg(test)]
mod fakes;
mod host;
pub(super) mod instance_records;
mod instance_requests;
mod native_subagents;
mod permission;
pub(super) mod ports;
mod requests;
pub(super) mod seed_retirement;
mod services;
mod task_index;
#[cfg(test)]
mod two_provider_tests;
mod wire;
use attribution::SessionAttribution;
use conversation_runner::{ConversationRunCoordinator, CoordinatorParts};
#[cfg(test)]
use events::forward_harness_update;
use events::{AgentUpdateForwarders, ConversationUpdateSink};
use host::AppClient;
pub(super) use host::{ServerDelegationHost, WorkspaceChats};
use permission::ServerPermissionBroker;
use ports::{Client, Conversations, Limits};
use services::AgentServices;
#[cfg(test)]
use wire::adapter_package;
pub(super) use wire::{harness_error_response, map_runtime_status, map_steering_capability};
const MAX_DEFERRED_AGENT_REQUESTS: usize = 64;

pub(super) struct AgentRuntimeBridge {
    outbound: OutboundSink,
    permission_broker: Arc<ServerPermissionBroker>,
    forwarders: Arc<AgentUpdateForwarders>,
    response_tasks: StdMutex<Option<DeferredResponseTasks>>,
    regular_lane: DeferredLane,
    conversation: Arc<ConversationRunCoordinator>,
    attention: Arc<Attention>,
    services: AgentServices,
}

/// What a bridge is assembled from, once its registry exists.
struct BridgeParts {
    outbound: OutboundSink,
    client: Arc<dyn Client>,
    attribution: SessionAttribution,
    permission_broker: Arc<ServerPermissionBroker>,
    registry: Arc<AgentRegistry>,
    regular_limit: usize,
    model_catalog: Arc<ModelCatalogService>,
    limits: Limits,
}

/// The model catalog Core runs on: persisted under `app_home`, with ACP's
/// feature names kept where older builds read them.
fn model_catalog(app_home: &std::path::Path) -> ModelCatalogService {
    ModelCatalogService::load_default(Some(app_home), ottam_acp::is_acp_feature_name)
}

impl AgentRuntimeBridge {
    /// `app_home` is the Ottam home Core resolved at startup, the database's.
    pub(super) fn new(
        outbound: OutboundSink,
        client_link: ClientLink,
        app_home: &std::path::Path,
    ) -> Arc<Self> {
        Self::new_with_limits(
            outbound,
            client_link,
            MAX_DEFERRED_AGENT_REQUESTS,
            Arc::new(model_catalog(app_home)),
            Some(app_home.to_path_buf()),
        )
    }

    fn new_with_limits(
        outbound: OutboundSink,
        client_link: ClientLink,
        regular_limit: usize,
        model_catalog: Arc<ModelCatalogService>,
        app_home: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        let attribution = SessionAttribution::new(Limits::PRODUCTION);
        let client = AppClient::new(outbound.clone(), client_link);
        let permission_broker = Arc::new(ServerPermissionBroker::new(
            client.clone(),
            attribution.clone(),
        ));
        // Core chooses the harness providers; the registry only sees the factory.
        let registry = Arc::new(AgentRegistry::built_in(
            Arc::new(CoreAdapterFactory),
            AdapterServices {
                permission_broker: permission_broker.clone(),
            },
            app_home,
        ));
        Self::assemble(BridgeParts {
            outbound,
            client,
            attribution,
            permission_broker,
            registry,
            regular_limit,
            model_catalog,
            limits: Limits::PRODUCTION,
        })
    }

    fn assemble(parts: BridgeParts) -> Arc<Self> {
        let BridgeParts {
            outbound,
            client,
            attribution,
            permission_broker,
            registry,
            regular_limit,
            model_catalog,
            limits,
        } = parts;
        let regular_lane = DeferredLane::new(regular_limit);
        let attention = Attention::new(outbound.clone());
        let attention_port: Arc<dyn ports::Attention> = attention.clone();
        let plan_usage = services::plan_usage_service(Arc::clone(&registry), &outbound);
        let conversation: Arc<ConversationRunCoordinator> = Arc::new_cyclic(
            |conversation: &std::sync::Weak<ConversationRunCoordinator>| {
                let update_sink: std::sync::Weak<dyn ConversationUpdateSink> = conversation.clone();
                let forwarders = Arc::new(AgentUpdateForwarders::new(
                    client.clone(),
                    update_sink,
                    attribution.clone(),
                ));
                ConversationRunCoordinator::new(
                    CoordinatorParts {
                        registry: Arc::clone(&registry),
                        client,
                        attention: Arc::clone(&attention_port),
                        plan_usage,
                        limits,
                        regular_lane: regular_lane.clone(),
                        forwarders,
                        attribution,
                    },
                    permission_broker.clone(),
                    conversation.clone(),
                )
            },
        );
        permission_broker.bind_follow_ups(&conversation);
        permission_broker.bind_attention(&attention_port);
        let replay_coordinator = Arc::downgrade(&conversation);
        registry.set_replay_live_work_guard(Arc::new(move |agent| {
            replay_coordinator
                .upgrade()
                .is_none_or(|coordinator| coordinator.agent_has_live_work(&agent.0))
        }));
        let forwarders = conversation.forwarders();
        let services = AgentServices::new(Arc::clone(&registry), outbound.clone(), model_catalog);
        Arc::new(Self {
            outbound: outbound.clone(),
            permission_broker,
            forwarders,
            response_tasks: StdMutex::new(Some(DeferredResponseTasks::new(
                outbound.clone(),
                "agent response",
            ))),
            regular_lane,
            conversation,
            attention,
            services,
        })
    }

    #[cfg(test)]
    fn new_with_registry(
        outbound: OutboundSink,
        client_link: ClientLink,
        registry: AgentRegistry,
    ) -> Arc<Self> {
        Self::new_with_registry_and_regular_limit(
            outbound,
            client_link,
            registry,
            MAX_DEFERRED_AGENT_REQUESTS,
        )
    }

    #[cfg(test)]
    fn new_with_registry_and_regular_limit(
        outbound: OutboundSink,
        client_link: ClientLink,
        registry: AgentRegistry,
        regular_limit: usize,
    ) -> Arc<Self> {
        let attribution = SessionAttribution::new(Limits::TEST);
        let client = AppClient::new(outbound.clone(), client_link);
        let permission_broker = Arc::new(ServerPermissionBroker::new(
            client.clone(),
            attribution.clone(),
        ));
        Self::assemble(BridgeParts {
            outbound,
            client,
            attribution,
            permission_broker,
            registry: Arc::new(registry),
            regular_limit,
            model_catalog: Arc::new(ModelCatalogService::load(None)),
            limits: Limits::TEST,
        })
    }

    /// `chat` as the coordinator sees it.
    fn conversations(&self, chat: ChatService) -> Conversations {
        host::conversations(chat, self.outbound.clone())
    }

    pub(super) fn registry(&self) -> Arc<AgentRegistry> {
        self.services.registry()
    }

    pub(super) fn runtime_probes(&self) -> services::RuntimeProbeSweep {
        self.services.runtime_probes()
    }

    pub(super) fn runtime_install_service(
        &self,
    ) -> Result<Arc<RuntimeInstallService>, HarnessError> {
        self.services.runtime_install_service()
    }

    pub(super) fn agent_install_service(&self) -> Arc<AgentInstallService> {
        self.services.agent_install_service()
    }

    pub(super) fn adapter_install_state(
        &self,
        definition: &AgentDefinition,
    ) -> AgentAdapterInstallState {
        self.services.adapter_install_state(definition)
    }

    /// See [`AgentServices::reconcile_upgrades`].
    pub(crate) fn reconcile_upgrades(&self) {
        self.services.reconcile_upgrades();
    }

    pub(super) fn annotate_upgrades(
        &self,
        definition: &AgentDefinition,
        package: Option<&mut AgentAdapterPackage>,
        runtime: &mut AgentRuntimeStatus,
        runtime_update: Option<&AgentUpdateStatus>,
    ) {
        self.services
            .annotate_upgrades(definition, package, runtime, runtime_update);
    }

    pub(super) fn managed_runtime_update(&self) -> Option<AgentUpdateStatus> {
        self.services.managed_runtime_update()
    }

    fn sign_in_service(&self) -> Result<Arc<AgentSignInService>, HarnessError> {
        self.services.sign_in_service()
    }

    pub(super) fn model_catalog(&self) -> Arc<ModelCatalogService> {
        self.services.model_catalog()
    }

    pub(super) fn plan_usage(&self) -> &Arc<ottam_agent::PlanUsageService> {
        self.conversation.plan_usage()
    }

    /// Which conversations want the user. Anything outside the bridge holds
    /// it weakly, since it holds an outbound sink.
    pub(super) fn attention(&self) -> &Arc<Attention> {
        &self.attention
    }

    /// Give every session the run coordinator opens from now on the servers
    /// on for its workspace.
    pub(super) fn install_mcp(&self, service: ottam_mcp::McpService) {
        self.conversation.install_session_tools(Arc::new(service));
    }

    /// Give delegation the chats of any workspace, the database named agents
    /// are kept in, and worktrees for isolated children, without which a
    /// worktree delegation is refused.
    pub(super) fn install_delegation(
        &self,
        chats: WorkspaceChats,
        database: Database,
        worktrees: Option<WorktreeHost>,
    ) {
        let host = ServerDelegationHost {
            chats,
            outbound: self.outbound.clone(),
            database,
            worktrees,
        };
        self.conversation
            .install_delegation(Arc::new(host), self.services.model_catalog());
    }

    /// What the proxy's `ottam` path answers with.
    pub(super) fn ottam_tools(&self) -> Arc<dyn ottam_orchestrator::Orchestrator> {
        self.conversation.ottam_tools()
    }

    /// Continue on a note card: deliver the conversation's waiting notes.
    pub(super) async fn continue_delegation(
        &self,
        chat: &ChatService,
        conversation_id: &ConversationID,
    ) -> Result<ottam_protocol::ConversationContinueDelegationResult, CoreError> {
        let delivered = self
            .conversation
            .continue_delegation(&self.conversations(chat.clone()), conversation_id)
            .await?;
        Ok(ottam_protocol::ConversationContinueDelegationResult { run: delivered.run })
    }

    /// Send to Parent in a child: its deferred reports wake its parent.
    pub(super) async fn send_to_parent(
        &self,
        chat: &ChatService,
        workspace_id: &ottam_protocol::WorkspaceID,
        conversation_id: &ConversationID,
    ) -> Result<ottam_protocol::ConversationSendToParentResult, CoreError> {
        let delivered = self
            .conversation
            .send_to_parent(
                &self.conversations(chat.clone()),
                workspace_id,
                conversation_id,
            )
            .await?;
        Ok(ottam_protocol::ConversationSendToParentResult { run: delivered.run })
    }

    /// Where MCP servers' questions go: the same question panel as agents'.
    pub(super) fn question_broker(&self) -> Arc<dyn HarnessPermissionBroker> {
        self.permission_broker.clone()
    }

    /// Finds the turn a `computer` call belongs to, for the consent gate.
    pub(super) fn consent_runs(&self) -> Arc<dyn super::computer_use::ConsentRuns> {
        self.conversation.consent_runs()
    }

    /// Give the bridge the terminal capability a `clientTerminal` sign-in needs.
    /// Called once, when the terminal manager is built.
    pub(super) fn install_sign_in(&self, terminals: Arc<dyn AuthTerminalHost>) {
        let outbound = self.outbound.clone();
        let events: AuthEventSink = Arc::new(move |params: AgentSignInEventParams| {
            if params.phase == ottam_protocol::AgentAuthPhase::Succeeded {
                services::notify_engine_changed(&outbound, &AgentId::new(&params.agent_id.0));
            }
            let notification = ProtocolNotification::new(METHOD_AGENT_SIGN_IN_EVENT, params);
            if let Ok(value) = serde_json::to_value(notification) {
                let _ = outbound.notify(value);
            }
        });
        // A sign-in succeeding makes any auth-required probe failure stale, so
        // the catalog forgets its backoff and probes again right away — that
        // is what fills the model picker minutes instead of half an hour after
        // the user logs in.
        let catalog = self.model_catalog();
        let registry = self.registry();
        let signed_in: SignedInSink = Arc::new(move |agent_id| {
            let agent = ottam_agent::AgentId(agent_id.0.clone());
            catalog.forget_attempt(&agent);
            catalog.forget_auth_state(&agent);
            catalog.forget_live_observations(&agent);
            registry.forget_probed_auth(&agent);
            catalog.spawn_probe(&registry, &agent);
        });
        let service = Arc::new(AgentSignInService::new(
            self.registry(),
            terminals,
            events,
            Some(signed_in),
        ));
        self.registry().set_replay_sign_in_service(&service);
        self.services.install_sign_in_service(service);
    }

    pub(super) fn set_client_supports_permissions(&self, supported: bool) {
        self.permission_broker.set_supported(supported);
    }

    pub(super) fn set_client_supports_questions(&self, supported: bool) {
        self.permission_broker.set_questions_supported(supported);
    }

    fn reap_finished_responses(&self) {
        if let Some(tasks) = self
            .response_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            tasks.reap_finished();
        }
    }

    pub(super) fn spawn_response<F>(&self, origin: ConnectionId, request_id: RequestID, future: F)
    where
        F: Future<Output = Value> + Send + 'static,
    {
        self.reap_finished_responses();
        let Ok(permit) = self.regular_lane.try_acquire() else {
            let error = HarnessError::new(
                HarnessErrorKind::Internal,
                "agent request queue is saturated",
            );
            // Callers return no response, so `handle_request` logs nothing:
            // the rejection records its own outcome.
            let response = harness_error_response(request_id, error);
            super::responses::log_completion(&response, std::time::Duration::ZERO, None);
            let _ = self.outbound.respond(origin, response);
            return;
        };
        if let Some(tasks) = self
            .response_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            tasks.spawn_admitted(origin, permit, future);
        }
    }

    #[cfg(test)]
    pub(super) async fn ensure_forwarder(
        self: &Arc<Self>,
        adapter: Arc<dyn ottam_agent::HarnessAdapter>,
    ) {
        self.forwarders.ensure(adapter).await;
    }

    #[cfg(test)]
    async fn flush_forwarder(&self, agent_id: &AgentId) {
        self.forwarders.flush(agent_id).await;
    }

    /// Refuse a resend to an engine known to be signed out, before any row
    /// changes hands. Allowed through, the retry would supersede the failed
    /// input, start a run, and fail the same way a moment later — one more
    /// failed row and one more run per press. The failed input stays as it is
    /// and is re-offered once the user signs in, the same shape as the
    /// `runAlreadyActive` refusal.
    ///
    /// Only a `failed` input that targeted a run is checked: a `deliveryUnknown`
    /// retry is the user resolving an ambiguity, and the engine's sign-in state
    /// is not evidence either way about that. An engine with no adapter up is
    /// `unknown`, not signed out; only a login this generation saw lapse counts.
    pub(super) async fn refuse_resend_while_signed_out(
        &self,
        chat: &ChatService,
        conversation_id: &ConversationID,
        run_input_id: &ConversationRunInputID,
    ) -> Result<(), CoreError> {
        let input = chat.run_input(conversation_id, run_input_id).await?;
        if input.status != RunInputStatus::Failed {
            return Ok(());
        }
        let Some(run_id) = input.target_run_id.as_ref() else {
            return Ok(());
        };
        let run = chat.conversation_run(conversation_id, run_id).await?;
        let agent_id = AgentId(run.engine_id.0.clone());
        let Ok(status) = self.registry().cached_status(&agent_id).await else {
            return Ok(());
        };
        if status.auth_state != HarnessAuthState::Missing {
            return Ok(());
        }
        let name = self
            .registry()
            .definition(&agent_id)
            .map(|definition| definition.presentation.product_name.to_string())
            .unwrap_or_else(|_| run.engine_id.0.clone());
        Err(CoreError::new(
            "authRequired",
            format!("{name} is signed out; sign in before sending this message again"),
        )
        .recoverable(true))
    }

    pub(super) async fn start_conversation_run(
        self: &Arc<Self>,
        params: ConversationStartRunParams,
        chat: ChatService,
        working_root: PathBuf,
        project_id: Option<ProjectID>,
    ) -> Result<ConversationStartRunResult, CoreError> {
        self.reap_finished_responses();
        self.services
            .retry_failed_upgrades(&AgentId::new(&params.engine_id.0));
        self.conversation
            .start_conversation_run(params, self.conversations(chat), working_root, project_id)
            .await
    }

    pub(super) async fn steer_conversation_run(
        self: &Arc<Self>,
        params: ConversationSteerRunParams,
        chat: ChatService,
        working_root: PathBuf,
        project_id: Option<ProjectID>,
    ) -> Result<ConversationSteerRunResult, CoreError> {
        self.reap_finished_responses();
        self.conversation
            .steer_conversation_run(params, self.conversations(chat), working_root, project_id)
            .await
    }

    pub(super) async fn stop_background_task(
        &self,
        params: &ConversationStopBackgroundTaskParams,
    ) -> Result<ConversationStopBackgroundTaskResult, HarnessError> {
        self.conversation
            .stop_background_task(
                &params.workspace_id,
                &params.conversation_id,
                &params.run_id,
                &params.async_task_id,
            )
            .await
    }

    pub(super) async fn set_conversation_mode(
        &self,
        chat: &ChatService,
        params: &ConversationSetModeParams,
    ) -> Result<ConversationSetModeResult, CoreError> {
        self.conversation
            .set_conversation_mode(&self.conversations(chat.clone()), params)
            .await
    }

    pub(super) async fn cancel_conversation_run(
        &self,
        chat: &ChatService,
        conversation_id: &ConversationID,
        run_id: &ConversationRunID,
    ) -> Result<ConversationCancelRunResult, CoreError> {
        let chat = self.conversations(chat.clone());
        let result = self
            .conversation
            .cancel_conversation_run(&chat, conversation_id, run_id)
            .await?;
        // Stopping a parent's turn stops the children it delegated to.
        self.conversation.stop_children(&chat, conversation_id).await;
        Ok(result)
    }

    pub(super) async fn cancel_project_runs(
        &self,
        workspace_id: &WorkspaceID,
        project_id: &ProjectID,
    ) {
        self.conversation
            .cancel_project_runs(workspace_id, project_id)
            .await;
    }

    pub(super) async fn cancel_conversations_runs(&self, conversations: &[ConversationID]) {
        self.conversation.cancel_conversations_runs(conversations).await;
    }

    /// Whether a run of the conversation is under way.
    pub(super) async fn is_conversation_working(&self, conversation: &ConversationID) -> bool {
        self.conversation.has_active_run(conversation).await
    }

    #[cfg(test)]
    async fn reserve_followup_launch(
        &self,
        chat: &ChatService,
        conversation_id: &ConversationID,
        input_id: &ottam_protocol::ConversationRunInputID,
        engine_id: &ottam_protocol::EngineID,
    ) -> Result<(tokio::sync::OwnedSemaphorePermit, AgentId), CoreError> {
        self.conversation
            .reserve_followup_launch(
                &self.conversations(chat.clone()),
                conversation_id,
                input_id,
                engine_id,
            )
            .await
    }

    /// Deletes a conversation, and its delegated children if `children`
    /// says so; kept ones stop working. Also returns the worktrees released
    /// with the last conversation working in them. With `confirmed`, refuses
    /// a delete that would release any other worktree.
    pub(super) async fn delete_conversation_with_children(
        &self,
        chat: &ChatService,
        workspace_id: &WorkspaceID,
        conversation_id: &ConversationID,
        children: ottam_protocol::ConversationDeleteChildren,
        confirmed: Option<&[ottam_protocol::ProjectSourceID]>,
    ) -> Result<
        (
            ConversationDeleteResult,
            Vec<ottam_storage::repositories::ReleasedWorktree>,
        ),
        CoreError,
    > {
        let children = match children {
            ottam_protocol::ConversationDeleteChildren::Keep => {
                ottam_orchestrator::ChildrenOnDelete::Keep
            }
            ottam_protocol::ConversationDeleteChildren::Delete => {
                ottam_orchestrator::ChildrenOnDelete::Delete
            }
        };
        let (chat, released) =
            host::conversations_for_delete(chat.clone(), self.outbound.clone());
        let result = self
            .conversation
            .delete_with_children(
                &chat,
                workspace_id,
                conversation_id,
                children,
                confirmed,
            )
            .await?;
        Ok((result, released.take()))
    }

    pub(super) async fn shutdown(&self) {
        // First, so npm's process-group kill overlaps the rest of shutdown.
        self.services.cancel_installs();
        self.permission_broker.cancel_all();
        self.conversation.shutdown_runs().await;
        // After the runs, whose ends no longer settle anything.
        self.attention().shutdown();
        let response_tasks = self
            .response_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(response_tasks) = response_tasks {
            response_tasks.shutdown().await;
        }
        self.forwarders.shutdown().await;
        self.conversation.forget_sessions();
        if let Err(error) = self.registry().shutdown_all().await {
            tracing::warn!(error = %error, "agent registry shutdown failed");
        }
    }
}

#[cfg(test)]
mod tests;
