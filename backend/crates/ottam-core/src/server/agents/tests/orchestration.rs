//! Orchestration at its command boundary, run on two in-memory provider
//! harnesses instead of installed agents, with no credentials, network or
//! processes. A harness holds every turn open until the test settles it, so
//! the test decides the order of reports, stops, steers and late events.
//! Every scenario runs with each provider in each role.
//!
//! Transport coverage stays with the process fixtures in
//! `tests/jsonl_protocol`.

use super::*;
use crate::agent::memory_harness::{MemoryCall, MemoryHarness, MemoryHarnessFactory, MemoryScript};
use crate::agent::{Delivery, HarnessCapabilities, HarnessError, HarnessErrorKind};
use crate::orchestration::{
    AgentCaller, ChildName, ChildStop, Delegate, DelegateTarget, Refusal, RefusalKind,
};
use ottam_protocol::{DelegationNote, DelegationNoteState, DelegationStopCause};

const CLAUDE: &str = "claude";
const CODEX: &str = "codex";

/// `(parent, child)` providers: each provider in each role.
const ROLES: [(&str, &str); 2] = [(CLAUDE, CODEX), (CODEX, CLAUDE)];

/// A mode of `agent` that asks before acting.
fn asking_mode(agent: &str) -> &'static str {
    match agent {
        CLAUDE => "default",
        _ => "read-only",
    }
}

/// A mode of `agent` that acts without asking.
fn bypass_mode(agent: &str) -> &'static str {
    match agent {
        CLAUDE => "bypassPermissions",
        _ => "agent-full-access",
    }
}

/// A turn the test holds open on a provider's harness.
#[derive(Clone)]
struct Turn {
    agent: &'static str,
    conversation: ConversationID,
    run: ConversationRunID,
    session: HarnessSessionId,
}

impl Turn {
    /// A call the turn's agent makes.
    fn caller(&self, workspace_id: &WorkspaceID) -> AgentCaller {
        AgentCaller {
            workspace_id: workspace_id.clone(),
            conversation_id: self.conversation.clone(),
            agent_id: AgentId(self.agent.into()),
            session_id: Some(self.session.clone()),
        }
    }
}

/// A parent conversation on one provider, with a bridge whose two
/// providers are memory harnesses.
struct Orchestra {
    env: ChatEnv,
    root: PathBuf,
    first_input: StdMutex<Option<ConversationRunInputID>>,
    bridge: Arc<AgentRuntimeBridge>,
    factory: Arc<MemoryHarnessFactory>,
    parent: ConversationID,
    parent_agent: &'static str,
}

fn memory_bridge(env: &ChatEnv, factory: Arc<MemoryHarnessFactory>) -> Arc<AgentRuntimeBridge> {
    let (outbound_tx, _outbound_rx) = crate::server::outbound::test_sink();
    let registry = AgentRegistry::with_components(
        vec![fake_definition(CLAUDE), fake_definition(CODEX)],
        Arc::new(ReadyProbe),
        factory,
    );
    let bridge = AgentRuntimeBridge::new_with_registry_and_regular_limit(
        outbound_tx.clone(),
        ClientLink::new(outbound_tx),
        registry,
        MAX_DEFERRED_AGENT_REQUESTS,
    );
    let chat = env.chat.clone();
    bridge.install_delegation(DelegationHost {
        chats: Arc::new(move |_| chat.clone()),
        database: env.database.clone(),
        worktrees: None,
    });
    bridge
}

impl Orchestra {
    async fn new(parent_agent: &'static str) -> Self {
        Self::with_factory(parent_agent, MemoryHarnessFactory::default()).await
    }

    async fn with_factory(parent_agent: &'static str, factory: MemoryHarnessFactory) -> Self {
        let env = chat_env().await;
        let conversation = env.create_conversation("Plan the release").await;
        let factory = Arc::new(factory);
        let bridge = memory_bridge(&env, Arc::clone(&factory));
        Self {
            env,
            root: conversation.root,
            first_input: StdMutex::new(Some(conversation.input_id)),
            bridge,
            factory,
            parent: conversation.conversation_id,
            parent_agent,
        }
    }

    fn workspace(&self) -> &WorkspaceID {
        &self.env.workspace_id
    }

    fn harness(&self, agent: &str) -> Arc<MemoryHarness> {
        self.factory
            .harness(agent)
            .unwrap_or_else(|| panic!("no {agent} harness yet"))
    }

    /// Every prompt and steer any provider was sent that contains `text`,
    /// with the provider it went to.
    fn sent(&self, text: &str) -> Vec<(String, String)> {
        self.factory
            .created()
            .iter()
            .flat_map(|harness| {
                let agent = harness.definition().agent_id.0.clone();
                harness
                    .calls()
                    .into_iter()
                    .filter_map(move |call| match call {
                        MemoryCall::Prompt(_, sent) | MemoryCall::Steer(_, sent)
                            if sent.contains(text) =>
                        {
                            Some((agent.clone(), sent))
                        }
                        _ => None,
                    })
            })
            .collect()
    }

    /// The providers `text` reached, once per prompt or steer.
    fn reached(&self, text: &str) -> Vec<String> {
        self.sent(text)
            .into_iter()
            .map(|(agent, _)| agent)
            .collect()
    }

