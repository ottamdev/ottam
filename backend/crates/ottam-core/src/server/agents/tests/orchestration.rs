//! Orchestration at its command boundary, run on two in-memory provider
//! harnesses instead of installed agents, with no credentials, network or
//! processes. A harness holds every turn open until the test settles it, so
//! the test decides the order of reports, stops, steers and late events.
//! Every scenario runs with each provider in each role.
//!
//! A test says what did not happen only after the work that could have
//! done it is acknowledged: a run's end handler, which writes its note and
//! starts any delivery, or the update forwarder's fence after an injected
//! update. Timeouts are failure watchdogs, never the wait itself.
//!
//! Transport coverage stays with the process fixtures in
//! `tests/jsonl_protocol`.

use super::*;
use ottam_agent::memory_harness::{
    Gate, MemoryCall, MemoryHarness, MemoryHarnessFactory, MemoryScript,
};
use ottam_agent::{
    Delivery, HarnessCapabilities, HarnessError, HarnessErrorKind, HarnessPermissionBroker,
    HarnessPermissionOption, HarnessPermissionOptionKind, HarnessPermissionOutcome,
    HarnessPermissionRequest,
};
use crate::server::agents::attribution::DropReason;
use crate::server::client_link::{ClientResponse, PendingClientRequests};
use ottam_orchestrator::{
    AgentCaller, ChildName, ChildState, ChildStop, Delegate, DelegateTarget, Refusal, RefusalKind,
};
use ottam_protocol::{
    ConversationStartRunResult, DelegationNote, DelegationNoteState, DelegationStopCause,
    RequestID, METHOD_AGENT_REQUEST_PERMISSION,
};
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedReceiver;

const CLAUDE: &str = "claude";
const CODEX: &str = "codex";

/// `(parent, child)` providers: each provider in each role.
const ROLES: [(&str, &str); 2] = [(CLAUDE, CODEX), (CODEX, CLAUDE)];

/// How long a wait may take before the test fails.
const WATCHDOG: Duration = Duration::from_secs(5);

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
        AgentCaller::for_validated_session(
            workspace_id.clone(),
            self.conversation.clone(),
            AgentId(self.agent.into()),
            Some(self.session.clone()),
        )
    }

    /// `(provider, session)`, which names one session across providers.
    fn on(&self) -> (String, HarnessSessionId) {
        (self.agent.to_owned(), self.session.clone())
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
    /// Permission requests that reached the user, as the client got them.
    asks: tokio::sync::Mutex<UnboundedReceiver<Value>>,
    /// Where the user's answers to them go.
    answers: PendingClientRequests,
    parent: ConversationID,
    parent_agent: &'static str,
}

/// A bridge whose providers are `factory`'s harnesses, with the permission
/// requests that reach its client and the way to answer them.
fn memory_bridge(
    env: &ChatEnv,
    factory: Arc<MemoryHarnessFactory>,
) -> (
    Arc<AgentRuntimeBridge>,
    UnboundedReceiver<Value>,
    PendingClientRequests,
) {
    let (outbound_tx, mut outbound_rx) = crate::server::outbound::test_sink();
    let client_link = ClientLink::new(outbound_tx.clone());
    let answers = client_link.pending_requests();
    let registry = AgentRegistry::with_components(
        vec![fake_definition(CLAUDE), fake_definition(CODEX)],
        Arc::new(ReadyProbe),
        factory,
    );
    let bridge = AgentRuntimeBridge::new_with_registry_and_regular_limit(
        outbound_tx,
        client_link,
        registry,
        MAX_DEFERRED_AGENT_REQUESTS,
    );
    let chat = env.chat.clone();
    bridge.install_delegation(
        Arc::new(move |_| chat.clone()),
        env.database.clone(),
        None,
    );
    // Drains the client's stream, keeping only what asks the user.
    let (asks_tx, asks_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(frame) = outbound_rx.recv().await {
            if frame.frame["method"] == METHOD_AGENT_REQUEST_PERMISSION {
                let _ = asks_tx.send(frame.frame);
            }
        }
    });
    (bridge, asks_rx, answers)
}

impl Orchestra {
    async fn new(parent_agent: &'static str) -> Self {
        Self::with_factory(parent_agent, MemoryHarnessFactory::default()).await
    }

