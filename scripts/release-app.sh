#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/lib/release-version.sh
source "$ROOT_DIR/scripts/lib/release-version.sh"
# shellcheck source=scripts/lib/release-signing.sh
source "$ROOT_DIR/scripts/lib/release-signing.sh"
# shellcheck source=scripts/lib/release-feed.sh
source "$ROOT_DIR/scripts/lib/release-feed.sh"
# shellcheck source=scripts/lib/release-disk-image.sh
source "$ROOT_DIR/scripts/lib/release-disk-image.sh"

CARGO_MANIFEST="$ROOT_DIR/backend/Cargo.toml"
ENTITLEMENTS="$ROOT_DIR/app/Signing/Ottam.entitlements"
MODE=release
IDENTITY="${OTTAM_RELEASE_IDENTITY:-}"
NOTARY_PROFILE="${OTTAM_NOTARY_PROFILE:-ottam-notary}"
NOTARY_ARGS=(--keychain-profile "$NOTARY_PROFILE")
[ -z "${OTTAM_NOTARY_KEYCHAIN:-}" ] || NOTARY_ARGS+=(--keychain "$OTTAM_NOTARY_KEYCHAIN")
RELEASE_OUTPUT="$ROOT_DIR/.build/release"
VERSION=""
BUNDLE_ID=""
USE_ENTITLEMENTS=1
PRODUCTION_FEED_URL="$RELEASE_FEED_URL"
FEED_URL=""
FEED_URL_OVERRIDE=""
# Sparkle's Ed25519 public key, base64. Public by design; the private half
# stays in the maintainer's keychain.
UPDATE_PUBLIC_KEY_FILE="$ROOT_DIR/app/Signing/sparkle-public-key"

usage() {
  cat <<'USAGE'
Usage:
  scripts/release-app.sh --cut
      Pick the next version, bump Cargo, commit, and tag locally. Never pushes.

  scripts/release-app.sh [--identity <sha1-or-name>] [--feed-url <https-url>]
      Build and sign the release tagged at HEAD, package it in a disk image,
      then sign, notarize, staple, and verify the image. Writes
      .build/release/Ottam-<version>.dmg only when every step passes. The bundle updates from the production
      feed; --feed-url points it at a test feed instead, and such a build
      must never be published.

  scripts/release-app.sh --edge [--identity <sha1-or-name>]
      The same build from an untagged commit on main, versioned YY.M.N.B and
      updating from the edge feed. scripts/publish-edge.sh publishes it.

  scripts/release-app.sh --rehearsal --version <YY.M.N> --bundle-id <id> [--no-entitlements] [--feed-url <https-url>]
      Hardened build signed with Apple Development, for testing without
      Developer ID. Skips the tag checks and notarization. Not distributable.
      It has no updater unless --feed-url is given.

OTTAM_RELEASE_IDENTITY is the default for --identity. OTTAM_NOTARY_PROFILE
names the notarytool keychain profile (default: ottam-notary), and
OTTAM_NOTARY_KEYCHAIN the keychain holding it when that isn't the default
one. A feed also
needs Sparkle's public key in app/Signing/sparkle-public-key.
USAGE
}

refuse() {
  echo "Release refused: $*" >&2
  exit 65
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --cut)
      MODE=cut
      shift
      ;;
    --edge)
      MODE=edge
      shift
      ;;
    --rehearsal)
      MODE=rehearsal
      shift
      ;;
    --identity)
      IDENTITY="${2:?--identity requires a value}"
      shift 2
      ;;
    --version)
      VERSION="${2:?--version requires a version}"
      shift 2
      ;;
    --bundle-id)
      BUNDLE_ID="${2:?--bundle-id requires an identifier}"
      shift 2
      ;;
    --no-entitlements)
      USE_ENTITLEMENTS=0
      shift
      ;;
    --feed-url)
      FEED_URL_OVERRIDE="${2:?--feed-url requires a URL}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 64
      ;;
  esac
done

if [ "$MODE" != rehearsal ] && { [ -n "$VERSION" ] || [ -n "$BUNDLE_ID" ] || [ "$USE_ENTITLEMENTS" = 0 ]; }; then
  echo "--version, --bundle-id, and --no-entitlements are rehearsal-only; a release takes its version from the tag." >&2
  exit 64