    fn cancels(&self, agent: &str, session: &HarnessSessionId) -> usize {
        self.factory
            .created()
            .iter()
            .filter(|harness| harness.definition().agent_id.0 == agent)
            .flat_map(|harness| harness.calls())
            .filter(|call| *call == MemoryCall::Cancel(session.clone()))
            .count()
    }

    /// Starts a parent turn the user wrote, held open by its harness.
    async fn parent_turn(&self, body: &str) -> Turn {
        let first = self
            .first_input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let input = match first {
            Some(input) => input,
            None => self.env.post_message(&self.parent, body).await,
        };
        let started = self
            .bridge
            .start_conversation_run(
                self.env
                    .start_params(&self.parent, self.parent_agent, None, &input),
                self.env.chat.clone(),
                self.root.clone(),
                None,
            )
            .await
            .expect("the parent's turn starts");
        self.turn(&self.parent, self.parent_agent, &started.run.run_id)
            .await
    }

    /// `run` of `conversation` on `agent`, once its harness holds the turn.
    async fn turn(
        &self,
        conversation: &ConversationID,
        agent: &'static str,
        run: &ConversationRunID,
    ) -> Turn {
        let session = self.env.wait_for_running(conversation, run).await;
        let session = HarnessSessionId::new(session.agent_session_id.expect("bound").0);
        let factory = Arc::clone(&self.factory);
        let held = session.clone();
        eventually("the harness holds the turn", move || {
            let factory = Arc::clone(&factory);
            let held = held.clone();
            async move {
                factory
                    .harness(agent)
                    .is_some_and(|harness| harness.is_prompting(&held))
                    .then_some(())
            }
        })
        .await;
        Turn {
            agent,
            conversation: conversation.clone(),
            run: run.clone(),
            session,
        }
    }

    /// The conversation's latest run, once one runs on `agent`.
    async fn latest_turn(&self, conversation: &ConversationID, agent: &'static str) -> Turn {
        let run = eventually("a run starts", || async {
            self.runs_of(conversation)
                .await
                .into_iter()
                .next()
                .filter(|run| {
                    matches!(
                        run.status,
                        ConversationRunStatus::Queued | ConversationRunStatus::Running
                    )
                })
                .map(|run| run.run_id)
        })
        .await;
        self.turn(conversation, agent, &run).await
    }

    /// The child's turn, as `delegate` started it.
    async fn child_turn(&self, child: &ChildName, agent: &'static str) -> Turn {
        self.latest_turn(&child.conversation_id, agent).await
    }

    /// Ends `turn` with `text` as its final message, as its agent would.
    async fn answer(&self, turn: &Turn, text: &str) -> ConversationRunSummary {
        let harness = self.harness(turn.agent);
        assert!(harness.send_update(
            &turn.session,
            HarnessUpdateKind::AgentMessageChunk(text.into(), None),
        ));
        self.settle(turn, Ok(HarnessStopReason::EndTurn)).await
    }

    /// Ends `turn` with `answer`, and waits for its run to end.
    async fn settle(
        &self,
        turn: &Turn,
        answer: Result<HarnessStopReason, HarnessError>,
    ) -> ConversationRunSummary {
        assert!(
            self.harness(turn.agent).settle(&turn.session, answer),
            "{} held no turn on {}",
            turn.agent,
            turn.session
        );
        self.env
            .wait_for_terminal(&turn.conversation, &turn.run)
            .await
    }

    async fn delegate(
        &self,
        caller: &AgentCaller,
        agent: &str,
        mode: Option<&str>,
        prompt: &str,
    ) -> Result<ChildName, Refusal> {
        self.bridge
            .ottam_tools()
            .delegate(
                caller.clone(),
                Delegate {
                    target: DelegateTarget::Agent {
                        engine: Some(agent.into()),
                        model: None,
                        mode: mode.map(str::to_owned),
                    },
                    title: None,
                    prompt: prompt.into(),
                    worktree: false,
                },
            )
            .await
    }

    async fn children(&self) -> Vec<ConversationID> {
        self.env
            .chat
            .children(&self.parent)
            .await
            .expect("lists children")
            .into_iter()
            .map(|child| child.conversation_id)
            .collect()
    }

    /// Newest first.
    async fn runs_of(&self, conversation: &ConversationID) -> Vec<ConversationRunSummary> {
        self.env
            .chat
            .conversation_detail(conversation)
            .await
            .expect("reads the conversation")
            .latest_run_page
            .runs
    }

    /// The conversation's notes, oldest first, and whether each was
    /// delivered.
    async fn notes_in(&self, conversation: &ConversationID) -> Vec<(DelegationNote, bool)> {
        self.env
            .transcript(conversation)
            .await
            .into_iter()
            .rev()
            .filter_map(|item| item.message)
            .filter_map(|message| {
                let delivered = message.note_delivered_at.is_some();
                message.note.map(|note| (note, delivered))
            })
            .collect()
    }

    async fn waiting(&self, conversation: &ConversationID) -> Vec<DelegationNote> {
        self.env
            .chat
            .waiting_notes(conversation)
            .await
            .expect("reads waiting notes")
            .into_iter()
            .map(|waiting| waiting.note)
            .collect()
    }

