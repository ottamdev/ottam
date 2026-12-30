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

## Build variants

Cargo resolves features for the packages one command selects, and each
distinct set builds Core and its dependencies again. `test-rust-core.sh`
therefore resolves every test against the whole workspace: integration tests
with `--workspace --test`, and Core's library tests by selecting Core with
the crates that have no library, which add features but no tests. Fixture
binaries use `--workspace --bin … --examples`: there are no examples, but
asking for them turns on dev-dependency features as a test selection does.

The script takes its targets from `cargo metadata`, not from file paths.
Integration test names must be unique across crates, because
`--workspace --test` runs every match. The script refuses a duplicate, and a
target with tests that no selection runs. A package gets the fixture binaries
its sources name.

The full gate fails when the Core library selection gives a package features
it has nowhere in the workspace selection. That is all it proves: Cargo's
tree does not separate build-time copies of a package from linked ones, shows
no profiles, and the check does not cover commands run by hand.

`cargo test -p <package>` by hand resolves only that package's features. It
is correct, but the first run can build another copy of the package and some
dependencies, and later edits rebuild that copy too. For an integration test,
`./scripts/test-rust-core.sh --test <target>` reuses the gate's build. The
protocol tests in `check-protocol-alignment.sh` select one package the same
way. So does the Rust build benchmark: `--mixed` runs its own fixed commands,
so it does not measure the selections described here.

These differences must stay:

- The app's Core has no test features (`test-util`, `test-support`). The gate
  builds it too, for the Swift integration tests.
- The MCP fixture's extra `rmcp` and `axum` features reach only test builds,
  never the app's.
- Clippy produces check metadata, which a build cannot reuse.
- Release and profiling builds have their own profile dirs. Fixture and test
  features never go into them to improve reuse.

Build scripts and proc macros build without debuginfo in the dev and test
profiles. Cargo's default keeps it for a dependency the selected crates also
link, so Diesel's macros, and Diesel, built again for selections that differ
there. A panic in a build script still reports its own file and line, and a
backtrace still names the functions, but not the file and line of each frame.
Set `CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG=1` for one build to get them back.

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
