//! What the run coordinator asks of the rest of Core. The coordinator names
//! no storage, transcript, transport or Git type: everything it needs beyond
//! the agent runtime is one of these interfaces, and Core implements them in
//! `host.rs`.
//!
//! Each storage method is one whole durable step. The coordinator decides
//! when a step happens; the implementation keeps it atomic with the live
//! transcript.

pub(in crate::server) use super::native_subagents::{
    image_call, native_subagent_id, native_thread_id, NATIVE_ANCHOR_KEY, NATIVE_FOLLOW_UP_STAMP,
    NATIVE_THREAD_STAMP,
};
use crate::core_error::CoreError;
use crate::server::text::excerpt;
use async_trait::async_trait;
use futures::future::BoxFuture;
use ottam_agent::HarnessPromptImage;
use ottam_protocol::{
    AgentAskQuestionParams, AgentPermissionOutcome, AgentQuestionOutcome,
    AgentRequestPermissionParams, AgentSessionID, AgentStopReason, AgentUpdate, AttentionReason,
    ConversationAttachmentID, ConversationCreateResult, ConversationDetail,
    ConversationEventDeltaParams, ConversationEventKind, ConversationHistoryReplay, ConversationID,
    ConversationInitialMessage, ConversationMessageID, ConversationRunID, ConversationRunInput,
    ConversationRunInputID, ConversationRunStatus, ConversationRunSummary, ConversationRunUsage,
    ConversationSessionSignal, DelegationNote, DelegationTask, EngineID, ProjectID,
    ProjectSourceID, SessionOrigin, TranscriptQuestion, WorkingRootSelection, WorkingRootSummary,
    WorkspaceID, WorktreeRemoval, WorktreeSummary,
};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// How long the coordinator waits, and how much it holds. A value rather than
/// constants, so tests shorten it without a build flag that could reach a
/// real process.
#[derive(Debug, Clone, Copy)]
pub(in crate::server) struct Limits {
    /// How long a cancelled run's worker may take to end before it is
    /// aborted.
    pub(in crate::server) cancel_grace: Duration,
    /// How long a run waits for its session to finish someone else's prompt
    /// before prompting anyway. Generous, because the thing being waited on
    /// is an agent winding a cancelled turn down, which can mean finishing a
    /// tool call that cannot be interrupted. Nothing is blocked on this wait:
    /// the request that created the run has already returned, and the run is
    /// cancellable throughout.
    pub(in crate::server) session_busy_wait: Duration,
    /// After Claude reports an autonomous cycle's result, how long the run
    /// waits for anything more before it closes. Batched notifications report
    /// a placeholder result first, so an early close is possible; it costs a
    /// second follow-up run, not output.
    pub(in crate::server) settle_window: Duration,
    /// How long a run with no open tool call or permission waits for output
    /// before it closes. Covers agents that report no result, such as a task
    /// stop's acknowledgment.
    pub(in crate::server) idle_gap: Duration,
    /// How long a permission request waits for its follow-up to open. The ACP
    /// SDK handles the request inside the agent's dispatch loop, so nothing
    /// else from that agent arrives meanwhile; past this the request goes out
    /// unattributed.
    pub(in crate::server) permission_open_wait: Duration,
    /// How long a cancel waits to tell the agent to stop its cycle. A plain
    /// cancel answers at once; one that closes the agent's sessions answers
    /// within [`ottam_agent::OUT_OF_TURN_STOP_BUDGET`]. The wait ends before
    /// the cancel grace aborts the worker, so a failed close still ends the
    /// run.
    pub(in crate::server) out_of_turn_cancel_wait: Duration,
    /// How long a session stays armed after its last background-task event,
    /// so the agent's answer to a finished task still opens a follow-up
    /// (rule 5).
    pub(in crate::server) armed_grace: Duration,
    /// Frames a follow-up holds while another run of its conversation is
    /// active (rule 6). Consecutive chunks of one message merge first.
    pub(in crate::server) follow_up_frames: usize,
}

impl Limits {
    pub(in crate::server) const PRODUCTION: Self = Self {
        cancel_grace: Duration::from_secs(5),
        session_busy_wait: Duration::from_secs(120),
        settle_window: Duration::from_secs(5),
        idle_gap: Duration::from_secs(30),
        permission_open_wait: Duration::from_secs(30),
        out_of_turn_cancel_wait: Duration::from_secs(4),
        armed_grace: Duration::from_secs(60),
        follow_up_frames: 512,
    };

