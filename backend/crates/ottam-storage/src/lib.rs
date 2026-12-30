//! Ottam's SQLite persistence: the database gateway, both migration
//! histories, Diesel schemas, repositories, and the payload worker.
//!
//! Storage owns its records. It knows nothing of the agent runtime or the wire
//! protocol: Core converts between these records and its own types, and
//! passes in the resolved home and any policy a repository needs.

pub mod database;
pub mod error;
pub mod fingerprint;
pub mod models;
pub mod payload;
pub mod repositories;
pub mod schema;
#[cfg(any(test, feature = "test-support"))]
pub mod test_home;
mod working_roots;

pub use database::Database;
pub use error::StorageError;
pub use working_roots::{ensure_workspace_paths, worktrees_root, WorkspacePaths};
