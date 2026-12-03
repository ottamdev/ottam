use super::*;
use crate::agent::HarnessPermissionFuture;
use crate::mcp::McpCaller;
use ottam_protocol::WorkspaceID;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

const CALCULATOR: &str = "com.apple.calculator";

/// Answers every ask with one option, or cancels; counts and keeps them.
struct Broker {
    answer: Mutex<Option<&'static str>>,
    asked: Mutex<Vec<HarnessPermissionRequest>>,
}

impl Broker {
    fn answering(answer: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer),
            asked: Mutex::default(),
        })
    }

    fn asks(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl HarnessPermissionBroker for Broker {
    fn request_permission(&self, request: HarnessPermissionRequest) -> HarnessPermissionFuture<'_> {
        self.asked.lock().unwrap().push(request);
        let answer = *self.answer.lock().unwrap();
        Box::pin(async move {
            match answer {
                Some(option_id) => HarnessPermissionOutcome::Selected {
                    option_id: option_id.to_owned(),
                },
                None => HarnessPermissionOutcome::Cancelled,
            }
        })
    }
}

/// One conversation whose run id the test moves on.
struct Runs {
    run: Mutex<Option<&'static str>>,
}

impl ConsentRuns for Runs {
    fn run(&self, _agent_id: &AgentId, _session_id: &HarnessSessionId) -> Option<ConsentRun> {
        let run = (*self.run.lock().unwrap())?;
        Some(ConsentRun {
            conversation_id: ConversationID("conversation-1".into()),
            run_id: ConversationRunID(run.into()),
            agent: "Claude Code".into(),
        })
    }

    fn is_running(&self, run_id: &ConversationRunID) -> bool {
        *self.run.lock().unwrap() == Some(run_id.0.as_str())
    }
}

struct Fixture {
    gate: ComputerUseGate,
    rules: ComputerUse,
    broker: Arc<Broker>,
    runs: Arc<Runs>,
    _home: tempfile::TempDir,
}

impl Fixture {
    fn new(answer: Option<&'static str>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let database = Database::open_test_home(home.path().to_owned()).unwrap();
        let rules = ComputerUse::default();
        let broker = Broker::answering(answer);
        let runs = Arc::new(Runs {
            run: Mutex::new(Some("run-1")),
        });
        let gate = ComputerUseGate::new(rules.clone(), database, None, runs.clone(), broker.clone());
        Self {
            gate,
            rules,
            broker,
            runs,
            _home: home,
        }
    }

    async fn admit(&self, apps: &[(&str, &str)], desktop: bool) -> Result<(), String> {
        let targets = ComputerTargets {
            apps: apps
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect::<BTreeMap<_, _>>(),
            desktop,
        };
        self.gate.admit(origin(), targets).await
    }
}

fn origin() -> CallOrigin {
    CallOrigin {
        caller: McpCaller {
            workspace_id: WorkspaceID("workspace-1".into()),
            conversation_id: ConversationID("conversation-1".into()),
            agent_id: AgentId("claude".into()),
            generation: 1,
            session_id: Some(HarnessSessionId("session-1".into())),
            shared: false,
            sessions: Vec::new(),
            servers: Vec::new(),
        },
        tool_call_id: Some("toolu_1".into()),
        cancelled: CancellationToken::new(),
    }
}

#[tokio::test]
async fn allow_for_this_turn_lasts_until_the_run_ends() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
    fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
    assert_eq!(fixture.broker.asks(), 1, "the rest of the turn asks no more");

    {
        // Scoped: the fake broker takes this lock on the next ask.
        let asked = fixture.broker.asked.lock().unwrap();
        let request = &asked[0];
        assert!(request.consent_gate && !request.auto_approvable);
        assert_eq!(request.tool_call["title"], "Claude Code wants to control Calculator");
        assert_eq!(request.tool_call["toolCallId"], "toolu_1");
        let labels: Vec<_> = request
            .options
            .iter()
            .map(|option| (option.name.as_str(), option.outcome_label.as_deref()))
            .collect();
        assert_eq!(
            labels,
            [
                ("Allow for this turn", Some("Allowed for this turn")),
                ("Always allow Calculator", Some("Allowed (always allow Calculator)")),
                ("Don't allow", Some("Denied")),
            ]
        );
    }

    *fixture.runs.run.lock().unwrap() = Some("run-2");
    fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
    assert_eq!(fixture.broker.asks(), 2, "the next turn asks again");
}

#[tokio::test]
async fn always_allow_stores_a_rule_the_next_turn_reads() {
    let fixture = Fixture::new(Some(ALLOW_ALWAYS));
    fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
    assert_eq!(fixture.rules.lock().verdict(CALCULATOR), AppVerdict::Allowed);
    let state = fixture.rules.lock().state();
    assert_eq!(state.app_rules.len(), 1);
    assert_eq!(state.app_rules[0].bundle_id, CALCULATOR);

    *fixture.runs.run.lock().unwrap() = Some("run-2");
    fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
    assert_eq!(fixture.broker.asks(), 1, "no ask now or later");
}

