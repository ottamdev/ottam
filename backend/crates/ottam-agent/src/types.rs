use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentId(pub String);

impl AgentId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// What a sign-in grants, so the UI can word it without knowing the vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind {
    /// A vendor subscription reached through a browser login.
    Subscription,
    /// A provider API key.
    ApiKey,
    /// One login that can hold several providers at once; core cannot tell
    /// which, so the label names none. Model IDs read `provider/model`.
    MultiProvider {
        /// Providers the agent lists with no setup at all (omp's on-device
        /// `apple`), which say nothing about what the user configured.
        keyless_providers: &'static [&'static str],
    },
}

/// Where an agent keeps its login, which decides what a home isolates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignInScope {
    /// In the home, so each managed profile has its own account.
    #[default]
    Home,
    /// In this Mac's Keychain, outside any home: every profile and the
    /// user's own CLI share one login (agy keeps its Google token there
    /// whatever `--gemini-dir` says). Core never signs it out, and a sign-in
    /// runs only once no working login exists, since it replaces the one the
    /// CLI uses.
    Mac,
}

/// Everything a client needs to show an agent, owned by its definition so a
/// new agent renders without per-id switches anywhere downstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPresentation {
    /// What the UI calls the agent ("Claude Code").
    pub product_name: &'static str,
    pub vendor_name: &'static str,
    /// The vendor CLI's own config dir, for the "pull in your old setup" hint.
    pub vendor_home: Option<&'static str>,
    /// The app's icon catalog key; `None` (or a key the app lacks) renders a
    /// monogram.
    pub brand: Option<&'static str>,
    /// What signing in connects ("ChatGPT account").
    pub account_label: &'static str,
    pub account_kind: AccountKind,
    pub sign_in_scope: SignInScope,
}

/// The pinned coordinate an agent's adapter ships as. Carried explicitly
/// so nothing has to recover `name@version` from launch arguments — the
/// arguments describe *how to run it*, this describes *what it is*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterPackage {
    pub name: String,
    pub version: String,
    pub source: AdapterSource,
}

impl AdapterPackage {
    /// The `name@version` install spec npm and the catalog both speak.
    pub fn spec(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }

    /// The program the adapter installs as: the npm package's last name
    /// segment (`@agentclientprotocol/claude-agent-acp` →
    /// `claude-agent-acp`), or a binary's own command name.
    pub fn program(&self) -> &str {
        match &self.source {
            AdapterSource::Npm => self.name.rsplit('/').next().unwrap_or(&self.name),
            AdapterSource::Binary(binary) => &binary.command,
        }
    }

    pub fn binary(&self) -> Option<&BinaryAdapter> {
        match &self.source {
            AdapterSource::Npm => None,
            AdapterSource::Binary(binary) => Some(binary),
        }
    }
}

/// Where an adapter's files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterSource {
    /// An npm package that npm installs and Node runs.
    Npm,
    /// A vendor-built executable, downloaded per architecture and verified
    /// against a pinned digest. Needs no Node.
    Binary(BinaryAdapter),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryAdapter {
    /// The installed executable's name, which is also how the agent's own
    /// terminal-login answer refers to itself.
    pub command: String,
    pub artifacts: Vec<BinaryArtifact>,
}

impl BinaryAdapter {
    /// The artifact for this machine's architecture.
    pub fn for_host(&self) -> Option<&BinaryArtifact> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.arch == std::env::consts::ARCH)
    }
}

/// One architecture's download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryArtifact {
    /// `std::env::consts::ARCH` (`aarch64`, `x86_64`).
    pub arch: &'static str,
    pub url: String,
    /// Lowercase hex sha256 of the downloaded file.
    pub sha256: String,
    pub archive: BinaryArchive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryArchive {
    /// The download is the executable itself.
    Raw,
    /// A gzipped tarball; `member` is the executable's path inside it.
    Tgz { member: String },
}

