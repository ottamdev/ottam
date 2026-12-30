use crate::StorageError;
use diesel::prelude::*;
use diesel::sql_types::{BigInt, Text};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// An agent instance as stored. Core converts it to and from the agent
/// runtime's own instance type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInstanceRecord {
    pub id: String,
    pub harness_id: String,
    pub label: String,
    pub home: StoredAgentHome,
}

/// The `home_json` column. Its serialized shape is the stored format: a
/// change here is a data migration, and `is_unreferenced_seed` matches the
/// managed form as text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StoredAgentHome {
    Managed,
    Existing {
        path: PathBuf,
        /// None means explicitly remove an inherited value, not "use app env".
        environment: BTreeMap<String, Option<String>>,
    },
}

/// What a harness's own CLI setup allows in a stored existing home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingSetupPolicy {
    /// The variables an existing home records, every one of them.
    pub variables: &'static [&'static str],
    /// Variables whose value may be a relative path.
    pub relative_variables: &'static [&'static str],
    /// Whether two homes at the same path differ when their recorded
    /// environments differ.
    pub environment_selects_home: bool,
}

/// The setup policy of each harness, injected by Core. Repositories consult
/// it inside their transactions, so an implementation must be pure data: no
/// filesystem, process, or async work.
pub trait ExistingSetups {
    /// None when the harness has no existing setup to attach.
    fn policy(&self, harness: &str) -> Option<ExistingSetupPolicy>;
}

#[derive(QueryableByName)]
struct InstanceRow {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    harness_id: String,
    #[diesel(sql_type = Text)]
    label: String,
    #[diesel(sql_type = Text)]
    home_json: String,
}

impl InstanceRow {
    fn decode(self, setups: &dyn ExistingSetups) -> Result<AgentInstanceRecord, StorageError> {
        let home = serde_json::from_str(&self.home_json)
            .map_err(|_| StorageError::new("invalidAgentHome", "invalid stored agent home"))?;
        validate_home(setups, &self.harness_id, &home)?;
        Ok(AgentInstanceRecord {
            id: self.id,
            harness_id: self.harness_id,
            label: self.label,
            home,
        })
    }
}

pub struct AgentInstanceRepository;

/// The managed profiles the baseline migration inserted for every home, with
/// `created_at = 0`. Core no longer creates instances nobody chose; its
/// startup retires these once.
const BASELINE_SEEDS: [&str; 4] = ["claude", "codex", "opencode", "omp"];

/// Whether a run, session, or named agent ever referenced the instance.
const REFERENCED: &str = "EXISTS (SELECT 1 FROM conversation_runs WHERE engine_id = agent_instances.id) \
    OR EXISTS (SELECT 1 FROM agent_sessions WHERE engine_id = agent_instances.id) \
    OR EXISTS (SELECT 1 FROM named_agents WHERE engine_id = agent_instances.id)";

impl AgentInstanceRepository {
    /// Live baseline seeds in their seeded managed layout that no run,
    /// session, or named agent ever referenced.
    pub fn unreferenced_seeds(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
    ) -> Result<Vec<AgentInstanceRecord>, StorageError> {
        let mut seeds = Vec::new();
        for instance in Self::list(connection, setups)? {
            if BASELINE_SEEDS.contains(&instance.id.as_str())
                && Self::is_unreferenced_seed(connection, &instance.id)?
            {
                seeds.push(instance);
            }
        }
        Ok(seeds)
    }

    /// Hard-deletes a seed nothing referenced, rechecking in the same
    /// transaction. Nothing points at it, so no tombstone is kept. Answers
    /// whether a row went away.
    pub fn retire_seed(connection: &mut SqliteConnection, id: &str) -> Result<bool, StorageError> {
        if !BASELINE_SEEDS.contains(&id) {
            return Ok(false);
        }
        connection.immediate_transaction(|connection| {
            if !Self::is_unreferenced_seed(connection, id)? {
                return Ok(false);
            }
            Ok(diesel::sql_query("DELETE FROM agent_instances WHERE id = ?")
                .bind::<Text, _>(id)
                .execute(connection)?
                > 0)
        })
    }

