use ottam_protocol::ProjectID;
use serde_json::{json, Value};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreError {
    pub kind: &'static str,
    pub message: String,
    pub path: Option<String>,
    pub project_id: Option<String>,
    pub recoverable: bool,
}

impl CoreError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
            project_id: None,
            recoverable: false,
        }
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn with_project_id(mut self, project_id: &ProjectID) -> Self {
        self.project_id = Some(project_id.0.clone());
        self
    }

    pub fn recoverable(mut self, recoverable: bool) -> Self {
        self.recoverable = recoverable;
        self
    }

    pub fn data(&self) -> Value {
        let mut value = json!({
            "kind": self.kind,
            "recoverable": self.recoverable,
        });
        if let Some(object) = value.as_object_mut() {
            if let Some(path) = &self.path {
                object.insert("path".to_string(), Value::String(path.clone()));
            }
            if let Some(project_id) = &self.project_id {
                object.insert("projectID".to_string(), Value::String(project_id.clone()));
            }
        }
        value
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Git failures keep the kinds clients already match on, and every one stays
/// `recoverable: true`, as clients have always seen it.
impl From<ottam_git::GitError> for CoreError {
    fn from(error: ottam_git::GitError) -> Self {
        use ottam_git::GitErrorKind as Kind;
        let kind = match error.kind {
            Kind::CommandFailed => "gitCommandFailed",
            Kind::ExitedNonZero => "gitCommandExitedNonZero",
            Kind::Timeout => "gitTimeout",
            Kind::OutputLimitExceeded => "gitOutputLimitExceeded",
            Kind::PathRequired => "pathRequired",
            Kind::NotRepository => "notGitRepository",
            Kind::EmptyRoot => "emptyGitRoot",
            Kind::CanonicalizeFailed => "canonicalizeFailed",
            Kind::InvalidBaseRef => "worktreeInvalidBaseRef",
            Kind::InvalidRef => "gitInvalidRef",
            Kind::InvalidCommit => "gitInvalidCommit",
            Kind::AmbiguousCommit => "gitAmbiguousCommit",
            Kind::BranchCreateFailed => "worktreeCreateFailed",
            Kind::Busy => "gitBusy",
            Kind::LockFailed => "gitLockFailed",
            Kind::ProjectRootRequired => "projectRootRequired",
            Kind::BaseRefNotFound => "gitBaseRefNotFound",
            Kind::BaseUnavailable => "gitBaseUnavailable",
            Kind::NoMergeBase => "gitNoMergeBase",
            Kind::CommitNotFound => "gitCommitNotFound",
            Kind::DiffParseFailed => "diffParseFailed",
        };
        let translated = Self::new(kind, error.message).recoverable(true);
        match error.path {
            Some(path) => translated.with_path(path),
            None => translated,
        }
    }
}

impl std::error::Error for CoreError {}

/// A storage failure as the exit report Core sends before it stops, with its
/// unfiltered detail (see `StorageError::into_parts`).
pub(crate) fn storage_exit_error(
    error: crate::storage::StorageError,
) -> ottam_protocol::CoreExitError {
    let (kind, message, details) = error.into_parts();
    ottam_protocol::CoreExitError {
        kind: kind.into(),
        message,
        details,
    }
}

impl From<crate::storage::StorageError> for CoreError {
    fn from(error: crate::storage::StorageError) -> Self {
        Self::new(error.kind, error.message).recoverable(error.recoverable)
    }
}
