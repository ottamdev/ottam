#!/usr/bin/env bash
# Swift unit tests for the Mac app's package (swift-testing), on the Xcode
# toolchain that lib/xcode-developer-dir.sh selects. shared/ has its own:
# test-shared.sh.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

source scripts/lib/xcode-developer-dir.sh
source scripts/lib/swift-test.sh

run_swift_tests test-app app .build/swift-tests "$@"