    async fn with_factory(parent_agent: &'static str, factory: MemoryHarnessFactory) -> Self {
        let env = chat_env().await;
        let conversation = env.create_conversation("Plan the release").await;
        let factory = Arc::new(factory);
        let (bridge, asks, answers) = memory_bridge(&env, Arc::clone(&factory));
        Self {
            env,
            root: conversation.root,
            first_input: StdMutex::new(Some(conversation.input_id)),
            bridge,
            factory,
            asks: tokio::sync::Mutex::new(asks),
            answers,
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

    /// Every prompt and steer any provider was sent, with the provider and
    /// session it went to.
    fn sent(&self) -> Vec<(String, HarnessSessionId, String)> {
        self.factory
            .created()
            .iter()
            .flat_map(|harness| {
                let agent = harness.definition().agent_id.0.clone();
                harness
                    .calls()
                    .into_iter()
                    .filter_map(move |call| match call {
                        MemoryCall::Prompt(session, sent) | MemoryCall::Steer(session, sent) => {
                            Some((agent.clone(), session, sent))
                        }
                        _ => None,
                    })
            })
            .collect()
    }

    /// The `(provider, session)` of every time `text` was sent: once per
    /// time it is written, so a report written twice into one prompt counts
    /// twice.
    fn reached_sessions(&self, text: &str) -> Vec<(String, HarnessSessionId)> {
        self.sent()
            .into_iter()
            .flat_map(|(agent, session, sent)| {
                sent.matches(text)
                    .map(|_| (agent.clone(), session.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The providers `text` reached, once per time it was written.
    fn reached(&self, text: &str) -> Vec<String> {
        self.reached_sessions(text)
            .into_iter()
            .map(|(agent, _)| agent)
            .collect()
    }

    /// The prompts and steers that contain `text`.
    fn prompts_with(&self, text: &str) -> Vec<String> {
        self.sent()
            .into_iter()
            .map(|(_, _, sent)| sent)
            .filter(|sent| sent.contains(text))
            .collect()
    }

    /// The last prompt `turn`'s session was sent.
    fn prompt_of(&self, turn: &Turn) -> String {
        self.sent()
            .into_iter()
            .rev()
            .find(|(agent, session, _)| *agent == turn.agent && *session == turn.session)
            .map(|(_, _, sent)| sent)
            .expect("the turn's prompt")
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

    fn prompts_sent(&self) -> usize {
        self.factory
            .created()
            .iter()
            .flat_map(|harness| harness.calls())
            .filter(|call| matches!(call, MemoryCall::Prompt(..) | MemoryCall::Steer(..)))
            .count()
    }

    /// Starts a parent run for the user's `input`.
    async fn start_parent(
        &self,
        input: &ConversationRunInputID,
    ) -> Result<ConversationStartRunResult, CoreError> {
        self.bridge
            .start_conversation_run(
                self.env
                    .start_params(&self.parent, self.parent_agent, None, input),
                self.env.chat.clone(),
                self.root.clone(),
                None,
            )
            .await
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
            .start_parent(&input)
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

    /// Ends `turn` with `text` as its final message, as its agent would, and
    /// waits until its end is handled.
    async fn answer(&self, turn: &Turn, text: &str) -> ConversationRunSummary {
        self.say(turn, text);
        self.settle(turn, Ok(HarnessStopReason::EndTurn)).await
    }

    /// [`Self::answer`], without waiting for the end's handling.
    async fn finish(&self, turn: &Turn, text: &str) -> ConversationRunSummary {
        self.say(turn, text);
        self.end(turn, Ok(HarnessStopReason::EndTurn)).await
    }

    fn say(&self, turn: &Turn, text: &str) {
        assert!(self.harness(turn.agent).send_update(
            &turn.session,
            HarnessUpdateKind::AgentMessageChunk(text.into(), None),
        ));
    }

    /// Ends `turn` with `answer`, and waits until its end is handled: its
    /// note written and any delivery it starts registered.
    async fn settle(
        &self,
        turn: &Turn,
        answer: Result<HarnessStopReason, HarnessError>,
    ) -> ConversationRunSummary {
        let ended = self.end(turn, answer).await;
        self.handled(&turn.run).await;
        ended
    }

    /// Ends `turn` with `answer`, and waits for its run to end.
    async fn end(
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

    /// Waits until `run`'s end has been handled.
    async fn handled(&self, run: &ConversationRunID) {
        tokio::time::timeout(WATCHDOG, self.bridge.conversation.run_end_handled(run))
            .await
            .unwrap_or_else(|_| panic!("the end of run {} was never handled", run.0));
    }

    /// Waits until the forwarder has handled every update `agent` sent.
    async fn updates_handled(&self, agent: &str) {
        tokio::time::timeout(
            WATCHDOG,
            self.bridge
                .conversation
                .forwarders()
                .flush(&AgentId(agent.into())),
        )
        .await
        .unwrap_or_else(|_| panic!("{agent}'s updates were never handled"));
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

    /// The run of each tool item in the conversation's transcript.
    async fn tool_items(&self, conversation: &ConversationID) -> Vec<Option<ConversationRunID>> {
        self.env
            .transcript(conversation)
            .await
            .into_iter()
            .filter(|item| item.kind == ottam_protocol::TranscriptItemKind::Tool)
            .map(|item| item.run_id)
            .collect()
    }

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

    /// `turn`'s agent asks to use a tool, as its harness asks core's
    /// permission broker.
    fn ask_permission(&self, turn: &Turn) -> tokio::task::JoinHandle<HarnessPermissionOutcome> {
        let broker = Arc::clone(&self.bridge.permission_broker);
        let option = |id: &str, kind| HarnessPermissionOption {
            option_id: id.into(),
            name: id.into(),
            kind,
            outcome_label: None,
        };
        let request = HarnessPermissionRequest {
            agent_id: AgentId(turn.agent.into()),
            session_id: turn.session.clone(),
            tool_call: json!({"toolCallId": format!("edit-{}", turn.run.0), "title": "Edit"}),
            options: vec![
                option("allow-once", HarnessPermissionOptionKind::AllowOnce),
                option("reject-once", HarnessPermissionOptionKind::RejectOnce),
            ],
            withdrawn: Default::default(),
            auto_approvable: false,
            consent_gate: false,
        };
        tokio::spawn(async move { broker.request_permission(request).await })
    }

    /// The next permission request that reached the user: its id and
    /// parameters.
    async fn asked(&self) -> (RequestID, Value) {
        let frame = tokio::time::timeout(WATCHDOG, self.asks.lock().await.recv())
            .await
            .expect("a request reaches the user")
            .expect("the client's stream stays open");
        let id = serde_json::from_value(frame["id"].clone()).expect("a request id");
        (id, frame["params"].clone())
    }

    /// Core starts again over the same database with new harnesses, as
    /// after a quit or a crash, and recovers what the last one left.
    async fn restart(self) -> (Self, ottam_storage::repositories::RecoveryCounts) {
        let counts = self
            .env
            .database
            .run("test.recoverOnStartup", |connection| {
                ottam_storage::repositories::RunRepository::recover_on_startup(
                    connection,
                    chrono::Utc::now(),
                )
            })
            .await
            .expect("recovers on startup");
        // A restarted agent knows none of the old sessions, so none of its
        // ids may match one Core stored.
        let factory = Arc::new(MemoryHarnessFactory::new(MemoryScript {
            session_ids: "restarted",
            ..MemoryScript::default()
        }));
        let (bridge, asks, answers) = memory_bridge(&self.env, Arc::clone(&factory));
        let restarted = Self {
            env: self.env,
            root: self.root,
            first_input: StdMutex::new(None),
            bridge,
            factory,
            asks: tokio::sync::Mutex::new(asks),
            answers,
            parent: self.parent,
            parent_agent: self.parent_agent,
        };
        (restarted, counts)
    }

    /// The conversation's one input whose delivery is unknown.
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
}

/// Polls `probe` until it answers, failing after [`WATCHDOG`]. Only for
/// conditions that must come true, never to wait out what must not.
async fn eventually<T, F, Fut>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    tokio::time::timeout(WATCHDOG, async {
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
/// its parent's own session, as a note naming the child. The consent gate
/// finds each session's own conversation.
#[tokio::test]
async fn a_child_runs_on_the_provider_its_parent_named_and_reports_once() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());

        let child = orchestra
            .delegate(
                &caller,
                child_agent,
                None,
                "Audit the changelog\nCompare it with the merged fixes.",
            )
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
        assert_eq!(
            orchestra.reached_sessions("Compare it with the merged fixes."),
            vec![child_turn.on()]
        );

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
        let waiting = orchestra.waiting(&orchestra.parent).await;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].child_conversation_id, child.conversation_id);
        assert_eq!(waiting[0].child_name, child.name);
        assert_eq!(waiting[0].state, DelegationNoteState::Completed);
        assert!(orchestra.reached("misses two fixes").is_empty());
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);

        orchestra.answer(&parent, "Waiting on the audit").await;
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        assert_ne!(delivery.run, parent.run);
        assert_eq!(delivery.on(), parent.on());
        // Written once, into the parent's own session on its own provider.
        assert_eq!(
            orchestra.reached_sessions("misses two fixes"),
            vec![parent.on()]
        );
        orchestra.answer(&delivery, "Noted").await;

        assert_eq!(
            orchestra.reached_sessions("misses two fixes"),
            vec![parent.on()]
        );
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
        assert_eq!(orchestra.runs_of(&child.conversation_id).await.len(), 1);
        assert!(orchestra.waiting(&orchestra.parent).await.is_empty());
        let notes = orchestra.notes_in(&orchestra.parent).await;
        assert_eq!(notes.len(), 1, "{parent_agent} -> {child_agent}");
        assert!(notes[0].1, "the report was delivered");
        orchestra.bridge.shutdown().await;
    }
}

/// A parent's turn that ends on its own leaves its children working. Two
/// children, one on each provider, report in one delivery once both are
/// idle, whichever finishes first, and each report reaches the parent's
/// session once.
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
            // The other child still works, so the report waits for it.
            assert_eq!(orchestra.waiting(&orchestra.parent).await.len(), 1);
            assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);

            orchestra.answer(second.0, second.1).await;
            let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
            let carried = orchestra.prompts_with(first.1);
            assert_eq!(carried.len(), 1);
            assert!(carried[0].contains(second.1), "{}", carried[0]);
            orchestra.answer(&delivery, "Thanks").await;

            for report in [first.1, second.1] {
                assert_eq!(
                    orchestra.reached_sessions(report),
                    vec![parent.on()],
                    "{report}"
                );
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

/// Two children on different providers end together and both try to wake
/// their idle parent. The first wake reads the waiting notes and pauses
/// before it posts the delivery that claims them, while the second waits
/// on the delivery lock throughout; one delivery input and one prompt then
/// carry both reports, each written once, and the second wake starts
/// nothing.
#[tokio::test]
async fn reports_racing_to_wake_their_parent_go_out_once() {
    for (parent_agent, other_agent) in ROLES {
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

        let coordinator = &orchestra.bridge.conversation;
        let inputs = || async {
            orchestra
                .env
                .chat
                .conversation_detail(&orchestra.parent)
                .await
                .expect("reads the parent")
                .latest_run_input_page
                .run_inputs
                .len()
        };
        let to_parent = || {
            orchestra
                .sent()
                .into_iter()
                .filter(|(agent, session, _)| (agent.clone(), session.clone()) == parent.on())
                .count()
        };
        assert_eq!((inputs().await, to_parent()), (1, 1));
        let held = coordinator.hold_deliveries(&orchestra.parent).await;
        orchestra.finish(&same_turn, "One test is flaky").await;
        orchestra.finish(&other_turn, "The docs are current").await;
        eventually("both wakes wait to deliver", || async {
            (coordinator.delivery_contenders(&orchestra.parent) >= 3).then_some(())
        })
        .await;
        // Both notes are written and neither is claimed yet.
        assert_eq!(orchestra.waiting(&orchestra.parent).await.len(), 2);
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);

        // The first wake reads both notes, then waits before it posts the
        // delivery that claims them; the second stays queued throughout.
        let pause = Arc::new(Gate::default());
        coordinator.pause_next_delivery(Arc::clone(&pause));
        drop(held);
        tokio::time::timeout(WATCHDOG, pause.reached())
            .await
            .expect("the first wake reads the notes");
        assert_eq!(coordinator.delivery_contenders(&orchestra.parent), 2);
        assert_eq!(orchestra.waiting(&orchestra.parent).await.len(), 2);
        assert_eq!((inputs().await, to_parent()), (1, 1));
        pause.open();
        orchestra.handled(&same_turn.run).await;
        orchestra.handled(&other_turn.run).await;

        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
        assert_eq!(inputs().await, 2, "one delivery input is stored");
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        assert_eq!(to_parent(), 2, "one delivery prompt");
        let carried = orchestra.prompts_with("One test is flaky");
        assert_eq!(carried.len(), 1);
        assert!(
            carried[0].contains("The docs are current"),
            "{}",
            carried[0]
        );
        for report in ["One test is flaky", "The docs are current"] {
            assert_eq!(
                orchestra.reached_sessions(report),
                vec![parent.on()],
                "{report}"
            );
        }
        orchestra.answer(&delivery, "Thanks").await;

        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 2);
        assert_eq!((inputs().await, to_parent()), (2, 2));
        assert!(orchestra.waiting(&orchestra.parent).await.is_empty());
        let notes = orchestra.notes_in(&orchestra.parent).await;
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|(_, delivered)| *delivered), "{notes:?}");
        orchestra.bridge.shutdown().await;
    }
}

/// Each Stop reaches only the turns it names. The parent's agent stopping
/// one child leaves its siblings and its own turn working, and the note is
/// only a record. The user stopping a child in its own chat leaves the
/// parent's turn working. The user stopping the parent's turn stops every
/// child still working, on either provider, once each. Stopped children
/// keep what they wrote.
#[tokio::test]
async fn each_stop_reaches_only_the_turns_it_names() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        let parent = orchestra.parent_turn("Plan the release").await;
        let caller = parent.caller(orchestra.workspace());
        let tasks = [
            (child_agent, "Draft the notes"),
            (child_agent, "Draft the summary"),
            (parent_agent, "Draft the plan"),
            (child_agent, "Draft the checklist"),
        ];
        let mut turns = Vec::new();
        for (agent, task) in tasks {
            let child = orchestra
                .delegate(&caller, agent, None, task)
                .await
                .expect("delegates");
            let turn = orchestra.child_turn(&child, agent).await;
            orchestra.say(&turn, &format!("Half of {task}"));
            turns.push(turn);
        }
        let [by_agent, by_user, same_provider, other_provider] =
            <[Turn; 4]>::try_from(turns).ok().unwrap();
        let cascaded = [&same_provider, &other_provider];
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
        orchestra.handled(&by_agent.run).await;
        assert_eq!(orchestra.cancels(child_agent, &by_agent.session), 1);
        assert!(working(&parent) && working(&by_user));
        assert!(cascaded.iter().all(|turn| working(turn)));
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
        orchestra.handled(&by_user.run).await;
        assert!(working(&parent));
        assert!(cascaded.iter().all(|turn| working(turn)));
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
            .wait_for_terminal(&orchestra.parent, &parent.run)
            .await;
        assert_eq!(ended.status, ConversationRunStatus::Canceled);
        orchestra.handled(&parent.run).await;
        assert_eq!(orchestra.cancels(parent_agent, &parent.session), 1);
        for turn in cascaded {
            let ended = orchestra
                .env
                .wait_for_terminal(&turn.conversation, &turn.run)
                .await;
            assert_eq!(
                ended.status,
                ConversationRunStatus::Canceled,
                "{}",
                turn.agent
            );
            orchestra.handled(&turn.run).await;
            assert_eq!(
                orchestra.cancels(turn.agent, &turn.session),
                1,
                "{}",
                turn.agent
            );
        }
        let notes = orchestra.notes_in(&orchestra.parent).await;
        for turn in cascaded {
            let note = &notes
                .iter()
                .find(|(note, _)| note.child_conversation_id == turn.conversation)
                .expect("the cascaded child's note")
                .0;
            assert_eq!(note.stop_cause, Some(DelegationStopCause::ParentStopped));
            assert!(note.waits_for_user, "{}", turn.agent);
        }
        // Whether the earlier, unheld note wakes the stopped parent is not
        // settled here; if it does, its prompt carries neither held note.
        if orchestra.runs_of(&orchestra.parent).await.len() > 1 {
            orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        }
        for task in ["Draft the plan", "Draft the checklist"] {
            assert!(orchestra.reached(&format!("Half of {task}")).is_empty());
        }
        for (turn, (_, task)) in [&by_agent, &by_user, &same_provider, &other_provider]
            .into_iter()
            .zip(tasks)
        {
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
        let finished = StdMutex::new(Vec::new());
        let (o, run, finished_ref) = (&orchestra, &parent.run, &finished);
        let contenders = || coordinator.delegation_start_contenders(&o.parent);
        let (delegated, ()) = tokio::join!(
            async {
                let delegated = o
                    .delegate(&caller, child_agent, None, "Draft the notes")
                    .await;
                finished_ref.lock().unwrap().push("delegate");
                delegated
            },
            async move {
                eventually("the delegate waits to start", || async {
                    (contenders() >= 2).then_some(())
                })
                .await;
                let mut stop = Box::pin(async {
                    let stopped = o
                        .bridge
                        .cancel_conversation_run(&o.env.chat, &o.parent, run)
                        .await;
                    finished_ref.lock().unwrap().push("stop");
                    stopped
                });
                // Stop ends the turn, then its cascade queues behind the
                // call in flight.
                tokio::select! {
                    _ = &mut stop => panic!("Stop finished while a call was in flight"),
                    () = eventually("Stop's cascade queues behind the call", || async {
                        (contenders() >= 3).then_some(())
                    }) => {}
                }
                assert_eq!(
                    o.env.run(&o.parent, run).await.status,
                    ConversationRunStatus::Canceled
                );
                drop(held);
                stop.await.expect("stops the parent");
            }
        );
        let refused = delegated.expect_err("the turn ended first");
        assert_eq!(refused.kind, RefusalKind::StaleTurn);
        assert_eq!(*finished.lock().unwrap(), vec!["delegate", "stop"]);
        orchestra.handled(&parent.run).await;
        assert!(orchestra.children().await.is_empty());
        assert!(orchestra.reached("Draft the notes").is_empty());
        assert!(orchestra.factory.harness(child_agent).is_none());
        assert_eq!(orchestra.runs_of(&orchestra.parent).await.len(), 1);
        orchestra.bridge.shutdown().await;
    }
}

/// What a provider sends after Ottam let go of a turn changes nothing: a
/// stopped child's late output and late answer, and output after a turn
/// that ended, are dropped. They start no run, write no note, reach no
/// transcript and are never carried to the parent.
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
        orchestra.handled(&stopped.run).await;
        let harness = orchestra.harness(child_agent);
        // The provider has not answered the cancel yet.
        assert!(harness.is_prompting(&stopped.session));
        let attribution = orchestra.bridge.conversation.attribution();
        let dropped = |reason| attribution.dropped(child_agent, reason);
        let (after_cancel, after_end) = (
            dropped(DropReason::AfterCancel),
            dropped(DropReason::AfterEnd),
        );
        assert!(harness.send_update(
            &stopped.session,
            HarnessUpdateKind::AgentMessageChunk("Late from the stopped turn".into(), None),
        ));
        assert!(harness.settle(&stopped.session, Ok(HarnessStopReason::Cancelled)));
        assert!(harness.send_update(
            &finished.session,
            HarnessUpdateKind::AgentMessageChunk("Late after the finished turn".into(), None),
        ));
        orchestra.updates_handled(child_agent).await;
        assert!(
            dropped(DropReason::AfterCancel) > after_cancel,
            "the stopped turn's late output is dropped"
        );
        assert!(
            dropped(DropReason::AfterEnd) > after_end,
            "output after the finished turn is dropped"
        );
        for turn in [&stopped, &finished] {
            assert_eq!(orchestra.runs_of(&turn.conversation).await.len(), 1);
        }

        orchestra.answer(&parent, "Waiting on the summary").await;
        let delivery = orchestra.latest_turn(&orchestra.parent, parent_agent).await;
        orchestra.answer(&delivery, "Noted").await;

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

            assert_eq!(
                orchestra.reached_sessions("Two fixes are missing"),
                vec![parent.on()],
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

/// After a restart nothing ambiguous goes out on its own, and the user's
/// next message is refused, reaching no provider, until the user resolves
/// the delivery whose fate is unknown. Resolved, the next turn's prompt
/// does not carry that delivery again. A report whose delivery may have
/// been taken waits for the user and goes out once with their message; a
/// delivery the restart cut off took its report with it.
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
            let interrupted = orchestra.prompt_of(&carrying);
            // What the delivery asked, without the wrapper every prompt
            // has.
            let interrupted = interrupted
                .rsplit_once("User request:\n")
                .map_or(interrupted.as_str(), |(_, request)| request)
                .to_owned();
            assert!(
                interrupted.contains("Two fixes are missing"),
                "{interrupted}"
            );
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
                .deliver_waiting(
                    &restarted.bridge.conversations(restarted.env.chat.clone()),
                    &parent_id,
                )
                .await
                .is_none());
            assert_eq!(restarted.prompts_sent(), 0, "crash: {crash}");
            assert_eq!(restarted.runs_of(&parent_id).await.len(), 2);
            let unknown = restarted.unresolved_input(&parent_id).await;
            let waiting = restarted.waiting(&parent_id).await;
            if crash {
                let cut = &restarted.runs_of(&parent_id).await[0];
                assert_eq!(cut.run_id, carrying.run);
                assert_eq!(cut.status, ConversationRunStatus::Failed);
                assert_eq!(cut.error["kind"], "coreRestarted");
                // The report went out with the delivery the user resolves.
                assert!(waiting.is_empty());
            } else {
                assert_eq!(waiting.len(), 1);
                assert!(waiting[0].waits_for_user);
            }

            // The user's next message waits for them to resolve it.
            let input = restarted
                .env
                .post_message(&parent_id, "What did the audit find?")
                .await;
            let refused = restarted
                .start_parent(&input)
                .await
                .expect_err("the start waits for the user");
            assert_eq!(refused.kind, "deliveryUnresolved", "crash: {crash}");
            assert!(
                restarted
                    .factory
                    .created()
                    .iter()
                    .all(|harness| harness.calls().is_empty()),
                "a refused start reaches no provider"
            );
            assert_eq!(restarted.runs_of(&parent_id).await.len(), 2);
            assert_eq!(restarted.waiting(&parent_id).await.len(), waiting.len());

            restarted.mark_delivered(&parent_id, &unknown).await;
            let started = restarted
                .start_parent(&input)
                .await
                .expect("the user's message starts once resolved");
            let next = restarted
                .turn(&parent_id, parent_agent, &started.run.run_id)
                .await;
            assert!(
                next.session.0.starts_with("restarted-"),
                "the restarted agent's own session: {}",
                next.session
            );
            let prompt = restarted.prompt_of(&next);
            // A new session gets the earlier turns as context after the
            // request; the old report may be there, but only as history.
            let (request, history) = prompt
                .split_once("User request:\n")
                .and_then(|(_, rest)| rest.split_once("Earlier in this conversation"))
                .unwrap_or_else(|| panic!("crash: {crash}: no history was seeded: {prompt}"));
            assert!(
                history.contains("Waiting on the audit"),
                "crash: {crash}: {history}"
            );
            assert!(request.contains("What did the audit find?"), "{request}");
            assert!(
                !request.contains(&interrupted),
                "crash: {crash}: the interrupted delivery is sent again: {request}"
            );
            // Held for the user, the report rides along with their message
            // once; cut off with its delivery, it is not sent again.
            assert_eq!(
                request.matches("Two fixes are missing").count(),
                usize::from(!crash),
                "crash: {crash}: {request}"
            );
            restarted.answer(&next, "Two fixes").await;
            assert!(restarted.waiting(&parent_id).await.is_empty());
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
                    orchestra.updates_handled(parent_agent).await;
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
                    orchestra.handled(&parent.run).await;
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

        assert_eq!(
            orchestra.reached("Also check the README"),
            vec![parent_agent]
        );
        assert_eq!(
            orchestra.reached_sessions("Two fixes are missing"),
            vec![parent.on()]
        );
        orchestra.bridge.shutdown().await;
    }
}

