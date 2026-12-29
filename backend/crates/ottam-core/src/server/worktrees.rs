//! Managed worktrees. Core cuts a branch off a project's primary checkout,
//! or a delegating parent's checkout, checks it out under
//! `$OTTAM_HOME/worktrees`, records it as a non-primary ProjectSource, and
//! removes it when the last conversation working in it goes, or the user or
//! a parent removes it.
//!
//! Creation is filesystem then database, undoing the checkout when the
//! transaction fails. Removal is database then filesystem: the archived row
//! is what owes the removal, so a failure is retried on the next launch.
//! A parent's removal is the exception, filesystem then database; shutdown
//! lets it and any checkout finish, and launch archives a source whose
//! folder is gone.

use super::chat::NewWorktreeSource;
use super::deferred::DeferredLane;
use super::request_params::{decode_params, InvalidParamsLog};
use super::responses::{core_error_response, error_response, success_response};
use super::{AgentServer, ConnectionId};
use crate::core_error::CoreError;
use crate::git::run_blocking;
use ottam_git::git;
use ottam_protocol::{
    ConversationCreateParams, ConversationID, ConversationListChangedParams, ProjectSourceID,
    ProtocolNotification, ProtocolRequest, RequestID, WorkingRootSelection, WorkspaceID,
    WorktreeRemoval, WorktreeRemoveResult, WorktreeSourceParams, WorktreeStatusResult,
    METHOD_CONVERSATION_LIST_CHANGED,
};
use ottam_storage::database::recorded_transaction;
use ottam_storage::models::{
    ConversationId, ManagedWorktree, ProjectId, ProjectSourceId, WorkspaceId,
};
use ottam_storage::repositories::{ProjectRepository, ReleasedWorktree, WorkspaceRepository};
use ottam_storage::{worktrees_root, Database, StorageError};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};

/// Worktree checkouts and removals run on their own lane: each can hold its
/// slot for as long as git takes to write or delete a tree.
pub(super) const WORKTREE_SLOTS: usize = 4;

/// How long shutdown waits for worktree work in flight, inside the client's
/// grace before SIGTERM (`super::TRANSCRIPT_DRAIN_TIMEOUT`'s note).
const WORKTREE_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Words of the first message a branch name keeps.
const BRANCH_WORDS: usize = 4;
const BRANCH_WORDS_MAX_CHARS: usize = 32;
/// Tries at a free branch and directory name before giving up.
const NAME_ATTEMPTS: usize = 8;

/// Branches Core makes for its worktrees, `ottam/<name>`. Pickers list them
/// after the user's own.
pub(super) const MANAGED_BRANCH_PREFIX: &str = "ottam/";

/// Where removal keeps a worktree's unbranched commits: `ottam/<name>` keeps
/// them under `refs/ottam/removed/<name>`.
fn recovery_ref(branch: &str) -> String {
    let name = branch.strip_prefix(MANAGED_BRANCH_PREFIX).unwrap_or(branch);
    format!("refs/ottam/removed/{name}")
}

/// A checkout Core made and has not recorded yet.
pub(super) struct CreatedCheckout {
    pub canonical_path: String,
    pub primary_path: String,
    pub worktree: ManagedWorktree,
}

/// What a new worktree's branch starts from.
#[derive(Debug, Clone, Copy)]
pub(super) enum CheckoutBase<'a> {
    /// An exact `refs/heads/…` or `refs/remotes/…` ref the user picked.
    Ref(&'a str),
    /// Where the checkout at this path stands: the branch it is on, which
    /// Review then compares against, or its commit when HEAD is detached.
    /// The primary checkout's, or a delegating parent's own worktree.
    HeadOf(&'a str),
}

/// `git worktree add` a new `ottam/<words>-<hex>` branch off `base` into
/// `$OTTAM_HOME/worktrees/<project>/<words>-<hex>`.
/// `taken` is every path and branch a worktree row of the project holds,
/// archived or not: a name is never handed out twice.
pub(super) fn create_checkout(
    home: &Path,
    project_name: &str,
    primary_path: &str,
    taken: &(Vec<String>, Vec<String>),
    message: Option<&str>,
    base: CheckoutBase<'_>,
) -> Result<CreatedCheckout, CoreError> {
    let (base_ref, head_path) = match base {
        CheckoutBase::Ref(reference) => (Some(reference), primary_path),
        CheckoutBase::HeadOf(path) => (None, path),
    };
    // Before anything touches the disk, so a missing ref or repository with no
    // commits leaves nothing behind. Without an explicit base, the branch the
    // checkout is on is what Review later compares against; its commit is
    // read from that ref, which every worktree of the repository shares, so
    // the two always agree.
    let reference = match base_ref {
        Some(reference) => Some(reference.to_string()),
        None => git::current_branch_ref(head_path)?,
    };
    let resolved = match reference.as_deref() {
        Some(reference) => git::resolve_commit(primary_path, reference)?,
        None => None,
    };
    let (recorded_base_ref, base_commit) = match (base_ref, reference, resolved) {
        (_, Some(reference), Some(commit)) => (Some(reference), commit),
        (Some(reference), _, _) => {
            return Err(CoreError::new(
                "worktreeBaseRefNotFound",
                format!("The base branch “{reference}” was not found in this repository."),
            )
            .with_path(primary_path)
            .recoverable(true))
        }
        // A detached HEAD, or a branch that moved away between the reads.
        (None, _, _) => (
            None,
            git::head_commit(head_path)?.ok_or_else(|| {
                CoreError::new(
                    "worktreeNoCommits",
                    "This repository has no commits yet. Make a first commit, then start a worktree chat.",
                )
                .with_path(head_path)
                .recoverable(true)
            })?,
        ),
    };
    let words = slug(message.unwrap_or_default(), "chat");
    let project_dir = worktrees_root(home).join(slug(project_name, "project"));
    std::fs::create_dir_all(&project_dir).map_err(|error| {
        CoreError::new(
            "worktreeCreateFailed",
            format!("could not create the worktrees folder: {error}"),
        )
        .with_path(project_dir.to_string_lossy())
        .recoverable(true)
    })?;
    // Git records the path it is given; a canonical one is what the source
    // row stores and what removal later names.
    let project_dir = std::fs::canonicalize(&project_dir).map_err(|error| {
        CoreError::new(
            "worktreeCreateFailed",
            format!("could not resolve the worktrees folder: {error}"),
        )
        .recoverable(true)
    })?;
    // A symlinked project folder would put the checkout where removal
    // refuses to go.
    if !is_managed_path(home, &project_dir) {
        return Err(CoreError::new(
            "worktreeCreateFailed",
            "the project's worktrees folder resolves outside Ottam's worktrees folder",
        )
        .with_path(project_dir.to_string_lossy())
        .recoverable(true));
    }
    let mut outcome = Err(CoreError::new(
        "worktreeNameTaken",
        "Ottam could not find a free branch name for the worktree",
    )
    .recoverable(true));
    for _ in 0..NAME_ATTEMPTS {
        let name = format!("{words}-{}", random_suffix());
        let branch = format!("{MANAGED_BRANCH_PREFIX}{name}");
        let path = project_dir.join(&name);
        if taken.0.iter().any(|held| Path::new(held) == path)
            || taken.1.contains(&branch)
            || git::branch_commit(primary_path, &branch)?.is_some()
        {
            continue;
        }
        // Claims the name: a concurrent create that drew it too fails here
        // and draws again, so what this attempt later discards is its own.
        // Git checks out into an empty folder. The project folder is never
        // removed, so no concurrent removal takes it out from under this.
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                outcome = Err(CoreError::new(
                    "worktreeCreateFailed",
                    format!("could not create the worktree folder: {error}"),
                )
                .with_path(path.to_string_lossy())
                .recoverable(true));
                break;
            }
        }
        let created = CreatedCheckout {
            canonical_path: path.to_string_lossy().into_owned(),
            primary_path: primary_path.to_string(),
            worktree: ManagedWorktree {
                branch: branch.clone(),
                base_commit: base_commit.clone(),
                base_ref: recorded_base_ref.clone(),
            },
        };
        // Claims the branch the same way: another writer that made it since
        // the check keeps it, and this attempt draws again.
        match git::create_branch(primary_path, &branch, &base_commit) {
            Ok(true) => {}
            Ok(false) => {
                let _ = std::fs::remove_dir(&path);
                continue;
            }
            Err(error) => {
                let _ = std::fs::remove_dir(&path);
                outcome = Err(error.into());
                break;
            }
        }
        outcome = match git::worktree_add(primary_path, &path, &branch) {
            Ok(()) => Ok(created),
            Err(error) => {
                // This attempt claimed both the folder and the branch, so
                // what exists now is its own: a failing post-checkout hook or
                // the timeout leaves the checkout registered.
                discard_checkout(&created);
                Err(error.into())
            }
        };
        break;
    }
    outcome
}

