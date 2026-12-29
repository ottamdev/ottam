//! Computer use (`docs/architecture/README.md`, Privacy Permissions).
//!
//! Core owns the persisted switch; the app follows it. The app spawns
//! `cua-driver serve --embedded` itself, so TCC charges its grants to Ottam,
//! and reports the daemon's private socket, driver version and Ottam's grants
//! here. Core serves the MCP proxy's `computer` route through that socket
//! while the switch is on; it never starts, stops, or probes the daemon.
//!
//! Core also owns per-app consent (`docs/architecture/backend/mcp.md`
//! § Computer Use): the lasting rules here, and the gate in [`gate`].

mod control;
mod gate;

pub(super) use gate::{ComputerUseGate, ConsentRun, ConsentRuns};

use super::outbound::{ConnectionId, OutboundSink};
use super::request_params::{decode_params, InvalidParamsLog};
use super::responses::{core_error_response, error_response, success_response};
use super::AgentServer;
use crate::core_error::CoreError;
use crate::mcp::{ComputerRoute, GrantFailureHook};
use ottam_protocol::{
    ComputerUseAppRule, ComputerUseAppRuleKind, ComputerUseDaemonChangedParams,
    ComputerUseDaemonChangedResult, ComputerUseDaemonStatus, ComputerUseGetParams,
    ComputerUseGrantFailureParams, ComputerUseGrants, ComputerUseSetAppRuleParams,
    ComputerUseSetParams, ComputerUseState, ProtocolNotification, ProtocolRequest,
    METHOD_COMPUTER_USE_GRANT_FAILURE, METHOD_COMPUTER_USE_STATE_CHANGED,
};
use ottam_storage::database::recorded_transaction;
use ottam_storage::repositories::{
    ComputerUseAppRuleRecord, ComputerUseAppRuleRepository, CoreSettingsRepository,
};
use ottam_storage::Database;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

const ENABLED: &str = "computerUse.enabled";
const SHOW_AGENT_CURSOR: &str = "computerUse.showAgentCursor";

/// The rule key for the desktop target: the whole screen, the frontmost
/// app, the clipboard. No bundle id lacks a dot.
pub(super) const DESKTOP_RULE: &str = "desktop";

/// Rules and turn answers are kept by lowercased bundle id: macOS matches
/// bundle ids in any case, so every spelling of one app is one key.
pub(super) fn rule_key(bundle_id: &str) -> String {
    bundle_id.trim().to_ascii_lowercase()
}

/// Any Ottam build. None takes a lasting rule.
fn is_ottam(bundle_id: &str) -> bool {
    const OTTAM: &str = "dev.ottam.Ottam";
    bundle_id.eq_ignore_ascii_case(OTTAM) || has_prefix(bundle_id, "dev.ottam.Ottam.")
}

/// A `run-app.sh` instance, which has a core and home of its own.
fn is_ottam_dev_build(bundle_id: &str) -> bool {
    has_prefix(bundle_id, "dev.ottam.Ottam.dev.")
}

fn has_prefix(bundle_id: &str, prefix: &str) -> bool {
    bundle_id
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Terminal, iTerm2, Ghostty and Warp: text typed into a terminal is a
/// shell command the harness never saw, so they start denied.
fn is_default_denied(bundle_id: &str) -> bool {
    [
        "com.apple.Terminal",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
    ]
    .iter()
    .any(|terminal| bundle_id.eq_ignore_ascii_case(terminal))
        || has_prefix(bundle_id, "dev.warp.Warp")
}

/// What the lasting rules say about a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AppVerdict {
    /// The installed Ottam or this core's own app: never, whatever is stored.
    Ottam,
    DeniedByDefault,
    Denied,
    Allowed,
    Ask,
}

/// The computer-use state AgentServer and the consent gate share.
#[derive(Clone, Default)]
pub(super) struct ComputerUse {
    state: Arc<Mutex<ComputerUseDaemon>>,
    /// One rule write at a time, so the database and memory apply them in
    /// the same order.
    rule_writes: Arc<tokio::sync::Mutex<()>>,
    controlled: control::ControlledApps,
}

