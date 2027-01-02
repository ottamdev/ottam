//! The configured servers, their upstream connections, and their proxy
//! paths, kept in step: `mcp.*` requests go through here, so a server's path
//! appears with it, follows a rename, and goes with it. Sign-ins start here
//! too, and a server's tokens go with it.

use super::calls::{self, CallOrigin, UpstreamEvents};
use super::computer::{
    computer_server_id, ComputerConsent, ComputerEndpoint, ComputerRoute, GrantFailureHook,
    COMPUTER_ROUTE,
};
use super::config::McpServers;
use super::entries;
use super::import;
use super::managed::ManagedEndpoint;
use super::oauth::{Finished, SignIns, StoredOAuth};
use super::ottam::{OttamEndpoint, OTTAM_ROUTE};
use super::proxy::{McpSessions, WeakRoutes};
use super::runtime::{McpNotice, McpNoticeSink, McpRuntime};
use super::tokens::{GrantRequest, McpGrant, TokenScope};
use super::upstream::McpWorkspace;
use crate::error::{McpError, McpErrorKind};
use futures::future::BoxFuture;
use ottam_agent::{HarnessPermissionBroker, HomeLayout, McpConnections, McpServerEntry};
use ottam_orchestrator::{GrantedTools, Orchestrator, PendingGrant, SessionGrant, SessionTools};
use ottam_protocol::{
    ConversationID, McpImportCandidatesResult, McpImportSource, McpServerConfig, McpServerID,
    McpServerState, McpServerStatus, McpServerSummary, McpServerTransport, McpSignInFinishedParams,
    McpSignInOutcome, McpSignInResult, WorkspaceID,
};
use rmcp::model::{ElicitRequestParams, ElicitResult};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long adding or changing a remote server waits for trying it.
const PROBE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct McpService {
    servers: McpServers,
    runtime: McpRuntime,
    sign_ins: Arc<SignIns>,
    proxy: Arc<OnceLock<ProxyLink>>,
}

struct ProxyLink {
    sessions: McpSessions,
    /// Whether the `ottam` path is served, so every session is given it.
    ottam: std::sync::atomic::AtomicBool,
    /// The `computer` path.
    computer: OnceLock<ComputerEndpoint>,
    /// Whether the `computer` path is served, so every session is given it:
    /// from launch whenever cua-driver is beside core, switch on or off.
    computer_served: std::sync::atomic::AtomicBool,
    /// One sync at a time, each reading the list once it holds this, so the
    /// last to run reflects every change already committed.
    sync: tokio::sync::Mutex<()>,
}

impl SessionTools for McpService {
    fn grant<'a>(
        &'a self,
        session: SessionGrant<'a>,
    ) -> BoxFuture<'a, Option<GrantedTools>> {
        Box::pin(async move {
            let (grant, entries) = McpService::grant(self, session).await?;
            Some((Box::new(grant) as Box<dyn PendingGrant>, entries))
        })
    }

    fn revoke_conversation(&self, conversation_id: &ConversationID) {
        McpService::revoke_conversation(self, conversation_id);
    }
}

impl McpService {
    /// Connections read the same `servers`, and so the same secret store, as
    /// requests do. Sign-ins return to `redirect_port` on loopback; `0`
    /// picks a free port for each, for tests.
    pub fn new(servers: McpServers, sink: McpNoticeSink, redirect_port: u16) -> Self {
        Self {
            runtime: McpRuntime::new(servers.clone(), sink),
            servers,
            sign_ins: Arc::new(SignIns::new(redirect_port)),
            proxy: Arc::default(),
        }
    }

    pub fn runtime(&self) -> &McpRuntime {
        &self.runtime
    }

    /// Stop any sign-in waiting and every connection; returns once every
    /// local process has been reaped.
    pub async fn shutdown(&self) {
        self.sign_ins.shutdown().await;
        if let Some(computer) = self.proxy.get().and_then(|proxy| proxy.computer.get()) {
            computer.shutdown().await;
        }
        self.runtime.shutdown().await;
    }

