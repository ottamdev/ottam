//! Git, branch, checkout and diff primitives over the `git` executable.
//!
//! Every call spawns `git` and blocks until it exits, under a deadline and an
//! output cap. Which worktrees and branches are Ottam's, and when they are
//! created or removed, is the caller's to decide.

#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod diff;
mod error;
pub mod git;

pub use error::{GitError, GitErrorKind};
