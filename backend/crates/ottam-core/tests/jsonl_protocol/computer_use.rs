//! The app reports the computer-use daemon it owns; core keeps the socket.
//! An attached client's report is refused in `attach_socket.rs`.

use crate::support::{assert_error_response, assert_success_response, CoreProcess};
use serde_json::json;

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