impl ComputerUse {
    pub(super) fn lock(&self) -> MutexGuard<'_, ComputerUseDaemon> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Restores the switch and the app rules before any request is read.
    pub(super) async fn install(&self, database: &Database) {
        self.lock().own_app =
            crate::mcp::app_for_pid(i64::from(std::process::id())).map(|app| app.bundle_id);
        let loaded = database
            .run("computerUse.load", |connection| {
                Ok((
                    CoreSettingsRepository::get_bool(connection, ENABLED)?,
                    CoreSettingsRepository::get_bool(connection, SHOW_AGENT_CURSOR)?,
                    ComputerUseAppRuleRepository::list(connection)?,
                ))
            })
            .await;
        match loaded {
            Ok((enabled, show_agent_cursor, rules)) => {
                let mut daemon = self.lock();
                daemon.enabled = enabled.unwrap_or(false);
                daemon.show_agent_cursor = show_agent_cursor.unwrap_or(true);
                daemon.app_rules = rules
                    .into_iter()
                    .filter_map(|record| {
                        let rule = match record.rule.as_str() {
                            "allow" => ComputerUseAppRuleKind::Allow,
                            "deny" => ComputerUseAppRuleKind::Deny,
                            _ => return None,
                        };
                        Some((rule_key(&record.bundle_id), (rule, record.decided_at)))
                    })
                    .collect();
                daemon.sync_route();
            }
            Err(error) => {
                tracing::warn!(%error, "computer-use settings could not be read; it stays off")
            }
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<ComputerRoute> {
        self.lock().subscribe()
    }

    /// Store `rule` for `bundle_id`, or forget it, then tell every client.
    /// Persists before it applies, so an answer survives a relaunch.
    pub(super) async fn set_app_rule(
        &self,
        database: &Database,
        outbound: Option<&OutboundSink>,
        bundle_id: String,
        rule: Option<ComputerUseAppRuleKind>,
    ) -> Result<ComputerUseState, SetAppRuleError> {
        let bundle_id = rule_key(&bundle_id);
        if bundle_id.is_empty() {
            return Err(SetAppRuleError::Invalid("an app rule needs a bundle id"));
        }
        if is_ottam(&bundle_id) {
            return Err(SetAppRuleError::Invalid("Ottam can't be controlled"));
        }
        let _writing = self.rule_writes.lock().await;
        let decided_at = chrono::Utc::now().timestamp_millis();
        let key = bundle_id.clone();
        database
            .run("computerUse.setAppRule", move |connection| match rule {
                Some(rule) => ComputerUseAppRuleRepository::set(
                    connection,
                    &ComputerUseAppRuleRecord {
                        bundle_id: key,
                        rule: match rule {
                            ComputerUseAppRuleKind::Allow => "allow",
                            ComputerUseAppRuleKind::Deny => "deny",
                        }
                        .to_owned(),
                        decided_at,
                    },
                ),
                None => ComputerUseAppRuleRepository::remove(connection, &key),
            })
            .await
            .map_err(|error| SetAppRuleError::Storage(CoreError::from(error)))?;
        let mut daemon = self.lock();
        let changed = daemon.put_app_rule(bundle_id, rule.map(|rule| (rule, decided_at)));
        // Under the lock, so clients hear changes in revision order.
        broadcast(outbound, changed);
        Ok(daemon.state())
    }
}

pub(super) enum SetAppRuleError {
    Invalid(&'static str),
    Storage(CoreError),
}

/// Every client hears each change.
fn broadcast(outbound: Option<&OutboundSink>, changed: Option<ComputerUseState>) {
    let (Some(state), Some(outbound)) = (changed, outbound) else {
        return;
    };
    let notification = ProtocolNotification::new(METHOD_COMPUTER_USE_STATE_CHANGED, state);
    if let Ok(value) = serde_json::to_value(notification) {
        let _ = outbound.notify(value);
    }
}

/// The persisted switch and app rules, the app's last daemon report, and
/// the revision of the last `computerUse.stateChanged`.
pub(super) struct ComputerUseDaemon {
    socket: Option<PathBuf>,
    /// What the MCP proxy's `computer` route follows: the switch, and the
    /// reported socket while it is on.
    route: watch::Sender<ComputerRoute>,
    enabled: bool,
    show_agent_cursor: bool,
    /// None until an app reports: the CLI and a spawned core never do.
    host: Option<HostReport>,
    /// The bundle id of the app this core runs in. None outside an app, and
    /// then no Ottam build can be controlled.
    own_app: Option<String>,
    /// Lasting answers by bundle id (or [`DESKTOP_RULE`]), with when.
    app_rules: BTreeMap<String, (ComputerUseAppRuleKind, i64)>,
    revision: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct HostReport {
    driver_version: Option<String>,
    failure: Option<String>,
    grants: ComputerUseGrants,
}

impl Default for ComputerUseDaemon {
    fn default() -> Self {
        Self {
            socket: None,
            route: watch::Sender::new(ComputerRoute::default()),
            enabled: false,
            show_agent_cursor: true,
            host: None,
            own_app: None,
            app_rules: BTreeMap::new(),
            revision: 0,
        }
    }
}

impl ComputerUseDaemon {
    /// Ottam's own deny first, then a stored rule, then a default deny.
    pub(super) fn verdict(&self, key: &str) -> AppVerdict {
        if is_ottam(key) {
            // An agent in the app this core runs in could answer its own cards.
            let another_app = self
                .own_app
                .as_deref()
                .is_some_and(|own| !own.eq_ignore_ascii_case(key));
            return if is_ottam_dev_build(key) && another_app {
                AppVerdict::Ask
            } else {
                AppVerdict::Ottam
            };
        }
        match self.app_rules.get(&rule_key(key)) {
            Some((ComputerUseAppRuleKind::Allow, _)) => AppVerdict::Allowed,
            Some((ComputerUseAppRuleKind::Deny, _)) => AppVerdict::Denied,
            None if is_default_denied(key) => AppVerdict::DeniedByDefault,
            None => AppVerdict::Ask,
        }
    }

    /// Answers the new state when anything changed.
    fn put_app_rule(
        &mut self,
        key: String,
        rule: Option<(ComputerUseAppRuleKind, i64)>,
    ) -> Option<ComputerUseState> {
        let previous = match rule {
            Some(rule) => self.app_rules.insert(key.clone(), rule),
            None => self.app_rules.remove(&key),
        };
        // A new decided_at alone is a change too: clients show it.
        if previous == rule {
            return None;
        }
        tracing::info!(bundle_id = %key, rule = ?rule.map(|(kind, _)| kind), "computer-use app rule changed");
        Some(self.changed())
    }

    #[cfg(test)]
    fn socket(&self) -> Option<PathBuf> {
        self.socket.clone()
    }

    /// Sees every change to the route, latest value first.
    pub(super) fn subscribe(&self) -> watch::Receiver<ComputerRoute> {
        self.route.subscribe()
    }

    /// Agents get the `computer` route only while it is on and the app has
    /// reported a live daemon.
    pub(super) fn route_available(&self) -> bool {
        self.enabled && self.socket.is_some()
    }

    fn sync_route(&self) {
        let route = ComputerRoute {
            enabled: self.enabled,
            socket: self.socket.clone().filter(|_| self.route_available()),
        };
        self.route.send_if_modified(|current| {
            if *current == route {
                return false;
            }
            *current = route;
            true
        });
    }

    fn state(&self) -> ComputerUseState {
        let daemon = match (&self.host, self.enabled) {
            (_, false) => ComputerUseDaemonStatus::Off,
            (None, true) => ComputerUseDaemonStatus::Unavailable,
            (Some(_), true) if self.socket.is_some() => ComputerUseDaemonStatus::Ready,
            (Some(host), true) if host.failure.is_some() => ComputerUseDaemonStatus::Failed,
            (Some(_), true) => ComputerUseDaemonStatus::Starting,
        };
        let host = self.host.as_ref();
        ComputerUseState {
            revision: self.revision,
            enabled: self.enabled,
            show_agent_cursor: self.show_agent_cursor,
            daemon,
            failure: (daemon == ComputerUseDaemonStatus::Failed)
                .then(|| host.and_then(|host| host.failure.clone()))
                .flatten(),
            driver_version: host.and_then(|host| host.driver_version.clone()),
            grants: host.map(|host| host.grants).unwrap_or_default(),
            route_available: self.route_available(),
            app_rules: self
                .app_rules
                .iter()
                .map(|(bundle_id, (rule, decided_at))| ComputerUseAppRule {
                    bundle_id: bundle_id.clone(),
                    rule: *rule,
                    decided_at: *decided_at,
                })
                .collect(),
        }
    }

    /// Only the primary connection, normally the app, reports: an attached
    /// inspector has no daemon. Answers the new state when anything changed.
    fn report(
        &mut self,
        origin: ConnectionId,
        params: ComputerUseDaemonChangedParams,
    ) -> Result<Option<ComputerUseState>, &'static str> {
        if origin != ConnectionId::Primary {
            return Err("only the app reports its computer-use daemon");
        }
        let socket = params.socket.map(PathBuf::from);
        if socket.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err("the computer-use daemon socket must be an absolute path");
        }
        let host = Some(HostReport {
            driver_version: params.driver_version,
            failure: params.failure,
            grants: params.grants.unwrap_or_default(),
        });
        if socket == self.socket && host == self.host {
            return Ok(None);
        }
        if socket != self.socket {
            match &socket {
                Some(path) => {
                    tracing::info!(socket = %path.display(), "computer-use daemon reported")
                }
                None => tracing::info!("computer-use daemon cleared"),
            }
        }
        self.socket = socket;
        self.host = host;
        Ok(Some(self.changed()))
    }

    /// Answers the new state when anything changed.
    fn apply(&mut self, enabled: bool, show_agent_cursor: bool) -> Option<ComputerUseState> {
        if (enabled, show_agent_cursor) == (self.enabled, self.show_agent_cursor) {
            return None;
        }
        tracing::info!(enabled, show_agent_cursor, "computer-use switch changed");
        self.enabled = enabled;
        self.show_agent_cursor = show_agent_cursor;
        Some(self.changed())
    }

    fn changed(&mut self) -> ComputerUseState {
        self.revision += 1;
        self.sync_route();
        self.state()
    }
}

impl AgentServer {
    pub(super) fn handle_computer_use_daemon_changed(
        &mut self,
        origin: ConnectionId,
        request: ProtocolRequest<Value>,
    ) -> Value {
        let params =
            match decode_params::<ComputerUseDaemonChangedParams>(&request, InvalidParamsLog::Warn)
            {
                Ok(params) => params,
                Err(response) => return response,
            };
        let mut daemon = self.computer_use.lock();
        match daemon.report(origin, params) {
            Ok(changed) => {
                broadcast(self.transcript_outbound.as_ref(), changed);
                success_response(request.id, ComputerUseDaemonChangedResult {})
            }
            Err(message) => error_response(request.id, -32602, message),
        }
    }

    /// Tells the app a call failed for a missing grant, so it re-checks its
    /// grants and restarts the daemon if they changed.
    pub(super) fn computer_use_grant_failure_hook(outbound: OutboundSink) -> GrantFailureHook {
        Arc::new(move || {
            let notification = ProtocolNotification::new(
                METHOD_COMPUTER_USE_GRANT_FAILURE,
                ComputerUseGrantFailureParams {},
            );
            if let Ok(value) = serde_json::to_value(notification) {
                let _ = outbound.notify(value);
            }
        })
    }

    pub(super) fn handle_computer_use_get(&mut self, request: ProtocolRequest<Value>) -> Value {
        if let Err(response) =
            decode_params::<ComputerUseGetParams>(&request, InvalidParamsLog::Warn)
        {
            return response;
        }
        success_response(request.id, self.computer_use.lock().state())
    }

    pub(super) async fn handle_computer_use_set_app_rule(
        &mut self,
        request: ProtocolRequest<Value>,
    ) -> Value {
        let params =
            match decode_params::<ComputerUseSetAppRuleParams>(&request, InvalidParamsLog::Warn) {
                Ok(params) => params,
                Err(response) => return response,
            };
        match self
            .computer_use
            .set_app_rule(
                &self.database,
                self.transcript_outbound.as_ref(),
                params.bundle_id,
                params.rule,
            )
            .await
        {
            Ok(state) => success_response(request.id, state),
            Err(SetAppRuleError::Invalid(message)) => error_response(request.id, -32602, message),
            Err(SetAppRuleError::Storage(error)) => core_error_response(request.id, -32000, error),
        }
    }

    /// Persists before it applies, so a change the app acts on survives a
    /// relaunch.
    pub(super) async fn handle_computer_use_set(
        &mut self,
        request: ProtocolRequest<Value>,
    ) -> Value {
        let params = match decode_params::<ComputerUseSetParams>(&request, InvalidParamsLog::Warn) {
            Ok(params) => params,
            Err(response) => return response,
        };
        let (enabled, show_agent_cursor) = {
            let daemon = self.computer_use.lock();
            (
                params.enabled.unwrap_or(daemon.enabled),
                params.show_agent_cursor.unwrap_or(daemon.show_agent_cursor),
            )
        };
        let result = self
            .database
            .run("computerUse.set", move |connection| {
                recorded_transaction(connection, "computerUse.set", |connection| {
                    CoreSettingsRepository::set_bool(connection, ENABLED, enabled)?;
                    CoreSettingsRepository::set_bool(
                        connection,
                        SHOW_AGENT_CURSOR,
                        show_agent_cursor,
                    )
                })
            })
            .await;
        match result {
            Ok(()) => {
                let mut daemon = self.computer_use.lock();
                let changed = daemon.apply(enabled, show_agent_cursor);
                broadcast(self.transcript_outbound.as_ref(), changed);
                success_response(request.id, daemon.state())
            }
            Err(error) => core_error_response(request.id, -32000, CoreError::from(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ottam_protocol::ComputerUseGrant;

    fn params(socket: Option<&str>) -> ComputerUseDaemonChangedParams {
        ComputerUseDaemonChangedParams {
            socket: socket.map(str::to_owned),
            ..Default::default()
        }
    }

    fn path(path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }

    #[test]
    fn the_app_sets_and_clears_the_socket() {
        let mut daemon = ComputerUseDaemon::default();
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert_eq!(daemon.socket(), path("/tmp/cu.sock"));
        daemon.report(ConnectionId::Primary, params(None)).unwrap();
        assert_eq!(daemon.socket(), None);
    }

    fn route(enabled: bool, socket: Option<&str>) -> ComputerRoute {
        ComputerRoute {
            enabled,
            socket: socket.and_then(path),
        }
    }

    /// Only the switch and the socket reach the route: a change that only
    /// bumps the revision (a grant report, the cursor, an app rule) does not.
    #[test]
    fn a_subscriber_sees_changes_but_not_repeats() {
        let mut daemon = ComputerUseDaemon::default();
        daemon.apply(true, true);
        let mut routes = daemon.subscribe();
        assert!(!routes.has_changed().unwrap());
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert!(routes.has_changed().unwrap());
        assert_eq!(
            *routes.borrow_and_update(),
            route(true, Some("/tmp/cu.sock"))
        );
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        let mut regranted = params(Some("/tmp/cu.sock"));
        regranted.driver_version = Some("0.70.8".to_owned());
        assert!(daemon
            .report(ConnectionId::Primary, regranted)
            .unwrap()
            .is_some());
        assert!(daemon.apply(true, false).is_some());
        assert!(daemon
            .put_app_rule(
                "com.example.app".to_owned(),
                Some((ComputerUseAppRuleKind::Allow, 1))
            )
            .is_some());
        assert!(!routes.has_changed().unwrap());
        daemon.report(ConnectionId::Primary, params(None)).unwrap();
        assert_eq!(*routes.borrow_and_update(), route(true, None));
    }

    #[test]
    fn the_route_follows_the_switch() {
        let mut daemon = ComputerUseDaemon::default();
        let mut routes = daemon.subscribe();
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert_eq!(*routes.borrow_and_update(), route(false, None));
        daemon.apply(true, true);
        assert_eq!(
            *routes.borrow_and_update(),
            route(true, Some("/tmp/cu.sock"))
        );
        daemon.apply(false, true);
        assert_eq!(*routes.borrow_and_update(), route(false, None));
    }

    #[test]
    fn an_attached_client_cannot_report_a_daemon() {
        let mut daemon = ComputerUseDaemon::default();
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert!(daemon
            .report(ConnectionId::Attached(3), params(None))
            .is_err());
        assert_eq!(daemon.socket(), path("/tmp/cu.sock"));
    }

    #[test]
    fn a_relative_socket_is_refused() {
        let mut daemon = ComputerUseDaemon::default();
        assert!(daemon
            .report(ConnectionId::Primary, params(Some("cu.sock")))
            .is_err());
        assert_eq!(daemon.socket(), None);
    }

    #[test]
    fn the_daemon_status_follows_the_switch_and_the_report() {
        let mut daemon = ComputerUseDaemon::default();
        assert_eq!(daemon.state().daemon, ComputerUseDaemonStatus::Off);
        daemon.apply(true, true);
        assert_eq!(daemon.state().daemon, ComputerUseDaemonStatus::Unavailable);
        daemon.report(ConnectionId::Primary, params(None)).unwrap();
        assert_eq!(daemon.state().daemon, ComputerUseDaemonStatus::Starting);
        daemon
            .report(
                ConnectionId::Primary,
                ComputerUseDaemonChangedParams {
                    socket: Some("/tmp/cu.sock".into()),
                    driver_version: Some("0.70.7".into()),
                    failure: None,
                    grants: Some(ComputerUseGrants {
                        accessibility: ComputerUseGrant::Granted,
                        screen_recording: ComputerUseGrant::NotGranted,
                    }),
                },
            )
            .unwrap();
        let ready = daemon.state();
        assert_eq!(ready.daemon, ComputerUseDaemonStatus::Ready);
        assert!(ready.route_available);
        assert_eq!(ready.driver_version.as_deref(), Some("0.70.7"));
        assert_eq!(ready.grants.screen_recording, ComputerUseGrant::NotGranted);
        daemon
            .report(
                ConnectionId::Primary,
                ComputerUseDaemonChangedParams {
                    failure: Some("exited".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let failed = daemon.state();
        assert_eq!(failed.daemon, ComputerUseDaemonStatus::Failed);
        assert_eq!(failed.failure.as_deref(), Some("exited"));
        assert!(!failed.route_available);
    }

    #[test]
    fn turning_it_off_withdraws_the_route_before_the_app_clears_the_socket() {
        let mut daemon = ComputerUseDaemon::default();
        daemon.apply(true, true);
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert!(daemon.route_available());
        daemon.apply(false, true);
        assert!(!daemon.route_available());
        assert_eq!(daemon.state().daemon, ComputerUseDaemonStatus::Off);
    }

    #[test]
    fn only_a_change_takes_a_revision() {
        let mut daemon = ComputerUseDaemon::default();
        let revisions = [
            daemon.apply(true, true),
            daemon.apply(true, true),
            daemon.report(ConnectionId::Primary, params(None)).unwrap(),
            daemon.report(ConnectionId::Primary, params(None)).unwrap(),
        ]
        .map(|changed| changed.map(|state| state.revision));
        assert_eq!(revisions, [Some(1), None, Some(2), None]);
        assert_eq!(daemon.state().revision, 2);
    }
}
