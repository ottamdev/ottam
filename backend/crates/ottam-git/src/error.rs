use std::fmt;

/// Why a Git operation failed. A failure does not promise the repository is
/// as it was: a failing hook can leave a checkout registered, which the caller
/// cleans up. The caller names each kind on its own boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitErrorKind {
    /// `git` could not be started, waited for, or its output collected.
    CommandFailed,
    /// `git` exited with a status the operation does not accept.
    ExitedNonZero,
    /// `git` outlived its deadline and was killed.
    Timeout,
    /// `git` wrote more than the output cap and was killed.
    OutputLimitExceeded,
    /// An empty path was given for a repository to resolve.
    PathRequired,
    /// The path is not inside a Git repository.
    NotRepository,
    /// Git named an empty repository root.
    EmptyRoot,
    /// The repository root could not be canonicalized.
    CanonicalizeFailed,
    /// A base for a new branch is not an exact `refs/heads/…` or
    /// `refs/remotes/…` ref.
    InvalidBaseRef,
    /// A ref to compare against is not an exact `refs/heads/…` or
    /// `refs/remotes/…` ref.
    InvalidRef,
    /// A commit is not a 7 to 64 digit hex object name.
    InvalidCommit,
    /// A commit prefix names more than one object.
    AmbiguousCommit,
    /// Git refused to create a branch, and no branch has its name.
    BranchCreateFailed,
    /// Another Git command or removal holds the worktree's `HEAD.lock`.
    Busy,
    /// The worktree's `HEAD.lock` could not be written.
    LockFailed,
    /// An empty path was given for a diff.
    ProjectRootRequired,
    /// The base ref a diff or log names does not exist.
    BaseRefNotFound,
    /// There is no base to compare against.
    BaseUnavailable,
    /// The base and `HEAD` share no history.
    NoMergeBase,
    /// The commit a diff names does not exist.
    CommitNotFound,
    /// Git's diff output could not be parsed.
    DiffParseFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError {
    pub kind: GitErrorKind,
    pub message: String,
    /// The repository or worktree the failure concerns, when there is one.
    pub path: Option<String>,
}

impl GitError {
    pub fn new(kind: GitErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
        }
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}