#[tokio::test]
async fn dont_allow_and_cancel_fail_the_call() {
    for answer in [Some(DENY), None] {
        let fixture = Fixture::new(answer);
        let error = fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap_err();
        assert_eq!(error, "The user didn't allow controlling Calculator.");
        assert_eq!(fixture.rules.lock().verdict(CALCULATOR), AppVerdict::Ask);
    }
}

#[tokio::test]
async fn ottam_and_terminals_fail_without_asking() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    for ottam in ["dev.ottam.Ottam", "dev.ottam.Ottam.dev.computer-targets"] {
        let error = fixture.admit(&[(ottam, "Ottam")], false).await.unwrap_err();
        assert_eq!(error, "Ottam can't be controlled.");
    }
    for terminal in ["com.apple.Terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty", "dev.warp.Warp-Stable"] {
        let error = fixture.admit(&[(terminal, "Terminal")], false).await.unwrap_err();
        assert!(error.contains("denies terminals by default"), "{error}");
    }
    // A call that can't run asks about nothing, even an app it could.
    let error = fixture
        .admit(&[(CALCULATOR, "Calculator"), ("dev.ottam.Ottam", "Ottam")], false)
        .await
        .unwrap_err();
    assert_eq!(error, "Ottam can't be controlled.");
    assert_eq!(fixture.broker.asks(), 0);
}

#[tokio::test]
async fn the_desktop_asks_on_its_own() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    fixture.admit(&[], true).await.unwrap();
    let request = &fixture.broker.asked.lock().unwrap()[0];
    assert_eq!(request.tool_call["title"], "Claude Code wants to control the desktop");
    assert_eq!(request.tool_call["rawInput"]["bundleId"], DESKTOP_RULE);
}

#[tokio::test]
async fn no_running_turn_means_nobody_to_ask() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    *fixture.runs.run.lock().unwrap() = None;
    assert!(fixture.admit(&[(CALCULATOR, "Calculator")], false).await.is_err());
    assert_eq!(fixture.broker.asks(), 0);
}

#[tokio::test]
async fn concurrent_calls_for_one_app_share_an_ask() {
    let fixture = Arc::new(Fixture::new(Some(ALLOW_TURN)));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let (fixture, calls) = (fixture.clone(), calls.clone());
        tasks.push(tokio::spawn(async move {
            fixture.admit(&[(CALCULATOR, "Calculator")], false).await.unwrap();
            calls.fetch_add(1, Ordering::Relaxed);
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    assert_eq!(fixture.broker.asks(), 1);
}

#[tokio::test]
async fn calls_waiting_on_a_denied_ask_fail_without_asking() {
    let fixture = Arc::new(Fixture::new(Some(DENY)));
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let fixture = fixture.clone();
        tasks.push(tokio::spawn(async move {
            fixture.admit(&[(CALCULATOR, "Calculator")], false).await
        }));
    }
    for task in tasks {
        let error = task.await.unwrap().unwrap_err();
        assert_eq!(error, "The user didn't allow controlling Calculator.");
    }
    assert_eq!(fixture.broker.asks(), 1);

    *fixture.runs.run.lock().unwrap() = Some("run-2");
    assert!(fixture.admit(&[(CALCULATOR, "Calculator")], false).await.is_err());
    assert_eq!(fixture.broker.asks(), 2, "the next turn asks again");
}

#[tokio::test]
async fn ottams_own_rule_cannot_be_set_and_a_revoke_asks_again() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    let home = tempfile::tempdir().unwrap();
    let database = Database::open_test_home(home.path().to_owned()).unwrap();
    assert!(matches!(
        fixture
            .rules
            .set_app_rule(&database, None, "dev.ottam.Ottam".into(), Some(ComputerUseAppRuleKind::Allow))
            .await,
        Err(super::super::SetAppRuleError::Invalid(_))
    ));
    // A stored allow overrides a terminal's default deny; a revoke restores it.
    let terminal = "com.apple.Terminal".to_string();
    fixture
        .rules
        .set_app_rule(&database, None, terminal.clone(), Some(ComputerUseAppRuleKind::Allow))
        .await
        .ok()
        .unwrap();
    assert_eq!(fixture.rules.lock().verdict(&terminal), AppVerdict::Allowed);
    fixture.rules.set_app_rule(&database, None, terminal.clone(), None).await.ok().unwrap();
    assert_eq!(fixture.rules.lock().verdict(&terminal), AppVerdict::DeniedByDefault);

    // Rules survive a restart.
    fixture
        .rules
        .set_app_rule(&database, None, CALCULATOR.into(), Some(ComputerUseAppRuleKind::Allow))
        .await
        .ok()
        .unwrap();
    let restarted = ComputerUse::default();
    restarted.install(&database).await;
    assert_eq!(restarted.lock().verdict(CALCULATOR), AppVerdict::Allowed);
}
