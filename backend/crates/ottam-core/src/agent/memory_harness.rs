//! An in-memory harness for tests, injected through [`AdapterFactory`]. It
//! speaks no protocol: a test scripts what the harness supports and how each
//! steer turns out, holds turns open, and settles them itself, so
//! orchestration runs without installed agents, credentials or a network.

use crate::agent::{
    AdapterFactory, AdapterLifecycleState, AdapterServices, AdapterStatus, AgentDefinition,
    HarnessAdapter, HarnessAuthState, HarnessCapabilities, HarnessError, HarnessErrorKind,
    HarnessFuture, HarnessPrompt, HarnessSessionId, HarnessSessionState, HarnessSessionSummary,
    HarnessStopReason, HarnessUpdate, HarnessUpdateKind, HarnessUpdateReceiver,
    HarnessUpdateSender, SessionConfigRequest, SteeringCapability,
};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{oneshot, watch, Notify};

/// What every harness a [`MemoryHarnessFactory`] builds supports and does.
#[derive(Clone, Debug)]
pub(crate) struct MemoryScript {
    pub capabilities: HarnessCapabilities,
    /// Settle a running turn as cancelled as soon as it is cancelled, as most
    /// agents do. Off, the turn stays running until the test settles it.
    pub settle_on_cancel: bool,
    /// Answers to successive steers into a running turn; `Ok` once spent.
    pub steers: VecDeque<Result<(), HarnessError>>,
    /// Hold every steer's answer until the test calls [`Gate::open`].
    pub steer_gate: Option<Arc<Gate>>,
    /// What session ids start with, so a harness standing in for a
    /// restarted agent names none of its predecessor's sessions.
    pub session_ids: &'static str,
}

impl Default for MemoryScript {
    fn default() -> Self {
        Self {
            capabilities: HarnessCapabilities {
                load_session: true,
                delete_session: true,
                steering: SteeringCapability::Native,
                prompt_image: true,
                ..HarnessCapabilities::default()
            },
            settle_on_cancel: true,
            steers: VecDeque::new(),
            steer_gate: None,
            session_ids: "memory",
        }
    }
}

/// A one-way latch a test opens to release whatever waits on it.
#[derive(Debug, Default)]
pub(crate) struct Gate {
    open: Mutex<bool>,
    notify: Notify,
    reached: Notify,
}

impl Gate {
    pub fn open(&self) {
        *self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        self.notify.notify_waiters();
    }

    /// Waits until something is held at the gate.
    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    /// Waits here until the gate opens, telling [`Gate::reached`] first.
    pub async fn pass(&self) {
        self.reached.notify_one();
        loop {
            let opened = self.notify.notified();
            if *self
                .open
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
            {
                return;
            }
            opened.await;
        }
    }
}

/// What a harness was asked to do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MemoryCall {
    NewSession(HarnessSessionId),
    Prompt(HarnessSessionId, String),
    Steer(HarnessSessionId, String),
    Cancel(HarnessSessionId),
}

#[derive(Default)]
pub(crate) struct MemoryHarnessFactory {
    pub script: MemoryScript,
    /// Scripts for particular agents, by agent id, in place of `script`, so
    /// one registry can hold providers that differ.
    scripts: BTreeMap<String, MemoryScript>,
    created: Mutex<Vec<Arc<MemoryHarness>>>,
}

impl MemoryHarnessFactory {
    pub fn new(script: MemoryScript) -> Self {
        Self {
            script,
            scripts: BTreeMap::new(),
            created: Mutex::default(),
        }
    }

    /// Harnesses for `agent_id` follow `script` instead of the default.
    pub fn with_agent_script(mut self, agent_id: &str, script: MemoryScript) -> Self {
        self.scripts.insert(agent_id.to_owned(), script);
        self
    }