    /// Waits until every run end has been handled and nothing changes for
    /// a few polls, so a test can say what did not happen.
    async fn quiet(&self) {
        let mut conversations = vec![self.parent.clone()];
        conversations.extend(self.children().await);
        let mut last = None;
        let mut steady = 0;
        tokio::time::timeout(Duration::from_secs(5), async {
            while steady < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let mut snapshot = Vec::new();
                for conversation in &conversations {
                    let runs = self.runs_of(conversation).await;
                    snapshot.push((
                        runs.iter()
                            .map(|run| format!("{}:{:?}", run.run_id.0, run.status))
                            .collect::<Vec<_>>(),
                        self.bridge.is_conversation_working(conversation).await,
                        self.notes_in(conversation).await.len(),
                    ));
                }
                let busy = self.bridge.conversation.run_ends_in_flight();
                if !busy && last.as_ref() == Some(&snapshot) {
                    steady += 1;
                } else {
                    steady = 0;
                }
                last = Some(snapshot);
            }
        })
        .await
        .expect("orchestration goes quiet");
    }
}

/// Polls `probe` until it answers, for at most five seconds.
async fn eventually<T, F, Fut>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(value) = probe().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: never happened"))
}

/// A child runs on the provider its parent named and reports back once, to
/// its parent's provider, as a note naming the child. The consent gate
/// finds each session's own conversation.
#[tokio::test]
async fn a_child_runs_on_the_provider_its_parent_named_and_reports_once() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());

        let child = orchestra
            .delegate(&caller, child_agent, None, "Audit the changelog")
            .await
            .expect("delegates");
        assert_eq!(
            orchestra.children().await,
            vec![child.conversation_id.clone()]
        );
        let child_turn = orchestra.child_turn(&child, child_agent).await;
        let child_run = &orchestra.runs_of(&child.conversation_id).await[0];
        assert_eq!(child_run.engine_id.0, child_agent);
        let task = orchestra
            .env
            .transcript(&child.conversation_id)
            .await
            .into_iter()
            .find_map(|item| item.message.and_then(|message| message.task))
            .expect("the child's task");
        assert_eq!(
            task.started_by_engine_id,
            Some(EngineID(parent_agent.into()))
        );
        assert_eq!(orchestra.reached("Audit the changelog"), vec![child_agent]);

        let consent = orchestra.bridge.consent_runs();
        let asks = |agent: &str, session: &HarnessSessionId| {
            consent
                .run(&AgentId(agent.into()), session)
                .map(|run| (run.conversation_id, run.run_id))
        };
        assert_eq!(
            asks(parent_agent, &parent.session),
            Some((orchestra.parent.clone(), parent.run.clone()))
        );
        assert_eq!(
            asks(child_agent, &child_turn.session),
            Some((child.conversation_id.clone(), child_turn.run.clone()))
        );
        // Both providers number their sessions alike, so one id names a
        // session of each: only the provider tells them apart.
        assert_eq!(parent.session, child_turn.session);

        // The parent is working, so the report waits for its turn to end.
        orchestra
            .answer(&child_turn, "The changelog misses two fixes")
            .await;
        let waiting = eventually("the report waits", || async {
            Some(orchestra.waiting(&orchestra.parent).await).filter(|notes| !notes.is_empty())
        })
        .await;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].child_conversation_id, child.conversation_id);
        assert_eq!(waiting[0].child_name, child.name);
        assert_eq!(waiting[0].state, DelegationNoteState::Completed);
        assert!(orchestra.reached("misses two fixes").is_empty());

        orchestra.answer(&parent, "Waiting on the audit").await;
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        assert_ne!(delivery.run, parent.run);
        assert_eq!(orchestra.reached("misses two fixes"), vec![parent_agent]);
        orchestra.answer(&delivery, "Noted").await;
        orchestra.quiet().await;

        assert_eq!(orchestra.reached("misses two fixes"), vec![parent_agent]);
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
        assert_eq!(orchestra.runs_of(&child.conversation_id).await.len(), 1);
        assert!(orchestra.waiting(&orchestra.parent).await.is_empty());
        let notes = orchestra.notes_in(&orchestra.parent).await;
        assert_eq!(notes.len(), 1, "{parent_agent} -> {child_agent}");
        assert!(notes[0].1, "the report was delivered");
        orchestra.bridge.shutdown().await;
    }
}

impl Orchestra {
    /// A steer the user sends into `turn`.
    async fn steer(
        &self,
        turn: &Turn,
        message: &str,
    ) -> Result<ConversationSteerRunResult, CoreError> {
        self.bridge
            .steer_conversation_run(
                ConversationSteerRunParams {
                    workspace_id: self.workspace().clone(),
                    conversation_id: turn.conversation.clone(),
                    run_id: turn.run.clone(),
                    message: message.into(),
                    idempotency_key: format!("steer-{}", uuid::Uuid::now_v7()),
                    attachment_ids: Vec::new(),
                },
                self.env.chat.clone(),
                self.root.clone(),
                None,
            )
            .await
    }

    /// Everything the conversation's transcript shows, as one text.
    async fn transcript_text(&self, conversation: &ConversationID) -> String {
        self.env
            .transcript(conversation)
            .await
            .into_iter()
            .map(|item| {
                let body = item.message.map(|message| message.body).unwrap_or_default();
                format!("{}\n{body}\n", item.body_preview)
            })
            .collect()
    }

