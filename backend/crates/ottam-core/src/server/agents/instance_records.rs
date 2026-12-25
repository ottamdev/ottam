//! Agent instances between the agent runtime and storage. Neither knows the
//! other: storage keeps `AgentInstanceRecord`s and asks an `ExistingSetups`
//! for each harness's setup policy; the runtime has `AgentInstance`s and
//! `existing_setup`. Core converts here, and every instance read or write goes
//! through these functions.

use crate::agent::{existing_setup, AgentId, AgentInstance, HarnessId, HomeLayout};
use crate::storage::repositories::{
    AgentInstanceRecord, AgentInstanceRepository, ExistingSetupPolicy, ExistingSetups,
    StoredAgentHome,
};
use crate::storage::StorageError;
use diesel::SqliteConnection;

/// The runtime's setup policy for storage. `existing_setup` is a constant
/// table, so the lookup is pure data, as a repository transaction needs.
struct AgentSetups;

impl ExistingSetups for AgentSetups {
    fn policy(&self, harness: &str) -> Option<ExistingSetupPolicy> {
        existing_setup(harness).map(|setup| ExistingSetupPolicy {
            variables: setup.variables,
            relative_variables: setup.relative_variables,
            environment_selects_home: setup.environment_selects_home,
        })
    }
}

fn instance(record: AgentInstanceRecord) -> AgentInstance {
    AgentInstance {
        id: AgentId(record.id),
        harness_id: HarnessId(record.harness_id),
        label: record.label,
        home: match record.home {
            StoredAgentHome::Managed => HomeLayout::Managed,
            StoredAgentHome::Existing { path, environment } => {
                HomeLayout::Existing { path, environment }
            }
        },
    }
}

fn stored_home(home: &HomeLayout) -> StoredAgentHome {
    match home {
        HomeLayout::Managed => StoredAgentHome::Managed,
        HomeLayout::Existing { path, environment } => StoredAgentHome::Existing {
            path: path.clone(),
            environment: environment.clone(),
        },
    }
}

pub(crate) fn list(connection: &mut SqliteConnection) -> Result<Vec<AgentInstance>, StorageError> {
    Ok(AgentInstanceRepository::list(connection, &AgentSetups)?
        .into_iter()
        .map(instance)
        .collect())
}

pub(crate) fn unreferenced_seeds(
    connection: &mut SqliteConnection,
) -> Result<Vec<AgentInstance>, StorageError> {
    Ok(
        AgentInstanceRepository::unreferenced_seeds(connection, &AgentSetups)?
            .into_iter()
            .map(instance)
            .collect(),
    )
}

pub(crate) fn create_managed(
    connection: &mut SqliteConnection,
    harness: &str,
    label: &str,
) -> Result<AgentInstance, StorageError> {
    AgentInstanceRepository::create_managed(connection, &AgentSetups, harness, label).map(instance)
}

pub(crate) fn rename(
    connection: &mut SqliteConnection,
    id: &str,
    label: &str,
) -> Result<AgentInstance, StorageError> {
    AgentInstanceRepository::rename(connection, &AgentSetups, id, label).map(instance)
}

pub(crate) fn add_existing(
    connection: &mut SqliteConnection,
    harness: &str,
    label: &str,
    home: &HomeLayout,
) -> Result<AgentInstance, StorageError> {
    AgentInstanceRepository::add_existing(
        connection,
        &AgentSetups,
        harness,
        label,
        &stored_home(home),
    )
    .map(instance)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::EXISTING_SETUP_HARNESSES;
    use std::collections::BTreeMap;

    /// The runtime's home and storage's record must serialize alike: rows
    /// written before storage had its own type are read back through it.
    #[test]
    fn homes_round_trip_and_keep_the_stored_form() {
        let existing = HomeLayout::Existing {
            path: "/Users/me/.codex".into(),
            environment: BTreeMap::from([
                ("CODEX_HOME".into(), Some("/Users/me/.codex".into())),
                ("UNSET".into(), None),
            ]),
        };
        for home in [HomeLayout::Managed, existing] {
            let stored = stored_home(&home);
            assert_eq!(
                serde_json::to_string(&stored).unwrap(),
                serde_json::to_string(&home).unwrap()
            );
            let record = AgentInstanceRecord {
                id: "codex.1".into(),
                harness_id: "codex".into(),
                label: "Codex".into(),
                home: stored,
            };
            assert_eq!(instance(record).home, home);
        }
    }

    #[test]
    fn every_existing_setup_has_a_storage_policy() {
        for harness in EXISTING_SETUP_HARNESSES {
            let setup = existing_setup(harness).unwrap();
            let policy = AgentSetups.policy(harness).unwrap();
            assert_eq!(policy.variables, setup.variables);
            assert_eq!(policy.relative_variables, setup.relative_variables);
            assert_eq!(policy.environment_selects_home, setup.environment_selects_home);
        }
        assert!(AgentSetups.policy("unknown").is_none());
        assert!(AgentSetups.policy("claude").unwrap().environment_selects_home);
        assert!(AgentSetups.policy("opencode").unwrap().environment_selects_home);
        assert!(!AgentSetups.policy("codex").unwrap().environment_selects_home);
        assert_eq!(
            AgentSetups.policy("opencode").unwrap().relative_variables,
            ["OPENCODE_DB"]
        );
    }
}
