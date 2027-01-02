//! Core's side of the run coordinator's interfaces (`ports.rs`): the chat
//! service and its live transcript, the connected app, attention, and
//! worktrees.

use super::conversation_recorder::ConversationRecorder;
use super::ports::{
    self, ActiveSession, AskInfo, BeginRunRecord, Client, CloseRecorder, ConfirmedSelection,
    ConversationReader, Conversations, DelegatedChild, DelegationHost, DelegationStore, Ended,
    HeldCheckout, HistoryReplayText, InputOutcome, InterruptRunRecord, NamedAgent, NewChild,
    PreparedSteerRecord, PutBack, RunRecorder, RunStore, Settle, SoleRemoval, WaitingNote,
    WorktreeWork, Worktrees,
};
use crate::core_error::CoreError;
use crate::git::run_blocking;
use crate::server::attention::Attention;
use crate::server::chat::{ChatService, NewWorktreeSource};
use crate::server::client_link::{ClientLink, ClientResponse};
use crate::server::outbound::OutboundSink;
use crate::server::worktrees::WorktreeHost;
use async_trait::async_trait;
use futures::future::BoxFuture;
use ottam_git::git;
use ottam_protocol::{
    AgentAskQuestionParams, AgentAskQuestionResult, AgentPermissionOutcome, AgentQuestionOutcome,
    AgentRequestPermissionParams, AgentRequestPermissionResult, AgentSessionID, AgentStopReason,
    AgentUpdate, ConversationAttachmentID, ConversationCreateResult, ConversationDetail,
    ConversationEventDeltaParams, ConversationEventKind, ConversationHistoryReplay, ConversationID,
    ConversationInitialMessage, ConversationListChangedParams, ConversationMessageID,
    ConversationRunID, ConversationRunInput, ConversationRunInputID, ConversationRunStatus,
    ConversationRunSummary, ConversationRunUsage, DelegationNote, EngineID, ProjectID,
    ProjectSourceID, ProtocolNotification, SessionOrigin, WorkingRootSelection, WorkingRootSummary,
    WorkspaceID, WorktreeRemoval, WorktreeSummary, METHOD_AGENT_ASK_QUESTION,
    METHOD_AGENT_REQUEST_PERMISSION, METHOD_CONVERSATION_EVENT_DELTA,
    METHOD_CONVERSATION_LIST_CHANGED,
};
use ottam_storage::models::{AgentSessionId, DeliveryMode, ManagedWorktree};
use ottam_storage::repositories::{NamedAgentRepository, ReleasedWorktree};
use ottam_storage::Database;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, Mutex as StdMutex};

/// A workspace's chat service as the coordinator sees it, publishing what a
/// run records on `outbound`.
pub(in crate::server) fn conversations(chat: ChatService, outbound: OutboundSink) -> Conversations {
    conversations_for_delete(chat, outbound).0
}

/// [`conversations`], and the worktrees deletes made through it release.
/// They are kept as each delete's own transaction returned them: once it
/// commits, no read that could fail stands between them and their removal.
pub(super) fn conversations_for_delete(
    chat: ChatService,
    outbound: OutboundSink,
) -> (Conversations, ReleasedWorktrees) {
    let released = ReleasedWorktrees::default();
    let store = Arc::new(ChatStore {
        chat,
        outbound,
        released: released.clone(),
    });
    (
        Conversations {
            runs: store.clone(),
            delegation: store.clone(),
            reader: store,
        },
        released,
    )
}

#[derive(Clone, Default)]
pub(super) struct ReleasedWorktrees(Arc<StdMutex<Vec<ReleasedWorktree>>>);

impl ReleasedWorktrees {
    fn add(&self, released: Vec<ReleasedWorktree>) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(released);
    }

    pub(super) fn take(&self) -> Vec<ReleasedWorktree> {
        std::mem::take(
            &mut *self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }
}

struct ChatStore {
    chat: ChatService,
    outbound: OutboundSink,
    released: ReleasedWorktrees,
}

#[async_trait]
impl RunStore for ChatStore {
    async fn begin_run(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
        model_id: Option<String>,
        mode_id: Option<String>,
        thought_level_id: Option<String>,
        input: &ConversationRunInputID,
    ) -> Result<BeginRunRecord, CoreError> {
        self.chat
            .begin_run(
                conversation,
                engine,
                model_id,
                mode_id,
                thought_level_id,
                input,
            )
            .await
    }

