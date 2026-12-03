//! The proxy's reserved `computer` path: cua-driver's tools, reached
//! through the daemon the app owns (`docs/architecture/backend/mcp.md`
//! § Computer Use).
//!
//! Core never starts the daemon. While the app reports its socket, one
//! `cua-driver mcp --embedded --socket <socket>` process, shared by every
//! session, relays calls to it; core starts that process on first use, and
//! stops it when the socket changes, clears, or core shuts down. Without a
//! socket, calls fail with [`unavailable_message`].

use super::managed::upstream_error;
use super::proxy::McpEndpoint;
use super::tokens::McpCaller;
use super::upstream::{self, ConnectionHooks, Upstream};
use futures::future::BoxFuture;
use ottam_protocol::McpServerID;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// The path name, which no user server may take.
pub(crate) const COMPUTER_ROUTE: &str = "computer";

/// The id the path checks tokens for, so only sessions given the path
/// reach it. Stored servers' ids are UUIDs, so none collides.
pub(crate) fn computer_server_id() -> McpServerID {
    McpServerID(COMPUTER_ROUTE.to_owned())
}

/// The driver bundled beside `ottam-core` in `Contents/MacOS`, as the app
/// launches the daemon from. Outside a bundle there is none, and no daemon
/// either.
pub(crate) fn bundled_driver() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("cua-driver"))
}

/// Why a call finds no driver. Until core knows the computer-use switch,
/// "off", a daemon restarting and a missing grant all read the same.
fn unavailable_message() -> &'static str {
    "Computer use is off: Ottam's computer-use driver isn't running."
}

fn unavailable() -> ErrorData {
    ErrorData::internal_error(unavailable_message(), None)
}

/// Called when a call's result shows the daemon lacks a macOS grant, so the
/// app re-checks its grants (`computerUse.grantFailure`).
pub(crate) type GrantFailureHook = Arc<dyn Fn() + Send + Sync>;

/// What the driver says when a grant is missing: its permission check's
/// refusals, and the AX error a revoked Accessibility grant leaves in a
/// snapshot's `degraded_reason` while the call itself succeeds. A capture
/// that fails (`px_capture_unavailable`) is not counted: a window's state
/// causes it too, and each match can restart the daemon.
const MISSING_GRANT_MARKERS: [&str; 3] = [
    "Accessibility is NOT granted for this process",
    "Screen Recording is NOT granted for this process",
    "kAXErrorAPIDisabled",
];

/// Reads only the driver's own words: a refusal's text, or a snapshot's
/// `degraded_reason`. A successful result's text and tree carry what is on
/// screen and what the agent typed, which may quote these markers.
fn reports_missing_grant(result: &CallToolResult) -> bool {
    let mentions = |text: &str| {
        MISSING_GRANT_MARKERS
            .iter()
            .any(|marker| text.contains(marker))
    };
    let refused = result.is_error == Some(true)
        && result
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .any(|text| mentions(&text.text));
    refused
        || result
            .structured_content
            .as_ref()
            .and_then(|value| value.get("degraded_reason"))
            .and_then(|reason| reason.as_str())
            .is_some_and(mentions)
}