/// Undo a checkout whose conversation was never recorded, or that
/// `git worktree add` left half made.
pub(super) fn discard_checkout(created: &CreatedCheckout) {
    let path = PathBuf::from(&created.canonical_path);
    if path.exists() && git::worktree_remove(&created.primary_path, &path).is_err() {
        if let Err(error) = std::fs::remove_dir_all(&path) {
            tracing::warn!(%error, "an unrecorded worktree was not removed");
        }
    }
    if let Err(error) = git::worktree_prune(&created.primary_path).map_err(CoreError::from) {
        tracing::warn!(kind = error.kind, "git worktree prune failed");
    }
    if let Err(error) = git::delete_branch_if_unchanged(
        &created.primary_path,
        &created.worktree.branch,
        &created.worktree.base_commit,
    )
    .map_err(CoreError::from)
    {
        tracing::warn!(
            kind = error.kind,
            "an unrecorded worktree's branch was not deleted"
        );
    }
}

/// What a removal may do to what is in the folder.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RemovalMode<'a> {
    /// The user confirmed after seeing the folder's status, or the source is
    /// archived and owes it: remove the folder whatever it holds.
    Confirmed,
    /// A parent agent's removal, before anything is archived. Under the
    /// worktree's HEAD lock the parent's checkout at `parent_path` must hold
    /// every commit, and Git checks the folder as it removes it, refusing
    /// anything uncommitted. A refusal writes nothing, and nothing falls back
    /// to deleting the folder.
    Checked { parent_path: &'a str },
}

/// Remove a worktree's directory, then its branch when it has no commits
/// of its own. Never touches a path outside `$OTTAM_HOME/worktrees`.
/// The flag says the removal is settled: its folder went and its branch was
/// decided, so no later launch owes it anything.
pub(super) fn remove_checkout(
    home: &Path,
    released: &ReleasedWorktree,
    mode: RemovalMode<'_>,
) -> (WorktreeRemoval, bool) {
    let path = PathBuf::from(&released.source.canonical_path);
    let primary = released
        .primary_path
        .as_deref()
        .filter(|primary| Path::new(primary).is_dir());
    let mut removal = WorktreeRemoval {
        project_source_id: ProjectSourceID(released.source.id.to_string()),
        branch: released.worktree.branch.clone(),
        path: released.source.canonical_path.clone(),
        removed: false,
        branch_kept: true,
        message: None,
    };
    let mut kept_ref = None;
    // A folder Core cannot look up (an untraversable parent) is not gone.
    let present = match path.try_exists() {
        Ok(present) => present,
        Err(error) => {
            tracing::warn!(%error, "a worktree folder could not be looked up");
            removal.message = Some(format!("{error}. Ottam tries again on its next launch."));
            return (removal, false);
        }
    };
    if present {
        if !is_managed_path(home, &path) {
            tracing::warn!("a worktree path outside Ottam's home was not removed");
            removal.message =
                Some("Ottam removes only worktrees it made in its own folder.".into());
            return (removal, false);
        }
        let checked = matches!(mode, RemovalMode::Checked { .. });
        if checked && primary.is_none() {
            removal.message = Some(
                "The project's checkout is gone, so Git cannot check the worktree before \
                 removing it."
                    .into(),
            );
            return (removal, false);
        }
        // Right before the folder goes, so a commit made after the user
        // confirmed is kept too; the HEAD lock, held until this block ends,
        // fails any commit a straggler (a subagent outliving its run) tries
        // after the read. With the project's checkout gone there is no
        // repository left to keep it in. A folder a failed removal already
        // emptied of its `.git` has no HEAD left to keep.
        let _head_lock = if let RemovalMode::Checked { parent_path } = mode {
            match git::lock_merged_head(
                &released.source.canonical_path,
                &released.worktree.branch,
                parent_path,
            )
            .map_err(CoreError::from)
            {
                Ok((lock, true)) => Some(lock),
                Ok((_, false)) => {
                    removal.message = Some(
                        "It has commits your checkout does not contain; one may have landed \
                         after the check."
                            .into(),
                    );
                    return (removal, false);
                }
                Err(error) => {
                    tracing::warn!(kind = error.kind, "a worktree's commits were not checked");
                    removal.message = Some(format!(
                        "Ottam could not check its commits: {}",
                        error.message
                    ));
                    return (removal, false);
                }
            }
        } else if primary.is_some() && path.join(".git").exists() {
            let reference = recovery_ref(&released.worktree.branch);
            match git::keep_unbranched_head(&released.source.canonical_path, &reference)
                .map_err(CoreError::from)
            {
                Ok((lock, kept)) => {
                    kept_ref = kept;
                    Some(lock)
                }
                Err(error) => {
                    tracing::warn!(
                        kind = error.kind,
                        "a worktree's unbranched commits were not checked"
                    );
                    removal.message = Some(
                        "Ottam could not check the worktree for commits no branch holds, so it kept the folder. \
                         Ottam tries again on its next launch."
                            .into(),
                    );
                    return (removal, false);
                }
            }
        } else {
            None
        };
        if let (true, Some(primary)) = (checked, primary) {
            if let Err(error) = git::worktree_remove_clean(primary, &path).map_err(CoreError::from)
            {
                tracing::info!(
                    kind = error.kind,
                    "git kept a worktree a parent asked to remove"
                );
                removal.message = Some(checked_refusal(&error.message));
                return (removal, false);
            }
        }
        let removed_by_git = checked
            || primary.is_some_and(|primary| {
                git::worktree_remove(primary, &path)
                    .map_err(CoreError::from)
                    .inspect_err(|error| {
                        tracing::warn!(
                            kind = error.kind,
                            "git worktree remove failed; deleting the folder"
                        )
                    })
                    .is_ok()
            });
        if !removed_by_git {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {}
                // Git deleted the folder, then failed to unregister it.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(%error, "a worktree folder was not removed");
                    // The app quotes this after the path; the retry promise is
                    // Core's to make, since only Core knows the row owes it.
                    removal.message =
                        Some(format!("{error}. Ottam tries again on its next launch."));
                    return (removal, false);
                }
            }
        }
    }
    removal.removed = true;
    let Some(primary) = primary else {
        removal.message =
            Some("The project's checkout is gone, so its branch was left alone.".into());
        return (removal, false);
    };
    if let Err(error) = git::worktree_prune(primary).map_err(CoreError::from) {
        // Its stale registration still holds the branch checked out, so the
        // removal stays owed rather than settling with the branch kept.
        tracing::warn!(kind = error.kind, "git worktree prune failed");
        removal.message = Some(
            "Git could not forget the worktree yet, so its branch is kept for now. \
             Ottam tries again on its next launch."
                .into(),
        );
        return (removal, false);
    }
    match git::delete_branch_if_unchanged(
        primary,
        &released.worktree.branch,
        &released.worktree.base_commit,
    )
    .map_err(CoreError::from)
    {
        Ok(kept) => removal.branch_kept = kept,
        Err(error) => {
            tracing::warn!(kind = error.kind, "a worktree branch was not checked");
            removal.message = Some(format!("The branch was kept: {}", error.message));
            return (removal, false);
        }
    }
    if let Some(reference) = kept_ref {
        removal.message = Some(format!(
            "Commits no branch held are kept under {reference}."
        ));
    }
    (removal, true)
}