    /// Core starts again over the same database with new harnesses, as
    /// after a quit or a crash, and recovers what the last one left.
    async fn restart(self) -> (Self, crate::storage::repositories::RecoveryCounts) {
        let counts = self
            .env
            .database
            .run("test.recoverOnStartup", |connection| {
                crate::storage::repositories::RunRepository::recover_on_startup(
                    connection,
                    chrono::Utc::now(),
                )
            })
            .await
            .expect("recovers on startup");
        let factory = Arc::new(MemoryHarnessFactory::default());
        let bridge = memory_bridge(&self.env, Arc::clone(&factory));
        let restarted = Self {
            env: self.env,
            root: self.root,
            first_input: StdMutex::new(None),
            bridge,
            factory,
            parent: self.parent,
            parent_agent: self.parent_agent,
        };
        (restarted, counts)
    }

    /// The conversation's one input whose delivery is unknown, which holds
    /// up new work until the user resolves it.
    async fn unresolved_input(&self, conversation: &ConversationID) -> ConversationRunInputID {
        let unknown: Vec<_> = self
            .env
            .chat
            .conversation_detail(conversation)
            .await
            .expect("reads the conversation")
            .latest_run_input_page
            .run_inputs
            .into_iter()
            .filter(|input| input.status == RunInputStatus::DeliveryUnknown)
            .map(|input| input.run_input_id)
            .collect();
        assert_eq!(unknown.len(), 1, "{unknown:?}");
        let blocked = self
            .env
            .chat
            .ensure_delivery_resolved(conversation)
            .await
            .expect_err("new work waits for the user");
        assert_eq!(blocked.kind, "deliveryUnresolved");
        unknown.into_iter().next().expect("one")
    }

    /// The user says the input reached the agent.
    async fn mark_delivered(&self, conversation: &ConversationID, input: &ConversationRunInputID) {
        self.env
            .chat
            .resolve_run_input_delivery(
                conversation,
                input,
                ottam_protocol::RunInputDeliveryResolution::MarkDelivered,
            )
            .await
            .expect("the user resolves the delivery");
    }

    fn prompts_sent(&self) -> usize {
        self.factory
            .created()
            .iter()
            .flat_map(|harness| harness.calls())
            .filter(|call| matches!(call, MemoryCall::Prompt(..) | MemoryCall::Steer(..)))
            .count()
    }
}

/// A parent's turn that ends on its own leaves its children working. Two
/// children, one on each provider, report in one delivery once both are
/// idle, whichever finishes first, and each report reaches the parent once.
#[tokio::test]
async fn concurrent_children_on_both_providers_report_together_once() {
    for (parent_agent, other_agent) in ROLES {
        for other_first in [true, false] {
            let orchestra = Orchestra::new(parent_agent).await;
            let parent = orchestra.parent_turn("Plan the release").await;
            let caller = parent.caller(orchestra.workspace());
            let same = orchestra
                .delegate(&caller, parent_agent, None, "Check the tests")
                .await
                .expect("delegates to the parent's provider");
            let same_turn = orchestra.child_turn(&same, parent_agent).await;
            let other = orchestra
                .delegate(&caller, other_agent, None, "Check the docs")
                .await
                .expect("delegates to the other provider");
            let other_turn = orchestra.child_turn(&other, other_agent).await;

            orchestra.answer(&parent, "Both are delegated").await;
            orchestra.quiet().await;
            for turn in [&same_turn, &other_turn] {
                assert!(orchestra.harness(turn.agent).is_prompting(&turn.session));
                assert_eq!(orchestra.cancels(turn.agent, &turn.session), 0);
            }
            assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);

            let (first, second) = if other_first {
                (
                    (&other_turn, "The docs are current"),
                    (&same_turn, "One test is flaky"),
                )
            } else {
                (
                    (&same_turn, "One test is flaky"),
                    (&other_turn, "The docs are current"),
                )
            };
            orchestra.answer(first.0, first.1).await;
            orchestra.quiet().await;
            // The other child still works, so the report waits for it.
            assert_eq!(orchestra.waiting(&orchestra.parent).await.len(), 1);
            assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);

            orchestra.answer(second.0, second.1).await;
            let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
            let carried = orchestra.sent(first.1);
            assert_eq!(carried.len(), 1);
            assert_eq!(carried[0].0, parent_agent);
            assert!(carried[0].1.contains(second.1), "{}", carried[0].1);
            orchestra.answer(&delivery, "Thanks").await;
            orchestra.quiet().await;

            for report in [first.1, second.1] {
                assert_eq!(orchestra.reached(report), vec![parent_agent], "{report}");
            }
            assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
            let notes: Vec<_> = orchestra
                .notes_in(&orchestra.parent)
                .await
                .into_iter()
                .map(|(note, delivered)| (note.child_conversation_id, note.excerpt, delivered))
                .collect();
            assert_eq!(notes.len(), 2);
            for (child, report) in [
                (&same.conversation_id, "One test is flaky"),
                (&other.conversation_id, "The docs are current"),
            ] {
                assert!(
                    notes.contains(&(child.clone(), report.to_owned(), true)),
                    "{notes:?}"
                );
            }
            orchestra.bridge.shutdown().await;
        }
    }
}