    #[cfg(test)]
    pub(in crate::server) const TEST: Self = Self {
        cancel_grace: Duration::from_millis(100),
        session_busy_wait: Duration::from_millis(500),
        settle_window: Duration::from_millis(150),
        idle_gap: Duration::from_secs(2),
        permission_open_wait: Duration::from_secs(2),
        out_of_turn_cancel_wait: Duration::from_millis(70),
        armed_grace: Duration::from_secs(5),
        follow_up_frames: 8,
    };
}

// The order a Stop depends on: the harness gives up first, then the run stops
// waiting for it, then the worker is aborted.
const _: () = assert!(
    ottam_agent::OUT_OF_TURN_STOP_BUDGET.as_millis()
        < Limits::PRODUCTION.out_of_turn_cancel_wait.as_millis()
);
const _: () = assert!(
    Limits::PRODUCTION.out_of_turn_cancel_wait.as_millis()
        < Limits::PRODUCTION.cancel_grace.as_millis()
);

/// One workspace's conversations, by what each consumer needs of them. Hand
/// on a single interface where only that one is used.
#[derive(Clone)]
pub(in crate::server) struct Conversations {
    pub(in crate::server) runs: Arc<dyn RunStore>,
    pub(in crate::server) delegation: Arc<dyn DelegationStore>,
    pub(in crate::server) reader: Arc<dyn ConversationReader>,
}

/// The persisted state a run starts from: the queued run, its durable
/// `sending` input, and the user message text the adapter will receive.
#[derive(Debug, Clone)]
pub(in crate::server) struct BeginRunRecord {
    pub(in crate::server) run: ConversationRunSummary,
    pub(in crate::server) input: ConversationRunInput,
    pub(in crate::server) message_body: String,
    /// Images attached to the Message, resolved from the row on every
    /// delivery. Retry reuses the same `message_id`, so this is re-derived
    /// rather than remembered.
    pub(in crate::server) images: Vec<HarnessPromptImage>,
}

/// What the agent last confirmed for a resumable session. A restore or fresh
/// fallback reapplies each one the run does not request, so a follow-up that
/// names none keeps the conversation's settings, never the agent's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::server) struct ConfirmedSelection {
    pub(in crate::server) mode_id: Option<String>,
    pub(in crate::server) model_id: Option<String>,
    pub(in crate::server) thought_level_id: Option<String>,
}

impl ConfirmedSelection {
    /// Fold in what the agent confirmed since, as `set_session_model` stores
    /// it: an absent field keeps its value, and a different model confirmed
    /// without a level drops the old model's.
    pub(in crate::server) fn confirm(&mut self, newer: ConfirmedSelection) {
        if newer.mode_id.is_some() {
            self.mode_id = newer.mode_id;
        }
        if newer.model_id.is_some() && newer.model_id != self.model_id {
            self.model_id = newer.model_id;
            self.thought_level_id = None;
        }
        if newer.thought_level_id.is_some() {
            self.thought_level_id = newer.thought_level_id;
        }
    }
}

#[derive(Debug, Clone)]
pub(in crate::server) struct PreparedSteerRecord {
    pub(in crate::server) run: ConversationRunSummary,
    pub(in crate::server) input: ConversationRunInput,
    pub(in crate::server) message_body: String,
    pub(in crate::server) images: Vec<HarnessPromptImage>,
    pub(in crate::server) admitted_position: i64,
}

#[derive(Debug, Clone)]
pub(in crate::server) struct InterruptRunRecord {
    pub(in crate::server) interrupted_run: ConversationRunSummary,
    pub(in crate::server) followup: BeginRunRecord,
}

/// What became of an input that was being sent. Only an input that was
/// certainly not taken is ever offered again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) enum InputOutcome {
    Delivered,
    /// The agent never took it: it waits to be sent another way.
    Undelivered,
    /// The agent may have taken it: the user decides, never a resend.
    Unknown,
    Failed {
        reason: String,
    },
}

