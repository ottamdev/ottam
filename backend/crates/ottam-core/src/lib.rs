#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod agent;
pub mod core_error;
mod diagnostics;
pub mod git;
pub mod home;
pub mod logging;
mod mcp;
mod orchestration;
pub mod server;
#[cfg(test)]
mod test_sqlite;

pub use server::serve_stdio;
