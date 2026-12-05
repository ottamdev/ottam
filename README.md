<p align="center">
  <img alt="Ottam logo" src="assets/brand/mark.svg" width="128">
</p>

<h1 align="center">Ottam</h1>

Ottam is a native macOS app for running coding agents. It brings Claude Code,
Codex, OpenCode, oh-my-pi and Antigravity into one local workspace: talk to
any of them, review what they change, and hand work between them. Ottam aims to
take as little of your time as it can, and give back as much as possible.

Everything runs on your Mac. Agents run through their ACP adapters, signed in
with your own accounts; there is no Ottam account. A Rust core owns state,
Git, terminals and agent processes, and the SwiftUI/AppKit app talks to it
over a local JSONL protocol.

Ottam is an early prototype. Install the latest release from
[ottam.dev](https://ottam.dev):

```bash
curl -fsSL https://ottam.dev/install.sh | sh
```

Or download the disk image from
[GitHub Releases](https://github.com/ottamdev/ottam/releases/latest). Ottam
updates itself from there. To work on Ottam, build it from source below.

## Features

- **Agent chat.** Conversations with Claude Code, Codex, OpenCode, oh-my-pi and
  Antigravity that persist across restarts. Each chat keeps its own agent,
  model and effort. Send a follow-up while an agent is working, switch agents
  mid-conversation, pick modes, commands and skills with `/`, and open
  transcript images in Quick Look.
- **Git worktrees.** Start a conversation in its own git worktree, branched
  from a base branch you pick, so parallel chats on the same project do not
  step on each other.
- **Permissions and questions in place.** Tool approvals and agent questions
  appear above the composer, with a per-conversation approval setting.
- **Plan review.** An agent's proposed plan opens in a Plan tab where you
  approve it or send it back.
- **Quote reply.** Select text in the transcript to quote it, with a comment,
  in your next message.
- **Tools pane.** Review diffs, open files and run terminals (Ghostty) beside
  the conversation. In Review, switch between uncommitted changes, changes
  since a base branch or a single commit, comment on lines to send with your
  next message, select and copy across lines, and search a file with ⌘F.
- **Computer use.** Optionally let agents see and use other Mac apps in the
  background (off until enabled in Settings › Computer Use). Ottam asks before
  an agent controls an app, lets you allow it for one turn or always and revoke
  access in Settings, and shows a toolbar icon while an app is under agent
  control so you can stop it.
- **Notifications and attention.** Native notifications, sidebar marks and a
  Dock badge when an agent finishes or needs your input, with per-kind
  notification toggles in Settings.
- **Delegation.** Agents can hand a task to another installed agent. Each
  delegated child is its own conversation, nested under its parent, and its
  report comes back to the parent when it finishes. An agent's own subagents
  appear inline in the parent transcript and open in a Subagent tab.
- **MCP servers.** Add MCP servers once in Settings and every agent gets them,
  including servers that need you to sign in.
- **Usage.** Context-window and plan-usage gauges for the current agent.
- **Agent setup.** First-launch onboarding and Settings › Agents let you use an
  existing CLI setup or install each adapter at a pinned version, along with a
  managed Node runtime when needed.

## Setup

### Requirements

- macOS 26 on Apple silicon (`arm64` only).
- Xcode with its Swift 6.2+ toolchain selected
  (`sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`). The
  Command Line Tools alone are not enough: SwiftUI's macro plugins ship only
  inside Xcode.
- Rust and Cargo (`rust-toolchain.toml` pins the channel).
- For agents: nothing up front. An existing Node works too (Claude needs 22+,
  Codex 20+; OpenCode, oh-my-pi and Antigravity need none); `OTTAM_NODE` points
  at a specific `node`.
- For the test gates: the pinned diesel CLI. When it is missing,
  `./scripts/diesel-cli.sh` prints the install command; run that from the
  repository root.
- ripgrep (`brew install ripgrep`): several scripts and the agent workflows
  in `AGENTS.md` call `rg`.

### Build and run

```bash
./scripts/run-app.sh
```

This fetches GhosttyKit and the computer-use driver when missing, builds the
Rust core and the app, and launches an **Ottam Dev** instance named for the
worktree, so several checkouts can run side by side. To open a specific
repository:

```bash
./scripts/run-app.sh /path/to/repo
```

`./scripts/build-app.sh` builds the bundle at `.build/app/Ottam.app`. For
Xcode, run `./scripts/fetch-ghosttykit.sh` first (Xcode loads the package
before any build step can fetch it), then open `app/Package.swift` and run
`OttamApp`; the shared scheme's pre-action builds the Rust core.

### First launch

First-launch onboarding walks through choosing agents, installing them and
signing in. You can also manage agents anytime in Settings › Agents, using
either an existing CLI setup or an isolated Ottam home under `~/.ottam`.

To start over, quit Ottam and run `./scripts/reset-app-data.sh --dry-run`,
then without `--dry-run`. It deletes `~/.ottam` after confirmation;
`--db-only` resets only the databases and keeps a backup under
`~/.ottam/backups/`.

## Contributing

[AGENTS.md](AGENTS.md) is the working guide for humans and coding agents alike:
conventions, which checks to run for which change, logs, and UI verification.
Install the commit hooks once with `./scripts/install-git-hooks.sh`. Docs start
at [docs/README.md](docs/README.md).

## License

Ottam is licensed under the [Apache License 2.0](LICENSE). Third-party
components keep their own licenses; see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