/// Ends a run's recorder: everything queued is recorded first. Returned
/// apart from the recorder, which many hold, so a run is closed once.
pub(in crate::server) type CloseRecorder =
    Box<dyn FnOnce() -> BoxFuture<'static, Result<(), CoreError>> + Send + Sync>;

/// The durable life of runs and the inputs they deliver.
#[async_trait]
pub(in crate::server) trait RunStore: Send + Sync {
    /// Creates the queued run naming the pending input, with its folders, and
    /// moves the input to `sending`, before any adapter I/O. Refused while an
    /// earlier input's delivery is unresolved; the caller holds the
    /// conversation's launch lock, which is what keeps that check true.
    async fn begin_run(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
        model_id: Option<String>,
        mode_id: Option<String>,
        thought_level_id: Option<String>,
        input: &ConversationRunInputID,
    ) -> Result<BeginRunRecord, CoreError>;

    /// Refuses as `begin_run` does while an input's delivery is unresolved. A
    /// user start checks this before it closes the agent's own run, so a
    /// start that would be refused leaves that run alone.
    async fn ensure_delivery_resolved(
        &self,
        conversation: &ConversationID,
    ) -> Result<(), CoreError>;

    /// Opens an autonomous follow-up of `continues` on that run's session. It
    /// sends nothing, so an unresolved input does not block it.
    async fn begin_autonomous_run(
        &self,
        conversation: &ConversationID,
        continues: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError>;

    /// Records what `run` produces, from now until it is closed.
    fn open_recorder(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
    ) -> (Arc<dyn RunRecorder>, CloseRecorder);

    /// Binds the session the adapter opened, retiring the one it replaces,
    /// and marks the queued run running on it.
    async fn mark_run_running(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError>;

    /// Re-binds a running run onto a recovered session.
    async fn update_run_session(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
        origin: SessionOrigin,
    ) -> Result<(), CoreError>;

    /// Ends the run and its transcript in one step.
    async fn finalize_run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        status: ConversationRunStatus,
        stop_reason: Option<AgentStopReason>,
        error: Value,
    ) -> Result<(), CoreError>;

    /// Ends the interrupted run and creates its follow-up in one step.
    async fn interrupt_after_cancel(
        &self,
        conversation: &ConversationID,
        interrupted: &ConversationRunID,
        pending_input: &ConversationRunInputID,
    ) -> Result<InterruptRunRecord, CoreError>;

    /// Accepts a steer: its message, input and attachments in one step. A
    /// repeated `idempotency_key` answers with the steer it already accepted.
    async fn prepare_steer(
        &self,
        conversation: &ConversationID,
        expected_run: &ConversationRunID,
        message: String,
        attachments: Vec<ConversationAttachmentID>,
        idempotency_key: String,
    ) -> Result<PreparedSteerRecord, CoreError>;

    /// Moves a pending input to `sending` into `run`'s open turn.
    async fn mark_steer_sending(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        run: &ConversationRunID,
    ) -> Result<ConversationRunInput, CoreError>;

    async fn settle_input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        outcome: InputOutcome,
    ) -> Result<ConversationRunInput, CoreError>;

    /// Fails the input of a launch that failed. False when the input had
    /// already left `sending`.
    async fn resolve_input_after_launch_failure(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
        reason: String,
    ) -> Result<bool, CoreError>;

    /// Records that the bound run's session has the conversation's earlier
    /// turns, and what the run replayed to give them to it. Returns whether
    /// this run seeded it.
    async fn mark_run_history_seeded(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        replay: Option<&ConversationHistoryReplay>,
    ) -> Result<bool, CoreError>;

