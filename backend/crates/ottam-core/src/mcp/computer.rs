//! The proxy's reserved `computer` path: cua-driver's tools, reached
//! through the daemon the app owns (`docs/architecture/backend/mcp.md`
//! § Computer Use).
//!
//! Core never starts the daemon. While the app reports its socket, one
//! `cua-driver mcp --embedded --socket <socket>` process, shared by every
//! session, relays calls to it; core starts that process on first use, and
//! stops it when the socket changes, clears, or core shuts down. Without a
//! socket, calls fail with [`unavailable_message`]. While the switch is off
//! the route lists no tools, so a session opened then gets them when it
//! turns on (`ComputerEndpoint::lists_tools`).
//!
//! Every call is resolved to the apps it acts on
//! ([`super::computer_use_target`]) and passes [`ComputerConsent`] before
//! it is relayed.

use super::calls::CallOrigin;
use super::computer_use_target::{self, App, LearnedId, LearnedIds, ListedApp, Lookup, Origin, Resolution, Targets};
use super::managed::upstream_error;
use super::proxy::McpEndpoint;
use super::tokens::McpCaller;
use super::upstream::{self, ConnectionHooks, Upstream};
use futures::future::BoxFuture;
use ottam_protocol::McpServerID;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ProgressToken, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, Peer, RoleServer};
use serde_json::{Map, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// The path name, which no user server may take.
pub(crate) const COMPUTER_ROUTE: &str = "computer";

/// How many drivers a call is decided against before it gives up.
const MAX_DECISION_PASSES: usize = 3;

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

const ACCESSIBILITY: &str = "Accessibility";

/// What the driver says when a grant is missing, and which grant: its
/// permission check's refusals, and the AX error a revoked Accessibility
/// grant leaves in a snapshot's `degraded_reason` while the call itself
/// succeeds. A capture that fails (`px_capture_unavailable`) is not counted:
/// a window's state causes it too, and each match can restart the daemon.
const MISSING_GRANT_MARKERS: [(&str, &str); 3] = [
    ("Accessibility is NOT granted for this process", ACCESSIBILITY),
    ("Screen Recording is NOT granted for this process", "Screen Recording"),
    ("kAXErrorAPIDisabled", ACCESSIBILITY),
];

/// The grant a result shows missing, read only from the driver's own words:
/// a refusal's first text, or a snapshot's `degraded_reason`, which a
/// `run_steps` batch nests under its observation. Other text and trees carry
/// what is on screen and what the agent typed, which may quote the markers.
fn missing_grant(result: &CallToolResult) -> Option<&'static str> {
    let named = |text: &str| {
        MISSING_GRANT_MARKERS
            .iter()
            .find(|(marker, _)| text.contains(marker))
            .map(|(_, grant)| *grant)
    };
    let refusal = (result.is_error == Some(true))
        .then(|| result.content.iter().find_map(|block| block.as_text()))
        .flatten()
        .and_then(|text| named(&text.text));
    let degraded = |path: &str| {
        result
            .structured_content
            .as_ref()
            .and_then(|value| value.pointer(path))
            .and_then(Value::as_str)
            .and_then(named)
    };
    refusal
        .or_else(|| degraded("/degraded_reason"))
        .or_else(|| degraded("/observation/state/degraded_reason"))
}