/// Consent follows the parent, whichever provider runs the child. A parent
/// that asks before acting cannot hand a child the other provider's mode
/// that acts without asking, and the refusal starts nothing; a mode that
/// asks is allowed, reaches the child's provider, and the child's request
/// waits for the user. A parent that approves everything may hand either,
/// and its child approves its own requests too.
#[tokio::test]
async fn a_child_on_either_provider_asks_where_its_parent_asks() {
    for (parent_agent, child_agent) in ROLES {
        let orchestra = Orchestra::new(parent_agent).await;
        orchestra.bridge.set_client_supports_permissions(true);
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
        // Naming a mode may start the provider so the model catalog can read
        // the modes it offers; nothing is sent to run there.
        assert_eq!(orchestra.prompts_sent(), 1, "only the parent's prompt");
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
        let asking_turn = orchestra.child_turn(&asking, child_agent).await;
        let request = orchestra.ask_permission(&asking_turn);
        let (id, params) = orchestra.asked().await;
        assert_eq!(params["conversationID"], asking.conversation_id.0.as_str());
        assert_eq!(params["runID"], asking_turn.run.0.as_str());
        assert_eq!(params["agentID"], child_agent);
        assert!(!request.is_finished(), "the request waits for the user");
        let listed = orchestra
            .bridge
            .ottam_tools()
            .list_children(caller.clone())
            .await
            .expect("lists");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state, ChildState::WaitingOnPermission);
        assert!(orchestra.answers.complete(ClientResponse::Success {
            id,
            result: json!({"outcome": "selected", "optionID": "reject-once"}),
        }));
        assert_eq!(
            tokio::time::timeout(WATCHDOG, request)
                .await
                .expect("the user's answer reaches the agent")
                .expect("the request task"),
            HarnessPermissionOutcome::Selected {
                option_id: "reject-once".into()
            }
        );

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
        let approved_turn = orchestra.child_turn(&approved, child_agent).await;
        // Nobody answers this one: the child approves it itself.
        let request = orchestra.ask_permission(&approved_turn);
        assert_eq!(
            tokio::time::timeout(WATCHDOG, request)
                .await
                .expect("answered without the user")
                .expect("the request task"),
            HarnessPermissionOutcome::Selected {
                option_id: "allow-once".into()
            }
        );

        for (child, turn, mode, approves) in [
            (&asking, &asking_turn, asking_mode(child_agent), false),
            (&approved, &approved_turn, bypass_mode(child_agent), true),
        ] {
            let run = &orchestra.runs_of(&child.conversation_id).await[0];
            assert_eq!(
                (run.engine_id.0.as_str(), run.mode_id.as_deref()),
                (child_agent, Some(mode))
            );
            let config = orchestra
                .harness(child_agent)
                .session_config(&turn.session)
                .expect("the child's session");
            assert_eq!(
                config.mode_id.as_deref(),
                Some(mode),
                "what the provider got"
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

/// A provider's own subagent stays inside its turn. While it runs, Ottam
/// shows its thread in the parent's live turn and lists no child; when it
/// ends, there is still no child conversation, no note, no wake, and the
/// other provider never starts.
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
        orchestra.updates_handled(parent_agent).await;
        assert!(
            orchestra
                .bridge
                .conversation
                .flush_run_recorder(&parent.run)
                .await
        );
        assert_eq!(
            orchestra.tool_items(&orchestra.parent).await,
            vec![Some(parent.run.clone())],
            "the live turn holds the thread"
        );
        assert!(orchestra
            .bridge
            .ottam_tools()
            .list_children(caller.clone())
            .await
            .expect("lists")
            .is_empty());
        assert!(orchestra.children().await.is_empty());
        assert!(orchestra.factory.harness(other_agent).is_none());

        assert!(harness.send_update(
            &parent.session,
            HarnessUpdateKind::SubagentStateUpdate {
                child: "native-explorer".into(),
                state: ottam_protocol::SubagentThreadState::Completed,
            },
        ));
        orchestra.updates_handled(parent_agent).await;
        orchestra.answer(&parent, "Mapped").await;

        assert_eq!(
            orchestra.tool_items(&orchestra.parent).await,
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