/// One environment variable that points a vendor CLI at the home Ottam
/// manages for an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeVariable {
    pub name: &'static str,
    pub target: HomeTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeTarget {
    /// The home directory itself.
    Root,
    /// A directory inside the home, created with it.
    Dir(&'static str),
    /// A file inside the home, which the CLI creates.
    File(&'static str),
}

impl HomeTarget {
    pub fn value(&self, home: &std::path::Path) -> std::path::PathBuf {
        match self {
            HomeTarget::Root => home.to_path_buf(),
            HomeTarget::Dir(path) | HomeTarget::File(path) => home.join(path),
        }
    }
}

impl HomeVariable {
    pub fn value(&self, home: &std::path::Path) -> std::path::PathBuf {
        self.target.value(home)
    }
}

/// A launch flag that points a vendor CLI at a home, for a CLI that takes
/// no variable for it (`agy --gemini-dir`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeArgument {
    pub flag: &'static str,
    pub target: HomeTarget,
    /// Where the CLI looks without the flag, relative to the user's home. An
    /// existing setup there launches without it.
    pub default: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunchSpec {
    pub command: String,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub minimum_node_major: u64,
}

/// When a terminal-delivered login shows its terminal to the user.
///
/// This is knowledge about the vendor's login *program*, not about a method:
/// claude's login prints a browser URL and finishes on its own, while another
/// vendor's may be a full-screen picker that waits for a human — and both
/// advertise themselves as terminal methods, so the method's shape cannot tell
/// them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalLoginReveal {
    /// Show the terminal from the first frame; the login is the interaction.
    Immediate,
    /// Keep the terminal hidden; reveal only when the login looks like it is
    /// waiting on someone to type (it goes silent).
    WhenStuck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinition {
    pub agent_id: AgentId,
    pub instance: Option<super::instances::AgentInstance>,
    pub presentation: AgentPresentation,
    pub terminal_login_reveal: TerminalLoginReveal,
    /// `None` for adapters that are not installed packages (the in-process
    /// test engine); every real engine carries its pin here.
    pub adapter: Option<AdapterPackage>,
    pub launch: AgentLaunchSpec,
    /// How a managed home reaches the CLI. With no variables and no
    /// arguments the CLI has no home override, so it gets no isolated home
    /// and runs against its default.
    pub home_variables: &'static [HomeVariable],
    pub home_arguments: &'static [HomeArgument],
    /// Variables removed from what every launch inherits: the adapter, the
    /// catalog probe, and the terminal sign-in.
    pub launch_unset: &'static [&'static str],
    pub subagent_messages: SubagentMessageTools,
    /// Subagent activity the agent projects onto the parent's session, tagged
    /// per child, with a control call that launched it.
    pub child_sessions: Option<ChildSessionTags>,
    /// A plugin Ottam ships for this agent and loads into every launch,
    /// whatever the home.
    pub client_plugin: Option<ClientPlugin>,
    /// JSON config Ottam passes in every launch, whatever the home.
    pub launch_config: Option<LaunchConfig>,
    /// JSON settings Ottam keeps in a managed home, never in an
    /// existing setup.
    pub home_settings: &'static [HomeSetting],
    /// What core answers when the user skips the agent's form.
    pub form_skip: FormSkip,
    /// What shows the agent is signed in, when it sends no auth status.
    pub sign_in_proof: SignInProof,
    /// Arguments to the agent's own command that its terminal sign-in runs
    /// in place of the one the adapter advertises. `None` runs the advertised
    /// one.
    pub terminal_login_args: Option<&'static [&'static str]>,
    pub mcp_connections: McpConnections,
    /// How the model-catalog probe keeps its session out of the agent's
    /// history. Rests on adapter internals: recheck at every pin bump.
    pub catalog_probe: super::ProbeCleanup,
}

/// What shows an agent without `auth_status` updates is signed in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignInProof {
    /// Opening a session at all.
    #[default]
    Session,
    /// A session that offers a model. oh-my-pi opens sessions with no
    /// provider set up and lists only the models it holds credentials for
    /// (`#buildConfigOptions`).
    ModelSelector,
}

/// How an agent holds the MCP servers its sessions are sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpConnections {
    /// Each session connects with its own entries.
    #[default]
    PerSession,
    /// One connection per server and session directory, shared by every
    /// session there with the headers of the one opened there last, as
    /// OpenCode does.
    PerDirectory,
}

/// How an agent hears that the user skipped its form. ACP's `decline`
/// means "the user saw it and said no"; an agent that treats `decline` as
/// a cancel would end the turn on Skip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FormSkip {
    #[default]
    Decline,
    /// `accept` with no content. OpenCode 2.0.27 cancels its question tool
    /// on `decline`, which ends the step interrupted (`question.ts:97`);
    /// its question fields are optional, so an empty answer continues.
    EmptyAccept,
}

impl AgentDefinition {
    /// Whether the adapter is a prebuilt binary, run directly without Node.
    pub fn runs_binary(&self) -> bool {
        self.adapter
            .as_ref()
            .is_some_and(|package| package.binary().is_some())
    }

