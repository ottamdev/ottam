use super::output_queue::READ_BUFFER_BYTES;
use super::test_support::{RecordedEvent, RecordingEvents};
use super::{
    TerminalErrorKind, TerminalEvents, TerminalManager, TerminalOutputQueue, TerminalSpawnSpec,
    TerminalWorkspaceIdentity,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ottam_protocol::{
    ProtocolNotification, TerminalCloseParams, TerminalExitedParams, TerminalOutputDeliveryState,
    TerminalOutputDeltaParams, TerminalWriteParams, WorkingRootAvailability, WorkingRootKind,
    WorkingRootSummary, WorkspaceID,
};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

fn outputs(events: &[RecordedEvent]) -> Vec<TerminalOutputDeltaParams> {
    events
        .iter()
        .filter_map(|event| match event {
            RecordedEvent::Output(delta) => Some(delta.clone()),
            RecordedEvent::Exited(_) => None,
        })
        .collect()
}

fn output_bytes(deltas: &[TerminalOutputDeltaParams]) -> Vec<u8> {
    deltas
        .iter()
        .flat_map(|delta| STANDARD.decode(&delta.data_base64).expect("decodes output"))
        .collect()
}

fn exits(events: &[RecordedEvent]) -> Vec<TerminalExitedParams> {
    events
        .iter()
        .filter_map(|event| match event {
            RecordedEvent::Exited(exit) => Some(exit.clone()),
            RecordedEvent::Output(_) => None,
        })
        .collect()
}

/// The exit observer fires just before the exit event, so wait for the event
/// itself.
async fn wait_for_exit_event(recorded: &RecordingEvents) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while exits(&recorded.events()).is_empty() {
        assert!(Instant::now() < deadline, "no exit event arrived");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Closing drains to EOF: output the PTY held when it closed still reaches the
/// client. The runtime has one thread and the test blocks it until the shell
/// has printed, so nothing is read before the close.
#[cfg(unix)]
#[tokio::test]
async fn closing_delivers_output_the_pty_still_holds() {
    let root = tempfile::TempDir::new().expect("temp root");
    let recorded = RecordingEvents::new();
    let mut manager = TerminalManager::new(recorded.clone(), Handle::current());
    let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
    let session = manager
        .spawn_session(TerminalSpawnSpec {
            exit_observer: Some(exit_tx),
            ..hidden_sessions::hidden_spec(
                root.path(),
                &[
                    "-c",
                    "until [ -e go ]; do sleep 0.01; done; printf before-close; : > printed; \
                     exec sleep 30",
                ],
            )
        })
        .await
        .expect("session");

    std::fs::write(root.path().join("go"), "").expect("lets the shell print");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.path().join("printed").exists() {
        assert!(Instant::now() < deadline, "the shell never printed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        recorded.events().is_empty(),
        "output was read before the close"
    );
    manager
        .close(TerminalCloseParams {
            session_id: session.session_id,
        })
        .expect("closes");

    tokio::time::timeout(Duration::from_secs(10), exit_rx)
        .await
        .expect("the session ends")
        .expect("the observer must not be dropped");
    wait_for_exit_event(&recorded).await;
    let events = recorded.events();
    assert_eq!(
        String::from_utf8_lossy(&output_bytes(&outputs(&events))),
        "before-close"
    );
    assert!(
        matches!(events.last(), Some(RecordedEvent::Exited(_))),
        "the exit follows the drained output"
    );
}

/// Every chunk gets the next sequence and the next byte range, the last
/// output reaches the receiver before the exit, and the exit comes once.
#[cfg(unix)]
#[tokio::test]
async fn output_is_sequenced_and_precedes_a_single_exit() {
    let root = tempfile::TempDir::new().expect("temp root");
    let recorded = RecordingEvents::new();
    let mut manager = TerminalManager::new(recorded.clone(), Handle::current());
    let session = manager
        .spawn_session(hidden_sessions::hidden_spec(
            root.path(),
            &[
                "-c",
                "i=0; while [ $i -lt 400 ]; do echo line-$i; i=$((i+1)); done; \
                 printf last-output; exit 4",
            ],
        ))
        .await
        .expect("session");

    wait_for_exit_event(&recorded).await;
    let events = recorded.events();
    let deltas = outputs(&events);
    assert!(deltas.len() > 1, "the output spans several chunks");
    let mut expected_byte_start = 0;
    for (index, delta) in deltas.iter().enumerate() {
        assert_eq!(delta.sequence, index as u64 + 1);
        assert_eq!(delta.byte_start, Some(expected_byte_start));
        let length = STANDARD.decode(&delta.data_base64).expect("decodes").len() as u64;
        assert_eq!(delta.byte_end, Some(expected_byte_start + length));
        assert_eq!(delta.session_id, session.session_id);
        expected_byte_start += length;
    }
    let text = String::from_utf8_lossy(&output_bytes(&deltas)).into_owned();
    assert!(text.contains("line-0") && text.contains("line-399"));
    assert!(
        text.ends_with("last-output"),
        "the last output is delivered"
    );

    let exited = exits(&events);
    assert_eq!(exited.len(), 1, "one exit per session");
    assert_eq!(exited[0].session_id, session.session_id);
    assert_eq!(exited[0].terminal_id, session.terminal_id);
    assert_eq!(exited[0].exit_status, Some(4));
    assert!(
        matches!(events.last(), Some(RecordedEvent::Exited(_))),
        "no output follows the exit"
    );

    manager.close_all().await;
    assert_eq!(exits(&recorded.events()).len(), 1, "shutdown adds no exit");
}

/// A completed terminal keeps its ring until it is closed: replay returns the
/// same bytes and bounds the live path carried, and the list reports the exit.
#[cfg(unix)]
#[tokio::test]
async fn a_completed_terminal_replays_its_output_until_closed() {
    let root = tempfile::TempDir::new().expect("temp root");
    let recorded = RecordingEvents::new();
    let mut manager = TerminalManager::new(recorded.clone(), Handle::current());
    let workspace_id = WorkspaceID(hidden_sessions::WORKSPACE.to_string());
    let session = manager
        .spawn_session(TerminalSpawnSpec {
            hidden: false,
            ..hidden_sessions::hidden_spec(root.path(), &["-c", "printf completed-output"])
        })
        .await
        .expect("session");
    wait_for_exit_event(&recorded).await;
    let deltas = outputs(&recorded.events());

    let replay = manager
        .replay(Some(&workspace_id), &session.terminal_id, 1024 * 1024)
        .expect("a completed terminal replays");
    let replayed = replay
        .chunks
        .iter()
        .flat_map(|chunk| STANDARD.decode(&chunk.data_base64).expect("decodes"))
        .collect::<Vec<_>>();
    assert_eq!(replayed, output_bytes(&deltas));
    assert_eq!(
        replay.retained_sequence_end,
        deltas.last().map(|delta| delta.sequence)
    );
    assert!(!replay.truncated);

    let listed = manager.list(&workspace_id).expect("list");
    assert_eq!(listed.terminals.len(), 1);
    assert_eq!(listed.terminals[0].status, "exited");
    assert_eq!(listed.terminals[0].runtime_session_id, None);
    assert_eq!(listed.terminals[0].exit_status, Some(0));

    let write = manager
        .write(TerminalWriteParams {
            session_id: session.session_id.clone(),
            data_base64: STANDARD.encode("x"),
        })
        .expect_err("a completed terminal takes no input");
    assert_eq!(write.kind, TerminalErrorKind::UnknownSession);

    manager
        .close(TerminalCloseParams {
            session_id: session.session_id,
        })
        .expect("closes");
    let gone = manager
        .replay(Some(&workspace_id), &session.terminal_id, 1024)
        .expect_err("a closed terminal no longer replays");
    assert_eq!(gone.kind, TerminalErrorKind::NotFound);
}

/// Shutdown kills live sessions without reporting their exits, the way a
/// closing client never hears them.
#[cfg(unix)]
#[tokio::test]
async fn close_all_suppresses_the_exits_it_causes() {
    let root = tempfile::TempDir::new().expect("temp root");
    let recorded = RecordingEvents::new();
    let mut manager = TerminalManager::new(recorded.clone(), Handle::current());
    let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
    manager
        .spawn_session(TerminalSpawnSpec {
            exit_observer: Some(exit_tx),
            ..hidden_sessions::hidden_spec(root.path(), &["-c", "sleep 30"])
        })
        .await
        .expect("session");

    manager.close_all().await;

    tokio::time::timeout(Duration::from_secs(1), exit_rx)
        .await
        .expect("close_all reaps the session")
        .expect("the observer must not be dropped");
    assert!(exits(&recorded.events()).is_empty());
    assert_eq!(recorded.shutdowns(), 1, "the owner is told once");
    manager.close_all().await;
    assert_eq!(recorded.shutdowns(), 1, "a second close_all adds nothing");
}

/// Ignores the hangup and waits until the test creates `release` in its
/// working directory, or a minute passes. The test ends it through that file
/// rather than a signal, so it never signals a PID that may have been reaped
/// and reused.
#[cfg(unix)]
const HANGUP_IGNORING_CHILD: &str = "trap '' HUP; : > started; i=0; \
    while [ ! -e release ] && [ \"$i\" -lt 600 ]; do sleep 0.1; i=$((i + 1)); done";

#[cfg(unix)]
async fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "the child never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A child that ignores the hangup outlives the bounded drain, and its read
/// task keeps the events while it waits for the child's status. `close_all`
/// must still return, and must already have told the owner to release its
/// transport, or the owner could never finish shutting down.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_all_releases_the_transport_while_a_read_task_outlives_it() {
    let root = tempfile::TempDir::new().expect("temp root");
    let recorded = RecordingEvents::new();
    let mut manager = TerminalManager::new(recorded.clone(), Handle::current());
    let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel();
    manager
        .spawn_session(TerminalSpawnSpec {
            exit_observer: Some(exit_tx),
            ..hidden_sessions::hidden_spec(root.path(), &["-c", HANGUP_IGNORING_CHILD])
        })
        .await
        .expect("session");
    wait_for_file(&root.path().join("started")).await;
    let read_tasks = manager.read_tasks();

    manager.close_all().await;

    assert_eq!(recorded.shutdowns(), 1, "the owner releases its transport");
    assert!(
        exit_rx.try_recv().is_err(),
        "the read task is still waiting on the child"
    );
    drop(manager);
    assert!(
        Arc::strong_count(&recorded) > 1,
        "the read task still holds the events"
    );
    assert!(exits(&recorded.events()).is_empty());

    std::fs::write(root.path().join("release"), b"").expect("release the child");
    tokio::time::timeout(Duration::from_secs(10), exit_rx)
        .await
        .expect("the read task reaps the child once it exits")
        .expect("the observer must not be dropped");
    // The observer hears the status before the exit is offered to the
    // events, so only the finished task shows that exit was suppressed.
    tokio::time::timeout(Duration::from_secs(10), read_tasks.wait())
        .await
        .expect("the read task finishes once its child is reaped");
    assert!(
        exits(&recorded.events()).is_empty(),
        "an exit after shutdown is never reported"
    );
}

/// Feeds output into a live delivery queue nobody drains: the slowest
/// possible client.
struct StalledClient {
    queue: TerminalOutputQueue,
    exits: Mutex<Vec<TerminalExitedParams>>,
}

impl TerminalEvents for StalledClient {
    fn output(&self, delta: TerminalOutputDeltaParams) {
        self.queue.push(delta);
    }

    fn exited(&self, exit: TerminalExitedParams) {
        self.exits.lock().expect("exits").push(exit);
    }

    fn shutdown(&self) {}
}

/// A client that never reads costs only live output: the PTY runs to its own
/// exit, the ring keeps the tail, and the queue stays within its cap and
/// tells the client to replay.
#[cfg(unix)]
#[tokio::test]
async fn a_stalled_client_does_not_stop_the_pty() {
    let root = tempfile::TempDir::new().expect("temp root");
    let client = Arc::new(StalledClient {
        queue: TerminalOutputQueue::new(READ_BUFFER_BYTES),
        exits: Mutex::default(),
    });
    let mut manager = TerminalManager::new(client.clone(), Handle::current());
    let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
    let session = manager
        .spawn_session(TerminalSpawnSpec {
            exit_observer: Some(exit_tx),
            ..hidden_sessions::hidden_spec(
                root.path(),
                &[
                    "-c",
                    "i=0; while [ $i -lt 2000 ]; do echo stalled-client-line-$i; i=$((i+1)); \
                     done; printf tail-marker",
                ],
            )
        })
        .await
        .expect("session");

    let status = tokio::time::timeout(Duration::from_secs(20), exit_rx)
        .await
        .expect("the PTY runs to completion")
        .expect("the observer must not be dropped");
    assert_eq!(status, Some(0), "the shell exits on its own");

    let replay = manager
        .replay(None, &session.terminal_id, 4096)
        .expect("replays");
    let tail = replay
        .chunks
        .iter()
        .flat_map(|chunk| STANDARD.decode(&chunk.data_base64).expect("decodes"))
        .collect::<Vec<_>>();
    assert!(String::from_utf8_lossy(&tail).ends_with("tail-marker"));

    let mut popped = Vec::new();
    while let Some(value) = client.queue.try_pop() {
        let typed: ProtocolNotification<TerminalOutputDeltaParams> =
            serde_json::from_value(value).expect("decodes");
        popped.push(typed.params);
    }
    let encoded_bytes: usize = popped.iter().map(|params| params.data_base64.len()).sum();
    assert!(encoded_bytes <= READ_BUFFER_BYTES, "the cap held");
    let degraded = popped
        .iter()
        .find(|params| params.delivery_state == Some(TerminalOutputDeliveryState::Degraded))
        .expect("the queue reports the drop");
    assert!(degraded.replay_suggested);
    let last = popped.last().expect("the newest output is queued");
    assert_eq!(
        Some(last.sequence),
        replay.retained_sequence_end,
        "the queue keeps the newest chunk"
    );
    assert_eq!(client.exits.lock().expect("exits").len(), 1);

    manager.close_all().await;
}

#[cfg(unix)]
mod hidden_sessions {
    use super::*;

    pub(super) const WORKSPACE: &str = "workspace_hidden_test";

    fn manager() -> TerminalManager {
        TerminalManager::new(RecordingEvents::new(), Handle::current())
    }

    fn working_root(root: &Path) -> WorkingRootSummary {
        WorkingRootSummary {
            kind: WorkingRootKind::WorkspaceFiles,
            display_name: "Hidden test".to_string(),
            canonical_path: root.to_string_lossy().into_owned(),
            project_id: None,
            source_id: None,
            availability: WorkingRootAvailability::Available,
            worktree: None,
        }
    }

    pub(super) fn hidden_spec(root: &Path, args: &[&str]) -> TerminalSpawnSpec {
        TerminalSpawnSpec {
            workspace: Some(TerminalWorkspaceIdentity {
                workspace_id: WorkspaceID(WORKSPACE.to_string()),
                working_root: working_root(root),
            }),
            cwd: root.to_path_buf(),
            program: "/bin/sh".to_string(),
            args: args.iter().map(|argument| argument.to_string()).collect(),
            extra_env: Vec::new(),
            rows: 24,
            cols: 80,
            hidden: true,
            exit_observer: None,
        }
    }

    /// The whole point of `hidden`: a login terminal core started on the
    /// user's behalf must not turn up as a tab they never opened.
    #[tokio::test]
    async fn hidden_sessions_are_withheld_from_the_list() {
        let root = tempfile::TempDir::new().expect("temp root");
        let mut manager = manager();
        let visible = manager
            .spawn_session(TerminalSpawnSpec {
                hidden: false,
                ..hidden_spec(root.path(), &["-c", "sleep 30"])
            })
            .await
            .expect("visible session");
        manager
            .spawn_session(hidden_spec(root.path(), &["-c", "sleep 30"]))
            .await
            .expect("hidden session");

        let listed = manager
            .list(&WorkspaceID(WORKSPACE.to_string()))
            .expect("list");
        assert_eq!(listed.terminals.len(), 1);
        assert_eq!(listed.terminals[0].terminal_id, visible.terminal_id);

        manager.close_all().await;
    }

    /// Hidden hides it from the list and nothing else — reveal reuses the
    /// same session by id, so replay has to work on it.
    #[tokio::test]
    async fn hidden_sessions_stay_reachable_by_id() {
        let root = tempfile::TempDir::new().expect("temp root");
        let mut manager = manager();
        let session = manager
            .spawn_session(hidden_spec(root.path(), &["-c", "sleep 30"]))
            .await
            .expect("hidden session");

        manager
            .replay(
                Some(&WorkspaceID(WORKSPACE.to_string())),
                &session.terminal_id,
                4096,
            )
            .expect("hidden sessions replay by id");
        manager
            .write(TerminalWriteParams {
                session_id: session.session_id.clone(),
                data_base64: STANDARD.encode("\n"),
            })
            .expect("hidden sessions accept writes by id");

        manager.close_all().await;
    }

    /// A sign-in started from Settings has no workspace to belong to. It
    /// still has to be replayable — that is how a revealed login gets its
    /// scrollback — while staying invisible to every workspace's list.
    #[tokio::test]
    async fn a_workspace_less_session_replays_by_id_and_lists_nowhere() {
        let root = tempfile::TempDir::new().expect("temp root");
        let mut manager = manager();
        let session = manager
            .spawn_session(TerminalSpawnSpec {
                workspace: None,
                ..hidden_spec(root.path(), &["-c", "sleep 30"])
            })
            .await
            .expect("workspace-less session");

        manager
            .replay(None, &session.terminal_id, 4096)
            .expect("a workspace-less session replays by terminal id");
        assert!(
            manager
                .list(&WorkspaceID(WORKSPACE.to_string()))
                .expect("list")
                .terminals
                .is_empty(),
            "a session that belongs to no workspace is in no workspace's list"
        );
        // Scoping still means something: asserting the wrong owner fails.
        assert!(
            manager
                .replay(
                    Some(&WorkspaceID(WORKSPACE.to_string())),
                    &session.terminal_id,
                    4096,
                )
                .is_err(),
            "a workspace assertion must not match a session that has none"
        );

        manager.close_all().await;
    }

    /// `terminal.exited` goes to the client, which never heard of this
    /// session, so the observer is core's only way to learn how the login
    /// ended — and the exit code is exactly what decides whether to reveal.
    #[tokio::test]
    async fn hidden_sessions_report_their_exit_status_to_core() {
        let root = tempfile::TempDir::new().expect("temp root");
        let mut manager = manager();
        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
        manager
            .spawn_session(TerminalSpawnSpec {
                exit_observer: Some(exit_tx),
                ..hidden_spec(root.path(), &["-c", "exit 3"])
            })
            .await
            .expect("hidden session");

        let status = tokio::time::timeout(Duration::from_secs(10), exit_rx)
            .await
            .expect("the observer must fire before the timeout")
            .expect("the observer must not be dropped");
        assert_eq!(status, Some(3));

        manager.close_all().await;
    }

    /// Withheld from the list is not withheld from shutdown: a hidden PTY
    /// that outlived the app would be a stray process nobody can see.
    #[tokio::test]
    async fn hidden_sessions_are_reaped_by_close_all() {
        let root = tempfile::TempDir::new().expect("temp root");
        let mut manager = manager();
        let session = manager
            .spawn_session(hidden_spec(root.path(), &["-c", "sleep 30"]))
            .await
            .expect("hidden session");
        let sessions = manager.shared_sessions();

        manager.close_all().await;

        assert!(
            !sessions
                .lock()
                .expect("sessions lock")
                .contains_key(&session.session_id),
            "the hidden session should have been torn down"
        );
    }
}
