#!/usr/bin/env bash
# Tests for shared/, the Swift that builds for macOS and iOS. Runs the same
# suites on this Mac and then in an iOS Simulator.
#   --mac               only this Mac, as pull request CI does
#   --ios               only the simulator, as CI does on main
#   --filter <pattern>  as `swift test --filter`; this Mac only
#   --verbose           print every line of the Mac run
# OTTAM_IOS_SIMULATOR picks the simulator by name or UDID.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

mac=1
ios=1
args=()
while (( $# )); do
  case "$1" in
    --mac) ios=0 ;;
    --ios) mac=0 ;;
    --verbose) args+=("$1") ;;
    --filter)
      [[ $# -ge 2 ]] || { echo "test-shared.sh: --filter needs a pattern" >&2; exit 64; }
      args+=("$1" "$2")
      ios=0
      shift
      ;;
    *)
      echo "Usage: scripts/test-shared.sh [--mac | --ios] [--filter <pattern>] [--verbose]" >&2
      exit 64
      ;;
  esac
  shift
done
if (( ! mac && ! ios )); then
  echo "test-shared.sh: --ios runs every test; use --filter without it" >&2
  exit 64
fi

source scripts/lib/xcode-developer-dir.sh

if (( mac )); then
  source scripts/lib/swift-test.sh
  echo "== macOS"
  run_swift_tests test-shared shared .build/shared-tests ${args[@]+"${args[@]}"}
fi

if (( ios )); then
  build="$PWD/.build/shared-ios"
  results="$build/tests.xcresult"
  log="$build/test-shared-ios-last.log"
  simulator="$(python3 scripts/lib/ios_simulator.py)"
  echo "== iOS Simulator $simulator"
  mkdir -p "$build"
  rm -rf "$results"
  # A package has no project, so xcodebuild finds it by working directory.
  if ! (
    cd shared
    xcodebuild test \
      -scheme OttamShared-Package \
      -destination "platform=iOS Simulator,id=$simulator" \
      -derivedDataPath "$build" \
      -resultBundlePath "$results" \
      SWIFT_TREAT_WARNINGS_AS_ERRORS=YES
  ) > "$log" 2>&1; then
    tail -n 60 "$log" >&2
    echo "test-shared.sh: iOS tests failed; full log: ${log#"$PWD"/}" >&2
    exit 1
  fi
  # A run that finds no tests, or skips them all, also exits 0, so read the
  # count back.
  xcrun xcresulttool get test-results summary --path "$results" --compact |
    python3 -c '
import json, sys
summary = json.load(sys.stdin)
passed, total = summary["passedTests"], summary["totalTestCount"]
print(f"iOS: {passed} of {total} tests passed")
sys.exit(summary["result"] != "Passed" or not passed)
'
fi
