//! One-time retirement of the managed profiles the baseline migration seeded.
//!
//! Instances exist only because the user chose them. Homes created before
//! that rule carry one seeded profile per harness; this removes the ones the
//! user never touched. A seed counts as touched if a run, session, or named
//! agent referenced it, a probe recorded it signed in, or its home exists on
//! disk. A seed can be signed in without ever running, and Claude keeps its
//! token in the Keychain, so the home directory is the backstop. Every touched
//! seed stays as an ordinary instance.
//!
//! It runs on every home, fresh ones included, before core reads its first
//! request, then records a marker so a seed kept once is never reconsidered.

use super::AgentRuntimeBridge;
use ottam_storage::repositories::{AgentInstanceRepository, CoreSettingsRepository};
use ottam_storage::Database;

const SEEDS_RETIRED: &str = "agentInstances.seedsRetired";

pub(in crate::server) async fn retire_unused_seeds(
    database: &Database,
    bridge: &AgentRuntimeBridge,
) {
    if let Err(error) = retire(database, bridge).await {
        // Unmarked, so the next launch tries again.
        tracing::warn!(%error, "retiring unused seeded agent instances failed");
    }
}

async fn retire(
    database: &Database,
    bridge: &AgentRuntimeBridge,
) -> Result<(), ottam_storage::StorageError> {
    let done = database
        .run("agent.seeds.marker", |connection| {
            CoreSettingsRepository::get_bool(connection, SEEDS_RETIRED)
        })
        .await?;
    if done == Some(true) {
        return Ok(());
    }
    let registry = bridge.registry();
    let catalog = bridge.model_catalog();
    let candidates = database
        .run(
            "agent.seeds.list",
            super::instance_records::unreferenced_seeds,
        )
        .await?;
    let mut undetermined = false;
    for seed in candidates {
        let id = seed.id;
        if catalog.recorded_signed_in(&id) {
            continue;
        }
        // A home that can't be checked counts as present; leave the marker
        // unset so the next launch looks again.
        match registry.agent_home(&id).map(|home| home.try_exists()) {
            Some(Ok(true)) => continue,
            Some(Err(error)) => {
                tracing::warn!(agent = %id.0, %error, "could not check a seeded agent home; keeping it");
                undetermined = true;
                continue;
            }
            Some(Ok(false)) | None => {}
        }
        let retired_id = id.0.clone();
        let retired = database
            .run("agent.seeds.retire", move |connection| {
                AgentInstanceRepository::retire_seed(connection, &retired_id)
            })
            .await?;
        if retired {
            registry.remove_instance(&id);
            catalog.forget_agent(&id);
            tracing::info!(agent = %id.0, "retired an unused seeded agent instance");
        }
    }
    if undetermined {
        return Ok(());
    }
    database
        .run("agent.seeds.marker", |connection| {
            CoreSettingsRepository::set_bool(connection, SEEDS_RETIRED, true)
        })
        .await
}
