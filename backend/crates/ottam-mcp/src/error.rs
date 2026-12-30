use std::fmt;

/// Why an MCP request failed. The caller names each kind on its own
/// boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpErrorKind {
    /// Core is quitting, so no connection starts.
    ShuttingDown,
    /// A server's config cannot be used as given.
    InvalidServer,
    /// A stored server no longer decodes.
    InvalidStoredServer,
    /// No configured server has the id.
    ServerNotFound,
    /// The name is one of Ottam's own paths.
    ServerNameReserved,
    /// A sign-in was asked of a local server.
    ServerNotRemote,
    /// No workspace has the id.
    WorkspaceNotFound,
    /// A value marked secret is not in the secret store.
    SecretMissing,
    /// The secret store refused or could not answer.
    SecretStoreUnavailable,
    /// Import reads no setup of the harness named.
    ImportUnsupported,
    /// The setup to import from could not be found.
    ImportUnavailable,
    /// The file to import from is missing or not readable as config.
    ImportUnreadable,
    /// The sign-in was cancelled before the browser had its page.
    SignInCancelled,
    /// The server offers no sign-in Ottam can use, or Ottam cannot listen
    /// for one.
    SignInUnavailable,
    /// The server registers no clients itself, so the user must.
    ClientIdRequired,
    /// Another app holds the port sign-ins return to.
    RedirectPortInUse,
    /// Storage failed, with its own kind.
    Storage(&'static str),
}

/// A failed MCP request. The message may be shown to the user and never
/// carries a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpError {
    pub kind: McpErrorKind,
    pub message: String,
    /// Whether the user can fix it and try again.
    pub recoverable: bool,
}

impl McpError {
    pub fn new(kind: McpErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            recoverable: false,
        }
    }

    pub fn recoverable(mut self, recoverable: bool) -> Self {
        self.recoverable = recoverable;
        self
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

impl From<ottam_storage::StorageError> for McpError {
    fn from(error: ottam_storage::StorageError) -> Self {
        Self::new(McpErrorKind::Storage(error.kind), error.message).recoverable(error.recoverable)
    }
}
