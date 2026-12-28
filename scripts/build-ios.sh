#!/usr/bin/env bash
# Build the iPhone app for an iOS Simulator, at
# .build/ios/Build/Products/Debug-iphonesimulator/Ottam.app.
#   --run  then boot the simulator, install the app and launch it
# OTTAM_IOS_SIMULATOR picks the simulator by name or UDID.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

run=0
for argument in "$@"; do
  case "$argument" in
    --run) run=1 ;;
    *) echo "Usage: scripts/build-ios.sh [--run]" >&2; exit 64 ;;
  esac
done

source scripts/lib/xcode-developer-dir.sh
build="$PWD/.build/ios"
log="$build/build-ios-last.log"
simulator="$(python3 scripts/lib/ios_simulator.py)"

mkdir -p "$build"
if ! xcodebuild build \
  -project ios/Ottam.xcodeproj \
  -scheme Ottam \
  -destination "platform=iOS Simulator,id=$simulator" \
  -derivedDataPath "$build" \
  SWIFT_TREAT_WARNINGS_AS_ERRORS=YES \
  > "$log" 2>&1; then
  tail -n 60 "$log" >&2
  echo "build-ios.sh: build failed; full log: ${log#"$PWD"/}" >&2
  exit 1
fi
app="$build/Build/Products/Debug-iphonesimulator/Ottam.app"
echo "Built ${app#"$PWD"/}"

if (( run )); then
  xcrun simctl bootstatus "$simulator" -b > /dev/null
  # Xcode 27 replaced the Simulator app with DeviceHub.
  viewer="$DEVELOPER_DIR/../Applications/DeviceHub.app"
  [[ -d "$viewer" ]] || viewer="$DEVELOPER_DIR/Applications/Simulator.app"
  open "$viewer"
  xcrun simctl install "$simulator" "$app"
  xcrun simctl launch --terminate-running-process "$simulator" \
    "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")"
fi
