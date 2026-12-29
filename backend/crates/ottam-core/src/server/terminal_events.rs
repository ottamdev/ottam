//! Core's side of the terminal event interface: where PTY output and exits go
//! on the JSONL transport.
//!
//! Output goes into the primary connection's live delivery queue, and only
//! there: attached connections never receive terminal output, so a stalled
//! attached client cannot delay or drop it. `terminal.exited` goes out as an
//! ordinary notification. The writer flushes the session output still queued
//! and its drop marker before writing that session's exit. That order holds
//! because the read loop pushes a session's last output before it reports
//! the exit, so the output is queued by the time the exit is routed. Output
//! another session's burst evicted first is not held back for: the drop
//! marker reports it and the client recovers it through replay.
//!
//! Neither call waits on the client. `output` takes the queue's lock and
//! `exited` the sink's channel and transcript locks, each briefly.
//!
//! The sink is held in a slot `shutdown` empties. A read task can outlive the
//! server's terminal shutdown, waiting on a child that ignores its hangup, and
//! it holds these events until then. A sink it held would keep the outbound
//! router from ever seeing every sink gone, and Core from exiting.

use super::OutboundSink;
use ottam_protocol::{
    ProtocolNotification, TerminalExitedParams, TerminalOutputDeltaParams, METHOD_TERMINAL_EXITED,
};
use ottam_terminal::{TerminalEvents, TerminalOutputQueue};
use std::sync::Mutex;

pub(super) struct CoreTerminalEvents {
    outbound: Mutex<Option<OutboundSink>>,
    primary_output: TerminalOutputQueue,
}

impl CoreTerminalEvents {
    pub(super) fn new(outbound: OutboundSink, primary_output: TerminalOutputQueue) -> Self {
        Self {
            outbound: Mutex::new(Some(outbound)),
            primary_output,
        }
    }
}

impl TerminalEvents for CoreTerminalEvents {
    fn output(&self, delta: TerminalOutputDeltaParams) {
        self.primary_output.push(delta);
    }

    fn exited(&self, exit: TerminalExitedParams) {
        match serde_json::to_value(ProtocolNotification::new(METHOD_TERMINAL_EXITED, exit)) {
            Ok(value) => {
                let Ok(outbound) = self.outbound.lock() else {
                    tracing::warn!(
                        method = METHOD_TERMINAL_EXITED,
                        "terminal notification sender lock is poisoned"
                    );
                    return;
                };
                if let Some(outbound) = outbound.as_ref() {
                    // Fails only once the writer is gone, when nobody can read it.
                    let _ = outbound.notify(value);
                }
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    method = METHOD_TERMINAL_EXITED,
                    "failed to encode terminal notification"
                );
            }
        }
    }

    /// Drops the sink; the live queue stays, for sessions still draining.
    fn shutdown(&self) {
        let sink = self
            .outbound
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        drop(sink);
    }
}

#[cfg(test)]
mod tests {
    use super::super::outbound::{router_task, AttachedRegistry};
    use super::super::transport::writer_task;
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use ottam_protocol::{
        TerminalID, TerminalOutputDeliveryState, TerminalSessionID, WorkspaceID,
        METHOD_TERMINAL_OUTPUT_DELTA,
    };
    use serde_json::Value;

    /// The smallest cap the queue allows; 512-byte chunks overflow it fast.
    const SMALL_CAP: usize = 1;

    fn delta(session: &str, sequence: u64) -> TerminalOutputDeltaParams {
        TerminalOutputDeltaParams {
            session_id: TerminalSessionID(session.to_string()),
            terminal_id: Some(TerminalID(format!("{session}-terminal"))),
            workspace_id: Some(WorkspaceID("workspace-test".to_string())),
            sequence,
            byte_start: Some((sequence - 1) * 512),
            byte_end: Some(sequence * 512),
            data_base64: STANDARD.encode([b'x'; 512]),
            cap_reached: false,
            replay: false,
            delivery_state: None,
            dropped_bytes: None,
            dropped_chunks: None,
            replay_suggested: false,
        }
    }

    fn exit(session: &str) -> TerminalExitedParams {
        TerminalExitedParams {
            session_id: TerminalSessionID(session.to_string()),
            workspace_id: Some(WorkspaceID("workspace-test".to_string())),
            terminal_id: TerminalID(format!("{session}-terminal")),
            exit_status: Some(0),
        }
    }

