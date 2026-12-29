---
kind: operations
status: active
---

# Rust Target Retention

Each checkout builds into its own Cargo target, `backend/target` unless
`CARGO_TARGET_DIR` names another. Rust build entry points run
`scripts/prune-rust-target.sh` first. It keeps the target under
`OTTAM_RUST_TARGET_MAX_GB` (default 20, decimals allowed, 0 disables
pruning).

## Rules

- Pruning never removes anything while a Cargo process may be using the
  target. It takes every Cargo lock file in each profile dir without
  waiting. If one is held, or the expected lock files are missing, it skips
  with a notice. Cargo's lock-file names are internal and have changed
  between versions, so an unfamiliar layout means skip, never prune unlocked.
  `cargo clean` takes no build lock and breaks a build running in the same
  target, so pruning does not call it.
- Over the cap, incremental compilation data goes first, least recently
  compiled first, down to 75% of the cap. It is about half of a grown target,
  and removing it leaves every finished artifact, so builds that were up to
  date stay no-ops. Only the next edit of a workspace crate loses incremental
  reuse.
- If the target is still over the cap, pruning cleans it fully and the next
  build is cold. The lock files stay, so a waiting Cargo locks the same files.
- Removed entries are renamed into the target's `.ottam-prune-trash` before
  deletion. An interrupted prune leaves only that dir, and the next locked
  run deletes it.
- Size counts each hard-linked file once, as `du` does. rustc hard-links
  incremental work products into `deps/`.

## Decisions

- 2026-12-28: evict only incremental data before a full clean, not whole
  units by access time. Units add little after incremental data is gone, and
  access times vary with mount options and backup or indexing tools.
- 2026-12-28: no shared target across checkouts. Workspace crates get the
  same artifact names in every checkout, so checkouts would overwrite each
  other's builds.
- 2026-12-28: no shared Cargo build dir for dependencies. Cargo locks the
  whole build dir, so one checkout's build waits for the other's.
- 2026-12-28: no sccache or other compiler wrapper. Third-party dependencies
  are a small part of a target, workspace crates built incrementally are
  never cached, and a wrapper invalidates the Rust build benchmarks.
