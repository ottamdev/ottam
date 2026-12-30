---
kind: architecture
status: active
---

# MCP Proxy and Managed Servers

Core is the MCP client to every configured MCP server, and an MCP server to
every agent session. Agents never connect to a configured server directly:
each session reaches all of them through one loopback proxy in core
(Streamable HTTP, per-session bearer token), so sign-in, secrets, process
ownership and failure state live in one place for every harness, profile and
agent. Ottam's own tools ([Delegation](#delegation)) are served from the same
proxy on its reserved `ottam` route, and the computer-use driver's on the
reserved `computer` route ([Computer Use](#computer-use)).

Code: the `ottam-mcp` library (`McpService` keeps config, runtime and proxy
paths in step; file pointers written `mcp/…` are its `src/`); types in
`ottam-protocol/src/mcp.rs`. Swift presents state and
actions only. A proxy that cannot listen costs sessions their MCP servers and
nothing else; at shutdown it stops after the agent bridge.

## Ownership

`ottam-mcp` owns tool transport and upstream connections (decided
2026-12-29): the proxy and its routes, grants, tokens and slot leases,
upstream slots, sign-in, secrets, import, and the `ottam` and `computer`
routes' schemas and wording. It reads and writes only the MCP server rows
and the workspace roots they need, through `ottam-storage`; Core opens the
database. Core hands it everything else at startup: the database, the secret
store, the Node toolchain, the notice sink, the `Orchestrator` and the
computer-use gate. It never depends on Core, ACP or Diesel, and Core never
names rmcp (`scripts/check-architecture-rules.sh` guards the manifests).

- `McpCaller` is the crate's own view of who is calling. Core can read its
  agent and session but not build one; only a live token does. The `ottam`
  route turns it into the contract's `AgentCaller`, so no MCP type reaches
  orchestration.
- Core keeps what decides rather than carries: delegation, per-app consent
  and the control display (`server/computer_use/`), and the switch and
  daemon report behind the `computer` route.
- Errors cross as `McpError`, and Core maps each kind to the one clients
  match on (`backend/crates/ottam-core/src/core_error.rs`).

## Sessions, Entries and Tokens

Before `session/new` or `session/load`, the conversation runner asks for a
grant (`ConversationRunCoordinator::grant_mcp`): one token and one ACP
`McpServerHttp` entry per server on for the run's workspace. A run continuing
a held session keeps its token. The model probe and replay loads send no
entries. A server that cannot be leased is left out; it
never fails the run.

Agents connect and list tools when the session opens, not on first call.
Oh-My-Pi failed `session/new` on a connect error within 250 ms and OpenCode
blocked the session request up to 30 s, so core answers `initialize` itself
whatever state the upstream is in.

- **Entries** (`mcp/entries.rs`): servers off in the workspace are left out.
  For existing-setup Claude Code, Codex, OpenCode and Antigravity instances,
  so is any
  server that setup's own config already starts (matched by name after
  whitespace→`_`, codex-acp's rule, or by `url:`/`stdio:` signature). Ottam
  profiles and Oh-My-Pi read no MCP config under ACP and are never filtered.
- **Token format:** 256 random bits in base64url, which can never start with
  `!`; Oh-My-Pi runs such header values as shell commands.
- **Token scope and lifetime:** a token reaches only the paths its sessions
  were given; adding or removing a server applies to new sessions only, since
  ACP v1 cannot change a held session's servers. Computer use instead keeps
  its route in every session and changes its tool list
  ([Computer Use](#computer-use)). A token is
  bound to the session id and refused once the adapter restarts or drops the
  session, when the conversation is deleted, and at shutdown. Tokens are
  memory-only. A live token holds a lease on each slot its entries name.
- **OpenCode** keeps one MCP connection per server and directory with the
  latest session's headers, so its token is shared per adapter process and
  directory; calls name their session in `_meta["ai.opencode/sessionID"]`.
- **New headers on `session/load`:** Claude and Oh-My-Pi rebuild their MCP
  clients, OpenCode replaces the connection for every session in that
  directory, Codex applies them only on a cold resume. So core sends
  `session/close`, when advertised, before reloading a held session
  (`close_held_session`).

A request with no live token gets a bare 401 with no OAuth resource metadata,
so no agent starts a sign-in against core. `Host`/`Origin` checks accept only
loopback hosts and refuse any request with an `Origin`.

## Calls

Upstream failures reach the agent as MCP errors, never HTTP errors. A call to
a signed-out server tells the agent the user must sign in and sends the chat
`mcp.signInNeeded`. Cancelling a call cancels it upstream; the agent's own
`_meta` is not forwarded. Calls are attributed by token, then by `tools/call`
`_meta`; core reads only Claude's `claudecode/toolUseId` (`mcp/calls.rs`), so
Codex and OpenCode subagent calls are attributed to the parent session. The
`ottam` route instead refuses a shared-token call whose `_meta` names a
session not bound to the token, so an OpenCode subagent never acts as its
parent conversation (decided 2026-12-20: Ottam's tools act as a conversation).
Oh-My-Pi subagents get no MCP tools under ACP.

Adapter quirks the proxy absorbs: MCP `2026-07-28` clients (Claude Code) have
no `initialize`, so the proxy serves `subscriptions/listen` and adds
`resultType: "complete"` to tool lists and finished calls. OpenCode appends
`?codemode=false` and retries without it on 400/404; the proxy ignores query
strings. OpenCode and Oh-My-Pi send `DELETE` with old headers when replacing a
connection, so revoked-token 401s there are logged, not surfaced.

A server's `elicitation/create` has no link to a call: core routes it to the
chat with calls in flight on that slot and declines it when more than one
chat does. Core declares form elicitation and does not advertise sampling.
`list_changed` fans out to every session on the path, and core sends one on
every restart of a connection after its first start.

## Upstream Connections

Each server has slots (`mcp/runtime.rs`): one per workspace for a local
server, one shared for a remote server, so a stateful server shares state
across a workspace's chats. Connections use the `initialize` handshake, not
rmcp's `server/discover` probe, which can wait 10 s on a server that ignores
unknown methods.

- **Local:** own process group; the workspace's first root as cwd, its roots
  as MCP roots, the managed Node runtime's bin first on `PATH`. The last
  stderr line is kept in memory for the failed state and never logged.
- **Remote:** declares no roots and follows same-origin redirects only, so
  configured headers never reach another host.
- **Slots:** a slot with no lease stops when idle; a removed server, an
  archived workspace and quitting stop slots at once. Editing a server stops
  its connections but keeps the slots open sessions hold; a local/remote move
  drops them. A failed edit restores the secrets it wrote.

## Sign-in

`mcp.signIn` runs rmcp's `auth` client (`mcp/oauth.rs`); core and app both
refuse an authorization URL that is not https or loopback http. The callback
is a fixed port and path, `127.0.0.1:47391/oauth/callback`
(`OTTAM_MCP_REDIRECT_PORT`; tests use 0), so a hand-registered redirect URI
never changes; it is bound only while one sign-in waits, and a request without
that sign-in's `state` leaves it waiting. Signing in does not repeat the
failed call. A 401 that one refresh does not cure marks the server signed out
until a sign-in or an edit clears that; each clearing starts a new sign-in
epoch, and a 401 from a connection begun in an earlier epoch does not count.

## Config and Secrets

Server names are the proxy path (1–64 of `[A-Za-z0-9_-]`, unique; `ottam`
and `computer` are reserved in any case). Every
server is on for every workspace unless that workspace turned it off
(`workspace_mcp_disabled`). Config refuses headers the MCP client sets itself.
Secret env values and headers, and OAuth credentials, live in the login
Keychain under service `dev.ottam.Ottam.mcp` (`mcp/secrets.rs`); they never
come back out through the protocol, and tokens and codes are never logged.
Off macOS, and in test builds told `OTTAM_SECRET_STORE=memory`, a
process-local store forgets them at exit; release builds ignore the variable.

Import (`mcp/import.rs`) reads Claude Code, Codex or `.mcp.json` definitions
without saving; nothing is merged into an existing name. `${VAR}` references
and harness-specific fields are imported as written, never expanded or run.
Every header value, and env values named like credentials, are marked secret.
Core never reads a CLI's credentials, so imported OAuth servers arrive signed
out.

## Computer Use

Agents drive other Mac apps through cua-driver's MCP tools on the `computer`
route (`mcp/computer.rs`). The app owns the driver's daemon
([Architecture](../README.md)) and reports its socket; core never starts,
stops or probes the daemon, per upstream's embedding contract. Core runs
`cua-driver mcp --embedded --socket <socket>`, the bundled binary beside
`ottam-core`, as one process shared by every session and workspace, with no
roots and the driver's update check and telemetry off. It stops that process
when the socket changes or clears, and at shutdown.

Every session is given the route whenever cua-driver is beside core, switch
on or off (2026-12-04), so turning the switch on reaches chats already open
without reloading their sessions, which would end their background work. A
core with no driver beside it (`target/debug`, `inspect-core.sh --spawn`)
never has it. While the switch is off the route lists no tools. Each flip
sends `list_changed`, after the route has changed, and agents re-list:
Claude, OpenCode, Oh-My-Pi and Antigravity do so on their own, and Codex only
with its `mcp_tool_list_changed` feature, which core turns on through
`CODEX_CONFIG`.
The route declares `listChanged`, which Claude needs before it re-lists or
subscribes. While the switch is on, the driver's first full listing is kept,
so a daemon restart sends no notice and still lists the tools; calls in the
gap fail with an MCP error saying computer use is off. Unlike `ottam`, the path
takes only tokens whose session was given it. An existing setup that defines
its own `computer` server keeps it and is not given Ottam's. A server stored
under a reserved name before it was reserved is never served and reports
`failed` until renamed.

A call whose result shows the daemon lacks a macOS grant fails with that grant
named first, and sends the app `computerUse.grantFailure`; the app re-checks
its grants and restarts the daemon, since macOS caches TCC answers per process.
The driver can succeed without a grant, leaving the AX error in a
snapshot's `degraded_reason` (in `run_steps`, the closing observation's), so
core reads that field as well as a refusal's first text. It never reads other
text or a tree, which carry what is on screen. A failed capture alone doesn't
count: a window's state causes it too, and each match can restart the daemon.
A `run_steps` without an observation drops the reason, so after any other
failed call core asks the driver's `check_permissions` whether Accessibility is
off.

Core sends the agent MCP progress for as long as a call is open, because a
call can wait minutes for the user and Claude Code drops an HTTP call that
sends nothing for 60 s, or no progress for 5 minutes (`with_heartbeat`).

### Per-App Consent

Core asks before an agent controls an app, at the route and per target
app, whatever the harness's own permission mode
(`server/computer_use/gate.rs`).
- **Resolving.** A call is resolved from its arguments before it is relayed
  (`mcp/computer_use_target.rs`), against a tool-name allowlist.
  - A pid maps to the `.app` around its executable, and a helper app nested
    in another bundle counts as that bundle, so anything inside Ottam.app
    counts as Ottam. An app a bundle ships in an `Applications` folder
    (Xcode's Simulator) is an app of its own.
  - An id the driver minted (snapshot, window, capture, browser target) maps
    to the pid of the result that returned it. Core forgets these ids on
    every new driver connection, because snapshot ids restart with the
    daemon.
  - A browser tab command (`browser_cdp`) acts in the browser whose window
    `get_browser_state` or a launch bound, under that browser's consent
    (decided 2026-12-28): consent to control a browser already covered
    navigating and typing in it.
  - `browser_prepare` only launches Ottam's own browser profile. Without a
    pid it names the browser the driver would launch, the first installed
    of Chrome, Edge, Brave and Chromium, and is refused when core can't
    read that one; attaching to the user's own browser is refused before
    it asks.
  - A `run_steps` batch names every app its steps can reach, and its steps
    may only be the window actions core attributes, so a step can't run
    another tool under the batch's app.
  - A `launch_app` name maps to every installed app the driver's own
    matching could reach, and is refused when that's more than three apps.
    Actions take no app names: the driver acts only on a pid or an id it
    minted.
  - The desktop (desktop scope, full-screen capture, clipboard) is a target
    of its own.
- **Fail closed.** An unknown tool, a call naming nothing core can
  attribute, and the driver's admin tools are refused,
  never relayed unasked.
- **Order.** The installed Ottam and the app core runs in are never
  controlled, because an agent there could answer its own cards. Any other
  `run-app.sh` instance asks every turn and takes no stored rule, because it
  runs agents of its own (decided 2026-12-04). For other apps a stored rule
  (`computerUse.setAppRule`) comes next, then the default deny for Terminal,
  iTerm2, Ghostty and Warp, then an allow held for the current run. Rules
  are kept by lowercased bundle id, because macOS matches bundle ids in any
  case; storing or revoking one replaces every spelling. A call
  that waited on a card checks every target again before it runs, so a
  deny stored meanwhile refuses it and an app whose allow was removed is
  asked about.
- **Asking.** Only then is the ask a permission card. Neither "Always allow
  tool actions" nor a delegated child's auto-answer applies to it. The
  card's row names the outcome, and Stop withdraws it with the call.
- **Driver changes.** A call whose driver restarts while it is decided (a
  grant change restarts it) is decided again against the new one, because
  the new driver reuses snapshot ids. For the same reason, a result from a
  replaced driver teaches core no ids.

### Showing And Stopping Control

- The chat header names the apps a conversation's calls act on
  (`computerUse.controlChanged`, `server/computer_use/control.rs`). A call
  counts from its admission until it ends, so one waiting on a card, or with
  no target, never counts.
- A `run_steps` batch can run for a minute, and a cancelled call that acts
  on an app must stop whatever the driver does with MCP's cancel
  notification. So core ends the driver's MCP process, which closes its
  session with the daemon.
- Every chat shares that process, and ending it would end any call running
  beside the cancelled one, so core sends it one call at a time. Calls
  waiting their turn are decided again and reach the next process.

## Delegation

An agent delegates work to another agent through Ottam's own MCP tools on the
`ottam` route (`mcp/ottam.rs`, `conversation_runner/delegation.rs`,
`ottam-protocol/src/delegation.rs`); each child is a separate Ottam
conversation linked to its parent.

Delegation is decided by orchestration commands, not by a transport
(the `ottam-orchestration` contract, decided 2026-12-19 so an agent's tool
call and a user's action follow one set of rules; see
[Orchestration](core.md#orchestration)). The `ottam` route
validates the token, names the calling session, and words outcomes for the
agent; the JSONL handlers for Continue, Send to Parent, Stop and delete map
their requests the same way. Role, ownership, approval and turn checks belong
to the coordinator, and a caller's identity is only ever the validated
session, never an argument.

### Tools And Roles

Parent-only: `delegate`, `message_child`, `list_children`, `stop_child`,
`remove_child_worktree`. Children get `message_parent`. Both get the history
tools and
`get_conversation_info`. Delegation is one level deep; a call outside the
caller's role, or naming a child that is not the caller's, is refused and
changes nothing. Every tool returns at once and none waits on a
child, so no harness MCP timeout applies. Tool text says children are
unreachable through the agent's own agent tools (`NOT_PEERS`): Claude sessions
sharing a config home see one another through `ListAgents`/`SendMessage`, and
the switches that turn that off are too broad, so Ottam steers by text.

`delegate` takes a [named agent](#named-agents) or an engine/model/mode, never
both; neither means the caller's own agent and latest model. A model or mode
must name one of the agent's choices, by id or display name, or the call fails
and lists them. For an agent whose choices core has not seen, `delegate` probes
it first (`CHOICES_WAIT`, skipped within the probe backoff); if the agent still
lists none, the name is passed as given and a refusal fails the child instead.
A `delegate` or `message_child` made in a turn core tracks is decided at one
commit point, its last check before it writes anything: it is refused if that
turn has stopped or ended by then, and goes through otherwise, even if the turn
ends normally while it writes. A `delegate` with `worktree` checks again after
its checkout, which waits on git, and discards the checkout if the turn has
stopped or ended (decided 2026-12-24: a stopped turn leaves no worktree
behind). A call past that point when the user presses Stop can still start a
child; Stop's cascade waits for the call and cancels that child's run, so no
child keeps running after Stop. A normal turn end does
not wait (decided 2026-12-20:
turn end stays off the delegation lock). A call from work no run tracks, such
as a background task or a continuation whose follow-up run has not opened, is
not refused for that, because tool calls reach core apart from the ACP updates
that open runs (decided 2026-12-19). A child records the caller's turn as the
call arrived; a call no run tracks records none. A parent has at
most `MAX_WORKING_CHILDREN` working children. `message_child` runs an idle
child at once and a working child at its turn end. `stop_child` cancels the
child with stop cause `parentAgent` and wakes no one.

### Worktrees

Isolated work runs as a child conversation in a new Ottam worktree, never as a
live session moved between folders (2026-12-06): ACP has no method that
changes a session's folder, and reloading in a new one works cleanly on only
one of the five adapters. `delegate`'s `worktree` flag cuts the worktree with
the same `create_checkout` as a worktree chat, from where the parent's
checkout stands: its branch, or its commit on a detached HEAD. Without the
flag the child shares the parent's root, a worktree included. The flag's text
limits it to a user's request or files other running work edits, so small
tasks share (2026-12-13).

- Checkouts count against the server's worktree lane slots
  (`WorktreeHost`), and a full lane refuses rather than queues. A removal goes
  through the dispatcher (`WorktreeCommand`), which owns the terminals and
  cached roots `worktree.remove` closes.
- A child is linked to its parent in the transaction that creates it. If that
  fails, no child starts and the checkout is discarded.
- A child's report and `list_children` name its branch, folder, commits since
  the cut and uncommitted files, or say the state is unknown, so the parent
  can merge without guessing (2026-12-13).
- `remove_child_worktree` removes only what nothing would lose: the child is
  idle and alone in the worktree, nothing is uncommitted, and the parent's
  HEAD contains the branch tip and the worktree's HEAD. Anything else is the
  user's to delete (2026-12-13). The child stays, detached, and
  `message_child` to it says why it cannot run.
- Unlike a user's confirmed removal, a parent's never forces (2026-12-21): the
  agent's check is the only safeguard, and a file can be saved after it.
  The dispatcher checks the child is idle (user runs start there too) and
  reserves the worktree against runs, new conversations and other removals.
  The removal holds the parent's delegation lock only while the agent's
  check runs, and lets go before it waits on the dispatcher, where a delete
  takes that lock. Before it lets go it marks the worktree's folder, and
  only one removal holds that mark. The mark is the folder's, not the
  child's, since a conversation can come to share the folder after the
  checks (a kept child delegating without `worktree`). The mark goes with
  the removal to the dispatcher (`SoleRemoval::mark`) and clears only when
  the dispatcher refuses it, settles it after Git, or drops it unstarted,
  never because the calling agent stopped waiting. Until then, every
  start that runs off the dispatcher (`delegate`, `message_child`,
  deliveries, Continue, Send to Parent) is refused in a marked folder, and a
  removal is refused while such a start is under way there; the mark and the
  starts share one lock (`WorktreeGate`). An automatic delivery the mark
  refuses is recorded with it, and a mark that clears with the folder kept
  (refused or abandoned) delivers those conversations' waiting notes again,
  so a removal the dispatcher refuses strands no wake. A user's
  own start runs on the dispatcher, which refuses the removal of a working
  child instead.
  Under the worktree's HEAD lock, held until the folder is gone, the parent's
  HEAD must still contain the branch tip and the worktree's HEAD, so a
  commit made after the agent's check refuses the removal. The parent's HEAD
  then holds every commit, so no recovery ref is written. Plain
  `git worktree remove` then checks the folder again as it removes it, with
  untracked files shown whatever the user's config, and nothing falls
  back to deleting the folder. The source is archived only after Git
  succeeds, so a refusal changes nothing and leaves no forced removal owed.
- Known limits: Git deletes ignored files with the folder, and a write racing
  Git's own check can still be lost. Shutdown waits a bounded time for a
  removal in flight; one that outlasts it, or a crash between Git's removal
  and the archive, leaves the child on a missing folder only until the next
  launch archives it
  ([Worktree Sources](persistence.md#worktree-sources)). Reports and refusals say "removed" only for an archived source;
  a worktree detached because its project left the workspace is unavailable,
  not removed.
- Deleting with children releases each worktree with its last conversation,
  once; `ConversationDeleteResult.worktrees` lists every removal. The app
  sends the worktrees its alert named (`confirmedWorktreeSourceIDs`), and
  Core refuses, deleting nothing, a delete that would remove another, such as
  a child's delegated after the alert opened (2026-12-22).

### Push-Back And Notes

When a child run ends, or it calls `message_parent`, core adds a note to the
parent. A failed run's note carries its run error, and for a model the agent
does not offer, the agent's models, so the parent can retry. If the parent is idle and no other child works, core starts a run
from a hidden `noteDelivery` message with origin `user` (autonomous runs never
prompt). Otherwise notes batch until the parent's run ends, a user message
arrives (notes go before its text), or the user presses Continue
(`conversation.continueDelegation`). `message_parent` wakes an idle parent
even while other children work. After `MAX_WAKE_UPS` automatic follow-ups in
a row caused by one child since the user's last message, that child's notes
wait for the user and the chat says so; the cap is checked again at delivery,
so a note posted just before the count was reached waits too.

The delivery is a core-written `session/prompt` marked as from Ottam; the
agent sees a user turn that counts toward context and replays as user text.
User messages are never altered. A note counts delivered (`note_delivered_at`)
once a run carrying it has started. A run that carried notes, a follow-up or a
user's message, and is stopped or fails before its prompt reaches the agent
puts them back to wait for the user; a deferred report stays deferred, so Send
to Parent still sends it. Whether the prompt reached the agent is the
harness's delivery outcome: `Refused` or `Unsupported` puts the notes back,
`Delivered` or `Detached` keeps them delivered, and `Uncertain` puts them all
back held, a deferred report too, so no wake carries one again on its own
(Send to Parent, the user's own ask, lifts that hold on the reports it sends,
and a refused one leaves them deferred and held as they were);
the user may see one twice rather than lose it (decided 2026-12-22). A
delivery whose run does not start fails its input, so nothing can start it
later by id once its notes wait again. A retry
of a delivery resends its text, so it carries the notes that text holds
without writing them ahead of it again. It knows them by the note ids the
delivery message records (its `note_json`), never by matching text, since
a later note can read like part of an earlier one. After relaunch,
waiting notes wait for Continue or the user. A reply that is only
`::ottam-ack{}`
(`DELEGATION_ACK_DIRECTIVE`) shows nothing and the history tools omit it.

### Deferred Reports

A child run started by the user's own message, and autonomous runs after it,
post a `deferred` report: it wakes no one, counts no wake-up, is never held by
the cap, and rides on the parent's next run of any kind.
`ConversationSummary.deferredReportRunID` names the child turn that shows Send
to Parent; `conversation.sendToParent` un-defers it and resets the child's
wake count, and a working parent refuses with `conversationBusy`.

### Stopping, Approvals And Modes

Stop on a parent's turn cancels its children's running runs, and the
messages it queued for them wait for the user; a turn that simply ends stops
none. At quit, children's interrupted turns are not resumed and their notes
wait for the user. `ConversationDeleteParams.children` is `keep` (default;
children become top-level) or `delete`; a delete waits for a `delegate` in
flight, so that child is kept or deleted with the rest, and a command that
waited behind the delete reaches none of them.

At creation a child copies the parent's auto-approval; afterwards the setting
is the child's own, and core never changes a child's mode. A child created in
its agent's read-only mode copies no auto-approval. Per-agent modes live on
`AgentDefinition` (`ottam-agent/src/instances.rs`). Oh-My-Pi children start in
`default`, not `plan`, because its `plan` mode ends every turn with a question
or plan proposal. A parent that asks before acting may hand a child only one
of its agent's `asking_modes`, or its own current mode on the same agent.

### Named Agents

`named_agents` rows (`server/named_agents.rs`) hold name (unique ignoring
case), engine, model, mode, instructions and avatar seed; the mode defaults to
the agent's read-only mode. Instructions are prepended to the child's first
prompt, since ACP has no instructions field; compaction can summarize them
away. A child's title is `"<agent display name>: <task title>"`
(`conversations.delegated_task_title`); an agent's own session title never
replaces it. OpenCode runs MCP tools in code mode inside `execute`, so a
`delegate` card no call claims is matched to its child by prompt key.

### History Tools

`get_session_messages` (`server/chat/history.rs`) reads a child, the caller's
parent (a child's default) or the caller's own conversation (the default when
not delegated). `get_session_toolcall_output` pages input, file changes, then
output. `get_conversation_info` gives identity, lineage, per-turn token usage
and last reported context. Every wrapped prompt names its conversation
(`Ottam conversation: <id>`) so these default correctly; see [ACP › Engine
Switch Handoff](acp.md#engine-switch-handoff).

## Current Limits

- Only tools are served; resources and prompts are not relayed.
- Codex drops any MCP call after 5 minutes and Antigravity after 3, progress or
  not. A consent card still up then is withdrawn with its call.
- `signedIn` means core holds tokens; `status` turns `signedOut` only once the
  server refuses them, so the two can disagree until the next call.
- A shared OpenCode token whose sessions span workspaces reaches the servers
  of the workspace it was last minted for.
- Two cores on one Mac share port 47391, so only one can wait for a sign-in.
