use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const METHOD_COMPUTER_USE_DAEMON_CHANGED: &str = "computerUse.daemonChanged";

/// The app reports the computer-use daemon it owns: the absolute path of the
/// daemon's private socket while it accepts connections, or none once it
/// stops. Only the app's primary connection may report it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseDaemonChangedParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseDaemonChangedResult {}
