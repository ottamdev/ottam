use super::*;
use serde_json::json;

const CALCULATOR: &str = "com.apple.calculator";
const NOTES: &str = "com.apple.Notes";
const TEXTEDIT: &str = "com.apple.TextEdit";
const CHROME: &str = "com.google.Chrome";

/// pid 101 is Calculator, 102 Notes, 103 TextEdit, 104 Chrome; 900 is a
/// process with no app.
struct Fake {
    learned: LearnedIds,
}

impl Fake {
    fn new() -> Self {
        let mut learned = LearnedIds::default();
        learned.learn(
            "get_window_state",
            &Map::new(),
            &json!({"pid": 101, "window_id": 7001, "snapshot_id": "s0000002a", "capture_id": "c1"}),
        );
        learned.learn(
            "get_window_state",
            &Map::new(),
            &json!({"pid": 102, "window_id": 7002, "snapshot_id": "s0000002b"}),
        );
        learned.learn("get_desktop_state", &Map::new(), &json!({"capture_id": "d1"}));
        learned.learn(
            "get_browser_state",
            json!({"pid": 104, "window_id": 7004}).as_object().unwrap(),
            &json!({"target_id": "bt-1", "tabs": []}),
        );
        Self { learned }
    }
}

fn app(bundle_id: &str, name: &str) -> App {
    App {
        bundle_id: bundle_id.into(),
        name: name.into(),
    }
}

fn listed(name: &str, bundle_id: &str, path: &str) -> ListedApp {
    ListedApp {
        name: name.into(),
        bundle_id: Some(bundle_id.into()),
        launch_path: Some(path.into()),
    }
}

impl Lookup for Fake {
    fn app_for_pid(&self, pid: i64) -> Option<App> {
        match pid {
            101 => Some(app(CALCULATOR, "Calculator")),
            102 => Some(app(NOTES, "Notes")),
            103 => Some(app(TEXTEDIT, "TextEdit")),
            104 => Some(app(CHROME, "Google Chrome")),
            _ => None,
        }
    }

    fn learned(&self, id: &LearnedId) -> Option<Origin> {
        self.learned.get(id)
    }

    fn pids_for_app_name<'a>(&'a self, app: &'a str) -> BoxFuture<'a, Result<Vec<i64>, String>> {
        let running = [(101, "Calculator", CALCULATOR), (102, "Notes", NOTES), (103, "TextEdit", TEXTEDIT), (104, "Google Chrome", CHROME), (900, "Quartz Sync", "")];
        let wanted = app.to_lowercase();
        let pids = running
            .iter()
            .filter(|(_, name, id)| name.to_lowercase().contains(&wanted) || id.eq_ignore_ascii_case(app))
            .map(|(pid, ..)| *pid)
            .collect();
        Box::pin(async move { Ok(pids) })
    }

    fn listed_apps(&self) -> BoxFuture<'_, Result<Vec<ListedApp>, String>> {
        Box::pin(async {
            Ok(vec![
                listed("Calculator", CALCULATOR, "/System/Applications/Calculator.app"),
                listed("Calendar", "com.apple.iCal", "/System/Applications/Calendar.app"),
                listed("Notes", NOTES, "/System/Applications/Notes.app"),
                listed("TextEdit", TEXTEDIT, "/System/Applications/TextEdit.app"),
                listed("Google Chrome", CHROME, "/Applications/Google Chrome.app"),
                listed("Chess", "com.apple.Chess", "/System/Applications/Chess.app"),
                listed("Contacts", "com.apple.AddressBook", "/System/Applications/Contacts.app"),
            ])
        })
    }
}

#[derive(Debug)]
enum Want {
    Untargeted,
    Apps(&'static [&'static str]),
    Desktop,
    AppsAndDesktop(&'static [&'static str]),
    Unresolved,
}

async fn check(cases: &[(&str, Value, Want)]) {
    let fake = Fake::new();
    for (tool, args, want) in cases {
        let got = resolve(tool, args.as_object().unwrap(), &fake).await;
        let same = |targets: &Targets, apps: &[&str]| {
            let mut apps = apps.to_vec();
            apps.sort_unstable();
            targets.apps.keys().map(String::as_str).eq(apps)
        };
        let ok = match (&got, want) {
            (Resolution::Untargeted, Want::Untargeted) => true,
            (Resolution::Unresolved(_), Want::Unresolved) => true,
            (Resolution::Targets(targets), Want::Apps(apps)) => !targets.desktop && same(targets, apps),
            (Resolution::Targets(targets), Want::Desktop) => targets.desktop && targets.apps.is_empty(),
            (Resolution::Targets(targets), Want::AppsAndDesktop(apps)) => {
                targets.desktop && same(targets, apps)
            }
            _ => false,
        };
        assert!(ok, "{tool} {args}: wanted {want:?}, got {got:?}");
    }
}