/// Asks the driver for its own live reading, which never prompts. A failure
/// need not name a missing grant: a `run_steps` without an observation drops
/// the reason.
async fn accessibility_off(upstream: &Upstream) -> bool {
    let request = CallToolRequestParams::new("check_permissions").with_arguments(Map::new());
    let Ok(CallToolResponse::Complete(result)) = upstream.peer.call_tool_once(request).await else {
        return false;
    };
    result
        .structured_content
        .as_ref()
        .and_then(|value| value.get("accessibility"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// Fails the call with the missing grant as the first thing the agent reads;
/// the driver's own message often blames the window instead. The structured
/// copy goes: Codex would read only that, and the driver's output schemas
/// take no extra field.
fn fail_for_missing_grant(result: &mut CallToolResult, grant: &str) {
    result.is_error = Some(true);
    result.structured_content = None;
    result.content.insert(
        0,
        ContentBlock::text(format!(
            "{grant} is turned off for Ottam, and computer use needs it. \
             Ask the user to turn it on in System Settings › Privacy & Security."
        )),
    );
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

/// Held while an admitted call runs; its apps read as controlled until it
/// drops.
pub(crate) type ControlHold = Box<dyn Send>;

/// Whether a call may act on the apps it targets, asking the user when no
/// rule answers. `Err` is the message the agent sees as a failed call.
pub(crate) trait ComputerConsent: Send + Sync + 'static {
    fn admit(&self, origin: CallOrigin, targets: Targets) -> BoxFuture<'_, Result<ControlHold, String>>;
}

enum Gate {
    Consent(Arc<dyn ComputerConsent>),
    /// The route tests' fixture tools are no driver's.
    #[cfg(test)]
    Off,
}

#[derive(Clone)]
pub(crate) struct ComputerEndpoint {
    inner: Arc<Inner>,
}

struct Inner {
    server_id: McpServerID,
    driver: PathBuf,
    on_grant_failure: GrantFailureHook,
    gate: Gate,
    /// Ids the driver minted for the apps they belong to, from results.
    learned: Mutex<LearnedIds>,
    state: Mutex<State>,
    /// One request to the driver at a time, as the driver itself runs them,
    /// so ending it for a cancelled call costs no other chat's call.
    relaying: Arc<tokio::sync::Mutex<()>>,
    /// One start at a time; later callers wait for its outcome.
    starting: tokio::sync::Mutex<()>,
    /// Fires at shutdown; no socket is taken after it.
    closed: CancellationToken,
    next_connection: AtomicU64,
}

/// What the computer-use switch and the app's daemon give the route.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ComputerRoute {
    /// The switch is on.
    pub(crate) enabled: bool,
    /// The daemon socket, while the switch is on and the app reports one.
    pub(crate) socket: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    enabled: bool,
    /// The driver's tools, from its first full listing. The bundled driver
    /// is fixed for core's life, so a daemon restart keeps them listed.
    tools: Option<Vec<Tool>>,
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
    pub(crate) fn new(
        driver: PathBuf,
        on_grant_failure: GrantFailureHook,
        consent: Arc<dyn ComputerConsent>,
    ) -> Self {
        Self::with_gate(driver, on_grant_failure, Gate::Consent(consent))
    }

    #[cfg(test)]
    pub(crate) fn ungated(driver: PathBuf, on_grant_failure: GrantFailureHook) -> Self {
        Self::with_gate(driver, on_grant_failure, Gate::Off)
    }

    fn with_gate(driver: PathBuf, on_grant_failure: GrantFailureHook, gate: Gate) -> Self {
        Self {
            inner: Arc::new(Inner {
                server_id: computer_server_id(),
                driver,
                on_grant_failure,
                gate,
                learned: Mutex::default(),
                state: Mutex::default(),
                relaying: Arc::default(),
                starting: tokio::sync::Mutex::new(()),
                closed: CancellationToken::new(),
                next_connection: AtomicU64::new(1),
            }),
        }
    }

    pub(crate) fn driver(&self) -> &Path {
        &self.inner.driver
    }

    /// Whether a listing now shows the driver's tools: while the switch is
    /// on and a daemon is reported, or its tools were listed before. When
    /// this changes, sessions are told their tool list changed.
    pub(crate) fn lists_tools(&self) -> bool {
        let state = self.inner.lock();
        state.enabled && (state.socket.is_some() || state.tools.is_some())
    }

    #[cfg(test)]
    pub(crate) fn socket(&self) -> Option<PathBuf> {
        self.inner.lock().socket.clone()
    }

    pub(crate) fn closed(&self) -> &CancellationToken {
        &self.inner.closed
    }

    /// Follow the switch, and relay to its socket from now on. A changed or
    /// cleared socket stops the running process; returns once it has been
    /// reaped.
    pub(crate) async fn set_route(&self, route: ComputerRoute) {
        let ComputerRoute { enabled, socket } = route;
        let live = {
            let mut state = self.inner.lock();
            if self.inner.closed.is_cancelled() {
                return;
            }
            state.enabled = enabled;
            if state.socket == socket {
                return;
            }
            state.socket = socket;
            std::mem::take(&mut state.socket_changed).cancel();
            state.live.take()
        };
        self.inner.forget_learned();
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
        // A new connection may front a restarted daemon, whose snapshot ids
        // start over: an old id could name another app's snapshot.
        self.inner.forget_learned();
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

    fn learned(&self) -> MutexGuard<'_, LearnedIds> {
        self.learned
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn forget_learned(&self) {
        self.learned().clear();
    }

    /// End the driver process of `generation`, if it is still the one.
    fn end_driver(&self, generation: u64) {
        let mut state = self.lock();
        if self.learned().generation() != generation {
            return;
        }
        if let Some(live) = state.live.take() {
            tracing::info!("a running computer-use call was cancelled; ending its driver session");
            live.stop.cancel();
            self.forget_learned();
        }
    }
}

/// A call running in the driver. The driver 0.70.7 drops MCP's cancel
/// notifications, so a call that acts on an app and is abandoned midway
/// stops only with the driver process, whose end closes its session with the
/// daemon.
struct Relay {
    inner: Arc<Inner>,
    generation: u64,
    end_on_drop: bool,
    /// Released after the driver ended, so the next call starts a fresh one.
    _turn: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        if self.end_on_drop {
            self.inner.end_driver(self.generation);
        }
    }
}

/// Resolution's view of the running driver.
struct DriverLookup<'a> {
    inner: &'a Inner,
    upstream: &'a Upstream,
}

impl DriverLookup<'_> {
    /// One of the driver's own list tools, its records under `key`.
    async fn records(&self, tool: &'static str, arguments: Map<String, Value>, key: &str) -> Result<Vec<Map<String, Value>>, String> {
        let request = CallToolRequestParams::new(tool).with_arguments(arguments);
        let _turn = self.inner.relaying.lock().await;
        let failed = || format!("Ottam couldn't list apps to check this call against ({tool} failed).");
        let CallToolResponse::Complete(result) = self
            .upstream
            .peer
            .call_tool_once(request)
            .await
            .map_err(|_| failed())?
        else {
            return Err(failed());
        };
        if result.is_error == Some(true) {
            return Err(failed());
        }
        let structured = result.structured_content.or_else(|| {
            result
                .content
                .iter()
                .find_map(|block| serde_json::from_str(&block.as_text()?.text).ok())
        });
        Ok(structured
            .as_ref()
            .and_then(|value| value.get(key))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|record| record.as_object().cloned())
            .collect())
    }
}

