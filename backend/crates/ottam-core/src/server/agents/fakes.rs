//! In-memory implementations of the coordinator's interfaces (`ports.rs`),
//! for tests that run it with no chat service, database, transport or agent
//! process. They keep what delegation and a plain turn need; anything else
//! panics, so a test never passes on an answer the fakes made up.

use super::ports::{
    ActiveSession, AskInfo, Attention, BeginRunRecord, Client, CloseRecorder, ConfirmedSelection,
    ConversationReader, Conversations, DelegatedChild, DelegationHost, DelegationStore, Ended,
    HeldCheckout, HistoryReplayText, InputOutcome, InterruptRunRecord, NamedAgent, NewChild,
    PreparedSteerRecord, PutBack, RunRecorder, RunStore, Settle, WaitingNote, Worktrees,
};
use crate::core_error::CoreError;
use async_trait::async_trait;
use futures::future::BoxFuture;
use ottam_protocol::{
    AgentAskQuestionParams, AgentPermissionOutcome, AgentQuestionOutcome,
    AgentRequestPermissionParams, AgentSessionID, AgentSessionPage, AgentStopReason, AgentUpdate,
    ConversationAttachmentID, ConversationCreateResult, ConversationDetail,
    ConversationEventDeltaParams, ConversationEventKind, ConversationHistoryReplay, ConversationID,
    ConversationInitialMessage, ConversationMessageID, ConversationMessagePage, ConversationRunID,
    ConversationRunInput, ConversationRunInputID, ConversationRunInputPage, ConversationRunPage,
    ConversationRunStatus, ConversationRunSummary, ConversationRunUsage, ConversationSessionSignal,
    ConversationSummary, DelegationNote, EngineID, ProjectID, ProjectSourceID, RunInputKind,
    RunInputStatus, RunOrigin, SessionOrigin, TranscriptQuestion, WorkingRootAvailability,
    WorkingRootKind, WorkingRootSelection, WorkingRootSummary, WorkspaceID, WorkspaceSummary,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

const NOW: &str = "2026-01-01T00:00:00Z";

/// One workspace's conversations, kept in memory.
#[derive(Clone)]
pub(super) struct MemoryConversations {
    workspace_id: WorkspaceID,
    state: Arc<StdMutex<State>>,
}

#[derive(Default)]
struct State {
    conversations: HashMap<ConversationID, Stored>,
    next_id: u64,
}

#[derive(Default)]
struct Stored {
    title: String,
    /// The parent, and the name this child was delegated as.
    parent: Option<(ConversationID, String)>,
    /// Oldest first.
    runs: Vec<ConversationRunSummary>,
    inputs: Vec<(ConversationRunInput, String)>,
    notes: Vec<(WaitingNote, bool)>,
    /// The notes each delivery's text holds.
    carried: HashMap<ConversationRunInputID, Vec<ConversationMessageID>>,
    /// What each run's agent wrote.
    said: HashMap<ConversationRunID, String>,
}

impl State {
    fn id(&mut self, kind: &str) -> String {
        self.next_id += 1;
        format!("{kind}-{}", self.next_id)
    }

    fn stored(&mut self, id: &ConversationID) -> Result<&mut Stored, CoreError> {
        self.conversations
            .get_mut(id)
            .ok_or_else(|| CoreError::new("conversationNotFound", "no such conversation"))
    }

    fn run(
        &mut self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<&mut ConversationRunSummary, CoreError> {
        self.stored(conversation)?
            .runs
            .iter_mut()
            .find(|stored| stored.run_id == *run)
            .ok_or_else(|| CoreError::new("runNotFound", "no such run"))
    }

    fn input(
        &mut self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<&mut (ConversationRunInput, String), CoreError> {
        self.stored(conversation)?
            .inputs
            .iter_mut()
            .find(|(stored, _)| stored.run_input_id == *input)
            .ok_or_else(|| CoreError::new("inputNotFound", "no such input"))
    }

    fn add_input(
        &mut self,
        conversation: &ConversationID,
        body: String,
    ) -> Result<ConversationRunInput, CoreError> {
        let input = ConversationRunInput {
            run_input_id: ConversationRunInputID(self.id("input")),
            conversation_id: conversation.clone(),
            message_id: ConversationMessageID(self.id("message")),
            requested_against_run_id: None,
            target_run_id: None,
            kind: RunInputKind::Initial,
            retry_of_input_id: None,
            idempotency_key: self.id("key"),
            status: RunInputStatus::Pending,
            delivery_evidence: None,
        };
        self.stored(conversation)?
            .inputs
            .push((input.clone(), body));
        Ok(input)
    }

    /// Changes each of `notes` where it is stored.
    fn change_notes(&mut self, notes: &[WaitingNote], change: impl Fn(&mut (WaitingNote, bool))) {
        for stored in self
            .conversations
            .values_mut()
            .flat_map(|conversation| &mut conversation.notes)
        {
            if notes
                .iter()
                .any(|note| note.message_id == stored.0.message_id)
            {
                change(stored);
            }
        }
    }
}

impl MemoryConversations {
    pub(super) fn new(workspace_id: WorkspaceID) -> Self {
        Self {
            workspace_id,
            state: Arc::default(),
        }
    }

    pub(super) fn conversations(&self) -> Conversations {
        let store = Arc::new(self.clone());
        Conversations {
            runs: store.clone(),
            delegation: store.clone(),
            reader: store,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A conversation with its first message waiting to be sent.
    pub(super) fn create(
        &self,
        title: &str,
        body: &str,
    ) -> (ConversationID, ConversationRunInputID) {
        let mut state = self.state();
        let id = ConversationID(state.id("conversation"));
        state.conversations.insert(
            id.clone(),
            Stored {
                title: title.to_owned(),
                ..Stored::default()
            },
        );
        let input = state
            .add_input(&id, body.to_owned())
            .expect("the conversation was just stored");
        (id, input.run_input_id)
    }

    /// The conversation's runs, oldest first.
    pub(super) fn runs_of(&self, conversation: &ConversationID) -> Vec<ConversationRunSummary> {
        self.state()
            .stored(conversation)
            .map(|stored| stored.runs.clone())
            .unwrap_or_default()
    }

    /// The conversation's notes, oldest first, and whether each was
    /// delivered.
    pub(super) fn notes_in(&self, conversation: &ConversationID) -> Vec<(DelegationNote, bool)> {
        self.state()
            .stored(conversation)
            .map(|stored| {
                stored
                    .notes
                    .iter()
                    .map(|(waiting, delivered)| (waiting.note.clone(), *delivered))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn input_status(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Option<RunInputStatus> {
        self.state()
            .input(conversation, input)
            .ok()
            .map(|(input, _)| input.status)
    }

    fn root(&self) -> WorkingRootSummary {
        WorkingRootSummary {
            kind: WorkingRootKind::WorkspaceFiles,
            display_name: "Files".to_owned(),
            canonical_path: "/memory/workspace".to_owned(),
            project_id: None,
            source_id: None,
            availability: WorkingRootAvailability::Available,
            worktree: None,
        }
    }

    fn detail_of(&self, conversation: &ConversationID) -> Result<ConversationDetail, CoreError> {
        let mut state = self.state();
        let stored = state.stored(conversation)?;
        let (parent, name) = stored.parent.clone().unzip();
        Ok(ConversationDetail {
            conversation: ConversationSummary {
                conversation_id: conversation.clone(),
                workspace_id: self.workspace_id.clone(),
                working_root: self.root(),
                title: stored.title.clone(),
                created_at: NOW.to_owned(),
                updated_at: NOW.to_owned(),
                always_allow_tool_actions: false,
                parent_conversation_id: parent,
                delegated_agent_name: name,
                delegated_task_title: None,
                delegated_avatar_seed: None,
                delegation_key: None,
                delegated_from_run_id: None,
                delegation_activity: None,
                deferred_report_run_id: None,
            },
            workspace: WorkspaceSummary {
                workspace_id: self.workspace_id.clone(),
                display_name: "Memory".to_owned(),
                created_at: 0,
                updated_at: 0,
                last_opened_at: 0,
                archived_at: None,
            },
            projects: Vec::new(),
            latest_message_page: ConversationMessagePage {
                messages: Vec::new(),
                next_cursor: None,
            },
            latest_run_page: ConversationRunPage {
                runs: stored.runs.iter().rev().cloned().collect(),
                next_cursor: None,
            },
            latest_run_input_page: ConversationRunInputPage {
                run_inputs: stored
                    .inputs
                    .iter()
                    .map(|(input, _)| input.clone())
                    .collect(),
                next_cursor: None,
            },
            latest_agent_session_page: AgentSessionPage {
                sessions: Vec::new(),
                next_cursor: None,
            },
        })
    }

    fn bind(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError> {
        let mut state = self.state();
        let run = state.run(conversation, run)?;
        run.status = ConversationRunStatus::Running;
        run.agent_session_id = Some(session.clone());
        run.session_origin = Some(origin);
        Ok(())
    }
}

#[async_trait]
impl RunStore for MemoryConversations {
    async fn begin_run(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
        model_id: Option<String>,
        mode_id: Option<String>,
        thought_level_id: Option<String>,
        input: &ConversationRunInputID,
    ) -> Result<BeginRunRecord, CoreError> {
        self.ensure_delivery_resolved(conversation).await?;
        let mut state = self.state();
        let run = ConversationRunSummary {
            run_id: ConversationRunID(state.id("run")),
            conversation_id: conversation.clone(),
            engine_id: engine.clone(),
            model_id,
            mode_id,
            thought_level_id,
            status: ConversationRunStatus::Queued,
            started_at: NOW.to_owned(),
            completed_at: None,
            agent_session_id: None,
            session_origin: None,
            origin: RunOrigin::User,
            stop_reason: None,
            cost: Value::Null,
            usage: None,
            usage_unavailable: false,
            history_replay: None,
            error: Value::Null,
        };
        let (stored, body) = state.input(conversation, input)?;
        if stored.status != RunInputStatus::Pending {
            return Err(CoreError::new("inputNotPending", "already sent"));
        }
        stored.status = RunInputStatus::Sending;
        stored.target_run_id = Some(run.run_id.clone());
        let (input, message_body) = (stored.clone(), body.clone());
        state.stored(conversation)?.runs.push(run.clone());
        Ok(BeginRunRecord {
            run,
            input,
            message_body,
            images: Vec::new(),
        })
    }

    async fn ensure_delivery_resolved(
        &self,
        conversation: &ConversationID,
    ) -> Result<(), CoreError> {
        let unresolved = self
            .state()
            .stored(conversation)?
            .inputs
            .iter()
            .any(|(input, _)| {
                matches!(
                    input.status,
                    RunInputStatus::Sending | RunInputStatus::DeliveryUnknown
                )
            });
        if unresolved {
            return Err(CoreError::new(
                "deliveryUnresolved",
                "an input is unresolved",
            ));
        }
        Ok(())
    }

    async fn begin_autonomous_run(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError> {
        unimplemented!("autonomous runs in memory")
    }

    fn open_recorder(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        _: Option<ProjectID>,
    ) -> (Arc<dyn RunRecorder>, CloseRecorder) {
        let recorder = Arc::new(MemoryRecorder {
            store: self.clone(),
            conversation: conversation.clone(),
            run: run.clone(),
        });
        (recorder, Box::new(|| Box::pin(async { Ok(()) })))
    }

    async fn mark_run_running(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError> {
        self.bind(conversation, run, session, origin)
    }

    async fn update_run_session(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError> {
        self.bind(conversation, run, session, origin)
    }

    async fn finalize_run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        status: ConversationRunStatus,
        stop_reason: Option<AgentStopReason>,
        error: Value,
    ) -> Result<(), CoreError> {
        let mut state = self.state();
        let run = state.run(conversation, run)?;
        run.status = status;
        run.stop_reason = stop_reason;
        run.error = error;
        run.completed_at = Some(NOW.to_owned());
        Ok(())
    }

    async fn interrupt_after_cancel(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: &ConversationRunInputID,
    ) -> Result<InterruptRunRecord, CoreError> {
        unimplemented!("steering in memory")
    }

    async fn prepare_steer(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: String,
        _: Vec<ConversationAttachmentID>,
        _: String,
    ) -> Result<PreparedSteerRecord, CoreError> {
        unimplemented!("steering in memory")
    }

    async fn mark_steer_sending(
        &self,
        _: &ConversationID,
        _: &ConversationRunInputID,
        _: &ConversationRunID,
    ) -> Result<ConversationRunInput, CoreError> {
        unimplemented!("steering in memory")
    }

    async fn settle_input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        outcome: InputOutcome,
    ) -> Result<ConversationRunInput, CoreError> {
        let mut state = self.state();
        let (input, _) = state.input(conversation, input)?;
        input.status = match outcome {
            InputOutcome::Delivered => RunInputStatus::Delivered,
            InputOutcome::Undelivered => RunInputStatus::Pending,
            InputOutcome::Unknown => RunInputStatus::DeliveryUnknown,
            InputOutcome::Failed { .. } => RunInputStatus::Failed,
        };
        Ok(input.clone())
    }

    async fn resolve_input_after_launch_failure(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        _: String,
    ) -> Result<bool, CoreError> {
        let mut state = self.state();
        let (input, _) = state.input(conversation, input)?;
        let sending = input.status == RunInputStatus::Sending;
        if sending {
            input.status = RunInputStatus::Failed;
        }
        Ok(sending)
    }

    async fn mark_run_history_seeded(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: Option<&ConversationHistoryReplay>,
    ) -> Result<bool, CoreError> {
        unimplemented!("history replay in memory")
    }

    async fn unmark_run_history_seeded(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
    ) -> Result<(), CoreError> {
        unimplemented!("history replay in memory")
    }

    async fn record_session_mode(&self, _: &str, _: &str) -> Result<(), CoreError> {
        unimplemented!("modes outside a run in memory")
    }

    async fn record_run_events(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: Option<ProjectID>,
        _: Vec<(ConversationEventKind, Value)>,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError> {
        Ok(Vec::new())
    }

    async fn record_turn_usage(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: Option<ProjectID>,
        _: ConversationRunUsage,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError> {
        Ok(Vec::new())
    }

    async fn record_task_lifecycle(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: AgentUpdate,
    ) -> Result<(), CoreError> {
        unimplemented!("background tasks in memory")
    }

    async fn record_task_lost(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: Option<String>,
        _: Option<String>,
    ) -> Result<(), CoreError> {
        unimplemented!("background tasks in memory")
    }

    async fn delete_conversation(&self, _: &ConversationID) -> Result<(), CoreError> {
        unimplemented!("deletes in memory")
    }

    async fn run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError> {
        self.state().run(conversation, run).cloned()
    }
}

/// Keeps a run's text, which is its final report.
struct MemoryRecorder {
    store: MemoryConversations,
    conversation: ConversationID,
    run: ConversationRunID,
}

#[async_trait]
impl RunRecorder for MemoryRecorder {
    async fn queue_update(&self, update: AgentUpdate) -> Result<(), CoreError> {
        if let AgentUpdate::AgentMessageChunk { text, .. }
        | AgentUpdate::RichMessageChunk {
            text,
            reasoning: false,
            ..
        } = update
        {
            self.store
                .state()
                .stored(&self.conversation)?
                .said
                .entry(self.run.clone())
                .or_default()
                .push_str(&text);
        }
        Ok(())
    }

    async fn queue_signal(&self, _: ConversationSessionSignal) -> Result<(), CoreError> {
        Ok(())
    }

    async fn queue_event(&self, _: ConversationEventKind, _: Value) -> Result<(), CoreError> {
        Ok(())
    }

    async fn adopt_title(&self, title: String) -> Result<(), CoreError> {
        self.store.state().stored(&self.conversation)?.title = title;
        Ok(())
    }

    async fn record_question(&self, _: String, _: TranscriptQuestion) -> Result<(), CoreError> {
        unimplemented!("questions in memory")
    }

    async fn flush(&self) -> Result<(), CoreError> {
        Ok(())
    }
}

#[async_trait]
impl DelegationStore for MemoryConversations {
    async fn create_child(
        &self,
        _: WorkingRootSelection,
        title: String,
        message: ConversationInitialMessage,
        checkout: Option<&HeldCheckout>,
        child: NewChild,
    ) -> Result<ConversationCreateResult, CoreError> {
        assert!(checkout.is_none(), "no worktrees in memory");
        let (id, input) = self.create(&title, &message.body);
        let initial_input = {
            let mut state = self.state();
            state.stored(&id)?.parent = Some((child.link.parent, child.link.agent_name));
            state.input(&id, &input)?.0.clone()
        };
        Ok(ConversationCreateResult {
            conversation: self.detail_of(&id)?,
            initial_input: Some(initial_input),
        })
    }

    async fn forget_delegation_key(&self, _: &ConversationID) -> Result<(), CoreError> {
        Ok(())
    }

    async fn parent_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<ConversationID>, CoreError> {
        Ok(self
            .delegation_of(conversation)
            .await?
            .map(|(parent, _)| parent))
    }

    async fn delegation_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<(ConversationID, String)>, CoreError> {
        Ok(self.state().stored(conversation)?.parent.clone())
    }

    async fn children(&self, parent: &ConversationID) -> Result<Vec<DelegatedChild>, CoreError> {
        Ok(self
            .state()
            .conversations
            .iter()
            .filter_map(|(id, stored)| {
                let (of, name) = stored.parent.as_ref()?;
                (of == parent).then(|| DelegatedChild {
                    conversation_id: id.clone(),
                    name: name.clone(),
                    task_title: stored.title.clone(),
                })
            })
            .collect())
    }

    async fn post_note(
        &self,
        conversation: &ConversationID,
        note: &DelegationNote,
        report: String,
        delivered: bool,
    ) -> Result<(), CoreError> {
        let mut state = self.state();
        let waiting = WaitingNote {
            message_id: ConversationMessageID(state.id("message")),
            note: note.clone(),
            report,
        };
        state.stored(conversation)?.notes.push((waiting, delivered));
        Ok(())
    }

    async fn post_note_delivery(
        &self,
        parent: &ConversationID,
        body: String,
        carried: &[WaitingNote],
    ) -> Result<ConversationRunInput, CoreError> {
        let mut state = self.state();
        let input = state.add_input(parent, body)?;
        state.stored(parent)?.carried.insert(
            input.run_input_id.clone(),
            carried.iter().map(|note| note.message_id.clone()).collect(),
        );
        Ok(input)
    }

    async fn note_delivery_carried(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<Option<Vec<ConversationMessageID>>, CoreError> {
        Ok(self
            .state()
            .stored(conversation)?
            .carried
            .get(input)
            .cloned())
    }

    async fn waiting_notes(&self, parent: &ConversationID) -> Result<Vec<WaitingNote>, CoreError> {
        Ok(self
            .state()
            .stored(parent)?
            .notes
            .iter()
            .filter(|(_, delivered)| !delivered)
            .map(|(waiting, _)| waiting.clone())
            .collect())
    }

    async fn mark_notes_delivered(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.state().change_notes(notes, |stored| stored.1 = true);
        Ok(())
    }

    async fn undefer_notes(&self, _: &[WaitingNote]) -> Result<(), CoreError> {
        unimplemented!("Send to Parent in memory")
    }

    async fn restore_notes(&self, _: &[WaitingNote]) -> Result<(), CoreError> {
        unimplemented!("Send to Parent in memory")
    }

    async fn hold_notes_for_user(&self, notes: &[WaitingNote]) -> Result<(), CoreError> {
        self.state()
            .change_notes(notes, |stored| stored.0.note.waits_for_user = true);
        Ok(())
    }

    async fn return_notes(&self, _: &[WaitingNote], _: PutBack) -> Result<(), CoreError> {
        unimplemented!("notes put back in memory")
    }

    async fn worktrees_released_by(
        &self,
        _: &[ConversationID],
    ) -> Result<Vec<(ProjectSourceID, String)>, CoreError> {
        Ok(Vec::new())
    }

    async fn worktree_removed(&self, _: &ProjectSourceID) -> Option<bool> {
        unimplemented!("worktrees in memory")
    }
}

#[async_trait]
impl ConversationReader for MemoryConversations {
    async fn detail(&self, conversation: &ConversationID) -> Result<ConversationDetail, CoreError> {
        self.detail_of(conversation)
    }

    async fn title(&self, conversation: &ConversationID) -> Result<String, CoreError> {
        Ok(self.state().stored(conversation)?.title.clone())
    }

    async fn always_allow_tool_actions(&self, _: &ConversationID) -> Result<bool, CoreError> {
        Ok(false)
    }

    async fn working_root(&self, _: &ConversationID) -> Result<WorkingRootSummary, CoreError> {
        Ok(self.root())
    }

    async fn input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<ConversationRunInput, CoreError> {
        Ok(self.state().input(conversation, input)?.0.clone())
    }

    async fn recent_runs(
        &self,
        conversation: &ConversationID,
        limit: u32,
    ) -> Result<Vec<ConversationRunSummary>, CoreError> {
        let mut runs = self.runs_of(conversation);
        runs.reverse();
        runs.truncate(limit as usize);
        Ok(runs)
    }

    async fn resumable_session(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
    ) -> Result<Option<(AgentSessionID, ConfirmedSelection)>, CoreError> {
        Ok(self
            .runs_of(conversation)
            .into_iter()
            .rev()
            .filter(|run| run.engine_id == *engine)
            .find_map(|run| run.agent_session_id)
            .map(|session| (session, ConfirmedSelection::default())))
    }

    async fn active_session(
        &self,
        _: &ConversationID,
        _: Option<&AgentSessionID>,
    ) -> Result<Option<ActiveSession>, CoreError> {
        unimplemented!("modes outside a run in memory")
    }

    async fn harness_sessions(
        &self,
        _: &ConversationID,
    ) -> Result<Vec<(EngineID, AgentSessionID)>, CoreError> {
        unimplemented!("deletes in memory")
    }

    async fn session_needs_history(
        &self,
        _: &ConversationID,
        _: &ConversationRunID,
        _: &AgentSessionID,
    ) -> Result<bool, CoreError> {
        Ok(false)
    }

    async fn history_replay(
        &self,
        _: &ConversationID,
        _: &ConversationMessageID,
    ) -> Result<Option<HistoryReplayText>, CoreError> {
        unimplemented!("history replay in memory")
    }

    async fn history_page(
        &self,
        _: &ConversationID,
        _: Option<u64>,
        _: usize,
    ) -> Result<String, CoreError> {
        unimplemented!("history in memory")
    }

    async fn tool_output(&self, _: &ConversationID, _: &str, _: u64) -> Result<String, CoreError> {
        unimplemented!("history in memory")
    }

    async fn final_report(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError> {
        Ok(self
            .state()
            .stored(conversation)?
            .said
            .get(run)
            .cloned()
            .unwrap_or_default())
    }

    async fn final_preview(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError> {
        self.final_report(conversation, run).await
    }
}

/// No app is connected: nothing it is told is kept, and nobody answers.
pub(super) struct NoClient;

#[async_trait]
impl Client for NoClient {
    fn event_delta(&self, _: ConversationEventDeltaParams) {}

    fn conversations_changed(&self, _: &WorkspaceID) {}

    async fn ask_permission(&self, _: &AgentRequestPermissionParams) -> AgentPermissionOutcome {
        AgentPermissionOutcome::Cancelled
    }

    async fn ask_question(&self, _: &AgentAskQuestionParams) -> AgentQuestionOutcome {
        AgentQuestionOutcome::Cancelled
    }
}

/// Nobody watches which conversations want the user.
pub(super) struct NoAttention;

impl Attention for NoAttention {
    fn is_focused(&self, _: &ConversationID) -> bool {
        false
    }

    fn has_candidate(&self, _: &ConversationID) -> bool {
        false
    }

    fn run_ended(&self, _: &ConversationID, _: Option<Ended>) {}

    fn settle(
        &self,
        _: &ConversationID,
        _: Box<dyn FnOnce() -> BoxFuture<'static, Settle> + Send>,
    ) {
    }

    fn forget_conversation(&self, _: &ConversationID) {}

    fn begin_ask(&self, _: AskInfo) -> Box<dyn Send + Sync> {
        Box::new(())
    }
}

/// Delegation among one workspace's conversations, with no named agents and
/// no worktrees.
pub(super) struct MemoryDelegationHost(pub(super) MemoryConversations);

#[async_trait]
impl DelegationHost for MemoryDelegationHost {
    fn conversations(&self, _: &WorkspaceID) -> Conversations {
        self.0.conversations()
    }

    async fn named_agents(&self) -> Result<Vec<NamedAgent>, CoreError> {
        Ok(Vec::new())
    }

    fn worktrees(&self) -> Option<Arc<dyn Worktrees>> {
        None
    }
}
