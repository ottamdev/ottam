//! Orchestration commands: what an agent or the user asks of delegation,
//! whichever transport carried the request. See
//! `docs/architecture/backend/mcp.md` § Delegation.
//!
//! A transport validates who is asking and turns the request into a command;
//! the coordinator decides it. Role, ownership, approval and turn checks
//! belong to the coordinator, so an agent's tool call and a user's action
//! follow one set of rules. Agent commands carry an [`AgentCaller`]; user
//! commands carry none, because the user's authority is the app's.
//!
//! Nothing here names MCP or the JSONL protocol's requests, so the
//! coordinator can move into its own crate.

use crate::agent::{AgentId, HarnessSessionId};
use futures::future::BoxFuture;
use ottam_protocol::{ConversationID, ConversationRunSummary, WorkspaceID};

/// An agent session making a call, as its transport validated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentCaller {
    pub(crate) workspace_id: WorkspaceID,
    pub(crate) conversation_id: ConversationID,
    pub(crate) agent_id: AgentId,
    /// The calling session, which ties a call to the turn running on it.
    /// `None` when the transport cannot name it; the call then has no turn.
    pub(crate) session_id: Option<HarnessSessionId>,
}

/// What a caller's conversation may do in a delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Not delegated: it may delegate and manage its children.
    Parent,
    /// A delegated child: it reports to its parent and delegates nothing.
    Child,
}

/// The agents a parent can delegate to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DelegationTargets {
    /// The named agents' names.
    pub(crate) named: Vec<String>,
    /// The installed agents, as `(id, display name)`.
    pub(crate) installed: Vec<(String, String)>,
}

/// Who runs a delegated task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DelegateTarget {
    /// A named agent, which brings its own engine, model and mode.
    Named(String),
    /// An installed agent by id or name, or with no engine the caller's own,
    /// with an optional model and mode by id or name.
    Agent {
        engine: Option<String>,
        model: Option<String>,
        mode: Option<String>,
    },
}

impl Default for DelegateTarget {
    fn default() -> Self {
        Self::Agent {
            engine: None,
            model: None,
            mode: None,
        }
    }
}

/// Hand a task to a new child conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Delegate {
    pub(crate) target: DelegateTarget,
    /// Names the task in the parent and the sidebar; absent, the prompt's
    /// first line does.
    pub(crate) title: Option<String>,
    pub(crate) prompt: String,
    /// Whether the child works in a new worktree of its own rather than
    /// its parent's folder.
    pub(crate) worktree: bool,
}

/// Read a page of a conversation's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReadHistory {
    /// Absent, a child's parent or the caller's own conversation.
    pub(crate) conversation: Option<String>,
    pub(crate) before: Option<u64>,
    pub(crate) limit: Option<u64>,
}

/// Read one tool call's input and output from a conversation's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReadToolCall {
    /// As in [`ReadHistory::conversation`].
    pub(crate) conversation: Option<String>,
    pub(crate) tool_call_id: String,
    pub(crate) offset: Option<u64>,
}

/// A delegated child, as its parent names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildName {
    pub(crate) name: String,
    pub(crate) conversation_id: ConversationID,
}

/// A child's state, as `list_children` and the status block name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildState {
    Working,
    WaitingOnPermission,
    Idle,
    Failed,
    Stopped,
}

impl ChildState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::WaitingOnPermission => "waiting on a permission",
            Self::Idle => "idle",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// One child in a parent's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildListing {
    pub(crate) child: ChildName,
    pub(crate) state: ChildState,
    /// Where a child with a worktree of its own left its work: its branch,
    /// folder and what merging would leave out, or why it is unavailable.
    pub(crate) worktree: Option<String>,
    /// The start of its latest turn's final message, when it has one.
    pub(crate) report_excerpt: Option<String>,
}

/// A child's own worktree, removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemovedWorktree {
    pub(crate) child: ChildName,
    pub(crate) path: String,
    pub(crate) branch: String,
    /// False when the branch had no commits of its own and was deleted.
    pub(crate) branch_kept: bool,
    /// What Git said besides, if anything.
    pub(crate) note: Option<String>,
}

