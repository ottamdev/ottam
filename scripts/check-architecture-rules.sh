#!/usr/bin/env bash
# Structural rules no test exercises. Uses grep only; Linux CI has no ripgrep.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

failures=0
CORE=backend/crates/ottam-core

# grep exits 2 on a missing path even when another path matched, so a renamed
# path fails the check instead of silently disabling it.
reject() {
  local label="$1" pattern="$2" matches status=0
  shift 2
  matches="$(grep -rnE "$pattern" "$@")" || status=$?
  case "$status" in
    0) printf 'Architecture rule: found %s:\n%s\n' "$label" "$matches" >&2; failures=1 ;;
    1) ;;
    *) echo "Architecture rule: cannot check $label (missing path?)" >&2; failures=1 ;;
  esac
}

require() {
  local label="$1" pattern="$2" status=0
  shift 2
  grep -rqE "$pattern" "$@" || status=$?
  case "$status" in
    0) ;;
    1) echo "Architecture rule: missing $label" >&2; failures=1 ;;
    *) echo "Architecture rule: cannot check $label (missing path?)" >&2; failures=1 ;;
  esac
}

# Diesel owns SQLite access.
reject "a raw rusqlite dependency" 'rusqlite' \
  backend/Cargo.toml backend/Cargo.lock backend/crates/*/Cargo.toml
# Payloads live in SQLite only; no spill files or file fallback.
reject "filesystem I/O in payload storage" \
  'std::fs|tokio::fs|fs::|File::|OpenOptions' \
  "$CORE/src/server/chat/payloads.rs" "$CORE/src/server/chat/payloads"
# Payload writes share the database's one writer.
require "the shared payload writer" 'database\.payload_worker\(\)' \
  "$CORE/src/server/chat/payloads/live_service.rs"
# Test agents are Rust binaries, not embedded scripts, and take their behavior
# from configuration, not from prompt text.
reject "an embedded Python test runtime" 'python3|import json|#!/usr/bin/env python' \
  "$CORE/tests/support" backend/crates/ottam-test-acp
reject "prompt-text-controlled test agent behavior" \
  'crash-after-sending|never-ack|hold this initial ACP turn' "$CORE/tests"
# Interrupted runs are recovered by the repository at startup, not by
# bootstrap SQL.
require "repository-owned startup recovery" 'RunRepository::recover_on_startup' \
  "$CORE/src/server/mod.rs"
reject "bootstrap-owned run recovery SQL" 'UPDATE[[:space:]]+conversation_runs' \
  backend/crates/ottam-storage/src/database.rs
# Precedes a crate's name in a manifest: its own key, or the `package` of a
# renamed dependency.
DEPENDENCY="(^[[:space:]]*[\"']?|package[\"']?[[:space:]]*=[[:space:]]*[\"'])"
# Storage owns persistence alone: it never depends on Core, the agent
# runtime, ACP, MCP, or the wire protocol.
reject "a storage dependency on Core, harnesses, or the protocol" \
  "$DEPENDENCY(ottam-|agent-client-protocol|rmcp)" backend/crates/ottam-storage/Cargo.toml
# Terminals reach a client only through `TerminalEvents`: the crate never
# depends on Core, storage, the agent runtime, ACP, or MCP.
reject "a terminal dependency on Core, storage, harnesses, ACP, or MCP" \
  "$DEPENDENCY(ottam-(core|storage|git|agent|test-)|agent-client-protocol|rmcp)" \
  backend/crates/ottam-terminal/Cargo.toml
# The agent runtime names no provider and no store: Core injects ACP and
# converts storage records.
reject "an agent runtime dependency on Core, storage, ACP, or MCP" \
  "$DEPENDENCY(ottam-(core|storage|acp)|agent-client-protocol|rmcp|diesel)" \
  backend/crates/ottam-agent/Cargo.toml
# The ACP adapter depends on the runtime's contract, never the reverse, and
# it alone uses the ACP SDK.
reject "an ACP adapter dependency on Core, storage, or MCP" \
  "$DEPENDENCY(ottam-(core|storage|git|terminal|mcp|test-)|rmcp|diesel)" \
  backend/crates/ottam-acp/Cargo.toml
reject "the ACP SDK in Core" 'agent[-_]client[-_]protocol' \
  "$CORE/Cargo.toml" "$CORE/src" "$CORE/tests"
# The orchestration contract names what is asked, never who carries or stores
# it: Core implements it, and entry points such as MCP call it.
reject "an orchestrator dependency on Core, storage, ACP, or MCP" \
  "$DEPENDENCY(ottam-(core|storage|acp|mcp)|agent-client-protocol|rmcp|diesel)" \
  backend/crates/ottam-orchestrator/Cargo.toml
# The run coordinator reaches the rest of Core only through the interfaces in
# `ports.rs`, which `host.rs` implements. Its fakes and their test keep to the
# same rule, so they show it runs without Core.
AGENTS="$CORE/src/server/agents"
COORDINATOR=(
  "$AGENTS/conversation_runner.rs" "$AGENTS/conversation_runner"
  "$AGENTS/attribution.rs" "$AGENTS/task_index.rs" "$AGENTS/events.rs"
  "$AGENTS/native_subagents.rs" "$AGENTS/permission.rs" "$AGENTS/ports.rs"
  "$AGENTS/fakes.rs" "$AGENTS/two_provider_tests.rs"
)
reject "storage, Git, MCP, ACP, terminal, or JSONL types in the run coordinator" \
  'ottam_(storage|git|mcp|acp|terminal)|diesel::|Protocol(Notification|Request|Response)' \
  "${COORDINATOR[@]}"
reject "a Core service named by the run coordinator" \
  'server::(chat|outbound|client_link|worktrees|attention|workspaces|responses|request_params)([^[:alnum:]_]|$)|super::(host|services|requests|conversation_recorder)([^[:alnum:]_]|$)' \
  "${COORDINATOR[@]}"
# MCP carries tool calls: Core hands it storage, the toolchain and the
# orchestrator, and it never reaches back into Core, a harness or SQL.
reject "an MCP dependency on Core, ACP, or Diesel" \
  "$DEPENDENCY(ottam-(core|acp)|agent-client-protocol|diesel)" \
  backend/crates/ottam-mcp/Cargo.toml
# Only ottam-mcp speaks MCP, and only its validated tokens name an agent
# caller.
reject "an MCP SDK dependency in Core" "${DEPENDENCY}rmcp" "$CORE/Cargo.toml"
reject "an agent caller built outside the MCP proxy" 'for_validated_session' \
  "$CORE/src" --include='*.rs' --exclude='tests.rs' --exclude='*_tests.rs' --exclude-dir='tests'
# One Core process serves every window; only the app runtime builds its client.
reject "Core client construction outside OttamAppRuntime" \
  'OttamCoreProcessClient[[:space:]]*\(' app/Sources/OttamApp \
  --exclude=OttamAppRuntime.swift
# shared/ compiles for iOS too, and pull request CI only builds it for macOS.
reject "a UI framework in shared Swift" \
  '^[[:space:]]*((@[[:alnum:]_]+(\([^)]*\))?|public|package|internal|private|fileprivate)[[:space:]]+)*import[[:space:]]+([a-z]+[[:space:]]+)?(AppKit|UIKit|SwiftUI|Cocoa)([^[:alnum:]_]|$)' \
  shared/Package.swift shared/Sources
reject "a child process or the Mac home folder in shared Swift" \
  '(^|[^[:alnum:]_.])(Foundation\.)?Process[[:space:]]*[(.]|homeDirectoryForCurrentUser' \
  shared/Package.swift shared/Sources
# Every Workspace root is addressed.
reject "an unaddressed Workspace root" 'WorkspaceRootView[[:space:]]*\([[:space:]]*\)' \
  app/Sources/OttamApp
# Split layout is per window (AppKit autosave), never global app storage.
reject "global Workspace split restoration" \
  '@AppStorage\([^)]*(workspace|chat\.(rail|browser))' app/Sources/OttamApp
# Empty Workspaces still register the agent permission handler.
WORKSPACE_MODEL=app/Sources/OttamApp/Workspace/ChatWorkspaceModel.swift
require "Chat permission registration" 'registerAgentPermissionHandler' "$WORKSPACE_MODEL"
if sed -n '/func installBackendHandlers(/,/^    }$/p' "$WORKSPACE_MODEL" |
  grep -q 'guard let projectID'; then
  echo "Architecture rule: installBackendHandlers skips empty Workspaces" >&2
  failures=1
fi

if [ "$failures" -ne 0 ]; then
  exit 1
fi
echo "Architecture rules passed"