    /// Runs `emit` against Core's events, then the real router and primary
    /// writer to completion, and returns the primary's wire frames together
    /// with what one attached connection was sent.
    async fn wire(emit: impl FnOnce(&CoreTerminalEvents)) -> (Vec<Value>, Vec<Value>) {
        let (frame_tx, frame_rx) = tokio::sync::mpsc::unbounded_channel();
        let (primary_tx, primary_rx) = tokio::sync::mpsc::unbounded_channel();
        let registry = AttachedRegistry::default();
        // Never read while the session runs: a stalled attached client.
        let (attached_tx, mut attached_rx) = tokio::sync::mpsc::unbounded_channel();
        registry.register(1, attached_tx);
        let router = tokio::spawn(router_task(frame_rx, primary_tx, registry));
        let queue = TerminalOutputQueue::new(SMALL_CAP);
        let events = CoreTerminalEvents::new(OutboundSink::new(frame_tx), queue.clone());

        emit(&events);
        drop(events);

        let mut bytes = Vec::new();
        writer_task(primary_rx, queue, &mut bytes)
            .await
            .expect("the writer drains");
        router.await.expect("the router ends");
        let primary = String::from_utf8(bytes)
            .expect("utf-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON frame"))
            .collect();
        let mut attached = Vec::new();
        while let Ok(frame) = attached_rx.try_recv() {
            attached.push(Value::clone(&frame));
        }
        (primary, attached)
    }

    fn is_exit(frame: &Value, session: &str) -> bool {
        frame["method"] == METHOD_TERMINAL_EXITED && frame["params"]["sessionID"] == session
    }

    fn is_output(frame: &Value, session: &str) -> bool {
        frame["method"] == METHOD_TERMINAL_OUTPUT_DELTA && frame["params"]["sessionID"] == session
    }

    fn is_degraded(frame: &Value) -> bool {
        let state = serde_json::to_value(TerminalOutputDeliveryState::Degraded).expect("encodes");
        frame["params"]["deliveryState"] == state && frame["params"]["replaySuggested"] == true
    }

    fn position(frames: &[Value], matches: impl Fn(&Value) -> bool, what: &str) -> usize {
        frames
            .iter()
            .position(matches)
            .unwrap_or_else(|| panic!("no {what} on the wire"))
    }

    /// The writer is parked with nothing to do when output and exits arrive,
    /// and an exit is what wakes it: its first branch is the outbound
    /// channel, and both exits are routed before it runs again. Session A's
    /// surviving output, with its degraded notice, and session C's drop
    /// marker must still precede their exits, ahead of B's older output.
    #[tokio::test]
    async fn an_exit_that_wakes_an_idle_writer_follows_the_sessions_queued_output() {
        use tokio::io::AsyncReadExt;

        let (frame_tx, frame_rx) = tokio::sync::mpsc::unbounded_channel();
        let (primary_tx, primary_rx) = tokio::sync::mpsc::unbounded_channel();
        // Room for about sixteen of these frames.
        let queue = TerminalOutputQueue::new(16 * 1024);
        let (wire_write, mut wire_read) = tokio::io::duplex(1 << 20);
        let writer = writer_task(primary_rx, queue.clone(), wire_write);
        tokio::pin!(writer);
        let parked = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(writer.as_mut(), cx).is_pending())
        })
        .await;
        assert!(parked, "the writer parks on an empty channel and queue");

        // The writer is not polled again until the router has finished.
        let events = CoreTerminalEvents::new(OutboundSink::new(frame_tx), queue);
        for sequence in 1..=5 {
            events.output(delta("session-a", sequence));
            events.output(delta("session-c", sequence));
        }
        // B's burst evicts all of A's and C's early output.
        for sequence in 1..=40 {
            events.output(delta("session-b", sequence));
        }
        events.output(delta("session-a", 6));
        events.output(delta("session-a", 7));
        events.exited(exit("session-a"));
        events.exited(exit("session-c"));
        drop(events);
        // Inline, the router forwards both exits and ends without yielding.
        router_task(frame_rx, primary_tx, AttachedRegistry::default()).await;

        writer.await.expect("the writer drains");
        let mut bytes = Vec::new();
        wire_read
            .read_to_end(&mut bytes)
            .await
            .expect("reads the wire");
        let frames = String::from_utf8(bytes)
            .expect("utf-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON frame"))
            .collect::<Vec<Value>>();

        let exit_a = position(&frames, |frame| is_exit(frame, "session-a"), "A exit");
        let a_frames = frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| is_output(frame, "session-a"))
            .collect::<Vec<_>>();
        let a_sequences = a_frames
            .iter()
            .map(|(_, frame)| frame["params"]["sequence"].as_u64().expect("sequence"))
            .collect::<Vec<_>>();
        assert_eq!(
            a_sequences,
            vec![6, 7],
            "A's evicted output is not on the wire"
        );
        assert!(a_frames.iter().all(|(index, _)| *index < exit_a));
        assert!(is_degraded(a_frames[0].1), "A is told what it lost");
        let first_b = position(&frames, |frame| is_output(frame, "session-b"), "B output");
        assert!(
            exit_a < first_b,
            "the exit flushed A ahead of the queue's older output"
        );

        let exit_c = position(&frames, |frame| is_exit(frame, "session-c"), "C exit");
        let marker_c = position(
            &frames,
            |frame| is_output(frame, "session-c") && is_degraded(frame),
            "C drop marker",
        );
        assert!(marker_c < exit_c);
        assert_eq!(frames[marker_c]["params"]["dataBase64"], "");
    }

    /// A child that ignores the hangup outlives terminal shutdown's bounded
    /// drain, and its read task keeps Core's events while it waits for the
    /// child. The events must not keep the sink, or the router never sees
    /// every sink gone and Core never exits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_task_that_outlives_terminal_shutdown_does_not_hold_the_router_open() {
        use ottam_terminal::{TerminalManager, TerminalSpawnSpec};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let root = tempfile::TempDir::new().expect("temp root");
        let (frame_tx, frame_rx) = tokio::sync::mpsc::unbounded_channel();
        let (primary_tx, _primary_rx) = tokio::sync::mpsc::unbounded_channel();
        let router = tokio::spawn(router_task(
            frame_rx,
            primary_tx,
            AttachedRegistry::default(),
        ));
        let events = Arc::new(CoreTerminalEvents::new(
            OutboundSink::new(frame_tx),
            TerminalOutputQueue::new(SMALL_CAP),
        ));
        let mut manager = TerminalManager::new(events.clone(), tokio::runtime::Handle::current());
        let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel();
        manager
            .spawn_session(TerminalSpawnSpec {
                workspace: None,
                cwd: root.path().to_path_buf(),
                program: "/bin/sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    // Ignores the hangup until the test creates `release`
                    // (or a minute passes): releasing through a file never
                    // signals a PID that may have been reaped and reused.
                    "trap '' HUP; : > started; i=0; \
                     while [ ! -e release ] && [ \"$i\" -lt 600 ]; \
                     do sleep 0.1; i=$((i + 1)); done"
                        .to_string(),
                ],
                extra_env: Vec::new(),
                rows: 24,
                cols: 80,
                hidden: true,
                exit_observer: Some(exit_tx),
            })
            .await
            .expect("session");
        let started = root.path().join("started");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !started.exists() {
            assert!(Instant::now() < deadline, "the child never started");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        manager.close_all().await;
        drop(manager);
        assert!(
            exit_rx.try_recv().is_err(),
            "the read task is still waiting on the child"
        );
        assert!(
            Arc::strong_count(&events) > 1,
            "the read task still holds the events"
        );
        let routed = tokio::time::timeout(Duration::from_secs(5), router).await;

        std::fs::write(root.path().join("release"), b"").expect("release the child");
        tokio::time::timeout(Duration::from_secs(10), exit_rx)
            .await
            .expect("the read task reaps the child once it exits")
            .expect("the observer must not be dropped");
        routed
            .expect("the router reaches EOF while the read task waits")
            .expect("the router task");
    }

    /// Past the cap, a session's surviving output, newest chunk included,
    /// and its degraded notice all reach the client before its exit.
    #[tokio::test]
    async fn the_last_output_reaches_the_client_before_the_exit_when_degraded() {
        let (frames, _) = wire(|events| {
            for sequence in 1..=40 {
                events.output(delta("session-a", sequence));
            }
            events.exited(exit("session-a"));
        })
        .await;

        let exit_at = frames
            .iter()
            .position(|frame| is_exit(frame, "session-a"))
            .expect("the exit is delivered");
        assert_eq!(exit_at, frames.len() - 1, "nothing follows the exit");
        let before = &frames[..exit_at];
        assert!(before.iter().all(|frame| is_output(frame, "session-a")));
        assert!(before.iter().any(is_degraded), "the drop is reported first");
        assert_eq!(
            before.last().expect("output survives")["params"]["sequence"],
            40,
            "the newest chunk precedes the exit"
        );
    }

    /// A session whose queued output was all evicted by another session's
    /// still gets its drop marker ahead of its exit.
    #[tokio::test]
    async fn a_drop_marker_reaches_the_client_before_the_exit() {
        let (frames, _) = wire(|events| {
            for sequence in 1..=10 {
                events.output(delta("session-a", sequence));
            }
            for sequence in 1..=24 {
                events.output(delta("session-b", sequence));
            }
            events.exited(exit("session-a"));
        })
        .await;

        let exit_at = frames
            .iter()
            .position(|frame| is_exit(frame, "session-a"))
            .expect("the exit is delivered");
        let marker_at = frames
            .iter()
            .position(|frame| is_output(frame, "session-a") && is_degraded(frame))
            .expect("session A is told it lost output");
        assert!(marker_at < exit_at);
        assert!(
            !frames[exit_at..]
                .iter()
                .any(|frame| is_output(frame, "session-a")),
            "no output for session A follows its exit"
        );
    }

    /// Terminal output is the primary's alone. An attached connection that
    /// never reads is sent the exit broadcast, never output, so it can
    /// neither delay nor drop what the primary sees.
    #[tokio::test]
    async fn terminal_output_reaches_only_the_primary_connection() {
        let (primary, attached) = wire(|events| {
            events.output(delta("session-a", 1));
            events.output(delta("session-a", 2));
            events.exited(exit("session-a"));
        })
        .await;

        let sequences = primary
            .iter()
            .filter(|frame| is_output(frame, "session-a"))
            .map(|frame| frame["params"]["sequence"].as_u64().expect("sequence"))
            .collect::<Vec<_>>();
        assert_eq!(sequences, vec![1, 2]);
        assert!(primary.iter().any(|frame| is_exit(frame, "session-a")));
        assert_eq!(attached.len(), 1);
        assert!(is_exit(&attached[0], "session-a"));
    }
}
