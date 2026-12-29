//! Local PTY terminals: sessions, input, output delivery, and in-memory
//! scrollback with replay.
//!
//! A session lives as long as this process or until it is closed; nothing is
//! written to disk. Output and exits reach a client only through the
//! [`TerminalEvents`] the owner supplies, so this crate never knows the
//! transport.

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod environment;
mod error;
mod events;
mod input;
mod manager;
mod output_queue;
mod pty;
mod scrollback;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

pub use error::{TerminalError, TerminalErrorKind};
pub use events::TerminalEvents;
pub use manager::TerminalManager;
pub use output_queue::{terminal_output_queue_max_bytes, TerminalOutputQueue};
pub use pty::{TerminalIdentity, TerminalSpawnSpec, TerminalSpawner, TerminalWorkspaceIdentity};