fi
if [ -n "$FEED_URL_OVERRIDE" ] && [ "$MODE" = cut ]; then
  echo "--feed-url applies to a build, not a cut." >&2
  exit 64
fi
if [ -n "$FEED_URL_OVERRIDE" ] && [ "$MODE" = edge ]; then
  echo "--feed-url doesn't apply to an edge build, which has its own feed." >&2
  exit 64
fi
case "$MODE" in
  release) FEED_URL="${FEED_URL_OVERRIDE:-$PRODUCTION_FEED_URL}" ;;
  edge) FEED_URL="$RELEASE_EDGE_FEED_URL" ;;
  *) FEED_URL="$FEED_URL_OVERRIDE" ;;
esac

require_clean_tree() {
  [ -z "$(git -C "$ROOT_DIR" status --porcelain)" ] ||
    refuse "working tree has uncommitted changes"
}

set_cargo_version() {
  local updated="$CARGO_MANIFEST.release-tmp"
  awk -v version="$1" '
    /^\[/ { in_table = ($0 == "[workspace.package]") }
    in_table && /^version[[:space:]]*=/ { print "version = \"" version "\""; next }
    { print }
  ' "$CARGO_MANIFEST" > "$updated"
  mv "$updated" "$CARGO_MANIFEST"
}

cut_release() {
  require_clean_tree
  [ "$(git -C "$ROOT_DIR" branch --show-current)" = main ] ||
    refuse "a release is cut from main"
  # Versions come from tags, so another checkout's pushed release must count,
  # and the cut must sit on the published main.
  git -C "$ROOT_DIR" fetch --quiet --tags origin main ||
    refuse "couldn't fetch origin; a cut needs its tags and main"
  [ "$(git -C "$ROOT_DIR" rev-parse HEAD)" = "$(git -C "$ROOT_DIR" rev-parse origin/main)" ] ||
    refuse "local main doesn't match origin/main; pull or push first"

  local tags=() tag next
  while IFS= read -r tag; do
    tags+=("$tag")
  done < <(git -C "$ROOT_DIR" tag --list 'v*')
  next="$(release_next_version "$(date -u +%F)" "${tags[@]+"${tags[@]}"}")"

  set_cargo_version "$next"
  cargo update --workspace --offline --manifest-path "$CARGO_MANIFEST" --quiet
  git -C "$ROOT_DIR" add backend/Cargo.toml backend/Cargo.lock
  git -C "$ROOT_DIR" commit --quiet -s -m "chore(release): v$next"
  git -C "$ROOT_DIR" tag -a "v$next" -m "Ottam $next"
  echo "Cut v$next locally. Nothing was pushed."
}

head_release_version() {
  local tag version found=""
  while IFS= read -r tag; do
    version="${tag#v}"
    if [ "$version" != "$tag" ] && release_version_is_valid "$version"; then
      [ -z "$found" ] || refuse "more than one release tag at HEAD"
      found="$version"
    fi
  done < <(git -C "$ROOT_DIR" tag --points-at HEAD)
  [ -n "$found" ] || refuse "no valid vYY.M.N tag at HEAD"
  echo "$found"
}

# Refuses before any build when the bundle would get a feed it can't verify.
require_update_feed() {
  [ -n "$FEED_URL" ] || return 0
  [[ "$FEED_URL" == https://* ]] || refuse "the feed must be an https URL: $FEED_URL"
  [ -s "$UPDATE_PUBLIC_KEY_FILE" ] ||
    refuse "no Sparkle public key at ${UPDATE_PUBLIC_KEY_FILE#"$ROOT_DIR"/}; generate the keypair first"
  if [ "$FEED_URL" != "$PRODUCTION_FEED_URL" ] && [ "$MODE" != edge ]; then
    echo "Warning: this build updates from $FEED_URL, not the production feed. Never publish it." >&2
  fi
}

# Signed feeds and pre-extraction verification are required. Automatic checks
# stay unset so Sparkle asks for consent on the second launch.
inject_update_feed() {
  local plist="$1/Contents/Info.plist" key
  key="$(tr -d '[:space:]' < "$UPDATE_PUBLIC_KEY_FILE")"
  plutil -insert SUFeedURL -string "$2" "$plist"
  plutil -insert SUPublicEDKey -string "$key" "$plist"
  plutil -insert SURequireSignedFeed -bool YES "$plist"
  plutil -insert SUVerifyUpdateBeforeExtraction -bool YES "$plist"
}

build_and_sign() {
  local version="$1" identity="$2" authority="$3" output="$4" app_name="$5" bundle_id="$6"
  local app="$output/$app_name.app" relative_path
  local entitlement_args=() verify_args=(--version "$version" --authority "$authority")
  if [ "$USE_ENTITLEMENTS" = 1 ]; then
    entitlement_args=(--entitlements "$ENTITLEMENTS")
  else
    verify_args+=(--no-entitlements)
  fi
  [ -z "$FEED_URL" ] || verify_args+=(--feed-url "$FEED_URL")

  "$ROOT_DIR/scripts/build-app.sh" --release --version "$version" --no-sign \
    --output-root "$output" --app-name "$app_name" --bundle-id "$bundle_id"

  [ -z "$FEED_URL" ] || inject_update_feed "$app" "$FEED_URL"

  xattr -cr "$app"
  local preserve_args nested_entitlements
  while read -r relative_path; do
    preserve_args=()
    nested_entitlements="$(release_nested_entitlements "$relative_path")"
    if release_preserves_entitlements "$relative_path"; then
      preserve_args=(--preserve-metadata=entitlements)
    elif [ -n "$nested_entitlements" ]; then
      preserve_args=(--entitlements "$ROOT_DIR/$nested_entitlements")
    fi
    codesign --force --options runtime --timestamp \
      "${preserve_args[@]+"${preserve_args[@]}"}" --sign "$identity" "$app/$relative_path"
  done < <(release_nested_code)
  codesign --force --options runtime --timestamp \
    "${entitlement_args[@]+"${entitlement_args[@]}"}" --sign "$identity" "$app"

  "$ROOT_DIR/scripts/verify-release-app.sh" "$app" "${verify_args[@]}"
}

rehearse() {
  release_version_is_valid "$VERSION" || refuse "invalid version: $VERSION"
  [ -n "$BUNDLE_ID" ] || refuse "a rehearsal needs its own --bundle-id"
  [ "$BUNDLE_ID" != "dev.ottam.Ottam" ] || refuse "a rehearsal can't use the production bundle id"
  require_update_feed

  local identity
  identity="$(release_resolve_identity "Apple Development" "$IDENTITY")"
  build_and_sign "$VERSION" "$identity" "Apple Development" \
    "$ROOT_DIR/.build/release-rehearsal" "Ottam Rehearsal" "$BUNDLE_ID"
  echo "Rehearsal build: $ROOT_DIR/.build/release-rehearsal/Ottam Rehearsal.app"
}

# Submits a zipped app or a disk image and waits for Apple's verdict; anything
# but Accepted prints the notary log and stops the release.
notarize() {
  local upload="$1" result="$2/notary.json"
  local status submission_id

  echo "Submitting to the notary service (profile $NOTARY_PROFILE); this usually takes a few minutes."
  xcrun notarytool submit "$upload" "${NOTARY_ARGS[@]}" \
    --wait --output-format json > "$result" || true
  status="$(plutil -extract status raw -o - "$result" 2>/dev/null || true)"
  submission_id="$(plutil -extract id raw -o - "$result" 2>/dev/null || true)"
  if [ -z "$status" ]; then
    echo "notarytool returned no status (interrupted, offline, or an upload error); rerun to resubmit." >&2
    cat "$result" >&2 || true
    exit 70
  fi
  if [ "$status" != Accepted ]; then
    echo "Notarization ended with status '$status' (submission ${submission_id:-none})." >&2
    cat "$result" >&2 || true
    [ -z "$submission_id" ] ||
      xcrun notarytool log "$submission_id" "${NOTARY_ARGS[@]}" >&2 || true
    exit 70
  fi
  echo "Notarized: submission $submission_id"
}

# The ticket can take a little while to reach Apple's CDN after Accepted, and
# a failure here would throw away the notarization, so retry before giving up.
staple() {
  local attempt
  for attempt in 1 2 3 4 5; do
    xcrun stapler staple -q "$1" && return 0
    [ "$attempt" = 5 ] || {
      echo "Stapling failed (attempt $attempt of 5); retrying in 30 seconds." >&2
      sleep 30
    }
  done
  echo "Stapling failed after 5 attempts." >&2
  exit 70
}

release() {
  require_clean_tree
  local version identity cargo_version work_dir image_root dmg archive_name image_problem
  if [ "$MODE" = edge ]; then
    version="$(release_edge_version "$ROOT_DIR" HEAD)" ||
      refuse "HEAD has no edge version; it needs full history and a YY.M.N Cargo version"
  else
    version="$(head_release_version)"
    cargo_version="$(release_cargo_version "$CARGO_MANIFEST")"
    [ "$cargo_version" = "$version" ] ||
      refuse "tag v$version does not match Cargo workspace version $cargo_version"
  fi
  archive_name="Ottam-$version.dmg"
  [ ! -e "$RELEASE_OUTPUT/$archive_name" ] ||
    refuse "$RELEASE_OUTPUT/$archive_name already exists; a version is built once"
  require_update_feed
  identity="$(release_resolve_identity "Developer ID Application" "$IDENTITY")"
  # Fail before the build, not after it, when the notary credentials don't work.
  xcrun notarytool history "${NOTARY_ARGS[@]}" >/dev/null 2>&1 || {
    echo "The notary keychain profile '$NOTARY_PROFILE' is missing or can't sign in." >&2
    exit 69
  }

  mkdir -p "$ROOT_DIR/.build"
  work_dir="$(mktemp -d "$ROOT_DIR/.build/release-work.XXXXXX")"
  # shellcheck disable=SC2064 # The path is fixed now.
  # Images mounted under it are ejected first, so rm never reaches into one.
  trap "release_detach_disk_image '$work_dir/check'
    release_detach_disk_image '$work_dir/$archive_name.mount'
    rm -rf '$work_dir'" EXIT
  # The build directory becomes the image: the app beside an Applications
  # link, over the committed background and window layout.
  image_root="$work_dir/image"
  build_and_sign "$version" "$identity" "Developer ID Application" \
    "$image_root" "Ottam" "dev.ottam.Ottam"
  # Both the app and the image carry a stapled ticket, so Gatekeeper accepts
  # either offline: the app first, then the image that holds it.
  ditto -c -k --keepParent "$image_root/Ottam.app" "$work_dir/Ottam-app.zip"
  notarize "$work_dir/Ottam-app.zip" "$work_dir"
  staple "$image_root/Ottam.app"
  rm "$work_dir/Ottam-app.zip"

  dmg="$work_dir/$archive_name"
  release_create_disk_image "$image_root" "$dmg" "$ROOT_DIR"
  # Check the layout before spending the image's notarization on it.
  release_attach_disk_image "$dmg" "$work_dir/check"
  image_problem="$(release_check_disk_image "$work_dir/check" "$ROOT_DIR")" || true
  release_detach_disk_image "$work_dir/check"
  [ -z "$image_problem" ] || refuse "$image_problem"
  codesign --timestamp --sign "$identity" "$dmg"

  notarize "$dmg" "$work_dir"
  staple "$dmg"

  # Verify what ships: the app as mounted from the image, not the build.
  "$ROOT_DIR/scripts/verify-release-app.sh" "$dmg" \
    --version "$version" --feed-url "$FEED_URL" --distribution

  mkdir -p "$RELEASE_OUTPUT"
  mv "$work_dir/$archive_name" "$RELEASE_OUTPUT/$archive_name"
  echo "Released $version: $RELEASE_OUTPUT/$archive_name"
  shasum -a 256 "$RELEASE_OUTPUT/$archive_name"
}

case "$MODE" in
  cut) cut_release ;;
  rehearsal) rehearse ;;
  release|edge) release ;;
esac
