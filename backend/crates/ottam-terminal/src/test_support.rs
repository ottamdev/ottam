//! A fake event receiver: records every event, unbounded and in call order.

use crate::TerminalEvents;
use ottam_protocol::{TerminalExitedParams, TerminalOutputDeltaParams};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub(crate) enum RecordedEvent {
    Output(TerminalOutputDeltaParams),
    Exited(TerminalExitedParams),
}

#[derive(Default)]
pub(crate) struct RecordingEvents {
    events: Mutex<Vec<RecordedEvent>>,
    shutdowns: AtomicUsize,
}

impl RecordingEvents {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn events(&self) -> Vec<RecordedEvent> {
        self.events.lock().expect("recorded events").clone()
    }

    pub(crate) fn shutdowns(&self) -> usize {
        self.shutdowns.load(Ordering::SeqCst)
    }
}

impl TerminalEvents for RecordingEvents {
    fn output(&self, delta: TerminalOutputDeltaParams) {
        self.events
            .lock()
            .expect("recorded events")
            .push(RecordedEvent::Output(delta));
    }

    fn exited(&self, exit: TerminalExitedParams) {
        self.events
            .lock()
            .expect("recorded events")
            .push(RecordedEvent::Exited(exit));
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}