    pub fn created(&self) -> Vec<Arc<MemoryHarness>> {
        self.created
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The latest harness built for `agent_id`, if any.
    pub fn harness(&self, agent_id: &str) -> Option<Arc<MemoryHarness>> {
        self.created()
            .into_iter()
            .rev()
            .find(|harness| harness.definition.agent_id.0 == agent_id)
    }
}

impl AdapterFactory for MemoryHarnessFactory {
    fn create(
        &self,
        definition: AgentDefinition,
        generation: u64,
        _services: AdapterServices,
    ) -> Arc<dyn HarnessAdapter> {
        let script = self
            .scripts
            .get(&definition.agent_id.0)
            .unwrap_or(&self.script)
            .clone();
        let harness = Arc::new(MemoryHarness::new(definition, generation, script));
        self.created
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Arc::clone(&harness));
        harness
    }
}

type TurnAnswer = Result<HarnessStopReason, HarnessError>;

pub(crate) struct MemoryHarness {
    definition: AgentDefinition,
    status_tx: watch::Sender<AdapterStatus>,
    updates_tx: HarnessUpdateSender,
    state: Mutex<MemoryState>,
}

#[derive(Default)]
struct MemoryState {
    script: MemoryScript,
    sessions: BTreeMap<HarnessSessionId, MemorySession>,
    calls: Vec<MemoryCall>,
    next_session: u64,
    /// What `new_session` asked for, kept after the session is deleted.
    configs: BTreeMap<HarnessSessionId, SessionConfigRequest>,
}

struct MemorySession {
    summary: HarnessSessionSummary,
    turn: Option<oneshot::Sender<TurnAnswer>>,
    sequence: u64,
    settled_at: Option<u64>,
}