/// Each Stop reaches only the turns it names. The parent's agent stopping
/// one child leaves its siblings and its own turn working, and the note is
/// only a record. The user stopping a child in its own chat leaves the
/// parent's turn working. The user stopping the parent's turn stops every
/// child still working. Stopped children keep what they wrote.
#[tokio::test]
async fn each_stop_reaches_only_the_turns_it_names() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let mut turns = Vec::new();
        for (agent, task) in [
            (child_agent, "Draft the notes"),
            (child_agent, "Draft the summary"),
            (parent_agent, "Draft the plan"),
        ] {
            let child = orchestra
                .delegate(&caller, agent, None, task)
                .await
                .expect("delegates");
            let turn = orchestra.child_turn(&child, agent).await;
            assert!(orchestra.harness(agent).send_update(
                &turn.session,
                HarnessUpdateKind::AgentMessageChunk(format!("Half of {task}"), None),
            ));
            turns.push(turn);
        }
        let [by_agent, by_user, with_parent] = <[Turn; 3]>::try_from(turns).ok().unwrap();
        let working = |turn: &Turn| orchestra.harness(turn.agent).is_prompting(&turn.session);

        let (named, stop) = orchestra
            .bridge
            .ottam_tools()
            .stop_child(caller.clone(), by_agent.conversation.0.clone())
            .await
            .expect("stops the child");
        assert_eq!(
            (named.conversation_id, stop),
            (by_agent.conversation.clone(), ChildStop::Stopped)
        );
        let ended = orchestra
            .env
            .wait_for_terminal(&by_agent.conversation, &by_agent.run)
            .await;
        assert_eq!(ended.status, ConversationRunStatus::Canceled);
        assert_eq!(orchestra.cancels(child_agent, &by_agent.session), 1);
        orchestra.quiet().await;
        assert!(working(&parent) && working(&by_user) && working(&with_parent));
        let notes = orchestra.notes_in(&orchestra.parent).await;
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].0.stop_cause,
            Some(DelegationStopCause::ParentAgent)
        );
        assert!(notes[0].1, "a record wakes no one");

        orchestra
            .bridge
            .cancel_conversation_run(&orchestra.env.chat, &by_user.conversation, &by_user.run)
            .await
            .expect("the user stops the child");
        orchestra
            .env
            .wait_for_terminal(&by_user.conversation, &by_user.run)
            .await;
        orchestra.quiet().await;
        assert!(working(&parent) && working(&with_parent));
        let waiting = orchestra.waiting(&orchestra.parent).await;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].stop_cause, Some(DelegationStopCause::User));
        assert!(!waiting[0].waits_for_user);

        orchestra
            .bridge
            .cancel_conversation_run(&orchestra.env.chat, &orchestra.parent, &parent.run)
            .await
            .expect("the user stops the parent");
        let ended = orchestra
            .env
            .wait_for_terminal(&with_parent.conversation, &with_parent.run)
            .await;
        assert_eq!(ended.status, ConversationRunStatus::Canceled);
        assert_eq!(orchestra.cancels(parent_agent, &with_parent.session), 1);
        orchestra.quiet().await;
        let cascaded = orchestra
            .notes_in(&orchestra.parent)
            .await
            .into_iter()
            .find(|(note, _)| note.child_conversation_id == with_parent.conversation)
            .expect("the cascaded child's note")
            .0;
        assert_eq!(
            cascaded.stop_cause,
            Some(DelegationStopCause::ParentStopped)
        );
        assert!(cascaded.waits_for_user);
        // Held, it goes out in no delivery.
        assert!(orchestra.reached("Half of Draft the plan").is_empty());
        for (turn, task) in [
            (&by_agent, "Draft the notes"),
            (&by_user, "Draft the summary"),
            (&with_parent, "Draft the plan"),
        ] {
            assert!(
                orchestra
                    .transcript_text(&turn.conversation)
                    .await
                    .contains(&format!("Half of {task}")),
                "{task}'s work is kept"
            );
            assert_eq!(orchestra.runs_of(&turn.conversation).await.len(), 1);
        }
        orchestra.bridge.shutdown().await;
    }
}

/// Stop waits for a `delegate` already admitted, and the call's last stale
/// check, its commit point, then refuses it: no child, no prompt, and the
/// child's provider never starts.
#[tokio::test]
async fn stop_waits_for_a_delegate_in_flight_which_then_starts_nothing() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let coordinator = &orchestra.bridge.conversation;
        let held = coordinator.hold_delegation_starts(&orchestra.parent).await;
        let (o, run) = (&orchestra, &parent.run);
        let (delegated, ()) = tokio::join!(
            orchestra.delegate(&caller, child_agent, None, "Draft the notes"),
            async move {
                eventually("the delegate waits to start", || async {
                    (coordinator.delegation_start_contenders(&o.parent) >= 2).then_some(())
                })
                .await;
                let mut stop = Box::pin(o.bridge.cancel_conversation_run(
                    &o.env.chat,
                    &o.parent,
                    run,
                ));
                tokio::select! {
                    _ = &mut stop => panic!("Stop's cascade went ahead of the call in flight"),
                    _ = o.env.wait_for_terminal(&o.parent, run) => {}
                }
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut stop)
                        .await
                        .is_err(),
                    "Stop's cascade waits for the call in flight"
                );
                drop(held);
                stop.await.expect("stops the parent");
            }
        );
        let refused = delegated.expect_err("the turn ended first");
        assert_eq!(refused.kind, RefusalKind::StaleTurn);
        orchestra.quiet().await;
        assert!(orchestra.children().await.is_empty());
        assert!(orchestra.reached("Draft the notes").is_empty());
        assert!(orchestra.factory.harness(child_agent).is_none());
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);
        orchestra.bridge.shutdown().await;
    }
}

