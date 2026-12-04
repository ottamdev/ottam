use crate::ids::ConversationID;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const METHOD_COMPUTER_USE_DAEMON_CHANGED: &str = "computerUse.daemonChanged";
pub const METHOD_COMPUTER_USE_GET: &str = "computerUse.get";
pub const METHOD_COMPUTER_USE_SET: &str = "computerUse.set";
pub const METHOD_COMPUTER_USE_STATE_CHANGED: &str = "computerUse.stateChanged";
pub const METHOD_COMPUTER_USE_GRANT_FAILURE: &str = "computerUse.grantFailure";
pub const METHOD_COMPUTER_USE_CONTROL_CHANGED: &str = "computerUse.controlChanged";
pub const METHOD_COMPUTER_USE_SET_APP_RULE: &str = "computerUse.setAppRule";

/// The app reports the computer-use daemon it owns: the absolute path of the
/// daemon's private socket while it accepts connections, or none once it
/// stops, with what the app knows of the driver and of Ottam's grants. Only
/// the app's primary connection may report it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseDaemonChangedParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    /// The running driver's version, from its metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    /// Why the daemon stopped retrying, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// Ottam's macOS grants as the app last checked them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<ComputerUseGrants>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseDaemonChangedResult {}

/// Read the computer-use switch, daemon and grants. Later changes arrive on
/// `computerUse.stateChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseGetParams {}

/// Change the persisted switch; an omitted field keeps its value. Answers
/// with the state after the change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Off launches the daemon without its agent cursor overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_agent_cursor: Option<bool>,
}

/// The answer to `computerUse.get` and `computerUse.set`, and the params of
/// `computerUse.stateChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseState {
    /// The revision of the last `computerUse.stateChanged` core sent at or
    /// before this state. A client keeps the state with the highest one.
    pub revision: u64,
    pub enabled: bool,
    pub show_agent_cursor: bool,
    pub daemon: ComputerUseDaemonStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    pub grants: ComputerUseGrants,
    /// Whether agents can be offered the `computer` route: it is on and the
    /// app reported a live daemon. A missing grant leaves it available; calls
    /// then fail saying which grant.
    pub route_available: bool,
    /// The apps the user answered for once and for all, by bundle id. Ottam's
    /// own apps and the terminals' default deny are not listed.
    #[serde(default)]
    pub app_rules: Vec<ComputerUseAppRule>,
}

/// A lasting answer for one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseAppRule {
    pub bundle_id: String,
    pub rule: ComputerUseAppRuleKind,
    /// Unix milliseconds.
    pub decided_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ComputerUseAppRuleKind {
    Allow,
    Deny,
}

/// Store a lasting answer for an app, or with no `rule` forget it, so the
/// next call asks again (or meets its default deny). Ottam's own apps can't
/// be given a rule. Answers with the state after the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseSetAppRuleParams {
    pub bundle_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<ComputerUseAppRuleKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ComputerUseDaemonStatus {
    /// The switch is off.
    Off,
    /// On, but no app has reported a daemon to this core: the CLI, or a
    /// spawned core.
    Unavailable,
    Starting,
    Ready,
    /// The app ran out of restarts; `failure` says why.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseGrants {
    pub accessibility: ComputerUseGrant,
    pub screen_recording: ComputerUseGrant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ComputerUseGrant {
    Granted,
    NotGranted,
    /// No app has checked it.
    #[default]
    Unknown,
}

/// A computer-use call failed for a missing macOS grant. The app re-checks
/// its grants and restarts the daemon if they changed, since macOS caches
/// TCC answers per process.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseGrantFailureParams {}

/// The apps a conversation's running computer-use calls act on changed. Each
/// notification replaces the conversation's last one; none means no call runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerUseControlChangedParams {
    #[serde(rename = "conversationID")]
    pub conversation_id: ConversationID,
    /// Display names; the whole screen reads "the desktop".
    pub apps: Vec<String>,
}
