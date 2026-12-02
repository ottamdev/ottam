//! The computer-use daemon the app owns (`docs/architecture/README.md`).
//!
//! The app spawns `cua-driver serve --embedded` itself, so TCC charges its
//! grants to Ottam, and reports the daemon's private socket here. Core only
//! keeps that socket, and serves the MCP proxy's `computer` route through it
//! while there is one; it never starts, stops, or probes the daemon.

use super::outbound::ConnectionId;
use super::request_params::{decode_params, InvalidParamsLog};
use super::responses::{error_response, success_response};
use super::AgentServer;
use ottam_protocol::{
    ComputerUseDaemonChangedParams, ComputerUseDaemonChangedResult, ProtocolRequest,
};
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::watch;

/// The socket of the daemon the app last reported, or none, watched by the
/// MCP proxy's `computer` route.
#[derive(Debug)]
pub(super) struct ComputerUseDaemon {
    socket: watch::Sender<Option<PathBuf>>,
}

impl Default for ComputerUseDaemon {
    fn default() -> Self {
        Self {
            socket: watch::Sender::new(None),
        }
    }
}

impl ComputerUseDaemon {
    #[cfg(test)]
    fn socket(&self) -> Option<PathBuf> {
        self.socket.borrow().clone()
    }

    /// Sees every change to [`Self::socket`], latest value first.
    pub(super) fn subscribe(&self) -> watch::Receiver<Option<PathBuf>> {
        self.socket.subscribe()
    }

    /// Only the primary connection, normally the app, reports: an attached
    /// inspector has no daemon.
    fn report(
        &mut self,
        origin: ConnectionId,
        params: ComputerUseDaemonChangedParams,
    ) -> Result<(), &'static str> {
        if origin != ConnectionId::Primary {
            return Err("only the app reports its computer-use daemon");
        }
        let socket = params.socket.map(PathBuf::from);
        if socket.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err("the computer-use daemon socket must be an absolute path");
        }
        self.socket.send_if_modified(|current| {
            if *current == socket {
                return false;
            }
            match &socket {
                Some(path) => {
                    tracing::info!(socket = %path.display(), "computer-use daemon reported")
                }
                None => tracing::info!("computer-use daemon cleared"),
            }
            *current = socket;
            true
        });
        Ok(())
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
            Ok(()) => success_response(request.id, ComputerUseDaemonChangedResult {}),
            Err(message) => error_response(request.id, -32602, message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(socket: Option<&str>) -> ComputerUseDaemonChangedParams {
        ComputerUseDaemonChangedParams {
            socket: socket.map(str::to_owned),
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
}
