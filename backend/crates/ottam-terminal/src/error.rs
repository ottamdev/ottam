use ottam_protocol::ProjectID;
use std::fmt;

/// Why a terminal operation failed. Every failure leaves the terminal registry
/// usable, so a caller can retry or move on. The caller names each kind on its
/// own boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalErrorKind {
    /// The working directory does not resolve to a directory.
    CwdInvalid,
    /// The working directory resolves outside the terminal's working root.
    CwdOutsideWorkingRoot,
    /// A generated terminal id failed validation.
    IdInvalid,
    /// The PTY, its child, or its I/O could not be started.
    OpenFailed,
    /// No running session has this session id.
    UnknownSession,
    /// No session, running or completed, has this terminal id.
    NotFound,
    /// `terminal.write` data was not valid base64.
    WriteInvalid,
    /// The input could not be queued for the PTY.
    WriteFailed,
    /// The session's input queue is full: the program is not reading.
    InputBusy,
    /// The PTY rejected a resize.
    ResizeFailed,
    /// The session could not be removed.
    CloseFailed,
    /// The session list could not be read.
    ListFailed,
    /// The session metadata could not be updated.
    UpdateFailed,
    /// The session's scrollback could not be read.
    ReplayFailed,
    /// The session registry could not be read.
    RegistryFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalError {
    pub kind: TerminalErrorKind,
    pub message: String,
    /// The working directory the failure concerns, when there is one.
    pub path: Option<String>,
    /// The project whose terminal failed, when there is one.
    pub project_id: Option<ProjectID>,
}

impl TerminalError {
    pub fn new(kind: TerminalErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
            project_id: None,
        }
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub(crate) fn with_project_id(mut self, project_id: Option<&ProjectID>) -> Self {
        if let Some(project_id) = project_id {
            self.project_id = Some(project_id.clone());
        }
        self
    }
}

impl fmt::Display for TerminalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TerminalError {}
