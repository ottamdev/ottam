use super::environment::{canonicalize_directory, default_shell, resolve_cwd};
use super::error::{TerminalError, TerminalErrorKind};
use super::events::{TerminalEventSender, TerminalEvents};
use super::input::{EnqueueError, TERMINAL_INPUT_QUEUE_BYTES};
use super::pty::{
    terminal_not_found, unknown_session, TerminalRuntimeStatus, TerminalSession,
    TERMINAL_DRAIN_TIMEOUT,
};
use super::{TerminalIdentity, TerminalSpawnSpec, TerminalSpawner, TerminalWorkspaceIdentity};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ottam_protocol::{
    ProjectID, TerminalCloseParams, TerminalEmptyResult, TerminalID, TerminalListResult,
    TerminalOpenParams, TerminalReplayResult, TerminalResizeParams, TerminalSessionID,
    TerminalSessionSummary, TerminalWriteParams, WorkingRootSummary, WorkspaceID,
};
use portable_pty::PtySize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;
use tokio_util::task::TaskTracker;

pub struct TerminalManager {
    sessions: Arc<Mutex<HashMap<TerminalSessionID, Arc<TerminalSession>>>>,
    next_session_number: Arc<AtomicU64>,
    events: TerminalEventSender,
    handle: Handle,
    tasks: TaskTracker,
}

