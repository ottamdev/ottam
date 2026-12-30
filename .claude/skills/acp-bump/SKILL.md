---
name: acp-bump
description: Upgrade the ACP Rust SDK or an adapter pin (Codex, Claude, OpenCode, Oh-My-Pi, Antigravity), with re-recorded fixtures, re-verified version claims, Node floors, and catalog-probe leftovers. Use when the user asks to bump, upgrade, or check for newer ACP SDK or adapter versions.
user-invocable: true
---

# ACP bump

## Shape of the work

- Ship the SDK by itself, then the adapters, one commit per agent. That way
  an adapter's wire changes are reviewed apart from the SDK's API changes.
- Track it under one parent issue (`track` skill).
- Recording uses real turns on the user's signed-in accounts. Say which
  agents you will record before you start.
- Read every changelog between the pin and the target. Adapters break
  behavior in patch releases.

## SDK

- The SDK is pinned in `backend/crates/ottam-acp/Cargo.toml`, the only crate
  that uses it. Follow the SDK's own migration notes, then let the compiler
  find the rest. Check that every unstable feature the crate enables still
  exists, and that `AcpFeature::sdk_status` still mirrors them.
- Re-read whatever core builds by hand around the SDK (process spawning and
  teardown, unhandled traffic, client capabilities). A new SDK may now own
  that code, or may have changed what it does.
- The recorded fixtures (`backend/crates/ottam-acp/fixtures/`) must replay
  unchanged: `cargo test -p ottam-acp` from `backend/`, then Core's transcript
  tests. Refresh the third-party notices.
- Run a real chat, quit, and check that no adapter process outlives the app.

## Each adapter

- **Pin and digests.** Pins live in
  `backend/crates/ottam-agent/src/registry.rs`. For binary pins, check
  digests against a fresh download.
- **Node floor.** Look at the adapter's dependencies too. An adapter that
  declares no engine floor can still need a newer Node through one of them.
- **Fixture.** Re-record it with the repository's recorder, comparing
  against the old fixture: the gap report appears only then. Name any coverage
  gap it reports in the pull request. A leak-check refusal is often a path
  split across streamed chunks: re-run.
- **Version-stamped claims.** Search code and docs for the old version
  string. Re-check each claim against the new release, then restamp or
  rewrite it. Never restamp a claim you didn't verify. For a binary pin,
  `strings` on the binary is often enough.
- **Probe leftovers.** Snapshot the agents' homes, run a fresh catalog
  probe, and diff. Scratch cores turn probes off by default; turn them on, or
  the diff passes without testing anything. Record any leftover next to the
  probe's cleanup, or clean it up.
- **Behavior.** In a real app instance, run the parent issue's verification
  steps for that agent. Exercise whatever the changelog flagged.

If an adapter breaks something Ottam relies on, keep its old pin, file a
Bug, and record the decision on the parent issue.

## Before the pull request

Run the core and docs gates, then `/code-review` the branch. The review is
what catches stale stamps and claims nobody re-checked.
