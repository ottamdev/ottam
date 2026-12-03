//! Which app a `computer` tool call acts on, decided from its arguments
//! before core relays it (`docs/architecture/backend/mcp.md` § Computer Use).
//!
//! Tools are classed by name. A tool core doesn't know, or an action that
//! names nothing core can attribute, is unresolved, never untargeted, so a
//! driver update can't add a call that skips consent.

use futures::future::BoxFuture;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

/// What a call acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Resolution {
    /// Reads nothing of an app's content and drives nothing: never asks.
    Untargeted,
    Targets(Targets),
    /// Core can't tell, or never relays the tool; the reason is for the agent.
    Unresolved(String),
}

/// The apps and the desktop a call acts on; never empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Targets {
    /// Bundle id to display name.
    pub(crate) apps: BTreeMap<String, String>,
    /// The whole screen, the frontmost app, or the clipboard.
    pub(crate) desktop: bool,
}

/// A Mac app, by bundle id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct App {
    pub(crate) bundle_id: String,
    pub(crate) name: String,
}

/// An app the driver lists as installed or running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedApp {
    pub(crate) name: String,
    pub(crate) bundle_id: Option<String>,
    pub(crate) launch_path: Option<String>,
}

/// An id the driver minted in an earlier result, which a later call may
/// name instead of a pid.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum LearnedId {
    Snapshot(String),
    Window(u64),
    Capture(String),
    BrowserTarget(String),
}

/// What a learned id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Pid(i64),
    Desktop,
}

/// What resolution needs beyond the call itself.
pub(crate) trait Lookup: Sync {
    /// The app a process belongs to.
    fn app_for_pid(&self, pid: i64) -> Option<App>;
    fn learned(&self, id: &LearnedId) -> Option<Origin>;
    /// The pids of windows whose app the driver's own `app` filter matches:
    /// a name containing `app` (any case) or that exact bundle id.
    fn pids_for_app_name<'a>(&'a self, app: &'a str) -> BoxFuture<'a, Result<Vec<i64>, String>>;
    /// Every app the driver lists, installed or running.
    fn listed_apps(&self) -> BoxFuture<'_, Result<Vec<ListedApp>, String>>;
}

/// Above this many apps, a name is too vague to ask about.
const MAX_NAMED_APPS: usize = 3;

/// A target as a call names it, before lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    Pid(i64),
    Desktop,
    Learned(LearnedId),
    /// `run_steps`' `app`: a running app's name or bundle id.
    RunningApp(String),
    /// `launch_app`'s `bundle_id`.
    BundleId(String),
    /// `launch_app`'s `name`: an installed app's name, bundle id or path.
    LaunchName(String),
}

pub(crate) async fn resolve(tool: &str, args: &Map<String, Value>, lookup: &impl Lookup) -> Resolution {
    let named = match name_targets(tool, args) {
        Ok(None) => return Resolution::Untargeted,
        Ok(Some(named)) => named,
        Err(reason) => return Resolution::Unresolved(reason),
    };
    let mut targets = Targets::default();
    for target in named {
        if let Err(reason) = add(&mut targets, target, lookup).await {
            return Resolution::Unresolved(reason);
        }
    }
    Resolution::Targets(targets)
}