/// What a provider sends after Ottam let go of a turn changes nothing: a
/// stopped child's late output and late answer, and output after a turn
/// that ended, start no run, write no note, reach no transcript and are
/// never carried to the parent.
#[tokio::test]
async fn late_events_from_either_provider_change_nothing() {
    for (parent_agent, child_agent) in ROLES {
        let factory = MemoryHarnessFactory::default().with_agent_script(
            child_agent,
            MemoryScript {
                settle_on_cancel: false,
                ..MemoryScript::default()
            },
        );
        let orchestra = Orchestra::with_factory(parent_agent, factory).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let stopped = orchestra
            .delegate(&caller, child_agent, None, "Draft the notes")
            .await
            .expect("delegates");
        let stopped = orchestra.child_turn(&stopped, child_agent).await;
        let finished = orchestra
            .delegate(&caller, child_agent, None, "Draft the summary")
            .await
            .expect("delegates");
        let finished = orchestra.child_turn(&finished, child_agent).await;
        orchestra.answer(&finished, "Summary drafted").await;

        orchestra
            .bridge
            .ottam_tools()
            .stop_child(caller.clone(), stopped.conversation.0.clone())
            .await
            .expect("stops the child");
        orchestra
            .env
            .wait_for_terminal(&stopped.conversation, &stopped.run)
            .await;
        let harness = orchestra.harness(child_agent);
        // The provider has not answered the cancel yet.
        assert!(harness.is_prompting(&stopped.session));
        assert!(harness.send_update(
            &stopped.session,
            HarnessUpdateKind::AgentMessageChunk("Late from the stopped turn".into(), None),
        ));
        assert!(harness.settle(&stopped.session, Ok(HarnessStopReason::Cancelled)));
        assert!(harness.send_update(
            &finished.session,
            HarnessUpdateKind::AgentMessageChunk("Late after the finished turn".into(), None),
        ));
        orchestra.quiet().await;

        orchestra.answer(&parent, "Waiting on the summary").await;
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        orchestra.answer(&delivery, "Noted").await;
        orchestra.quiet().await;

        assert!(orchestra.reached("Late ").is_empty());
        assert_eq!(orchestra.reached("Summary drafted"), vec![parent_agent]);
        for turn in [&stopped, &finished] {
            assert!(!orchestra
                .transcript_text(&turn.conversation)
                .await
                .contains("Late "));
            assert_eq!(orchestra.runs_of(&turn.conversation).await.len(), 1);
        }
        assert!(!orchestra
            .transcript_text(&orchestra.parent)
            .await
            .contains("Late "));
        assert_eq!(orchestra.notes_in(&orchestra.parent).await.len(), 2);
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
        orchestra.bridge.shutdown().await;
    }
}

/// How a report's delivery failed decides where the report goes, and none
/// goes out again on its own. Not taken (`Refused`, `Unsupported`) or maybe
/// taken (`Uncertain`), it waits for the user; taken (`Delivered`,
/// `Detached`), it stays delivered.
#[tokio::test]
async fn a_failed_delivery_puts_the_report_back_by_what_the_provider_said() {
    let outcomes = [
        (Delivery::Refused, true),
        (Delivery::Unsupported, true),
        (Delivery::Uncertain, true),
        (Delivery::Delivered, false),
        (Delivery::Detached, false),
    ];
    for (parent_agent, child_agent) in ROLES {
        for (outcome, waits) in outcomes {
            let orchestra = Orchestra::new(parent_agent).await;
            let parent = orchestra.parent_turn("Plan the release").await;
            let caller = parent.caller(orchestra.workspace());
            let child = orchestra
                .delegate(&caller, child_agent, None, "Audit the changelog")
                .await
                .expect("delegates");
            let child = orchestra.child_turn(&child, child_agent).await;
            orchestra.answer(&parent, "Waiting on the audit").await;
            orchestra.answer(&child, "Two fixes are missing").await;
            let carrying = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
            orchestra
                .settle(
                    &carrying,
                    Err(HarnessError::new(
                        HarnessErrorKind::PromptExecution,
                        "the provider failed the turn",
                    )
                    .with_delivery(outcome)),
                )
                .await;
            orchestra.quiet().await;

            assert_eq!(
                orchestra.reached("Two fixes are missing"),
                vec![parent_agent],
                "{outcome:?}: sent once"
            );
            assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
            let waiting = orchestra.waiting(&orchestra.parent).await;
            if waits {
                assert_eq!(waiting.len(), 1, "{outcome:?}");
                assert_eq!(waiting[0].child_conversation_id, child.conversation);
                assert!(waiting[0].waits_for_user, "{outcome:?}");
            } else {
                assert!(waiting.is_empty(), "{outcome:?}: {waiting:?}");
            }
            orchestra.bridge.shutdown().await;
        }
    }
}