/// Why Git kept a worktree in a checked removal, for the parent to read.
fn checked_refusal(git_message: &str) -> String {
    if git_message.contains("modified or untracked") {
        "It has uncommitted or untracked files.".into()
    } else if git_message.contains("locked") {
        "It is locked.".into()
    } else if git_message.contains("submodules") {
        "It contains submodules.".into()
    } else {
        format!("Git did not remove it: {git_message}")
    }
}

/// Whether `path` resolves to a folder inside `$OTTAM_HOME/worktrees`.
/// Create, remove and project opening all ask, so Core never records a
/// checkout it would later refuse to remove.
pub(super) fn is_managed_path(home: &Path, path: &Path) -> bool {
    worktrees_root(home)
        .canonicalize()
        .ok()
        .zip(path.canonicalize().ok())
        .is_some_and(|(root, path)| path.starts_with(&root) && path != root)
}

/// A folder under `$OTTAM_HOME/worktrees` belongs to a conversation, recorded
/// or not (a removal still owed, a crash mid-create), so it never opens as a
/// project.
pub(super) fn refuse_managed_project_path(
    home: &Path,
    canonical_path: &str,
) -> Result<(), CoreError> {
    if is_managed_path(home, Path::new(canonical_path)) {
        return Err(CoreError::new(
            "managedWorktreePath",
            "this folder is a worktree Ottam made for a conversation; open that conversation instead",
        )
        .recoverable(true));
    }
    Ok(())
}

/// What a Core that exited mid-operation left, settled before serving.
///
/// An active source whose folder is gone (a parent's removal Git finished
/// and Core never archived, or a folder deleted by hand) cannot run, so it is
/// archived: its conversations read as detached. No one confirmed removing
/// the folder, so the row is settled as it is archived and never owes one:
/// a folder that comes back is left alone. Its branch is deleted once, here,
/// if unchanged. Only a path inside this home's worktrees folder counts, so a
/// moved or restored home archives nothing.
///
/// A folder there that no row holds is a checkout Core never recorded, or
/// was never Core's: nothing proves which, so it is only counted, never
/// removed.
pub(super) async fn reconcile_on_launch(database: &Database) {
    let sources = database
        .run("worktree.launchSources", |connection| {
            ProjectRepository::worktree_sources(connection)
        })
        .await;
    let sources = match sources {
        Ok(sources) => sources,
        Err(error) => {
            tracing::warn!(
                kind = error.kind,
                "worktree sources were not listed at launch"
            );
            return;
        }
    };
    let home = database.home().to_path_buf();
    let scanned = run_blocking("worktreeLaunchScan", move || {
        Ok(scan_on_launch(&home, &sources))
    })
    .await;
    let Ok((missing, unrecorded)) = scanned else {
        return;
    };
    if unrecorded > 0 {
        tracing::warn!(
            unrecorded,
            "worktree folders no conversation records were left in place"
        );
    }
    for source_id in missing {
        let archived = database
            .run("worktree.archiveMissing", move |connection| {
                recorded_transaction(connection, "worktree.archiveMissing", |connection| {
                    let now = chrono::Utc::now();
                    let (released, archived) =
                        ProjectRepository::archive_worktree_source_in_transaction(
                            connection, &source_id, now,
                        )?;
                    if archived {
                        ProjectRepository::mark_worktree_cleaned(connection, &source_id, now)?;
                    }
                    Ok(archived.then_some(released))
                })
            })
            .await;
        let released = match archived {
            Ok(Some(released)) => released,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    kind = error.kind,
                    "a worktree whose folder was gone was not archived"
                );
                continue;
            }
        };
        tracing::info!("archived a worktree whose folder was gone");
        let _ = run_blocking("worktreeLaunchBranch", move || {
            delete_unchanged_branch(&released);
            Ok(())
        })
        .await;
    }
}