async fn add(targets: &mut Targets, named: Named, lookup: &impl Lookup) -> Result<(), String> {
    let add_pid = |targets: &mut Targets, pid: i64| -> Result<(), String> {
        let app = lookup
            .app_for_pid(pid)
            .ok_or_else(|| format!("Ottam can't tell which Mac app pid {pid} belongs to."))?;
        targets.apps.insert(app.bundle_id, app.name);
        Ok(())
    };
    match named {
        Named::Pid(pid) => add_pid(targets, pid)?,
        Named::Desktop => targets.desktop = true,
        Named::Learned(id) => match lookup.learned(&id) {
            Some(Origin::Pid(pid)) => add_pid(targets, pid)?,
            Some(Origin::Desktop) => targets.desktop = true,
            None => return Err(unknown_id(&id)),
        },
        Named::RunningApp(app) => {
            let mut found = BTreeMap::new();
            // A match Ottam can't attribute could still be driven, so it
            // refuses the call as an explicit pid would.
            for pid in lookup.pids_for_app_name(&app).await? {
                let owner = lookup.app_for_pid(pid).ok_or_else(|| {
                    format!("\"{app}\" matches pid {pid}, and Ottam can't tell which Mac app it belongs to. Pass the app's pid.")
                })?;
                found.insert(owner.bundle_id, owner.name);
            }
            targets.apps.extend(named_apps(&app, found, "running app")?);
        }
        Named::BundleId(bundle_id) => {
            let (bundle_id, name) = listed_app(lookup, &bundle_id).await;
            targets.apps.insert(bundle_id, name);
        }
        Named::LaunchName(name) => {
            if Path::new(&name).is_absolute() {
                let app = app_at_path(Path::new(&name))
                    .ok_or_else(|| format!("Ottam can't read the app at {name}."))?;
                targets.apps.insert(app.bundle_id, app.name);
            } else {
                let found = lookup
                    .listed_apps()
                    .await?
                    .into_iter()
                    .filter(|listed| launch_name_matches(&name, listed))
                    .filter_map(|listed| Some((listed.bundle_id?, listed.name)))
                    .collect();
                targets.apps.extend(named_apps(&name, found, "installed app")?);
            }
        }
    }
    Ok(())
}

/// Every app a name could reach, refused when none or too many.
fn named_apps(
    name: &str,
    found: BTreeMap<String, String>,
    kind: &str,
) -> Result<BTreeMap<String, String>, String> {
    match found.len() {
        0 => Err(format!("No {kind} matches \"{name}\".")),
        n if n > MAX_NAMED_APPS => {
            let names: Vec<_> = found.values().take(MAX_NAMED_APPS).cloned().collect();
            Err(format!(
                "\"{name}\" matches {n} apps ({}, …). Name the app by its bundle id or pid.",
                names.join(", ")
            ))
        }
        _ => Ok(found),
    }
}

/// The driver launches by exact name, then by name prefix, over every
/// name an installed bundle ships; prefix over the listed name and the
/// bundle's file name covers that.
fn launch_name_matches(name: &str, listed: &ListedApp) -> bool {
    let wanted = name.trim().to_lowercase();
    let starts = |candidate: &str| candidate.to_lowercase().starts_with(&wanted);
    listed
        .bundle_id
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(name.trim()))
        || starts(&listed.name)
        || listed
            .launch_path
            .as_deref()
            .and_then(|path| Path::new(path).file_stem()?.to_str())
            .is_some_and(starts)
}

/// The listed app's own spelling of a bundle id, which macOS matches in any
/// case, and its name for the card.
async fn listed_app(lookup: &impl Lookup, bundle_id: &str) -> (String, String) {
    lookup
        .listed_apps()
        .await
        .ok()
        .and_then(|apps| {
            apps.into_iter().find_map(|app| {
                let id = app.bundle_id?;
                id.eq_ignore_ascii_case(bundle_id).then_some((id, app.name))
            })
        })
        .unwrap_or_else(|| (bundle_id.to_owned(), bundle_id.to_owned()))
}

fn unknown_id(id: &LearnedId) -> String {
    match id {
        LearnedId::Snapshot(snapshot) => format!(
            "Ottam can't tell which app snapshot {snapshot} belongs to. Pass the app's pid with the element_token."
        ),
        LearnedId::Window(window) => format!(
            "Ottam can't tell which app window {window} belongs to. Pass the app's pid with the window_id."
        ),
        LearnedId::Capture(capture) => format!(
            "Ottam can't tell which app capture {capture} came from. Take a new get_window_state."
        ),
        LearnedId::BrowserTarget(target) => format!(
            "Ottam can't tell which browser target {target} belongs to. Bind it again with get_browser_state."
        ),
    }
}