/// After a restart nothing ambiguous goes out on its own. A report whose
/// delivery may have been taken waits for the user, and the user's next
/// message carries it once; a delivery the restart cut off is marked
/// unknown and not sent again.
#[tokio::test]
async fn a_restart_sends_nothing_ambiguous_again() {
    for (parent_agent, child_agent) in ROLES {
        for crash in [false, true] {
            let orchestra = Orchestra::new(parent_agent).await;
            let parent = orchestra.parent_turn("Plan the release").await;
            let caller = parent.caller(orchestra.workspace());
            let child = orchestra
                .delegate(&caller, child_agent, None, "Audit the changelog")
                .await
                .expect("delegates");
            let child = orchestra.child_turn(&child, child_agent).await;
            orchestra.answer(&parent, "Waiting on the audit").await;
            orchestra.answer(&child, "Two fixes are missing").await;
            let carrying = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
            if !crash {
                orchestra
                    .settle(
                        &carrying,
                        Err(HarnessError::new(
                            HarnessErrorKind::PromptExecution,
                            "the connection dropped",
                        )
                        .with_delivery(Delivery::Uncertain)),
                    )
                    .await;
                orchestra.quiet().await;
                orchestra.bridge.shutdown().await;
            }
            // A crash leaves the delivery's prompt unanswered.
            let (restarted, recovered) = orchestra.restart().await;
            let parent_id = restarted.parent.clone();
            assert_eq!(
                (recovered.failed_runs, recovered.ambiguous_inputs),
                if crash { (1, 1) } else { (0, 0) },
                "crash: {crash}"
            );
            assert!(restarted
                .bridge
                .conversation
                .deliver_waiting(&restarted.env.chat, &parent_id)
                .await
                .is_none());
            restarted.quiet().await;
            assert_eq!(restarted.prompts_sent(), 0, "crash: {crash}");
            assert_eq!(restarted.runs_of(&parent_id).await.len(), 2);
            // Either way the delivery's input is unknown, and nothing new
            // starts until the user resolves it.
            let unknown = restarted.unresolved_input(&parent_id).await;
            if crash {
                let cut = &restarted.runs_of(&parent_id).await[0];
                assert_eq!(cut.run_id, carrying.run);
                assert_eq!(cut.status, ConversationRunStatus::Failed);
                assert_eq!(cut.error["kind"], "coreRestarted");
                // The report went out with the delivery the user now resolves.
                assert!(restarted.waiting(&parent_id).await.is_empty());
            } else {
                let waiting = restarted.waiting(&parent_id).await;
                assert_eq!(waiting.len(), 1);
                assert!(waiting[0].waits_for_user);
                restarted.mark_delivered(&parent_id, &unknown).await;
                let next = restarted.parent_turn("What did the audit find?").await;
                assert_eq!(
                    restarted.reached("Two fixes are missing"),
                    vec![parent_agent]
                );
                restarted.answer(&next, "Two fixes").await;
                restarted.quiet().await;
                assert!(restarted.waiting(&parent_id).await.is_empty());
            }
            restarted.bridge.shutdown().await;
        }
    }
}

/// A user's steer into a parent's turn is no Stop: its children keep
/// working whatever the parent's provider can do with it. A provider that
/// steers natively takes it into the turn, one that cannot interrupts and
/// continues in a new turn, and one with no steering refuses it.
#[tokio::test]
async fn steering_a_parent_never_stops_its_children() {
    for (parent_agent, child_agent) in ROLES {
        for steering in [
            SteeringCapability::Native,
            SteeringCapability::InterruptThenPrompt,
            SteeringCapability::Unsupported,
        ] {
            let factory = MemoryHarnessFactory::default().with_agent_script(
                parent_agent,
                MemoryScript {
                    capabilities: HarnessCapabilities {
                        steering,
                        ..MemoryScript::default().capabilities
                    },
                    ..MemoryScript::default()
                },
            );
            let orchestra = Orchestra::with_factory(parent_agent, factory).await;
            let parent = orchestra.parent_turn("Plan the release").await;
            let caller = parent.caller(orchestra.workspace());
            let child = orchestra
                .delegate(&caller, child_agent, None, "Audit the changelog")
                .await
                .expect("delegates");
            let child = orchestra.child_turn(&child, child_agent).await;

            let steered = orchestra.steer(&parent, "Also check the README").await;
            match steering {
                SteeringCapability::Native => {
                    steered.expect("steers");
                    assert!(orchestra
                        .harness(parent_agent)
                        .is_prompting(&parent.session));
                    assert_eq!(
                        orchestra.runs_of(&orchestra.parent).await[0].status,
                        ConversationRunStatus::Running
                    );
                }
                SteeringCapability::InterruptThenPrompt => {
                    steered.expect("interrupts and continues");
                    let next = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
                    assert_ne!(next.run, parent.run);
                }
                SteeringCapability::Unsupported => {
                    let refused = steered.expect_err("refused");
                    assert_eq!(refused.kind, "steeringUnsupported");
                    assert!(orchestra
                        .harness(parent_agent)
                        .is_prompting(&parent.session));
                }
            }
            let expected: Vec<String> = match steering {
                SteeringCapability::Unsupported => Vec::new(),
                _ => vec![parent_agent.to_owned()],
            };
            assert_eq!(orchestra.reached("Also check the README"), expected);
            orchestra.quiet().await;
            assert!(orchestra.harness(child_agent).is_prompting(&child.session));
            assert_eq!(orchestra.cancels(child_agent, &child.session), 0);
            assert_eq!(
                orchestra.runs_of(&child.conversation).await[0].status,
                ConversationRunStatus::Running
            );
            assert!(orchestra.notes_in(&orchestra.parent).await.is_empty());
            orchestra.bridge.shutdown().await;
        }
    }
}