    fn is_unreferenced_seed(
        connection: &mut SqliteConnection,
        id: &str,
    ) -> Result<bool, StorageError> {
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = BigInt)]
            count: i64,
        }
        let count = diesel::sql_query(format!(
            "SELECT COUNT(*) AS count FROM agent_instances WHERE id = ? AND created_at = 0 \
             AND deleted_at IS NULL AND home_json = '{{\"kind\":\"managed\"}}' AND NOT ({REFERENCED})"
        ))
        .bind::<Text, _>(id)
        .get_result::<Count>(connection)?;
        Ok(count.count > 0)
    }

    /// Removed attachments still identify CLI homes we must never purge.
    pub fn retained_cli_homes(
        connection: &mut SqliteConnection,
    ) -> Result<Vec<std::path::PathBuf>, StorageError> {
        #[derive(QueryableByName)]
        struct HomeRow {
            #[diesel(sql_type = Text)]
            home_json: String,
        }
        diesel::sql_query("SELECT home_json FROM agent_instances")
            .load::<HomeRow>(connection)?
            .into_iter()
            .map(|row| {
                serde_json::from_str::<StoredAgentHome>(&row.home_json)
                    .map_err(|_| StorageError::new("invalidAgentHome", "invalid stored agent home"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|homes| {
                homes
                    .into_iter()
                    .filter_map(|home| match home {
                        StoredAgentHome::Existing { path, .. } => Some(path),
                        StoredAgentHome::Managed => None,
                    })
                    .collect()
            })
    }

    pub fn is_deleted(connection: &mut SqliteConnection, id: &str) -> Result<bool, StorageError> {
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = BigInt)]
            count: i64,
        }
        let count = diesel::sql_query(
            "SELECT COUNT(*) AS count FROM agent_instances WHERE id=? AND deleted_at IS NOT NULL",
        )
        .bind::<Text, _>(id)
        .get_result::<Count>(connection)?;
        Ok(count.count > 0)
    }

    pub fn create_managed(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
        harness: &str,
        label: &str,
    ) -> Result<AgentInstanceRecord, StorageError> {
        connection.immediate_transaction(|connection| {
            let label = Self::validate_label(connection, setups, harness, label, None)?;
            let id = format!("{harness}.{}", uuid::Uuid::now_v7());
            diesel::sql_query("INSERT INTO agent_instances (id,harness_id,label,home_json,created_at) VALUES (?,?,?,?,?)")
                .bind::<Text,_>(&id).bind::<Text,_>(harness).bind::<Text,_>(&label)
                .bind::<Text,_>(encode(&StoredAgentHome::Managed)?).bind::<BigInt,_>(chrono::Utc::now().timestamp_millis()).execute(connection)?;
            Ok(AgentInstanceRecord { id, harness_id: harness.into(), label, home: StoredAgentHome::Managed })
        })
    }

    fn validate_label(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
        harness: &str,
        label: &str,
        except: Option<&str>,
    ) -> Result<String, StorageError> {
        let label = label.trim();
        if label.is_empty() || label.chars().count() > 80 || label.chars().any(char::is_control) {
            return Err(StorageError::new(
                "invalidAgentLabel",
                "Use a profile name of 1–80 characters.",
            ));
        }
        if Self::list(connection, setups)?.iter().any(|instance| {
            instance.harness_id == harness
                && Some(instance.id.as_str()) != except
                && instance.label.to_lowercase() == label.to_lowercase()
        }) {
            return Err(StorageError::new(
                "duplicateAgentLabel",
                "This provider already has a profile with that name.",
            ));
        }
        Ok(label.into())
    }

    pub fn rename(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
        id: &str,
        label: &str,
    ) -> Result<AgentInstanceRecord, StorageError> {
        connection.immediate_transaction(|connection| {
            let mut instance = Self::list(connection, setups)?
                .into_iter()
                .find(|instance| instance.id == id)
                .ok_or_else(|| StorageError::not_found("agent instance"))?;
            instance.label =
                Self::validate_label(connection, setups, &instance.harness_id, label, Some(id))?;
            diesel::sql_query(
                "UPDATE agent_instances SET label=? WHERE id=? AND deleted_at IS NULL",
            )
            .bind::<Text, _>(&instance.label)
            .bind::<Text, _>(id)
            .execute(connection)?;
            Ok(instance)
        })
    }

    pub fn check_idle(connection: &mut SqliteConnection, id: &str) -> Result<(), StorageError> {
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = BigInt)]
            count: i64,
        }
        let count = diesel::sql_query("SELECT COUNT(*) AS count FROM conversation_runs WHERE engine_id=? AND status IN ('queued','running')").bind::<Text,_>(id).get_result::<Count>(connection)?;
        if count.count > 0 {
            return Err(StorageError::new(
                "agentInstanceBusy",
                "Stop this profile's active and queued work before deleting it.",
            ));
        }
        Ok(())
    }

    pub fn delete(connection: &mut SqliteConnection, id: &str) -> Result<(), StorageError> {
        connection.immediate_transaction(|connection| {
            Self::check_idle(connection, id)?;
            let changed = diesel::sql_query(
                "UPDATE agent_instances SET deleted_at=? WHERE id=? AND deleted_at IS NULL",
            )
            .bind::<BigInt, _>(chrono::Utc::now().timestamp_millis())
            .bind::<Text, _>(id)
            .execute(connection)?;
            if changed == 0 {
                return Err(StorageError::not_found("agent instance"));
            }
            Ok(())
        })
    }

    pub fn list(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
    ) -> Result<Vec<AgentInstanceRecord>, StorageError> {
        diesel::sql_query("SELECT id, harness_id, label, home_json FROM agent_instances WHERE deleted_at IS NULL ORDER BY created_at, id")
            .load::<InstanceRow>(connection)?.into_iter().map(|row| row.decode(setups)).collect()
    }

    /// The same transaction serializes duplicate additions from different windows.
    pub fn add_existing(
        connection: &mut SqliteConnection,
        setups: &dyn ExistingSetups,
        harness_id: &str,
        label: &str,
        home: &StoredAgentHome,
    ) -> Result<AgentInstanceRecord, StorageError> {
        validate_home(setups, harness_id, home)?;
        let environment_selects_home = setups
            .policy(harness_id)
            .is_some_and(|policy| policy.environment_selects_home);
        connection.immediate_transaction(|connection| {
            if let Some(existing) = Self::list(connection, setups)?.into_iter().find(|instance| {
                instance.harness_id == harness_id
                    && same_existing_home(environment_selects_home, &instance.home, home)
            }) {
                return Ok(existing);
            }
            let mut label = label.trim().to_owned();
            let base = label.clone();
            let mut suffix = 2;
            loop {
                match Self::validate_label(connection, setups, harness_id, &label, None) {
                    Ok(valid) => { label = valid; break; }
                    Err(error) if error.kind == "duplicateAgentLabel" => {
                        let ending = format!(" ({suffix})");
                        label = format!("{}{ending}", base.chars().take(80 - ending.chars().count()).collect::<String>());
                        suffix += 1;
                    }
                    Err(error) => return Err(error),
                }
            }
            let id = format!("{harness_id}.{}", uuid::Uuid::now_v7());
            diesel::sql_query("INSERT INTO agent_instances (id, harness_id, label, home_json, created_at) VALUES (?, ?, ?, ?, ?)")
                .bind::<Text, _>(&id).bind::<Text, _>(harness_id).bind::<Text, _>(&label)
                .bind::<Text, _>(encode(home)?).bind::<BigInt, _>(chrono::Utc::now().timestamp_millis())
                .execute(connection)?;
            Ok(AgentInstanceRecord { id, harness_id: harness_id.into(), label, home: home.clone() })
        })
    }
}