    /// Undoes the run's seed: its prompt never reached the agent.
    async fn unmark_run_history_seeded(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<(), CoreError>;

    /// Persists a mode the agent acknowledged outside a run. `session` is an
    /// [`ActiveSession::id`].
    async fn record_session_mode(&self, session: &str, mode_id: &str) -> Result<(), CoreError>;

    /// Returns the event deltas to publish.
    async fn record_run_events(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
        events: Vec<(ConversationEventKind, Value)>,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError>;

    /// Records the tokens a run's turn used, once, open run or closed.
    /// Returns the event deltas to publish, none when it already had them.
    async fn record_turn_usage(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        project: Option<ProjectID>,
        usage: ConversationRunUsage,
    ) -> Result<Vec<ConversationEventDeltaParams>, CoreError>;

    /// Records a background-task update on the run that owns the task, open
    /// or closed.
    async fn record_task_lifecycle(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        update: AgentUpdate,
    ) -> Result<(), CoreError>;

    /// Marks a live task lost because its adapter or session died.
    async fn record_task_lost(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        tool_call_id: Option<String>,
        async_task_id: Option<String>,
    ) -> Result<(), CoreError>;

    /// Deletes the conversation. The worktrees it was the last to work in are
    /// archived with it; the implementation keeps them for its owner, which
    /// removes their directories.
    async fn delete_conversation(&self, conversation: &ConversationID) -> Result<(), CoreError>;

    /// The run as stored.
    async fn run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<ConversationRunSummary, CoreError>;
}

/// Records one run's output. Calls are recorded in the order they are made.
#[async_trait]
pub(in crate::server) trait RunRecorder: Send + Sync {
    async fn queue_update(&self, update: AgentUpdate) -> Result<(), CoreError>;
    async fn queue_signal(&self, signal: ConversationSessionSignal) -> Result<(), CoreError>;
    async fn queue_event(
        &self,
        event_kind: ConversationEventKind,
        payload: Value,
    ) -> Result<(), CoreError>;
    /// Takes the harness's title for the conversation.
    async fn adopt_title(&self, title: String) -> Result<(), CoreError>;
    /// Records what became of a question on the tool call that asked it, in
    /// an open or a closed run.
    async fn record_question(
        &self,
        tool_call_id: String,
        question: TranscriptQuestion,
    ) -> Result<(), CoreError>;
    /// Returns once everything queued before it is recorded, with the first
    /// failure to record the run's output, if any.
    async fn flush(&self) -> Result<(), CoreError>;
}

/// A delegated child, as its parent lists it.
#[derive(Debug, Clone)]
pub(in crate::server) struct DelegatedChild {
    pub(in crate::server) conversation_id: ConversationID,
    pub(in crate::server) name: String,
    /// The task it was delegated, as its parent named it.
    pub(in crate::server) task_title: String,
}

/// What links a delegated child to its parent.
#[derive(Debug, Clone)]
pub(in crate::server) struct ChildLink {
    pub(in crate::server) parent: ConversationID,
    pub(in crate::server) agent_name: String,
    pub(in crate::server) task_title: String,
    pub(in crate::server) delegation_key: String,
    /// The parent's approval setting, which the child copies.
    pub(in crate::server) always_allow_tool_actions: bool,
    /// The seed the child's tile is drawn from: a random one ad hoc, none
    /// for a named agent's child, which draws its agent's current tile.
    pub(in crate::server) avatar_seed: Option<u32>,
    /// The named agent the child was started as, by id, so it keeps
    /// following that agent's tile when the agent is renamed.
    pub(in crate::server) named_agent_id: Option<String>,
    /// The parent's run that called `delegate`, so clients can show the
    /// child in that turn when the agent's transcript hides the call.
    pub(in crate::server) from_run: Option<ConversationRunID>,
}

/// What makes a conversation being created a delegated child.
pub(in crate::server) struct NewChild {
    pub(in crate::server) link: ChildLink,
    /// Kept with the child's first message.
    pub(in crate::server) task: DelegationTask,
}

/// How notes a run was to carry wait again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum PutBack {
    /// The run never started: they wait as before.
    AsBefore,
    /// Its prompt was never taken: they wait for the user. A deferred report
    /// stays deferred, waking no one, so its child still offers Send to
    /// Parent and that sends it.
    Held,
    /// Its prompt may have been taken: every note waits for the user,
    /// deferred reports too, so no wake carries one again on its own.
    AllHeld,
}

/// A note no prompt has carried yet.
#[derive(Debug, Clone)]
pub(in crate::server) struct WaitingNote {
    pub(in crate::server) message_id: ConversationMessageID,
    pub(in crate::server) note: DelegationNote,
    /// The child's final message, as much as the parent's prompt carries.
    pub(in crate::server) report: String,
}

/// Children, and the notes that pass between them and their parents.
#[async_trait]
pub(in crate::server) trait DelegationStore: Send + Sync {
    /// Creates a child with its first message, its link to its parent and the
    /// worktree it works in, if it has its own, in one step.
    async fn create_child(
        &self,
        working_root: WorkingRootSelection,
        title: String,
        message: ConversationInitialMessage,
        checkout: Option<&HeldCheckout>,
        child: NewChild,
    ) -> Result<ConversationCreateResult, CoreError>;