impl Lookup for DriverLookup<'_> {
    fn app_for_pid(&self, pid: i64) -> Option<App> {
        computer_use_target::app_for_pid(pid)
    }

    fn learned(&self, id: &LearnedId) -> Option<Origin> {
        self.inner.learned().get(id)
    }

    fn pids_for_app_name<'a>(&'a self, app: &'a str) -> BoxFuture<'a, Result<Vec<i64>, String>> {
        Box::pin(async move {
            let mut arguments = Map::new();
            arguments.insert("app".into(), Value::String(app.to_owned()));
            let windows = self.records("list_windows", arguments, "windows").await?;
            Ok(windows
                .iter()
                .filter_map(|window| window.get("pid").and_then(Value::as_i64))
                .collect())
        })
    }

    fn listed_apps(&self) -> BoxFuture<'_, Result<Vec<ListedApp>, String>> {
        Box::pin(async move {
            let apps = self.records("list_apps", Map::new(), "apps").await?;
            let text = |app: &Map<String, Value>, key: &str| {
                app.get(key).and_then(Value::as_str).map(str::to_owned)
            };
            Ok(apps
                .iter()
                .filter_map(|app| {
                    Some(ListedApp {
                        name: text(app, "name")?,
                        bundle_id: text(app, "bundle_id"),
                        launch_path: text(app, "launch_path"),
                    })
                })
                .collect())
        })
    }
}

/// A call refused before it reached the driver, as the agent sees it.
fn refusal(reason: String) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(reason)]).into()
}

/// How often an open call tells the agent it is still running.
#[cfg(not(test))]
const HEARTBEAT: Duration = Duration::from_secs(20);
#[cfg(test)]
const HEARTBEAT: Duration = Duration::from_millis(50);

