//! Delegation through its entry points: an agent's `ottam` tools over the
//! real proxy, and the user's JSONL actions. A refused request changes
//! nothing.

use crate::support::{assert_error_data_kind, CoreProcess, FakeAcpRuntime, GitRepoFixture};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn runs(core: &mut CoreProcess, project_id: &str, conversation_id: &str) -> Vec<Value> {
    core.get_conversation(project_id, conversation_id)["latestRunPage"]["runs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Waits until `conversation_id` has at least `count` runs and none is
/// still going, and returns how many it has.
fn settle(core: &mut CoreProcess, project_id: &str, conversation_id: &str, count: usize) -> usize {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let runs = runs(core, project_id, conversation_id);
        let going = runs
            .iter()
            .any(|run| run["status"] == "queued" || run["status"] == "running");
        if runs.len() >= count && !going {
            return runs.len();
        }
        assert!(
            Instant::now() < deadline,
            "{conversation_id} never settled with {count} runs: {runs:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn children(core: &mut CoreProcess, project_id: &str, parent: &str) -> Vec<String> {
    core.list_conversations(project_id)
        .as_array()
        .expect("conversations")
        .iter()
        .filter(|conversation| conversation["parentConversationID"] == parent)
        .filter_map(|conversation| conversation["conversationID"].as_str())
        .map(str::to_owned)
        .collect()
}

fn assistant_text(core: &mut CoreProcess, workspace_id: &str, conversation_id: &str) -> String {
    let (response, _) = core.send_for_id(
        json!({
            "id": 950,
            "method": "conversation.listTranscript",
            "params": {"workspaceID": workspace_id, "conversationID": conversation_id}
        }),
        json!(950),
    );
    response["result"]["items"]
        .as_array()
        .expect("transcript items")
        .iter()
        .filter(|item| item["kind"] == "assistantText")
        .filter_map(|item| item["bodyPreview"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs `conversation_id`'s next turn with its agent calling `tool` on the
/// `ottam` route, and waits for the conversation to settle.
fn call_in_turn(
    core: &mut CoreProcess,
    runtime: &FakeAcpRuntime,
    project_id: &str,
    conversation_id: &str,
    tool: &str,
    arguments: Value,
) {
    let before = runs(core, project_id, conversation_id).len();
    runtime.set_next_mcp_call("ottam", tool, arguments);
    // Each message its own key: the shared helper's fixed key would return
    // this conversation's earlier input.
    let workspace_id = core.workspace_id(project_id);
    let (posted, _) = core.send_for_id(
        json!({
            "id": 952,
            "method": "conversation.postMessage",
            "params": {
                "workspaceID": workspace_id,
                "conversationID": conversation_id,
                "message": format!("Call {tool}"),
                "idempotencyKey": format!("delegation-{conversation_id}-{before}")
            }
        }),
        json!(952),
    );
    let input_id = posted["result"]["input"]["runInputID"]
        .as_str()
        .expect("a pending input")
        .to_string();
    core.start_conversation_run(project_id, conversation_id, "codex", &input_id);
    settle(core, project_id, conversation_id, before + 1);
}

#[cfg(unix)]
#[test]
fn refused_delegation_requests_change_nothing() {
    let repo = GitRepoFixture::init();
    repo.write("README.md", "delegation\n");
    repo.commit_all("initial");
    let home = TempDir::new().expect("OTTAM_HOME");
    let runtime = FakeAcpRuntime::new();
    let mut core = CoreProcess::new_in_home_with_env(home.path(), runtime.environment());
    core.initialize();
    let opened = core.open_path(repo.path());
    let project_id = opened["project"]["projectID"].as_str().unwrap().to_string();
    let workspace_id = core.workspace_id(&project_id);
    let mut create = |title: &str| {
        core.create_conversation(&project_id, Some(title), None)["conversation"]["conversationID"]
            .as_str()
            .expect("a conversation id")
            .to_string()
    };
    let parent = create("Parent");
    let other = create("Bystander");

    // The parent delegates; the child reports back and wakes it.
    call_in_turn(
        &mut core,
        &runtime,
        &project_id,
        &parent,
        "delegate",
        json!({"prompt": "Check the tests"}),
    );
    let child = children(&mut core, &project_id, &parent)
        .pop()
        .expect("the delegated child");
    settle(&mut core, &project_id, &child, 1);
    let parent_runs = settle(&mut core, &project_id, &parent, 2);

    // A parent cannot reach a conversation that is not its child.
    call_in_turn(
        &mut core,
        &runtime,
        &project_id,
        &parent,
        "message_child",
        json!({"child": other, "message": "Stop what you are doing"}),
    );
    assert!(
        assistant_text(&mut core, &workspace_id, &parent).contains(&format!(
            "No delegated agent of this conversation is {other}"
        )),
        "the parent's agent reads the refusal"
    );
    assert!(runs(&mut core, &project_id, &other).is_empty());
    assert!(assistant_text(&mut core, &workspace_id, &other).is_empty());
    let parent_runs = settle(&mut core, &project_id, &parent, parent_runs + 1);
    assert_eq!(parent_runs, 3);

    // A child's agent cannot delegate.
    call_in_turn(
        &mut core,
        &runtime,
        &project_id,
        &child,
        "delegate",
        json!({"prompt": "Go one level deeper"}),
    );
    assert!(
        assistant_text(&mut core, &workspace_id, &child)
            .contains("A delegated agent cannot delegate"),
        "the child's agent reads the refusal"
    );
    assert!(children(&mut core, &project_id, &child).is_empty());
    // The user drove that turn, so its report is deferred and wakes no one.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(runs(&mut core, &project_id, &parent).len(), parent_runs);

    // The user's Send to Parent on a conversation that was not delegated.
    let (refused, _) = core.send_for_id(
        json!({
            "id": 951,
            "method": "conversation.sendToParent",
            "params": {"workspaceID": workspace_id, "conversationID": parent}
        }),
        json!(951),
    );
    assert_error_data_kind(&refused, "notDelegated");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(runs(&mut core, &project_id, &parent).len(), parent_runs);
    assert_eq!(children(&mut core, &project_id, &parent), vec![child]);
}