    /// Unlinks a child from the `delegate` call that failed to start it, so
    /// the parent's cards match calls to the children they started.
    async fn forget_delegation_key(&self, child: &ConversationID) -> Result<(), CoreError>;

    /// The conversation that delegated this one, while it exists.
    async fn parent_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<ConversationID>, CoreError>;

    /// The name a child was delegated as, and its parent, when it is one.
    async fn delegation_of(
        &self,
        conversation: &ConversationID,
    ) -> Result<Option<(ConversationID, String)>, CoreError>;

    async fn children(&self, parent: &ConversationID) -> Result<Vec<DelegatedChild>, CoreError>;

    /// Adds a note to the end of `conversation`'s transcript: a child's
    /// report or message in its parent, or a parent's message in its child.
    /// `report` is the message's body, which the prompt carries; the row
    /// shows the note's excerpt. A `delivered` note is only a record: no
    /// prompt will carry it.
    async fn post_note(
        &self,
        conversation: &ConversationID,
        note: &DelegationNote,
        report: String,
        delivered: bool,
    ) -> Result<(), CoreError>;

    /// The prompt that delivers waiting notes, as a pending input of a
    /// message the transcript does not show. It records which notes its text
    /// holds, `carried`, for a retry of it.
    async fn post_note_delivery(
        &self,
        parent: &ConversationID,
        body: String,
        carried: &[WaitingNote],
    ) -> Result<ConversationRunInput, CoreError>;

    /// The notes `input`'s message holds when it is a note delivery, as a
    /// retry of one is, by their message ids. `None` for any other message,
    /// and for a delivery with no readable record.
    async fn note_delivery_carried(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<Option<Vec<ConversationMessageID>>, CoreError>;

    async fn waiting_notes(&self, parent: &ConversationID) -> Result<Vec<WaitingNote>, CoreError>;

    async fn mark_notes_delivered(&self, notes: &[WaitingNote]) -> Result<(), CoreError>;

    /// Send to Parent: these deferred notes wake their parent like any other
    /// report. The user asked, so a hold an uncertain send left on one goes
    /// too.
    async fn undefer_notes(&self, notes: &[WaitingNote]) -> Result<(), CoreError>;

    /// Writes these notes back as they were read, flags and all, as a refused
    /// Send to Parent leaves its reports.
    async fn restore_notes(&self, notes: &[WaitingNote]) -> Result<(), CoreError>;

    /// These notes stop waking anyone and wait for the user, as a capped
    /// child's or a stopped parent's do.
    async fn hold_notes_for_user(&self, notes: &[WaitingNote]) -> Result<(), CoreError>;

    /// Notes a run was to carry, all waiting again or none.
    async fn return_notes(&self, notes: &[WaitingNote], put_back: PutBack)
        -> Result<(), CoreError>;

    /// The worktrees deleting `conversations` would release, each with its
    /// branch.
    async fn worktrees_released_by(
        &self,
        conversations: &[ConversationID],
    ) -> Result<Vec<(ProjectSourceID, String)>, CoreError>;

    /// Whether a worktree's source was removed, as opposed to detached only
    /// because its project left the workspace with the folder still there.
    /// None when it cannot be read.
    async fn worktree_removed(&self, source: &ProjectSourceID) -> Option<bool>;
}

/// The session a conversation's latest run speaks to.
#[derive(Debug, Clone)]
pub(in crate::server) struct ActiveSession {
    pub(in crate::server) id: String,
    pub(in crate::server) engine_id: String,
    pub(in crate::server) external_session_id: Option<String>,
    /// The permission mode the agent last confirmed for it.
    pub(in crate::server) current_mode_id: Option<String>,
    /// How full the context was when the agent last reported, as
    /// `ConversationContextUsage` JSON.
    pub(in crate::server) context_usage: Option<String>,
}

/// Earlier turns as a prompt carries them, and what they hold.
pub(in crate::server) struct HistoryReplayText {
    pub(in crate::server) text: String,
    pub(in crate::server) replay: ConversationHistoryReplay,
}

/// Entries a page of history holds when the reader does not say.
pub(in crate::server) const HISTORY_DEFAULT_ENTRIES: usize = 20;
/// The most entries one page of history holds.
pub(in crate::server) const HISTORY_MAX_ENTRIES: usize = 50;

/// What the coordinator reads of a conversation and never changes.
#[async_trait]
pub(in crate::server) trait ConversationReader: Send + Sync {
    async fn detail(&self, conversation: &ConversationID) -> Result<ConversationDetail, CoreError>;

