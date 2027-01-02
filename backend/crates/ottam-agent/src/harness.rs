//! The harness contract: what Ottam needs from an agent harness, whatever
//! protocol reaches it. Core injects implementations through
//! [`AdapterFactory`]; nothing here names a protocol or its SDK.

use super::types::{
    AgentDefinition, AgentId, AgentModelOption, AgentModelSelects, AgentSessionSelects,
    McpServerEntry, ModelSwitch, SessionConfigRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

pub type HarnessFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, HarnessError>> + Send + 'a>>;
pub type HarnessPermissionFuture<'a> =
    Pin<Box<dyn Future<Output = HarnessPermissionOutcome> + Send + 'a>>;

/// The longest [`HarnessAdapter::cancel_out_of_turn`] may take before the
/// adapter gives up and fails it. Core's runner waits longer than this and
/// less than its cancel grace, so a slow stop still reaches the run; the
/// runner asserts that order.
pub const OUT_OF_TURN_STOP_BUDGET: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterLifecycleState {
    Stopped,
    Starting,
    Ready,
    Stopping,
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HarnessAuthState {
    Unknown,
    Authenticating,
    Ready,
    Missing,
}

/// Who performs a sign-in, mirroring the ACP `AuthMethod` variants.
///
/// Only `Terminal` hands Ottam a command to run. It is keyed off the
/// method's own variant rather than the agent id so it survives either adapter
/// changing its mind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HarnessAuthMethodKind {
    /// The agent authenticates itself. ACP's default when no `type` is given.
    #[default]
    Agent,
    /// The client runs the method's command in a terminal.
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessAuthMethod {
    pub method_id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: HarnessAuthMethodKind,
    /// Set exactly for [`HarnessAuthMethodKind::Terminal`]; `None` otherwise.
    pub terminal_command: Option<HarnessAuthTerminalCommand>,
}

/// The command line for a terminal auth method, as the adapter described it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessAuthTerminalCommand {
    /// The adapter's own absolute interpreter path, from
    /// `_meta["terminal-auth"].command`. When it is absent the adapter expects
    /// the client to re-run the agent's own launch command with `args` — which
    /// means resolving through `npx` a second time, so prefer this when offered.
    pub program: Option<String>,
    /// Complete argument list for `program`; otherwise the arguments to append
    /// to the agent's launch command.
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The adapter's own name for this login, if it gave one.
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SteeringCapability {
    Native,
    InterruptThenPrompt,
    #[default]
    Unsupported,
}

/// What a harness can do, as it said when it started. Only meaningful once
/// [`AdapterStatus::lifecycle`] is [`AdapterLifecycleState::Ready`]; before
/// that every operation is unknown, not unsupported. An operation a harness
/// lacks fails with [`HarnessErrorKind::Unsupported`] rather than pretending
/// to succeed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HarnessCapabilities {
    /// Sign-in state arrives as harness status updates; successful session
    /// creation/loading is not authentication evidence.
    pub auth_status: bool,
    pub load_session: bool,
    pub delete_session: bool,
    pub steering: SteeringCapability,
    /// The harness accepts images in a prompt. Individual models behind it
    /// may still refuse them.
    pub prompt_image: bool,
    /// Everything the harness said about its own surface, in the provider's
    /// terms. The named bits above are views onto the same answer.
    pub agent_advertises: ProviderFeatures,
}

/// A provider's own feature report, keyed by names only that provider and
/// its diagnostics interpret. A name with no entry could not be judged,
/// which is distinct from `false`, an explicit "not advertised". Serializes
/// as a plain object, so catalog caches keep their shape.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderFeatures(BTreeMap<String, bool>);

impl ProviderFeatures {
    pub fn get(&self, name: &str) -> Option<bool> {
        self.0.get(name).copied()
    }

    pub fn insert(&mut self, name: impl Into<String>, advertised: bool) {
        self.0.insert(name.into(), advertised);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.0
            .iter()
            .map(|(name, advertised)| (name.as_str(), *advertised))
    }
}

/// Any name a provider can turn into its wire name, such as a provider's own
/// feature enum.
impl<Name: Into<String>> FromIterator<(Name, bool)> for ProviderFeatures {
    fn from_iter<I: IntoIterator<Item = (Name, bool)>>(entries: I) -> Self {
        Self(
            entries
                .into_iter()
                .map(|(name, advertised)| (name.into(), advertised))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterStatus {
    pub lifecycle: AdapterLifecycleState,
    pub auth_state: HarnessAuthState,
    pub auth_methods: Vec<HarnessAuthMethod>,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
    pub capabilities: HarnessCapabilities,
    /// Model choices advertised by the agent's `session/new` config options.
    /// Empty until the adapter has created at least one session.
    pub models: Vec<AgentModelOption>,
    /// The model select's current value on the most recent `session/new` —
    /// the model the agent runs when the client requests none.
    pub default_model_id: Option<String>,
    /// Mode and thought-level selects observed on the most recent
    /// `session/new`; `None` until a session has been created this generation.
    pub session_selects: Option<AgentSessionSelects>,
    /// Per-model thought-level selects observed this generation, keyed by
    /// model id. Accumulates across sessions; see [`AgentModelSelects`].
    pub model_selects: BTreeMap<String, AgentModelSelects>,
    pub generation: u64,
    pub last_error: Option<String>,
    /// This adapter generation was observed authenticated at least once. It is
    /// what separates credentials that *lapsed* from credentials that were never
    /// there: ACP reports both as "not authenticated", but only the first should
    /// be described to the user as expired. Reset whenever the adapter restarts,
    /// since a fresh process has observed nothing yet.
    pub credentials_seen: bool,
}

impl AdapterStatus {
    pub fn stopped() -> Self {
        Self {
            lifecycle: AdapterLifecycleState::Stopped,
            auth_state: HarnessAuthState::Unknown,
            auth_methods: Vec::new(),
            credentials_seen: false,
            agent_name: None,
            agent_version: None,
            capabilities: HarnessCapabilities::default(),
            models: Vec::new(),
            default_model_id: None,
            session_selects: None,
            model_selects: BTreeMap::new(),
            generation: 0,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HarnessSessionId(pub String);

impl HarnessSessionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for HarnessSessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessSessionState {
    Active,
    Prompting,
    Dead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSessionSummary {
    pub session_id: HarnessSessionId,
    pub cwd: PathBuf,
    pub state: HarnessSessionState,
    pub last_error: Option<String>,
    /// The permission mode the agent last confirmed: its acknowledgment at
    /// new/load/apply, or a mode change it announced. `None` when unknown.
    pub current_mode_id: Option<String>,
    /// The model and thought level the agent last confirmed, on the same
    /// terms as the mode: its acknowledgment at new/load/apply, or a change it
    /// announced. `None` when unknown or not advertised.
    pub current_model_id: Option<String>,
    pub current_thought_level_id: Option<String>,
    /// The agent's last `available_commands_update` payload, kept even when it
    /// arrived before any run could record it (as while `session/new` is in
    /// flight). `None` until the agent announces commands.
    pub announced_commands: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HarnessUpdate {
    pub session_id: HarnessSessionId,
    pub sequence: u64,
    pub update: HarnessUpdateKind,
}

pub type HarnessUpdateReceiver = mpsc::Receiver<HarnessUpdate>;

/// Updates one subscriber may have queued before newer ones are dropped. Far
/// above any burst a responsive subscriber sees (a long `session/load` replay
/// is a few thousand), so only a stalled subscriber reaches it, and then it
/// loses updates, which it sees as a sequence gap, instead of holding Core's
/// memory without limit.
pub const UPDATE_LANE_CAPACITY: usize = 1 << 16;

/// Fans an adapter's updates out to every subscriber, each on its own lane,
/// so one subscriber falling behind never costs another its updates.
///
/// Sending never waits for room. The ACP SDK already reads the agent's stdout
/// into an unbounded queue, so waiting would not bound memory; it would hold
/// the SDK's dispatch loop, and with it the replies to core's own requests. A
/// full lane drops the newest update instead.
#[derive(Clone)]
pub struct HarnessUpdateSender {
    lanes: Arc<Mutex<Vec<UpdateLane>>>,
    capacity: usize,
}

struct UpdateLane {
    tx: mpsc::Sender<HarnessUpdate>,
    /// Whether the lane is dropping updates, so it logs once per stall.
    full: bool,
}

impl Default for HarnessUpdateSender {
    fn default() -> Self {
        Self::with_capacity(UPDATE_LANE_CAPACITY)
    }
}

impl HarnessUpdateSender {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            lanes: Arc::default(),
            capacity,
        }
    }

    pub fn subscribe(&self) -> HarnessUpdateReceiver {
        let (tx, rx) = mpsc::channel(self.capacity);
        self.lanes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(UpdateLane { tx, full: false });
        rx
    }

    /// Queues `update` for every live subscriber, forgets dropped ones, and
    /// returns how many are live. The last subscriber takes the update itself,
    /// so the usual single subscriber costs no copy of its payload.
    pub fn send(&self, update: HarnessUpdate) -> usize {
        let mut lanes = self
            .lanes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lanes.retain(|lane| !lane.tx.is_closed());
        let live = lanes.len();
        let Some((last, others)) = lanes.split_last_mut() else {
            return 0;
        };
        for lane in others {
            lane.offer(update.clone());
        }
        last.offer(update);
        live
    }
}

impl UpdateLane {
    fn offer(&mut self, update: HarnessUpdate) {
        match self.tx.try_send(update) {
            Ok(()) => self.full = false,
            Err(mpsc::error::TrySendError::Full(update)) => {
                if !self.full {
                    self.full = true;
                    tracing::warn!(
                        session_id = %update.session_id.0,
                        sequence = update.sequence,
                        capacity = self.tx.max_capacity(),
                        "agent update subscriber stalled; dropping updates until it catches up"
                    );
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HarnessUpdateKind {
    SessionSignal(ottam_protocol::ConversationSessionSignal),
    RichMessageChunk {
        text: String,
        message_id: Option<String>,
        reasoning: bool,
        metadata: ottam_protocol::TranscriptAdapterMetadata,
    },
    UserMessageChunk(String),
    AgentMessageChunk(String, Option<String>),
    AgentThoughtChunk(String, Option<String>),
    AgentImageChunk(Value, Option<String>),
    ToolCall(Value),
    ToolCallUpdate(Value),
    Plan(Value),
    AsyncTaskSpawned(AsyncTaskUpdate),
    AsyncTaskProgress(AsyncTaskUpdate),
    AsyncTaskStateUpdate(ottam_protocol::AsyncTaskState, AsyncTaskUpdate),
    /// AIR native subagent session `child`, announced on its parent's session.
    SubagentSpawned {
        child: String,
        name: Option<String>,
        task: Option<String>,
        /// The run's prompt; a resumed generation's is the parent's message.
        prompt: Option<String>,
    },
    /// A native subagent session's terminal state.
    SubagentStateUpdate {
        child: String,
        state: ottam_protocol::SubagentThreadState,
    },
    Other {
        kind: String,
        payload: Value,
    },
    /// The tokens the agent reported in its answer to the session's prompt.
    /// Sent just before [`Self::PromptSettled`], also when no one awaits the
    /// answer any more, so a stopped run still gets its turn's usage.
    TurnUsage(HarnessTurnUsage),
    /// Core's own marker, not an agent update: the agent answered the
    /// session's prompt, and everything after it on the session is outside
    /// that turn. Sent before the connection dispatches anything the agent
    /// sent after its answer.
    PromptSettled,
}

/// A prompt answer's token counts, as its legacy `usage` object gives them
/// (decoded in `ottam-acp`'s `prompt.rs`). What they cover depends on the agent
/// ([`AgentDefinition::turn_usage_scope`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessTurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub thought_tokens: Option<u64>,
    pub cached_read_tokens: Option<u64>,
    pub cached_write_tokens: Option<u64>,
    /// The answer was to a cancelled prompt.
    pub cancelled: bool,
}

/// Fields of an AIR `async_task_*` update, named as the adapters send them.
/// Only the task id is guaranteed: Codex omits `description`, and Claude
/// sends progress as changed fields only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsyncTaskUpdate {
    pub async_task_id: String,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
    pub task_type: Option<String>,
    pub description: Option<String>,
    pub summary: Option<String>,
    pub last_tool_name: Option<String>,
    pub usage: Option<ottam_protocol::AsyncTaskUsage>,
    pub output_file_path: Option<String>,
    pub show_in_transcript: Option<bool>,
    pub can_stop: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: HarnessPermissionOptionKind,
    /// What the transcript row says once this option is chosen; `None`
    /// repeats `name`.
    pub outcome_label: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HarnessPermissionRequest {
    pub agent_id: AgentId,
    pub session_id: HarnessSessionId,
    pub tool_call: Value,
    pub options: Vec<HarnessPermissionOption>,
    /// Cancelled when the agent withdraws the request (`$/cancel_request`).
    pub withdrawn: tokio_util::sync::CancellationToken,
    /// The agent has no bypass mode of its own, so a conversation's "Always
    /// allow tool actions" may answer this request.
    pub auto_approvable: bool,
    /// Ottam's own consent to control an app: only the user answers it, never
    /// "Always allow tool actions" nor a delegated child's auto-answer.
    pub consent_gate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessPermissionOutcome {
    Cancelled,
    Selected { option_id: String },
}

pub trait HarnessPermissionBroker: Send + Sync {
    fn request_permission(&self, request: HarnessPermissionRequest) -> HarnessPermissionFuture<'_>;

    /// Puts an agent's form in front of the user. A broker with no one to
    /// ask answers `Cancelled`.
    fn ask_question(&self, _request: HarnessQuestionRequest) -> HarnessQuestionFuture<'_> {
        Box::pin(async { HarnessQuestionOutcome::Cancelled })
    }
}

pub type HarnessQuestionFuture<'a> =
    Pin<Box<dyn Future<Output = HarnessQuestionOutcome> + Send + 'a>>;

/// An agent's form, normalized into questions ([`crate::elicitation`]).
#[derive(Debug, Clone)]
pub struct HarnessQuestionRequest {
    pub agent_id: AgentId,
    pub session_id: HarnessSessionId,
    pub provider_tool_call_id: Option<String>,
    pub title: String,
    pub questions: Vec<ottam_protocol::AgentQuestion>,
    /// Cancelled when the agent withdraws the request (`$/cancel_request`).
    pub withdrawn: tokio_util::sync::CancellationToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessQuestionOutcome {
    Submitted(Vec<ottam_protocol::AgentQuestionAnswer>),
    Skipped,
    /// Nobody answered: withdrawn, stopped, or no client to ask.
    Cancelled,
}

#[derive(Debug, Default)]
pub struct CancelPermissionBroker;

impl HarnessPermissionBroker for CancelPermissionBroker {
    fn request_permission(
        &self,
        _request: HarnessPermissionRequest,
    ) -> HarnessPermissionFuture<'_> {
        Box::pin(async { HarnessPermissionOutcome::Cancelled })
    }
}

/// One image to send alongside a prompt. Carries a path rather than bytes:
/// the encoded payload is read and base64'd once, at the ACP boundary, so
/// megabytes of image never ride along through the run pipeline — which clones
/// its inputs across the retry path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessPromptImage {
    pub mime_type: String,
    pub path: PathBuf,
    /// Where the image came from on the user's disk, when it came from there
    /// at all. Pasted images have no such origin.
    pub uri: Option<String>,
}

/// What the adapter sends: the user's text plus any images attached to it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HarnessPrompt {
    pub text: String,
    pub images: Vec<HarnessPromptImage>,
}

impl HarnessPrompt {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessErrorKind {
    AgentNotFound,
    AdapterNotInstalled,
    RuntimeMissing,
    RuntimeInvalid,
    RuntimeUnsupported,
    InvalidAuthMethod,
    NotRunning,
    AdapterDead,
    AdapterExited,
    SessionNotFound,
    SessionBusy,
    /// The agent itself rejected a prompt because its session was still busy
    /// (oh-my-pi's `-32003` `session_busy`); it took nothing, so the runner
    /// may resend. Core's own active-prompt check stays [`Self::SessionBusy`].
    RemoteSessionBusy,
    /// The harness does not offer the operation at all; nothing was sent.
    Unsupported,
    SteeringUnsupported,
    /// The agent answered a steer by saying it had no turn to steer into — the
    /// turn settled between the local `Prompting` check and the request landing.
    /// Nothing was delivered, so the caller is free to send the message another
    /// way.
    NoActivePrompt,
    /// A requested model/mode/thought level that the agent advertises a
    /// selector for but no longer offers — typically an id that rotted in the
    /// catalog cache. The session was refused rather than run on the agent's
    /// default, so the run record never claims a selection it didn't get.
    SelectionUnavailable,
    AuthRequired,
    /// A token refresh was blocked by a lock, so the request never reached the
    /// agent. Distinct from [`Self::AuthRequired`] because signing in again
    /// fixes nothing — the lock has to go. When its owner record proves the
    /// holder exited, core removes it and resends the request once; what
    /// reaches the user is a live holder or a lock core cannot account for.
    /// It must never be reported as a sign-in problem or as output the agent
    /// produced.
    AuthRefreshBusy,
    RequestCancelled,
    PromptExecution,
    Protocol,
    Internal,
}

/// Whether the input a failed request carried reached the harness. The
/// harness says so; callers never infer it from [`HarnessErrorKind`], and
/// only [`Self::Refused`] and [`Self::Unsupported`] free input to be sent
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The harness does not offer the operation; nothing was sent.
    Unsupported,
    /// Definitely not taken.
    Refused,
    /// May have been taken, such as a connection lost after sending or an
    /// answer the harness could not account for. Never resent automatically.
    Uncertain,
    /// Taken, and the turn then failed.
    Delivered,
    /// Taken into a turn the harness started on its own, which no run owns.
    /// As ambiguous as [`Self::Uncertain`] for the input.
    Detached,
}

impl Delivery {
    /// Whether the harness may hold the input.
    pub fn may_have_reached(self) -> bool {
        matches!(self, Self::Uncertain | Self::Delivered | Self::Detached)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessError {
    pub kind: HarnessErrorKind,
    pub message: String,
    pub delivery: Delivery,
    /// The turn's own failure report, when the harness sent one: it proves
    /// delivery even when the harness reports an ordinary end of turn.
    pub terminal_signal: Option<Box<ottam_protocol::ConversationSessionSignal>>,
}

impl HarnessError {
    /// An error whose delivery follows from its kind: lost connections are
    /// [`Delivery::Uncertain`], unsupported operations
    /// [`Delivery::Unsupported`], and everything else [`Delivery::Refused`].
    /// A harness that knows better says so with [`Self::with_delivery`].
    pub fn new(kind: HarnessErrorKind, message: impl Into<String>) -> Self {
        let delivery = match kind {
            HarnessErrorKind::AdapterDead | HarnessErrorKind::AdapterExited => Delivery::Uncertain,
            HarnessErrorKind::Unsupported | HarnessErrorKind::SteeringUnsupported => {
                Delivery::Unsupported
            }
            _ => Delivery::Refused,
        };
        Self {
            kind,
            message: message.into(),
            delivery,
            terminal_signal: None,
        }
    }

    pub fn unsupported(operation: &str) -> Self {
        Self::new(
            HarnessErrorKind::Unsupported,
            format!("this agent does not support {operation}"),
        )
    }

    pub fn with_delivery(mut self, delivery: Delivery) -> Self {
        self.delivery = delivery;
        self
    }

    /// The turn failed after the harness took its input, as `signal` reports.
    pub fn with_terminal_signal(
        mut self,
        signal: ottam_protocol::ConversationSessionSignal,
    ) -> Self {
        self.terminal_signal = Some(Box::new(signal));
        self.delivery = Delivery::Delivered;
        self
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for HarnessError {}

/// What Core lends every adapter a factory creates.
#[derive(Clone)]
pub struct AdapterServices {
    /// Answers the harness's permission requests and questions.
    pub permission_broker: Arc<dyn HarnessPermissionBroker>,
}

impl AdapterServices {
    /// For adapters no user watches, such as a replay or a probe: every
    /// permission request and question is cancelled.
    pub fn unattended() -> Self {
        Self {
            permission_broker: Arc::new(CancelPermissionBroker),
        }
    }
}

/// How the registry gets a harness. The registry owns lifecycle, leases and
/// generations; the factory only builds. Core injects the concrete factory.
pub trait AdapterFactory: Send + Sync {
    fn create(
        &self,
        definition: AgentDefinition,
        generation: u64,
        services: AdapterServices,
    ) -> Arc<dyn HarnessAdapter>;

    /// What a session update's protocol extensions say. The default suits
    /// harnesses with none.
    fn read_extensions(&self, _payload: &Value) -> UpdateExtensions {
        UpdateExtensions::default()
    }
}

/// What a harness's own extensions on a session update mean to Ottam.
#[derive(Debug, Default)]
pub struct UpdateExtensions {
    /// A session condition or activity the update reports.
    pub signal: Option<ottam_protocol::ConversationSessionSignal>,
    /// Whether a usage update ends a cycle the agent started on its own.
    pub ends_own_cycle: bool,
    /// Whether it carries extensions Ottam does not know.
    pub unknown: bool,
}

/// One agent harness, reached however its provider reaches it.
///
/// Stopping a turn and the turn settling are separate events:
/// [`Self::cancel`] answers once the stop is under way, and the turn settles
/// later, when [`Self::prompt`] answers and
/// [`HarnessUpdateKind::PromptSettled`] arrives. An operation the harness
/// lacks fails with [`HarnessErrorKind::Unsupported`].
pub trait HarnessAdapter: Send + Sync {
    fn definition(&self) -> &AgentDefinition;
    fn status(&self) -> watch::Receiver<AdapterStatus>;
    fn subscribe_updates(&self) -> HarnessUpdateReceiver;
    fn sessions(&self) -> Vec<HarnessSessionSummary>;
    /// The sequence of the session's latest [`HarnessUpdateKind::PromptSettled`],
    /// so a subscriber that missed updates (sent before it subscribed, or
    /// dropped from its full lane) can tell whether the marker was among them.
    fn prompt_settled_at(&self, _session_id: &HarnessSessionId) -> Option<u64> {
        None
    }
    fn start(&self) -> HarnessFuture<'_, AdapterStatus>;
    fn shutdown(&self) -> HarnessFuture<'_, ()>;
    fn authenticate(&self, method_id: String) -> HarnessFuture<'_, ()>;
    /// Abandon an `authenticate` still in flight, failing its caller with
    /// [`HarnessErrorKind::RequestCancelled`]. Idempotent: cancelling a method
    /// with nothing outstanding succeeds. The default suits adapters whose
    /// `authenticate` resolves immediately and so is never outstanding.
    fn cancel_authenticate(&self, _method_id: String) -> HarnessFuture<'_, ()> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn new_session(
        &self,
        cwd: PathBuf,
        config: SessionConfigRequest,
    ) -> HarnessFuture<'_, HarnessSessionId>;
    fn load_session(&self, session_id: HarnessSessionId, cwd: PathBuf) -> HarnessFuture<'_, ()>;
    /// Restore history and reapply an explicitly selected permission mode.
    fn load_session_with_mode(
        &self,
        session_id: HarnessSessionId,
        cwd: PathBuf,
        _mode_id: Option<String>,
    ) -> HarnessFuture<'_, ()> {
        self.load_session(session_id, cwd)
    }
    /// Restore a session with its mode and the MCP servers it is given now.
    /// The default suits adapters with no MCP support: it drops the servers.
    fn load_session_with_config(
        &self,
        session_id: HarnessSessionId,
        cwd: PathBuf,
        mode_id: Option<String>,
        _mcp_servers: Vec<McpServerEntry>,
    ) -> HarnessFuture<'_, ()> {
        self.load_session_with_mode(session_id, cwd, mode_id)
    }
    /// Switch a live session's permission mode before its next prompt,
    /// failing with [`HarnessErrorKind::SelectionUnavailable`] unless the
    /// agent acknowledges it. The default is a harness without modes.
    fn apply_mode(&self, _session_id: HarnessSessionId, _mode_id: String) -> HarnessFuture<'_, ()> {
        Box::pin(std::future::ready(Err(HarnessError::unsupported(
            "permission modes",
        ))))
    }
    /// Switch a held session's model and/or thought level before its next
    /// prompt, failing with [`HarnessErrorKind::SelectionUnavailable`] when
    /// the agent refuses or no longer offers the value. A session that
    /// advertises no such select has nothing to switch and succeeds, as the
    /// default does.
    fn apply_model(
        &self,
        _session_id: HarnessSessionId,
        _switch: ModelSwitch,
    ) -> HarnessFuture<'_, ()> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn delete_session(&self, session_id: HarnessSessionId) -> HarnessFuture<'_, ()>;
    fn prompt(
        &self,
        session_id: HarnessSessionId,
        prompt: HarnessPrompt,
    ) -> HarnessFuture<'_, HarnessStopReason>;
    /// Add input to the session's running turn. A failure's
    /// [`HarnessError::delivery`] says whether the input may be sent again.
    fn steer(&self, session_id: HarnessSessionId, prompt: HarnessPrompt) -> HarnessFuture<'_, ()>;
    /// Start stopping the session's running prompt and answer without
    /// waiting for it to settle. Succeeds when no prompt is running.
    fn cancel(&self, session_id: HarnessSessionId) -> HarnessFuture<'_, ()>;
    /// Ask the agent to stop work it is doing on its own in a session with no
    /// prompt in flight, such as a cycle a background task woke. Never
    /// cancels a prompt: that is [`Self::cancel`]'s. Best effort. The default
    /// is a harness that does no work outside a turn.
    fn cancel_out_of_turn(&self, _session_id: &HarnessSessionId) -> HarnessFuture<'_, ()> {
        Box::pin(std::future::ready(Err(HarnessError::unsupported(
            "stopping work outside a turn",
        ))))
    }
    /// Ask the agent to stop a background task it started in the session.
    /// Answers whether it did; an agent without background tasks has none
    /// to stop.
    fn stop_background_task(
        &self,
        _session_id: &HarnessSessionId,
        _async_task_id: &str,
    ) -> HarnessFuture<'_, bool> {
        Box::pin(std::future::ready(Ok(false)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_follows_the_kind_unless_the_harness_says_otherwise() {
        let delivery = |kind| HarnessError::new(kind, "").delivery;
        assert_eq!(delivery(HarnessErrorKind::AdapterDead), Delivery::Uncertain);
        assert_eq!(
            delivery(HarnessErrorKind::AdapterExited),
            Delivery::Uncertain
        );
        assert_eq!(
            delivery(HarnessErrorKind::Unsupported),
            Delivery::Unsupported
        );
        assert_eq!(
            delivery(HarnessErrorKind::SteeringUnsupported),
            Delivery::Unsupported
        );
        // Without the harness's word, an error during the turn is a refusal.
        assert_eq!(
            delivery(HarnessErrorKind::PromptExecution),
            Delivery::Refused
        );
        assert_eq!(
            delivery(HarnessErrorKind::NoActivePrompt),
            Delivery::Refused
        );
        assert_eq!(
            HarnessError::new(HarnessErrorKind::PromptExecution, "")
                .with_terminal_signal(ottam_protocol::ConversationSessionSignal::default())
                .delivery,
            Delivery::Delivered
        );
        assert!(!Delivery::Refused.may_have_reached());
        assert!(!Delivery::Unsupported.may_have_reached());
        assert!(Delivery::Detached.may_have_reached());
    }
}
