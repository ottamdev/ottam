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
//! This crate is the contract alone: the coordinator that implements
//! [`Orchestrator`] lives in Core. Nothing here names MCP or the JSONL
//! protocol's requests. What only the user may do, such as continuing past
//! the wake-up limit, is never a method of [`Orchestrator`], which agents'
//! calls reach.

mod session_tools;

pub use session_tools::{GrantedTools, PendingGrant, SessionGrant, SessionTools};

use futures::future::BoxFuture;
use ottam_agent::{AgentId, HarnessSessionId};
use ottam_protocol::{ConversationID, ConversationRunSummary, WorkspaceID};

/// An agent session making a call, as its transport validated it.
///
/// Holding one is the authority to act as that conversation, so only an
/// entry point that has validated the session builds one, through
/// [`AgentCaller::for_validated_session`]; it never comes from a call's
/// arguments. The fields are private, so no holder can turn it into another
/// caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCaller {
    workspace_id: WorkspaceID,
    conversation_id: ConversationID,
    agent_id: AgentId,
    session_id: Option<HarnessSessionId>,
}

impl AgentCaller {
    /// The caller an entry point has just validated, as from a live session
    /// token. Never build one from anything the agent sent in a call.
    pub fn for_validated_session(
        workspace_id: WorkspaceID,
        conversation_id: ConversationID,
        agent_id: AgentId,
        session_id: Option<HarnessSessionId>,
    ) -> Self {
        Self {
            workspace_id,
            conversation_id,
            agent_id,
            session_id,
        }
    }

    pub fn workspace_id(&self) -> &WorkspaceID {
        &self.workspace_id
    }

    pub fn conversation_id(&self) -> &ConversationID {
        &self.conversation_id
    }

    pub fn agent_id(&self) -> &AgentId {
        &self.agent_id
    }

    /// The calling session, which ties a call to the turn running on it.
    /// `None` when the transport cannot name it; the call then has no turn.
    pub fn session_id(&self) -> Option<&HarnessSessionId> {
        self.session_id.as_ref()
    }
}

/// What a caller's conversation may do in a delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Not delegated: it may delegate and manage its children.
    Parent,
    /// A delegated child: it reports to its parent and delegates nothing.
    Child,
}

/// The agents a parent can delegate to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DelegationTargets {
    /// The named agents' names.
    pub named: Vec<String>,
    /// The installed agents, as `(id, display name)`.
    pub installed: Vec<(String, String)>,
}

/// Who runs a delegated task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateTarget {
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
pub struct Delegate {
    pub target: DelegateTarget,
    /// Names the task in the parent and the sidebar; absent, the prompt's
    /// first line does.
    pub title: Option<String>,
    pub prompt: String,
    /// Whether the child works in a new worktree of its own rather than
    /// its parent's folder.
    pub worktree: bool,
}

/// Read a page of a conversation's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadHistory {
    /// Absent, a child's parent or the caller's own conversation.
    pub conversation: Option<String>,
    pub before: Option<u64>,
    pub limit: Option<u64>,
}

/// Read one tool call's input and output from a conversation's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadToolCall {
    /// As in [`ReadHistory::conversation`].
    pub conversation: Option<String>,
    pub tool_call_id: String,
    pub offset: Option<u64>,
}

/// A delegated child, as its parent names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildName {
    pub name: String,
    pub conversation_id: ConversationID,
}

/// A child's state, as `list_children` and the status block name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildState {
    Working,
    WaitingOnPermission,
    Idle,
    Failed,
    Stopped,
}

impl ChildState {
    pub fn label(self) -> &'static str {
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
pub struct ChildListing {
    pub child: ChildName,
    pub state: ChildState,
    /// Where a child with a worktree of its own left its work: its branch,
    /// folder and what merging would leave out, or why it is unavailable.
    pub worktree: Option<String>,
    /// The start of its latest turn's final message, when it has one.
    pub report_excerpt: Option<String>,
}

/// A child's own worktree, removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedWorktree {
    pub child: ChildName,
    pub path: String,
    pub branch: String,
    /// False when the branch had no commits of its own and was deleted.
    pub branch_kept: bool,
    /// What Git said besides, if anything.
    pub note: Option<String>,
}

/// When a message reaches the conversation it was sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// It was idle, and a run carrying the message has started.
    Now,
    /// It is working, and reads the message when its turn ends.
    AtTurnEnd,
    /// Its automatic wake-ups are used up; the message waits for the user.
    HeldForUser,
}

/// What `stop_child` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildStop {
    Stopped,
    /// It had no running turn.
    NotWorking(ChildState),
}

/// What happens to a deleted conversation's children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildrenOnDelete {
    /// They stop working and become top-level conversations.
    Keep,
    Delete,
}

/// Why a command was refused, for a caller to act on. A refused command
/// changed nothing, except a [`RefusalKind::Failed`] one, which names what
/// it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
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
pub struct Refusal {
    pub kind: RefusalKind,
    /// Says why, to the agent that called.
    pub message: String,
}

impl Refusal {
    pub fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn child_cannot_delegate() -> Self {
        Self::new(
            RefusalKind::ChildCannotDelegate,
            "A delegated agent cannot delegate; report back to your parent instead",
        )
    }

    pub fn not_delegated() -> Self {
        Self::new(
            RefusalKind::NotDelegated,
            "This conversation was not delegated, so it has no parent to message.",
        )
    }
}

/// The agent commands, decided by the coordinator. Every one returns at
/// once and none waits on a child. User-only actions stay off this trait.
pub trait Orchestrator: Send + Sync + 'static {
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
pub struct NotesDelivered {
    pub run: Option<ConversationRunSummary>,
}
