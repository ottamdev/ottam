use ottam_protocol::{TerminalExitedParams, TerminalOutputDeltaParams};
use std::sync::{Arc, Mutex};

/// Where a terminal's output and exit go. The owner of the client transport
/// implements it; this crate never knows how a client is reached.
///
/// Both methods are called from a session's PTY read loop, so an
/// implementation must never block and never panic. A slow consumer must cost
/// it only dropped live output, never a stalled read: the PTY keeps draining,
/// the ring keeps every chunk, and the client recovers through replay.
/// [`crate::TerminalOutputQueue`] is the bounded, non-blocking buffer for that.
///
/// For one session, `output` is called once per chunk in sequence order, and
/// `exited` after its last `output`. An implementation that delivers both must
/// keep that order on the wire.
pub trait TerminalEvents: Send + Sync + 'static {
    /// One PTY chunk, already appended to the session's ring.
    fn output(&self, delta: TerminalOutputDeltaParams);

    /// The session's child was reaped. Not called after
    /// [`crate::TerminalManager::close_all`] has begun.
    fn exited(&self, exit: TerminalExitedParams);
}

/// The manager's handle on its [`TerminalEvents`]: shared by every session
/// and spawner, and closed for exits once shutdown starts.
#[derive(Clone)]
pub(crate) struct TerminalEventSender {
    events: Arc<dyn TerminalEvents>,
    /// `true` once `close_all` has begun. An exit checks and delivers under
    /// this lock, so one racing shutdown either lands before the close or is
    /// dropped, and is never delivered twice.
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

    pub(crate) fn close(&self) {
        if let Ok(mut closed) = self.closed.lock() {
            *closed = true;
        }
    }
}