/// The targets a call names, `None` for a tool that never asks.
fn name_targets(tool: &str, args: &Map<String, Value>) -> Result<Option<Vec<Named>>, String> {
    let named = match tool {
        // Lists, the screen's size, the driver's own state and the cursor.
        "list_apps" | "list_windows" | "get_screen_size" | "get_cursor_position"
        | "move_cursor" | "get_agent_cursor_state" | "set_agent_cursor_badge"
        | "set_agent_cursor_enabled" | "set_agent_cursor_motion" | "set_agent_cursor_theme"
        | "get_guide" | "get_config" | "check_permissions" | "health_report"
        | "list_sessions" | "get_session" | "start_session" | "end_session"
        | "get_recording_state" | "stop_recording" | "agent_display" => return Ok(None),

        "click" | "double_click" | "right_click" | "drag" | "scroll" | "press_key" | "hotkey"
        | "type_text" | "set_value" | "get_window_state" | "zoom" | "verify_state"
        | "invoke_menu" | "bring_to_front" | "set_window_frame" | "kill_app" | "page" => {
            window_target(args)?
        }
        "get_browser_state" => match string(args, "target_id") {
            Some(target) if !args.contains_key("pid") => {
                vec![Named::Learned(LearnedId::BrowserTarget(target.to_owned()))]
            }
            _ => window_target(args)?,
        },
        "browser_prepare" => match integer(args, "pid") {
            Some(pid) => vec![Named::Pid(pid)],
            None => return Err(
                "Ottam can't attribute a browser it would launch itself. Pass the browser's pid.".into(),
            ),
        },
        "browser_click" | "browser_dialog" | "browser_download" | "browser_motion_policy"
        | "browser_navigate" | "browser_pointer" | "browser_select" | "browser_set_input_files"
        | "browser_type" => match string(args, "target_id") {
            Some(target) => vec![Named::Learned(LearnedId::BrowserTarget(target.to_owned()))],
            None => return Err(names_nothing(tool)),
        },
        "launch_app" => match (string(args, "bundle_id"), string(args, "name")) {
            (Some(bundle_id), _) => vec![Named::BundleId(bundle_id.to_owned())],
            (None, Some(name)) => vec![Named::LaunchName(name.to_owned())],
            (None, None) => return Err(names_nothing(tool)),
        },
        "run_steps" => run_steps(args)?,
        "get_desktop_state" | "clipboard_read" | "clipboard_write" => vec![Named::Desktop],
        "parse_visual_regions" => match string(args, "capture_id") {
            Some(capture) => vec![Named::Learned(LearnedId::Capture(capture.to_owned()))],
            None => return Err(names_nothing(tool)),
        },
        "run_script" => {
            return Err("Ottam doesn't run run_script: it can't check a script's calls against \
                        the apps you allowed. Use run_steps or one call per action."
                .into())
        }
        "set_config" | "start_recording" | "replay_trajectory" | "install_extension"
        | "install_ffmpeg" | "check_for_update" | "get_accessibility_tree" => {
            return Err(format!("Ottam doesn't run the driver's {tool} tool."))
        }
        _ => return Err(format!("Ottam doesn't know which app {tool} acts on, so it doesn't run it.")),
    };
    Ok(Some(named))
}

fn names_nothing(tool: &str) -> String {
    format!("Ottam can't tell which app this {tool} call acts on. Pass the app's pid.")
}

/// A direct action's target. An explicit pid wins: the driver refuses a
/// token or window from another app rather than following it.
fn window_target(args: &Map<String, Value>) -> Result<Vec<Named>, String> {
    match target_fields(args)? {
        Some(target) => Ok(vec![target]),
        None => Err("Ottam can't tell which app this call acts on. Pass the app's pid.".into()),
    }
}