    /// Whether the CLI can be pointed at a home Ottam manages.
    pub fn has_home_override(&self) -> bool {
        !self.home_variables.is_empty() || !self.home_arguments.is_empty()
    }
}

/// How an agent tags child-session updates it projects onto the parent's
/// session, and the tool call that launches a child. OpenCode's
/// `_meta["opencode/child-session"] {id, parentID, depth, title}` beside its
/// `subagent` tool, whose `description` is the child's title. Core rewrites
/// them into native subagent sessions (`ottam-acp`'s `child_sessions.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildSessionTags {
    pub meta_key: &'static str,
    pub control_tool: &'static str,
    /// The control call's `rawInput` fields: the thread's name (the child's
    /// title) and the prompt that opens its tab.
    pub name: &'static str,
    pub prompt: &'static str,
    /// The `rawInput` field naming an existing child: the call is the
    /// parent's follow-up to it, not a new child.
    pub target: &'static str,
    /// The notification carrying each child's run status and frames.
    pub updates: &'static str,
}

/// One top-level key of a JSON file inside a managed home, set on every
/// start; the file's other keys are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeSetting {
    /// Relative to the home.
    pub file: &'static str,
    pub key: &'static str,
    pub value: bool,
}

/// JSON an adapter reads from `variable`, merged over the value the setup or
/// core's own environment already gives it, so the user's keys stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchConfig {
    pub variable: &'static str,
    pub json: &'static str,
}

/// Files Ottam writes under `<agents root>/<harness>/plugins/<name>/`,
/// and the variable that loads them: `"{dir}"` (quotes included) in
/// `template` becomes that directory's path as a JSON string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPlugin {
    pub name: &'static str,
    pub files: &'static [(&'static str, &'static str)],
    pub variable: &'static str,
    pub template: &'static str,
    /// For an Ottam profile only, JSON merged over `template`'s value.
    pub profile_config: Option<&'static str>,
    /// For an Ottam profile, the variable that carries the user's own
    /// values of the home variables as a JSON object (`null` when unset), so
    /// the plugin can give them back to the shell commands the agent runs.
    pub shell_environment: Option<&'static str>,
}

/// Tool calls that carry messages between a native subagent and its parent
/// which the adapter forwards only as the call's input. Core shows each
/// message in the subagent's thread; the call itself stays a tool row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubagentMessageTools {
    /// The subagent's final report, as a call from the subagent's session.
    pub handback: Option<SubagentHandbackTool>,
    /// The parent's message to a subagent that is still running.
    pub follow_up: Option<SubagentFollowUpTool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentHandbackTool {
    pub tool: &'static str,
    /// The `rawInput` field holding the report.
    pub message: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentFollowUpTool {
    pub tool: &'static str,
    /// The `rawInput` field naming the subagent by its first run's session id.
    pub target: &'static str,
    /// The `rawInput` field holding the message.
    pub message: &'static str,
}

#[cfg(any(test, feature = "test-support"))]
impl AgentDefinition {
    /// A neutral definition for unit tests; override what a test is about with
    /// struct-update syntax so definition fields change in one place.
    pub fn for_test(agent_id: &str) -> Self {
        Self {
            agent_id: AgentId::new(agent_id),
            instance: None,
            presentation: AgentPresentation {
                product_name: "Test Agent",
                vendor_name: "Test Vendor",
                vendor_home: None,
                brand: None,
                account_label: "Test account",
                account_kind: AccountKind::Subscription,
                sign_in_scope: SignInScope::Home,
            },
            terminal_login_reveal: TerminalLoginReveal::Immediate,
            adapter: None,
            launch: AgentLaunchSpec {
                command: "npx".to_string(),
                arguments: Vec::new(),
                environment: Vec::new(),
                minimum_node_major: 18,
            },
            home_variables: &[],
            home_arguments: &[],
            launch_unset: &[],
            subagent_messages: SubagentMessageTools::default(),
            child_sessions: None,
            client_plugin: None,
            launch_config: None,
            home_settings: &[],
            form_skip: FormSkip::Decline,
            sign_in_proof: SignInProof::Session,
            terminal_login_args: None,
            mcp_connections: McpConnections::PerSession,
            catalog_probe: super::ProbeCleanup::Nothing,
        }
    }
}

#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    PartialOrd,
    Ord,
    Hash,
)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelOption {
    #[serde(rename = "modelID")]
    pub model_id: String,
    pub display_name: String,
    /// The agent's description of the model, as advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The effort level the agent recommends for this model, read from the
    /// option's `_meta` before any session has run on it.
    #[serde(
        rename = "recommendedThoughtLevelID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub recommended_thought_level_id: Option<String>,
}