#[tokio::test]
async fn tools_that_never_ask_are_untargeted() {
    check(&[
        ("list_apps", json!({}), Want::Untargeted),
        ("list_windows", json!({"app": "Calculator"}), Want::Untargeted),
        ("get_screen_size", json!({}), Want::Untargeted),
        ("get_cursor_position", json!({}), Want::Untargeted),
        ("move_cursor", json!({"x": 1, "y": 2, "target": {"kind": "window", "pid": 101, "window_id": 7001}}), Want::Untargeted),
        ("set_agent_cursor_enabled", json!({"session": "s", "enabled": true}), Want::Untargeted),
        ("get_guide", json!({"topic": "batching"}), Want::Untargeted),
    ])
    .await;
}

#[tokio::test]
async fn direct_calls_resolve_their_pid_or_learned_ids() {
    check(&[
        ("get_window_state", json!({"pid": 101, "window_id": 7001}), Want::Apps(&[CALCULATOR])),
        ("click", json!({"pid": 101, "window_id": 7001, "x": 10, "y": 20}), Want::Apps(&[CALCULATOR])),
        ("click", json!({"target": {"kind": "window", "pid": 102, "window_id": 7002}, "x": 1, "y": 1}), Want::Apps(&[NOTES])),
        // The token alone: its snapshot came from Calculator.
        ("click", json!({"element_token": "s0000002a:11"}), Want::Apps(&[CALCULATOR])),
        // An explicit pid wins; the driver refuses another app's token.
        ("click", json!({"pid": 102, "element_token": "s0000002a:11"}), Want::Apps(&[NOTES])),
        ("type_text", json!({"element_token": "s0000002b:3", "text": "hi"}), Want::Apps(&[NOTES])),
        ("zoom", json!({"window_id": 7001, "x1": 0, "y1": 0, "x2": 9, "y2": 9}), Want::Apps(&[CALCULATOR])),
        ("set_value", json!({"pid": 103, "element_token": "4", "value": "x"}), Want::Apps(&[TEXTEDIT])),
        ("kill_app", json!({"pid": 102}), Want::Apps(&[NOTES])),
        ("verify_state", json!({"pid": 101, "window_id": 7001, "expect": []}), Want::Apps(&[CALCULATOR])),
    ])
    .await;
}

#[tokio::test]
async fn calls_core_cannot_attribute_are_unresolved() {
    check(&[
        // Never read: core can't tell whose snapshot it is.
        ("click", json!({"element_token": "s000000ff:1"}), Want::Unresolved),
        // A bare row needs its pid.
        ("click", json!({"element_token": "11"}), Want::Unresolved),
        ("click", json!({"x": 10, "y": 20}), Want::Unresolved),
        ("press_key", json!({"key": "return"}), Want::Unresolved),
        ("zoom", json!({"window_id": 9999, "x1": 0, "y1": 0, "x2": 9, "y2": 9}), Want::Unresolved),
        // A process that isn't an app.
        ("click", json!({"pid": 900, "x": 1, "y": 1}), Want::Unresolved),
        ("browser_prepare", json!({"allow_launch": true}), Want::Unresolved),
        ("browser_click", json!({"target_id": "bt-unknown", "tab_id": "t", "ref": "r"}), Want::Unresolved),
        ("parse_visual_regions", json!({"capture_id": "unknown"}), Want::Unresolved),
    ])
    .await;
}

#[tokio::test]
async fn the_desktop_is_a_target_of_its_own() {
    check(&[
        ("click", json!({"scope": "desktop", "x": 10, "y": 20}), Want::Desktop),
        ("press_key", json!({"target": {"kind": "desktop", "display_id": "primary"}, "key": "a"}), Want::Desktop),
        ("get_desktop_state", json!({}), Want::Desktop),
        ("clipboard_read", json!({"include_text": true}), Want::Desktop),
        ("clipboard_write", json!({"text": "x"}), Want::Desktop),
        ("parse_visual_regions", json!({"capture_id": "d1"}), Want::Desktop),
        ("parse_visual_regions", json!({"capture_id": "c1"}), Want::Apps(&[CALCULATOR])),
    ])
    .await;
}

