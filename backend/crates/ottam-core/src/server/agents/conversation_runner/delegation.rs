//! Delegation: a conversation hands a task to a named agent, or to any
//! installed agent, through Ottam's `delegate` tool, and the child's
//! report comes back as a note. See `docs/architecture/backend/mcp.md`
//! § Delegation.
//!
//! A child is an ordinary conversation, linked to its parent and started
//! with a run core opens itself. When any run of a child ends, its parent
//! gets a note. Notes wait while the parent runs or another child works;
//! then core delivers them in a prompt it writes, as a run of the parent
//! that follows the notes' "Received message" rows. A user message
//! delivers them too, ahead of its own text, and so does Continue.
//!
//! The messages the two sides send each other are notes too: a child's
//! `message_parent` in its parent, and a parent's `message_child` in the
//! child, delivered the same way when that conversation is idle.

use super::{ConversationRunContext, ConversationRunCoordinator};
use crate::agent::{AgentDefinition, AgentId, ModelCatalogService};
use crate::core_error::CoreError;
use crate::orchestration::{
    AgentCaller, ChildListing, ChildName, ChildState, ChildStop, ChildrenOnDelete, Delegate,
    DelegateTarget, DelegationTargets, Delivery, NotesDelivered, Orchestrator, ReadHistory,
    ReadToolCall, Refusal, RefusalKind, RemovedWorktree, Role,
};
use crate::server::attention::{Ended, Settle};
use crate::server::chat::NewWorktreeSource;
use crate::server::chat::{
    ChatService, ChildLink, DelegatedChild, NewChild, PutBack, WaitingNote,
    HISTORY_DEFAULT_ENTRIES, HISTORY_MAX_ENTRIES,
};
use crate::server::text::excerpt;
use crate::server::worktrees::{HeldCheckout, RemovalMark, SoleRemoval, WorktreeHost};
use futures::future::BoxFuture;
use ottam_protocol::{
    ConversationContextUsage, ConversationDeleteResult, ConversationDetail, ConversationID,
    ConversationInitialMessage, ConversationListChangedParams, ConversationRunID,
    ConversationRunInputID, ConversationRunStatus, ConversationRunSummary,
    ConversationStartRunParams, DelegationNote, DelegationNoteKind, DelegationNoteState,
    DelegationStopCause, DelegationTask, EngineID, ProtocolNotification, RunOrigin,
    WorkingRootAvailability, WorkingRootKind, WorkingRootSelection, WorkingRootSummary,
    WorkspaceID, DELEGATION_ACK_DIRECTIVE, METHOD_CONVERSATION_LIST_CHANGED,
};
use ottam_storage::models::{ConversationId, ProjectId, ProjectSourceId, WorkspaceId};
use ottam_storage::repositories::{NamedAgentRecord, NamedAgentRepository, ReleasedWorktree};
use ottam_storage::Database;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Working children one conversation may have at once.
const MAX_WORKING_CHILDREN: usize = 4;
/// Automatic follow-ups in a row one child may cause since the user's last
/// message; past this its notes wait for the user.
const MAX_WAKE_UPS: u32 = 5;
/// Prompted runs remembered per conversation: enough that a run ending as
/// the next ones start still finds how it was started.
const PROMPTED_RUNS_KEPT: usize = 4;
/// How much of a child's final message its note card quotes.
const NOTE_EXCERPT_CHARS: usize = 400;
/// How much of it the parent's prompt carries; the history tools read the
/// rest.
const REPORT_PROMPT_CHARS: usize = 8_000;
/// How often a working child's card in its parent refreshes, at most.
const ACTIVITY_REFRESH: Duration = Duration::from_secs(1);
/// How long `delegate` waits for an agent it has not seen to list its
/// models and modes: a cold adapter start, with room to spare.
const CHOICES_WAIT: Duration = Duration::from_secs(20);
/// The most models a failed child's note lists, so the list stays well
/// inside `REPORT_PROMPT_CHARS`.
const LISTED_MODELS: usize = 60;
/// How long shutdown waits for stopped children's notes.
const RUN_END_GRACE: Duration = Duration::from_secs(2);
/// What a `delegate` call hears when its turn stopped before the child began.
const TURN_ENDED: &str =
    "Your turn ended before the delegated agent started, so nothing was started.";
/// The longest task title kept.
const TITLE_CHARS: usize = 60;
/// How much of a child's latest report `list_children` quotes.
const LIST_EXCERPT_CHARS: usize = 200;
/// How far up and down a delegation tree attention looks: past any depth
/// delegation reaches, and a bound should a link ever loop.
const MAX_ATTENTION_DEPTH: usize = 16;

/// Who runs a delegated task: a named agent, or an installed agent ad hoc.
struct DelegationTarget {
    /// The child's agent as its parent and the sidebar name it: the named
    /// agent's name, or the installed agent's display name.
    name: String,
    definition: AgentDefinition,
    model_id: Option<String>,
    mode_id: Option<String>,
    /// Whether `mode_id` is the agent's starting mode for a child, which
    /// neither the call nor a named agent chose.
    default_mode: bool,
    /// A named agent's instructions, sent ahead of the task; empty ad hoc.
    instructions: String,
    /// The seed the child's tile is drawn from: a random one ad hoc, none
    /// for a named agent's child, which draws its agent's current tile.
    avatar_seed: Option<u32>,
    /// The named agent's id; none ad hoc.
    named_agent_id: Option<String>,
}

/// A seed for an ad-hoc child's tile, so two children of one agent look
/// different. Any value will do when the system has no randomness.
fn random_avatar_seed() -> u32 {
    let mut bytes = [0u8; 4];
    if getrandom::getrandom(&mut bytes).is_err() {
        bytes = uuid::Uuid::now_v7().as_bytes()[12..16]
            .try_into()
            .unwrap_or_default();
    }
    u32::from_le_bytes(bytes)
}

/// The id of the model or mode `wanted` names, by id or display name. An
/// agent whose choices core still hasn't seen after `learn_choices` gets
/// `wanted` as given.
fn pick_choice<'a>(
    wanted: &str,
    choices: impl Iterator<Item = (&'a str, &'a str)>,
    kind: &str,
    definition: &AgentDefinition,
) -> Result<String, String> {
    let choices: Vec<(&str, &str)> = choices.collect();
    if choices.is_empty() {
        return Ok(wanted.to_owned());
    }
    choices
        .iter()
        .find(|(id, name)| id.eq_ignore_ascii_case(wanted) || name.eq_ignore_ascii_case(wanted))
        .map(|(id, _)| (*id).to_owned())
        .ok_or_else(|| {
            let listed: Vec<String> = choices
                .iter()
                .map(|(id, name)| {
                    if id == name {
                        (*id).to_owned()
                    } else {
                        format!("{name} ({id})")
                    }
                })
                .collect();
            format!(
                "{} offers no {kind} called {wanted}. Its {kind}s are: {}.",
                crate::server::engine_display_name(definition),
                listed.join(", ")
            )
        })
}

/// A conversation's agent and its mode: its live session's, or else the
/// mode its latest run asked for.
fn current_mode(detail: &ConversationDetail) -> Option<(EngineID, Option<String>)> {
    let run = detail.latest_run_page.runs.first()?;
    let mode = detail
        .latest_agent_session_page
        .sessions
        .iter()
        .find(|session| {
            session.engine_id == run.engine_id
                && run.agent_session_id.as_ref() == Some(&session.agent_session_id)
        })
        .and_then(|session| session.current_mode_id.clone())
        .or_else(|| run.mode_id.clone());
    Some((run.engine_id.clone(), mode))
}

/// What delegation needs from the server: the chats of any workspace, the
/// database named agents are kept in, and worktrees for isolated children.
pub(in crate::server) struct DelegationHost {
    pub(in crate::server) chats: Arc<dyn Fn(&WorkspaceID) -> ChatService + Send + Sync>,
    pub(in crate::server) database: Database,
    /// Without it, as in most tests, a worktree delegation is refused.
    pub(in crate::server) worktrees: Option<WorktreeHost>,
}

#[derive(Default)]
pub(in crate::server::agents) struct Delegation {
    host: OnceLock<DelegationHost>,
    /// The models and modes each agent offers, which an ad-hoc child's
    /// are checked against.
    catalog: OnceLock<Arc<ModelCatalogService>>,
    /// Per parent, one `delegate` at a time, so concurrent calls see each
    /// other's children against the cap.
    starting: super::ConversationLocks,
    /// Per parent, one delivery at a time: two children ending together
    /// start one follow-up, and a user's message and a delivery never both
    /// carry the same notes.
    delivering: super::ConversationLocks,
    /// Per parent, the automatic follow-ups in a row each child caused
    /// since the user's last message.
    wake_ups: StdMutex<HashMap<ConversationID, HashMap<ConversationID, u32>>>,
    /// Children's runs stopped because their parent's turn was: their notes
    /// wait for the user.
    stopped_with_parent: StdMutex<HashSet<ConversationRunID>>,
    /// Worktree folders a parent's removal hands the dispatcher, and the
    /// folders run starts are under way in, under one lock: the removal lets go of
    /// `starting` while it waits, so starts read this instead.
    /// Shared, since a removal's mark goes with its job on the dispatcher.
    worktree_gate: Arc<StdMutex<WorktreeGate>>,
    /// Children's runs their parent's agent stopped with `stop_child`: their
    /// notes are only a record, since the parent asked.
    stopped_by_parent_agent: StdMutex<HashSet<ConversationRunID>>,
    /// Per conversation, its latest prompted runs, oldest first, and whether
    /// the user drove each: started it with their own words, carrying no
    /// message from a parent. A child's report of such a run, or of the
    /// autonomous runs after it, wakes no one. Recorded as a run is created,
    /// before it can end; an autonomous run never outlives the process.
    prompted_runs: StdMutex<HashMap<ConversationID, Vec<(ConversationRunID, bool)>>>,
    /// When each workspace was last told a child's activity changed, and
    /// whether a later notice is already due.
    activity_told: StdMutex<HashMap<WorkspaceID, (Instant, bool)>>,
    /// Run ends being turned into notes. Shutdown lets them finish, so a
    /// child stopped by quitting still leaves its note.
    run_ends: StdMutex<tokio::task::JoinSet<()>>,
    /// The runs whose end has been handled, for tests to wait on.
    #[cfg(test)]
    run_ends_handled: tokio::sync::watch::Sender<HashSet<ConversationRunID>>,
    /// Where the next delivery waits, once it has read the notes it
    /// carries and before it posts them, for tests to order a race.
    #[cfg(test)]
    delivery_pause: StdMutex<Option<Arc<crate::agent::memory_harness::Gate>>>,
    /// The notes each delivering run's input carries, until the run sends
    /// its prompt or ends without sending it.
    carried: StdMutex<HashMap<ConversationRunInputID, Vec<WaitingNote>>>,
}