/// One choice in an agent-advertised session select (mode, thought level).
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    PartialOrd,
    Ord,
    Hash,
)]
#[serde(rename_all = "camelCase")]
pub struct AgentSelectOption {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// For a model option: the effort level the agent recommends for it.
    #[serde(
        rename = "recommendedThoughtLevelID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub recommended_thought_level_id: Option<String>,
}

/// The mode and thought-level selectors an agent advertised on `session/new`,
/// observed as a unit so "advertises none" (empty lists) stays distinguishable
/// from "no session has been created yet" (the whole struct absent).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionSelects {
    #[serde(default)]
    pub modes: Vec<AgentSelectOption>,
    #[serde(
        rename = "defaultModeID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_mode_id: Option<String>,
    #[serde(default)]
    pub thought_levels: Vec<AgentSelectOption>,
    #[serde(
        rename = "defaultThoughtLevelID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_thought_level_id: Option<String>,
}

/// The thought-level select one model brings with it. Agents change both the
/// levels and the current value when the model changes (omp applies each
/// model's own default, OpenCode drops the select for models without
/// variants), so one engine-wide default misdescribes every other model.
/// Observed right after `session/new` or a model switch, before Ottam
/// applies an explicit level: the effort a run gets when it picks none.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelSelects {
    #[serde(default)]
    pub thought_levels: Vec<AgentSelectOption>,
    #[serde(
        rename = "defaultThoughtLevelID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_thought_level_id: Option<String>,
}

/// Per-session configuration requested at `session/new`. All fields optional;
/// `None` leaves that selector on the agent's default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionConfigRequest {
    pub model_id: Option<String>,
    pub mode_id: Option<String>,
    pub thought_level_id: Option<String>,
    /// MCP servers the session reaches through core's proxy, sent on
    /// `session/new` and on the `session/load` that restores it.
    pub mcp_servers: Vec<McpServerEntry>,
    /// `_meta` for `session/new`. Only the model-catalog probe sets it.
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
}

/// A model and/or thought level to switch a held session to before its next
/// prompt. A `None` field is left alone, though a model switch can move the
/// level on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelSwitch {
    pub model_id: Option<String>,
    pub thought_level_id: Option<String>,
    /// The session was just restored. A loaded session can list concrete
    /// model ids rather than the picker aliases a run saves, so a value the
    /// load does not list keeps the restored one instead of failing the run.
    pub restored: bool,
}

/// One Streamable HTTP MCP server an agent session is given: a path on core's
/// loopback proxy and the headers that identify the session to it.
#[derive(Clone, PartialEq, Eq)]
pub struct McpServerEntry {
    pub name: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
}

// Headers carry the session's bearer token, which never reaches a log.
impl std::fmt::Debug for McpServerEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpServerEntry")
            .field("name", &self.name)
            .field("url", &self.url)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeAvailability {
    Ready,
    Missing { component: String },
    Invalid { component: String },
    Unsupported { found: u64, minimum: u64 },
}

/// Which toolchain the adapters will actually run on. Reported alongside
/// availability so the UI can say "using Ottam's Node" rather than leaving
/// the user guessing which of their several Node installs is in play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSource {
    System,
    Managed,
    Override,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRuntimeStatus {
    pub availability: RuntimeAvailability,
    /// None when nothing was resolved and the bare `node`/`npx` names are used.
    pub source: Option<RuntimeSource>,
    pub node_version: Option<String>,
    pub npx_version: Option<String>,
}

impl AgentRuntimeStatus {
    pub fn ready(node_version: impl Into<String>, npx_version: impl Into<String>) -> Self {
        Self {
            availability: RuntimeAvailability::Ready,
            source: None,
            node_version: Some(node_version.into()),
            npx_version: Some(npx_version.into()),
        }
    }

    /// A binary-lane adapter runs without Node: ready, with no toolchain to
    /// report.
    pub fn not_required() -> Self {
        Self {
            availability: RuntimeAvailability::Ready,
            source: None,
            node_version: None,
            npx_version: None,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.availability == RuntimeAvailability::Ready
    }
}
