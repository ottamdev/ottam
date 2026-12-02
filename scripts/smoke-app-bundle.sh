#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CURRENT_EVIDENCE="$ROOT_DIR/.build/ui-tests/current"

usage() {
  cat <<'USAGE'
Usage: scripts/smoke-app-bundle.sh [--release]

Builds the development bundle, checks its layout and signature, and drives the
UI smoke run.

  --release  Instead build a --release bundle (.build/app-release) and a
             --profile control (.build/app-profile), check both layouts, and
             prove the release executables carry no test seams. No UI run:
             a release bundle has no UI-test hooks to drive.
USAGE
}

RELEASE=0
case "${1:-}" in
  "") ;;
  --release) RELEASE=1 ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 64 ;;
esac

check_bundle_layout() {
  local app_dir="$1"
  local contents_dir="$app_dir/Contents"
  local resources_dir="$contents_dir/Resources"
  test -x "$contents_dir/MacOS/Ottam"
  test -x "$contents_dir/MacOS/ottam-core"
  # The computer-use driver, thinned to the app's architectures and signed on
  # its own; nothing else from upstream's tarball ships.
  local driver="$contents_dir/MacOS/cua-driver"
  test -x "$driver"
  [ "$(lipo -archs "$driver" | tr ' ' '\n' | sort)" = \
    "$(lipo -archs "$contents_dir/MacOS/Ottam" | tr ' ' '\n' | sort)" ]
  codesign --verify --strict "$driver"
  local upstream_extras
  upstream_extras="$(find "$app_dir" \( -name 'libcua_driver_sdk.dylib' -o -name '*.node' \
    -o -name 'cua_driver_abi.h' -o -name 'cua-cursor-theme' \))"
  if [ -n "$upstream_extras" ]; then
    echo "$app_dir carries cua-driver files beyond the binary:" >&2
    echo "$upstream_extras" >&2
    return 1
  fi
  test -f "$contents_dir/Info.plist"
  test -f "$resources_dir/Ottam.icns"
  # CFBundleIconName resolves here; without it macOS redraws the .icns flat.
  test -f "$resources_dir/Assets.car"
  test -f "$resources_dir/THIRD_PARTY_NOTICES.md"
  cmp -s "$ROOT_DIR/LICENSE" "$resources_dir/LICENSE"
  /usr/libexec/PlistBuddy -c "Print :NSHumanReadableCopyright" "$contents_dir/Info.plist" >/dev/null
  # ATSApplicationFontsPath points here; without these the whole UI silently
  # falls back to the system font.
  test -f "$resources_dir/Fonts/HackNerdFontMono-Regular.ttf"
  test -f "$resources_dir/Fonts/HackNerdFontMono-Bold.ttf"
  test -f "$resources_dir/Fonts/HackNerdFontMono-Italic.ttf"
  test -f "$resources_dir/Fonts/HackNerdFontMono-BoldItalic.ttf"
  test -d "$resources_dir/ghostty"
  test -d "$resources_dir/ghostty/themes"
  test -f "$resources_dir/terminfo/78/xterm-ghostty"
  # Ghostty's shell-integration scripts are GPL and unused (shell-integration = none).
  test ! -e "$resources_dir/shell-integration"
  test ! -e "$resources_dir/ghostty/shell-integration"
  # Sparkle is linked by every bundle; a dereferenced copy breaks its seal.
  local sparkle="$contents_dir/Frameworks/Sparkle.framework"
  test -L "$sparkle/Versions/Current"
  test -L "$sparkle/Sparkle"
  test -x "$sparkle/Versions/B/Sparkle"
  test -x "$sparkle/Versions/B/Autoupdate"
  test -d "$sparkle/Versions/B/Updater.app"
  test -d "$sparkle/Versions/B/XPCServices/Installer.xpc"
  test -d "$sparkle/Versions/B/XPCServices/Downloader.xpc"
  local load_commands
  load_commands="$(otool -l "$contents_dir/MacOS/Ottam")"
  grep -q '@executable_path/../Frameworks' <<< "$load_commands"
  # Only release assembly gives a bundle a feed.
  if [ -n "$(plutil -extract SUFeedURL raw -o - "$contents_dir/Info.plist" 2>/dev/null)" ]; then
    echo "$app_dir carries an update feed; only release assembly adds one." >&2
    return 1
  fi
  # Only run-app.sh's isolated bundles bake a launch environment.
  if plutil -extract LSEnvironment xml1 -o - "$contents_dir/Info.plist" >/dev/null 2>&1; then
    echo "$app_dir carries LSEnvironment; only isolated dev bundles have one." >&2
    return 1
  fi

  codesign --verify --deep --strict --verbose=2 "$app_dir"
}

if [ "$RELEASE" = 1 ]; then
  "$ROOT_DIR/scripts/build-app.sh" --release --output-root "$ROOT_DIR/.build/app-release"
  "$ROOT_DIR/scripts/build-app.sh" --profile --output-root "$ROOT_DIR/.build/app-profile"
  check_bundle_layout "$ROOT_DIR/.build/app-release/Ottam.app"
  check_bundle_layout "$ROOT_DIR/.build/app-profile/Ottam.app"
  "$ROOT_DIR/scripts/check-release-seams.sh" "$ROOT_DIR/.build/app-release/Ottam.app"
  "$ROOT_DIR/scripts/check-release-seams.sh" --expect-present "$ROOT_DIR/.build/app-profile/Ottam.app"
  echo "Release smoke check passed for $ROOT_DIR/.build/app-release/Ottam.app"
  exit 0
fi

APP_DIR="$ROOT_DIR/.build/app/Ottam.app"

# shellcheck source=scripts/lib/ui-test-evidence.sh
source "$ROOT_DIR/scripts/lib/ui-test-evidence.sh"

# The bundle checks below run before ui-test.sh gets a chance to reset the
# evidence directory, so a failure here would otherwise leave the previous
# run's screenshots looking like this run's result.
on_smoke_exit() {
  local status="$?"
  [ "$status" -eq 0 ] ||
    mark_evidence_stale "scripts/smoke-app-bundle.sh exited with status $status"
  return "$status"
}
trap on_smoke_exit EXIT

"$ROOT_DIR/scripts/build-app.sh"
check_bundle_layout "$APP_DIR"

"$ROOT_DIR/scripts/ui-test.sh" smoke --source-app "$APP_DIR"

echo "Smoke check passed for $APP_DIR"
