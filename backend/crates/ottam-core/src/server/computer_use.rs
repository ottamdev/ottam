//! Computer use (`docs/architecture/README.md`, Privacy Permissions).
//!
//! Core owns the persisted switch; the app follows it. The app spawns
//! `cua-driver serve --embedded` itself, so TCC charges its grants to Ottam,
//! and reports the daemon's private socket, driver version and Ottam's grants
//! here. Core serves the MCP proxy's `computer` route through that socket
//! while the switch is on; it never starts, stops, or probes the daemon.

use super::outbound::{ConnectionId, OutboundSink};
use super::request_params::{decode_params, InvalidParamsLog};
use super::responses::{core_error_response, error_response, success_response};
use super::AgentServer;
use crate::core_error::CoreError;
use crate::mcp::GrantFailureHook;
use crate::storage::database::recorded_transaction;
use crate::storage::repositories::CoreSettingsRepository;
use crate::storage::Database;
use ottam_protocol::{
    ComputerUseDaemonChangedParams, ComputerUseDaemonChangedResult, ComputerUseDaemonStatus,
    ComputerUseGetParams, ComputerUseGrantFailureParams, ComputerUseGrants, ComputerUseSetParams,
    ComputerUseState, ProtocolNotification, ProtocolRequest, METHOD_COMPUTER_USE_GRANT_FAILURE,
    METHOD_COMPUTER_USE_STATE_CHANGED,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

const ENABLED: &str = "computerUse.enabled";
const SHOW_AGENT_CURSOR: &str = "computerUse.showAgentCursor";

/// The persisted switch, the app's last daemon report, and the revision of
/// the last `computerUse.stateChanged`.
pub(super) struct ComputerUseDaemon {
    socket: Option<PathBuf>,
    /// The socket the MCP proxy's `computer` route serves through: the
    /// reported one while the switch is on, otherwise none.
    route: watch::Sender<Option<PathBuf>>,
    enabled: bool,
    show_agent_cursor: bool,
    /// None until an app reports: the CLI and a spawned core never do.
    host: Option<HostReport>,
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
            route: watch::Sender::new(None),
            enabled: false,
            show_agent_cursor: true,
            host: None,
            revision: 0,
        }
    }
}

impl ComputerUseDaemon {
    /// Restores the switch before any request is read.
    pub(super) async fn install(&mut self, database: &Database) {
        let loaded = database
            .run("computerUse.load", |connection| {
                Ok((
                    CoreSettingsRepository::get_bool(connection, ENABLED)?,
                    CoreSettingsRepository::get_bool(connection, SHOW_AGENT_CURSOR)?,
                ))
            })
            .await;
        match loaded {
            Ok((enabled, show_agent_cursor)) => {
                self.enabled = enabled.unwrap_or(false);
                self.show_agent_cursor = show_agent_cursor.unwrap_or(true);
                self.sync_route();
            }
            Err(error) => {
                tracing::warn!(%error, "computer-use switch could not be read; it stays off")
            }
        }
    }

    #[cfg(test)]
    fn socket(&self) -> Option<PathBuf> {
        self.socket.clone()
    }

    /// Sees every change to the route's socket, latest value first.
    pub(super) fn subscribe(&self) -> watch::Receiver<Option<PathBuf>> {
        self.route.subscribe()
    }

    /// Agents get the `computer` route only while it is on and the app has
    /// reported a live daemon.
    pub(super) fn route_available(&self) -> bool {
        self.enabled && self.socket.is_some()
    }

    fn sync_route(&self) {
        let route = self.socket.clone().filter(|_| self.route_available());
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
        match self.computer_use.report(origin, params) {
            Ok(changed) => {
                self.broadcast_computer_use(changed);
                success_response(request.id, ComputerUseDaemonChangedResult {})
            }
            Err(message) => error_response(request.id, -32602, message),
        }
    }

    /// Every client hears each change, in revision order.
    fn broadcast_computer_use(&self, changed: Option<ComputerUseState>) {
        let (Some(state), Some(outbound)) = (changed, &self.transcript_outbound) else {
            return;
        };
        let notification = ProtocolNotification::new(METHOD_COMPUTER_USE_STATE_CHANGED, state);
        if let Ok(value) = serde_json::to_value(notification) {
            let _ = outbound.notify(value);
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
        success_response(request.id, self.computer_use.state())
    }

    /// Persists before it applies, so a change the app acts on survives a
    /// relaunch.
    pub(super) async fn handle_computer_use_set(
        &mut self,
        request: ProtocolRequest<Value>,
    ) -> Value {
        let params = match decode_params::<ComputerUseSetParams>(&request, InvalidParamsLog::Warn)
        {
            Ok(params) => params,
            Err(response) => return response,
        };
        let enabled = params.enabled.unwrap_or(self.computer_use.enabled);
        let show_agent_cursor = params
            .show_agent_cursor
            .unwrap_or(self.computer_use.show_agent_cursor);
        let result = self
            .database
            .run("computerUse.set", move |connection| {
                recorded_transaction(connection, "computerUse.set", |connection| {
                    CoreSettingsRepository::set_bool(connection, ENABLED, enabled)?;
                    CoreSettingsRepository::set_bool(connection, SHOW_AGENT_CURSOR, show_agent_cursor)
                })
            })
            .await;
        match result {
            Ok(()) => {
                let changed = self.computer_use.apply(enabled, show_agent_cursor);
                self.broadcast_computer_use(changed);
                success_response(request.id, self.computer_use.state())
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

    #[test]
    fn a_subscriber_sees_changes_but_not_repeats() {
        let mut daemon = ComputerUseDaemon::default();
        daemon.apply(true, true);
        let mut sockets = daemon.subscribe();
        assert!(!sockets.has_changed().unwrap());
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert!(sockets.has_changed().unwrap());
        assert_eq!(*sockets.borrow_and_update(), path("/tmp/cu.sock"));
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert!(!sockets.has_changed().unwrap());
        daemon.report(ConnectionId::Primary, params(None)).unwrap();
        assert_eq!(*sockets.borrow_and_update(), None);
    }

    #[test]
    fn the_route_follows_the_switch() {
        let mut daemon = ComputerUseDaemon::default();
        let mut sockets = daemon.subscribe();
        daemon
            .report(ConnectionId::Primary, params(Some("/tmp/cu.sock")))
            .unwrap();
        assert_eq!(*sockets.borrow_and_update(), None);
        daemon.apply(true, true);
        assert_eq!(*sockets.borrow_and_update(), path("/tmp/cu.sock"));
        daemon.apply(false, true);
        assert_eq!(*sockets.borrow_and_update(), None);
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
