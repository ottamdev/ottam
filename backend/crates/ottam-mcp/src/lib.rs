//! Core's MCP proxy: agents reach every MCP server through one loopback
//! listener, and core is the MCP client to the servers behind it. See
//! `docs/architecture/backend/mcp.md`.
//!
//! Core supplies what this crate does not own: the open database, the secret
//! store, the [`Orchestrator`](ottam_orchestrator::Orchestrator) behind
//! Ottam's own tools, the broker questions go to, and computer use's driver
//! route and [`ComputerConsent`]. A caller's identity comes only from a live
//! session token, so [`McpCaller`] cannot be built outside this crate.

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod calls;
mod computer;
mod computer_use_target;
mod config;
mod ottam;
mod entries;
mod error;
mod import;
mod managed;
mod oauth;
mod proxy;
mod runtime;
mod secrets;
mod service;
mod tokens;
mod upstream;

#[cfg(test)]
mod tests;

pub use calls::CallOrigin;
pub use computer::{bundled_driver, ComputerConsent, ComputerRoute, ControlHold, GrantFailureHook};
pub use computer_use_target::{app_for_pid, App, Targets as ComputerTargets};
pub use config::McpServers;
pub use error::{McpError, McpErrorKind};
pub use oauth::redirect_port;
pub use proxy::{McpProxy, McpSessions};
pub use runtime::{McpNotice, McpNoticeSink, McpRuntime, McpToolchain};
pub use secrets::{default_secret_store, SecretStore};
pub use ottam_orchestrator::SessionGrant;
pub use service::McpService;
pub use tokens::{McpCaller, McpGrant, McpTokens};

use ottam_agent::{HarnessAdapter, McpServerEntry};
use std::sync::Arc;
use tokens::GrantRequest;

impl McpSessions {
    /// A token for a session about to be opened or restored, and one entry
    /// per path in `names` carrying it. `None` for no names, so the session
    /// is sent none and no token is minted.
    pub(crate) fn grant(
        &self,
        adapter: &Arc<dyn HarnessAdapter>,
        names: Vec<String>,
        request: GrantRequest,
    ) -> Option<(McpGrant, Vec<McpServerEntry>)> {
        if names.is_empty() {
            return None;
        }
        let grant = self.tokens().mint(adapter, request);
        let authorization = grant.authorization();
        let entries = names
            .into_iter()
            .map(|name| McpServerEntry {
                url: self.server_url(&name),
                headers: vec![("Authorization".to_string(), authorization.clone())],
                name,
            })
            .collect();
        Some((grant, entries))
    }
}

/// Fixtures for Core's unit tests. Only dev-dependencies enable
/// `test-support`, so nothing here can name a caller in a shipped core.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use crate::tokens::{BoundSession, McpCaller};
    use ottam_agent::{AgentId, HarnessSessionId};
    use ottam_orchestrator::AgentCaller;
    use ottam_protocol::{ConversationID, WorkspaceID};
    use serde_json::{Map, Value};

    #[cfg(any(test_seams, not(target_os = "macos")))]
    pub use crate::secrets::MemorySecretStore;

    /// The caller of a token bound to one session.
    pub fn caller(
        workspace_id: WorkspaceID,
        conversation_id: ConversationID,
        agent_id: AgentId,
        session_id: HarnessSessionId,
    ) -> McpCaller {
        McpCaller {
            workspace_id,
            conversation_id,
            agent_id,
            generation: 1,
            session_id: Some(session_id),
            shared: false,
            sessions: Vec::new(),
            servers: Vec::new(),
        }
    }

    /// The caller of a token that `sessions` share in one workspace, minted
    /// for the first of them.
    pub fn shared_caller(
        workspace_id: WorkspaceID,
        agent_id: AgentId,
        sessions: Vec<(HarnessSessionId, ConversationID)>,
    ) -> McpCaller {
        let (_, minted_for) = sessions.first().expect("a session").clone();
        McpCaller {
            workspace_id: workspace_id.clone(),
            conversation_id: minted_for,
            agent_id,
            generation: 1,
            session_id: None,
            shared: true,
            sessions: sessions
                .into_iter()
                .map(|(session_id, conversation_id)| BoundSession {
                    session_id,
                    conversation_id,
                    workspace_id: workspace_id.clone(),
                })
                .collect(),
            servers: Vec::new(),
        }
    }

    /// The caller Ottam's own tools name for a call carrying `meta`.
    pub fn ottam_caller(caller: &McpCaller, meta: Option<&Map<String, Value>>) -> AgentCaller {
        crate::ottam::agent_caller(&caller.clone().attributed(meta))
    }
}