impl MemoryHarness {
    fn new(definition: AgentDefinition, generation: u64, script: MemoryScript) -> Self {
        let mut status = AdapterStatus::stopped();
        status.generation = generation.saturating_sub(1);
        let (status_tx, _) = watch::channel(status);
        Self {
            definition,
            status_tx,
            updates_tx: HarnessUpdateSender::default(),
            state: Mutex::new(MemoryState {
                script,
                ..MemoryState::default()
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, MemoryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn calls(&self) -> Vec<MemoryCall> {
        self.state().calls.clone()
    }

    /// Whether the session has a turn still running.
    pub fn is_prompting(&self, session_id: &HarnessSessionId) -> bool {
        self.state()
            .sessions
            .get(session_id)
            .is_some_and(|session| session.turn.is_some())
    }

    /// The configuration the session was created with, as the agent
    /// received it, even once the session is deleted.
    pub fn session_config(&self, session_id: &HarnessSessionId) -> Option<SessionConfigRequest> {
        self.state().configs.get(session_id).cloned()
    }

    /// Sends `update` on the session, as the agent streams output into its
    /// turn or after it. Answers whether the session exists.
    pub fn send_update(&self, session_id: &HarnessSessionId, update: HarnessUpdateKind) -> bool {
        let mut state = self.state();
        if !state.sessions.contains_key(session_id) {
            return false;
        }
        self.emit(&mut state, session_id, update);
        true
    }

    /// Ends the session's running turn with `answer`, as the agent would.
    /// The session goes idle and announces the settlement whether or not
    /// anyone still awaits the prompt: Core drops that wait on Stop. Answers
    /// whether a turn was running.
    pub fn settle(&self, session_id: &HarnessSessionId, answer: TurnAnswer) -> bool {
        let mut state = self.state();
        let Some(turn) = state
            .sessions
            .get_mut(session_id)
            .and_then(|session| session.turn.take())
        else {
            return false;
        };
        if let Some(session) = state.sessions.get_mut(session_id) {
            session.summary.state = HarnessSessionState::Active;
        }
        self.emit(&mut state, session_id, HarnessUpdateKind::PromptSettled);
        drop(state);
        let _ = turn.send(answer);
        true
    }

    fn emit(
        &self,
        state: &mut MemoryState,
        session_id: &HarnessSessionId,
        update: HarnessUpdateKind,
    ) {
        let Some(session) = state.sessions.get_mut(session_id) else {
            return;
        };
        session.sequence += 1;
        if update == HarnessUpdateKind::PromptSettled {
            session.settled_at = Some(session.sequence);
        }
        self.updates_tx.send(HarnessUpdate {
            session_id: session_id.clone(),
            sequence: session.sequence,
            update,
        });
    }
}

impl HarnessAdapter for MemoryHarness {
    fn definition(&self) -> &AgentDefinition {
        &self.definition
    }

    fn status(&self) -> watch::Receiver<AdapterStatus> {
        self.status_tx.subscribe()
    }

    fn subscribe_updates(&self) -> HarnessUpdateReceiver {
        self.updates_tx.subscribe()
    }

    fn sessions(&self) -> Vec<HarnessSessionSummary> {
        self.state()
            .sessions
            .values()
            .map(|session| session.summary.clone())
            .collect()
    }

    fn prompt_settled_at(&self, session_id: &HarnessSessionId) -> Option<u64> {
        self.state().sessions.get(session_id)?.settled_at
    }

    fn start(&self) -> HarnessFuture<'_, AdapterStatus> {
        let capabilities = self.state().script.capabilities.clone();
        self.status_tx.send_modify(|status| {
            if status.lifecycle != AdapterLifecycleState::Ready {
                status.generation = status.generation.saturating_add(1);
            }
            status.lifecycle = AdapterLifecycleState::Ready;
            status.auth_state = HarnessAuthState::Ready;
            status.capabilities = capabilities;
        });
        let status = self.status_tx.borrow().clone();
        Box::pin(async move { Ok(status) })
    }

    fn shutdown(&self) -> HarnessFuture<'_, ()> {
        let running: Vec<_> = self
            .state()
            .sessions
            .iter()
            .filter(|(_, session)| session.turn.is_some())
            .map(|(session_id, _)| session_id.clone())
            .collect();
        for session_id in running {
            self.settle(
                &session_id,
                Err(HarnessError::new(
                    HarnessErrorKind::AdapterExited,
                    "the in-memory harness shut down",
                )),
            );
        }
        self.status_tx
            .send_modify(|status| status.lifecycle = AdapterLifecycleState::Stopped);
        Box::pin(async { Ok(()) })
    }

    fn authenticate(&self, _method_id: String) -> HarnessFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn new_session(
        &self,
        cwd: PathBuf,
        config: SessionConfigRequest,
    ) -> HarnessFuture<'_, HarnessSessionId> {
        let mut state = self.state();
        state.next_session += 1;
        let session_id = HarnessSessionId::new(format!(
            "{}-{}",
            state.script.session_ids, state.next_session
        ));
        state.sessions.insert(
            session_id.clone(),
            MemorySession {
                summary: HarnessSessionSummary {
                    session_id: session_id.clone(),
                    cwd,
                    state: HarnessSessionState::Active,
                    last_error: None,
                    current_mode_id: None,
                    current_model_id: None,
                    current_thought_level_id: None,
                    announced_commands: None,
                },
                turn: None,
                sequence: 0,
                settled_at: None,
            },
        );
        state.configs.insert(session_id.clone(), config);
        state.calls.push(MemoryCall::NewSession(session_id.clone()));
        Box::pin(async move { Ok(session_id) })
    }

    fn load_session(&self, session_id: HarnessSessionId, _cwd: PathBuf) -> HarnessFuture<'_, ()> {
        let state = self.state();
        let result = if !state.script.capabilities.load_session {
            Err(HarnessError::unsupported("loading sessions"))
        } else if state.sessions.contains_key(&session_id) {
            Ok(())
        } else {
            Err(HarnessError::new(
                HarnessErrorKind::SessionNotFound,
                format!("no session {session_id}"),
            ))
        };
        Box::pin(async move { result })
    }