    async fn title(&self, conversation: &ConversationID) -> Result<String, CoreError>;

    /// Read on every permission request, so a change applies mid-turn.
    async fn always_allow_tool_actions(
        &self,
        conversation: &ConversationID,
    ) -> Result<bool, CoreError>;

    async fn working_root(
        &self,
        conversation: &ConversationID,
    ) -> Result<WorkingRootSummary, CoreError>;

    async fn input(
        &self,
        conversation: &ConversationID,
        input: &ConversationRunInputID,
    ) -> Result<ConversationRunInput, CoreError>;

    /// The conversation's latest runs, newest first.
    async fn recent_runs(
        &self,
        conversation: &ConversationID,
        limit: u32,
    ) -> Result<Vec<ConversationRunSummary>, CoreError>;

    /// The session a run on `engine` in the conversation's current folders
    /// can resume, with what the agent last confirmed for it.
    async fn resumable_session(
        &self,
        conversation: &ConversationID,
        engine: &EngineID,
    ) -> Result<Option<(AgentSessionID, ConfirmedSelection)>, CoreError>;

    /// The active session the conversation's latest run speaks to. A named
    /// session that is not that one is stale: after an engine switch the
    /// other engine's session can still be active.
    async fn active_session(
        &self,
        conversation: &ConversationID,
        named: Option<&AgentSessionID>,
    ) -> Result<Option<ActiveSession>, CoreError>;

    /// Distinct (engine, session) pairs, for adapter-side cleanup before the
    /// conversation is deleted.
    async fn harness_sessions(
        &self,
        conversation: &ConversationID,
    ) -> Result<Vec<(EngineID, AgentSessionID)>, CoreError>;

    /// Whether the session `run` is about to bind has yet to be sent the
    /// conversation's earlier turns. Read before the run binds it.
    async fn session_needs_history(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        session: &AgentSessionID,
    ) -> Result<bool, CoreError>;

    /// The conversation's turns before `message`, for a session that never
    /// saw them. `None` when nothing came before it.
    async fn history_replay(
        &self,
        conversation: &ConversationID,
        message: &ConversationMessageID,
    ) -> Result<Option<HistoryReplayText>, CoreError>;

    /// A page of history as text. `before` is a position a previous page
    /// named.
    async fn history_page(
        &self,
        conversation: &ConversationID,
        before: Option<u64>,
        limit: usize,
    ) -> Result<String, CoreError>;

    /// One tool call's input and a page of its saved text, from `offset`
    /// bytes in.
    async fn tool_output(
        &self,
        conversation: &ConversationID,
        tool_call_id: &str,
        offset: u64,
    ) -> Result<String, CoreError>;

