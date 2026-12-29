use super::*;
use crate::agent::HarnessPermissionFuture;
use crate::mcp::McpCaller;
use ottam_protocol::WorkspaceID;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

const CALCULATOR: &str = "com.apple.calculator";

/// Answers every ask with one option, or cancels; counts and keeps them.
/// While `hold` is set, each card stays up until it's notified.
struct Broker {
    answer: Mutex<Option<&'static str>>,
    asked: Mutex<Vec<HarnessPermissionRequest>>,
    hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl Broker {
    fn answering(answer: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer),
            asked: Mutex::default(),
            hold: Mutex::default(),
        })
    }

    /// Keep cards up until the returned notify answers one.
    fn hold(&self) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        *self.hold.lock().unwrap() = Some(notify.clone());
        notify
    }

    async fn until_asked(&self, asks: usize) {
        while self.asks() < asks {
            tokio::task::yield_now().await;
        }
    }

    fn asks(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl HarnessPermissionBroker for Broker {
    fn request_permission(&self, request: HarnessPermissionRequest) -> HarnessPermissionFuture<'_> {
        self.asked.lock().unwrap().push(request);
        let answer = *self.answer.lock().unwrap();
        let hold = self.hold.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.notified().await;
            }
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
        let gate =
            ComputerUseGate::new(rules.clone(), database, None, runs.clone(), broker.clone());
        Self {
            gate,
            rules,
            broker,
            runs,
            _home: home,
        }
    }

    async fn admit(&self, apps: &[(&str, &str)], desktop: bool) -> Result<(), String> {
        self.admit_as(origin(), apps, desktop).await
    }

    async fn admit_as(
        &self,
        origin: CallOrigin,
        apps: &[(&str, &str)],
        desktop: bool,
    ) -> Result<(), String> {
        self.hold(origin, apps, desktop).await.map(drop)
    }

    /// Admit a call and keep it running.
    async fn hold(
        &self,
        origin: CallOrigin,
        apps: &[(&str, &str)],
        desktop: bool,
    ) -> Result<ControlHold, String> {
        let targets = ComputerTargets {
            apps: apps
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect::<BTreeMap<_, _>>(),
            desktop,
        };
        self.gate.admit(origin, targets).await
    }

    async fn set_rule(&self, bundle_id: &str, rule: Option<ComputerUseAppRuleKind>) {
        // Rules apply in memory; this store only has to accept the write.
        let home = tempfile::tempdir().unwrap();
        let database = Database::open_test_home(home.path().to_owned()).unwrap();
        assert!(self
            .rules
            .set_app_rule(&database, None, bundle_id.into(), rule)
            .await
            .is_ok());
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
    fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    assert_eq!(
        fixture.broker.asks(),
        1,
        "the rest of the turn asks no more"
    );

    {
        // Scoped: the fake broker takes this lock on the next ask.
        let asked = fixture.broker.asked.lock().unwrap();
        let request = &asked[0];
        assert!(request.consent_gate && !request.auto_approvable);
        assert_eq!(
            request.tool_call["title"],
            "Claude Code wants to control Calculator"
        );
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
                (
                    "Always allow Calculator",
                    Some("Allowed (always allow Calculator)")
                ),
                ("Don't allow", Some("Denied")),
            ]
        );
    }

    *fixture.runs.run.lock().unwrap() = Some("run-2");
    fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    assert_eq!(fixture.broker.asks(), 2, "the next turn asks again");
}

#[tokio::test]
async fn always_allow_stores_a_rule_the_next_turn_reads() {
    let fixture = Fixture::new(Some(ALLOW_ALWAYS));
    fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    assert_eq!(
        fixture.rules.lock().verdict(CALCULATOR),
        AppVerdict::Allowed
    );
    let state = fixture.rules.lock().state();
    assert_eq!(state.app_rules.len(), 1);
    assert_eq!(state.app_rules[0].bundle_id, CALCULATOR);

    *fixture.runs.run.lock().unwrap() = Some("run-2");
    fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    assert_eq!(fixture.broker.asks(), 1, "no ask now or later");
}

