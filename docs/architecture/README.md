---
kind: architecture
status: active
---

# Ottam Architecture

Ottam is a native macOS app backed by one bundled Rust `ottam-core`
app-server. The Swift app owns presentation and transient window state; Core
owns durable domain state and operations. One shared `AgentConnection`
multiplexes every open Workspace window onto the same Core process and
`OTTAM_HOME`.

This directory records only what code can't show: decisions, cross-module
invariants, external adapter behavior, ownership and current limits. Read the
code for how things work. Unfinished work and its status live in the
repository's GitHub issues.

## Runtime Shape

```text
Ottam.app
  SwiftUI/AppKit windows, navigation, interaction and rendering
  one Workspace per native window
  one shared app-level AgentConnection
             │
             │ async JSONL requests, responses and notifications
             ▼
ottam-core
  exclusive OTTAM_HOME/core.lock
  main Diesel pool and ottam.sqlite
  separate payload worker/connections and payloads.sqlite
  Workspace, Project, Conversation, Run and Terminal handlers
  Git, local files, PTYs and ACP adapter processes
  loopback MCP proxy and MCP server processes
```

The app launches Core as a child process and shares it across windows. Core
holds `core.lock` before opening or migrating either database. Durable
Conversation history survives a Core restart. Live agent prompts, PTYs,
Terminal identities and Terminal scrollback do not.

## System Boundaries

- [Backend Core](backend/core.md): domain services, canonical local paths, Git
  and process-lifetime resources.
- [ACP and agent runtimes](backend/acp.md): adapter discovery, authentication
  and harness sessions.
- [Background task attribution](backend/acp-attribution.md): which run owns
  each agent update, background task, and autonomous follow-up.
- [MCP](backend/mcp.md): the loopback proxy agents reach MCP servers through,
  and core's connections and sign-ins to those servers.
- [Persistence](backend/persistence.md): SQLite/Diesel schema, migrations,
  delivery state and deletion policy.
- [Protocol](backend/core.md#protocol): the typed Swift↔Rust boundary and
  generated artifacts.
- Shared Swift (`shared/Package.swift`): the generated protocol types, the
  typed client and pure logic. It has no dependencies, UI framework or child
  processes, so it builds for macOS and iOS. Running Core on this Mac belongs
  to `app/Sources/OttamLocalCore`.
- [macOS Native UI](app/macos-ui.md): the Swift app shell, window policy and
  transient UI state.
- [Chat](app/chat/README.md): Chat presentation, composer and attachments,
  with the [Markdown transcript renderer](app/chat/transcript/markdown-renderer.md).
- [Terminal](terminal/README.md): cross-layer. Core owns PTYs and replay;
  Ghostty/AppKit owns presentation.

## Principles

- The app/core boundary is typed, versioned, testable, and reusable by future
  clients.
- Durable authority stays behind the Core protocol. Swift does not own Git
  operations, canonical paths, databases, transcript files, or remote
  workspace lifecycle.
- Core decides attention, which conversations want the user and when to
  alert; clients report focus and present it ([Attention](app/macos-ui.md#attention)).
- A Workspace is a durable grouping, a Project is a stable logical identity,
  and a ProjectSource is one concrete checkout or future endpoint.
- There is exactly one local Core owner per `OTTAM_HOME`.
- SSH, cloud execution, structured artifacts and concurrent orchestration need
  reviewed product and architecture work first.

## Privacy Permissions

Ottam is the TCC responsible process for every shell, agent and tool it
spawns, so their privacy prompts name Ottam and use its usage strings. Under
hardened runtime, a protected service with no matching entitlement is refused
silently: there's no prompt and no Privacy & Security entry to enable. Release
builds entitle only the microphone (2026-11-12), because agents have no need
for the camera, contacts, calendars, location or photos, and a silent refusal
is safer than a prompt granted to an unfamiliar tool. Reminders has no
entitlement and is refused because `Info.plist` carries no reminders usage
string. Apple events and files in Desktop, Documents and Downloads need no
entitlement and still prompt.
There are no JIT or library-validation exceptions; add one only when a failing
case proves the need (`app/Signing/Ottam.entitlements`).

The computer-use driver ships in the bundle at a pinned version
(2026-11-30), so each driver bump is a tested app release and nothing
downloads at runtime. Only the `cua-driver` executable ships, at
`Contents/MacOS/cua-driver` beside `ottam-core`, thinned to the app's
architectures. A release re-signs it with Ottam's identity and keeps the
entitlements upstream signs it with (Apple events and screen capture), so the
hardened driver runs as upstream tests it. It is the one nested binary with
entitlements, and the fetch refuses a pin whose set differs
(`app/Signing/cua-driver.entitlements`).
GitHub labels every `cua-driver-rs-v*` release a pre-release; upstream treats a
plain SemVer tag as stable, so pins take the latest one
(`scripts/fetch-cua-driver.sh`).

The app, not Core, spawns the driver as `serve --embedded` while computer use
is on (2026-11-30): TCC charges grants through the launch chain, and upstream's
embedding contract supports only a GUI app as the daemon's direct parent. The
daemon reads a stdin pipe whose write end only the app holds, so it exits when
the app does, `kill -9` included. Its socket is `computer-use.sock` in the
home, or `<hash>-computer-use.sock` in the private `/tmp/ottam-<uid>`
directory `core.sock` falls back to when that path is too long. The driver's own update check and telemetry stay off
(`app/Sources/OttamApp/ComputerUse/ComputerUseDaemon.swift`).

Agents get a browser of their own (2026-12-29): the driver launches a separate
copy of an installed Chromium browser on one profile, `ottam`, kept under
`browser-profiles` in the home, and is never granted the user's signed-in
profile. So whatever an agent signs into stays in that profile and goes with
the home. The profile's location is a driver variable upstream doesn't
document, so the fetch refuses a pin that no longer reads it
(`app/Sources/OttamApp/ComputerUse/ComputerUseDaemonLaunch.swift`).

Core persists the computer-use switch and the agent-cursor toggle; the app
follows them, and holds Accessibility and Screen Recording itself (2026-12-01).
Only the app can check its own grants, while the switch must survive a
relaunch and reach any client. The app prompts only after the switch turns on
while it runs, and passes `--no-permissions-gate` so the driver never prompts.
macOS drops a grant request made while another's prompt is up, so the app asks
for Screen Recording only once Accessibility is granted (2026-12-03).
macOS posts no grant change, and it caches TCC answers per process. So the app
re-checks when it becomes active, and a changed grant restarts the daemon. The app's own Screen Recording check
stays at its first answer, so while a daemon runs, its `check_permissions`
reading is the one used. Agents see the `computer` route's tools only while
the switch is on ([MCP](backend/mcp.md#computer-use)). A
missing grant leaves the route up; calls fail and say why
(`app/Sources/OttamApp/ComputerUse/ComputerUseController.swift`).

## Current Limits

There is no persistent broker or multi-client daemon. A second process cannot
share the live home, Terminal processes do not survive Core restart, and remote
or cloud ProjectSources are not implemented.