fn encode(home: &StoredAgentHome) -> Result<String, StorageError> {
    serde_json::to_string(home)
        .map_err(|_| StorageError::new("invalidAgentHome", "cannot encode agent home"))
}

// An explicit override to a home and an unset override refer to the same
// home, unless the harness's policy says its environment selects more than
// the path does.
fn same_existing_home(
    environment_selects_home: bool,
    left: &StoredAgentHome,
    right: &StoredAgentHome,
) -> bool {
    match (left, right) {
        (
            StoredAgentHome::Existing {
                path: left,
                environment: left_env,
            },
            StoredAgentHome::Existing {
                path: right,
                environment: right_env,
            },
        ) => {
            if environment_selects_home && left_env != right_env {
                return false;
            }
            left == right
                || matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right)
        }
        _ => false,
    }
}

fn validate_home(
    setups: &dyn ExistingSetups,
    harness: &str,
    home: &StoredAgentHome,
) -> Result<(), StorageError> {
    if let StoredAgentHome::Existing { path, environment } = home {
        let Some(setup) = setups.policy(harness) else {
            return Err(StorageError::new(
                "invalidAgentHome",
                "unsupported existing setup",
            ));
        };
        if !path.is_absolute()
            || environment.len() != setup.variables.len()
            || !setup
                .variables
                .iter()
                .all(|variable| environment.contains_key(*variable))
            || environment.iter().any(|(variable, value)| {
                value.as_deref().is_some_and(|value| {
                    value.is_empty()
                        || (!setup.relative_variables.contains(&variable.as_str())
                            && !std::path::Path::new(value).is_absolute())
                })
            })
        {
            return Err(StorageError::new(
                "invalidAgentHome",
                "invalid CLI home environment",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use diesel::connection::SimpleConnection;
    use diesel_migrations::MigrationHarness;

    /// The Codex and Claude policies these tests exercise: Claude's
    /// environment selects its metadata location, Codex's does not.
    struct TestSetups;

    impl ExistingSetups for TestSetups {
        fn policy(&self, harness: &str) -> Option<ExistingSetupPolicy> {
            match harness {
                "codex" => Some(ExistingSetupPolicy {
                    variables: &["CODEX_HOME"],
                    relative_variables: &[],
                    environment_selects_home: false,
                }),
                "claude" => Some(ExistingSetupPolicy {
                    variables: &["CLAUDE_CONFIG_DIR"],
                    relative_variables: &[],
                    environment_selects_home: true,
                }),
                _ => None,
            }
        }
    }

    const SETUPS: TestSetups = TestSetups;

    /// The stored format is data: `is_unreferenced_seed` matches the managed
    /// form as text, and homes written before storage owned this type must
    /// still decode.
    #[test]
    fn stored_home_keeps_its_serialized_form() {
        assert_eq!(
            encode(&StoredAgentHome::Managed).unwrap(),
            r#"{"kind":"managed"}"#
        );
        let existing = StoredAgentHome::Existing {
            path: "/h".into(),
            environment: BTreeMap::from([("CODEX_HOME".into(), None)]),
        };
        let json = r#"{"kind":"existing","path":"/h","environment":{"CODEX_HOME":null}}"#;
        assert_eq!(encode(&existing).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<StoredAgentHome>(json).unwrap(),
            existing
        );
    }

    #[test]
    fn a_harness_without_a_policy_cannot_attach_an_existing_home() {
        let mut connection = database();
        let home = tempfile::tempdir().unwrap();
        let error = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "unknown",
            "Unknown",
            &existing(home.path(), None),
        )
        .unwrap_err();
        assert_eq!(error.kind, "invalidAgentHome");
    }

    #[test]
    fn cli_attachments_allocate_unique_labels_and_reuse_identity() {
        let mut connection = database();
        let label = "Codex — Your setup";
        let managed =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", label).unwrap();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "codex",
            label,
            &existing(a.path(), None),
        )
        .unwrap();
        let second = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "codex",
            label,
            &existing(b.path(), None),
        )
        .unwrap();
        assert_eq!(first.label, format!("{label} (2)"));
        assert_eq!(second.label, format!("{label} (3)"));
        let repeated = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "codex",
            label,
            &existing(a.path(), None),
        )
        .unwrap();
        assert_eq!(repeated, first);
        assert_ne!(managed.id, first.id);
        AgentInstanceRepository::delete(&mut connection, &first.id).unwrap();
        let retained = AgentInstanceRepository::retained_cli_homes(&mut connection).unwrap();
        assert!(retained.contains(&a.path().to_path_buf()));
        assert!(retained.contains(&b.path().to_path_buf()));
    }

    #[test]
    fn second_instance_rename_delete_preserves_identity_and_siblings() {
        let mut connection = database();
        let first =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", "Personal").unwrap();
        let second =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", "Work").unwrap();
        assert_ne!(first.id, second.id);
        assert!(
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", " work ").is_err()
        );
        assert!(AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "claude", "Work").is_ok());
        let renamed =
            AgentInstanceRepository::rename(&mut connection, &SETUPS, &second.id, "Office").unwrap();
        assert_eq!(renamed.id, second.id);
        assert_eq!(renamed.home, second.home);
        AgentInstanceRepository::delete(&mut connection, &second.id).unwrap();
        let replacement =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", "Office").unwrap();
        assert_ne!(replacement.id, second.id);
        assert!(AgentInstanceRepository::list(&mut connection, &SETUPS)
            .unwrap()
            .iter()
            .any(|instance| instance.id == first.id));
        assert!(AgentInstanceRepository::rename(&mut connection, &SETUPS, &second.id, "Back").is_err());
    }

    #[test]
    fn instance_delete_seed_preserves_history_and_rejects_late_runs() {
        let mut connection = database();
        connection.batch_execute("INSERT INTO conversation_runs (id,workspace_id,conversation_id,engine_id,status,queued_at,origin) VALUES ('r','w','c','codex','queued',42,'user');").unwrap();
        assert!(AgentInstanceRepository::delete(&mut connection, "codex").is_err());
        connection
            .batch_execute("UPDATE conversation_runs SET status='completed' WHERE id='r';")
            .unwrap();
        AgentInstanceRepository::delete(&mut connection, "codex").unwrap();
        connection
            .run_pending_migrations(crate::database::MIGRATIONS)
            .unwrap();
        assert!(!AgentInstanceRepository::list(&mut connection, &SETUPS)
            .unwrap()
            .iter()
            .any(|instance| instance.id == "codex"));
        assert!(connection.batch_execute("INSERT INTO conversation_runs (id,workspace_id,conversation_id,engine_id,status,queued_at,origin) VALUES ('late','w','c','codex','queued',43,'user');").is_err());
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = BigInt)]
            count: i64,
        }
        let count: Count = diesel::sql_query(
            "SELECT COUNT(*) AS count FROM conversation_runs WHERE id='r' AND engine_id='codex'",
        )
        .get_result(&mut connection)
        .unwrap();
        assert_eq!(count.count, 1);
    }

    fn database() -> SqliteConnection {
        let mut connection = SqliteConnection::establish(":memory:").unwrap();
        connection
            .run_pending_migrations(crate::database::MIGRATIONS)
            .unwrap();
        connection.batch_execute("INSERT INTO workspaces VALUES ('w','Workspace',0,0,0,NULL); INSERT INTO conversations (id,workspace_id,working_root_kind,title,created_at,updated_at) VALUES ('c','w','workspaceFiles','Conversation',0,0);").unwrap();
        connection
    }

    fn existing(path: &std::path::Path, value: Option<String>) -> StoredAgentHome {
        StoredAgentHome::Existing {
            path: path.into(),
            environment: BTreeMap::from([("CODEX_HOME".into(), value)]),
        }
    }

    #[test]
    fn existing_home_environment_cannot_override_home_or_hide_claude_metadata_choice() {
        let mut connection = database();
        let home = tempfile::tempdir().unwrap();
        let invalid = StoredAgentHome::Existing {
            path: home.path().into(),
            environment: BTreeMap::from([(
                "HOME".into(),
                Some(home.path().to_string_lossy().into()),
            )]),
        };
        assert!(AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "claude",
            "Invalid",
            &invalid
        )
        .is_err());
        let layout = |value| StoredAgentHome::Existing {
            path: home.path().into(),
            environment: BTreeMap::from([("CLAUDE_CONFIG_DIR".into(), value)]),
        };
        let unset = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "claude",
            "Default Claude",
            &layout(None),
        )
        .unwrap();
        let explicit = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "claude",
            "Custom Claude",
            &layout(Some(home.path().to_string_lossy().into())),
        )
        .unwrap();
        assert_ne!(unset.id, explicit.id);
        let duplicate = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "claude",
            "Duplicate",
            &layout(None),
        )
        .unwrap();
        assert_eq!(unset.id, duplicate.id);
    }

    #[test]
    fn add_existing_reuses_the_same_home() {
        let mut connection = database();
        let before = AgentInstanceRepository::list(&mut connection, &SETUPS).unwrap().len();
        let home = tempfile::tempdir().unwrap();
        let first = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "codex",
            "My Codex",
            &existing(home.path(), None),
        )
        .unwrap();
        let duplicate = AgentInstanceRepository::add_existing(
            &mut connection,
            &SETUPS,
            "codex",
            "Other label",
            &existing(home.path(), Some(home.path().to_string_lossy().into())),
        )
        .unwrap();
        assert_eq!(first, duplicate);
        assert_eq!(
            AgentInstanceRepository::list(&mut connection, &SETUPS).unwrap().len(),
            before + 1
        );
    }

    #[test]
    fn only_unreferenced_managed_seeds_are_retirement_candidates() {
        let mut connection = database();
        let home = tempfile::tempdir().unwrap();
        let existing_home = encode(&existing(home.path(), None)).unwrap();
        connection.batch_execute(&format!("
            INSERT INTO conversation_runs (id,workspace_id,conversation_id,engine_id,status,queued_at,origin) VALUES ('r','w','c','omp','completed',42,'user');
            INSERT INTO agent_sessions (id,workspace_id,conversation_id,engine_id,source_scope_fingerprint,status,created_at,last_used_at) VALUES ('s','w','c','claude','scope','active',43,43);
            INSERT INTO named_agents (id,name,engine_id,created_at,updated_at) VALUES ('n','Ada','opencode',44,44);
            UPDATE agent_instances SET home_json='{existing_home}' WHERE id='codex';
        ")).unwrap();
        assert!(AgentInstanceRepository::unreferenced_seeds(&mut connection, &SETUPS)
            .unwrap()
            .is_empty());
        for id in ["claude", "codex", "opencode", "omp"] {
            assert!(!AgentInstanceRepository::retire_seed(&mut connection, id).unwrap());
        }
        assert_eq!(AgentInstanceRepository::list(&mut connection, &SETUPS).unwrap().len(), 4);
    }

    #[test]
    fn retiring_an_untouched_seed_removes_its_row_and_spares_chosen_profiles() {
        let mut connection = database();
        let chosen =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", "Codex").unwrap_err();
        assert_eq!(chosen.kind, "duplicateAgentLabel");
        let candidates: Vec<_> = AgentInstanceRepository::unreferenced_seeds(&mut connection, &SETUPS)
            .unwrap()
            .into_iter()
            .map(|instance| instance.id)
            .collect();
        assert_eq!(candidates, ["claude", "codex", "omp", "opencode"]);
        for id in &candidates {
            assert!(AgentInstanceRepository::retire_seed(&mut connection, id).unwrap());
        }
        assert!(AgentInstanceRepository::list(&mut connection, &SETUPS).unwrap().is_empty());
        assert!(!AgentInstanceRepository::is_deleted(&mut connection, "codex").unwrap());
        let profile =
            AgentInstanceRepository::create_managed(&mut connection, &SETUPS, "codex", "Codex").unwrap();
        assert!(!AgentInstanceRepository::retire_seed(&mut connection, &profile.id).unwrap());
        assert_eq!(
            AgentInstanceRepository::list(&mut connection, &SETUPS).unwrap(),
            [profile]
        );
    }

    #[test]
    fn a_deleted_seed_is_not_retired_again() {
        let mut connection = database();
        AgentInstanceRepository::delete(&mut connection, "codex").unwrap();
        assert!(!AgentInstanceRepository::retire_seed(&mut connection, "codex").unwrap());
        assert!(AgentInstanceRepository::is_deleted(&mut connection, "codex").unwrap());
    }
}