    pub fn redirect_uri(&self) -> String {
        self.sign_ins.redirect_uri()
    }

    /// Serve every configured server on the proxy, putting their questions
    /// to `broker`. Without this, servers are configured but unreachable,
    /// and sessions are granted none.
    pub async fn attach_proxy(
        &self,
        sessions: McpSessions,
        broker: Arc<dyn HarnessPermissionBroker>,
    ) -> Result<(), McpError> {
        let events: Arc<dyn UpstreamEvents> = Arc::new(ProxyEvents {
            routes: sessions.routes().downgrade(),
            broker,
        });
        self.runtime.set_events(events);
        let _ = self.proxy.set(ProxyLink {
            sessions,
            ottam: std::sync::atomic::AtomicBool::new(false),
            computer: OnceLock::new(),
            computer_served: std::sync::atomic::AtomicBool::new(false),
            sync: tokio::sync::Mutex::new(()),
        });
        self.sync_routes().await?;
        self.probe_signed_out();
        Ok(())
    }

    /// Serve Ottam's own tools on the reserved path, and give every
    /// session opened from now on its entry. Needs [`Self::attach_proxy`].
    pub fn serve_ottam(&self, tools: Arc<dyn Orchestrator>) {
        if let Some(proxy) = self.proxy.get() {
            proxy
                .sessions
                .routes()
                .insert(OTTAM_ROUTE, Arc::new(OttamEndpoint::new(tools)));
            proxy
                .ottam
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Serve cua-driver's tools on the reserved `computer` path, running
    /// `driver`, through whichever daemon socket `routes` holds. The path is
    /// served and given to every session from now on when `driver` exists;
    /// it lists tools only while the switch is on, and sessions hear when
    /// that changes. `on_grant_failure` runs when a call's result shows a
    /// missing macOS grant, and `consent` admits each call's target apps.
    /// Needs [`Self::attach_proxy`].
    pub async fn serve_computer(
        &self,
        routes: tokio::sync::watch::Receiver<ComputerRoute>,
        driver: PathBuf,
        on_grant_failure: GrantFailureHook,
        consent: Arc<dyn ComputerConsent>,
    ) {
        self.serve_computer_endpoint(routes, || {
            ComputerEndpoint::new(driver, on_grant_failure, consent)
        })
        .await;
    }

    /// [`Self::serve_computer`] with no consent gate, for fixture tools.
    #[cfg(test)]
    pub async fn serve_computer_ungated(
        &self,
        routes: tokio::sync::watch::Receiver<ComputerRoute>,
        driver: PathBuf,
        on_grant_failure: GrantFailureHook,
    ) {
        self.serve_computer_endpoint(routes, || {
            ComputerEndpoint::ungated(driver, on_grant_failure)
        })
        .await;
    }

    async fn serve_computer_endpoint(
        &self,
        mut routes: tokio::sync::watch::Receiver<ComputerRoute>,
        endpoint: impl FnOnce() -> ComputerEndpoint,
    ) {
        let Some(proxy) = self.proxy.get() else {
            return;
        };
        let computer = proxy.computer.get_or_init(endpoint).clone();
        if !computer.driver().is_file() {
            // No path; a daemon reported anyway means a broken bundle. The
            // task keeps only the driver's path: the endpoint holds core's
            // outbound sender, which must drop for core to exit.
            let driver = computer.driver().to_path_buf();
            tokio::spawn(async move {
                loop {
                    if routes.borrow_and_update().socket.is_some() {
                        tracing::warn!(
                            driver = %driver.display(),
                            "a computer-use daemon was reported, but cua-driver is not beside core"
                        );
                    }
                    if routes.changed().await.is_err() {
                        break;
                    }
                }
            });
            return;
        }
        // Before returning, so sessions restored at launch are given it.
        self.serve_computer_route(&computer).await;
        let service = self.clone();
        tokio::spawn(async move {
            loop {
                let route = routes.borrow_and_update().clone();
                let listed = computer.lists_tools();
                computer.set_route(route).await;
                // After the change, so the agents' re-list reads it.
                if computer.lists_tools() != listed {
                    service.computer_tools_changed();
                }
                tokio::select! {
                    changed = routes.changed() => if changed.is_err() { break },
                    () = computer.closed().cancelled() => break,
                }
            }
        });
    }

    #[cfg(test)]
    pub fn computer_socket(&self) -> Option<PathBuf> {
        self.proxy.get()?.computer.get()?.socket()
    }

    /// Tell every session on the `computer` path to list its tools again.
    fn computer_tools_changed(&self) {
        if let Some(proxy) = self.proxy.get() {
            proxy
                .sessions
                .routes()
                .notify_tools_changed(&computer_server_id(), None);
        }
    }

    /// Put the `computer` path on the proxy, once.
    async fn serve_computer_route(&self, computer: &ComputerEndpoint) {
        let Some(proxy) = self.proxy.get() else {
            return;
        };
        let _sync = proxy.sync.lock().await;
        if !proxy
            .computer_served
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            proxy
                .sessions
                .routes()
                .insert(COMPUTER_ROUTE, Arc::new(computer.clone()));
        }
    }

    /// Try each remote server without stored tokens once, in the
    /// background, so one that needs a sign-in shows signed out from
    /// launch, as it did when added, rather than not started.
    fn probe_signed_out(&self) {
        let (servers, runtime) = (self.servers.clone(), self.runtime.clone());
        tokio::spawn(async move {
            let Ok(list) = servers.list().await else {
                return;
            };
            let probed = list.into_iter().filter(|server| {
                is_remote(&server.config) && !super::config::is_reserved_name(&server.config.name)
            });
            for server in probed {
                if !servers.oauth(&server.server_id).signed_in().await {
                    runtime.probe(&server.server_id).await;
                }
            }
        });
    }

    /// The entries a session is given, and the token they carry: Ottam's
    /// own, and one per server on for its workspace, less the ones an
    /// existing setup already runs itself. The token holds a lease on each
    /// server, starting a local server's process for the workspace. `None`
    /// when there are none.
    pub async fn grant(
        &self,
        session: SessionGrant<'_>,
    ) -> Option<(McpGrant, Vec<McpServerEntry>)> {
        let proxy = self.proxy.get()?;
        let servers = match self.servers.list().await {
            Ok(servers) => servers,
            Err(error) => {
                tracing::warn!(
                    kind = ?error.kind,
                    "MCP servers could not be read for a session"
                );
                return None;
            }
        };
        let served = proxy.sessions.routes().served();
        let mut servers: Vec<McpServerSummary> = servers
            .into_iter()
            .filter(|server| {
                !server
                    .disabled_workspace_ids
                    .contains(&session.workspace_id)
            })
            .filter(|server| {
                served.get(&server.config.name) == Some(&Some(server.server_id.clone()))
            })
            .collect();
        let ottam = proxy.ottam.load(std::sync::atomic::Ordering::Acquire);
        let mut computer = proxy
            .computer_served
            .load(std::sync::atomic::Ordering::Acquire);
        if servers.is_empty() && !ottam && !computer {
            return None;
        }
        let definition = session.adapter.definition();
        if let Some(HomeLayout::Existing { path, environment }) = definition
            .instance
            .as_ref()
            .map(|instance| &instance.home)
            .filter(|_| !servers.is_empty() || computer)
        {
            let (harness, path, environment, cwd) = (
                definition.harness_id().to_owned(),
                path.clone(),
                environment.clone(),
                session.cwd.to_path_buf(),
            );
            let native = tokio::task::spawn_blocking(move || {
                let user_home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default();
                entries::native_servers(&harness, &path, &environment, &user_home, &cwd)
            })
            .await
            .unwrap_or_default();
            servers.retain(|server| !native.has(&server.config));
            // A setup's own `computer` server keeps its name; two entries
            // under one name would clash in the agent.
            computer &= !native.has_name(COMPUTER_ROUTE);
            if servers.is_empty() && !ottam && !computer {
                return None;
            }
        }
        let roots = match self.servers.workspace_roots(&session.workspace_id).await {
            Ok(roots) if !roots.is_empty() => roots,
            _ => vec![session.cwd.to_path_buf()],
        };
        let workspace = McpWorkspace {
            id: session.workspace_id.clone(),
            roots,
        };
        let mut names = Vec::new();
        if ottam {
            names.push(OTTAM_ROUTE.to_owned());
        }
        let mut unleased = Vec::new();
        if computer {
            names.push(COMPUTER_ROUTE.to_owned());
            unleased.push(computer_server_id());
        }
        let mut leases = Vec::new();
        for server in servers {
            let local = matches!(server.config.transport, McpServerTransport::Stdio { .. });
            match self.runtime.lease(&server.server_id, local, &workspace) {
                Ok(lease) => {
                    names.push(server.config.name);
                    leases.push((server.server_id, lease));
                }
                Err(error) => {
                    tracing::warn!(
                        kind = ?error.kind,
                        "an MCP server could not be given to a session"
                    );
                }
            }
        }
        let scope = match definition.mcp_connections {
            McpConnections::PerSession => TokenScope::Session,
            McpConnections::PerDirectory => TokenScope::Directory(session.cwd.to_path_buf()),
        };
        proxy.sessions.grant(
            session.adapter,
            names,
            GrantRequest {
                workspace_id: session.workspace_id,
                conversation_id: session.conversation_id,
                agent_id: session.agent_id,
                scope,
                leases,
                unleased,
            },
        )
    }

    /// The servers an import source defines, for approval before any is
    /// added. Reads files and the login shell, so it runs off the runtime.
    pub async fn import_candidates(
        &self,
        source: McpImportSource,
    ) -> Result<McpImportCandidatesResult, McpError> {
        let configured = self.servers.list().await?;
        tokio::task::spawn_blocking(move || import::candidates(&source, &configured))
            .await
            .map_err(|_| McpError::new(McpErrorKind::ImportUnavailable, "the import stopped"))?
    }

    /// Revoke the tokens a deleted conversation's sessions hold.
    pub fn revoke_conversation(&self, conversation_id: &ConversationID) {
        if let Some(proxy) = self.proxy.get() {
            proxy.sessions.tokens().revoke_conversation(conversation_id);
        }
    }

    pub async fn list(&self) -> Result<Vec<McpServerSummary>, McpError> {
        let servers = self.servers.list().await?;
        let mut summaries = Vec::with_capacity(servers.len());
        for server in servers {
            summaries.push(self.with_state(server).await);
        }
        Ok(summaries)
    }

    /// Adds a server. A remote one is tried at once, so one that needs a
    /// sign-in comes back signed out, ready to sign in, unless it is slow to
    /// answer: then `mcp.serverStateChanged` says so.
    pub async fn add(&self, config: McpServerConfig) -> Result<McpServerSummary, McpError> {
        let server = self.servers.add(config).await?;
        self.sync_routes().await?;
        self.runtime.notify(McpNotice::ServersChanged);
        if is_remote(&server.config) {
            self.probe_soon(&server.server_id).await;
        }
        Ok(self.with_state(server).await)
    }

    pub async fn update(
        &self,
        server_id: &McpServerID,
        config: McpServerConfig,
    ) -> Result<McpServerSummary, McpError> {
        let local = matches!(config.transport, McpServerTransport::Stdio { .. });
        let previous = self.server(server_id).await?;
        let server = self.servers.update(server_id, config).await?;
        // Tokens are for the URL they were issued for.
        if remote_url(&previous.config) != remote_url(&server.config) {
            self.forget_sign_in(server_id).await;
        } else {
            // New headers may be the cure for a 401, as a fresh access
            // token often is: the server is tried again.
            self.runtime.forget_sign_in(server_id);
        }
        // Running connections use the old config; open sessions' next calls
        // start them again with the new one.
        self.runtime.restart_server(server_id, local).await;
        self.sync_routes().await?;
        self.runtime.notify(McpNotice::ServersChanged);
        if is_remote(&server.config) && !self.oauth(server_id).signed_in().await {
            self.probe_soon(server_id).await;
        }
        Ok(self.with_state(server).await)
    }

    pub async fn remove(&self, server_id: &McpServerID) -> Result<(), McpError> {
        self.servers.remove(server_id).await?;
        self.forget_sign_in(server_id).await;
        self.runtime.stop_server(server_id).await;
        self.sync_routes().await?;
        self.runtime.notify(McpNotice::ServersChanged);
        Ok(())
    }

    pub async fn set_workspace_enabled(
        &self,
        server_id: &McpServerID,
        workspace_id: &WorkspaceID,
        enabled: bool,
    ) -> Result<McpServerSummary, McpError> {
        let server = self
            .servers
            .set_workspace_enabled(server_id, workspace_id, enabled)
            .await?;
        self.runtime.notify(McpNotice::ServersChanged);
        Ok(self.with_state(server).await)
    }

    /// Start signing in to a remote server. The browser's return finishes
    /// it, reported as `mcp.signInFinished`; a success starts the server's
    /// connections again with the new tokens.
    pub async fn sign_in(
        &self,
        server_id: &McpServerID,
        client_id: Option<String>,
    ) -> Result<McpSignInResult, McpError> {
        let server = self.server(server_id).await?;
        let url = remote_url(&server.config)
            .ok_or_else(not_remote)?
            .to_owned();
        let (runtime, id) = (self.runtime.clone(), server_id.clone());
        let finished: Finished = Box::new(move |outcome, error| {
            Box::pin(async move {
                if outcome == McpSignInOutcome::SignedIn {
                    runtime.signed_in(&id).await;
                }
                runtime.notify(McpNotice::SignInFinished(McpSignInFinishedParams {
                    server_id: id,
                    outcome,
                    error,
                }));
            })
        });
        let started = self
            .sign_ins
            .start(
                server_id.clone(),
                &url,
                client_id,
                self.oauth(server_id),
                finished,
            )
            .await?;
        Ok(McpSignInResult {
            authorization_url: started.authorization_url,
            redirect_uri: started.redirect_uri,
        })
    }

    pub async fn cancel_sign_in(&self, server_id: &McpServerID) {
        self.sign_ins.cancel(server_id).await;
    }

    /// Forget a remote server's tokens; it stays signed out until the next
    /// sign-in.
    pub async fn sign_out(&self, server_id: &McpServerID) -> Result<McpServerSummary, McpError> {
        let server = self.server(server_id).await?;
        remote_url(&server.config).ok_or_else(not_remote)?;
        self.sign_ins.cancel(server_id).await;
        self.oauth(server_id).forget().await?;
        self.runtime.mark_signed_out(server_id, None).await;
        Ok(self.with_state(server).await)
    }

    /// Try a remote server in the background, waiting briefly for it: a
    /// quick answer comes back in the reply, a slow one as
    /// `mcp.serverStateChanged`.
    async fn probe_soon(&self, server_id: &McpServerID) {
        let (runtime, server_id) = (self.runtime.clone(), server_id.clone());
        let probe = tokio::spawn(async move { runtime.probe(&server_id).await });
        let _ = tokio::time::timeout(PROBE_WAIT, probe).await;
    }

    async fn server(&self, server_id: &McpServerID) -> Result<McpServerSummary, McpError> {
        self.servers
            .list()
            .await?
            .into_iter()
            .find(|server| &server.server_id == server_id)
            .ok_or_else(|| McpError::new(McpErrorKind::ServerNotFound, "No MCP server has this id"))
    }

    fn oauth(&self, server_id: &McpServerID) -> StoredOAuth {
        self.servers.oauth(server_id)
    }

    /// Stop a sign-in waiting for the server and drop its tokens. Best
    /// effort: a token left in the Keychain is never used for another URL.
    async fn forget_sign_in(&self, server_id: &McpServerID) {
        self.sign_ins.cancel(server_id).await;
        if let Err(error) = self.oauth(server_id).forget().await {
            tracing::warn!(kind = ?error.kind, "an MCP server's tokens were not removed");
        }
        self.runtime.forget_sign_in(server_id);
    }

    async fn with_state(&self, mut server: McpServerSummary) -> McpServerSummary {
        if super::config::is_reserved_name(&server.config.name) {
            // Stored before the name was reserved: never served, so say why.
            server.state = McpServerState {
                status: McpServerStatus::Failed,
                error: Some(format!(
                    "The name {} is now Ottam's own; rename this server to use it",
                    server.config.name.to_ascii_lowercase()
                )),
            };
            return server;
        }
        server.state = self.runtime.state(&server.server_id);
        if is_remote(&server.config) {
            server.signed_in = self.oauth(&server.server_id).signed_in().await;
        }
        server
    }

    /// One path per configured server, named for it. A renamed server's old
    /// path goes; sessions given it see 404 until they reload.
    async fn sync_routes(&self) -> Result<(), McpError> {
        let Some(proxy) = self.proxy.get() else {
            return Ok(());
        };
        let _sync = proxy.sync.lock().await;
        let servers = self.servers.list().await?;
        let routes = proxy.sessions.routes();
        let served = routes.served();
        // Ottam's own paths stay; a server stored under one of their names
        // before the name was reserved is not served.
        let mut names = BTreeSet::from([OTTAM_ROUTE.to_owned()]);
        if proxy
            .computer_served
            .load(std::sync::atomic::Ordering::Acquire)
        {
            names.insert(COMPUTER_ROUTE.to_owned());
        }
        for server in servers {
            let name = server.config.name;
            if super::config::is_reserved_name(&name) {
                continue;
            }
            if served.get(&name) != Some(&Some(server.server_id.clone())) {
                routes.insert(
                    name.clone(),
                    Arc::new(ManagedEndpoint::new(
                        server.server_id,
                        name.clone(),
                        self.runtime.clone(),
                    )),
                );
            }
            names.insert(name);
        }
        routes.retain(&names);
        Ok(())
    }
}

fn is_remote(config: &McpServerConfig) -> bool {
    remote_url(config).is_some()
}

fn remote_url(config: &McpServerConfig) -> Option<&str> {
    match &config.transport {
        McpServerTransport::Http { url, .. } => Some(url),
        McpServerTransport::Stdio { .. } => None,
    }
}

fn not_remote() -> McpError {
    McpError::new(
        McpErrorKind::ServerNotRemote,
        "Only remote servers sign in; a local server's credentials go in its environment",
    )
}

/// Server events, delivered to the proxy's sessions and the question panel.
struct ProxyEvents {
    routes: WeakRoutes,
    broker: Arc<dyn HarnessPermissionBroker>,
}

impl UpstreamEvents for ProxyEvents {
    fn tools_changed(&self, server_id: &McpServerID, workspace: Option<&WorkspaceID>) {
        if let Some(routes) = self.routes.upgrade() {
            routes.notify_tools_changed(server_id, workspace);
        }
    }

    fn elicit(
        &self,
        origin: CallOrigin,
        request: ElicitRequestParams,
    ) -> BoxFuture<'static, ElicitResult> {
        Box::pin(calls::ask(Arc::clone(&self.broker), origin, request))
    }
}