/// The target a set of action arguments names, if any.
fn target_fields(args: &Map<String, Value>) -> Result<Option<Named>, String> {
    if let Some(target) = args.get("target").and_then(Value::as_object) {
        return match string(target, "kind") {
            Some("desktop") => Ok(Some(Named::Desktop)),
            Some("window") => match integer(target, "pid") {
                Some(pid) => Ok(Some(Named::Pid(pid))),
                None => Err("A window target needs its pid.".into()),
            },
            _ => Err("Ottam can't tell which app this target names.".into()),
        };
    }
    if string(args, "scope") == Some("desktop") {
        return Ok(Some(Named::Desktop));
    }
    if let Some(pid) = integer(args, "pid") {
        return Ok(Some(Named::Pid(pid)));
    }
    if let Some(token) = string(args, "element_token") {
        return match token.split_once(':') {
            Some((snapshot, _)) if snapshot.starts_with('s') => {
                Ok(Some(Named::Learned(LearnedId::Snapshot(snapshot.to_owned()))))
            }
            _ => Err(format!("Ottam can't tell which app element_token {token} belongs to. Pass the app's pid.")),
        };
    }
    if let Some(window) = args.get("window_id").and_then(Value::as_u64) {
        return Ok(Some(Named::Learned(LearnedId::Window(window))));
    }
    if let Some(app) = string(args, "app") {
        return Ok(Some(Named::RunningApp(app.to_owned())));
    }
    if args.get("window").is_some() {
        return Err("A window title alone could match any app. Name the app too.".into());
    }
    Ok(None)
}

/// Every app a batch can reach: its default window and each step's, and
/// the checks', which may name their own. A step that names none inherits
/// one of these, or reaches its tool with no pid and is refused there.
fn run_steps(args: &Map<String, Value>) -> Result<Vec<Named>, String> {
    let mut named: Vec<Named> = target_fields(args)?.into_iter().collect();
    let steps = args
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("run_steps needs its steps.")?;
    for step in steps {
        let step = step.as_object().ok_or("Each step is an object.")?;
        for fields in step_argument_sets(step) {
            named.extend(target_fields(fields)?);
        }
    }
    // The end-of-batch read may name a window of its own.
    if let Some(observe) = args.get("observe").and_then(Value::as_object) {
        named.extend(target_fields(observe)?);
    }
    if named.is_empty() {
        return Err("Ottam can't tell which app these steps act on. Pass the app's pid or name.".into());
    }
    named.dedup();
    Ok(named)
}

/// The argument objects of a step in each of its shapes: `{tool, args}`,
/// `{tool, <fields beside tool>}` and `{<tool>: args}`, plus its checks.
fn step_argument_sets(step: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    let mut sets = vec![step];
    for (key, value) in step {
        match (key.as_str(), value) {
            ("wait_for" | "expect", Value::Array(checks)) => {
                sets.extend(checks.iter().filter_map(Value::as_object))
            }
            (_, Value::Object(object)) => sets.push(object),
            _ => {}
        }
    }
    sets
}