#[tokio::test]
async fn browser_tools_follow_their_bound_browser() {
    check(&[
        ("get_browser_state", json!({"pid": 104, "window_id": 7004}), Want::Apps(&[CHROME])),
        ("get_browser_state", json!({"session": "s", "target_id": "bt-1", "tab_id": "t"}), Want::Apps(&[CHROME])),
        ("browser_navigate", json!({"target_id": "bt-1", "tab_id": "t", "url": "https://example.com"}), Want::Apps(&[CHROME])),
        ("browser_prepare", json!({"pid": 104}), Want::Apps(&[CHROME])),
        ("page", json!({"pid": 104, "window_id": 7004, "action": "get_text"}), Want::Apps(&[CHROME])),
    ])
    .await;
}

#[tokio::test]
async fn launch_app_names_resolve_like_the_driver() {
    check(&[
        ("launch_app", json!({"bundle_id": CALCULATOR}), Want::Apps(&[CALCULATOR])),
        // macOS matches a bundle id in any case; rules keep the app's spelling.
        ("launch_app", json!({"bundle_id": "COM.APPLE.CALCULATOR"}), Want::Apps(&[CALCULATOR])),
        ("launch_app", json!({"name": "Notes"}), Want::Apps(&[NOTES])),
        // A prefix, as the driver's ranked search allows.
        ("launch_app", json!({"name": "calcu"}), Want::Apps(&[CALCULATOR])),
        ("launch_app", json!({"name": "com.apple.TextEdit"}), Want::Apps(&[TEXTEDIT])),
        // Calculator, Calendar, Chess and Contacts: too vague to ask about.
        ("launch_app", json!({"name": "C"}), Want::Unresolved),
        ("launch_app", json!({"name": "Nonexistent"}), Want::Unresolved),
        ("launch_app", json!({}), Want::Unresolved),
    ])
    .await;
}

#[tokio::test]
async fn run_steps_names_every_app_its_steps_can_reach() {
    check(&[
        // The driver's own example: a step names its app by name.
        (
            "run_steps",
            json!({"steps": [
                {"set_value": {"app": "Calculator", "role": "textfield", "name": "Email", "value": "a"}},
                {"click": {"role": "button", "name": "Submit"}, "expect": [{"role": "button", "name": "Confirm"}]},
            ], "observe": {}}),
            Want::Apps(&[CALCULATOR]),
        ),
        // A default pid, a {tool, args} step on a token, and a check on another app.
        (
            "run_steps",
            json!({"pid": 101, "window_id": 7001, "steps": [
                {"tool": "click", "args": {"element_token": "s0000002b:4"}},
                {"tool": "press_key", "key": "return", "expect": [{"app": "TextEdit", "text": "done"}]},
            ]}),
            Want::Apps(&[CALCULATOR, NOTES, TEXTEDIT]),
        ),
        ("run_steps", json!({"app": "com.apple.Notes", "steps": [{"click": {"role": "button", "name": "New"}}]}), Want::Apps(&[NOTES])),
        ("run_steps", json!({"steps": [{"click": {"scope": "desktop", "x": 1, "y": 1}}, {"click": {"pid": 101, "x": 2, "y": 2}}]}), Want::AppsAndDesktop(&[CALCULATOR])),
        // A substring reaches every running app it's in: each one is asked about.
        ("run_steps", json!({"app": "e", "steps": [{"click": {"role": "button", "name": "OK"}}]}), Want::Apps(&[NOTES, TEXTEDIT, CHROME])),
        // Nothing to attribute, a title alone, an unknown name.
        ("run_steps", json!({"steps": [{"click": {"role": "button", "name": "OK"}}]}), Want::Unresolved),
        ("run_steps", json!({"steps": [{"click": {"window": "Untitled", "role": "button", "name": "OK"}}]}), Want::Unresolved),
        ("run_steps", json!({"app": "Xcode", "steps": [{"click": {"role": "button", "name": "OK"}}]}), Want::Unresolved),
        // A match with no app behind it refuses the call, not just itself.
        ("run_steps", json!({"app": "Quartz", "steps": [{"click": {"role": "button", "name": "OK"}}]}), Want::Unresolved),
        ("run_steps", json!({"steps": [{"click": {"element_token": "s000000ff:1"}}]}), Want::Unresolved),
        ("run_steps", json!({}), Want::Unresolved),
        // The end-of-batch read names its own window.
        (
            "run_steps",
            json!({"pid": 101, "steps": [{"click": {"x": 1, "y": 1}}], "observe": {"pid": 102, "window_id": 5}}),
            Want::Apps(&[CALCULATOR, NOTES]),
        ),
    ])
    .await;
}

