#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod agent;
pub mod core_error;
mod diagnostics;
pub mod git;
pub mod home;
pub mod logging;
mod mcp;
pub mod net;
mod orchestration;
pub mod server;
pub mod terminal;
#[cfg(test)]
mod test_sqlite;

// Keeps Core's `crate::storage::` paths while storage lives in its own crate.
pub(crate) use ottam_storage as storage;

pub use server::serve_stdio;