/// A steer the parent's provider may have taken is never sent again. Until
/// the user resolves it, a child's report starts nothing and waits; then
/// Continue carries the report once, without the steer.
#[tokio::test]
async fn an_uncertain_steer_is_never_sent_again() {
    for (parent_agent, child_agent) in ROLES {
        let factory = MemoryHarnessFactory::default().with_agent_script(
            parent_agent,
            MemoryScript {
                steers: std::collections::VecDeque::from([Err(HarnessError::new(
                    HarnessErrorKind::PromptExecution,
                    "the provider could not account for the steer",
                )
                .with_delivery(Delivery::Uncertain))]),
                ..MemoryScript::default()
            },
        );
        let orchestra = Orchestra::with_factory(parent_agent, factory).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let child = orchestra
            .delegate(&caller, child_agent, None, "Audit the changelog")
            .await
            .expect("delegates");
        let child = orchestra.child_turn(&child, child_agent).await;

        orchestra
            .steer(&parent, "Also check the README")
            .await
            .expect_err("the steer's delivery is unknown");
        orchestra.answer(&parent, "Waiting on the audit").await;
        orchestra.answer(&child, "Two fixes are missing").await;
        orchestra.quiet().await;
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);
        assert!(orchestra.reached("Two fixes are missing").is_empty());
        assert_eq!(orchestra.waiting(&orchestra.parent).await.len(), 1);

        let steer = orchestra.unresolved_input(&orchestra.parent).await;
        orchestra.mark_delivered(&orchestra.parent, &steer).await;
        orchestra
            .bridge
            .continue_delegation(&orchestra.env.chat, &orchestra.parent)
            .await
            .expect("the user continues");
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        orchestra.answer(&delivery, "Noted").await;
        orchestra.quiet().await;

        assert_eq!(
            orchestra.reached("Also check the README"),
            vec![parent_agent]
        );
        assert_eq!(
            orchestra.reached("Two fixes are missing"),
            vec![parent_agent]
        );
        orchestra.bridge.shutdown().await;
    }
}

/// Consent follows the parent, whichever provider runs the child. A parent
/// that asks before acting cannot hand a child the other provider's mode
/// that acts without asking, and the refusal starts nothing; a mode that
/// asks is allowed. A parent that approves everything may hand either, and
/// its child approves too.
#[tokio::test]
async fn a_child_on_either_provider_asks_where_its_parent_asks() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());

        let refused = orchestra
            .delegate(
                &caller,
                child_agent,
                Some(bypass_mode(child_agent)),
                "Fix it now",
            )
            .await
            .expect_err("a mode that skips asking is refused");
        assert_eq!(refused.kind, RefusalKind::ModeNotAllowed);
        assert!(orchestra.children().await.is_empty());
        assert!(orchestra.reached("Fix it now").is_empty());

        let asking = orchestra
            .delegate(
                &caller,
                child_agent,
                Some(asking_mode(child_agent)),
                "Fix it carefully",
            )
            .await
            .expect("a mode that asks is allowed");
        orchestra.child_turn(&asking, child_agent).await;

        orchestra
            .env
            .chat
            .set_always_allow_tool_actions(&orchestra.parent, true)
            .await
            .expect("the user approves everything");
        let approved = orchestra
            .delegate(
                &caller,
                child_agent,
                Some(bypass_mode(child_agent)),
                "Fix it now",
            )
            .await
            .expect("a parent that approves may hand any mode");
        orchestra.child_turn(&approved, child_agent).await;

        for (child, mode, approves) in [
            (&asking, asking_mode(child_agent), false),
            (&approved, bypass_mode(child_agent), true),
        ] {
            let run = &orchestra.runs_of(&child.conversation_id).await[0];
            assert_eq!(
                (run.engine_id.0.as_str(), run.mode_id.as_deref()),
                (child_agent, Some(mode))
            );
            let detail = orchestra
                .env
                .chat
                .conversation_detail(&child.conversation_id)
                .await
                .expect("reads the child");
            assert_eq!(detail.conversation.always_allow_tool_actions, approves);
        }
        orchestra.bridge.shutdown().await;
    }
}

/// A provider's own subagent stays inside its turn. Ottam records its
/// thread in the parent's transcript, but starts no child conversation,
/// writes no note, wakes no one and starts no other provider.
#[tokio::test]
async fn a_native_subagent_is_not_an_ottam_child() {
    for (parent_agent, other_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let harness = orchestra.harness(parent_agent);
        assert!(harness.send_update(
            &parent.session,
            HarnessUpdateKind::SubagentSpawned {
                child: "native-explorer".into(),
                name: Some("Explorer".into()),
                task: Some("Map the crate".into()),
                prompt: Some("Map the crate".into()),
            },
        ));
        assert!(harness.send_update(
            &parent.session,
            HarnessUpdateKind::SubagentStateUpdate {
                child: "native-explorer".into(),
                state: ottam_protocol::SubagentThreadState::Completed,
            },
        ));
        assert!(orchestra
            .bridge
            .ottam_tools()
            .list_children(caller.clone())
            .await
            .expect("lists")
            .is_empty());
        orchestra.answer(&parent, "Mapped").await;
        orchestra.quiet().await;

        let threads: Vec<_> = orchestra
            .env
            .transcript(&orchestra.parent)
            .await
            .into_iter()
            .filter(|item| item.kind == ottam_protocol::TranscriptItemKind::Tool)
            .map(|item| item.run_id)
            .collect();
        assert_eq!(
            threads,
            vec![Some(parent.run.clone())],
            "its thread is the turn's"
        );
        assert!(orchestra.children().await.is_empty());
        assert!(orchestra.notes_in(&orchestra.parent).await.is_empty());
        assert!(orchestra.waiting(&orchestra.parent).await.is_empty());
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);
        assert!(orchestra.factory.harness(other_agent).is_none());
        orchestra.bridge.shutdown().await;
    }
}
