//! Per-app consent for `computer` calls, whatever the harness's own
//! permission mode (`docs/architecture/backend/mcp.md` § Computer Use).
//!
//! The installed Ottam and the app this core runs in are never controlled.
//! Otherwise a lasting rule answers, then a terminal's default deny, then an
//! allow for this turn; only then does core ask, as a permission card only the
//! user answers.

use super::{AppVerdict, ComputerUse, DESKTOP_RULE};
use crate::agent::{
    AgentId, HarnessPermissionBroker, HarnessPermissionOption, HarnessPermissionOptionKind,
    HarnessPermissionOutcome, HarnessPermissionRequest, HarnessSessionId,
};
use crate::mcp::{CallOrigin, ComputerConsent, ComputerTargets, ControlHold};
use crate::server::outbound::OutboundSink;
use futures::future::BoxFuture;
use ottam_protocol::{ComputerUseAppRuleKind, ConversationID, ConversationRunID};
use ottam_storage::Database;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

const ALLOW_TURN: &str = "allow-turn";
const ALLOW_ALWAYS: &str = "allow-always";
const DENY: &str = "deny";

/// The run a call belongs to, as the gate needs it.
pub(in crate::server) struct ConsentRun {
    pub(in crate::server) conversation_id: ConversationID,
    pub(in crate::server) run_id: ConversationRunID,
    /// The agent's name as the user knows it.
    pub(in crate::server) agent: String,
}

pub(in crate::server) trait ConsentRuns: Send + Sync + 'static {
    /// The running turn a session's call belongs to, if any.
    fn run(&self, agent_id: &AgentId, session_id: &HarnessSessionId) -> Option<ConsentRun>;
    /// Whether `run_id` is still running, so its answers are worth keeping.
    fn is_running(&self, run_id: &ConversationRunID) -> bool;
}

pub(in crate::server) struct ComputerUseGate {
    rules: ComputerUse,
    database: Database,
    outbound: Option<OutboundSink>,
    runs: Arc<dyn ConsentRuns>,
    broker: Arc<dyn HarnessPermissionBroker>,
    /// Each conversation's answers for its current run, allowed or not: an
    /// answer for an earlier run reads as none, and finished runs are dropped.
    turn_answers: Mutex<TurnAnswers>,
    /// One ask at a time per run, so concurrent calls for an app share it.
    asking: Mutex<HashMap<ConversationRunID, Arc<tokio::sync::Mutex<()>>>>,
}

/// By conversation: its run, and whether each target was allowed in it.
type TurnAnswers = HashMap<ConversationID, (ConversationRunID, BTreeMap<String, bool>)>;

/// One app, or the desktop, a call acts on.
struct Target {
    /// A bundle id or [`DESKTOP_RULE`].
    key: String,
    name: String,
}

impl ComputerUseGate {
    pub(in crate::server) fn new(
        rules: ComputerUse,
        database: Database,
        outbound: Option<OutboundSink>,
        runs: Arc<dyn ConsentRuns>,
        broker: Arc<dyn HarnessPermissionBroker>,
    ) -> Self {
        Self {
            rules,
            database,
            outbound,
            runs,
            broker,
            turn_answers: Mutex::default(),
            asking: Mutex::default(),
        }
    }

    fn turn_answers(&self) -> MutexGuard<'_, TurnAnswers> {
        self.turn_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the user allowed `key` this turn; `None` until they answer.
    fn turn_answer(&self, run: &ConsentRun, key: &str) -> Option<bool> {
        self.turn_answers()
            .get(&run.conversation_id)
            .filter(|(run_id, _)| *run_id == run.run_id)
            .and_then(|(_, answers)| answers.get(key).copied())
    }

    fn answer_this_turn(&self, run: &ConsentRun, key: &str, allowed: bool) {
        let mut answers = self.turn_answers();
        answers.retain(|_, (run_id, _)| *run_id == run.run_id || self.runs.is_running(run_id));
        let entry = answers
            .entry(run.conversation_id.clone())
            .or_insert_with(|| (run.run_id.clone(), BTreeMap::new()));
        if entry.0 != run.run_id {
            *entry = (run.run_id.clone(), BTreeMap::new());
        }
        entry.1.insert(key.to_owned(), allowed);
    }

    fn ask_lock(&self, run: &ConsentRun) -> Arc<tokio::sync::Mutex<()>> {
        let mut asking = self
            .asking
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Locks no call holds or waits on belong to finished asks.
        asking.retain(|_, lock| Arc::strong_count(lock) > 1);
        asking.entry(run.run_id.clone()).or_default().clone()
    }