    /// The run's final message, whole up to a bound. Empty when it wrote
    /// none.
    async fn final_report(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError>;

    /// The start of the run's final message, enough for a banner.
    async fn final_preview(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
    ) -> Result<String, CoreError>;
}

/// The connected app: what it is told, and what it is asked.
#[async_trait]
pub(in crate::server) trait Client: Send + Sync {
    fn event_delta(&self, delta: ConversationEventDeltaParams);
    fn conversations_changed(&self, workspace: &WorkspaceID);
    /// Waits for the user without a limit, and reads as cancelled when no
    /// answer can come. Dropping the wait withdraws the request.
    async fn ask_permission(&self, ask: &AgentRequestPermissionParams) -> AgentPermissionOutcome;
    /// As [`Client::ask_permission`], for a question.
    async fn ask_question(&self, ask: &AgentAskQuestionParams) -> AgentQuestionOutcome;
}

/// What the settle check found when its delay ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum Settle {
    /// The conversation and everything it delegated are idle.
    Idle,
    /// A child still works; its end settles the conversation again.
    Waiting,
    /// The conversation works again, or Ottam is quitting: the run is not
    /// unseen.
    Drop,
}

/// A run that ended and may become unseen once its tree is idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) struct Ended {
    pub(in crate::server) workspace_id: WorkspaceID,
    pub(in crate::server) run_id: ConversationRunID,
    pub(in crate::server) reason: AttentionReason,
    pub(in crate::server) title: String,
    pub(in crate::server) detail: Option<String>,
}

impl Ended {
    /// The ended run's attention, when its status can be unseen.
    pub(in crate::server) fn from_status(
        workspace_id: WorkspaceID,
        run_id: ConversationRunID,
        status: &ConversationRunStatus,
        error: &Value,
        title: String,
    ) -> Option<Self> {
        let reason = match status {
            ConversationRunStatus::Completed => AttentionReason::Completed,
            ConversationRunStatus::Failed => AttentionReason::Failed,
            _ => return None,
        };
        let detail = (reason == AttentionReason::Failed)
            .then(|| error.get("message").and_then(Value::as_str))
            .flatten()
            .and_then(clip);
        Some(Self {
            workspace_id,
            run_id,
            reason,
            title,
            detail,
        })
    }

    /// For a completed run: it shows the start of its last message, as
    /// markdown, since presenting it as text is the client's job.
    pub(in crate::server) fn with_message(mut self, message: &str) -> Self {
        self.detail = clip(message);
        self
    }
}

/// Longest detail sent, in characters, the stored message preview's size.
/// It bounds the payload only: the cut a user sees is the client's, made
/// after it renders the markdown.
pub(in crate::server) const DETAIL_CHARS: usize = 4096;

/// `text` as an [`excerpt`] of [`DETAIL_CHARS`]; `None` when blank.
pub(in crate::server) fn clip(text: &str) -> Option<String> {
    Some(excerpt(text, DETAIL_CHARS)).filter(|text| !text.is_empty())
}

/// What an ask needs to be shown. The title is read while the ask waits, so
/// it never delays the request.
pub(in crate::server) struct AskInfo {
    pub(in crate::server) workspace_id: WorkspaceID,
    pub(in crate::server) conversation_id: ConversationID,
    pub(in crate::server) run_id: ConversationRunID,
    pub(in crate::server) reason: AttentionReason,
    pub(in crate::server) detail: Option<String>,
    pub(in crate::server) title: BoxFuture<'static, String>,
}

/// Which conversations want the user.
pub(in crate::server) trait Attention: Send + Sync {
    fn is_focused(&self, conversation: &ConversationID) -> bool;
    /// Whether an ended run of the conversation still waits to settle.
    fn has_candidate(&self, conversation: &ConversationID) -> bool;
    /// A run ended. `ended` is what it would be unseen as, or `None` when it
    /// can't be.
    fn run_ended(&self, conversation: &ConversationID, ended: Option<Ended>);
    /// The conversation's tree is idle: its ended run becomes unseen after a
    /// delay, if `check` still finds it idle.
    fn settle(
        &self,
        conversation: &ConversationID,
        check: Box<dyn FnOnce() -> BoxFuture<'static, Settle> + Send>,
    );
    fn forget_conversation(&self, conversation: &ConversationID);
    /// Shows an ask that waits on the user until the guard drops.
    fn begin_ask(&self, ask: AskInfo) -> Box<dyn Send + Sync>;
}

/// A checkout made for a child, which holds its slot until the checkout is
/// recorded or discarded.
pub(in crate::server) struct HeldCheckout {
    pub(in crate::server) canonical_path: String,
    pub(in crate::server) primary_path: String,
    pub(in crate::server) worktree: WorktreeSummary,
    /// The exact branch ref it was cut from; none for a detached HEAD.
    pub(in crate::server) base_ref: Option<String>,
    pub(in crate::server) slot: Box<dyn Send + Sync>,
}

/// What a worktree holds that its base does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) struct WorktreeWork {
    /// Changed, staged and untracked paths.
    pub(in crate::server) uncommitted: u32,
    /// Commits on the branch since it was cut.
    pub(in crate::server) branch_commits: u32,
    /// Commits at its HEAD that no branch, tag or remote holds.
    pub(in crate::server) unbranched_commits: u32,
}

