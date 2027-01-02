//! Core's agent providers over the harness-neutral runtime in `ottam-agent`:
//! the factory that chooses between the ACP adapter (`ottam-acp`) and the
//! in-process test engine.

#[cfg(test_seams)]
mod native_test;
mod providers;

#[cfg(test)]
pub(crate) use providers::{read_acp_extensions, registry_with_runtime_probe};
pub use providers::{unattended_registry, CoreAdapterFactory};