#[tokio::test]
async fn dont_allow_and_cancel_fail_the_call() {
    for answer in [Some(DENY), None] {
        let fixture = Fixture::new(answer);
        let error = fixture
            .admit(&[(CALCULATOR, "Calculator")], false)
            .await
            .unwrap_err();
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
    for terminal in [
        "com.apple.Terminal",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
        "dev.warp.Warp-Stable",
    ] {
        let error = fixture
            .admit(&[(terminal, "Terminal")], false)
            .await
            .unwrap_err();
        assert!(error.contains("denies terminals by default"), "{error}");
    }
    // A call that can't run asks about nothing, even an app it could.
    let error = fixture
        .admit(
            &[(CALCULATOR, "Calculator"), ("dev.ottam.Ottam", "Ottam")],
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(error, "Ottam can't be controlled.");
    assert_eq!(fixture.broker.asks(), 0);
}

#[tokio::test]
async fn another_ottam_dev_build_asks_every_turn() {
    const DEV_BUILD: &str = "dev.ottam.Ottam.dev.w1";
    let fixture = Fixture::new(Some(ALLOW_TURN));
    fixture.rules.lock().own_app = Some("dev.ottam.Ottam".into());
    fixture
        .admit(&[(DEV_BUILD, "Ottam Dev")], false)
        .await
        .unwrap();
    let offered: Vec<_> = fixture.broker.asked.lock().unwrap()[0]
        .options
        .iter()
        .map(|option| option.option_id.clone())
        .collect();
    assert_eq!(offered, [ALLOW_TURN, DENY]);
    *fixture.runs.run.lock().unwrap() = Some("run-2");
    fixture
        .admit(&[(DEV_BUILD, "Ottam Dev")], false)
        .await
        .unwrap();
    assert_eq!(fixture.broker.asks(), 2, "the next turn asks again");

    let home = tempfile::tempdir().unwrap();
    let database = Database::open_test_home(home.path().to_owned()).unwrap();
    assert!(matches!(
        fixture
            .rules
            .set_app_rule(
                &database,
                None,
                DEV_BUILD.into(),
                Some(ComputerUseAppRuleKind::Allow)
            )
            .await,
        Err(super::super::SetAppRuleError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_dev_build_never_controls_itself_or_the_installed_ottam() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    fixture.rules.lock().own_app = Some("dev.ottam.Ottam.dev.w1".into());
    for ottam in [
        "dev.ottam.Ottam.dev.w1",
        "DEV.OTTAM.OTTAM.DEV.W1",
        "dev.ottam.Ottam",
        "dev.ottam.Ottam.nightly",
    ] {
        let error = fixture.admit(&[(ottam, "Ottam")], false).await.unwrap_err();
        assert_eq!(error, "Ottam can't be controlled.");
    }
    assert_eq!(fixture.broker.asks(), 0);
    fixture
        .admit(&[("dev.ottam.Ottam.dev.w2", "Ottam Dev")], false)
        .await
        .unwrap();
    assert_eq!(fixture.broker.asks(), 1);
}

#[tokio::test]
async fn the_desktop_asks_on_its_own() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    fixture.admit(&[], true).await.unwrap();
    let request = &fixture.broker.asked.lock().unwrap()[0];
    assert_eq!(
        request.tool_call["title"],
        "Claude Code wants to control the desktop"
    );
    assert_eq!(request.tool_call["rawInput"]["bundleId"], DESKTOP_RULE);
}

#[tokio::test]
async fn no_running_turn_means_nobody_to_ask() {
    let fixture = Fixture::new(Some(ALLOW_TURN));
    *fixture.runs.run.lock().unwrap() = None;
    assert!(fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .is_err());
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
            fixture
                .admit(&[(CALCULATOR, "Calculator")], false)
                .await
                .unwrap();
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
    assert!(fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .is_err());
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
            .set_app_rule(
                &database,
                None,
                "dev.ottam.Ottam".into(),
                Some(ComputerUseAppRuleKind::Allow)
            )
            .await,
        Err(super::super::SetAppRuleError::Invalid(_))
    ));
    // A stored allow overrides a terminal's default deny; a revoke restores it.
    let terminal = "com.apple.Terminal".to_string();
    fixture
        .rules
        .set_app_rule(
            &database,
            None,
            terminal.clone(),
            Some(ComputerUseAppRuleKind::Allow),
        )
        .await
        .ok()
        .unwrap();
    assert_eq!(fixture.rules.lock().verdict(&terminal), AppVerdict::Allowed);
    fixture
        .rules
        .set_app_rule(&database, None, terminal.clone(), None)
        .await
        .ok()
        .unwrap();
    assert_eq!(
        fixture.rules.lock().verdict(&terminal),
        AppVerdict::DeniedByDefault
    );

    // Rules survive a restart.
    fixture
        .rules
        .set_app_rule(
            &database,
            None,
            CALCULATOR.into(),
            Some(ComputerUseAppRuleKind::Allow),
        )
        .await
        .ok()
        .unwrap();
    let restarted = ComputerUse::default();
    restarted.install(&database).await;
    assert_eq!(restarted.lock().verdict(CALCULATOR), AppVerdict::Allowed);
}

#[tokio::test]
async fn a_rule_matches_its_app_in_any_case() {
    let fixture = Fixture::new(None);
    fixture
        .set_rule("com.apple.terminal", Some(ComputerUseAppRuleKind::Allow))
        .await;
    assert_eq!(
        fixture.rules.lock().verdict("com.apple.Terminal"),
        AppVerdict::Allowed
    );
    fixture
        .set_rule("COM.APPLE.CALCULATOR", Some(ComputerUseAppRuleKind::Deny))
        .await;
    let error = fixture
        .admit(&[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap_err();
    assert_eq!(error, "The user doesn't allow controlling Calculator.");
    assert_eq!(fixture.broker.asks(), 0);
}

#[tokio::test]
async fn a_rule_stored_while_a_card_is_up_still_refuses() {
    const NOTES: &str = "com.apple.Notes";
    let fixture = Arc::new(Fixture::new(Some(ALLOW_TURN)));
    fixture
        .set_rule(CALCULATOR, Some(ComputerUseAppRuleKind::Allow))
        .await;
    let answer = fixture.broker.hold();
    let call = tokio::spawn({
        let fixture = fixture.clone();
        async move {
            fixture
                .admit(&[(CALCULATOR, "Calculator"), (NOTES, "Notes")], false)
                .await
        }
    });
    fixture.broker.until_asked(1).await;
    fixture
        .set_rule(CALCULATOR, Some(ComputerUseAppRuleKind::Deny))
        .await;
    answer.notify_one();
    let error = call.await.unwrap().unwrap_err();
    assert_eq!(error, "The user doesn't allow controlling Calculator.");
}

#[tokio::test]
async fn a_withdrawn_call_stops_waiting_on_another_call_s_ask() {
    let fixture = Arc::new(Fixture::new(Some(ALLOW_TURN)));
    let answer = fixture.broker.hold();
    let first = tokio::spawn({
        let fixture = fixture.clone();
        async move { fixture.admit(&[(CALCULATOR, "Calculator")], false).await }
    });
    fixture.broker.until_asked(1).await;
    let withdrawn = origin();
    let cancel = withdrawn.cancelled.clone();
    let second = tokio::spawn({
        let fixture = fixture.clone();
        async move {
            fixture
                .admit_as(withdrawn, &[(CALCULATOR, "Calculator")], false)
                .await
        }
    });
    cancel.cancel();
    // It returns while the first call's card is still up.
    assert!(second.await.unwrap().is_err());
    assert!(!first.is_finished());
    answer.notify_one();
    first.await.unwrap().unwrap();
    assert_eq!(fixture.broker.asks(), 1);
}

#[tokio::test]
async fn a_revoke_forgets_a_rule_stored_in_another_case() {
    use ottam_storage::repositories::{ComputerUseAppRuleRecord, ComputerUseAppRuleRepository};
    let home = tempfile::tempdir().unwrap();
    let database = Database::open_test_home(home.path().to_owned()).unwrap();
    database
        .run("test.mixedCaseRule", |connection| {
            ComputerUseAppRuleRepository::set(
                connection,
                &ComputerUseAppRuleRecord {
                    bundle_id: "com.apple.Terminal".into(),
                    rule: "allow".into(),
                    decided_at: 1,
                },
            )
        })
        .await
        .unwrap();
    let rules = ComputerUse::default();
    rules.install(&database).await;
    assert_eq!(
        rules.lock().verdict("com.apple.Terminal"),
        AppVerdict::Allowed
    );
    assert!(rules
        .set_app_rule(&database, None, "com.apple.terminal".into(), None)
        .await
        .is_ok());

    let restarted = ComputerUse::default();
    restarted.install(&database).await;
    assert_eq!(
        restarted.lock().verdict("com.apple.Terminal"),
        AppVerdict::DeniedByDefault
    );
}

#[tokio::test]
async fn an_allow_removed_while_a_card_is_up_asks_for_its_app() {
    const NOTES: &str = "com.apple.Notes";
    let fixture = Arc::new(Fixture::new(Some(ALLOW_TURN)));
    fixture
        .set_rule(CALCULATOR, Some(ComputerUseAppRuleKind::Allow))
        .await;
    let answer = fixture.broker.hold();
    let call = tokio::spawn({
        let fixture = fixture.clone();
        async move {
            fixture
                .admit(&[(CALCULATOR, "Calculator"), (NOTES, "Notes")], false)
                .await
        }
    });
    fixture.broker.until_asked(1).await;
    fixture.set_rule(CALCULATOR, None).await;
    answer.notify_one();
    fixture.broker.until_asked(2).await;
    assert!(!call.is_finished(), "it waits on Calculator's own card");
    answer.notify_one();
    call.await.unwrap().unwrap();
    let asked = fixture.broker.asked.lock().unwrap();
    assert_eq!(
        asked[0].tool_call["title"],
        "Claude Code wants to control Notes"
    );
    assert_eq!(
        asked[1].tool_call["title"],
        "Claude Code wants to control Calculator"
    );
}

#[tokio::test]
async fn an_app_reads_controlled_while_a_call_on_it_runs() {
    let fixture = Arc::new(Fixture::new(Some(ALLOW_TURN)));
    let answer = fixture.broker.hold();
    let call = tokio::spawn({
        let fixture = fixture.clone();
        async move {
            fixture
                .hold(origin(), &[(CALCULATOR, "Calculator")], false)
                .await
        }
    });
    fixture.broker.until_asked(1).await;
    let controlled = || fixture.rules.controlled.names("conversation-1");
    assert!(
        controlled().is_empty(),
        "nothing is controlled before the answer"
    );
    answer.notify_one();
    let first = call.await.unwrap().unwrap();
    assert_eq!(controlled(), ["Calculator"]);
    let second = fixture
        .hold(origin(), &[(CALCULATOR, "Calculator")], false)
        .await
        .unwrap();
    drop(first);
    assert_eq!(controlled(), ["Calculator"], "one call still runs");
    assert!(fixture.rules.controlled.names("conversation-2").is_empty());
    drop(second);
    assert!(controlled().is_empty());
}
