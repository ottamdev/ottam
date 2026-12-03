//! Core persists the computer-use switch; the app reports the daemon it owns.
//! An attached client's report is refused in `attach_socket.rs`.

use crate::support::{assert_error_response, assert_success_response, CoreProcess};
use serde_json::json;
use tempfile::TempDir;

/// A spawned core has no app, so it never offers the route.
#[test]
fn a_core_without_an_app_reports_the_route_unavailable() {
    let mut core = CoreProcess::new();
    core.initialize();
    let state = core.send(json!({"id": 2, "method": "computerUse.get", "params": {}}));
    assert_success_response(&state, &json!(2));
    assert_eq!(
        state["result"],
        json!({
            "revision": 0,
            "enabled": false,
            "showAgentCursor": true,
            "daemon": "off",
            "grants": {"accessibility": "unknown", "screenRecording": "unknown"},
            "routeAvailable": false,
            "appRules": []
        })
    );
    let on = core.send(json!({"id": 3, "method": "computerUse.set", "params": {"enabled": true}}));
    assert_success_response(&on, &json!(3));
    assert_eq!(on["result"]["daemon"], "unavailable");
    assert_eq!(on["result"]["routeAvailable"], false);
    core.shutdown();
}

#[test]
fn the_switch_survives_a_restart_and_each_change_is_broadcast() {
    let home = TempDir::new().expect("OTTAM_HOME");
    {
        let mut core = CoreProcess::new_in_home(home.path());
        core.initialize();
        let (set, skipped) = core.send_for_id(
            json!({
                "id": 2,
                "method": "computerUse.set",
                "params": {"enabled": true, "showAgentCursor": false}
            }),
            json!(2),
        );
        assert_success_response(&set, &json!(2));
        let changed = skipped
            .iter()
            .find(|frame| frame["method"] == "computerUse.stateChanged")
            .expect("computerUse.stateChanged");
        assert_eq!(changed["params"]["revision"], 1);
        assert_eq!(changed["params"]["enabled"], true);
        let (_, skipped) = core.send_for_id(
            json!({
                "id": 3,
                "method": "computerUse.daemonChanged",
                "params": {
                    "socket": "/tmp/ottam-test/computer-use.sock",
                    "driverVersion": "0.70.7",
                    "grants": {"accessibility": "granted", "screenRecording": "notGranted"}
                }
            }),
            json!(3),
        );
        let ready = skipped
            .iter()
            .find(|frame| frame["method"] == "computerUse.stateChanged")
            .expect("computerUse.stateChanged");
        assert_eq!(ready["params"]["daemon"], "ready");
        assert_eq!(ready["params"]["routeAvailable"], true);
        assert_eq!(ready["params"]["grants"]["screenRecording"], "notGranted");
        core.shutdown();
    }
    let mut restarted = CoreProcess::new_in_home(home.path());
    restarted.initialize();
    let state = restarted.send(json!({"id": 2, "method": "computerUse.get", "params": {}}));
    assert_eq!(state["result"]["enabled"], true);
    assert_eq!(state["result"]["showAgentCursor"], false);
    assert_eq!(state["result"]["routeAvailable"], false);
    restarted.shutdown();
}

#[test]
fn the_app_reports_and_clears_its_daemon() {
    let mut core = CoreProcess::new();
    core.initialize();
    let set = core.send(json!({
        "id": 2,
        "method": "computerUse.daemonChanged",
        "params": {"socket": "/tmp/ottam-test/computer-use.sock"}
    }));
    assert_success_response(&set, &json!(2));
    let cleared = core.send(json!({
        "id": 3,
        "method": "computerUse.daemonChanged",
        "params": {"socket": null}
    }));
    assert_success_response(&cleared, &json!(3));
    core.shutdown();
}

#[test]
fn malformed_reports_are_invalid_params() {
    let mut core = CoreProcess::new();
    core.initialize();
    let unknown = core.send(json!({
        "id": 2,
        "method": "computerUse.daemonChanged",
        "params": {"socket": "/tmp/cu.sock", "pid": 4}
    }));
    assert_error_response(&unknown, &json!(2), -32602, "invalid params");
    let relative = core.send(json!({
        "id": 3,
        "method": "computerUse.daemonChanged",
        "params": {"socket": "computer-use.sock"}
    }));
    assert_error_response(&relative, &json!(3), -32602, "absolute path");
    core.shutdown();
}
