use ottam_protocol::{TerminalExitedParams, TerminalOutputDeltaParams};
use std::sync::{Arc, Mutex};

/// Where a terminal's output and exit go. The owner of the client transport
/// implements it; this crate never knows how a client is reached.
///
/// `output` and `exited` are called from a session's PTY read loop, so an
/// implementation must never panic and never wait on I/O or on the client. It
/// may take brief internal locks, as a bounded queue does. A slow client must
/// cost only dropped live output, never a stalled read: the PTY keeps
/// draining, the ring keeps every chunk, and the client recovers through
/// replay. [`crate::TerminalOutputQueue`] is the bounded buffer for that.
///
/// For one session, `output` is called once per chunk in sequence order, and
/// `exited` after its last `output`. An implementation that delivers both must
/// put whatever output it still holds for the session, and any notice of what
/// it dropped, ahead of the exit. Output it already dropped is recovered
/// through replay, not by delaying the exit.
pub trait TerminalEvents: Send + Sync + 'static {
    /// One PTY chunk, already appended to the session's ring.
    fn output(&self, delta: TerminalOutputDeltaParams);

    /// The session's child was reaped. Not called once `shutdown` has been.
    fn exited(&self, exit: TerminalExitedParams);

    /// [`crate::TerminalManager::close_all`] has begun. Called once, with no
    /// `exited` in flight and none to follow. Release here whatever keeps the
    /// client transport open: a read task can outlive the close by waiting on
    /// a child that ignores its hangup, and it holds these events until then.
    /// `output` may still be called while sessions drain.
    fn shutdown(&self);
}

/// The manager's handle on its [`TerminalEvents`]: shared by every session
/// and spawner, and closed for exits once shutdown starts.
#[derive(Clone)]
pub(crate) struct TerminalEventSender {
    events: Arc<dyn TerminalEvents>,
    /// `true` once `close_all` has begun. An exit checks and delivers under
    /// this lock, and `shutdown` runs under it, so an exit racing shutdown
    /// either lands before the close or is dropped, and is never delivered
    /// twice or after the transport was released.
    closed: Arc<Mutex<bool>>,
}

impl TerminalEventSender {
    pub(crate) fn new(events: Arc<dyn TerminalEvents>) -> Self {
        Self {
            events,
            closed: Arc::new(Mutex::new(false)),
        }
    }

    pub(crate) fn output(&self, delta: TerminalOutputDeltaParams) {
        self.events.output(delta);
    }

    pub(crate) fn exited(&self, exit: TerminalExitedParams) {
        let Ok(closed) = self.closed.lock() else {
            tracing::warn!("terminal event sender lock is poisoned");
            return;
        };
        if !*closed {
            self.events.exited(exit);
        }
    }

    /// Closes exits and lets the owner release its transport. A poisoned lock
    /// still closes: shutdown must never leave the transport held.
    pub(crate) fn close(&self) {
        let mut closed = self
            .closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*closed {
            *closed = true;
            self.events.shutdown();
        }
    }
}
