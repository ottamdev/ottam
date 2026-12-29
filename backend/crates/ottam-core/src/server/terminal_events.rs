//! Core's side of the terminal event interface: where PTY output and exits go
//! on the JSONL transport.
//!
//! Output goes into the primary connection's live delivery queue, and only
//! there: attached connections never receive terminal output, so a stalled
//! attached client cannot delay or drop it. `terminal.exited` goes out as an
//! ordinary notification. The writer flushes a session's queued output and
//! its drop marker before writing that session's exit. That order holds
//! because the read loop pushes a session's last output before it reports
//! the exit, so the output is queued by the time the exit is routed.

use super::OutboundSink;
use ottam_protocol::{
    ProtocolNotification, TerminalExitedParams, TerminalOutputDeltaParams, METHOD_TERMINAL_EXITED,
};
use ottam_terminal::{TerminalEvents, TerminalOutputQueue};

pub(super) struct CoreTerminalEvents {
    outbound: OutboundSink,
    primary_output: TerminalOutputQueue,
}

impl CoreTerminalEvents {
    pub(super) fn new(outbound: OutboundSink, primary_output: TerminalOutputQueue) -> Self {
        Self {
            outbound,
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
                // Fails only once the writer is gone, when nobody can read it.
                let _ = self.outbound.notify(value);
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