    async fn admit_targets(
        &self,
        origin: CallOrigin,
        targets: ComputerTargets,
    ) -> Result<ControlHold, String> {
        let caller = &origin.caller;
        let Some(session_id) = caller.session_id.as_ref() else {
            return Err(
                "Ottam couldn't tell which chat made this call, so it can't ask to control an app."
                    .into(),
            );
        };
        let Some(run) = self.runs.run(&caller.agent_id, session_id) else {
            return Err("Ottam asks before an agent controls an app, and no turn of this chat is running to ask in.".into());
        };
        let mut wanted: Vec<Target> = targets
            .apps
            .into_iter()
            .map(|(key, name)| Target {
                key: super::rule_key(&key),
                name,
            })
            .collect();
        if targets.desktop {
            wanted.push(Target {
                key: DESKTOP_RULE.to_owned(),
                name: "the desktop".to_owned(),
            });
        }
        let denied =
            |target: &Target| format!("The user didn't allow controlling {}.", target.name);
        // Every refusal before any ask: a call that can't run asks nothing.
        // A rule can change while a card is up, so after any wait every
        // target is checked again: a deny stored since refuses, and an app
        // whose allow was removed needs an answer of its own.
        loop {
            let mut waited = false;
            for target in self.unanswered(&wanted)? {
                match self.turn_answer(&run, &target.key) {
                    Some(true) => continue,
                    Some(false) => return Err(denied(target)),
                    None => {}
                }
                waited = true;
                let lock = self.ask_lock(&run);
                // A withdrawn call stops waiting; the ask it waits on goes on
                // for the calls that still need it.
                let _asking = tokio::select! {
                    guard = lock.lock() => guard,
                    () = origin.cancelled.cancelled() => return Err(denied(target)),
                };
                if origin.cancelled.is_cancelled() {
                    return Err(denied(target));
                }
                // Another call may have asked while this one waited.
                match self.turn_answer(&run, &target.key) {
                    Some(true) => continue,
                    Some(false) => return Err(denied(target)),
                    None => {}
                }
                self.ask(&origin, session_id, &run, target).await?;
            }
            if !waited {
                let apps = wanted
                    .into_iter()
                    .map(|target| (target.key, target.name))
                    .collect();
                return Ok(self.rules.controlled.hold(
                    self.outbound.clone(),
                    run.conversation_id,
                    apps,
                ));
            }
        }
    }

    /// The targets only an answer can admit, or why a lasting rule refuses
    /// the call.
    fn unanswered<'a>(&self, wanted: &'a [Target]) -> Result<Vec<&'a Target>, String> {
        let rules = self.rules.lock();
        let mut ask = Vec::new();
        for target in wanted {
            match rules.verdict(&target.key) {
                AppVerdict::Ottam => return Err("Ottam can't be controlled.".into()),
                AppVerdict::DeniedByDefault => {
                    return Err(format!(
                        "{} is a terminal, and Ottam denies terminals by default: text typed \
                         into one runs as a shell command your own permissions never saw.",
                        target.name
                    ))
                }
                AppVerdict::Denied => {
                    return Err(format!(
                        "The user doesn't allow controlling {}.",
                        target.name
                    ))
                }
                AppVerdict::Allowed => {}
                AppVerdict::Ask => ask.push(target),
            }
        }
        Ok(ask)
    }

    async fn ask(
        &self,
        origin: &CallOrigin,
        session_id: &HarnessSessionId,
        run: &ConsentRun,
        target: &Target,
    ) -> Result<(), String> {
        let name = &target.name;
        let option =
            |option_id: &str, name: String, kind, outcome: String| HarnessPermissionOption {
                option_id: option_id.to_owned(),
                name,
                kind,
                outcome_label: Some(outcome),
            };
        let mut options = vec![option(
            ALLOW_TURN,
            "Allow for this turn".into(),
            HarnessPermissionOptionKind::AllowOnce,
            "Allowed for this turn".into(),
        )];
        // An Ottam dev build runs agents of its own, so it asks every turn.
        if !super::is_ottam(&target.key) {
            options.push(option(
                ALLOW_ALWAYS,
                format!("Always allow {name}"),
                HarnessPermissionOptionKind::AllowAlways,
                format!("Allowed (always allow {name})"),
            ));
        }
        options.push(option(
            DENY,
            "Don't allow".into(),
            HarnessPermissionOptionKind::RejectOnce,
            "Denied".into(),
        ));
        let request = HarnessPermissionRequest {
            agent_id: origin.caller.agent_id.clone(),
            session_id: session_id.clone(),
            tool_call: json!({
                // The agent's tool call when the harness names it, so the
                // answer's row sits with that call.
                "toolCallId": origin
                    .tool_call_id
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::now_v7().to_string()),
                "title": format!("{} wants to control {name}", run.agent),
                "kind": "other",
                "rawInput": {"app": name, "bundleId": target.key},
            }),
            options,
            withdrawn: origin.cancelled.clone(),
            auto_approvable: false,
            consent_gate: true,
        };
        let outcome = self.broker.request_permission(request).await;
        let chosen = match &outcome {
            HarnessPermissionOutcome::Selected { option_id } => option_id.as_str(),
            HarnessPermissionOutcome::Cancelled => "cancelled",
        };
        tracing::info!(bundle_id = %target.key, answer = chosen, "computer-use consent answered");
        match chosen {
            ALLOW_TURN => self.answer_this_turn(run, &target.key, true),
            ALLOW_ALWAYS => {
                self.answer_this_turn(run, &target.key, true);
                if let Err(super::SetAppRuleError::Storage(error)) = self
                    .rules
                    .set_app_rule(
                        &self.database,
                        self.outbound.as_ref(),
                        target.key.clone(),
                        Some(ComputerUseAppRuleKind::Allow),
                    )
                    .await
                {
                    tracing::warn!(%error, "an always-allow answer could not be stored; it holds for this turn");
                }
            }
            // Calls waiting on this ask fail with it, not ask again; a
            // cancel answers only its own call.
            DENY => {
                self.answer_this_turn(run, &target.key, false);
                return Err(format!("The user didn't allow controlling {name}."));
            }
            _ => return Err(format!("The user didn't allow controlling {name}.")),
        }
        Ok(())
    }
}

impl ComputerConsent for ComputerUseGate {
    fn admit(
        &self,
        origin: CallOrigin,
        targets: ComputerTargets,
    ) -> BoxFuture<'_, Result<ControlHold, String>> {
        Box::pin(self.admit_targets(origin, targets))
    }
}

#[cfg(test)]
mod tests;