/// Forget a gone folder's registration, then delete its branch if it is
/// still at its base and nothing has it checked out.
fn delete_unchanged_branch(released: &ReleasedWorktree) {
    let Some(primary) = released
        .primary_path
        .as_deref()
        .filter(|primary| Path::new(primary).is_dir())
    else {
        return;
    };
    if let Err(error) = git::worktree_prune(primary).map_err(CoreError::from) {
        tracing::warn!(kind = error.kind, "git worktree prune failed");
        return;
    }
    if let Err(error) = git::delete_branch_if_unchanged(
        primary,
        &released.worktree.branch,
        &released.worktree.base_commit,
    )
    .map_err(CoreError::from)
    {
        tracing::warn!(
            kind = error.kind,
            "a gone worktree's branch was not checked"
        );
    }
}

/// Active sources whose folder is gone, and how many folders under the
/// worktrees root no source holds.
fn scan_on_launch(
    home: &Path,
    sources: &[ottam_storage::models::ProjectSource],
) -> (Vec<ProjectSourceId>, usize) {
    // A worktrees folder that is gone takes every checkout with it; one
    // that cannot be looked up proves nothing gone.
    let root = match worktrees_root(home).canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match home.canonicalize() {
            Ok(home) => worktrees_root(&home),
            Err(_) => return (Vec::new(), 0),
        },
        Err(_) => return (Vec::new(), 0),
    };
    let missing = sources
        .iter()
        .filter(|source| source.archived_at.is_none())
        .filter(|source| {
            let path = Path::new(&source.canonical_path);
            // A folder Core cannot look up is not gone.
            path.starts_with(&root) && path != root && matches!(path.try_exists(), Ok(false))
        })
        .map(|source| source.id)
        .collect();
    let recorded = sources
        .iter()
        .map(|source| Path::new(&source.canonical_path))
        .collect::<std::collections::HashSet<_>>();
    let unrecorded = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|project| project.file_type().is_ok_and(|kind| kind.is_dir()))
        .flat_map(|project| {
            std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter(|checkout| checkout.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|checkout| !recorded.contains(checkout.path().as_path()))
        .count();
    (missing, unrecorded)
}

/// Retry the removals archived worktrees still owe: a directory that
/// survived a failed removal or a quit mid-removal, or a branch left after
/// its folder went.
pub(super) async fn retry_owed_removals(database: Database) {
    let owed = database
        .run("worktree.owedRemovals", |connection| {
            ProjectRepository::archived_worktree_sources(connection)
        })
        .await;
    let owed = match owed {
        Ok(owed) => owed,
        Err(error) => {
            tracing::warn!(kind = error.kind, "owed worktree removals were not listed");
            return;
        }
    };
    let home = database.home().to_path_buf();
    for released in owed {
        // A folder that cannot be looked up counts as left.
        let folder_left = Path::new(&released.source.canonical_path)
            .try_exists()
            .unwrap_or(true);
        // With the folder gone only the branch can be owed, and that needs
        // the project's checkout. Deleting it is a no-op once done.
        if !folder_left && released.primary_path.is_none() {
            continue;
        }
        let home = home.clone();
        let removal = run_blocking("worktreeRemove", move || {
            Ok(remove_checkout(&home, &released, RemovalMode::Confirmed))
        })
        .await;
        match removal {
            Ok((removal, settled)) => {
                if folder_left {
                    tracing::info!(
                        removed = removal.removed,
                        "retried an owed worktree removal"
                    );
                }
                record_settled(&database, &removal, settled).await;
            }
            Err(error) => tracing::warn!(kind = error.kind, "an owed worktree removal failed"),
        }
    }
}

/// Marks a removal whose folder went and whose branch was decided, so no
/// later launch retries it against a branch someone made since.
async fn record_settled(database: &Database, removal: &WorktreeRemoval, settled: bool) {
    if !settled {
        return;
    }
    let Ok(source_id) = ProjectSourceId::try_from(removal.project_source_id.0.as_str()) else {
        return;
    };
    let marked = database
        .run("worktree.cleaned", move |connection| {
            ProjectRepository::mark_worktree_cleaned(connection, &source_id, chrono::Utc::now())
        })
        .await;
    if let Err(error) = marked {
        tracing::warn!(
            kind = error.kind,
            "a settled worktree removal was not recorded"
        );
    }
}

/// Remove released worktrees' folders and branches, recording each that
/// settled. A failed task leaves every one owed to the next launch.
async fn remove_released(
    home: PathBuf,
    database: Database,
    released: Vec<ReleasedWorktree>,
) -> Vec<WorktreeRemoval> {
    let owed = released.clone();
    let removals = run_blocking("worktreeRemove", move || {
        Ok(released
            .iter()
            .map(|released| remove_checkout(&home, released, RemovalMode::Confirmed))
            .collect::<Vec<_>>())
    })
    .await;
    match removals {
        Ok(removals) => {
            for (removal, settled) in &removals {
                record_settled(&database, removal, *settled).await;
            }
            removals.into_iter().map(|(removal, _)| removal).collect()
        }
        // The rows are archived already, so the folders are owed.
        Err(error) => {
            tracing::warn!(kind = error.kind, "the worktree removal task failed");
            let retry = format!("{}. Ottam tries again on its next launch.", error.message);
            owed.iter()
                .map(|released| owed_removal(released, &retry))
                .collect()
        }
    }
}

/// What a checkout needs from storage.
pub(super) struct CheckoutInputs {
    pub project_name: String,
    pub primary_path: String,
    pub taken: (Vec<String>, Vec<String>),
}

/// The project's name, its primary checkout and the worktree names already
/// taken, for a project that is an active member of the workspace.
pub(super) async fn checkout_inputs(
    database: &Database,
    workspace_id: WorkspaceId,
    project_id: ProjectId,
) -> Result<CheckoutInputs, CoreError> {
    database
        .run("worktree.base", move |connection| {
            let membership =
                WorkspaceRepository::membership(connection, &workspace_id, &project_id)?;
            if membership.removed_at.is_some() {
                return Err(StorageError::new(
                    "storageConstraint",
                    "the selected Project is not an active member of the Workspace",
                )
                .recoverable(true));
            }
            let project = ProjectRepository::get_project(connection, &project_id)?;
            let primary = ProjectRepository::primary_source(connection, &project_id)?;
            let taken = ProjectRepository::worktree_names_in_use(connection, &project_id)?;
            Ok(CheckoutInputs {
                project_name: project.display_name,
                primary_path: primary.canonical_path,
                taken,
            })
        })
        .await
        .map_err(CoreError::from)
}

fn worktree_removing() -> CoreError {
    CoreError::new("worktreeRemoving", "this worktree is being removed").recoverable(true)
}

fn worktree_busy() -> CoreError {
    CoreError::new(
        "worktreeBusy",
        "Ottam is busy creating or removing other worktrees. Try again in a moment.",
    )
    .recoverable(true)
}

/// Worktree work the dispatcher does for others, since it owns what a
/// removal must also close: terminals and cached roots.
pub(in crate::server) enum WorktreeCommand {
    /// A parent removes a worktree only `conversation` works in, which must
    /// not be working. Git removes the folder first, refusing anything
    /// uncommitted; the source is archived only after that succeeds, so a
    /// refusal leaves everything as it was.
    RemoveSole {
        request: SoleRemoval,
        reply: oneshot::Sender<Result<WorktreeRemoval, CoreError>>,
    },
    /// Git's part of a [`Self::RemoveSole`] finished.
    FinishSole {
        workspace_id: WorkspaceID,
        released: Box<ReleasedWorktree>,
        removal: WorktreeRemoval,
        settled: bool,
        /// [`SoleRemoval::mark`], dropped once this is settled.
        mark: Box<dyn RemovalMark>,
        reply: oneshot::Sender<Result<WorktreeRemoval, CoreError>>,
    },
}

/// What a parent asks to remove: the worktree only `conversation` works in,
/// whose commits the parent's checkout at `parent_path` must all hold.
pub(in crate::server) struct SoleRemoval {
    pub workspace_id: WorkspaceID,
    pub source_id: ProjectSourceId,
    pub conversation: ConversationId,
    pub parent_path: String,
    /// What the caller keeps in place while the removal runs, as
    /// delegation's folder mark: dropped once the removal is settled, or
    /// refused or abandoned before Git starts, whether or not the caller
    /// still waits.
    pub mark: Box<dyn RemovalMark>,
}

/// Delegation's folder mark, carried with a parent's removal
/// ([`SoleRemoval::mark`]).
pub(in crate::server) trait RemovalMark: Send {
    /// Git removed the folder; called before the mark drops, so it can tell
    /// a removal that kept the folder from one that did not.
    fn folder_removed(&mut self);
}

/// Worktrees for work that runs beside the dispatcher, as delegation does.
/// Checkouts share the dispatcher's lane, so they count against the same
/// slots its requests do; removals go through the dispatcher itself.
#[derive(Clone)]
pub(in crate::server) struct WorktreeHost {
    lane: DeferredLane,
    database: Database,
    commands: mpsc::UnboundedSender<WorktreeCommand>,
}

/// A checkout made for a caller, which holds its lane slot until the
/// checkout is recorded or discarded.
pub(in crate::server) struct HeldCheckout {
    pub created: CreatedCheckout,
    _slot: OwnedSemaphorePermit,
}

impl WorktreeHost {
    pub(super) fn new(
        lane: DeferredLane,
        database: Database,
        commands: mpsc::UnboundedSender<WorktreeCommand>,
    ) -> Self {
        Self {
            lane,
            database,
            commands,
        }
    }

    /// Cut a worktree of `project_id` from where the checkout at
    /// `head_path` stands. Fails at once when the lane is full.
    pub(in crate::server) async fn checkout(
        &self,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        head_path: String,
        message: String,
    ) -> Result<HeldCheckout, CoreError> {
        let slot = self.lane.try_acquire().map_err(|()| worktree_busy())?;
        let CheckoutInputs {
            project_name,
            primary_path,
            taken,
        } = checkout_inputs(&self.database, workspace_id, project_id).await?;
        let home = self.database.home().to_path_buf();
        let created = run_blocking("worktreeAdd", move || {
            create_checkout(
                &home,
                &project_name,
                &primary_path,
                &taken,
                Some(&message),
                CheckoutBase::HeadOf(&head_path),
            )
        })
        .await?;
        Ok(HeldCheckout {
            created,
            _slot: slot,
        })
    }

    /// Undo a checkout whose conversation was never recorded.
    pub(in crate::server) async fn discard(&self, held: HeldCheckout) {
        let _ = run_blocking("worktreeDiscard", move || {
            discard_checkout(&held.created);
            Ok(())
        })
        .await;
    }

    /// Remove a worktree only `conversation` works in, as `worktree.remove`
    /// does, leaving the conversation detached.
    pub(in crate::server) async fn remove_sole(
        &self,
        request: SoleRemoval,
    ) -> Result<WorktreeRemoval, CoreError> {
        let (reply, answer) = oneshot::channel();
        let unavailable =
            || CoreError::new("worktreeRemoveFailed", "Ottam is shutting down").recoverable(true);
        self.commands
            .send(WorktreeCommand::RemoveSole { request, reply })
            .map_err(|_| unavailable())?;
        answer.await.map_err(|_| unavailable())?
    }
}

/// Lowercase ASCII words joined by `-`, for a branch or folder name.
fn slug(text: &str, fallback: &str) -> String {
    let mut slug = String::new();
    for word in text
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(BRANCH_WORDS)
    {
        let word = word.to_ascii_lowercase();
        if !slug.is_empty() && slug.len() + 1 + word.len() > BRANCH_WORDS_MAX_CHARS {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.extend(word.chars().take(BRANCH_WORDS_MAX_CHARS));
    }
    if slug.is_empty() {
        fallback.to_string()
    } else {
        slug
    }
}

/// Four hex digits from a v7 UUID's random tail.
fn random_suffix() -> String {
    let simple = uuid::Uuid::now_v7().simple().to_string();
    simple[simple.len() - 4..].to_string()
}

fn invalid_id(kind: &'static str) -> CoreError {
    CoreError::new(kind, "the request names an unknown id").recoverable(true)
}

impl AgentServer {
    /// `conversation.create` with `createWorktree`: resolve the primary
    /// checkout inline, then check out and record off the dispatcher.
    pub(super) async fn handle_worktree_conversation_create(
        &mut self,
        origin: ConnectionId,
        request_id: RequestID,
        params: ConversationCreateParams,
    ) -> Option<Value> {
        let WorkingRootSelection::Project { project_id, .. } = &params.working_root else {
            return Some(core_error_response(
                request_id,
                -32000,
                CoreError::new(
                    "worktreeNeedsProject",
                    "a worktree conversation needs a project working root",
                )
                .recoverable(true),
            ));
        };
        let (Ok(workspace_id), Ok(project_id)) = (
            WorkspaceId::try_from(params.workspace_id.0.as_str()),
            ProjectId::try_from(project_id.0.as_str()),
        ) else {
            return Some(core_error_response(
                request_id,
                -32000,
                invalid_id("invalidID"),
            ));
        };
        let CheckoutInputs {
            project_name,
            primary_path,
            taken,
        } = match checkout_inputs(&self.database, workspace_id, project_id).await {
            Ok(inputs) => inputs,
            Err(error) => return Some(core_error_response(request_id, -32000, error)),
        };
        let chat = self.chat_service(&params.workspace_id);
        let home = self.database.home().to_path_buf();
        let Some(lane) = self.worktree_lane.as_mut() else {
            return Some(error_response(
                request_id,
                -32000,
                "deferred request runtime is unavailable",
            ));
        };
        let id = request_id.clone();
        let spawned = lane.spawn(origin, async move {
            let message = params.message.as_ref().map(|message| message.body.clone());
            let base_ref = params.worktree_base_ref.clone();
            let created = run_blocking("worktreeAdd", move || {
                create_checkout(
                    &home,
                    &project_name,
                    &primary_path,
                    &taken,
                    message.as_deref(),
                    base_ref
                        .as_deref()
                        .map_or(CheckoutBase::HeadOf(&primary_path), CheckoutBase::Ref),
                )
            })
            .await;
            let created = match created {
                Ok(created) => created,
                Err(error) => {
                    tracing::warn!(kind = error.kind, "worktree checkout failed");
                    return core_error_response(id, -32000, error);
                }
            };
            let recorded = chat
                .create_conversation(
                    params.working_root,
                    params.context_project_ids,
                    params.title,
                    params.message,
                    Some(NewWorktreeSource {
                        canonical_path: created.canonical_path.clone(),
                        worktree: created.worktree.clone(),
                    }),
                    None,
                )
                .await;
            match recorded {
                Ok(result) => {
                    tracing::info!(
                        workspace_id = %params.workspace_id.0,
                        conversation_id = %result.conversation.conversation.conversation_id.0,
                        "worktree conversation created"
                    );
                    success_response(id, result)
                }
                Err(error) => {
                    tracing::warn!(kind = error.kind, "worktree conversation was not recorded");
                    let _ = run_blocking("worktreeDiscard", move || {
                        discard_checkout(&created);
                        Ok(())
                    })
                    .await;
                    core_error_response(id, -32000, error)
                }
            }
        });
        if spawned.is_err() {
            return Some(error_response(
                request_id,
                -32002,
                "worktree concurrency limit reached",
            ));
        }
        None
    }

    /// Close what works in released worktrees, then remove their folders off
    /// the dispatcher and answer with every removal.
    pub(super) fn finish_worktree_release<F>(
        &mut self,
        origin: ConnectionId,
        request_id: RequestID,
        released: Vec<ReleasedWorktree>,
        respond: F,
    ) -> Option<Value>
    where
        F: FnOnce(RequestID, Vec<WorktreeRemoval>) -> Value + Send + 'static,
    {
        self.forget_released(&released);
        if released.is_empty() {
            return Some(respond(request_id, Vec::new()));
        }
        let owed = |released: &[ReleasedWorktree]| {
            let busy =
                "Ottam was busy with other worktrees and removes this one on its next launch.";
            released
                .iter()
                .map(|worktree| owed_removal(worktree, busy))
                .collect()
        };
        // The archived rows still owe their removals; the next launch
        // retries them rather than this holding the dispatcher.
        let Some(lane) = self.worktree_lane.as_mut() else {
            return Some(respond(request_id, owed(&released)));
        };
        let Ok(permit) = lane.try_admit() else {
            return Some(respond(request_id, owed(&released)));
        };
        let (home, database) = (self.database.home().to_path_buf(), self.database.clone());
        let id = request_id.clone();
        lane.spawn_admitted(origin, permit, async move {
            respond(id, remove_released(home, database, released).await)
        });
        None
    }

    /// Terminals and cached roots on released worktrees, in every workspace:
    /// the sources are archived for all of them.
    fn forget_released(&mut self, released: &[ReleasedWorktree]) {
        for worktree in released {
            let source_id = ProjectSourceID(worktree.source.id.to_string());
            if let Some(terminals) = self.terminal_manager.as_mut() {
                terminals.close_source_terminals(&source_id);
            }
            self.source_roots.remove(&source_id);
        }
    }

    /// Archive a worktree's source so every conversation on it reads as
    /// detached, then stop their runs.
    async fn archive_worktree(
        &mut self,
        workspace_id: &WorkspaceID,
        source_id: ProjectSourceId,
    ) -> Result<ReleasedWorktree, CoreError> {
        let (released, archived, conversations) = self
            .database
            .run("worktree.remove", move |connection| {
                recorded_transaction(connection, "worktree.remove", |connection| {
                    let conversations =
                        ProjectRepository::conversations_on_source(connection, &source_id)?;
                    let (released, archived) =
                        ProjectRepository::archive_worktree_source_in_transaction(
                            connection,
                            &source_id,
                            chrono::Utc::now(),
                        )?;
                    Ok((released, archived, conversations))
                })
            })
            .await?;
        // Removed before: what is still owed, the next launch retries. Doing
        // it again here could reach a checkout that reused the path.
        if !archived {
            return Err(
                CoreError::new("worktreeUnavailable", "the worktree has been removed")
                    .recoverable(true),
            );
        }
        let conversations = conversations
            .into_iter()
            .map(|id| ConversationID(id.to_string()))
            .collect::<Vec<_>>();
        // In every workspace: conversation ids are global, and so is the
        // archived source.
        if let Some(bridge) = self.agent_bridge.as_ref() {
            bridge.cancel_conversations_runs(&conversations).await;
        }
        tracing::info!(conversations = conversations.len(), "worktree archived");
        // The conversations now read as detached.
        if let Some(outbound) = self.transcript_outbound.as_ref() {
            let notification = ProtocolNotification::new(
                METHOD_CONVERSATION_LIST_CHANGED,
                ConversationListChangedParams {
                    workspace_id: workspace_id.clone(),
                },
            );
            if let Ok(value) = serde_json::to_value(notification) {
                let _ = outbound.notify(value);
            }
        }
        Ok(released)
    }

    /// A [`WorktreeCommand`] from work running beside the dispatcher.
    pub(super) async fn handle_worktree_command(&mut self, command: WorktreeCommand) {
        match command {
            WorktreeCommand::RemoveSole { request, reply } => {
                if let Err(error) = self.begin_sole_removal(request, reply).await {
                    let (error, reply) = *error;
                    let _ = reply.send(Err(error));
                }
            }
            WorktreeCommand::FinishSole {
                workspace_id,
                released,
                removal,
                settled,
                mut mark,
                reply,
            } => {
                if removal.removed {
                    mark.folder_removed();
                }
                let result = self
                    .finish_sole_removal(&workspace_id, *released, removal, settled)
                    .await;
                // Settled: the folder is archived or kept. Gone before the
                // caller hears, so its answer finds nothing marked.
                drop(mark);
                let _ = reply.send(result);
            }
        }
    }

    /// At shutdown, before the agents stop: lets checkouts and removals in
    /// flight finish, a delegated checkout included, and finishes a parent's
    /// removal Git is done with, so a quit that finishes in time leaves no
    /// checkout unrecorded and no removed folder on an active source.
    ///
    /// One [`WORKTREE_SETTLE_TIMEOUT`] bounds the wait and the finishing
    /// alike. A finish cut short drops its reply, so the parent hears Ottam is
    /// shutting down; the next launch archives what it left. Either way the
    /// lane then refuses new worktree work for the rest of shutdown.
    pub(super) async fn settle_worktree_work(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<WorktreeCommand>,
    ) {
        let Some(lane) = self.worktree_lane.as_ref().map(|lane| lane.lane().clone()) else {
            return;
        };
        if !lane.is_idle() {
            tracing::info!("waiting for worktree work before shutting down");
        }
        let work = async {
            let idle = lane.acquire_all();
            tokio::pin!(idle);
            let held = loop {
                tokio::select! {
                    held = &mut idle => break held,
                    Some(command) = commands.recv() => self.handle_worktree_command(command).await,
                }
            };
            // A removal's task hands back its finish before letting go of
            // its slot.
            while let Ok(command) = commands.try_recv() {
                self.handle_worktree_command(command).await;
            }
            held
        };
        tokio::pin!(work);
        let settled = tokio::time::timeout(WORKTREE_SETTLE_TIMEOUT, &mut work).await;
        // Closed while `work` still holds every slot it took, timed out or
        // not, so none is free between letting go and closing.
        lane.close();
        if settled.is_err() {
            tracing::warn!("worktree work was still running at shutdown");
        }
    }

    /// Checks a parent's removal on the dispatcher, where user runs start
    /// too, reserves the worktree, and hands Git the folder. A refusal comes
    /// back with the reply it is owed.
    async fn begin_sole_removal(
        &mut self,
        request: SoleRemoval,
        reply: oneshot::Sender<Result<WorktreeRemoval, CoreError>>,
    ) -> Result<
        (),
        Box<(
            CoreError,
            oneshot::Sender<Result<WorktreeRemoval, CoreError>>,
        )>,
    > {
        let SoleRemoval {
            workspace_id,
            source_id,
            conversation,
            parent_path,
            mark,
        } = request;
        // A refusal below drops `mark` with this frame, before Git starts.
        let refuse = |error: CoreError, reply| Err(Box::new((error, reply)));
        // A slot first, so a busy lane refuses before anything is checked.
        let Some(Ok(permit)) = self.worktree_lane.as_ref().map(|lane| lane.try_admit()) else {
            return refuse(worktree_busy(), reply);
        };
        let Some(commands) = self.worktree_commands.clone() else {
            return refuse(worktree_busy(), reply);
        };
        let reserved = ProjectSourceID(source_id.to_string());
        if self.removing_sources.contains(&reserved) {
            return refuse(worktree_removing(), reply);
        }
        let working = ConversationID(conversation.to_string());
        if let Some(bridge) = self.agent_bridge.as_ref() {
            if bridge.is_conversation_working(&working).await {
                let error = CoreError::new("conversationWorking", "the conversation is working")
                    .recoverable(true);
                return refuse(error, reply);
            }
        }
        let released = self
            .database
            .run("worktree.removeSole", move |connection| {
                let conversations =
                    ProjectRepository::conversations_on_source(connection, &source_id)?;
                if conversations.iter().any(|other| *other != conversation) {
                    return Err(StorageError::new(
                        "worktreeShared",
                        "another conversation works in this worktree",
                    )
                    .recoverable(true));
                }
                ProjectRepository::managed_worktree(connection, &source_id)
            })
            .await;
        let released = match released {
            Ok(released) if released.source.archived_at.is_none() => released,
            Ok(_) => {
                let error = CoreError::new("worktreeUnavailable", "the worktree has been removed")
                    .recoverable(true);
                return refuse(error, reply);
            }
            Err(error) => return refuse(error.into(), reply),
        };
        let Some(lane) = self.worktree_lane.as_mut() else {
            return refuse(worktree_busy(), reply);
        };
        self.removing_sources.insert(reserved);
        let home = self.database.home().to_path_buf();
        lane.spawn_admitted_quiet(permit, async move {
            let checking = released.clone();
            let (removal, settled) = run_blocking("worktreeRemove", move || {
                let mode = RemovalMode::Checked {
                    parent_path: &parent_path,
                };
                Ok(remove_checkout(&home, &checking, mode))
            })
            .await
            .unwrap_or_else(|error| (owed_removal(&released, &error.message), false));
            // A dispatcher gone drops the reply, and the mark with the
            // command; the parent hears Ottam is shutting down.
            let _ = commands.send(WorktreeCommand::FinishSole {
                workspace_id,
                released: Box::new(released),
                removal,
                settled,
                mark,
                reply,
            });
        });
        Ok(())
    }

    /// Settles a parent's removal once Git is done: a folder Git kept leaves
    /// everything as it was; a removed one is archived, its terminals and
    /// cached root go, and its branch's fate is recorded.
    async fn finish_sole_removal(
        &mut self,
        workspace_id: &WorkspaceID,
        released: ReleasedWorktree,
        removal: WorktreeRemoval,
        settled: bool,
    ) -> Result<WorktreeRemoval, CoreError> {
        self.removing_sources
            .remove(&ProjectSourceID(released.source.id.to_string()));
        if !removal.removed {
            return Ok(removal);
        }
        // The folder is gone, so whoever is on the source now is detached.
        // A crash before this leaves the source on a missing folder, which
        // the next launch archives (`reconcile_on_launch`).
        match self
            .archive_worktree(workspace_id, released.source.id)
            .await
        {
            // Archived meanwhile by a user's removal, which owns the rest.
            Err(error) if error.kind == "worktreeUnavailable" => return Ok(removal),
            Err(error) => {
                tracing::warn!(kind = error.kind, "a removed worktree was not archived");
                return Err(error);
            }
            Ok(_) => {}
        }
        self.forget_released(std::slice::from_ref(&released));
        record_settled(&self.database, &removal, settled).await;
        Ok(removal)
    }

    /// Refuses work that would start in, attach to, or remove a worktree a
    /// parent is removing.
    pub(super) fn refuse_removing_source(
        &self,
        source_id: Option<&ProjectSourceID>,
    ) -> Result<(), CoreError> {
        match source_id {
            Some(source_id) if self.removing_sources.contains(source_id) => {
                Err(worktree_removing())
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn handle_worktree_status(
        &mut self,
        origin: ConnectionId,
        request: ProtocolRequest<Value>,
    ) -> Option<Value> {
        let params = match decode_params::<WorktreeSourceParams>(&request, InvalidParamsLog::Warn) {
            Ok(params) => params,
            Err(response) => return Some(response),
        };
        let Ok(source_id) = ProjectSourceId::try_from(params.project_source_id.0.as_str()) else {
            return Some(core_error_response(
                request.id,
                -32000,
                invalid_id("invalidID"),
            ));
        };
        let loaded = self
            .database
            .run("worktree.status", move |connection| {
                let source = ProjectRepository::get_source(connection, &source_id)?;
                let conversations =
                    ProjectRepository::conversations_on_source(connection, &source_id)?;
                Ok((source, conversations.len()))
            })
            .await;
        let (source, conversation_count) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => return Some(core_error_response(request.id, -32000, error.into())),
        };
        let Some(worktree) = source
            .worktree
            .clone()
            .filter(|_| source.archived_at.is_none())
        else {
            return Some(core_error_response(
                request.id,
                -32000,
                CoreError::new("worktreeUnavailable", "the worktree has been removed")
                    .recoverable(true),
            ));
        };
        let Some(deferred) = self.deferred.as_mut() else {
            return Some(error_response(
                request.id,
                -32000,
                "deferred request runtime is unavailable",
            ));
        };
        let id = request.id.clone();
        let path = source.canonical_path.clone();
        let spawned = deferred.spawn(origin, async move {
            let status_path = path.clone();
            let status_worktree = worktree.clone();
            match run_blocking("worktreeStatus", move || {
                git::worktree_changes(
                    &status_path,
                    &status_worktree.branch,
                    &status_worktree.base_commit,
                )
                .map_err(CoreError::from)
            })
            .await
            {
                Ok(changes) => success_response(
                    id,
                    WorktreeStatusResult {
                        project_source_id: ProjectSourceID(source.id.to_string()),
                        branch: worktree.branch,
                        path,
                        uncommitted_changes: changes.uncommitted,
                        commits: changes.branch_commits,
                        branch_kept: changes.branch_kept,
                        unbranched_commits: changes.unbranched_commits,
                        conversation_count: u32::try_from(conversation_count).unwrap_or(u32::MAX),
                    },
                ),
                Err(error) => core_error_response(id, -32000, error),
            }
        });
        if spawned.is_err() {
            return Some(error_response(
                request.id,
                -32002,
                "worktree.status concurrency limit reached",
            ));
        }
        None
    }

    /// `worktree.remove`: archive the source so every conversation on it
    /// reads as detached, stop their runs and terminals, then remove the
    /// folder.
    pub(super) async fn handle_worktree_remove(
        &mut self,
        origin: ConnectionId,
        request: ProtocolRequest<Value>,
    ) -> Option<Value> {
        let params = match decode_params::<WorktreeSourceParams>(&request, InvalidParamsLog::Warn) {
            Ok(params) => params,
            Err(response) => return Some(response),
        };
        let Ok(source_id) = ProjectSourceId::try_from(params.project_source_id.0.as_str()) else {
            return Some(core_error_response(
                request.id,
                -32000,
                invalid_id("invalidID"),
            ));
        };
        if let Err(error) = self.refuse_removing_source(Some(&params.project_source_id)) {
            return Some(core_error_response(request.id, -32000, error));
        }
        let released = match self.archive_worktree(&params.workspace_id, source_id).await {
            Ok(released) => released,
            Err(error) => return Some(core_error_response(request.id, -32000, error)),
        };
        self.finish_worktree_release(origin, request.id, vec![released], |id, removals| {
            match removals.into_iter().next() {
                Some(removal) => success_response(id, WorktreeRemoveResult { removal }),
                None => error_response(id, -32000, "the worktree was not released"),
            }
        })
    }

    /// `worktree.baseBranches`: list local and remote branches on the
    /// project's primary checkout so the composer can pick a base branch.
    pub(super) async fn handle_worktree_base_branches(
        &mut self,
        origin: ConnectionId,
        request: ProtocolRequest<Value>,
    ) -> Option<Value> {
        let params = match decode_params::<WorktreeSourceParams>(&request, InvalidParamsLog::Warn) {
            Ok(params) => params,
            Err(response) => return Some(response),
        };
        let (Ok(workspace_id), Ok(source_id)) = (
            WorkspaceId::try_from(params.workspace_id.0.as_str()),
            ProjectSourceId::try_from(params.project_source_id.0.as_str()),
        ) else {
            return Some(core_error_response(
                request.id,
                -32000,
                invalid_id("invalidID"),
            ));
        };
        let loaded = self
            .database
            .run("worktree.baseBranches", move |connection| {
                let source = ProjectRepository::get_source(connection, &source_id)?;
                let membership =
                    WorkspaceRepository::membership(connection, &workspace_id, &source.project_id)?;
                if membership.removed_at.is_some() {
                    return Err(ottam_storage::StorageError::new(
                        "storageConstraint",
                        "the selected Project is not an active member of the Workspace",
                    )
                    .recoverable(true));
                }
                let primary = ProjectRepository::primary_source(connection, &source.project_id)?;
                Ok(primary.canonical_path)
            })
            .await;
        let primary_path = match loaded {
            Ok(path) => path,
            Err(error) => return Some(core_error_response(request.id, -32000, error.into())),
        };
        let Some(deferred) = self.deferred.as_mut() else {
            return Some(error_response(
                request.id,
                -32000,
                "deferred request runtime is unavailable",
            ));
        };
        let id = request.id.clone();
        let spawned = deferred.spawn(origin, async move {
            match run_blocking("worktreeBaseBranches", move || {
                git::worktree_base_branches(&primary_path, MANAGED_BRANCH_PREFIX)
                    .map_err(CoreError::from)
            })
            .await
            {
                Ok(result) => success_response(id, result),
                Err(error) => core_error_response(id, -32000, error),
            }
        });
        if spawned.is_err() {
            return Some(error_response(
                request.id,
                -32002,
                "worktree.baseBranches concurrency limit reached",
            ));
        }
        None
    }
}

/// A removal that did not run (no room on the lane, or its task failed): the
/// row is archived, the folder is still there, and the next launch removes it.
fn owed_removal(released: &ReleasedWorktree, message: &str) -> WorktreeRemoval {
    WorktreeRemoval {
        project_source_id: ProjectSourceID(released.source.id.to_string()),
        branch: released.worktree.branch.clone(),
        path: released.source.canonical_path.clone(),
        removed: false,
        branch_kept: true,
        message: Some(message.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::slug;

    #[test]
    fn slug_keeps_the_first_ascii_words() {
        assert_eq!(
            slug("Fix the login page's redirect loop", "chat"),
            "fix-the-login-page"
        );
        assert_eq!(slug("  ", "chat"), "chat");
        assert_eq!(slug("வணக்கம்", "chat"), "chat");
        assert_eq!(
            slug("supercalifragilisticexpialidocious and more", "chat"),
            "supercalifragilisticexpialidocio"
        );
    }
}
