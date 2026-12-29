//! Agent instances between the agent runtime and storage. Neither knows the
//! other: storage keeps `AgentInstanceRecord`s and asks an `ExistingSetups`
//! for each harness's setup policy; the runtime has `AgentInstance`s and
//! `existing_setup`. Core converts here, and every instance read or write goes
//! through these functions.

use crate::agent::{existing_setup, AgentId, AgentInstance, HarnessId, HomeLayout};
use diesel::SqliteConnection;
use ottam_storage::repositories::{
    AgentInstanceRecord, AgentInstanceRepository, ExistingSetupPolicy, ExistingSetups,
    StoredAgentHome,
};
use ottam_storage::StorageError;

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

    fn opencode(home: &std::path::Path, database: &str) -> HomeLayout {
        HomeLayout::Existing {
            path: home.to_path_buf(),
            environment: BTreeMap::from([
                ("XDG_DATA_HOME".into(), None),
                ("XDG_CONFIG_HOME".into(), None),
                ("OPENCODE_DB".into(), Some(database.into())),
                ("OPENCODE_CONFIG_DIR".into(), None),
                ("OPENCODE_CONFIG_CONTENT".into(), None),
            ]),
        }
    }

    /// OpenCode's path is only its database's directory, so two databases
    /// under one home are two setups, and reattaching one finds it again.
    /// Its database may be relative to the data home; no other variable may.
    #[tokio::test]
    async fn opencode_setups_under_one_home_are_told_apart_by_their_database() {
        let scratch = tempfile::tempdir().unwrap();
        let database =
            ottam_storage::Database::open_test_home(scratch.path().join("ottam")).unwrap();
        let home = scratch.path().join("opencode");
        std::fs::create_dir_all(&home).unwrap();
        let attach = |layout: HomeLayout| {
            let database = database.clone();
            async move {
                database
                    .run("test.opencode.attach", move |connection| {
                        add_existing(connection, "opencode", "OpenCode — Your setup", &layout)
                    })
                    .await
            }
        };
        let one_db = home.join("one.db").to_string_lossy().into_owned();
        let two_db = home.join("two.db").to_string_lossy().into_owned();
        let one = attach(opencode(&home, &one_db)).await.unwrap();
        let two = attach(opencode(&home, &two_db)).await.unwrap();
        assert_ne!(one.id, two.id);
        assert_eq!(attach(opencode(&home, &one_db)).await.unwrap().id, one.id);
        assert_eq!(
            attach(opencode(&home, &one_db)).await.unwrap().home,
            one.home
        );

        let relative = attach(opencode(&home, "one.db")).await.unwrap();
        assert_ne!(relative.id, one.id);
        assert_eq!(
            attach(opencode(&home, "one.db")).await.unwrap().id,
            relative.id
        );
        let HomeLayout::Existing {
            mut environment, ..
        } = opencode(&home, &one_db)
        else {
            unreachable!()
        };
        environment.insert("XDG_DATA_HOME".into(), Some("data".into()));
        let error = attach(HomeLayout::Existing {
            path: home.clone(),
            environment,
        })
        .await
        .unwrap_err();
        assert_eq!(error.kind, "invalidAgentHome");

        let listed = database.run("test.opencode.list", list).await.unwrap();
        let ids: Vec<_> = listed
            .iter()
            // The baseline's managed `opencode` seed is not an attached setup.
            .filter(|instance| {
                instance.harness_id.0 == "opencode"
                    && matches!(instance.home, HomeLayout::Existing { .. })
            })
            .map(|instance| instance.id.clone())
            .collect();
        assert_eq!(ids, [one.id, two.id, relative.id]);
    }

    #[test]
    fn every_existing_setup_has_a_storage_policy() {
        for harness in EXISTING_SETUP_HARNESSES {
            let setup = existing_setup(harness).unwrap();
            let policy = AgentSetups.policy(harness).unwrap();
            assert_eq!(policy.variables, setup.variables);
            assert_eq!(policy.relative_variables, setup.relative_variables);
            assert_eq!(
                policy.environment_selects_home,
                setup.environment_selects_home
            );
        }
        assert!(AgentSetups.policy("unknown").is_none());
        assert!(
            AgentSetups
                .policy("claude")
                .unwrap()
                .environment_selects_home
        );
        assert!(
            AgentSetups
                .policy("opencode")
                .unwrap()
                .environment_selects_home
        );
        assert!(
            !AgentSetups
                .policy("codex")
                .unwrap()
                .environment_selects_home
        );
        assert_eq!(
            AgentSetups.policy("opencode").unwrap().relative_variables,
            ["OPENCODE_DB"]
        );
    }
}
