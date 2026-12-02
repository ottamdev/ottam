use crate::ids::ProjectSourceID;
use crate::worktree::WorktreeBaseBranch;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const METHOD_GIT_DIFF_SNAPSHOT: &str = "git.diffSnapshot";
pub const METHOD_GIT_LOG: &str = "git.log";
pub const METHOD_GIT_BRANCHES: &str = "git.branches";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitDiffSnapshotParams {
    #[serde(rename = "projectSourceID")]
    pub project_source_id: ProjectSourceID,
    /// What the snapshot compares. Omitted means `workingTree`.
    #[serde(default)]
    pub target: GitDiffTarget,
}

/// What a diff snapshot compares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GitDiffTarget {
    /// The working tree, staged changes, and untracked files against `HEAD`.
    #[default]
    WorkingTree,
    /// The working tree and untracked files against the merge base of an
    /// exact `refs/heads/…` or `refs/remotes/…` ref and `HEAD` (three-dot).
    /// Omitting `ref` uses the source's own base, as `git.branches` reports
    /// it in `baseRef` or `baseCommit`.
    Base {
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        base_ref: Option<String>,
    },
    /// One commit against its first parent (a root commit against nothing).
    Commit { sha: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitSourceParams {
    #[serde(rename = "projectSourceID")]
    pub project_source_id: ProjectSourceID,
}

pub type GitBranchesParams = GitSourceParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitLogParams {
    #[serde(rename = "projectSourceID")]
    pub project_source_id: ProjectSourceID,
    /// An exact `refs/heads/…` or `refs/remotes/…` ref. Omitted lists recent
    /// commits on `HEAD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
}

/// Commits on a source's `HEAD`, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitLogResult {
    /// True when `commits` are the latest commits on `HEAD` rather than
    /// `baseRef..HEAD`: no base was given, or the branch has no commits of
    /// its own.
    pub recent: bool,
    /// True when more commits exist than the cap returned.
    pub truncated: bool,
    pub commits: Vec<GitCommitSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitSummary {
    pub sha: String,
    pub subject: String,
    pub author_name: String,
    /// Author date, Unix milliseconds.
    pub authored_at: i64,
}

/// Branches a source can compare against, with the base it was cut from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitBranchesResult {
    /// Branch checked out in the source, or `None` when HEAD is detached or
    /// the repository has no commits yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    /// Short commit hash of HEAD when the source has a detached HEAD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached_head: Option<String>,
    /// Detected default branch's `refName`, when present in `branches`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch_ref: Option<String>,
    /// The source's own base, which a `base` diff target without a `ref`
    /// uses: a worktree's recorded base ref, else the default branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Set instead of `baseRef` when neither resolves and a worktree's base
    /// can only be named by the commit it was cut from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Branches to compare against, local first, then remote-tracking. The
    /// branch the source has checked out is left out.
    pub branches: Vec<WorktreeBaseBranch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffSnapshot {
    pub repo_path: String,
    pub branch: String,
    pub ahead: i64,
    pub behind: i64,
    pub additions: i64,
    pub deletions: i64,
    pub files: Vec<DiffFile>,
    pub untracked_files: Vec<String>,
    pub omitted_files: Vec<OmittedFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OmittedFile {
    pub path: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    pub additions: i64,
    pub deletions: i64,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub kind: String,
    pub header: String,
    pub old_start: i64,
    pub old_lines: i64,
    pub new_start: i64,
    pub new_lines: i64,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_line: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_line: Option<i64>,
    pub content: String,
}