fn string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn integer(args: &Map<String, Value>, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

/// Ids the driver minted, remembered from results so a later call that
/// names one is attributed. Snapshot, capture and browser ids restart with
/// the driver's runtime, so the owner clears this on every new connection.
#[derive(Default)]
pub(crate) struct LearnedIds {
    owners: HashMap<LearnedId, Origin>,
    order: VecDeque<LearnedId>,
    /// Moves on every clear, so a call can tell its driver changed.
    generation: u64,
}

/// Enough for every snapshot a busy turn keeps live.
const MAX_LEARNED: usize = 4096;

impl LearnedIds {
    pub(crate) fn get(&self, id: &LearnedId) -> Option<Origin> {
        self.owners.get(id).copied()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn clear(&mut self) {
        self.owners.clear();
        self.order.clear();
        self.generation += 1;
    }

    fn insert(&mut self, id: LearnedId, origin: Origin) {
        if self.owners.insert(id.clone(), origin).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > MAX_LEARNED {
            if let Some(oldest) = self.order.pop_front() {
                self.owners.remove(&oldest);
            }
        }
    }

    /// Remember the ids in a result from the driver of `generation`, and
    /// none once a new driver could reuse them for other apps.
    pub(crate) fn learn_from(
        &mut self,
        generation: u64,
        tool: &str,
        args: &Map<String, Value>,
        structured: &Value,
    ) {
        if generation == self.generation {
            self.learn(tool, args, structured);
        }
    }

    /// Remember the ids in a successful result.
    pub(crate) fn learn(&mut self, tool: &str, args: &Map<String, Value>, structured: &Value) {
        match tool {
            "get_window_state" => self.learn_window_state(structured),
            "run_steps" => {
                if let Some(state) = structured.pointer("/observation/state") {
                    self.learn_window_state(state);
                }
                for step in structured
                    .get("steps")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(window) = step.pointer("/target/window") {
                        self.learn_window(window);
                    }
                }
            }
            "get_desktop_state" => {
                if let Some(capture) = structured.get("capture_id").and_then(Value::as_str) {
                    self.insert(LearnedId::Capture(capture.to_owned()), Origin::Desktop);
                }
            }
            "get_browser_state" => {
                let target = structured.get("target_id").and_then(Value::as_str);
                if let (Some(target), Some(pid)) = (target, integer(args, "pid")) {
                    self.insert(LearnedId::BrowserTarget(target.to_owned()), Origin::Pid(pid));
                }
            }
            _ => {}
        }
    }

    fn learn_window_state(&mut self, state: &Value) {
        let Some(pid) = state.get("pid").and_then(Value::as_i64) else {
            return;
        };
        self.learn_window(state);
        for (key, id) in [
            ("snapshot_id", LearnedId::Snapshot as fn(String) -> LearnedId),
            ("capture_id", LearnedId::Capture),
        ] {
            if let Some(value) = state.get(key).and_then(Value::as_str) {
                self.insert(id(value.to_owned()), Origin::Pid(pid));
            }
        }
    }

    fn learn_window(&mut self, window: &Value) {
        if let (Some(pid), Some(window)) = (
            window.get("pid").and_then(Value::as_i64),
            window.get("window_id").and_then(Value::as_u64),
        ) {
            self.insert(LearnedId::Window(window), Origin::Pid(pid));
        }
    }
}

/// The app a path belongs to: a helper app nested in another app's bundle
/// belongs to that app, as anything inside Ottam's does, but an app an
/// `Applications` folder ships (Xcode's Simulator) is an app of its own.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn owning_app(path: &Path) -> Option<&Path> {
    let mut apps = path.ancestors().filter(|ancestor| {
        ancestor
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
    });
    let mut owner = apps.next()?;
    for outer in apps {
        if owner.parent().and_then(Path::file_name) == Some("Applications".as_ref()) {
            break;
        }
        owner = outer;
    }
    Some(owner)
}

/// The app a running process belongs to.
#[cfg(target_os = "macos")]
pub(crate) fn app_for_pid(pid: i64) -> Option<App> {
    use std::os::unix::ffi::OsStrExt;
    let pid = libc::c_int::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the size passed.
    let length = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    let executable = Path::new(std::ffi::OsStr::from_bytes(&buffer[..length]));
    app_at_path(owning_app(executable)?)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn app_for_pid(_pid: i64) -> Option<App> {
    None
}

/// The bundle id and name of the `.app` at `path`.
#[cfg(target_os = "macos")]
fn app_at_path(path: &Path) -> Option<App> {
    use core_foundation::bundle::CFBundle;
    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;
    let bundle = CFBundle::new(CFURL::from_path(path, true)?)?;
    let info = bundle.info_dictionary();
    let value = |key: &'static str| {
        info.find(CFString::from_static_string(key))
            .and_then(|value| value.downcast::<CFString>())
            .map(|value| value.to_string())
            .filter(|value| !value.is_empty())
    };
    let bundle_id = value("CFBundleIdentifier")?;
    let name = value("CFBundleDisplayName")
        .or_else(|| value("CFBundleName"))
        .or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| bundle_id.clone());
    Some(App { bundle_id, name })
}

#[cfg(not(target_os = "macos"))]
fn app_at_path(_path: &Path) -> Option<App> {
    None
}

#[cfg(test)]
mod tests;
