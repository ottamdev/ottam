//! The environment an agent launch removes, whichever provider runs it.

use crate::{AgentDefinition, HomeLayout};

/// The variables an adapter launch removes from what core inherited: the
/// instance's recorded-unset levers and, when core itself runs inside a
/// Claude Code session, that session's own. A terminal or tool in Claude Code
/// sets `CLAUDECODE` and `CLAUDE_*` for what it runs, among them its session
/// id and peer message socket and token. Left in place, a Claude agent's
/// `ListAgents` and `SendMessage` would reach the launching session. The
/// launch's own environment is kept, since `env -u` would remove it too.
pub fn unset_variables(
    definition: &AgentDefinition,
    inherited: impl Iterator<Item = (String, String)>,
) -> Vec<String> {
    let mut unset = definition_unset_variables(definition);
    let inherited: Vec<_> = inherited.map(|(key, _)| key).collect();
    if inherited.iter().any(|key| key == "CLAUDECODE") {
        let set_here = |key: &String| {
            definition
                .launch
                .environment
                .iter()
                .any(|(name, _)| name == key)
        };
        let host: Vec<_> = inherited
            .into_iter()
            .filter(|key| {
                (key == "CLAUDECODE" || key.starts_with("CLAUDE_"))
                    && !set_here(key)
                    && !unset.contains(key)
            })
            .collect();
        unset.extend(host);
    }
    unset
}

/// What the definition itself removes, whatever core inherited: the
/// instance's recorded-unset levers and the definition's `launch_unset`,
/// except a variable the launch sets itself.
pub fn definition_unset_variables(definition: &AgentDefinition) -> Vec<String> {
    let recorded = definition
        .instance
        .as_ref()
        .and_then(|instance| match &instance.home {
            HomeLayout::Existing { environment, .. } => Some(environment),
            _ => None,
        })
        .into_iter()
        .flat_map(|environment| environment.iter())
        .filter(|(_, value)| value.is_none())
        .map(|(key, _)| key.clone());
    let own = definition
        .launch_unset
        .iter()
        .filter(|key| {
            !definition
                .launch
                .environment
                .iter()
                .any(|(name, _)| name == *key)
        })
        .map(|key| key.to_string());
    let mut unset = Vec::new();
    for key in recorded.chain(own) {
        if !unset.contains(&key) {
            unset.push(key);
        }
    }
    unset
}

/// What an adapter launch removes from core's environment, for another
/// process started on the agent's behalf (the plan-usage probe).
pub(crate) fn launch_unset_variables(definition: &AgentDefinition) -> Vec<String> {
    unset_variables(definition, std::env::vars())
}