#[tokio::test]
async fn scripts_admin_tools_and_unknown_tools_are_refused() {
    check(&[
        ("run_script", json!({"script": "return 1"}), Want::Unresolved),
        ("set_config", json!({"fast_path": true}), Want::Unresolved),
        ("start_recording", json!({"output_dir": "/tmp/x"}), Want::Unresolved),
        ("replay_trajectory", json!({"dir": "/tmp/x"}), Want::Unresolved),
        ("install_extension", json!({"name": "perception"}), Want::Unresolved),
        ("check_for_update", json!({}), Want::Unresolved),
        ("some_future_tool", json!({"pid": 101}), Want::Unresolved),
    ])
    .await;
}

#[test]
fn a_helper_belongs_to_its_app_and_a_bundled_app_to_itself() {
    let cases = [
        (
            "/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app/Contents/MacOS/Simulator",
            Some("/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app"),
        ),
        ("/System/Applications/Calculator.app/Contents/MacOS/Calculator", Some("/System/Applications/Calculator.app")),
        (
            "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/1/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)",
            Some("/Applications/Google Chrome.app"),
        ),
        ("/Applications/Ottam.app/Contents/MacOS/cua-driver", Some("/Applications/Ottam.app")),
        ("/bin/zsh", None),
    ];
    for (path, want) in cases {
        assert_eq!(owning_app(Path::new(path)), want.map(Path::new), "{path}");
    }
}

#[test]
fn learned_ids_come_from_results_and_are_bounded() {
    let mut learned = LearnedIds::default();
    learned.learn(
        "run_steps",
        &Map::new(),
        &json!({"ok": true, "steps": [{"status": "ok", "target": {"window": {"pid": 103, "window_id": 7003, "app": "TextEdit"}}}],
                "observation": {"ok": true, "state": {"pid": 103, "window_id": 7003, "snapshot_id": "s00000030"}}}),
    );
    assert_eq!(learned.get(&LearnedId::Window(7003)), Some(Origin::Pid(103)));
    assert_eq!(learned.get(&LearnedId::Snapshot("s00000030".into())), Some(Origin::Pid(103)));
    // A result with no pid teaches nothing.
    learned.learn("get_window_state", &Map::new(), &json!({"snapshot_id": "s00000031"}));
    assert_eq!(learned.get(&LearnedId::Snapshot("s00000031".into())), None);

    for n in 0..MAX_LEARNED as u64 + 10 {
        learned.insert(LearnedId::Window(100_000 + n), Origin::Pid(1));
    }
    assert_eq!(learned.owners.len(), MAX_LEARNED);
    assert_eq!(learned.get(&LearnedId::Window(7003)), None);
    learned.clear();
    assert_eq!(learned.get(&LearnedId::Window(100_000 + MAX_LEARNED as u64)), None);
}

#[test]
fn a_result_from_a_replaced_driver_teaches_nothing() {
    let mut learned = LearnedIds::default();
    let sent = learned.generation();
    learned.clear();
    let state = json!({"pid": 101, "window_id": 7001, "snapshot_id": "s0000002a"});
    learned.learn_from(sent, "get_window_state", &Map::new(), &state);
    assert_eq!(learned.get(&LearnedId::Snapshot("s0000002a".into())), None);
    learned.learn_from(learned.generation(), "get_window_state", &Map::new(), &state);
    assert_eq!(learned.get(&LearnedId::Snapshot("s0000002a".into())), Some(Origin::Pid(101)));
}

#[cfg(target_os = "macos")]
#[test]
fn a_real_app_path_reads_its_bundle_id() {
    let app = app_at_path(Path::new("/System/Applications/Calculator.app")).unwrap();
    assert_eq!(app.bundle_id, CALCULATOR);
    // This test binary is no app.
    assert_eq!(app_for_pid(i64::from(std::process::id())), None);
}