    async fn ensure_delivery_resolved(
        &self,
        conversation: &ConversationID,
    ) -> Result<(), CoreError> {
        self.chat.ensure_delivery_resolved(conversation).await
    }

    async fn begin_autonomous_run(
        &self,
        conversation: &ConversationID,
        continues: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError> {
        self.chat
            .begin_autonomous_run(conversation, continues)
            .await
    }

    fn open_recorder(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
    ) -> (Arc<dyn RunRecorder>, CloseRecorder) {
        let (handle, owner) = ConversationRecorder::spawn(
            self.chat.clone(),
            conversation.clone(),
            run.clone(),
            project,
            self.outbound.clone(),
        );
        let recorder = Arc::new(handle.clone());
        (
            recorder,
            Box::new(move || Box::pin(async move { owner.close(&handle).await })),
        )
    }

    async fn mark_run_running(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError> {
        self.chat
            .mark_run_running(conversation, run, session, origin)
            .await
            .map(drop)
    }

    async fn update_run_session(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError> {
        self.chat
            .update_run_session(conversation, run, session, origin)
            .await
            .map(drop)
    }

    async fn finalize_run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        status: ConversationRunStatus,
        stop_reason: Option<AgentStopReason>,
        error: Value,
    ) -> Result<(), CoreError> {
        self.chat
            .finalize_run(conversation, run, status, stop_reason, error)
            .await
            .map(drop)
    }

    async fn interrupt_after_cancel(
        &self,
        conversation: &ConversationID,
        interrupted: &ConversationRunID,
        pending_input: &ConversationRunInputID,
    ) -> Result<InterruptRunRecord, CoreError> {
        self.chat
            .interrupt_after_cancel(conversation, interrupted, pending_input)
            .await
    }

    async fn prepare_steer(
        &self,
        conversation: &ConversationID,
        expected_run: &ConversationRunID,
        message: String,
        attachments: Vec<ConversationAttachmentID>,
        idempotency_key: String,
    ) -> Result<PreparedSteerRecord, CoreError> {
        self.chat
            .prepare_steer(
                conversation,
                expected_run,
                message,
                attachments,
                idempotency_key,
            )
            .await
    }

    async fn mark_steer_sending(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        run: &ConversationRunID,
    ) -> Result<ConversationRunInput, CoreError> {
        self.chat
            .mark_input_sending(conversation, input, run, DeliveryMode::NativeSteer)
            .await
    }

    async fn settle_input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        outcome: InputOutcome,
    ) -> Result<ConversationRunInput, CoreError> {
        match outcome {
            InputOutcome::Delivered => self.chat.mark_input_delivered(conversation, input).await,
            InputOutcome::Undelivered => {
                self.chat.mark_input_undelivered(conversation, input).await
            }
            InputOutcome::Unknown => {
                self.chat
                    .mark_input_delivery_unknown(conversation, input)
                    .await
            }
            InputOutcome::Failed { reason } => {
                self.chat
                    .mark_input_failed(conversation, input, reason)
                    .await
            }
        }
    }

    async fn resolve_input_after_launch_failure(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        reason: String,
    ) -> Result<bool, CoreError> {
        self.chat
            .resolve_input_after_launch_failure(conversation, input, reason)
            .await
    }

    async fn mark_run_history_seeded(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        replay: Option<&ConversationHistoryReplay>,
    ) -> Result<bool, CoreError> {
        self.chat
            .mark_run_history_seeded(conversation, run, replay)
            .await
    }

    async fn unmark_run_history_seeded(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<(), CoreError> {
        self.chat.unmark_run_history_seeded(conversation, run).await
    }

    async fn record_session_mode(&self, session: &str, mode_id: &str) -> Result<(), CoreError> {
        self.chat
            .record_session_mode(AgentSessionId::try_from(session)?, mode_id)
            .await
    }

    async fn record_run_events(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
        events: Vec<(ConversationEventKind, Value)>,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError> {
        self.chat
            .record_run_events(conversation, run, project, events)
            .await
    }

    async fn record_turn_usage(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
        usage: ConversationRunUsage,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError> {
        self.chat
            .record_turn_usage(conversation, run, project, usage)
            .await
    }

    async fn record_task_lifecycle(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        update: AgentUpdate,
    ) -> Result<(), CoreError> {
        self.chat
            .record_task_lifecycle(conversation, run, update)
            .await
    }

    async fn record_task_lost(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        tool_call_id: Option<String>,
        async_task_id: Option<String>,
    ) -> Result<(), CoreError> {
        self.chat
            .record_task_lost(conversation, run, tool_call_id, async_task_id)
            .await
    }

    async fn delete_conversation(&self, conversation: &ConversationID) -> Result<(), CoreError> {
        self.released
            .add(self.chat.delete_conversation(conversation).await?);
        Ok(())
    }

    async fn run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError> {
        self.chat.conversation_run(conversation, run).await
    }
}

#[async_trait]
impl DelegationStore for ChatStore {
    async fn create_child(
        &self,
        working_root: WorkingRootSelection,
        title: String,
        message: ConversationInitialMessage,
        checkout: Option<&HeldCheckout>,
        child: NewChild,
    ) -> Result<ConversationCreateResult, CoreError> {
        let worktree = checkout.map(|held| NewWorktreeSource {
            canonical_path: held.canonical_path.clone(),
            worktree: ManagedWorktree {
                branch: held.worktree.branch.clone(),
                base_commit: held.worktree.base_commit.clone(),
                base_ref: held.base_ref.clone(),
            },
        });
        self.chat
            .create_conversation(
                working_root,
                Vec::new(),
                Some(title),
                Some(message),
                worktree,
                Some(child),
            )
            .await
    }

    async fn forget_delegation_key(&self, child: &ConversationID) -> Result<(), CoreError> {
        self.chat.forget_delegation_key(child).await
    }

    async fn parent_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<ConversationID>, CoreError> {
        self.chat.parent_of(conversation).await
    }

    async fn delegation_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<(ConversationID, String)>, CoreError> {
        self.chat.delegation_of(conversation).await
    }

    async fn children(&self, parent: &ConversationID) -> Result<Vec<DelegatedChild>, CoreError> {
        self.chat.children(parent).await
    }

    async fn post_note(
        &self,
        conversation: &ConversationID,
        note: &DelegationNote,
        report: String,
        delivered: bool,
    ) -> Result<(), CoreError> {
        self.chat
            .post_note(conversation, note, report, delivered)
            .await
    }

    async fn post_note_delivery(
        &self,
        parent: &ConversationID,
        body: String,
        carried: &[WaitingNote],
    ) -> Result<ConversationRunInput, CoreError> {
        self.chat.post_note_delivery(parent, body, carried).await
    }

    async fn note_delivery_carried(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<Option<Vec<ConversationMessageID>>, CoreError> {
        self.chat.note_delivery_carried(conversation, input).await
    }

    async fn waiting_notes(&self, parent: &ConversationID) -> Result<Vec<WaitingNote>, CoreError> {
        self.chat.waiting_notes(parent).await
    }

    async fn mark_notes_delivered(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.chat.mark_notes_delivered(notes).await
    }

    async fn undefer_notes(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.chat.undefer_notes(notes).await
    }

    async fn restore_notes(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.chat.restore_notes(notes).await
    }

    async fn hold_notes_for_user(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.chat.hold_notes_for_user(notes).await
    }

    async fn return_notes(
        &self,
        notes: &[WaitingNote],
        put_back: PutBack,
    ) -> Result<(), CoreError> {
        self.chat.return_notes(notes, put_back).await
    }

    async fn worktrees_released_by(
        &self,
        conversations: &[ConversationID],
    ) -> Result<Vec<(ProjectSourceID, String)>, CoreError> {
        self.chat.worktrees_released_by(conversations).await
    }

    async fn worktree_removed(&self, source: &ProjectSourceID) -> Option<bool> {
        self.chat.worktree_removed(source).await
    }
}

#[async_trait]
impl ConversationReader for ChatStore {
    async fn detail(&self, conversation: &ConversationID) -> Result<ConversationDetail, CoreError> {
        self.chat.conversation_detail(conversation).await
    }

    async fn title(&self, conversation: &ConversationID) -> Result<String, CoreError> {
        self.chat.conversation_title(conversation).await
    }

    async fn always_allow_tool_actions(
        &self,
        conversation: &ConversationID,
    ) -> Result<bool, CoreError> {
        self.chat.always_allow_tool_actions(conversation).await
    }

    async fn working_root(
        &self,
        conversation: &ConversationID,
    ) -> Result<WorkingRootSummary, CoreError> {
        self.chat.working_root(conversation).await
    }

    async fn input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<ConversationRunInput, CoreError> {
        self.chat.run_input(conversation, input).await
    }

    async fn recent_runs(
        &self,
        conversation: &ConversationID,
        limit: u32,
    ) -> Result<Vec<ConversationRunSummary>, CoreError> {
        Ok(self
            .chat
            .list_runs(conversation, Some(limit), None)
            .await?
            .runs)
    }

    async fn resumable_session(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
    ) -> Result<Option<(AgentSessionID, ConfirmedSelection)>, CoreError> {
        self.chat.resumable_session(conversation, engine).await
    }

    async fn active_session(
        &self,
        conversation: &ConversationID,
        named: Option<&AgentSessionID>,
    ) -> Result<Option<ActiveSession>, CoreError> {
        let session = self.chat.active_agent_session(conversation, named).await?;
        Ok(session.map(|session| ActiveSession {
            id: session.id.to_string(),
            engine_id: session.engine_id,
            external_session_id: session.external_session_id,
            current_mode_id: session.current_mode_id,
            context_usage: session.context_usage,
        }))
    }

    async fn harness_sessions(
        &self,
        conversation: &ConversationID,
    ) -> Result<Vec<(EngineID, AgentSessionID)>, CoreError> {
        self.chat.harness_sessions(conversation).await
    }

    async fn session_needs_history(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
    ) -> Result<bool, CoreError> {
        self.chat
            .session_needs_history(conversation, run, session)
            .await
    }

    async fn history_replay(
        &self,
        conversation: &ConversationID,
        message: &ConversationMessageID,
    ) -> Result<Option<HistoryReplayText>, CoreError> {
        self.chat.history_replay(conversation, message).await
    }

    async fn history_page(
        &self,
        conversation: &ConversationID,
        before: Option<u64>,
        limit: usize,
    ) -> Result<String, CoreError> {
        self.chat.history_page(conversation, before, limit).await
    }

    async fn tool_output(
        &self,
        conversation: &ConversationID,
        tool_call_id: &str,
        offset: u64,
    ) -> Result<String, CoreError> {
        self.chat
            .tool_output(conversation, tool_call_id, offset)
            .await
    }

    async fn final_report(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError> {
        self.chat.final_report(conversation, run).await
    }

    async fn final_preview(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError> {
        self.chat.final_preview(conversation, run).await
    }
}

/// The connected app over the JSONL protocol.
pub(super) struct AppClient {
    outbound: OutboundSink,
    link: ClientLink,
}

impl AppClient {
    pub(super) fn new(outbound: OutboundSink, link: ClientLink) -> Arc<Self> {
        Arc::new(Self { outbound, link })
    }

    async fn ask<T: DeserializeOwned>(&self, method: &str, ask: &impl Serialize) -> Option<T> {
        let params = serde_json::to_value(ask).ok()?;
        match self.link.request(method, params).await.ok()? {
            ClientResponse::Success { result, .. } => serde_json::from_value(result).ok(),
            ClientResponse::Error { .. } => None,
        }
    }
}

#[async_trait]
impl Client for AppClient {
    fn event_delta(&self, delta: ConversationEventDeltaParams) {
        send_conversation_notification(&self.outbound, delta);
    }

    fn conversations_changed(&self, workspace: &WorkspaceID) {
        let notification = ProtocolNotification::new(
            METHOD_CONVERSATION_LIST_CHANGED,
            ConversationListChangedParams {
                workspace_id: workspace.clone(),
            },
        );
        if let Ok(value) = serde_json::to_value(notification) {
            let _ = self.outbound.notify(value);
        }
    }

    async fn ask_permission(&self, ask: &AgentRequestPermissionParams) -> AgentPermissionOutcome {
        self.ask::<AgentRequestPermissionResult>(METHOD_AGENT_REQUEST_PERMISSION, ask)
            .await
            .map_or(AgentPermissionOutcome::Cancelled, |result| result.outcome)
    }

    async fn ask_question(&self, ask: &AgentAskQuestionParams) -> AgentQuestionOutcome {
        self.ask::<AgentAskQuestionResult>(METHOD_AGENT_ASK_QUESTION, ask)
            .await
            .map_or(AgentQuestionOutcome::Cancelled, |result| result.outcome)
    }
}

pub(super) fn send_conversation_notification(
    outbound: &OutboundSink,
    params: ConversationEventDeltaParams,
) {
    let notification = ProtocolNotification::new(METHOD_CONVERSATION_EVENT_DELTA, params);
    if let Ok(value) = serde_json::to_value(notification) {
        let _ = outbound.notify(value);
    }
}

impl ports::Attention for Attention {
    fn is_focused(&self, conversation: &ConversationID) -> bool {
        Attention::is_focused(self, conversation)
    }

    fn has_candidate(&self, conversation: &ConversationID) -> bool {
        Attention::has_candidate(self, conversation)
    }

    fn run_ended(&self, conversation: &ConversationID, ended: Option<Ended>) {
        Attention::run_ended(self, conversation, ended);
    }

    fn settle(
        &self,
        conversation: &ConversationID,
        check: Box<dyn FnOnce() -> BoxFuture<'static, Settle> + Send>,
    ) {
        Attention::settle(self, conversation, check);
    }

    fn forget_conversation(&self, conversation: &ConversationID) {
        Attention::forget_conversation(self, conversation);
    }

    fn begin_ask(&self, ask: AskInfo) -> Box<dyn Send + Sync> {
        Box::new(Attention::begin_ask(self, ask))
    }
}

fn worktree_work(path: &str, worktree: &WorktreeSummary) -> Result<WorktreeWork, CoreError> {
    let changes = git::worktree_changes(path, &worktree.branch, &worktree.base_commit)?;
    Ok(WorktreeWork {
        uncommitted: changes.uncommitted,
        branch_commits: changes.branch_commits,
        unbranched_commits: changes.unbranched_commits,
    })
}

#[async_trait]
impl Worktrees for WorktreeHost {
    async fn checkout(
        &self,
        workspace: &WorkspaceID,
        project: &ProjectID,
        head_path: String,
        message: String,
    ) -> Result<HeldCheckout, CoreError> {
        WorktreeHost::checkout(self, workspace, project, head_path, message).await
    }

    async fn discard(&self, held: HeldCheckout) {
        WorktreeHost::discard(self, held).await;
    }

    async fn work(
        &self,
        path: &str,
        worktree: &WorktreeSummary,
    ) -> Result<WorktreeWork, CoreError> {
        let (path, worktree) = (path.to_owned(), worktree.clone());
        run_blocking("worktreeStatus", move || worktree_work(&path, &worktree)).await
    }

    async fn work_unmerged_into(
        &self,
        path: &str,
        worktree: &WorktreeSummary,
        parent_path: &str,
    ) -> Result<(WorktreeWork, bool), CoreError> {
        let (path, worktree, parent_path) =
            (path.to_owned(), worktree.clone(), parent_path.to_owned());
        run_blocking("worktreeRemovalCheck", move || {
            let work = worktree_work(&path, &worktree)?;
            let parent_head = git::head_commit(&parent_path)?;
            let mut unmerged = false;
            for commit in [
                git::branch_commit(&path, &worktree.branch)?,
                git::head_commit(&path)?,
            ]
            .into_iter()
            .flatten()
            {
                unmerged |= match &parent_head {
                    Some(head) => !git::is_ancestor(&parent_path, &commit, head)?,
                    None => true,
                };
            }
            Ok((work, unmerged))
        })
        .await
    }

    async fn remove_sole(&self, request: SoleRemoval) -> Result<WorktreeRemoval, CoreError> {
        WorktreeHost::remove_sole(self, request).await
    }
}

/// Builds the chat service of any workspace, as requests build theirs.
pub(in crate::server) type WorkspaceChats = Arc<dyn Fn(&WorkspaceID) -> ChatService + Send + Sync>;

/// What delegation needs from the server: the chats of any workspace, the
/// database named agents are kept in, and worktrees for isolated children.
pub(in crate::server) struct ServerDelegationHost {
    pub(in crate::server) chats: WorkspaceChats,
    pub(in crate::server) outbound: OutboundSink,
    pub(in crate::server) database: Database,
    /// Without it, as in most tests, a worktree delegation is refused.
    pub(in crate::server) worktrees: Option<WorktreeHost>,
}

#[async_trait]
impl DelegationHost for ServerDelegationHost {
    fn conversations(&self, workspace: &WorkspaceID) -> Conversations {
        conversations((self.chats)(workspace), self.outbound.clone())
    }

    async fn named_agents(&self) -> Result<Vec<NamedAgent>, CoreError> {
        let agents = self
            .database
            .run("namedAgent.list", NamedAgentRepository::list)
            .await?;
        Ok(agents
            .into_iter()
            .map(|agent| NamedAgent {
                id: agent.id,
                name: agent.name,
                engine_id: agent.engine_id,
                model_id: agent.model_id,
                mode_id: agent.mode_id,
                instructions: agent.instructions,
            })
            .collect())
    }

    fn worktrees(&self) -> Option<Arc<dyn Worktrees>> {
        let worktrees = self.worktrees.clone()?;
        Some(Arc::new(worktrees))
    }
}
