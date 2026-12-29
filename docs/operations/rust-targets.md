---
kind: operations
status: active
---

# Rust Target Retention

Each checkout builds into its own Cargo target, `backend/target` unless
`CARGO_TARGET_DIR` names another. Rust build entry points run
`scripts/prune-rust-target.sh` first, on the same target they give Cargo:
a caller that passes `--target-dir` (release builds) passes that dir to the
script too. It keeps the target under `OTTAM_RUST_TARGET_MAX_GB` (default
20, decimals allowed, 0 disables pruning).

Pruning assumes a target dir owned by the developer. It refuses unusual
filesystem layouts with a notice rather than defending against them.

## Rules

- Pruning never removes anything while a Cargo process may be using the
  target. It takes every Cargo lock file in each profile dir without
  waiting. If one is held, missing, or not a regular file, it skips with a
  notice. Cargo's lock-file names are internal and have changed between
  versions, so an unfamiliar layout means skip, never prune unlocked.
  `cargo clean` takes no build lock and breaks a build running in the same
  target, so pruning does not call it.
- It works only inside the profile dirs it found and locked, through
  descriptors opened before locking. A profile dir or any other entry that
  appears later, or that it did not lock, is left in place with a notice. A
  locked profile dir that holds another dir with Cargo lock files, such as a
  custom profile named like a target triple, is ambiguous and skipped.
- It never follows a symlink and never leaves the target's filesystem or,
  on Linux, its mount. Each dir it opens must still be the entry it listed,
  checked by device and inode. A symlinked, replaced, or separately mounted
  dir, the trash included, is skipped with a notice, so cleanup cannot reach
  another checkout's cache.
- On Linux it classifies the target's mount by ID in the mount table. It
  skips NFS, where Cargo takes no locks, and any filesystem it cannot
  classify.
- Every skip prints its reason, including when a held lock keeps the trash
  of an earlier prune. A pruning problem never fails the calling build; only
  a malformed cap does.
- Over the cap, incremental compilation data goes first, least recently
  compiled first, down to 75% of the cap. It is about half of a grown target,
  and removing it leaves every finished artifact, so builds that were up to
  date stay no-ops. Only the next edit of a workspace crate loses incremental
  reuse.
- If the target is still over the cap, pruning empties the locked profile
  dirs and the next build is cold. It moves only what Cargo keeps there:
  `deps`, `build`, `.fingerprint`, `incremental` and `examples`, each
  checked all the way down for a symlinked, replaced or mounted dir first,
  and the regular files at the top. Any other entry, such as a profile dir
  nested after the check, stays with a notice. The profile dirs and their
  lock files stay, so a waiting Cargo locks the same files.
- Removed entries are renamed into `.ottam-prune-trash` inside their own
  profile dir before deletion. An interrupted prune leaves only that dir,
  and the next locked run deletes it. A `.ottam-prune-trash` at the top of
  the target, left by an earlier version, does not count toward the cap and
  is removed only while every lock is held.
- Size counts files and dirs, and each hard-linked file once, as `du` does.
  rustc hard-links incremental work products into `deps/`.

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