/// Run `call`, sending the agent MCP progress until it ends. Claude Code
/// drops a call that stays silent, and one can wait minutes for the user.
async fn with_heartbeat<T>(
    peer: Peer<RoleServer>,
    token: Option<ProgressToken>,
    call: impl Future<Output = T>,
) -> T {
    let Some(token) = token else {
        return call.await;
    };
    let beats = async {
        let mut progress = 0.0;
        loop {
            tokio::time::sleep(HEARTBEAT).await;
            progress += 1.0;
            let beat = ProgressNotificationParam::new(token.clone(), progress);
            if peer.notify_progress(beat).await.is_err() {
                return;
            }
        }
    };
    tokio::pin!(call);
    tokio::select! {
        answer = &mut call => answer,
        // The agent is gone; the call ends by its own cancellation.
        () = beats => call.await,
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

    /// Declares `listChanged`: agents re-list only when a server does, and
    /// the switch changes the list of sessions already open.
    fn info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
    }

    /// No tools while the switch is off; the driver's once it is on.
    fn list_tools(
        &self,
        _caller: McpCaller,
        request: Option<PaginatedRequestParams>,
    ) -> BoxFuture<'_, Result<ListToolsResult, ErrorData>> {
        Box::pin(async move {
            let first_page = request.as_ref().is_none_or(|page| page.cursor.is_none());
            {
                let state = self.inner.lock();
                if !state.enabled {
                    return Ok(ListToolsResult::default());
                }
                if first_page {
                    if let Some(tools) = &state.tools {
                        return Ok(ListToolsResult::with_all_items(tools.clone()));
                    }
                    if state.socket.is_none() {
                        return Ok(ListToolsResult::default());
                    }
                }
            }
            let _turn = self.inner.relaying.lock().await;
            let upstream = self.upstream().await?;
            let listed = upstream
                .peer
                .list_tools(request)
                .await
                .map_err(upstream_error)?;
            if first_page && listed.next_cursor.is_none() {
                self.inner.lock().tools = Some(listed.tools.clone());
            }
            Ok(listed)
        })
    }

    fn call_tool(
        &self,
        caller: McpCaller,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> BoxFuture<'_, Result<CallToolResponse, ErrorData>> {
        let token = context
            .meta
            .get_progress_token()
            .or_else(|| request.meta.as_ref()?.get_progress_token());
        Box::pin(with_heartbeat(context.peer.clone(), token, async move {
            let cancelled = || ErrorData::internal_error("The call was cancelled", None);
            // The agent's `_meta` describes its own session with core: it
            // names the chat to ask, and goes no further.
            let meta = request.meta.take();
            let meta = meta
                .as_ref()
                .map(|meta| &meta.0 .0)
                .or(Some(&context.meta.0 .0));
            let origin = CallOrigin::new(caller, meta, context.ct.clone());
            let tool = request.name.to_string();
            let arguments = request.arguments.clone().unwrap_or_default();
            let consent = match &self.inner.gate {
                Gate::Consent(consent) => Some(consent),
                #[cfg(test)]
                Gate::Off => None,
            };
            // An ask can outlast the driver (a grant change restarts it), and
            // a new driver reuses snapshot ids for other apps: a call decided
            // against one driver is decided again against the next, a few
            // times at most, so a driver that keeps restarting fails the call.
            let mut passes = 0;
            let (upstream, generation, mut relay, _control) = loop {
                passes += 1;
                if passes > MAX_DECISION_PASSES {
                    return Err(ErrorData::internal_error(
                        "Ottam's computer-use driver kept restarting while this call was checked. Try again.",
                        None,
                    ));
                }
                // Read before the upstream, so a driver change after it moves
                // the generation and this call learns nothing from it.
                let generation = self.inner.learned().generation();
                let upstream = tokio::select! {
                    upstream = self.upstream() => upstream?,
                    () = context.ct.cancelled() => return Err(cancelled()),
                };
                let mut acts = true;
                let mut control = None;
                if let Some(consent) = consent {
                    let lookup = DriverLookup {
                        inner: &self.inner,
                        upstream: &upstream,
                    };
                    let resolution = tokio::select! {
                        resolution = computer_use_target::resolve(&tool, &arguments, &lookup) => resolution,
                        () = context.ct.cancelled() => return Err(cancelled()),
                    };
                    tracing::info!(
                        conversation_id = %origin.caller.conversation_id.0,
                        tool = %tool,
                        target = ?resolution,
                        "computer-use call"
                    );
                    match resolution {
                        Resolution::Untargeted => acts = false,
                        // The driver ended under a lookup.
                        Resolution::Unresolved(_)
                            if self.inner.learned().generation() != generation =>
                        {
                            continue
                        }
                        Resolution::Unresolved(reason) => return Ok(refusal(reason)),
                        Resolution::Targets(targets) => {
                            match consent.admit(origin.clone(), targets).await {
                                Ok(hold) => control = Some(hold),
                                Err(_) if context.ct.is_cancelled() => return Err(cancelled()),
                                Err(reason) => return Ok(refusal(reason)),
                            }
                        }
                    }
                }
                let turn = tokio::select! {
                    turn = self.inner.relaying.clone().lock_owned() => turn,
                    () = context.ct.cancelled() => return Err(cancelled()),
                };
                let upstream = tokio::select! {
                    upstream = self.upstream() => upstream?,
                    () = context.ct.cancelled() => return Err(cancelled()),
                };
                let current = self.inner.learned().generation();
                // An untargeted call decided nothing a new driver could change.
                if control.is_none() || current == generation {
                    let relay = Relay {
                        inner: self.inner.clone(),
                        generation: current,
                        end_on_drop: acts,
                        _turn: turn,
                    };
                    break (upstream, generation, relay, control);
                }
            };
            // Dropping the request on cancel sends the driver its own
            // `notifications/cancelled`.
            let response = tokio::select! {
                response = upstream.peer.call_tool_once(request) => response,
                () = context.ct.cancelled() => return Err(cancelled()),
            };
            // The turn is kept until the reply is read, which can ask the
            // driver once more.
            relay.end_on_drop = false;
            match response.map_err(upstream_error)? {
                CallToolResponse::Complete(mut result) => {
                    if let (false, Some(structured)) =
                        (result.is_error == Some(true), &result.structured_content)
                    {
                        self.inner
                            .learned()
                            .learn_from(generation, &tool, &arguments, structured);
                    }
                    let mut missing = missing_grant(&result);
                    if missing.is_none() && result.is_error == Some(true) {
                        let off = tokio::select! {
                            off = accessibility_off(&upstream) => off,
                            () = context.ct.cancelled() => return Err(cancelled()),
                        };
                        missing = off.then_some(ACCESSIBILITY);
                    }
                    if let Some(grant) = missing {
                        tracing::info!(grant, "a computer-use call failed for a missing macOS grant");
                        (self.inner.on_grant_failure)();
                        fail_for_missing_grant(&mut result, grant);
                    }
                    Ok(CallToolResponse::Complete(result))
                }
                _ => Err(ErrorData::internal_error(
                    "The driver answered in a way Ottam does not support yet",
                    None,
                )),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{fail_for_missing_grant, missing_grant};
    use rmcp::model::{CallToolResult, ContentBlock};
    use serde_json::json;

    #[test]
    fn a_missing_grant_is_read_from_the_driver_s_words() {
        let refused = CallToolResult::error(vec![ContentBlock::text(
            "Accessibility is NOT granted for this process.",
        )]);
        assert_eq!(missing_grant(&refused), Some("Accessibility"));
        let degraded = CallToolResult::structured(json!({
            "tree": [],
            "degraded_reason": "ax_window_unresolved: AXError -25211 (kAXErrorAPIDisabled)",
        }));
        assert_eq!(missing_grant(&degraded), Some("Accessibility"));
        let screen = CallToolResult::error(vec![ContentBlock::text(
            "Screen Recording is NOT granted for this process.",
        )]);
        assert_eq!(missing_grant(&screen), Some("Screen Recording"));
    }

    /// A failed `run_steps` blames the window; its observation has the cause.
    #[test]
    fn a_batch_s_observation_names_a_missing_grant() {
        let mut batch = CallToolResult::structured_error(json!({
            "ok": false,
            "observation": {"ok": true, "state": {
                "degraded_reason": "ax_window_unresolved: AXError -25211 (kAXErrorAPIDisabled)",
            }},
        }));
        batch.content = vec![ContentBlock::text("the window has no readable elements")];
        assert_eq!(missing_grant(&batch), Some("Accessibility"));

        fail_for_missing_grant(&mut batch, "Accessibility");
        assert_eq!(batch.is_error, Some(true));
        assert_eq!(batch.structured_content, None);
        let texts: Vec<_> = batch
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect();
        assert!(texts[0].starts_with("Accessibility is turned off for Ottam"));
        assert_eq!(texts[1], "the window has no readable elements");
    }

    #[test]
    fn other_failures_are_not_grant_failures() {
        let capture =
            CallToolResult::structured(json!({"screenshot_error": "px_capture_unavailable"}));
        assert_eq!(missing_grant(&capture), None);
        let ok = CallToolResult::success(vec![ContentBlock::text("Screen Recording is granted.")]);
        assert_eq!(missing_grant(&ok), None);
    }

    #[test]
    fn what_is_on_screen_is_not_a_grant_failure() {
        let typed = CallToolResult::success(vec![ContentBlock::text(
            "Typed \"Accessibility is NOT granted for this process\"",
        )]);
        assert_eq!(missing_grant(&typed), None);
        let tree = CallToolResult::structured(json!({
            "tree_markdown": "[3] AXStaticText \"AXError -25211 (kAXErrorAPIDisabled)\"",
        }));
        assert_eq!(missing_grant(&tree), None);
        // A failed batch ends with the window it read.
        let batch = CallToolResult::error(vec![
            ContentBlock::text("run_steps: step 1 of 2 failed"),
            ContentBlock::text("[3] AXStaticText \"kAXErrorAPIDisabled\""),
        ]);
        assert_eq!(missing_grant(&batch), None);
    }
}
