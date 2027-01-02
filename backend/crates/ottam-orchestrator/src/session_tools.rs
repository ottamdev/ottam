//! The tools an agent session is given, as the coordinator asks for them.
//! MCP implements this; the coordinator never learns what serves the tools.

use futures::future::BoxFuture;
use ottam_agent::{AgentId, HarnessAdapter, HarnessSessionId, McpServerEntry};
use ottam_protocol::{ConversationID, WorkspaceID};
use std::path::Path;
use std::sync::Arc;

/// The session a run is about to open or restore.
pub struct SessionGrant<'a> {
    pub adapter: &'a Arc<dyn HarnessAdapter>,
    pub workspace_id: WorkspaceID,
    pub conversation_id: ConversationID,
    pub agent_id: AgentId,
    /// The session's working directory, where an existing setup's
    /// project-scoped servers are looked up.
    pub cwd: &'a Path,
}

/// Authority granted to a session that is not open yet. Dropping it unbound
/// gives the authority up, so a cancelled or failed launch leaves none
/// behind.
pub trait PendingGrant: Send {
    /// Ties the grant to the session the agent opened or restored.
    fn bind(self: Box<Self>, session_id: HarnessSessionId);
}

/// A session's grant, and the entries that carry it to the agent.
pub type GrantedTools = (Box<dyn PendingGrant>, Vec<McpServerEntry>);

pub trait SessionTools: Send + Sync {
    /// The entries a session is given and the grant they carry, or `None`
    /// when there are none to give.
    fn grant<'a>(
        &'a self,
        session: SessionGrant<'a>,
    ) -> BoxFuture<'a, Option<GrantedTools>>;

    /// Ends what a deleted conversation's sessions were granted.
    fn revoke_conversation(&self, conversation_id: &ConversationID);
}
