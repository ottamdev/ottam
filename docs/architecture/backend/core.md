---
kind: architecture
status: active
---

# Backend Core

The bundled Rust `ottam-core` process is Ottam's local coordinator and the
authority for durable state. The Swift app launches one Core child and talks
to it through `AgentConnection`.

## Ownership

Core owns Workspace, Project, ProjectSource, Conversation, Run and RunInput
services; canonical path validation and ProjectSource identity; both SQLite
databases and their migrations ([Persistence](persistence.md)); Git status,
diffs, branches and worktrees; process-lifetime PTY Terminals
([Terminal](../terminal/README.md)); ACP adapters ([ACP](acp.md)); the MCP
proxy and server sign-ins ([MCP](mcp.md)); conversation attention
([Attention](../app/macos-ui.md#attention)); and the ordered event stream.

The Swift app may seed an initial path for development or automation, but
Core resolves it through `project.openPath` and owns the resulting identity
and Workspace membership. IDs (`WorkspaceID`, `ProjectID`,
`ProjectSourceID`) are never derived from a path; a ProjectSource is one
concrete checkout of a Project.

Exactly one Core holds `${OTTAM_HOME}/core.lock` before using that home.
User Git checkouts contain no Ottam database. Terminals have no database rows
or transcript files.

A `run-app.sh` isolated bundle (`dev.ottam.Ottam.dev.<id>`) carries its
home, log directory and `TMPDIR` in `Info.plist` `LSEnvironment` (decided
2026-12-02), because macOS relaunches it without the script's environment,
as Screen Recording's Quit & Reopen does. Started without `OTTAM_HOME`, it
quits rather than fall back to `~/.ottam`
(`OttamPaths.isolatedHomeIsMissing`). Release and canonical bundles carry no
`LSEnvironment`.

While Core runs, `core.sock` beside the home accepts attached JSONL clients
(`ottam-inspect`) with the primary's dispatcher; it is 0600 and
unauthenticated, the sqlite file's trust domain. `OTTAM_ATTACH=off` disables
it (`server/attach.rs`). An attached client may hold attention focus like the
primary; its focus ends when it disconnects.

Core does not own the computer-use daemon. The app spawns it and reports its
socket, driver version and Ottam's grants with `computerUse.daemonChanged`.
Core keeps only the last report its primary connection, normally the app,
sent, and refuses reports from attached clients. Core owns the persisted
switch (`computerUse.set`, any client). It serves the MCP proxy's `computer`
route through the reported socket only while the switch is on
([MCP › Computer Use](mcp.md#computer-use)), so an app-less Core never offers
it (`server/computer_use.rs`).

## Release Contents

A release build cannot be told by its environment to run or download code it
did not ship. Test seams in Core (test agents, the adapter-install and Node
download overrides, the in-memory secret store, ACP wire logging) are
`cfg(test_seams)`: on in every debug build, and in optimized builds only with
the `test-seams` feature that `build-app.sh --profile` passes
(`backend/crates/ottam-core/build.rs`), which carries over to the seams of the
agent runtime, the ACP adapter and MCP (each crate's `build.rs`). The
runtime's in-memory harness, the adapter's recording decoder and MCP's test
callers are behind `test-support`, which only dev-dependencies enable. UI-test
hooks and the core-path override in the app are `#if DEBUG`, and a release
app launches only the core in its own bundle. `scripts/check-release-seams.sh` proves the absence on a
built bundle. `OTTAM_NODE` and `OTTAM_ATTACH` are user settings and stay.

## Git

Git, branch, checkout and diff primitives live in the `ottam-git` library
(decided 2026-12-25), so they build and test without compiling Core. Core
keeps worktree ownership and lifecycle: which branches are its own, where a
removal keeps unbranched commits, when a worktree is made or removed, and
the removal marks delegation holds. Core runs every call off the dispatcher
and translates `GitError` into the error kinds clients match on
(`backend/crates/ottam-core/src/core_error.rs`).

## Terminals

PTY sessions, input, the live delivery queue, scrollback and replay live in
the `ottam-terminal` library; ownership, delivery and retention rules are in
`docs/architecture/terminal/README.md`.

## Agent Runtime

The harness-neutral agent runtime lives in the `ottam-agent` library
(decided 2026-12-28), so the registry, installs, sign-in and model catalog
build and test without ACP, storage or Core. It depends on no Ottam crate
but `ottam-protocol` (`scripts/check-architecture-rules.sh` guards the
manifest). Core injects what names a provider or a store: the
`AdapterFactory` that builds harnesses (`agent/providers.rs`),
the resolved Ottam home, the terminal a sign-in runs in, and which feature
names the model catalog persists in its older field. Core converts storage
records (`server/agents/instance_records.rs`) and wire responses. The runtime
also holds what adapters and Core share: the counts of unhandled agent
traffic (`diagnostics.rs`), one set per process, and the form parser
(`elicitation.rs`), which Core's MCP client uses too.

## ACP Adapter

The ACP harness adapter lives in the `ottam-acp` library (decided
2026-12-29), so its protocol tests build without storage, MCP or Core. It
depends on `ottam-agent` and `ottam-protocol` alone among Ottam crates, and
Core does not use the ACP SDK (`scripts/check-architecture-rules.sh` guards
both). Core's factory constructs the adapter; beyond that Core reads only what
ACP payloads mean (`ottam-acp/src/metadata.rs`) and the capability matrix.

Stopping work outside a turn crosses crates, so its deadlines are ordered:
the contract's budget (`OUT_OF_TURN_STOP_BUDGET`, `ottam-agent/src/harness.rs`)
is shorter than the runner's wait, which is shorter than its cancel grace.
Core asserts this of its production limits (`Limits`,
`server/agents/ports.rs`) whenever it compiles. Tests shorten each crate's own
value, never the contract's.

## Orchestration

The `ottam-orchestrator` library holds the delegation contract alone
(decided 2026-12-29): the commands, their typed outcomes and refusals, and
the `Orchestrator` trait an agent's calls reach, so an entry point can call
orchestration without depending on Core or converting between twin types.
Core's coordinator implements it
(`server/agents/conversation_runner/delegation.rs`). It never depends on
Core, storage, ACP or MCP (`scripts/check-architecture-rules.sh` guards the
manifest).

The coordinator names no storage, transcript, Git, MCP, ACP or JSONL type
(decided 2027-01-01), so it can run, and be tested, without them. What it
needs from the rest of Core is an interface in `server/agents/ports.rs`, which
`server/agents/host.rs` implements; `scripts/check-architecture-rules.sh`
guards the coordinator's files. Each storage method is one whole durable step:
the coordinator decides when it happens, and the implementation keeps it
atomic with the live transcript. Recording stays on Core's side, behind
`RunRecorder`.

An `AgentCaller` is the authority to act as a conversation. Only an entry
point that has just validated the session builds one, never from a call's
arguments. What only the user may do, such as Continue or going past the
wake-up limit, is not on the trait.

## Managed MCP Servers

The MCP proxy, upstream connections, sign-in and Ottam's own tool routes live
in the `ottam-mcp` library; its ownership and dependency rules are in
[MCP › Ownership](mcp.md#ownership).

## Review Diffs

`git.diffSnapshot` compares one target (2026-12-01): `workingTree` against
`HEAD`; `base`, three-dot from the merge base of a ref and `HEAD` to the
working tree plus untracked files, so a base that moves ahead adds no noise;
or one `commit` against its first parent. Which target Review shows is the
app's, per conversation; Core keeps none. A ref from a client is accepted
only as an exact `refs/heads/…` or `refs/remotes/…` ref and a commit only as
hex digits, so neither reaches git as revision syntax or an option
(`backend/crates/ottam-git/src/git.rs`).

## Request Handling

- Every handler decodes params through `request_params::decode_params`: a
  bad payload answers `-32602` with the request id. Dispatch is an explicit
  match, not a registry.
- Deferred work runs on non-queuing bounded lanes (`DeferredLane`,
  `server/deferred.rs`). A full lane rejects at once; nothing queues. The
  agent cancellation lane is separate from the agent regular lane so request
  saturation cannot starve cancellation. Conversation workers hold their
  regular permit until they exit.

## Protocol

The Swift–Core boundary is JSONL over stdio: JSON-RPC-style request,
response, error and notification envelopes, concurrent in-flight requests,
`initialize` capability negotiation, and ordered server events.

- `backend/crates/ottam-protocol` is the source of truth. It generates golden
  fixtures and `shared/Sources/OttamBackendClient/ProtocolTypes.generated.swift`;
  neither is hand-edited. No JSON Schema file is committed: the Swift
  generator reads the schema in memory (decided 2026-11-10; nothing else read
  the 958 KB file). Cross-language tests decode Rust fixtures in Swift and Swift
  fixtures in Rust. A protocol change regenerates them before
  `scripts/check-protocol-alignment.sh` runs.
- Both sides must agree on the frame limit: Core reads lines of at most
  1 MiB (`MAX_JSONL_MESSAGE_BYTES`, `server/transport.rs`); a longer line
  gets `-32001` with a null id and Core keeps serving. The Swift transport
  accepts 16 MiB, so senders of large payloads (terminal pastes) must stay
  under Core's limit themselves.
- Bytes stay in the protocol: bounded stream chunks carry PTY, command and
  log output; large evidence is fetched out of band. There is no second
  binary framing protocol.
- On a handled fatal error Core emits and flushes `core.exitError`
  (`kind`, `message`, optional `details`) before exiting non-zero. It may
  arrive before `initialize`; the Swift transport retains it through stdout
  EOF so pending requests and recovery UI see the typed error. Crashes and
  signals supply none; the UI then falls back to captured core logs.
- The removed POC structured-object methods (`conversation.promoteArtifact`,
  `conversation.captureDecision`, `spec.*`, `task.*`, `taskGraph.get`,
  `memory.*`, `decision.*`) have no aliases: `initialize` does not advertise
  them and calls return `-32601`. Reviving one is a product decision plus
  append-only migrations, not a compatibility shim.

## Shutdown

Stdin EOF, SIGTERM and a closed stdout pipe all take the same graceful path
and exit 0: cancel adapter and runtime installs (killing npm's process
group), stop agents, MCP and deferred work, drain transcript checkpoints
under a bounded timeout (`TRANSCRIPT_DRAIN_TIMEOUT`), close terminals, unlink
`core.sock`. Adapter shutdown is not capped: it waits for an in-flight auth
refresh to release its lock. The app's escalation order is stdin close, then
SIGTERM, then SIGKILL.