impl TerminalManager {
    /// `events` receives every session's output and exit, from the session's
    /// read loop; see [`TerminalEvents`] for what that requires of it.
    pub fn new(events: Arc<dyn TerminalEvents>, handle: Handle) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            next_session_number: Arc::new(AtomicU64::new(1)),
            events: TerminalEventSender::new(events),
            handle,
            tasks: TaskTracker::new(),
        }
    }

    pub async fn open(
        &mut self,
        params: TerminalOpenParams,
        working_root: WorkingRootSummary,
        root: &Path,
    ) -> Result<TerminalSessionSummary, TerminalError> {
        let root = canonicalize_directory(root).map_err(|message| {
            TerminalError::new(TerminalErrorKind::CwdInvalid, message)
                .with_path(root.to_string_lossy())
        })?;
        let cwd = resolve_cwd(
            params.cwd.as_deref(),
            &root,
            working_root.project_id.as_ref(),
        )?;
        let workspace = TerminalWorkspaceIdentity {
            workspace_id: params.workspace_id,
            working_root,
        };
        let identity = self
            .spawn_session(TerminalSpawnSpec {
                workspace: Some(workspace.clone()),
                cwd,
                program: default_shell(),
                args: Vec::new(),
                extra_env: Vec::new(),
                rows: params.rows,
                cols: params.cols,
                hidden: false,
                exit_observer: None,
            })
            .await?;
        Ok(identity.session_summary(&workspace))
    }

    /// Start a PTY session from an already-resolved spec.
    ///
    /// `terminal.open` is one caller; the owner's own flows are the other, and
    /// they need a specific program rather than the user's shell. Everything
    /// the wire protocol does not carry lives in [`TerminalSpawnSpec`].
    pub async fn spawn_session(
        &self,
        spec: TerminalSpawnSpec,
    ) -> Result<TerminalIdentity, TerminalError> {
        self.spawner().spawn_session(spec).await
    }

    /// A detachable handle onto this manager's session registry.
    pub fn spawner(&self) -> TerminalSpawner {
        TerminalSpawner::from_shared(
            Arc::clone(&self.sessions),
            Arc::clone(&self.next_session_number),
            self.events.clone(),
            self.handle.clone(),
            self.tasks.clone(),
        )
    }

    #[cfg(test)]
    pub(super) fn shared_sessions(
        &self,
    ) -> Arc<Mutex<HashMap<TerminalSessionID, Arc<TerminalSession>>>> {
        Arc::clone(&self.sessions)
    }

    pub fn write(&self, params: TerminalWriteParams) -> Result<TerminalEmptyResult, TerminalError> {
        let bytes = STANDARD
            .decode(params.data_base64.as_bytes())
            .map_err(|error| {
                TerminalError::new(
                    TerminalErrorKind::WriteInvalid,
                    format!("invalid terminal write dataBase64: {error}"),
                )
            })?;
        let session = self.session(&params.session_id)?;
        // Queue and return: the session's writer drains into the PTY as it
        // becomes writable, so a program that stops reading stdin stalls only
        // its own input, not the dispatcher. Success means accepted, in order.
        let mut input = session.input.lock().map_err(|_| {
            TerminalError::new(
                TerminalErrorKind::WriteFailed,
                "terminal writer lock is poisoned",
            )
        })?;
        let input = input
            .as_mut()
            .ok_or_else(|| unknown_session(&params.session_id))?;
        let write_failed = |detail: String| {
            TerminalError::new(
                TerminalErrorKind::WriteFailed,
                format!("failed to write terminal input: {detail}"),
            )
        };
        let writer = input
            .writer(&session.cancel, &self.tasks, &self.handle)
            .map_err(|error| write_failed(error.to_string()))?;
        writer.enqueue(bytes).map_err(|error| match error {
            EnqueueError::Busy => TerminalError::new(
                TerminalErrorKind::InputBusy,
                format!(
                    "terminal input queue is full ({TERMINAL_INPUT_QUEUE_BYTES} bytes); \
                     the program is not reading its input"
                ),
            ),
            EnqueueError::Closed => write_failed("the terminal input writer stopped".to_string()),
        })?;
        Ok(TerminalEmptyResult {})
    }

    pub async fn resize(
        &self,
        params: TerminalResizeParams,
    ) -> Result<TerminalEmptyResult, TerminalError> {
        let session = self.session(&params.session_id)?;
        let size = PtySize {
            rows: params.rows.max(1),
            cols: params.cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        };
        {
            let master = session.master.lock().map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::ResizeFailed,
                    "terminal PTY lock is poisoned",
                )
            })?;
            let master = master
                .as_ref()
                .ok_or_else(|| unknown_session(&params.session_id))?;
            master.resize(size).map_err(|error| {
                TerminalError::new(
                    TerminalErrorKind::ResizeFailed,
                    format!("failed to resize terminal: {error}"),
                )
            })?;
        }
        if let Ok(mut identity) = session.identity.lock() {
            identity.rows = params.rows.max(1);
            identity.cols = params.cols.max(1);
        }
        Ok(TerminalEmptyResult {})
    }

    pub fn close(
        &mut self,
        params: TerminalCloseParams,
    ) -> Result<TerminalEmptyResult, TerminalError> {
        let session = self
            .sessions
            .lock()
            .map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::CloseFailed,
                    "terminal registry lock is poisoned",
                )
            })?
            .remove(&params.session_id)
            .ok_or_else(|| unknown_session(&params.session_id))?;
        // Kill first: the child dies, its slave closes, the master EOFs, and the
        // read task drains to EOF before reaping. `cancel` is only the bounded
        // fallback for a wedged grandchild that holds the PTY open.
        session.terminate();
        Ok(TerminalEmptyResult {})
    }

    pub fn close_terminal_id(
        &mut self,
        workspace_id: &WorkspaceID,
        terminal_id: &TerminalID,
    ) -> Result<(), TerminalError> {
        let session = self
            .sessions
            .lock()
            .map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::CloseFailed,
                    "terminal registry lock is poisoned",
                )
            })?
            .iter()
            .find(|(_, session)| {
                session.belongs_to(workspace_id) && session.terminal_id == *terminal_id
            })
            .map(|(session_id, session)| (session_id.clone(), Arc::clone(session)));

        let Some((session_id, session)) = session else {
            return Ok(());
        };
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(&session_id);
        }
        session.terminate();
        Ok(())
    }

    pub fn list(&self, workspace_id: &WorkspaceID) -> Result<TerminalListResult, TerminalError> {
        let sessions = self.sessions.lock().map_err(|_| {
            TerminalError::new(
                TerminalErrorKind::ListFailed,
                "terminal registry lock is poisoned",
            )
        })?;
        let mut terminals = sessions
            .values()
            // Hidden sessions belong to a flow the owner is driving, not to the
            // user's terminal list; showing one would offer a tab whose input
            // nobody owns.
            .filter_map(|session| {
                session
                    .workspace
                    .as_ref()
                    .filter(|workspace| workspace.workspace_id == *workspace_id)
                    .map(|workspace| (session, workspace))
            })
            .filter(|(session, _)| !session.hidden)
            .map(|(session, workspace)| session.record_summary(workspace))
            .collect::<Result<Vec<_>, _>>()?;
        terminals.sort_by(|left, right| left.terminal_id.0.cmp(&right.terminal_id.0));
        Ok(TerminalListResult { terminals })
    }

    pub fn update_metadata(
        &self,
        workspace_id: &WorkspaceID,
        terminal_id: &TerminalID,
        title: Option<&str>,
    ) -> Result<TerminalEmptyResult, TerminalError> {
        let session = self
            .session_for_terminal_id(Some(workspace_id), terminal_id)?
            .ok_or_else(|| terminal_not_found(terminal_id))?;
        let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) else {
            return Ok(TerminalEmptyResult {});
        };
        *session.title.lock().map_err(|_| {
            TerminalError::new(
                TerminalErrorKind::UpdateFailed,
                "terminal title lock is poisoned",
            )
        })? = title.to_string();
        Ok(TerminalEmptyResult {})
    }

    /// `workspace_id` is a scoping assertion, not an address: terminal ids are
    /// unique on their own. Omitted, any terminal matches — which is how a
    /// sign-in login, belonging to no workspace, gets replayed.
    pub fn replay(
        &self,
        workspace_id: Option<&WorkspaceID>,
        terminal_id: &TerminalID,
        max_bytes: u64,
    ) -> Result<TerminalReplayResult, TerminalError> {
        let session = self
            .session_for_terminal_id(workspace_id, terminal_id)?
            .ok_or_else(|| terminal_not_found(terminal_id))?;
        let result = session
            .scrollback
            .lock()
            .map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::ReplayFailed,
                    "terminal scrollback lock is poisoned",
                )
            })?
            .replay(terminal_id.clone(), max_bytes);
        result
    }

    pub fn close_project_terminals(&mut self, workspace_id: &WorkspaceID, project_id: &ProjectID) {
        let session_ids = self
            .sessions
            .lock()
            .map(|sessions| {
                sessions
                    .iter()
                    .filter(|(_, session)| {
                        session.belongs_to(workspace_id)
                            && session.project_id.as_ref() == Some(project_id)
                    })
                    .map(|(session_id, _)| session_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for session_id in session_ids {
            let _ = self.close(TerminalCloseParams { session_id });
        }
    }

    /// Close every terminal working in one project source: a worktree being
    /// removed takes its shells with it.
    pub fn close_source_terminals(&mut self, source_id: &ottam_protocol::ProjectSourceID) {
        let session_ids = self
            .sessions
            .lock()
            .map(|sessions| {
                sessions
                    .iter()
                    .filter(|(_, session)| {
                        session.workspace.as_ref().is_some_and(|workspace| {
                            workspace.working_root.source_id.as_ref() == Some(source_id)
                        })
                    })
                    .map(|(session_id, _)| session_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for session_id in session_ids {
            let _ = self.close(TerminalCloseParams { session_id });
        }
    }

    /// Tear down every terminal on server shutdown: kill + cancel each session,
    /// close the event sender, then wait — bounded — for the read tasks to
    /// finish their EOF-driven reap. Closing the sender is the cutoff: an exit
    /// offered after it is suppressed, and the owner releases its transport
    /// through [`TerminalEvents::shutdown`]. Sessions are signalled before the
    /// cutoff, so a child that exits at once may still report its exit first,
    /// and an exit already handed to the owner can still flush. A read task
    /// whose child ignores the hangup outlives the wait; it holds the events
    /// but no longer the transport.
    pub async fn close_all(&mut self) {
        let session_ids = self
            .sessions
            .lock()
            .map(|sessions| sessions.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for session_id in session_ids {
            let _ = self.close(TerminalCloseParams { session_id });
        }
        self.events.close();
        self.tasks.close();
        if tokio::time::timeout(TERMINAL_DRAIN_TIMEOUT, self.tasks.wait())
            .await
            .is_err()
        {
            tracing::warn!("terminal read tasks did not drain before shutdown timeout");
        }
    }

    /// Every read and input task the manager started; once `close_all` has
    /// closed it, `wait` resolves when the last one finishes.
    #[cfg(test)]
    pub(crate) fn read_tasks(&self) -> TaskTracker {
        self.tasks.clone()
    }

    fn session(
        &self,
        session_id: &TerminalSessionID,
    ) -> Result<Arc<TerminalSession>, TerminalError> {
        let session = self
            .sessions
            .lock()
            .map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::RegistryFailed,
                    "terminal registry lock is poisoned",
                )
            })?
            .get(session_id)
            .cloned()
            .ok_or_else(|| unknown_session(session_id))?;
        let running = session
            .status
            .lock()
            .map(|status| *status == TerminalRuntimeStatus::Running)
            .unwrap_or(false);
        if !running {
            return Err(unknown_session(session_id));
        }
        Ok(session)
    }

    /// `workspace_id` scopes the lookup when given; terminal ids are unique
    /// without it.
    fn session_for_terminal_id(
        &self,
        workspace_id: Option<&WorkspaceID>,
        terminal_id: &TerminalID,
    ) -> Result<Option<Arc<TerminalSession>>, TerminalError> {
        Ok(self
            .sessions
            .lock()
            .map_err(|_| {
                TerminalError::new(
                    TerminalErrorKind::RegistryFailed,
                    "terminal registry lock is poisoned",
                )
            })?
            .values()
            .find(|session| {
                workspace_id.is_none_or(|workspace_id| session.belongs_to(workspace_id))
                    && session.terminal_id == *terminal_id
            })
            .cloned())
    }
}