/// When a message reaches the conversation it was sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// It was idle, and a run carrying the message has started.
    Now,
    /// It is working, and reads the message when its turn ends.
    AtTurnEnd,
    /// Its automatic wake-ups are used up; the message waits for the user.
    HeldForUser,
}

/// What `stop_child` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildStop {
    Stopped,
    /// It had no running turn.
    NotWorking(ChildState),
}

/// What happens to a deleted conversation's children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildrenOnDelete {
    /// They stop working and become top-level conversations.
    Keep,
    Delete,
}

/// Why a command was refused, for a caller to act on. A refused command
/// changed nothing, except a [`RefusalKind::Failed`] one, which names what
/// it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalKind {
    /// Ottam cannot take the command now: it is starting or shutting down.
    Unavailable,
    /// A delegated child asked for a parent's command.
    ChildCannotDelegate,
    /// A conversation that was not delegated asked for a child's command.
    NotDelegated,
    /// The child named is none of the caller's, or more than one.
    UnknownChild,
    /// The agent, model or mode named is not one Ottam can run.
    UnknownTarget,
    /// The mode would let the child act without asking where its parent
    /// asks.
    ModeNotAllowed,
    /// The caller already has the most working children it may.
    TooManyWorking,
    /// The turn that made the call ended or is stopping.
    StaleTurn,
    /// A worktree could not be cut, used or removed: the folder is not a
    /// git project, the child's worktree is gone, or removing it could lose
    /// work.
    Worktree,
    /// The command was taken but failed partway.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) kind: RefusalKind,
    /// Says why, to the agent that called.
    pub(crate) message: String,
}

impl Refusal {
    pub(crate) fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn child_cannot_delegate() -> Self {
        Self::new(
            RefusalKind::ChildCannotDelegate,
            "A delegated agent cannot delegate; report back to your parent instead",
        )
    }

    pub(crate) fn not_delegated() -> Self {
        Self::new(
            RefusalKind::NotDelegated,
            "This conversation was not delegated, so it has no parent to message.",
        )
    }
}

/// The agent commands, decided by the coordinator. Every one returns at
/// once and none waits on a child.
pub(crate) trait Orchestrator: Send + Sync + 'static {
    fn role(&self, caller: &AgentCaller) -> BoxFuture<'_, Role>;
    /// The agents [`Orchestrator::delegate`] takes.
    fn delegation_targets(&self) -> BoxFuture<'_, DelegationTargets>;
    /// Starts a child; the name and conversation it runs under.
    fn delegate(
        &self,
        caller: AgentCaller,
        command: Delegate,
    ) -> BoxFuture<'_, Result<ChildName, Refusal>>;
    fn list_children(
        &self,
        caller: AgentCaller,
    ) -> BoxFuture<'_, Result<Vec<ChildListing>, Refusal>>;
    /// `child` is a child's conversation id, or its task title or agent
    /// name when only one child has it.
    fn message_child(
        &self,
        caller: AgentCaller,
        child: String,
        message: String,
    ) -> BoxFuture<'_, Result<(ChildName, Delivery), Refusal>>;
    fn stop_child(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> BoxFuture<'_, Result<(ChildName, ChildStop), Refusal>>;
    /// Remove the worktree a child works in alone, once nothing in it would
    /// be lost.
    fn remove_child_worktree(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> BoxFuture<'_, Result<RemovedWorktree, Refusal>>;
    fn message_parent(
        &self,
        caller: AgentCaller,
        message: String,
    ) -> BoxFuture<'_, Result<Delivery, Refusal>>;
    /// The caller's own conversation: ids, agent, related agents and usage,
    /// as text.
    fn conversation_info(&self, caller: AgentCaller) -> BoxFuture<'_, Result<String, Refusal>>;
    /// A page of history, as text.
    fn read_history(
        &self,
        caller: AgentCaller,
        command: ReadHistory,
    ) -> BoxFuture<'_, Result<String, Refusal>>;
    /// A page of one tool call, as text.
    fn read_tool_call(
        &self,
        caller: AgentCaller,
        command: ReadToolCall,
    ) -> BoxFuture<'_, Result<String, Refusal>>;
}

/// The run a user command started, if it had anything to deliver.
#[derive(Debug, Clone)]
pub(crate) struct NotesDelivered {
    pub(crate) run: Option<ConversationRunSummary>,
}