impl Delegation {
    fn wake_ups(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<ConversationID, HashMap<ConversationID, u32>>> {
        self.wake_ups
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stopped_with_parent(&self) -> std::sync::MutexGuard<'_, HashSet<ConversationRunID>> {
        self.stopped_with_parent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn worktree_gate(&self) -> std::sync::MutexGuard<'_, WorktreeGate> {
        self.worktree_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stopped_by_parent_agent(&self) -> std::sync::MutexGuard<'_, HashSet<ConversationRunID>> {
        self.stopped_by_parent_agent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn carried(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<ConversationRunInputID, Vec<WaitingNote>>> {
        self.carried
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn prompted_runs(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<ConversationID, Vec<(ConversationRunID, bool)>>> {
        self.prompted_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The digest a child's summary carries, so the parent's tool call that
/// started it can find it: the first 16 hex digits of the SHA-256 of the
/// trimmed prompt.
pub(in crate::server) fn delegation_key(prompt: &str) -> String {
    let digest = Sha256::digest(prompt.trim().as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A task's short name: the caller's title, or the prompt's first line,
/// either cut to a sidebar row's width.
fn task_title(title: Option<&str>, prompt: &str) -> String {
    let title = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| prompt.trim().lines().next().unwrap_or_default());
    excerpt(title, TITLE_CHARS)
}

/// Token usage by agent and scope, as `get_conversation_info` lists it.
/// Agents count differently (a turn, the main agent, or the last request),
/// so a sum never crosses a scope. `more` says older runs are left out.
fn usage_lines(runs: &[ConversationRunSummary], more: bool) -> Vec<String> {
    #[derive(Default)]
    struct Group {
        engine: String,
        scope: String,
        turns: u64,
        input: u64,
        output: u64,
        total: u64,
        cached_read: u64,
        cached_write: u64,
    }
    let mut groups: Vec<Group> = Vec::new();
    for run in runs {
        let Some(usage) = &run.usage else {
            continue;
        };
        let scope = serde_json::to_value(usage.scope)
            .ok()
            .and_then(|scope| scope.as_str().map(str::to_owned))
            .unwrap_or_default();
        let engine = &run.engine_id.0;
        let index = match groups
            .iter()
            .position(|group| &group.engine == engine && group.scope == scope)
        {
            Some(index) => index,
            None => {
                groups.push(Group {
                    engine: engine.clone(),
                    scope,
                    ..Group::default()
                });
                groups.len() - 1
            }
        };
        let group = &mut groups[index];
        group.turns += 1;
        group.input += usage.input_tokens;
        group.output += usage.output_tokens;
        group.total += usage.total_tokens;
        group.cached_read += usage.cached_read_tokens.unwrap_or(0);
        group.cached_write += usage.cached_write_tokens.unwrap_or(0);
    }
    if groups.is_empty() {
        return vec!["Token usage: no turn has reported any yet.".to_owned()];
    }
    let span = if more {
        format!("the latest {} turns", runs.len())
    } else {
        "every turn".to_owned()
    };
    let mut lines = vec![format!(
        "Token usage over {span}, as each agent reported it (scopes count differently, so \
         they are not added together):"
    )];
    for group in groups {
        let mut line = format!(
            "- {}, scope {}: {} turns, {} input, {} output",
            group.engine, group.scope, group.turns, group.input, group.output
        );
        // Cached prompt tokens are most of a total that dwarfs input plus
        // output, so name them.
        if group.cached_read > 0 || group.cached_write > 0 {
            line.push_str(&format!(
                ", {} cache read, {} cache write",
                group.cached_read, group.cached_write
            ));
        }
        line.push_str(&format!(", {} total tokens", group.total));
        lines.push(line);
    }
    lines
}

/// `n` of `noun`, pluralized with an `s`.
fn count(n: u32, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Why a child's own worktree is unavailable, after "its": removed, or
/// detached only because its project left the workspace, folder intact.
/// The flag says which, None when Core could not read the source; only an
/// archived source counts as removed.
async fn unavailable_worktree(
    chat: &ChatService,
    root: &WorkingRootSummary,
    branch: &str,
) -> (Option<bool>, String) {
    let removed = match &root.source_id {
        Some(source_id) => chat.worktree_removed(source_id).await,
        None => None,
    };
    let why = match removed {
        Some(true) => format!("worktree on branch {branch} was removed"),
        Some(false) => format!(
            "worktree on branch {branch} is unavailable because its project is no longer in \
             this workspace"
        ),
        None => format!(
            "worktree on branch {branch} is unavailable, and Ottam could not tell whether it \
             was removed"
        ),
    };
    (removed, why)
}

/// Where a child with its own worktree left its work, as its reports and
/// `list_children` say it: the branch and folder to merge from, and what
/// merging the branch would leave out. Read with `worktree.status`'s code.
async fn worktree_report(chat: &ChatService, root: &WorkingRootSummary) -> String {
    let Some(worktree) = root.worktree.clone() else {
        return String::new();
    };
    if root.availability != WorkingRootAvailability::Available {
        let (_, unavailable) = unavailable_worktree(chat, root, &worktree.branch).await;
        return format!("Its {unavailable}.");
    }
    let location = format!(
        "Its work is on branch {} in its own worktree at {}.",
        worktree.branch, root.canonical_path
    );
    let (path, branch, base) = (
        root.canonical_path.clone(),
        worktree.branch.clone(),
        worktree.base_commit.clone(),
    );
    let changes = crate::git::run_blocking("worktreeStatus", move || {
        ottam_git::git::worktree_changes(&path, &branch, &base).map_err(CoreError::from)
    })
    .await;
    let changes = match changes {
        Ok(changes) => changes,
        Err(error) => {
            return format!(
                "{location} Its state could not be read ({}), so whether it left new \
                 commits or uncommitted files is unknown.",
                error.message
            )
        }
    };
    let mut report = format!(
        "{location} Since the worktree was cut: {} on the branch, {}.",
        count(changes.branch_commits, "commit"),
        match changes.uncommitted {
            0 => "no uncommitted files".to_owned(),
            n => count(n, "uncommitted file"),
        }
    );
    if changes.uncommitted > 0 {
        report.push_str(" Uncommitted files are not on the branch, so merging it leaves them out.");
    }
    if changes.unbranched_commits > 0 {
        report.push_str(&format!(
            " {} at its HEAD on no branch.",
            count(changes.unbranched_commits, "commit")
        ));
    }
    report
}

/// Which worktree folders are being removed, and in which folders a run
/// start is under way, by working-root path, so a conversation that came to
/// share a folder after the removal's checks counts too. A removal marks a
/// folder only while no start in it is under way, and a start goes ahead
/// only while its folder is not marked, so a run never starts in a folder
/// Git is removing: a start that went first has registered its run before
/// the dispatcher checks the folder's conversations are idle.
#[derive(Default)]
struct WorktreeGate {
    removing: HashSet<PathBuf>,
    starting: HashMap<PathBuf, usize>,
    /// Conversations whose automatic delivery a marked folder refused, by
    /// folder: the mark tries them again if it clears with the folder kept.
    refused_wakes: HashMap<PathBuf, Vec<(ConversationID, ChatService)>>,
}

impl WorktreeGate {
    fn removing(&self, folder: &std::path::Path) -> bool {
        self.removing.contains(folder)
    }
}

/// Why a removal could not mark its folder.
enum MarkRefused {
    /// Another removal of the folder holds the mark.
    Removing,
    /// A run in the folder is starting.
    Starting,
}

/// A folder marked in [`WorktreeGate::removing`] until dropped, so a
/// removal that fails or is cancelled leaves no mark. Only the removal that
/// set the mark holds one, so another removal's end never clears it. Owned,
/// so it goes with the removal to the dispatcher and lasts as long as the
/// job there, not as long as the caller waiting on it.
struct RemovingWorktree {
    gate: Arc<StdMutex<WorktreeGate>>,
    folder: PathBuf,
    /// Git removed the folder, so no run can start there again.
    removed: bool,
    /// Delivers again what the mark refused, once it is gone.
    redeliver: Weak<ConversationRunCoordinator>,
}

impl RemovingWorktree {
    fn mark(
        coordinator: &ConversationRunCoordinator,
        folder: PathBuf,
    ) -> Result<Self, MarkRefused> {
        let delegation = &coordinator.delegation;
        let mut gate = delegation.worktree_gate();
        if gate.starting.contains_key(&folder) {
            return Err(MarkRefused::Starting);
        }
        if !gate.removing.insert(folder.clone()) {
            return Err(MarkRefused::Removing);
        }
        Ok(Self {
            gate: Arc::clone(&delegation.worktree_gate),
            folder,
            removed: false,
            redeliver: coordinator.this.clone(),
        })
    }
}

impl ConversationRunCoordinator {
    /// How many automatic deliveries marked folders have refused and hold.
    #[cfg(test)]
    pub(in crate::server::agents) fn refused_wakes(&self) -> usize {
        self.delegation
            .worktree_gate()
            .refused_wakes
            .values()
            .map(Vec::len)
            .sum()
    }
}

impl RemovalMark for RemovingWorktree {
    fn folder_removed(&mut self) {
        self.removed = true;
    }
}

impl Drop for RemovingWorktree {
    /// Clears the folder. A removal that kept it, refused or abandoned,
    /// delivers again the waiting notes whose automatic delivery the mark
    /// refused, as they would have gone without it.
    fn drop(&mut self) {
        let refused = {
            let mut gate = self
                .gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gate.removing.remove(&self.folder);
            gate.refused_wakes.remove(&self.folder).unwrap_or_default()
        };
        if self.removed || refused.is_empty() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let Some(coordinator) = self.redeliver.upgrade() else {
            return;
        };
        let mut seen = HashSet::new();
        let refused: Vec<_> = refused
            .into_iter()
            .filter(|(conversation, _)| seen.insert(conversation.clone()))
            .collect();
        let delivering = Arc::clone(&coordinator);
        coordinator.spawn_worker(async move {
            for (conversation, chat) in refused {
                delivering.deliver_if_idle(&chat, &conversation).await;
            }
        });
    }
}

/// A run start under way in [`WorktreeGate::starting`], held until the run
/// is registered or the start fails.
struct StartingRun<'a> {
    delegation: &'a Delegation,
    folder: PathBuf,
}

impl<'a> StartingRun<'a> {
    /// Refused while `folder`, the run's working root, is being removed.
    fn begin(delegation: &'a Delegation, folder: &std::path::Path) -> Result<Self, CoreError> {
        Self::begin_wake(delegation, folder, None)
    }

    /// [`Self::begin`] for an automatic delivery to `wake`'s conversation,
    /// which, refused, is recorded under the same lock for the mark to try
    /// again when it clears.
    fn begin_wake(
        delegation: &'a Delegation,
        folder: &std::path::Path,
        wake: Option<(&ConversationID, &ChatService)>,
    ) -> Result<Self, CoreError> {
        let mut gate = delegation.worktree_gate();
        if gate.removing(folder) {
            if let Some((conversation, chat)) = wake {
                gate.refused_wakes
                    .entry(folder.to_owned())
                    .or_default()
                    .push((conversation.clone(), chat.clone()));
            }
            return Err(worktree_removing());
        }
        *gate.starting.entry(folder.to_owned()).or_default() += 1;
        Ok(Self {
            delegation,
            folder: folder.to_owned(),
        })
    }
}

fn worktree_removing() -> CoreError {
    CoreError::new(
        "worktreeRemoving",
        "this conversation's worktree is being removed",
    )
    .recoverable(true)
}

impl Drop for StartingRun<'_> {
    fn drop(&mut self) {
        let mut gate = self.delegation.worktree_gate();
        if let Some(count) = gate.starting.get_mut(&self.folder) {
            *count -= 1;
            if *count == 0 {
                gate.starting.remove(&self.folder);
            }
        }
    }
}

/// The turn an agent's call came from, as core tracks its session's runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallerTurn {
    /// No run of the session: the call came from work core tracks no run
    /// for.
    Untracked,
    Live(ConversationRunID),
    /// Its only run is being stopped.
    Stopping,
}

/// A refusal for a failure the coordinator met partway, worded for the
/// agent.
fn failed(error: CoreError) -> Refusal {
    Refusal::new(RefusalKind::Failed, error.message)
}

fn unavailable(message: &str) -> Refusal {
    Refusal::new(RefusalKind::Unavailable, message)
}

fn note_state(status: &ConversationRunStatus) -> DelegationNoteState {
    match status {
        ConversationRunStatus::Failed => DelegationNoteState::Failed,
        ConversationRunStatus::Canceled | ConversationRunStatus::Interrupted => {
            DelegationNoteState::Stopped
        }
        _ => DelegationNoteState::Completed,
    }
}

impl ConversationRunCoordinator {
    /// Give delegation what it needs to reach chats and named agents.
    /// Without it, `delegate` fails and no notes are written.
    pub(in crate::server::agents) fn install_delegation(
        &self,
        host: DelegationHost,
        catalog: Arc<ModelCatalogService>,
    ) {
        let _ = self.delegation.host.set(host);
        let _ = self.delegation.catalog.set(catalog);
    }

    /// Holds `parent`'s `starting` lock, pausing its `delegate` and
    /// `message_child` calls and its Stop cascade after they are admitted.
    #[cfg(test)]
    pub(in crate::server::agents) async fn hold_delegation_starts(
        &self,
        parent: &ConversationID,
    ) -> super::ConversationLockGuard<'_> {
        super::lock_conversation(&self.delegation.starting, parent).await
    }

    /// How many calls hold or wait on `parent`'s `starting` lock.
    #[cfg(test)]
    pub(in crate::server::agents) fn delegation_start_contenders(
        &self,
        parent: &ConversationID,
    ) -> usize {
        self.delegation
            .starting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(parent)
            .map_or(0, |lock| Arc::strong_count(lock) - 1)
    }

    /// Waits until `run`'s end has been handled: its note written, and the
    /// delivery it started, if any, registered as a run.
    #[cfg(test)]
    pub(in crate::server::agents) async fn run_end_handled(&self, run: &ConversationRunID) {
        let mut handled = self.delegation.run_ends_handled.subscribe();
        let _ = handled.wait_for(|runs| runs.contains(run)).await;
    }

    /// Holds `parent`'s `delivering` lock, pausing every delivery to it
    /// before it reads the waiting notes.
    #[cfg(test)]
    pub(in crate::server::agents) async fn hold_deliveries(
        &self,
        parent: &ConversationID,
    ) -> super::ConversationLockGuard<'_> {
        super::lock_conversation(&self.delegation.delivering, parent).await
    }

    /// The next delivery to any conversation waits at `gate` after it has
    /// read the notes it carries and before it posts them.
    #[cfg(test)]
    pub(in crate::server::agents) fn pause_next_delivery(
        &self,
        gate: Arc<crate::agent::memory_harness::Gate>,
    ) {
        *self
            .delegation
            .delivery_pause
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(gate);
    }

    #[cfg(test)]
    fn take_delivery_pause(&self) -> Option<Arc<crate::agent::memory_harness::Gate>> {
        self.delegation
            .delivery_pause
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// How many hold or wait on `parent`'s `delivering` lock.
    #[cfg(test)]
    pub(in crate::server::agents) fn delivery_contenders(&self, parent: &ConversationID) -> usize {
        self.delegation
            .delivering
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(parent)
            .map_or(0, |lock| Arc::strong_count(lock) - 1)
    }

    /// Delivers `conversation`'s waiting notes as a run's end or a posted
    /// note would, returning the run that carries them.
    #[cfg(test)]
    pub(in crate::server::agents) async fn deliver_waiting(
        self: &Arc<Self>,
        chat: &ChatService,
        conversation: &ConversationID,
    ) -> Option<ConversationRunSummary> {
        self.try_deliver(chat, conversation)
            .await
            .expect("delivers")
    }

    /// The agent commands, as the proxy's `ottam` path calls them.
    pub(in crate::server::agents) fn ottam_tools(&self) -> Arc<dyn Orchestrator> {
        Arc::new(DelegationTools {
            coordinator: self.this.clone(),
        })
    }

    fn chat(&self, workspace_id: &WorkspaceID) -> Option<ChatService> {
        self.delegation
            .host
            .get()
            .map(|host| (host.chats)(workspace_id))
    }

    async fn named_agents(&self) -> Result<Vec<NamedAgentRecord>, CoreError> {
        let Some(host) = self.delegation.host.get() else {
            return Ok(Vec::new());
        };
        host.database
            .run("namedAgent.list", NamedAgentRepository::list)
            .await
            .map_err(CoreError::from)
    }

    /// The conversation's running run, if it has one.
    async fn active_run_id(&self, conversation_id: &ConversationID) -> Option<ConversationRunID> {
        self.active_runs()
            .await
            .values()
            .find(|run| run.context.conversation_id == *conversation_id)
            .map(|run| run.context.run_id.clone())
    }

    /// The turn `caller`'s own agent session is in. A live run wins over a
    /// stopping one, as when a steer replaces a run on the same session.
    async fn callers_turn(&self, caller: &AgentCaller) -> CallerTurn {
        let Some(session) = caller.session_id.as_ref() else {
            return CallerTurn::Untracked;
        };
        let runs = self.active_runs().await;
        let mut turn = CallerTurn::Untracked;
        for run in runs.values().filter(|run| {
            run.context.conversation_id == caller.conversation_id
                && run.session_id.as_ref() == Some(session)
        }) {
            if !run.cancel.is_cancelled() {
                return CallerTurn::Live(run.context.run_id.clone());
            }
            turn = CallerTurn::Stopping;
        }
        turn
    }

    /// Refuses a command that would start work for a stale turn: one that
    /// was stopping when the call arrived, or that was live then and has
    /// since ended or begun stopping. Checked under the parent's `starting`
    /// lock, which a Stop's cascade also takes, so a child either starts
    /// before the cascade looks or not at all.
    ///
    /// An untracked call is let through: an agent's own work that no run
    /// tracks, such as a background task, or one whose follow-up run has not
    /// opened yet, can call too.
    async fn refuse_if_stale(
        &self,
        caller: &AgentCaller,
        admitted: &CallerTurn,
        message: &str,
    ) -> Result<(), Refusal> {
        let stale = match admitted {
            CallerTurn::Untracked => false,
            CallerTurn::Stopping => true,
            CallerTurn::Live(run) => {
                !matches!(self.callers_turn(caller).await, CallerTurn::Live(now) if now == *run)
            }
        };
        if stale {
            Err(Refusal::new(RefusalKind::StaleTurn, message))
        } else {
            Ok(())
        }
    }

    /// The caller's chat, when the caller may give a parent's command.
    async fn parent_chat(
        &self,
        caller: &AgentCaller,
        unavailable_message: &str,
    ) -> Result<ChatService, Refusal> {
        let chat = self
            .chat(&caller.workspace_id)
            .ok_or_else(|| unavailable(unavailable_message))?;
        match chat.parent_of(&caller.conversation_id).await {
            Ok(None) => Ok(chat),
            Ok(Some(_)) => Err(Refusal::child_cannot_delegate()),
            Err(error) => Err(failed(error)),
        }
    }

    /// The conversation's running run's agent and session, if it has one.
    async fn working_run(
        &self,
        conversation_id: &ConversationID,
    ) -> Option<(AgentId, Option<String>)> {
        self.active_runs()
            .await
            .values()
            .find(|run| run.context.conversation_id == *conversation_id)
            .map(|run| {
                (
                    run.agent_id.clone(),
                    run.session_id.as_ref().map(|session| session.0.clone()),
                )
            })
    }

    async fn is_working(&self, conversation_id: &ConversationID) -> bool {
        self.working_run(conversation_id).await.is_some()
    }

    async fn child_state(
        &self,
        chat: &ChatService,
        child: &ConversationID,
    ) -> (ChildState, Option<ConversationRunSummary>) {
        if let Some((agent_id, session_id)) = self.working_run(child).await {
            let waiting = session_id
                .is_some_and(|session_id| self.permissions.has_pending(&agent_id, &session_id));
            let state = if waiting {
                ChildState::WaitingOnPermission
            } else {
                ChildState::Working
            };
            return (state, None);
        }
        let latest = chat
            .conversation_detail(child)
            .await
            .ok()
            .and_then(|detail| detail.latest_run_page.runs.into_iter().next());
        let state = match latest.as_ref().map(|run| &run.status) {
            Some(ConversationRunStatus::Failed) => ChildState::Failed,
            Some(ConversationRunStatus::Canceled | ConversationRunStatus::Interrupted) => {
                ChildState::Stopped
            }
            _ => ChildState::Idle,
        };
        (state, latest)
    }

    /// Whether the parent answers its own permission requests: Always
    /// allow on, or Claude or Codex in its bypass mode. A child copies it.
    async fn approves_automatically(&self, chat: &ChatService, parent: &ConversationID) -> bool {
        let Ok(detail) = chat.conversation_detail(parent).await else {
            return false;
        };
        if detail.conversation.always_allow_tool_actions {
            return true;
        }
        let Some((engine, mode)) = current_mode(&detail) else {
            return false;
        };
        self.registry
            .definition(&AgentId(engine.0))
            .ok()
            .and_then(|definition| definition.permission_bypass_mode())
            .is_some_and(|bypass| mode.as_deref() == Some(bypass))
    }

    /// Whether a parent that asks before acting may hand its child `mode`
    /// of `definition`: a mode that asks too, or the parent's own.
    async fn mode_asks(
        &self,
        chat: &ChatService,
        parent: &ConversationID,
        definition: &AgentDefinition,
        mode: &str,
    ) -> bool {
        if definition.asking_modes().contains(&mode) {
            return true;
        }
        let Ok(detail) = chat.conversation_detail(parent).await else {
            return false;
        };
        current_mode(&detail).is_some_and(|(engine, current)| {
            engine.0 == definition.agent_id.0 && current.as_deref() == Some(mode)
        })
    }

    /// A child recorded a tool call: its card's counts changed. Clients
    /// re-list at most once a second, and a change inside that second is
    /// told at its end; the run's end re-lists regardless.
    pub(super) fn child_activity_changed(&self, workspace_id: &WorkspaceID) {
        let now = Instant::now();
        let wait = {
            let mut told = self
                .delegation
                .activity_told
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match told.get_mut(workspace_id) {
                Some((_, true)) => return,
                Some((last, due)) if now.duration_since(*last) < ACTIVITY_REFRESH => {
                    *due = true;
                    Some(ACTIVITY_REFRESH - now.duration_since(*last))
                }
                _ => {
                    told.insert(workspace_id.clone(), (now, false));
                    None
                }
            }
        };
        let Some(wait) = wait else {
            self.notify_list_changed(workspace_id);
            return;
        };
        let Some(coordinator) = self.this.upgrade() else {
            return;
        };
        let workspace_id = workspace_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            coordinator
                .delegation
                .activity_told
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(workspace_id.clone(), (Instant::now(), false));
            coordinator.notify_list_changed(&workspace_id);
        });
    }

    fn notify_list_changed(&self, workspace_id: &WorkspaceID) {
        let notification = ProtocolNotification::new(
            METHOD_CONVERSATION_LIST_CHANGED,
            ConversationListChangedParams {
                workspace_id: workspace_id.clone(),
            },
        );
        if let Ok(value) = serde_json::to_value(notification) {
            let _ = self.outbound.notify(value);
        }
    }

    /// The conversation's working root, as a run needs it.
    async fn run_root(
        chat: &ChatService,
        conversation_id: &ConversationID,
    ) -> Result<(PathBuf, Option<ottam_protocol::ProjectID>), CoreError> {
        let root = chat.working_root(conversation_id).await?;
        if root.availability != WorkingRootAvailability::Available {
            return Err(CoreError::new(
                "workingRootUnavailable",
                "the Conversation's working root is unavailable",
            )
            .recoverable(true));
        }
        Ok((PathBuf::from(root.canonical_path), root.project_id))
    }

    async fn role(&self, caller: &AgentCaller) -> Role {
        let Some(chat) = self.chat(&caller.workspace_id) else {
            return Role::Parent;
        };
        match chat.parent_of(&caller.conversation_id).await {
            Ok(Some(_)) => Role::Child,
            _ => Role::Parent,
        }
    }

    /// The installed agents, in the registry's order: those whose adapter
    /// needs no install.
    fn installed_agents(&self) -> Vec<AgentDefinition> {
        self.registry
            .definitions()
            .into_iter()
            .filter(|definition| !self.registry.adapter_needs_install(definition))
            .collect()
    }

    /// Who runs a `delegate` call's task, and how.
    async fn delegation_target(
        &self,
        chat: &ChatService,
        caller: &AgentCaller,
        target: &DelegateTarget,
    ) -> Result<DelegationTarget, String> {
        let (engine, model, mode) = match target {
            DelegateTarget::Named(agent) => return self.named_target(agent).await,
            DelegateTarget::Agent {
                engine,
                model,
                mode,
            } => (engine, model, mode),
        };
        let (definition, own) = match engine {
            Some(engine) => {
                let installed = self.installed_agents();
                let listed = || {
                    installed
                        .iter()
                        .map(|definition| {
                            format!(
                                "{} ({})",
                                crate::server::engine_display_name(definition),
                                definition.agent_id.0
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                // An id names one agent; a display name may name several
                // setups of one product.
                let by_name: Vec<&AgentDefinition> = installed
                    .iter()
                    .filter(|definition| {
                        crate::server::engine_display_name(definition).eq_ignore_ascii_case(engine)
                    })
                    .collect();
                let found = installed
                    .iter()
                    .find(|definition| definition.agent_id.0.eq_ignore_ascii_case(engine))
                    .or(match by_name.as_slice() {
                        [only] => Some(*only),
                        _ => None,
                    });
                let Some(definition) = found.cloned() else {
                    return Err(if by_name.len() > 1 {
                        format!(
                            "More than one installed agent is called {engine}; pass its id. \
                             The installed agents are: {}.",
                            listed()
                        )
                    } else {
                        format!(
                            "No installed agent is called {engine}. The installed agents are: {}.",
                            listed()
                        )
                    });
                };
                let own = definition.agent_id == caller.agent_id;
                (definition, own)
            }
            None => (
                self.registry
                    .definition(&caller.agent_id)
                    .map_err(|_| "Ottam cannot find your agent to delegate to")?,
                true,
            ),
        };
        let catalog = self.delegation.catalog.get();
        if let Some(catalog) = catalog {
            self.learn_choices(catalog, &definition, model.is_some(), mode.is_some())
                .await;
        }
        let model_id = match model {
            Some(model) => {
                let models = catalog
                    .map(|catalog| catalog.models_for(&definition.agent_id))
                    .unwrap_or_default();
                Some(pick_choice(
                    model,
                    models
                        .iter()
                        .map(|option| (option.model_id.as_str(), option.display_name.as_str())),
                    "model",
                    &definition,
                )?)
            }
            // The caller's own agent runs on its model, as a subagent does.
            None if own => self.latest_model(chat, &caller.conversation_id).await,
            None => None,
        };
        let mode_id = match mode {
            Some(mode) => {
                let modes = catalog
                    .and_then(|catalog| catalog.session_selects_for(&definition.agent_id))
                    .map(|selects| selects.modes)
                    .unwrap_or_default();
                Some(pick_choice(
                    mode,
                    modes
                        .iter()
                        .map(|option| (option.id.as_str(), option.display_name.as_str())),
                    "mode",
                    &definition,
                )?)
            }
            None => definition.delegated_mode().map(str::to_owned),
        };
        Ok(DelegationTarget {
            name: crate::server::engine_display_name(&definition),
            model_id,
            mode_id,
            default_mode: mode.is_none(),
            instructions: String::new(),
            avatar_seed: Some(random_avatar_seed()),
            named_agent_id: None,
            definition,
        })
    }

    /// Asks `definition`'s agent for its models and modes when the call
    /// names one core has not seen yet, as for an agent never run in this
    /// home. Unchecked, a wrong name would fail the child instead of the
    /// call. A probe that fails or runs past `CHOICES_WAIT` leaves the name
    /// as given; the child's failure then reaches the parent.
    async fn learn_choices(
        &self,
        catalog: &Arc<ModelCatalogService>,
        definition: &AgentDefinition,
        names_model: bool,
        names_mode: bool,
    ) {
        let agent_id = &definition.agent_id;
        let unknown_model = names_model && catalog.models_for(agent_id).is_empty();
        let unknown_mode = names_mode
            && catalog
                .session_selects_for(agent_id)
                .is_none_or(|selects| selects.modes.is_empty());
        // An agent probed lately that still lists none has none to give.
        if !(unknown_model || unknown_mode) || catalog.recently_attempted(agent_id) {
            return;
        }
        match tokio::time::timeout(CHOICES_WAIT, catalog.probe_now(&self.registry, agent_id)).await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(kind = ?error.kind, "delegate could not read an agent's choices");
            }
            Err(_) => tracing::warn!("delegate stopped waiting for an agent's choices"),
        }
    }

    /// A failed run's error message. An agent that refused a model it
    /// does not offer adds its models, so the parent can pick one.
    fn failure_reason(&self, run: &ConversationRunSummary) -> Option<String> {
        let message = run
            .error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())?;
        let refused = run.error.get("kind").and_then(serde_json::Value::as_str)
            == Some("selectionUnavailable");
        let models = self
            .delegation
            .catalog
            .get()
            .filter(|_| refused)
            .map(|catalog| catalog.models_for(&AgentId(run.engine_id.0.clone())))
            .unwrap_or_default();
        // A refused mode leaves the model among them: no list then.
        let unknown_model = run
            .model_id
            .as_ref()
            .is_some_and(|model| !models.iter().any(|option| &option.model_id == model));
        if !unknown_model || models.is_empty() {
            return Some(message.to_owned());
        }
        let mut listed: Vec<String> = models
            .iter()
            .take(LISTED_MODELS)
            .map(|option| format!("{} ({})", option.display_name, option.model_id))
            .collect();
        if models.len() > LISTED_MODELS {
            listed.push(format!("and {} more", models.len() - LISTED_MODELS));
        }
        Some(format!("{message} Its models are: {}.", listed.join(", ")))
    }

    async fn named_target(&self, agent: &str) -> Result<DelegationTarget, String> {
        let agents = self.named_agents().await.map_err(|error| error.message)?;
        let Some(named) = agents
            .iter()
            .find(|named| named.name.eq_ignore_ascii_case(agent))
            .cloned()
        else {
            let names: Vec<&str> = agents.iter().map(|named| named.name.as_str()).collect();
            return Err(if names.is_empty() {
                "There are no named agents yet. Pass `engine` to delegate to an installed \
                 agent, or leave it out to delegate to your own."
                    .to_owned()
            } else {
                format!(
                    "There is no named agent called {agent}. The named agents are: {}.",
                    names.join(", ")
                )
            });
        };
        let definition = self
            .registry
            .definition(&AgentId(named.engine_id.clone()))
            .map_err(|_| {
                format!(
                    "{}'s agent was removed. The user can choose another for it in \
                     Settings › Agents › Named Agents.",
                    named.name
                )
            })?;
        let mode_id = named
            .mode_id
            .clone()
            .or_else(|| definition.delegated_mode().map(str::to_owned));
        Ok(DelegationTarget {
            default_mode: named.mode_id.is_none(),
            name: named.name,
            model_id: named.model_id,
            mode_id,
            instructions: named.instructions.trim().to_owned(),
            avatar_seed: None,
            named_agent_id: Some(named.id),
            definition,
        })
    }

    /// The model the conversation's latest run asked for.
    async fn latest_model(
        &self,
        chat: &ChatService,
        conversation: &ConversationID,
    ) -> Option<String> {
        chat.conversation_detail(conversation)
            .await
            .ok()?
            .latest_run_page
            .runs
            .into_iter()
            .next()?
            .model_id
    }

    async fn delegate(
        self: &Arc<Self>,
        caller: AgentCaller,
        command: Delegate,
    ) -> Result<ChildName, Refusal> {
        // The turn is read before anything awaits, so a Stop that lands
        // during the lookups below still counts against this call.
        let admitted = self.callers_turn(&caller).await;
        let parent = caller.conversation_id.clone();
        // The turn that called `delegate`, so clients can show the child
        // there even when the agent's transcript does not name the call: the
        // caller's own turn as the call arrived, never one that opens while
        // it works. A call from work no run tracks names no turn.
        let from_run = match &admitted {
            CallerTurn::Live(run) => Some(run.clone()),
            CallerTurn::Untracked | CallerTurn::Stopping => None,
        };
        let chat = self
            .parent_chat(&caller, "Ottam cannot delegate right now")
            .await?;
        // Outside the lock: reading an agent's choices may wait on a probe.
        let target = self
            .delegation_target(&chat, &caller, &command.target)
            .await
            .map_err(|message| Refusal::new(RefusalKind::UnknownTarget, message))?;
        let _starting = super::lock_conversation(&self.delegation.starting, &parent).await;
        // Again under the lock, which a delete takes: a parent deleted
        // while the call waited starts no child.
        let chat = self
            .parent_chat(&caller, "Ottam cannot delegate right now")
            .await?;
        let Delegate {
            title,
            prompt,
            target: request_target,
            worktree: isolated,
        } = command;
        let request_mode = match request_target {
            DelegateTarget::Agent { mode, .. } => mode,
            DelegateTarget::Named(_) => None,
        };
        let definition = &target.definition;
        let working = self
            .working_children(&chat, &parent)
            .await
            .map_err(|message| Refusal::new(RefusalKind::Failed, message))?;
        if working.len() >= MAX_WORKING_CHILDREN {
            return Err(Refusal::new(
                RefusalKind::TooManyWorking,
                format!(
                    "{MAX_WORKING_CHILDREN} delegated agents are already working: {}. Wait \
                     for one to report back before delegating again.",
                    working.join(", ")
                ),
            ));
        }
        let parent_approves = self.approves_automatically(&chat, &parent).await;
        let mut mode_id = target.mode_id.clone();
        // A child's starting mode may act without asking (Oh-My-Pi's
        // `default`); a parent that asks gets its read-only mode instead.
        let read_only_mode = definition.read_only_mode();
        if target.default_mode && !parent_approves && mode_id.as_deref() != read_only_mode {
            if let Some(mode) = mode_id.as_deref() {
                if !self.mode_asks(&chat, &parent, definition, mode).await {
                    mode_id = read_only_mode.map(str::to_owned);
                }
            }
        }
        // A child in its agent's read-only mode asks before it acts,
        // whatever its parent allows: Always allow would answer for it.
        let read_only =
            read_only_mode.is_some_and(|read_only| mode_id.as_deref() == Some(read_only));
        // An ad-hoc mode is the parent's choice, not the user's, so it may
        // not skip the questions the parent itself would be asked: a parent
        // that asks hands its child only a mode that asks too, or its own.
        let chosen = mode_id
            .as_deref()
            .filter(|_| request_mode.is_some() && !parent_approves);
        if let Some(mode) = chosen {
            if !self.mode_asks(&chat, &parent, definition, mode).await {
                let asking = match definition.asking_modes() {
                    [] => String::new(),
                    modes => format!(", or pick one that asks: {}", modes.join(", ")),
                };
                return Err(Refusal::new(
                    RefusalKind::ModeNotAllowed,
                    format!(
                        "This conversation asks before acting, so a delegated agent cannot \
                         run in {}'s {mode} mode, which may act without asking. Leave \
                         `mode` out{asking}.",
                        target.name
                    ),
                ));
            }
        }
        let approves = !read_only && parent_approves;
        let root = chat.working_root(&parent).await.map_err(failed)?;
        // A child without `worktree` shares this folder; one with it is cut
        // from it. Neither while Git removes it; the child's start checks
        // again.
        if self
            .delegation
            .worktree_gate()
            .removing(std::path::Path::new(&root.canonical_path))
        {
            return Err(Refusal::new(
                RefusalKind::Worktree,
                "This conversation's worktree is being removed, so nothing was started.",
            ));
        }
        let selection = match (root.project_id.clone(), root.source_id.clone()) {
            (Some(project_id), Some(source_id)) => WorkingRootSelection::Project {
                project_id,
                source_id,
            },
            _ => WorkingRootSelection::WorkspaceFiles,
        };
        let task_name = task_title(title.as_deref(), &prompt);
        // The commit point, before the first write, the checkout or the
        // child: a turn stopped or ended meanwhile, a probe's or a lookup's
        // wait included, has no one to start a child for. A turn that ends
        // after this check still gets its child.
        self.refuse_if_stale(&caller, &admitted, TURN_ENDED).await?;
        // Last before the child is recorded, so a refusal above leaves no
        // checkout to undo.
        let checkout = if isolated {
            let (host, held) = self.child_checkout(&caller, &root, &task_name).await?;
            // A checkout waits on git, so a turn stopped meanwhile drops it
            // here rather than start a child for no one.
            if let Err(refusal) = self.refuse_if_stale(&caller, &admitted, TURN_ENDED).await {
                host.discard(held).await;
                return Err(refusal);
            }
            Some((host, held))
        } else {
            None
        };
        let body = if target.instructions.is_empty() {
            prompt.clone()
        } else {
            format!("{}\n\n{}", target.instructions, prompt)
        };
        let task = DelegationTask {
            title: task_name,
            prompt: prompt.clone(),
            instructions: target.instructions.clone(),
            started_by_engine_id: Some(EngineID(caller.agent_id.0.clone())),
        };
        let title = format!("{}: {}", target.name, task.title);
        let child = NewChild {
            link: ChildLink {
                parent: parent.clone(),
                agent_name: target.name.clone(),
                task_title: task.title.clone(),
                delegation_key: delegation_key(&prompt),
                always_allow_tool_actions: approves,
                avatar_seed: target.avatar_seed,
                named_agent_id: target.named_agent_id.clone(),
                from_run,
            },
            task,
        };
        // Without `worktree` the child works where its parent does, a
        // worktree included; with it, in a new worktree of its own.
        let created = chat
            .create_conversation(
                selection,
                Vec::new(),
                Some(title),
                Some(ConversationInitialMessage {
                    body,
                    idempotency_key: uuid::Uuid::now_v7().to_string(),
                    attachment_ids: Vec::new(),
                }),
                checkout.as_ref().map(|(_, held)| NewWorktreeSource {
                    canonical_path: held.created.canonical_path.clone(),
                    worktree: held.created.worktree.clone(),
                }),
                Some(child),
            )
            .await;
        let created = match (created, checkout) {
            (Ok(created), _) => created,
            (Err(error), checkout) => {
                if let Some((host, held)) = checkout {
                    host.discard(held).await;
                }
                return Err(failed(error));
            }
        };
        let child = created.conversation.conversation.conversation_id.clone();
        let input = created.initial_input.ok_or_else(|| {
            Refusal::new(
                RefusalKind::Failed,
                "the delegated conversation has no first message",
            )
        })?;
        self.notify_list_changed(&caller.workspace_id);
        let started = match Self::run_root(&chat, &child).await {
            Ok((root, project_id)) => {
                self.start_run(
                    ConversationStartRunParams {
                        workspace_id: caller.workspace_id.clone(),
                        conversation_id: child.clone(),
                        engine_id: EngineID(definition.agent_id.0.clone()),
                        model_id: target.model_id.clone(),
                        mode_id,
                        thought_level_id: None,
                        run_input_id: input.run_input_id,
                    },
                    chat.clone(),
                    root,
                    project_id,
                    false,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = started {
            // A failed call started no child, so the parent's card for it
            // must not claim this one, nor the next call with this prompt.
            if let Err(error) = chat.forget_delegation_key(&child).await {
                tracing::warn!(kind = error.kind, "a failed child kept its delegation key");
            }
            return Err(Refusal::new(
                RefusalKind::Failed,
                format!(
                    "Ottam opened a conversation for {} ({}), but its agent could not \
                     start: {}",
                    target.name, child.0, error.message
                ),
            ));
        }
        Ok(ChildName {
            name: target.name,
            conversation_id: child,
        })
    }

    /// A new worktree for a child, cut from where its parent's checkout
    /// stands: the parent's branch, or its commit on a detached HEAD.
    async fn child_checkout(
        &self,
        caller: &AgentCaller,
        parent_root: &WorkingRootSummary,
        task_name: &str,
    ) -> Result<(WorktreeHost, HeldCheckout), Refusal> {
        let project_id = parent_root
            .project_id
            .as_ref()
            .filter(|_| parent_root.kind == WorkingRootKind::Project)
            .ok_or_else(|| {
                Refusal::new(
                    RefusalKind::Worktree,
                    "This conversation does not work in a git project, so a delegated agent \
                     cannot get a worktree, and nothing was started. Delegate without \
                     `worktree` to share this folder.",
                )
            })?;
        if parent_root.availability != WorkingRootAvailability::Available {
            return Err(Refusal::new(
                RefusalKind::Worktree,
                "This conversation's folder is unavailable, so no worktree can be cut from \
                 it, and nothing was started.",
            ));
        }
        let host = self
            .delegation
            .host
            .get()
            .and_then(|host| host.worktrees.clone())
            .ok_or_else(|| {
                Refusal::new(
                    RefusalKind::Unavailable,
                    "Ottam cannot create worktrees right now, so nothing was started.",
                )
            })?;
        let (Ok(workspace_id), Ok(project_id)) = (
            WorkspaceId::try_from(caller.workspace_id.0.as_str()),
            ProjectId::try_from(project_id.0.as_str()),
        ) else {
            return Err(Refusal::new(
                RefusalKind::Worktree,
                "Ottam could not tell which project to cut a worktree from.",
            ));
        };
        let held = host
            .checkout(
                workspace_id,
                project_id,
                parent_root.canonical_path.clone(),
                task_name.to_owned(),
            )
            .await
            .map_err(|error| {
                Refusal::new(
                    RefusalKind::Worktree,
                    format!(
                        "Ottam could not create a worktree for the delegated agent, so \
                         nothing was started: {}",
                        error.message
                    ),
                )
            })?;
        Ok((host, held))
    }

    async fn list_children(&self, caller: AgentCaller) -> Result<Vec<ChildListing>, Refusal> {
        let chat = self
            .parent_chat(&caller, "Ottam cannot list children right now")
            .await?;
        let children = chat
            .children(&caller.conversation_id)
            .await
            .map_err(failed)?;
        let mut listing = Vec::new();
        for child in children {
            let (state, latest) = self.child_state(&chat, &child.conversation_id).await;
            let worktree =
                match Self::own_worktree(&chat, &caller.conversation_id, &child.conversation_id)
                    .await
                {
                    Some(root) => Some(worktree_report(&chat, &root).await),
                    None => None,
                };
            let mut report_excerpt = None;
            if let Some(run) = latest {
                let report = chat
                    .final_report(&child.conversation_id, &run.run_id)
                    .await
                    .unwrap_or_default();
                if !report.trim().is_empty() {
                    report_excerpt = Some(excerpt(&report, LIST_EXCERPT_CHARS));
                }
            }
            listing.push(ChildListing {
                child: ChildName {
                    name: child.name,
                    conversation_id: child.conversation_id,
                },
                state,
                worktree,
                report_excerpt,
            });
        }
        Ok(listing)
    }

    /// The caller's own conversation: what it is, who is running it, the
    /// agents around it, and the tokens it used as the agents reported them.
    async fn conversation_info(&self, caller: AgentCaller) -> Result<String, Refusal> {
        let chat = self
            .chat(&caller.workspace_id)
            .ok_or_else(|| unavailable("Ottam cannot describe this conversation right now"))?;
        let me = &caller.conversation_id;
        let detail = chat.conversation_detail(me).await.map_err(failed)?;
        let conversation = &detail.conversation;
        let mut lines = vec![
            format!("Conversation: {}", me.0),
            format!("Title: {}", conversation.title),
            format!("Workspace: {}", detail.workspace.display_name),
            format!(
                "Working folder: {} ({})",
                conversation.working_root.canonical_path, conversation.working_root.display_name
            ),
        ];
        let runs = &detail.latest_run_page.runs;
        let caller_session = caller.session_id.as_ref().map(|session| session.0.as_str());
        let own_run = runs.iter().find(|run| {
            run.agent_session_id.as_ref().map(|id| id.0.as_str()) == caller_session
                && caller_session.is_some()
        });
        let session = chat
            .active_agent_session(me, None)
            .await
            .ok()
            .flatten()
            .filter(|session| session.external_session_id.as_deref() == caller_session);
        let mut you = format!("You: {}", self.agent_label(&caller.agent_id));
        if let Some(run) = own_run {
            you.push_str(&format!(", engine {}", run.engine_id.0));
            if let Some(model) = &run.model_id {
                you.push_str(&format!(", model {model}"));
            }
        }
        if let Some(mode) = session
            .as_ref()
            .and_then(|session| session.current_mode_id.as_deref())
            .or_else(|| own_run.and_then(|run| run.mode_id.as_deref()))
        {
            you.push_str(&format!(", mode {mode}"));
        }
        if let Some(session) = caller_session {
            you.push_str(&format!(" (agent session {session})"));
        }
        lines.push(you);
        let mut earlier = Vec::new();
        for run in runs
            .iter()
            .filter(|run| run.agent_session_id.as_ref().map(|id| id.0.as_str()) != caller_session)
        {
            let agent = match &run.model_id {
                Some(model) => format!("{} ({model})", run.engine_id.0),
                None => run.engine_id.0.clone(),
            };
            if !earlier.contains(&agent) {
                earlier.push(agent);
            }
        }
        if !earlier.is_empty() {
            lines.push(format!(
                "Other sessions in this conversation ran on: {}",
                earlier.join(", ")
            ));
        }
        if let Ok(Some(parent)) = chat.parent_of(me).await {
            lines.push(format!(
                "Delegated by: conversation {} (get_session_messages reads it)",
                parent.0
            ));
        }
        if let Ok(children) = chat.children(me).await {
            if !children.is_empty() {
                lines.push(format!(
                    "Delegated agents: {} (list_children lists them)",
                    children.len()
                ));
            }
        }
        lines.push(String::new());
        lines.extend(usage_lines(
            runs,
            detail.latest_run_page.next_cursor.is_some(),
        ));
        if let Some(context) = session
            .as_ref()
            .and_then(|session| session.context_usage.as_deref())
            .and_then(|usage| serde_json::from_str::<ConversationContextUsage>(usage).ok())
        {
            lines.push(format!(
                "Context: {} of {} tokens used, as your agent last reported.",
                context.used, context.size
            ));
        }
        Ok(lines.join("\n"))
    }

    /// An agent instance's name as the user knows it: its label, or its
    /// product's name.
    fn agent_label(&self, agent_id: &AgentId) -> String {
        match self.registry.definition(agent_id) {
            Ok(definition) => definition.instance.as_ref().map_or_else(
                || definition.presentation.product_name.to_owned(),
                |instance| instance.label.clone(),
            ),
            Err(_) => agent_id.0.clone(),
        }
    }

    /// A child's working root when it works in a worktree of its own rather
    /// than its parent's folder.
    async fn own_worktree(
        chat: &ChatService,
        parent: &ConversationID,
        child: &ConversationID,
    ) -> Option<WorkingRootSummary> {
        let root = chat.working_root(child).await.ok()?;
        root.worktree.as_ref()?;
        let parent_source = chat
            .working_root(parent)
            .await
            .ok()
            .and_then(|root| root.source_id);
        (root.source_id.is_some() && root.source_id != parent_source).then_some(root)
    }

    /// `remove_child_worktree`: remove a finished child's worktree once
    /// nothing in it would be lost. The child's conversation stays,
    /// detached; anything the parent cannot prove merged is the user's to
    /// delete.
    async fn remove_child_worktree(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> Result<RemovedWorktree, Refusal> {
        let chat = self
            .parent_chat(&caller, "Ottam cannot remove worktrees right now")
            .await?;
        let host = self
            .delegation
            .host
            .get()
            .and_then(|host| host.worktrees.clone())
            .ok_or_else(|| {
                Refusal::new(
                    RefusalKind::Unavailable,
                    "Ottam cannot remove worktrees right now",
                )
            })?;
        let kept = |message: String| Refusal::new(RefusalKind::Worktree, message);
        let parent = caller.conversation_id.clone();
        // With `delegate` and `message_child`, so neither starts this child
        // while its worktree is checked. It is let go before the dispatcher
        // is asked, since a delete waits on it there.
        let starting = super::lock_conversation(&self.delegation.starting, &parent).await;
        let child = Self::resolve_child(&chat, &parent, &child).await?;
        let name = format!("{} ({})", child.name, child.conversation_id.0);
        let Some(root) = Self::own_worktree(&chat, &parent, &child.conversation_id).await else {
            return Err(kept(format!(
                "{name} works in your folder, not a worktree of its own, so there is no \
                 worktree to remove."
            )));
        };
        let (Some(worktree), Some(source_id)) = (root.worktree.clone(), root.source_id.clone())
        else {
            return Err(kept(format!(
                "Ottam could not tell which worktree {name} works in."
            )));
        };
        if root.availability != WorkingRootAvailability::Available {
            let (removed, unavailable) = unavailable_worktree(&chat, &root, &worktree.branch).await;
            return Err(kept(if removed == Some(true) {
                format!("{name}'s {unavailable} already.")
            } else {
                format!("{name}'s {unavailable}, so nothing was removed.")
            }));
        }
        let still_working = || {
            kept(format!(
                "{name} is still working, so its worktree was kept. Wait for its report \
                 before removing it."
            ))
        };
        if self.is_working(&child.conversation_id).await {
            return Err(still_working());
        }
        let parent_root = chat.working_root(&parent).await.map_err(failed)?;
        let (path, branch, base) = (
            root.canonical_path.clone(),
            worktree.branch.clone(),
            worktree.base_commit.clone(),
        );
        let parent_path = parent_root.canonical_path.clone();
        let checked =
            crate::git::run_blocking("worktreeRemovalCheck", move || -> Result<_, CoreError> {
                use ottam_git::git;
                let changes = git::worktree_changes(&path, &branch, &base)?;
                let parent_head = git::head_commit(&parent_path)?;
                let mut unmerged = false;
                for commit in [
                    git::branch_commit(&path, &branch)?,
                    git::head_commit(&path)?,
                ]
                .into_iter()
                .flatten()
                {
                    unmerged |= match &parent_head {
                        Some(head) => !git::is_ancestor(&parent_path, &commit, head)?,
                        None => true,
                    };
                }
                Ok((changes, unmerged))
            })
            .await;
        let (changes, unmerged) = checked.map_err(|error| {
            kept(format!(
                "Ottam could not read {name}'s worktree, so it was kept: {}",
                error.message
            ))
        })?;
        if changes.uncommitted > 0 {
            return Err(kept(format!(
                "{name}'s worktree has {}, so it was kept. Ask {} to commit them, or leave \
                 the worktree for the user to delete.",
                count(changes.uncommitted, "uncommitted file"),
                child.name
            )));
        }
        if unmerged {
            return Err(kept(format!(
                "{name}'s worktree has commits your checkout at {} does not contain, so it \
                 was kept. Merge branch {} first, or leave the worktree for the user to \
                 delete.",
                parent_root.canonical_path, worktree.branch
            )));
        }
        let (Ok(source_id), Ok(conversation)) = (
            ProjectSourceId::try_from(source_id.0.as_str()),
            ConversationId::try_from(child.conversation_id.0.as_str()),
        ) else {
            return Err(kept(format!(
                "Ottam could not tell which worktree {name} works in."
            )));
        };
        // Marked before the lock goes, so `message_child` refuses this child
        // until the removal answers.
        let folder = PathBuf::from(&root.canonical_path);
        let removing = match RemovingWorktree::mark(self, folder) {
            Ok(removing) => removing,
            Err(MarkRefused::Removing) => {
                return Err(kept(format!("{name}'s worktree is already being removed.")))
            }
            Err(MarkRefused::Starting) => return Err(still_working()),
        };
        drop(starting);
        let removal = host
            .remove_sole(SoleRemoval {
                workspace_id: caller.workspace_id.clone(),
                source_id,
                conversation,
                parent_path: parent_root.canonical_path.clone(),
                // The mark goes with the removal: a caller dropped while Git
                // works leaves the folder marked until the job is done.
                mark: Box::new(removing),
            })
            .await
            .map_err(|error| match error.kind {
                "worktreeShared" => kept(format!(
                    "Another conversation also works in {name}'s worktree, so it was kept."
                )),
                "conversationWorking" => still_working(),
                _ => kept(format!("{name}'s worktree was kept: {}", error.message)),
            })?;
        // Git checked the folder again as it removed it; nothing was
        // detached when it refused.
        if !removal.removed {
            return Err(kept(format!(
                "{name}'s worktree at {} was kept: {}",
                removal.path,
                removal
                    .message
                    .as_deref()
                    .unwrap_or("Ottam could not remove it.")
            )));
        }
        Ok(RemovedWorktree {
            child: ChildName {
                name: child.name,
                conversation_id: child.conversation_id,
            },
            path: removal.path,
            branch: removal.branch,
            branch_kept: removal.branch_kept,
            note: removal.message,
        })
    }

    /// One of `parent`'s children, by conversation id, or by its task title
    /// or agent name when only one child has it.
    async fn resolve_child(
        chat: &ChatService,
        parent: &ConversationID,
        reference: &str,
    ) -> Result<DelegatedChild, Refusal> {
        let unknown = |message: String| Refusal::new(RefusalKind::UnknownChild, message);
        let children = chat.children(parent).await.map_err(failed)?;
        if children.is_empty() {
            return Err(unknown(
                "This conversation has not delegated to any agent.".to_owned(),
            ));
        }
        let reference = reference.trim();
        if let Some(child) = children
            .iter()
            .find(|child| child.conversation_id.0 == reference)
        {
            return Ok(child.clone());
        }
        let named: Vec<&DelegatedChild> = children
            .iter()
            .filter(|child| {
                child.task_title.eq_ignore_ascii_case(reference)
                    || child.name.eq_ignore_ascii_case(reference)
            })
            .collect();
        let listing = || {
            children
                .iter()
                .map(|child| {
                    format!(
                        "{} \"{}\" ({})",
                        child.name, child.task_title, child.conversation_id.0
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        match named.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(unknown(format!(
                "No delegated agent of this conversation is {reference}. Its agents are: {}.",
                listing()
            ))),
            _ => Err(unknown(format!(
                "More than one delegated agent is {reference}; name one by its conversation \
                 id: {}.",
                listing()
            ))),
        }
    }

    /// `parent`'s working children, as "name (conversation)".
    async fn working_children(
        &self,
        chat: &ChatService,
        parent: &ConversationID,
    ) -> Result<Vec<String>, String> {
        let children = chat.children(parent).await.map_err(|error| error.message)?;
        let mut working = Vec::new();
        for child in &children {
            if self.is_working(&child.conversation_id).await {
                working.push(format!("{} ({})", child.name, child.conversation_id.0));
            }
        }
        Ok(working)
    }

    async fn message_child(
        self: &Arc<Self>,
        caller: AgentCaller,
        child: String,
        message: String,
    ) -> Result<(ChildName, Delivery), Refusal> {
        let admitted = self.callers_turn(&caller).await;
        let chat = self
            .parent_chat(&caller, "Ottam cannot send messages right now")
            .await?;
        let parent = caller.conversation_id.clone();
        // Waking an idle child counts against the cap as delegating does.
        // Held before the worktree is read, so a removal still checking
        // finishes first; one waiting on the dispatcher is marked, and this
        // refuses instead of storing the message.
        let _starting = super::lock_conversation(&self.delegation.starting, &parent).await;
        // Under the lock, which a delete takes: a child its deleted parent
        // let go of is no longer this caller's to message.
        let child = Self::resolve_child(&chat, &parent, &child).await?;
        let folder = chat
            .working_root(&child.conversation_id)
            .await
            .map(|root| PathBuf::from(root.canonical_path))
            .map_err(failed)?;
        if self.delegation.worktree_gate().removing(&folder) {
            return Err(Refusal::new(
                RefusalKind::Worktree,
                format!(
                    "{} ({}) cannot work now: its worktree is being removed.",
                    child.name, child.conversation_id.0
                ),
            ));
        }
        if let Some(root) = Self::own_worktree(&chat, &parent, &child.conversation_id).await {
            if root.availability != WorkingRootAvailability::Available {
                let branch = root
                    .worktree
                    .as_ref()
                    .map(|worktree| worktree.branch.clone())
                    .unwrap_or_default();
                let (removed, unavailable) = unavailable_worktree(&chat, &root, &branch).await;
                let name = format!("{} ({})", child.name, child.conversation_id.0);
                return Err(Refusal::new(
                    RefusalKind::Worktree,
                    match removed {
                        Some(true) => format!(
                            "{name} cannot work again: its {unavailable}. Its conversation \
                             stays readable with get_session_messages; to continue its work, \
                             delegate a new task."
                        ),
                        Some(false) => format!(
                            "{name} cannot work now: its {unavailable}. The user can add the \
                             project back to this workspace."
                        ),
                        None => format!("{name} cannot work now: its {unavailable}."),
                    },
                ));
            }
        }
        if !self.is_working(&child.conversation_id).await {
            let working = self
                .working_children(&chat, &parent)
                .await
                .map_err(|message| Refusal::new(RefusalKind::Failed, message))?;
            if working.len() >= MAX_WORKING_CHILDREN {
                return Err(Refusal::new(
                    RefusalKind::TooManyWorking,
                    format!(
                        "{MAX_WORKING_CHILDREN} delegated agents are already working: {}. \
                         Wait for one to report back before messaging {}, which is idle.",
                        working.join(", "),
                        child.name
                    ),
                ));
            }
        }
        let note = DelegationNote {
            child_conversation_id: child.conversation_id.clone(),
            child_name: self.agent_label(&caller.agent_id),
            kind: DelegationNoteKind::ParentMessage,
            state: DelegationNoteState::Completed,
            excerpt: excerpt(&message, NOTE_EXCERPT_CHARS),
            waits_for_user: false,
            deferred: false,
            run_id: None,
            stop_cause: None,
        };
        // The commit point, as for `delegate`.
        self.refuse_if_stale(
            &caller,
            &admitted,
            "Your turn ended before the message was sent, so nothing was sent.",
        )
        .await?;
        chat.post_note(&child.conversation_id, &note, message, false)
            .await
            .map_err(failed)?;
        let delivered = self
            .try_deliver(&chat, &child.conversation_id)
            .await
            .map_err(|error| {
                Refusal::new(
                    RefusalKind::Failed,
                    format!(
                        "The message is in {}'s conversation ({}), but its agent could not \
                         start: {}",
                        child.name, child.conversation_id.0, error.message
                    ),
                )
            })?;
        let delivery = if delivered.is_some() {
            Delivery::Now
        } else {
            Delivery::AtTurnEnd
        };
        Ok((
            ChildName {
                name: child.name,
                conversation_id: child.conversation_id,
            },
            delivery,
        ))
    }

    async fn message_parent(
        self: &Arc<Self>,
        caller: AgentCaller,
        message: String,
    ) -> Result<Delivery, Refusal> {
        let chat = self
            .chat(&caller.workspace_id)
            .ok_or_else(|| unavailable("Ottam cannot send messages right now"))?;
        let child = caller.conversation_id.clone();
        let (parent, name) = chat
            .delegation_of(&child)
            .await
            .map_err(failed)?
            .ok_or_else(Refusal::not_delegated)?;
        // The cap is read, and the note delivered, under the lock every
        // delivery counts wake-ups under, so the reply says what happened.
        let _delivering = super::lock_conversation(&self.delegation.delivering, &parent).await;
        let capped = self.wake_ups_capped(&parent, &child);
        let note = DelegationNote {
            child_conversation_id: child.clone(),
            child_name: name,
            kind: DelegationNoteKind::ChildMessage,
            state: DelegationNoteState::Completed,
            excerpt: excerpt(&message, NOTE_EXCERPT_CHARS),
            waits_for_user: capped,
            deferred: false,
            run_id: None,
            stop_cause: None,
        };
        chat.post_note(&parent, &note, message, false)
            .await
            .map_err(failed)?;
        if capped {
            return Ok(Delivery::HeldForUser);
        }
        let delivered = self
            .deliver_waiting_locked(&chat, &parent)
            .await
            .map_err(failed)?;
        Ok(if delivered.is_some() {
            Delivery::Now
        } else {
            Delivery::AtTurnEnd
        })
    }

    async fn stop_child(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> Result<(ChildName, ChildStop), Refusal> {
        let chat = self
            .parent_chat(&caller, "Ottam cannot stop agents right now")
            .await?;
        let child = Self::resolve_child(&chat, &caller.conversation_id, &child).await?;
        let name = ChildName {
            name: child.name.clone(),
            conversation_id: child.conversation_id.clone(),
        };
        let run_id = self.active_run_id(&child.conversation_id).await;
        let Some(run_id) = run_id else {
            let (state, _) = self.child_state(&chat, &child.conversation_id).await;
            return Ok((name, ChildStop::NotWorking(state)));
        };
        self.delegation
            .stopped_by_parent_agent()
            .insert(run_id.clone());
        if let Err(error) = self
            .cancel_conversation_run(&chat, &child.conversation_id, &run_id)
            .await
        {
            self.delegation.stopped_by_parent_agent().remove(&run_id);
            return Err(Refusal::new(
                RefusalKind::Failed,
                format!("{} could not be stopped: {}", child.name, error.message),
            ));
        }
        Ok((name, ChildStop::Stopped))
    }

    /// The conversation a history tool reads: one of the caller's children,
    /// the caller's parent (a child's default), or the caller itself (the
    /// default for a conversation that was not delegated).
    async fn history_target(
        chat: &ChatService,
        caller: &AgentCaller,
        conversation: Option<String>,
    ) -> Result<ConversationID, Refusal> {
        let me = &caller.conversation_id;
        let parent = chat.parent_of(me).await.map_err(failed)?;
        match conversation.as_deref().map(str::trim) {
            None | Some("") => Ok(parent.unwrap_or_else(|| me.clone())),
            Some(reference) if reference == me.0 => Ok(me.clone()),
            Some(reference) if parent.as_ref().is_some_and(|parent| parent.0 == reference) => {
                Ok(ConversationID(reference.to_owned()))
            }
            Some(reference) => match Self::resolve_child(chat, me, reference).await {
                Ok(child) => Ok(child.conversation_id),
                Err(_) if parent.is_some() => Err(Refusal::new(
                    RefusalKind::UnknownChild,
                    format!(
                        "You can read your parent's conversation ({}) and your own, not \
                         {reference}.",
                        parent.map(|parent| parent.0).unwrap_or_default()
                    ),
                )),
                Err(error) => Err(error),
            },
        }
    }

    async fn read_history(
        &self,
        caller: AgentCaller,
        command: ReadHistory,
    ) -> Result<String, Refusal> {
        let chat = self
            .chat(&caller.workspace_id)
            .ok_or_else(|| unavailable("Ottam cannot read history right now"))?;
        let target = Self::history_target(&chat, &caller, command.conversation).await?;
        let limit = command.limit.map_or(HISTORY_DEFAULT_ENTRIES, |limit| {
            (limit as usize).clamp(1, HISTORY_MAX_ENTRIES)
        });
        chat.history_page(&target, command.before, limit)
            .await
            .map_err(failed)
    }

    async fn read_tool_call(
        &self,
        caller: AgentCaller,
        command: ReadToolCall,
    ) -> Result<String, Refusal> {
        let chat = self
            .chat(&caller.workspace_id)
            .ok_or_else(|| unavailable("Ottam cannot read history right now"))?;
        let target = Self::history_target(&chat, &caller, command.conversation).await?;
        chat.tool_output(&target, &command.tool_call_id, command.offset.unwrap_or(0))
            .await
            .map_err(failed)
    }

    /// Whether `child` has caused its 5 automatic follow-ups in `parent`
    /// since the user last wrote there.
    fn wake_ups_capped(&self, parent: &ConversationID, child: &ConversationID) -> bool {
        self.delegation
            .wake_ups()
            .get(parent)
            .and_then(|counts| counts.get(child))
            .is_some_and(|count| *count >= MAX_WAKE_UPS)
    }

    /// Whether `note` would wake `parent` past its child's cap. Deferred
    /// reports wake no one, and a parent's messages are not capped.
    fn past_wake_cap(&self, parent: &ConversationID, note: &DelegationNote) -> bool {
        !note.deferred
            && note.kind != DelegationNoteKind::ParentMessage
            && self.wake_ups_capped(parent, &note.child_conversation_id)
    }

    /// The status block a core-written follow-up ends with.
    async fn status_block(&self, chat: &ChatService, parent: &ConversationID) -> String {
        let Ok(children) = chat.children(parent).await else {
            return String::new();
        };
        let mut states = Vec::new();
        for child in &children {
            let (state, _) = self.child_state(chat, &child.conversation_id).await;
            states.push(format!(
                "{} ({}): {}",
                child.name,
                child.conversation_id.0,
                state.label()
            ));
        }
        if states.is_empty() {
            String::new()
        } else {
            format!("\n\nYour delegated agents now: {}.", states.join("; "))
        }
    }

    /// What the notes are, for the line that opens the prompt carrying
    /// them. A child's notes are its parent's messages; a parent's are its
    /// children's reports and messages.
    fn notes_heading(notes: &[WaitingNote]) -> &'static str {
        if notes
            .iter()
            .all(|waiting| waiting.note.kind == DelegationNoteKind::ParentMessage)
        {
            "Messages from the agent that delegated this task to you"
        } else {
            "Reports and messages from agents you delegated to"
        }
    }

    fn reports(notes: &[WaitingNote]) -> String {
        notes
            .iter()
            .map(|waiting| {
                let note = &waiting.note;
                let body = waiting.report.trim();
                match note.kind {
                    DelegationNoteKind::Report => {}
                    DelegationNoteKind::ChildMessage => {
                        return format!(
                            "## {} sent a message while it works (conversation {})\n\n{}",
                            note.child_name,
                            note.child_conversation_id.0,
                            excerpt(body, REPORT_PROMPT_CHARS)
                        );
                    }
                    DelegationNoteKind::ParentMessage => {
                        return format!(
                            "## From {}\n\n{}\n\nYour final message reaches it when you \
                             finish; message_parent reaches it sooner.",
                            note.child_name,
                            excerpt(body, REPORT_PROMPT_CHARS)
                        );
                    }
                }
                let ended = match (note.state, note.stop_cause) {
                    (DelegationNoteState::Completed, _) => "finished",
                    (DelegationNoteState::Failed, _) => "failed",
                    (DelegationNoteState::Stopped, Some(DelegationStopCause::Quit)) => {
                        "was stopped when Ottam quit"
                    }
                    (DelegationNoteState::Stopped, Some(DelegationStopCause::ParentStopped)) => {
                        "was stopped when the user stopped your turn"
                    }
                    (DelegationNoteState::Stopped, Some(DelegationStopCause::User)) => {
                        "was stopped by the user in its own conversation"
                    }
                    (DelegationNoteState::Stopped, Some(DelegationStopCause::ParentAgent)) => {
                        "was stopped by you"
                    }
                    (DelegationNoteState::Stopped, None) => "was stopped",
                };
                let report = if body.is_empty() {
                    "(no final message)".to_owned()
                } else if body.chars().count() > REPORT_PROMPT_CHARS {
                    format!(
                        "{}\n\n(The report goes on. get_session_messages with conversation \
                         {} and limit=1 reads it whole.)",
                        excerpt(body, REPORT_PROMPT_CHARS),
                        note.child_conversation_id.0
                    )
                } else {
                    body.to_owned()
                };
                format!(
                    "## {} {ended} (conversation {})\n\n{report}",
                    note.child_name, note.child_conversation_id.0
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Starts a run of `params`. One the user started also delivers the
    /// conversation's waiting notes, ahead of their message, and resets its
    /// children's wake-up counts.
    pub(super) async fn start_run(
        self: &Arc<Self>,
        params: ConversationStartRunParams,
        chat: ChatService,
        working_root: PathBuf,
        project_id: Option<ottam_protocol::ProjectID>,
        from_user: bool,
    ) -> Result<ottam_protocol::ConversationStartRunResult, CoreError> {
        if !from_user {
            // Continue, Send to Parent, deliveries and delegation start off
            // the dispatcher, so they pass the removal gate; held until the
            // run is registered. A user's own start runs on the dispatcher,
            // which refuses a removal of a working child itself.
            let _starting = StartingRun::begin(&self.delegation, &working_root)?;
            return self
                .start_conversation_run_with(params, chat, working_root, project_id, None, false)
                .await;
        }
        let conversation = params.conversation_id.clone();
        let workspace_id = params.workspace_id.clone();
        self.user_wrote(&conversation);
        // Held across the start, so a delivery waits for this run rather
        // than carrying the same notes in a run of its own.
        let _delivering =
            super::lock_conversation(&self.delegation.delivering, &conversation).await;
        // Only a start that can take its input carries notes: a repeat of an
        // input already started is refused below, and must mark none of the
        // notes it will never send. The lock keeps the input's state.
        let pending = chat
            .run_input(&conversation, &params.run_input_id)
            .await
            .is_ok_and(|input| input.status == ottam_protocol::RunInputStatus::Pending);
        let notes = if pending {
            chat.waiting_notes(&conversation).await.unwrap_or_default()
        } else {
            Vec::new()
        };
        // A retried delivery's text has the notes it carried already; the
        // retry carries them again, but writes only the others ahead of it.
        // Matched by the ids the delivery recorded, never by text: a new
        // note can read like part of an old one.
        let delivered = if notes.is_empty() {
            None
        } else {
            chat.note_delivery_carried(&conversation, &params.run_input_id)
                .await
                .ok()
                .flatten()
        };
        let unwritten = notes
            .iter()
            .filter(|waiting| {
                delivered
                    .as_ref()
                    .is_none_or(|carried| !carried.contains(&waiting.message_id))
            })
            .cloned()
            .collect::<Vec<_>>();
        let prefix = (!unwritten.is_empty()).then(|| {
            format!(
                "[Ottam] {}, since your last turn:\n\n{}\n\n\
                 [End of those. The user's message follows.]\n\n",
                Self::notes_heading(&unwritten),
                Self::reports(&unwritten)
            )
        });
        // A child's turn that carries its parent's message answers the
        // parent, whoever typed.
        let user_driven = !notes
            .iter()
            .any(|waiting| waiting.note.kind == DelegationNoteKind::ParentMessage);
        // As a follow-up does: a failed start, or a run stopped before it
        // sends the prompt, puts them back.
        let input = params.run_input_id.clone();
        let carried = self.carry_notes(&chat, &input, &notes).await;
        let started = match self
            .start_conversation_run_with(
                params,
                chat.clone(),
                working_root,
                project_id,
                prefix,
                user_driven,
            )
            .await
        {
            Ok(started) => started,
            Err(error) => {
                if carried {
                    self.uncarry_notes(&chat, &input).await;
                }
                return Err(error);
            }
        };
        if !notes.is_empty() {
            self.notify_if_deferred(&workspace_id, &notes);
        }
        Ok(started)
    }

    /// Records how a prompted run of `conversation` was started, as it is
    /// created and before it can end.
    pub(in crate::server::agents) fn record_prompted_run(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunID,
        user_driven: bool,
    ) {
        let mut prompted = self.delegation.prompted_runs();
        let runs = prompted.entry(conversation.clone()).or_default();
        runs.push((run.clone(), user_driven));
        if runs.len() > PROMPTED_RUNS_KEPT {
            runs.remove(0);
        }
    }

    /// `conversation` was deleted: how its runs started no longer matters.
    pub(in crate::server::agents) fn forget_prompted_runs(&self, conversation: &ConversationID) {
        self.delegation.prompted_runs().remove(conversation);
    }

    /// Whether the user drove `run`: a prompted run as it was recorded, an
    /// autonomous one as the prompted run before it. Run ids order by time.
    pub(in crate::server::agents) fn user_drove(
        &self,
        conversation: &ConversationID,
        run: &ConversationRunSummary,
    ) -> bool {
        let prompted = self.delegation.prompted_runs();
        let Some(runs) = prompted.get(conversation) else {
            return false;
        };
        let started = match run.origin {
            RunOrigin::Autonomous => runs.iter().rev().find(|(id, _)| id.0 < run.run_id.0),
            RunOrigin::User => runs.iter().find(|(id, _)| *id == run.run_id),
        };
        started.is_some_and(|(_, user_driven)| *user_driven)
    }

    /// Deferred notes changed, so their children's Send to Parent changes.
    fn notify_if_deferred(&self, workspace_id: &WorkspaceID, notes: &[WaitingNote]) {
        if notes.iter().any(|waiting| waiting.note.deferred) {
            self.notify_list_changed(workspace_id);
        }
    }

    /// The user wrote in `conversation`: its children's wake-up counts
    /// start again.
    pub(super) fn user_wrote(&self, conversation: &ConversationID) {
        self.delegation.wake_ups().remove(conversation);
    }

    /// Runs after any run leaves `active_runs`: a child's run leaves a note
    /// in its parent, a parent that is now idle gets its notes, and the
    /// end's attention is settled.
    pub(super) fn after_run(&self, context: &ConversationRunContext) {
        let Some(coordinator) = self.this.upgrade() else {
            return;
        };
        let (chat, workspace_id, conversation_id, run_id) = (
            context.chat.clone(),
            context.workspace_id.clone(),
            context.conversation_id.clone(),
            context.run_id.clone(),
        );
        let mut run_ends = self
            .delegation
            .run_ends
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while run_ends.try_join_next().is_some() {}
        run_ends.spawn(async move {
            #[cfg(test)]
            let handled = (Arc::clone(&coordinator), run_id.clone());
            coordinator
                .handle_run_end(chat, workspace_id, conversation_id, run_id)
                .await;
            #[cfg(test)]
            handled.0.delegation.run_ends_handled.send_modify(|runs| {
                runs.insert(handled.1);
            });
        });
    }

    /// At shutdown, after every run has stopped: lets the run ends write
    /// their notes, for at most `RUN_END_GRACE`.
    pub(super) async fn finish_run_ends(&self) {
        let mut run_ends = std::mem::take(
            &mut *self
                .delegation
                .run_ends
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let finished = tokio::time::timeout(RUN_END_GRACE, async {
            while run_ends.join_next().await.is_some() {}
        })
        .await;
        if finished.is_err() {
            tracing::warn!("delegation notes were still being written at shutdown");
            run_ends.abort_all();
        }
    }

    /// `run_chat` is the run's own; without a delegation host, as in tests,
    /// only attention is settled.
    async fn handle_run_end(
        self: Arc<Self>,
        run_chat: ChatService,
        workspace_id: WorkspaceID,
        conversation: ConversationID,
        run_id: ottam_protocol::ConversationRunID,
    ) {
        let delegating = self.delegation.host.get().is_some();
        let chat = self.chat(&workspace_id).unwrap_or(run_chat);
        let Ok(run) = chat.conversation_run(&conversation, &run_id).await else {
            return;
        };
        if delegating {
            self.deliver_run_end(&chat, &workspace_id, &conversation, &run)
                .await;
        }
        // Last, so a follow-up the end started counts as working again.
        self.attend_run_end(&chat, &workspace_id, &conversation, &run)
            .await;
    }

    /// A child's run leaves a note in its parent, and a parent that is now
    /// idle gets its notes.
    async fn deliver_run_end(
        self: &Arc<Self>,
        chat: &ChatService,
        workspace_id: &WorkspaceID,
        conversation: &ConversationID,
        run: &ConversationRunSummary,
    ) {
        let (conversation, run_id) = (conversation.clone(), run.run_id.clone());
        let status = run.status.clone();
        if let Ok(Some((parent, name))) = chat.delegation_of(&conversation).await {
            let report = chat
                .final_report(&conversation, &run_id)
                .await
                .unwrap_or_default();
            let state = note_state(&status);
            let stopped_with_parent = self.delegation.stopped_with_parent().remove(&run_id);
            let stopped_by_parent_agent = self.delegation.stopped_by_parent_agent().remove(&run_id);
            let stop_cause = (state == DelegationNoteState::Stopped).then(|| {
                if self.quitting() {
                    DelegationStopCause::Quit
                } else if stopped_with_parent {
                    DelegationStopCause::ParentStopped
                } else if stopped_by_parent_agent {
                    DelegationStopCause::ParentAgent
                } else {
                    DelegationStopCause::User
                }
            });
            // The user drove this turn and saw it end; the parent hears of
            // it on its next run. Waking no one, it counts against no cap.
            let user_drove = self.user_drove(&conversation, run);
            let capped = !user_drove && self.wake_ups_capped(&parent, &conversation);
            let waits_for_user =
                stopped_with_parent || capped || stop_cause == Some(DelegationStopCause::Quit);
            // The parent's agent stopped it, so it needs no telling: the
            // note is only a record.
            let record_only = stop_cause == Some(DelegationStopCause::ParentAgent);
            let deferred = user_drove && !waits_for_user && !record_only;
            // A failed turn's error is what its parent needs to try again.
            let failure = (state == DelegationNoteState::Failed)
                .then(|| self.failure_reason(run))
                .flatten();
            let note = DelegationNote {
                child_conversation_id: conversation.clone(),
                child_name: name,
                kind: DelegationNoteKind::Report,
                state,
                // A failed turn's last words seldom say why; its error does.
                excerpt: if let Some(reason) = &failure {
                    excerpt(reason, NOTE_EXCERPT_CHARS)
                } else if report.trim().is_empty() {
                    match state {
                        DelegationNoteState::Completed => "Finished with no final message.",
                        DelegationNoteState::Failed => "The turn failed.",
                        DelegationNoteState::Stopped => "The turn was stopped.",
                    }
                    .to_owned()
                } else {
                    excerpt(&report, NOTE_EXCERPT_CHARS)
                },
                waits_for_user,
                deferred,
                run_id: Some(run_id.clone()),
                stop_cause,
            };
            let body = match failure {
                Some(reason) if report.trim().is_empty() => format!("Why it failed: {reason}"),
                Some(reason) => format!(
                    "Why it failed: {reason}\n\nIts last message before that:\n\n{}",
                    excerpt(&report, REPORT_PROMPT_CHARS)
                ),
                None => excerpt(&report, REPORT_PROMPT_CHARS),
            };
            // First, so cutting a long report never cuts where the work is.
            let body = match Self::own_worktree(chat, &parent, &conversation).await {
                Some(root) if body.trim().is_empty() => {
                    format!(
                        "{}\n\n(no final message)",
                        worktree_report(chat, &root).await
                    )
                }
                Some(root) => format!("{}\n\n{body}", worktree_report(chat, &root).await),
                None => body,
            };
            let posted = chat.post_note(&parent, &note, body, record_only).await;
            // The child's card shows how its turn ended, and a deferred
            // report's child offers Send to Parent.
            self.notify_list_changed(workspace_id);
            match posted {
                Ok(()) => self.deliver_if_idle(chat, &parent).await,
                Err(error) => tracing::warn!(kind = error.kind, "a child's note was not written"),
            }
        }
        // A parent whose own turn just ended gets what waited meanwhile,
        // unless the user stopped that turn.
        if status != ConversationRunStatus::Canceled {
            self.deliver_if_idle(chat, &conversation).await;
        }
    }

    /// Offers the run's end to attention and settles it, and every ancestor,
    /// whose tree the end left idle: a child can end without waking its
    /// parent (a deferred, held, or capped note), and the tree notifies
    /// once, on the parent (`server/attention.rs`).
    async fn attend_run_end(
        self: &Arc<Self>,
        chat: &ChatService,
        workspace_id: &WorkspaceID,
        conversation: &ConversationID,
        run: &ConversationRunSummary,
    ) {
        let parent = chat
            .delegation_of(conversation)
            .await
            .ok()
            .flatten()
            .map(|(parent, _)| parent);
        // A focused end was seen, so its title and message are not read; a
        // child's run its parent's agent started reports to the parent.
        let eligible = !self.quitting()
            && !self.attention.is_focused(conversation)
            && (parent.is_none() || self.user_drove(conversation, run));
        let ended = if eligible {
            let title = chat
                .conversation_title(conversation)
                .await
                .unwrap_or_default();
            let ended = Ended::from_status(
                workspace_id.clone(),
                run.run_id.clone(),
                &run.status,
                &run.error,
                title,
            );
            match ended {
                Some(ended) if run.status == ConversationRunStatus::Completed => {
                    let message = chat
                        .final_preview(conversation, &run.run_id)
                        .await
                        .unwrap_or_default();
                    Some(ended.with_message(&message))
                }
                ended => ended,
            }
        } else {
            None
        };
        self.attention.run_ended(conversation, ended);
        self.settle_attention(chat, conversation).await;
        let mut ancestor = parent;
        for _ in 0..MAX_ATTENTION_DEPTH {
            let Some(current) = ancestor else { break };
            self.settle_attention(chat, &current).await;
            ancestor = chat
                .delegation_of(&current)
                .await
                .ok()
                .flatten()
                .map(|(parent, _)| parent);
        }
    }

    /// Starts `conversation`'s settle delay if its ended run waits on an
    /// idle tree and the tree is idle now.
    async fn settle_attention(self: &Arc<Self>, chat: &ChatService, conversation: &ConversationID) {
        if !self.attention.has_candidate(conversation)
            || self.tree_activity(chat, conversation).await != Settle::Idle
        {
            return;
        }
        let (coordinator, chat, check_conversation) =
            (self.this.clone(), chat.clone(), conversation.clone());
        self.attention.settle(conversation, move || {
            Box::pin(async move {
                match coordinator.upgrade() {
                    Some(coordinator) if !coordinator.quitting() => {
                        coordinator.tree_activity(&chat, &check_conversation).await
                    }
                    _ => Settle::Drop,
                }
            })
        });
    }

    /// Idle when neither `conversation` nor anything it delegated works, the
    /// test `try_deliver` makes, applied down the tree. A conversation that
    /// works itself is `Drop`: its next end is offered instead.
    async fn tree_activity(&self, chat: &ChatService, conversation: &ConversationID) -> Settle {
        if self.is_working(conversation).await {
            return Settle::Drop;
        }
        let mut pending = vec![(conversation.clone(), 0)];
        while let Some((parent, depth)) = pending.pop() {
            if depth >= MAX_ATTENTION_DEPTH {
                continue;
            }
            let Ok(children) = chat.children(&parent).await else {
                continue;
            };
            for child in children {
                if self.is_working(&child.conversation_id).await {
                    return Settle::Waiting;
                }
                pending.push((child.conversation_id, depth + 1));
            }
        }
        Settle::Idle
    }

    /// Delivers the conversation's waiting notes in a follow-up, if it is
    /// idle; see [`Self::try_deliver`].
    async fn deliver_if_idle(self: &Arc<Self>, chat: &ChatService, parent: &ConversationID) {
        if let Err(error) = self.try_deliver(chat, parent).await {
            tracing::warn!(kind = error.kind, "waiting notes were not delivered");
        }
    }

    /// Delivers the conversation's waiting notes in a follow-up, if it is
    /// idle and none of its children is working; a child's message skips
    /// the wait for the other children. Returns the run that carries them,
    /// or `None` when they keep waiting.
    async fn try_deliver(
        self: &Arc<Self>,
        chat: &ChatService,
        parent: &ConversationID,
    ) -> Result<Option<ConversationRunSummary>, CoreError> {
        let _delivering = super::lock_conversation(&self.delegation.delivering, parent).await;
        self.deliver_waiting_locked(chat, parent).await
    }

    /// [`Self::try_deliver`], for a caller that holds `parent`'s
    /// `delivering` lock.
    async fn deliver_waiting_locked(
        self: &Arc<Self>,
        chat: &ChatService,
        parent: &ConversationID,
    ) -> Result<Option<ConversationRunSummary>, CoreError> {
        // Quitting stops every run; a follow-up started now would only
        // fail and spend the notes it carries.
        if self.quitting() || self.is_working(parent).await {
            return Ok(None);
        }
        let notes = Self::wake_notes(chat, parent).await?;
        // A child can reach its cap between posting a note and this
        // delivery (another follow-up counted meanwhile); the cap is decided
        // here, under the lock, so its note waits for the user after all.
        let (capped, notes): (Vec<_>, Vec<_>) = notes
            .into_iter()
            .partition(|waiting| self.past_wake_cap(parent, &waiting.note));
        if !capped.is_empty() {
            chat.hold_notes_for_user(&capped).await?;
        }
        // Deferred reports ride along but wake no one.
        if notes.iter().all(|waiting| waiting.note.deferred) {
            return Ok(None);
        }
        let urgent = notes
            .iter()
            .any(|waiting| waiting.note.kind == DelegationNoteKind::ChildMessage);
        if !urgent {
            for child in &chat.children(parent).await? {
                if self.is_working(&child.conversation_id).await {
                    return Ok(None);
                }
            }
        }
        self.deliver(chat, parent, notes, true).await.map(Some)
    }

    /// The waiting notes a wake carries: all but those held for the user.
    async fn wake_notes(
        chat: &ChatService,
        parent: &ConversationID,
    ) -> Result<Vec<WaitingNote>, CoreError> {
        Ok(chat
            .waiting_notes(parent)
            .await?
            .into_iter()
            .filter(|waiting| !waiting.note.waits_for_user)
            .collect())
    }

    /// Posts the prompt that carries `notes` and starts the parent's run
    /// with it, the way its latest run was started.
    async fn deliver(
        self: &Arc<Self>,
        chat: &ChatService,
        parent: &ConversationID,
        notes: Vec<WaitingNote>,
        automatic: bool,
    ) -> Result<ConversationRunSummary, CoreError> {
        let (root, project_id) = Self::run_root(chat, parent).await?;
        // Held from before the delivery is posted until its run is
        // registered, so a removal cannot mark the folder in between: a
        // refused delivery posts nothing. An automatic one is tried again
        // if the removal keeps the folder.
        let _starting =
            StartingRun::begin_wake(&self.delegation, &root, automatic.then_some((parent, chat)))?;
        let detail = chat.conversation_detail(parent).await?;
        let latest = detail
            .latest_run_page
            .runs
            .first()
            .cloned()
            .ok_or_else(|| {
                CoreError::new("noRunToContinue", "the conversation has never run an agent")
            })?;
        // A child must answer its parent; a parent may have nothing to say.
        let for_parent = notes
            .iter()
            .any(|waiting| waiting.note.kind != DelegationNoteKind::ParentMessage);
        let ack = if for_parent {
            format!(
                "\n\nIf none of this changes your work or needs the user, end your turn \
                 with only this line: {DELEGATION_ACK_DIRECTIVE}"
            )
        } else {
            String::new()
        };
        let body = format!(
            "[Ottam] {}:\n\n{}{}{ack}",
            Self::notes_heading(&notes),
            Self::reports(&notes),
            self.status_block(chat, parent).await
        );
        #[cfg(test)]
        if let Some(pause) = self.take_delivery_pause() {
            pause.pass().await;
        }
        let input = chat.post_note_delivery(parent, body, &notes).await?;
        let carried = self.carry_notes(chat, &input.run_input_id, &notes).await;
        let started = self
            .start_run(
                ConversationStartRunParams {
                    workspace_id: detail.workspace.workspace_id.clone(),
                    conversation_id: parent.clone(),
                    engine_id: latest.engine_id.clone(),
                    model_id: latest.model_id.clone(),
                    mode_id: latest.mode_id.clone(),
                    thought_level_id: latest.thought_level_id.clone(),
                    run_input_id: input.run_input_id.clone(),
                },
                chat.clone(),
                root,
                project_id,
                false,
            )
            .await;
        let started = match started {
            Ok(started) => started,
            Err(error) => {
                if carried {
                    self.uncarry_notes(chat, &input.run_input_id).await;
                }
                // The notes wait again, so their unstarted delivery must
                // not stay startable by its id, nor hold up later sends.
                let pending = chat
                    .run_input(parent, &input.run_input_id)
                    .await
                    .is_ok_and(|input| input.status == ottam_protocol::RunInputStatus::Pending);
                if pending {
                    if let Err(failure) = chat
                        .mark_input_failed(
                            parent,
                            &input.run_input_id,
                            format!("the delivery did not start: {}", error.message),
                        )
                        .await
                    {
                        tracing::warn!(kind = failure.kind, "unstarted delivery left pending");
                    }
                }
                return Err(error);
            }
        };
        self.notify_if_deferred(&detail.workspace.workspace_id, &notes);
        if automatic {
            let mut wake_ups = self.delegation.wake_ups();
            let counts = wake_ups.entry(parent.clone()).or_default();
            // One follow-up is one wake-up for each child in it, however
            // many of its notes it carries. Deferred reports woke no one.
            let children: std::collections::HashSet<_> = notes
                .iter()
                .filter(|waiting| !waiting.note.deferred)
                .map(|waiting| &waiting.note.child_conversation_id)
                .collect();
            for child in children {
                *counts.entry(child.clone()).or_default() += 1;
            }
        }
        Ok(started.run)
    }

    /// Continue on a note card: deliver every waiting note now, the held
    /// ones too.
    pub(in crate::server::agents) async fn continue_delegation(
        self: &Arc<Self>,
        chat: &ChatService,
        conversation: &ConversationID,
    ) -> Result<NotesDelivered, CoreError> {
        let _delivering = super::lock_conversation(&self.delegation.delivering, conversation).await;
        if self.is_working(conversation).await {
            return Err(CoreError::new(
                "conversationBusy",
                "the conversation is running; its notes arrive when the turn ends",
            )
            .recoverable(true));
        }
        self.user_wrote(conversation);
        let notes = chat.waiting_notes(conversation).await?;
        if notes.is_empty() {
            return Ok(NotesDelivered { run: None });
        }
        let run = self.deliver(chat, conversation, notes, false).await?;
        Ok(NotesDelivered { run: Some(run) })
    }

    /// Send to Parent in a child: its deferred reports stop being deferred
    /// and wake the parent now, with the other notes a wake would carry;
    /// notes held for the user stay for Continue. A busy parent refuses, as
    /// Continue does, and the reports stay deferred.
    pub(in crate::server::agents) async fn send_to_parent(
        self: &Arc<Self>,
        chat: &ChatService,
        workspace_id: &WorkspaceID,
        child: &ConversationID,
    ) -> Result<NotesDelivered, CoreError> {
        let (parent, _) = chat.delegation_of(child).await?.ok_or_else(|| {
            CoreError::new("notDelegated", "the conversation has no parent to send to")
        })?;
        let _delivering = super::lock_conversation(&self.delegation.delivering, &parent).await;
        if self.quitting() || self.is_working(&parent).await {
            return Err(CoreError::new(
                "conversationBusy",
                "the parent is working; send this report when its turn ends",
            )
            .recoverable(true));
        }
        let deferred: Vec<WaitingNote> = chat
            .waiting_notes(&parent)
            .await?
            .into_iter()
            .filter(|waiting| waiting.note.deferred && waiting.note.child_conversation_id == *child)
            .collect();
        if deferred.is_empty() {
            return Ok(NotesDelivered { run: None });
        }
        chat.undefer_notes(&deferred).await?;
        let delivered = match Self::wake_notes(chat, &parent).await {
            // Never a follow-up with nothing in it.
            Ok(notes) if notes.is_empty() => Ok(None),
            Ok(notes) => self.deliver(chat, &parent, notes, false).await.map(Some),
            Err(error) => Err(error),
        };
        let run = match delivered {
            Ok(Some(run)) => run,
            outcome => {
                // Refused, as with a delivery still unresolved: the reports
                // stay deferred and held as they were, so Send to Parent is
                // still offered and no wake sends them on its own. The
                // delivering lock kept every wake out meanwhile.
                if let Err(error) = chat.restore_notes(&deferred).await {
                    tracing::warn!(kind = error.kind, "refused reports not restored");
                }
                return outcome.map(|_| NotesDelivered { run: None });
            }
        };
        // The user asked, so this child's wake-ups start again.
        if let Some(counts) = self.delegation.wake_ups().get_mut(&parent) {
            counts.remove(child);
        }
        self.notify_list_changed(workspace_id);
        Ok(NotesDelivered { run: Some(run) })
    }

    /// Deletes `conversation` and, as `children` says, its delegated
    /// children too. Kept children stop working and, with their parent
    /// gone, are top-level conversations.
    pub(in crate::server::agents) async fn delete_with_children(
        &self,
        chat: &ChatService,
        workspace_id: &WorkspaceID,
        conversation: &ConversationID,
        children: ChildrenOnDelete,
        confirmed: Option<&[ottam_protocol::ProjectSourceID]>,
    ) -> Result<(ConversationDeleteResult, Vec<ReleasedWorktree>), CoreError> {
        // Waits for a `delegate` in flight, whose child is then listed here
        // rather than started after its parent is gone. A parent's worktree
        // removal lets go of this lock before it waits on the dispatcher this
        // runs on, so the two never wait on each other. The check and the
        // deletes share this list: a child delegated after it is not
        // deleted, so its worktree is not released.
        let _starting = super::lock_conversation(&self.delegation.starting, conversation).await;
        let delegated = chat.children(conversation).await?;
        if let Some(confirmed) = confirmed {
            let mut deleted = vec![conversation.clone()];
            if children == ChildrenOnDelete::Delete {
                deleted.extend(delegated.iter().map(|child| child.conversation_id.clone()));
            }
            let unconfirmed = chat
                .worktrees_released_by(&deleted)
                .await?
                .into_iter()
                .filter(|(source_id, _)| !confirmed.contains(source_id))
                .map(|(_, branch)| branch)
                .collect::<Vec<_>>();
            if !unconfirmed.is_empty() {
                return Err(CoreError::new(
                    "deletionChanged",
                    format!(
                        "Nothing was deleted: since you confirmed, deleting would also remove \
                         the worktree on {}. Delete again to review it.",
                        unconfirmed.join(", ")
                    ),
                )
                .recoverable(true));
            }
        }
        // Each delete releases the worktrees it was the last conversation
        // on: one a parent shares with its children goes with the last of
        // them, and a child's own goes with that child. Storage archives a
        // source once, so each is released exactly once.
        let (mut result, mut released) = self.delete_conversation(chat, conversation).await?;
        for child in &delegated {
            match children {
                ChildrenOnDelete::Delete => {
                    match self.delete_conversation(chat, &child.conversation_id).await {
                        Ok((deleted, child_released)) => {
                            result
                                .harness_session_cleanup
                                .extend(deleted.harness_session_cleanup);
                            released.extend(child_released);
                        }
                        Err(error) => {
                            tracing::warn!(kind = error.kind, "a delegated child was not deleted");
                        }
                    }
                }
                ChildrenOnDelete::Keep => {
                    let run_id = self.active_run_id(&child.conversation_id).await;
                    let Some(run_id) = run_id else { continue };
                    if let Err(error) = self
                        .cancel_conversation_run(chat, &child.conversation_id, &run_id)
                        .await
                    {
                        tracing::warn!(kind = error.kind, "a kept child was not stopped");
                    }
                }
            }
        }
        if !delegated.is_empty() {
            self.notify_list_changed(workspace_id);
        }
        Ok((result, released))
    }

    /// The user stopped `parent`'s turn: stop its working children too.
    /// Their notes wait for the user. Waits for a `delegate` or
    /// `message_child` in flight, which then either has started its child,
    /// stopped here, or sees the stopped turn and starts none.
    pub(in crate::server::agents) async fn stop_children(
        &self,
        chat: &ChatService,
        parent: &ConversationID,
    ) {
        let _starting = super::lock_conversation(&self.delegation.starting, parent).await;
        let Ok(children) = chat.children(parent).await else {
            return;
        };
        for child in children {
            // Messages the stopped turn queued for a child wait for the
            // user too: a child turn that ends on its own meanwhile would
            // otherwise wake on them.
            self.hold_parent_messages(chat, &child.conversation_id)
                .await;
            let run_id = self.active_run_id(&child.conversation_id).await;
            let Some(run_id) = run_id else {
                continue;
            };
            // By run, so a run that ends on its own meanwhile marks no
            // later one.
            self.delegation.stopped_with_parent().insert(run_id.clone());
            if let Err(error) = self
                .cancel_conversation_run(chat, &child.conversation_id, &run_id)
                .await
            {
                self.delegation.stopped_with_parent().remove(&run_id);
                tracing::warn!(kind = error.kind, "a delegated child was not stopped");
            }
        }
    }

    /// Marks `notes` delivered as the run of `input` is about to start, and
    /// records them, so a run that ends before sending its prompt finds them
    /// to put back ([`Self::settle_carried_notes`]). Whether this call
    /// recorded them: a repeated start of an input already carrying notes
    /// records nothing, so its failure cannot put back the first start's.
    async fn carry_notes(
        &self,
        chat: &ChatService,
        input: &ConversationRunInputID,
        notes: &[WaitingNote],
    ) -> bool {
        if notes.is_empty() {
            return false;
        }
        match self.delegation.carried().entry(input.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => return false,
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(notes.to_vec());
            }
        }
        if let Err(error) = chat.mark_notes_delivered(notes).await {
            tracing::warn!(kind = error.kind, "delivered notes not marked delivered");
        }
        true
    }

    /// The run of `input` failed to start: the notes this start recorded
    /// with [`Self::carry_notes`] wait as before, for the next delivery, a
    /// user message, or Continue.
    async fn uncarry_notes(&self, chat: &ChatService, input: &ConversationRunInputID) {
        let carried = self.delegation.carried().remove(input);
        if let Some(carried) = carried {
            if let Err(error) = chat.return_notes(&carried, PutBack::AsBefore).await {
                tracing::warn!(kind = error.kind, "unstarted notes not put back");
            }
        }
    }

    /// Called as a run ends: the notes its input carried stay delivered
    /// when `put_back` is `None`, and otherwise wait for the user again, so
    /// a follow-up stopped or failed before the agent read them loses none.
    /// Held, not retried, so a start that keeps failing does not loop.
    pub(super) async fn settle_carried_notes(
        &self,
        context: &ConversationRunContext,
        put_back: Option<PutBack>,
    ) {
        let Some(input) = context.run_input_id.as_ref() else {
            return;
        };
        let Some(carried) = self.delegation.carried().remove(input) else {
            return;
        };
        let Some(put_back) = put_back else {
            return;
        };
        match context.chat.return_notes(&carried, put_back).await {
            // The Continue card counts them again.
            Ok(()) => self.notify_list_changed(&context.workspace_id),
            Err(error) => tracing::warn!(kind = error.kind, "unsent notes not put back"),
        }
    }

    /// Holds `child`'s waiting messages from its parent for the user, under
    /// the lock a delivery takes, so none is in a follow-up meanwhile.
    async fn hold_parent_messages(&self, chat: &ChatService, child: &ConversationID) {
        let _delivering = super::lock_conversation(&self.delegation.delivering, child).await;
        let queued: Vec<WaitingNote> = match Self::wake_notes(chat, child).await {
            Ok(notes) => notes
                .into_iter()
                .filter(|waiting| waiting.note.kind == DelegationNoteKind::ParentMessage)
                .collect(),
            Err(error) => {
                tracing::warn!(kind = error.kind, "a child's queued messages were not read");
                return;
            }
        };
        if queued.is_empty() {
            return;
        }
        if let Err(error) = chat.hold_notes_for_user(&queued).await {
            tracing::warn!(kind = error.kind, "a child's queued messages were not held");
        }
    }
}

/// The agent commands, answered by the coordinator.
struct DelegationTools {
    coordinator: Weak<ConversationRunCoordinator>,
}

impl Orchestrator for DelegationTools {
    fn role(&self, caller: &AgentCaller) -> BoxFuture<'_, Role> {
        let caller = caller.clone();
        Box::pin(async move {
            match self.coordinator.upgrade() {
                Some(coordinator) => coordinator.role(&caller).await,
                None => Role::Parent,
            }
        })
    }

    fn delegation_targets(&self) -> BoxFuture<'_, DelegationTargets> {
        Box::pin(async move {
            let Some(coordinator) = self.coordinator.upgrade() else {
                return DelegationTargets::default();
            };
            DelegationTargets {
                named: coordinator
                    .named_agents()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|named| named.name)
                    .collect(),
                installed: coordinator
                    .installed_agents()
                    .iter()
                    .map(|definition| {
                        (
                            definition.agent_id.0.clone(),
                            crate::server::engine_display_name(definition),
                        )
                    })
                    .collect(),
            }
        })
    }

    fn delegate(
        &self,
        caller: AgentCaller,
        command: Delegate,
    ) -> BoxFuture<'_, Result<ChildName, Refusal>> {
        Box::pin(async move { self.coordinator()?.delegate(caller, command).await })
    }

    fn list_children(
        &self,
        caller: AgentCaller,
    ) -> BoxFuture<'_, Result<Vec<ChildListing>, Refusal>> {
        Box::pin(async move { self.coordinator()?.list_children(caller).await })
    }

    fn message_child(
        &self,
        caller: AgentCaller,
        child: String,
        message: String,
    ) -> BoxFuture<'_, Result<(ChildName, Delivery), Refusal>> {
        Box::pin(async move {
            self.coordinator()?
                .message_child(caller, child, message)
                .await
        })
    }

    fn stop_child(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> BoxFuture<'_, Result<(ChildName, ChildStop), Refusal>> {
        Box::pin(async move { self.coordinator()?.stop_child(caller, child).await })
    }

    fn message_parent(
        &self,
        caller: AgentCaller,
        message: String,
    ) -> BoxFuture<'_, Result<Delivery, Refusal>> {
        Box::pin(async move { self.coordinator()?.message_parent(caller, message).await })
    }

    fn remove_child_worktree(
        &self,
        caller: AgentCaller,
        child: String,
    ) -> BoxFuture<'_, Result<RemovedWorktree, Refusal>> {
        Box::pin(async move {
            self.coordinator()?
                .remove_child_worktree(caller, child)
                .await
        })
    }

    fn conversation_info(&self, caller: AgentCaller) -> BoxFuture<'_, Result<String, Refusal>> {
        Box::pin(async move { self.coordinator()?.conversation_info(caller).await })
    }

    fn read_history(
        &self,
        caller: AgentCaller,
        command: ReadHistory,
    ) -> BoxFuture<'_, Result<String, Refusal>> {
        Box::pin(async move { self.coordinator()?.read_history(caller, command).await })
    }

    fn read_tool_call(
        &self,
        caller: AgentCaller,
        command: ReadToolCall,
    ) -> BoxFuture<'_, Result<String, Refusal>> {
        Box::pin(async move { self.coordinator()?.read_tool_call(caller, command).await })
    }
}

impl DelegationTools {
    fn coordinator(&self) -> Result<Arc<ConversationRunCoordinator>, Refusal> {
        self.coordinator
            .upgrade()
            .ok_or_else(|| unavailable("Ottam is shutting down"))
    }
}
