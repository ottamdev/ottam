#!/usr/bin/env bash
set -euo pipefail

# Proves a bundle's executables carry none of the test seams, UI-test hooks, or
# development overrides that let the environment choose what a release build
# runs or downloads. Each sentinel is a string literal the gated code reads;
# its absence from `strings` means that code was compiled out.
#
# Every sentinel is longer than 15 bytes: Swift stores shorter literals inline
# in the instruction stream, where `strings` cannot see them, so a short one
# would pass whether or not its code shipped.
#
# --expect-present is the negative control: a debug or profile bundle must
# contain every sentinel, or the list has gone stale and the check proves
# nothing.

usage() {
  echo "Usage: scripts/check-release-seams.sh [--expect-present] <path/to/App.app>" >&2
}

EXPECT_PRESENT=0
if [ "${1:-}" = "--expect-present" ]; then
  EXPECT_PRESENT=1
  shift
fi
if [ "$#" -ne 1 ] || [ ! -d "$1/Contents/MacOS" ]; then
  usage
  exit 64
fi
MACOS_DIR="$1/Contents/MacOS"

SENTINELS=(
  # ottam-core, ottam-agent, ottam-acp and ottam-mcp (`cfg(test_seams)`, see
  # each build.rs)
  OTTAM_TEST_NATIVE_STEER_ENGINE
  OTTAM_TEST_BINARY_AGENT_URL
  OTTAM_ADAPTER_INSTALLS
  OTTAM_NODE_DIST_BASE
  OTTAM_SECRET_STORE
  OTTAM_ACP_WIRE_LOG
  # the app (`#if DEBUG`)
  OTTAM_UI_TEST_PREFERRED_ENGINE
  OTTAM_UI_TEST_READINESS_DELAY_MS
  OTTAM_SCREENSHOT_EXTERNAL_DIR
  OTTAM_DEV_OPEN_WORKSPACE
  .build/ottam-core/ottam-core
)

# Dev and test bundles rename the main executable, so its name comes from the
# bundle.
main_executable="$(plutil -extract CFBundleExecutable raw -o - "$1/Contents/Info.plist" 2>/dev/null)" || {
  echo "check-release-seams: no CFBundleExecutable in $1/Contents/Info.plist" >&2
  exit 66
}
for required in "$main_executable" ottam-core; do
  if [ ! -f "$MACOS_DIR/$required" ] || [ ! -x "$MACOS_DIR/$required" ]; then
    echo "check-release-seams: no executable '$required' in $MACOS_DIR" >&2
    exit 66
  fi
done

executables=()
for candidate in "$MACOS_DIR"/*; do
  if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    executables+=("$candidate")
  fi
done

contents="$(mktemp)"
trap 'rm -f "$contents"' EXIT
for executable in "${executables[@]}"; do
  strings -a "$executable" >> "$contents"
done

failures=0
for sentinel in "${SENTINELS[@]}"; do
  if grep -qF -- "$sentinel" "$contents"; then
    if [ "$EXPECT_PRESENT" = 0 ]; then
      echo "check-release-seams: '$sentinel' is in a release executable" >&2
      failures=$((failures + 1))
    fi
  elif [ "$EXPECT_PRESENT" = 1 ]; then
    echo "check-release-seams: '$sentinel' is missing from the control bundle; the sentinel list is stale" >&2
    failures=$((failures + 1))
  fi
done

if [ "$failures" -ne 0 ]; then
  exit 1
fi
if [ "$EXPECT_PRESENT" = 1 ]; then
  echo "Seam sentinels present in control bundle $1"
else
  echo "No test seams in $1"
fi