    fn delete_session(&self, session_id: HarnessSessionId) -> HarnessFuture<'_, ()> {
        let mut state = self.state();
        let result = if state.script.capabilities.delete_session {
            state.sessions.remove(&session_id);
            Ok(())
        } else {
            Err(HarnessError::unsupported("deleting sessions"))
        };
        Box::pin(async move { result })
    }

    fn prompt(
        &self,
        session_id: HarnessSessionId,
        prompt: HarnessPrompt,
    ) -> HarnessFuture<'_, HarnessStopReason> {
        let (tx, rx) = oneshot::channel();
        let admitted = {
            let mut state = self.state();
            state
                .calls
                .push(MemoryCall::Prompt(session_id.clone(), prompt.text));
            match state.sessions.get_mut(&session_id) {
                None => Err(HarnessError::new(
                    HarnessErrorKind::SessionNotFound,
                    format!("no session {session_id}"),
                )),
                Some(session) if session.turn.is_some() => Err(HarnessError::new(
                    HarnessErrorKind::SessionBusy,
                    format!("session {session_id} is already prompting"),
                )),
                Some(session) => {
                    session.turn = Some(tx);
                    session.summary.state = HarnessSessionState::Prompting;
                    Ok(())
                }
            }
        };
        Box::pin(async move {
            admitted?;
            rx.await.unwrap_or_else(|_| {
                Err(HarnessError::new(
                    HarnessErrorKind::AdapterExited,
                    "the in-memory harness dropped the turn",
                ))
            })
        })
    }

    fn steer(&self, session_id: HarnessSessionId, prompt: HarnessPrompt) -> HarnessFuture<'_, ()> {
        let (gate, answer) = {
            let mut state = self.state();
            state
                .calls
                .push(MemoryCall::Steer(session_id.clone(), prompt.text.clone()));
            let running = state
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.turn.is_some());
            let answer = if state.script.capabilities.steering != SteeringCapability::Native {
                Err(HarnessError::new(
                    HarnessErrorKind::SteeringUnsupported,
                    "this harness cannot steer a running turn",
                ))
            } else if !running {
                Err(HarnessError::new(
                    HarnessErrorKind::NoActivePrompt,
                    format!("session {session_id} has no active prompt to steer"),
                ))
            } else {
                state.script.steers.pop_front().unwrap_or(Ok(()))
            };
            if answer.is_ok() {
                self.emit(
                    &mut state,
                    &session_id,
                    HarnessUpdateKind::AgentMessageChunk(prompt.text, None),
                );
            }
            (state.script.steer_gate.clone(), answer)
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            answer
        })
    }

    fn cancel(&self, session_id: HarnessSessionId) -> HarnessFuture<'_, ()> {
        let settle = {
            let mut state = self.state();
            state.calls.push(MemoryCall::Cancel(session_id.clone()));
            state.script.settle_on_cancel
        };
        if settle {
            self.settle(&session_id, Ok(HarnessStopReason::Cancelled));
        }
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AgentId, AgentRegistry, AgentRuntimeStatus, Delivery, ModelSwitch, RuntimeProbe,
    };
    use std::time::Duration;

    struct ReadyProbe;

    impl RuntimeProbe for ReadyProbe {
        fn probe(&self, _definition: &AgentDefinition) -> AgentRuntimeStatus {
            AgentRuntimeStatus::ready("v22.0.0", "10.0.0")
        }
    }

    const AGENT: &str = "memory";

    fn registry(script: MemoryScript) -> (AgentRegistry, Arc<MemoryHarnessFactory>) {
        let factory = Arc::new(MemoryHarnessFactory::new(script));
        let registry = AgentRegistry::with_components(
            vec![AgentDefinition::for_test(AGENT)],
            Arc::new(ReadyProbe),
            factory.clone(),
        );
        (registry, factory)
    }

    async fn started(
        registry: &AgentRegistry,
        factory: &MemoryHarnessFactory,
    ) -> (
        Arc<dyn HarnessAdapter>,
        Arc<MemoryHarness>,
        HarnessSessionId,
    ) {
        let adapter = registry
            .get_or_start(&AgentId::new(AGENT))
            .await
            .expect("the registry starts the injected harness");
        let harness = factory.created().last().cloned().expect("a harness");
        let session = adapter
            .new_session(PathBuf::from("/tmp"), SessionConfigRequest::default())
            .await
            .expect("session");
        (adapter, harness, session)
    }

    async fn until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("condition never held");
    }

    #[tokio::test]
    async fn the_registry_runs_an_injected_in_memory_harness() {
        let (registry, factory) = registry(MemoryScript::default());
        let (adapter, harness, session) = started(&registry, &factory).await;
        assert_eq!(factory.created().len(), 1);
        let status = adapter.status().borrow().clone();
        assert_eq!(status.lifecycle, AdapterLifecycleState::Ready);
        assert_eq!(status.capabilities.steering, SteeringCapability::Native);

        let turn = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("work")).await }
        });
        until(|| harness.is_prompting(&session)).await;
        assert!(harness.settle(&session, Ok(HarnessStopReason::EndTurn)));
        assert_eq!(turn.await.unwrap(), Ok(HarnessStopReason::EndTurn));
        assert_eq!(
            harness.calls(),
            vec![
                MemoryCall::NewSession(session.clone()),
                MemoryCall::Prompt(session, "work".into()),
            ]
        );

        registry
            .shutdown(&AgentId::new(AGENT))
            .await
            .expect("shutdown");
        assert_eq!(
            adapter.status().borrow().lifecycle,
            AdapterLifecycleState::Stopped
        );
    }

    #[tokio::test]
    async fn cancel_starts_a_stop_without_waiting_for_the_turn_to_settle() {
        let (registry, factory) = registry(MemoryScript {
            settle_on_cancel: false,
            ..MemoryScript::default()
        });
        let (adapter, harness, session) = started(&registry, &factory).await;
        let mut updates = adapter.subscribe_updates();
        let turn = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("work")).await }
        });
        until(|| harness.is_prompting(&session)).await;

        tokio::time::timeout(Duration::from_secs(1), adapter.cancel(session.clone()))
            .await
            .expect("cancel answers before the turn settles")
            .expect("cancel starts");
        assert!(harness.is_prompting(&session));
        assert!(!turn.is_finished());
        assert_eq!(adapter.prompt_settled_at(&session), None);

        harness.settle(&session, Ok(HarnessStopReason::Cancelled));
        assert_eq!(turn.await.unwrap(), Ok(HarnessStopReason::Cancelled));
        let settled = updates.recv().await.expect("settled marker");
        assert_eq!(settled.update, HarnessUpdateKind::PromptSettled);
        assert_eq!(adapter.prompt_settled_at(&session), Some(settled.sequence));
    }

    #[tokio::test]
    async fn a_turn_settles_after_its_waiter_is_dropped() {
        let (registry, factory) = registry(MemoryScript {
            settle_on_cancel: false,
            ..MemoryScript::default()
        });
        let (adapter, harness, session) = started(&registry, &factory).await;
        let mut updates = adapter.subscribe_updates();
        let turn = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("work")).await }
        });
        until(|| harness.is_prompting(&session)).await;
        // Core drops its wait on Stop, then the agent settles the turn.
        turn.abort();
        let _ = turn.await;
        adapter.cancel(session.clone()).await.expect("cancel");
        assert!(harness.settle(&session, Ok(HarnessStopReason::Cancelled)));

        let settled = updates.recv().await.expect("settled marker");
        assert_eq!(settled.update, HarnessUpdateKind::PromptSettled);
        assert_eq!(adapter.prompt_settled_at(&session), Some(settled.sequence));
        assert!(adapter
            .sessions()
            .iter()
            .any(|summary| summary.session_id == session
                && summary.state == HarnessSessionState::Active));
        let next = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("next")).await }
        });
        until(|| harness.is_prompting(&session)).await;
        harness.settle(&session, Ok(HarnessStopReason::EndTurn));
        assert_eq!(next.await.unwrap(), Ok(HarnessStopReason::EndTurn));
    }

    #[tokio::test]
    async fn steer_failures_say_whether_the_input_was_delivered() {
        let (registry, factory) = registry(MemoryScript {
            steers: VecDeque::from([Err(HarnessError::new(
                HarnessErrorKind::PromptExecution,
                "the agent could not account for the steer",
            )
            .with_delivery(Delivery::Uncertain))]),
            ..MemoryScript::default()
        });
        let (adapter, harness, session) = started(&registry, &factory).await;

        let idle = adapter
            .steer(session.clone(), HarnessPrompt::text("early"))
            .await
            .expect_err("no turn to steer into");
        assert_eq!(idle.kind, HarnessErrorKind::NoActivePrompt);
        assert_eq!(idle.delivery, Delivery::Refused);

        let turn = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("work")).await }
        });
        until(|| harness.is_prompting(&session)).await;
        let ambiguous = adapter
            .steer(session.clone(), HarnessPrompt::text("revise"))
            .await
            .expect_err("scripted ambiguity");
        assert_eq!(ambiguous.delivery, Delivery::Uncertain);
        assert!(ambiguous.delivery.may_have_reached());
        adapter
            .steer(session.clone(), HarnessPrompt::text("revise again"))
            .await
            .expect("delivered");
        adapter.cancel(session.clone()).await.expect("cancel");
        assert_eq!(turn.await.unwrap(), Ok(HarnessStopReason::Cancelled));
    }

    #[tokio::test]
    async fn unsupported_operations_fail_instead_of_pretending() {
        let (registry, factory) = registry(MemoryScript {
            capabilities: HarnessCapabilities {
                steering: SteeringCapability::InterruptThenPrompt,
                ..HarnessCapabilities::default()
            },
            ..MemoryScript::default()
        });
        let (adapter, _harness, session) = started(&registry, &factory).await;

        let steer = adapter
            .steer(session.clone(), HarnessPrompt::text("revise"))
            .await
            .expect_err("no native steering");
        assert_eq!(steer.delivery, Delivery::Unsupported);
        let load = adapter
            .load_session(session.clone(), PathBuf::from("/tmp"))
            .await
            .expect_err("no session loading");
        assert_eq!(
            (load.kind, load.delivery),
            (HarnessErrorKind::Unsupported, Delivery::Unsupported)
        );
        let mode = adapter
            .apply_mode(session.clone(), "plan".into())
            .await
            .expect_err("no modes");
        assert_eq!(mode.kind, HarnessErrorKind::Unsupported);
        let out_of_turn = adapter
            .cancel_out_of_turn(&session)
            .await
            .expect_err("no work outside a turn");
        assert_eq!(out_of_turn.kind, HarnessErrorKind::Unsupported);
        // A session with no model select has nothing to switch.
        adapter
            .apply_model(session.clone(), ModelSwitch::default())
            .await
            .expect("nothing to switch");
        assert!(!adapter
            .stop_background_task(&session, "task")
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn a_held_steer_does_not_hold_up_cancel() {
        let gate = Arc::new(Gate::default());
        let (registry, factory) = registry(MemoryScript {
            settle_on_cancel: false,
            steer_gate: Some(Arc::clone(&gate)),
            ..MemoryScript::default()
        });
        let (adapter, harness, session) = started(&registry, &factory).await;
        let turn = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.prompt(session, HarnessPrompt::text("work")).await }
        });
        until(|| harness.is_prompting(&session)).await;
        let steer = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            let session = session.clone();
            async move { adapter.steer(session, HarnessPrompt::text("revise")).await }
        });
        gate.reached().await;

        tokio::time::timeout(Duration::from_secs(1), adapter.cancel(session.clone()))
            .await
            .expect("cancel is not queued behind the held steer")
            .expect("cancel starts");
        assert!(!steer.is_finished());
        gate.open();
        assert_eq!(steer.await.unwrap(), Ok(()));
        harness.settle(&session, Ok(HarnessStopReason::Cancelled));
        assert_eq!(turn.await.unwrap(), Ok(HarnessStopReason::Cancelled));
    }
}