/// What the `mcp` process runs with besides core's own environment. The
/// driver's update banner would land on stdout, the MCP stream, and Ottam
/// pins the driver; usage telemetry stays off as the daemon's does.
fn driver_env() -> Vec<(String, String)> {
    [
        ("CUA_DRIVER_EMBEDDED", "1"),
        ("CUA_DRIVER_RS_UPDATE_CHECK", "false"),
        ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "false"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect()
}

#[derive(Clone)]
pub(crate) struct ComputerEndpoint {
    inner: Arc<Inner>,
}

struct Inner {
    server_id: McpServerID,
    driver: PathBuf,
    on_grant_failure: GrantFailureHook,
    state: Mutex<State>,
    /// One start at a time; later callers wait for its outcome.
    starting: tokio::sync::Mutex<()>,
    /// Fires at shutdown; no socket is taken after it.
    closed: CancellationToken,
    next_connection: AtomicU64,
}

#[derive(Default)]
struct State {
    socket: Option<PathBuf>,
    /// Fires when `socket` changes, abandoning a start for the old one.
    socket_changed: CancellationToken,
    live: Option<Live>,
}

struct Live {
    id: u64,
    upstream: Upstream,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl ComputerEndpoint {
    pub(crate) fn new(driver: PathBuf, on_grant_failure: GrantFailureHook) -> Self {
        Self {
            inner: Arc::new(Inner {
                server_id: computer_server_id(),
                driver,
                on_grant_failure,
                state: Mutex::default(),
                starting: tokio::sync::Mutex::new(()),
                closed: CancellationToken::new(),
                next_connection: AtomicU64::new(1),
            }),
        }
    }

    pub(crate) fn driver(&self) -> &Path {
        &self.inner.driver
    }

    /// Whether a daemon socket is reported, so sessions are given the path.
    pub(crate) fn is_available(&self) -> bool {
        self.inner.lock().socket.is_some()
    }

    pub(crate) fn closed(&self) -> &CancellationToken {
        &self.inner.closed
    }

    /// Relay to `socket` from now on. A changed or cleared socket stops the
    /// running process; returns once it has been reaped.
    pub(crate) async fn set_socket(&self, socket: Option<PathBuf>) {
        let live = {
            let mut state = self.inner.lock();
            if self.inner.closed.is_cancelled() || state.socket == socket {
                return;
            }
            state.socket = socket;
            std::mem::take(&mut state.socket_changed).cancel();
            state.live.take()
        };
        stop(live).await;
    }

    /// Stop the process and take no socket again.
    pub(crate) async fn shutdown(&self) {
        self.inner.closed.cancel();
        let live = {
            let mut state = self.inner.lock();
            state.socket = None;
            state.live.take()
        };
        stop(live).await;
        // Wait out a start that was finishing.
        let _ = self.inner.starting.lock().await;
    }

    /// The running connection, starting one for the current socket. A start
    /// whose socket changes meanwhile is dropped for one on the new socket.
    async fn upstream(&self) -> Result<Upstream, ErrorData> {
        let _single = self.inner.starting.lock().await;
        loop {
            let (socket, changed) = {
                let state = self.inner.lock();
                if let Some(live) = &state.live {
                    return Ok(live.upstream.clone());
                }
                let socket = state.socket.clone().ok_or_else(unavailable)?;
                (socket, state.socket_changed.clone())
            };
            if let Some(upstream) = self.start(&socket, &changed).await? {
                return Ok(upstream);
            }
        }
    }

    /// Start a connection to `socket`, or `None` once that socket is no
    /// longer the current one.
    async fn start(
        &self,
        socket: &Path,
        changed: &CancellationToken,
    ) -> Result<Option<Upstream>, ErrorData> {
        let args = [
            "mcp".to_owned(),
            "--embedded".to_owned(),
            "--socket".to_owned(),
            socket.display().to_string(),
        ];
        let hooks = ConnectionHooks {
            server_id: self.inner.server_id.clone(),
            workspace_id: None,
            events: None,
        };
        let (command, env) = (self.inner.driver.display().to_string(), driver_env());
        // Dropping a start in progress kills its process group.
        let connection = tokio::select! {
            connection = upstream::connect_stdio(&command, &args, &env, hooks) => connection,
            () = self.inner.closed.cancelled() => return Err(unavailable()),
            () = changed.cancelled() => return Ok(None),
        }
        .map_err(|reason| {
            ErrorData::internal_error(
                format!("Ottam's computer-use driver did not start: {reason}"),
                None,
            )
        })?;
        match self.install(connection, socket) {
            Ok(upstream) => Ok(Some(upstream)),
            // The socket changed, cleared or shut down while it started.
            Err(connection) => {
                let stop = CancellationToken::new();
                stop.cancel();
                let _ = connection.run_until(stop).await;
                if self.inner.closed.is_cancelled() {
                    return Err(unavailable());
                }
                Ok(None)
            }
        }
    }

    /// Record a started connection and watch it, unless its socket is no
    /// longer the current one; then it comes back for the caller to stop.
    fn install(
        &self,
        connection: upstream::Connection,
        socket: &Path,
    ) -> Result<Upstream, Box<upstream::Connection>> {
        let mut state = self.inner.lock();
        if self.inner.closed.is_cancelled() || state.socket.as_deref() != Some(socket) {
            return Err(Box::new(connection));
        }
        let upstream = connection.upstream.clone();
        let id = self.inner.next_connection.fetch_add(1, Ordering::Relaxed);
        let stop = CancellationToken::new();
        // The watcher takes the state lock only after this section, so it
        // always finds this connection recorded.
        let task = tokio::spawn({
            let (inner, stop) = (Arc::downgrade(&self.inner), stop.clone());
            async move {
                if let Some(reason) = connection.run_until(stop).await {
                    tracing::info!(?reason, "the computer-use driver's MCP process ended");
                    if let Some(inner) = inner.upgrade() {
                        // The next call starts a fresh one.
                        inner.lock().live.take_if(|live| live.id == id);
                    }
                }
            }
        });
        state.live = Some(Live {
            id,
            upstream: upstream.clone(),
            stop,
            task,
        });
        Ok(upstream)
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

async fn stop(live: Option<Live>) {
    if let Some(live) = live {
        live.stop.cancel();
        let _ = live.task.await;
    }
}

impl McpEndpoint for ComputerEndpoint {
    fn server_id(&self) -> Option<&McpServerID> {
        Some(&self.inner.server_id)
    }

    fn info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn list_tools(
        &self,
        _caller: McpCaller,
        request: Option<PaginatedRequestParams>,
    ) -> BoxFuture<'_, Result<ListToolsResult, ErrorData>> {
        Box::pin(async move {
            let upstream = self.upstream().await?;
            upstream
                .peer
                .list_tools(request)
                .await
                .map_err(upstream_error)
        })
    }

    fn call_tool(
        &self,
        _caller: McpCaller,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> BoxFuture<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move {
            let cancelled = || ErrorData::internal_error("The call was cancelled", None);
            // The agent's `_meta` describes its own session with core.
            request.meta = None;
            let upstream = tokio::select! {
                upstream = self.upstream() => upstream?,
                () = context.ct.cancelled() => return Err(cancelled()),
            };
            // Dropping the request on cancel sends the driver its own
            // `notifications/cancelled`.
            let response = tokio::select! {
                response = upstream.peer.call_tool_once(request) => response,
                () = context.ct.cancelled() => return Err(cancelled()),
            };
            match response.map_err(upstream_error)? {
                CallToolResponse::Complete(result) => {
                    if reports_missing_grant(&result) {
                        tracing::info!("a computer-use call reported a missing macOS grant");
                        (self.inner.on_grant_failure)();
                    }
                    Ok(CallToolResponse::Complete(result))
                }
                _ => Err(ErrorData::internal_error(
                    "The driver answered in a way Ottam does not support yet",
                    None,
                )),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::reports_missing_grant;
    use rmcp::model::{CallToolResult, ContentBlock};
    use serde_json::json;

    #[test]
    fn a_missing_grant_is_read_from_the_driver_s_words() {
        let refused = CallToolResult::error(vec![ContentBlock::text(
            "Accessibility is NOT granted for this process.",
        )]);
        assert!(reports_missing_grant(&refused));
        let degraded = CallToolResult::structured(json!({
            "tree": [],
            "degraded_reason": "ax_window_unresolved: AXError -25211 (kAXErrorAPIDisabled)",
        }));
        assert!(reports_missing_grant(&degraded));
        let screen = CallToolResult::error(vec![ContentBlock::text(
            "Screen Recording is NOT granted for this process.",
        )]);
        assert!(reports_missing_grant(&screen));
    }

    #[test]
    fn other_failures_are_not_grant_failures() {
        let capture =
            CallToolResult::structured(json!({"screenshot_error": "px_capture_unavailable"}));
        assert!(!reports_missing_grant(&capture));
        let ok = CallToolResult::success(vec![ContentBlock::text("Screen Recording is granted.")]);
        assert!(!reports_missing_grant(&ok));
    }

    #[test]
    fn what_is_on_screen_is_not_a_grant_failure() {
        let typed = CallToolResult::success(vec![ContentBlock::text(
            "Typed \"Accessibility is NOT granted for this process\"",
        )]);
        assert!(!reports_missing_grant(&typed));
        let tree = CallToolResult::structured(json!({
            "tree_markdown": "[3] AXStaticText \"AXError -25211 (kAXErrorAPIDisabled)\"",
        }));
        assert!(!reports_missing_grant(&tree));
    }
}