/// What a parent asks to remove: the worktree only `conversation` works in,
/// whose commits the parent's checkout at `parent_path` must all hold.
pub(in crate::server) struct SoleRemoval {
    pub(in crate::server) workspace_id: WorkspaceID,
    pub(in crate::server) source_id: ProjectSourceID,
    pub(in crate::server) conversation: ConversationID,
    pub(in crate::server) parent_path: String,
    /// What the caller keeps in place while the removal runs, as
    /// delegation's folder mark: dropped once the removal is settled, or
    /// refused or abandoned before Git starts, whether or not the caller
    /// still waits.
    pub(in crate::server) mark: Box<dyn RemovalMark>,
}

/// Delegation's folder mark, carried with a parent's removal
/// ([`SoleRemoval::mark`]).
pub(in crate::server) trait RemovalMark: Send {
    /// Git removed the folder; called before the mark drops, so it can tell
    /// a removal that kept the folder from one that did not.
    fn folder_removed(&mut self);
}

/// Worktrees for isolated children.
#[async_trait]
pub(in crate::server) trait Worktrees: Send + Sync {
    /// Cuts a worktree of `project` from where the checkout at `head_path`
    /// stands. Fails at once when no slot is free.
    async fn checkout(
        &self,
        workspace: &WorkspaceID,
        project: &ProjectID,
        head_path: String,
        message: String,
    ) -> Result<HeldCheckout, CoreError>;

    /// Undoes a checkout whose conversation was never recorded.
    async fn discard(&self, held: HeldCheckout);

    async fn work(&self, path: &str, worktree: &WorktreeSummary)
        -> Result<WorktreeWork, CoreError>;

    /// [`Worktrees::work`], and whether the checkout at `parent_path` lacks
    /// any commit of it.
    async fn work_unmerged_into(
        &self,
        path: &str,
        worktree: &WorktreeSummary,
        parent_path: &str,
    ) -> Result<(WorktreeWork, bool), CoreError>;

    /// Removes a worktree only one conversation works in, leaving that
    /// conversation detached.
    async fn remove_sole(&self, request: SoleRemoval) -> Result<WorktreeRemoval, CoreError>;
}

/// An agent the user named and configured.
#[derive(Debug, Clone)]
pub(in crate::server) struct NamedAgent {
    pub(in crate::server) id: String,
    pub(in crate::server) name: String,
    pub(in crate::server) engine_id: String,
    pub(in crate::server) model_id: Option<String>,
    pub(in crate::server) mode_id: Option<String>,
    pub(in crate::server) instructions: String,
}

/// What delegation reaches beyond the conversation a run belongs to.
#[async_trait]
pub(in crate::server) trait DelegationHost: Send + Sync {
    fn conversations(&self, workspace: &WorkspaceID) -> Conversations;
    async fn named_agents(&self) -> Result<Vec<NamedAgent>, CoreError>;
    /// None when worktrees cannot be made here.
    fn worktrees(&self) -> Option<Arc<dyn Worktrees>>;
}

#[cfg(test)]
mod confirmed_selection_tests {
    use super::ConfirmedSelection;

    fn selection(
        mode: Option<&str>,
        model: Option<&str>,
        level: Option<&str>,
    ) -> ConfirmedSelection {
        ConfirmedSelection {
            mode_id: mode.map(str::to_string),
            model_id: model.map(str::to_string),
            thought_level_id: level.map(str::to_string),
        }
    }

    #[test]
    fn a_newer_confirmation_keeps_levels_with_their_model() {
        let mut stored = selection(Some("plan"), Some("a"), Some("high"));
        stored.confirm(selection(None, Some("a"), None));
        assert_eq!(stored, selection(Some("plan"), Some("a"), Some("high")));
        stored.confirm(selection(None, Some("b"), None));
        assert_eq!(stored, selection(Some("plan"), Some("b"), None));
        stored.confirm(selection(Some("auto"), None, Some("low")));
        assert_eq!(stored, selection(Some("auto"), Some("b"), Some("low")));
    }
}
