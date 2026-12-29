#!/usr/bin/env bash
set -euo pipefail

# Installs the pinned cua-driver that Ottam bundles for computer use: only the
# universal `cua-driver` executable from upstream's release, none of the SDK
# dylib, Node runtime, header or cursor-theme tool packed beside it.

# --verify skips the cached install and downloads the pinned artifact again,
# so a release bundles bytes that match ARTIFACT_SHA256 rather than whatever a
# checkout left in app/Vendor.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERIFY=0
if [ "${1:-}" = "--verify" ]; then
  VERIFY=1
elif [ "$#" -ne 0 ]; then
  echo "Usage: scripts/fetch-cua-driver.sh [--verify]" >&2
  exit 64
fi
# GitHub marks every cua-driver-rs-v* release a pre-release; a plain SemVer tag
# is upstream's stable release (docs/architecture/README.md).
ARTIFACT_REPO="trycua/cua"
ARTIFACT_VERSION="0.87.0"
ARTIFACT_TAG="cua-driver-rs-v$ARTIFACT_VERSION"
ARCHIVE_NAME="cua-driver-rs-$ARTIFACT_VERSION-darwin-universal-binary.tar.gz"
ARTIFACT_SHA256="e76bb4bda0a75246a23b89bf8145975d622545f9a0c79b6e00ef2eba7d34a24d"
ENTITLEMENTS="$ROOT_DIR/app/Signing/cua-driver.entitlements"
OUTPUT_DIR="$ROOT_DIR/app/Vendor/cua-driver"
MARKER="$OUTPUT_DIR/.artifact_tag"
LOCK_FILE="$ROOT_DIR/.build/fetch-cua-driver.lock"

artifact_is_complete() {
  [ -f "$1/cua-driver" ] && [ -x "$1/cua-driver" ] &&
    lipo "$1/cua-driver" -verify_arch arm64 &&
    lipo "$1/cua-driver" -verify_arch x86_64
}

# Prints the binary's entitlements as normalized XML, or nothing when it has none.
binary_entitlements() {
  local xml
  xml="$(codesign -d --entitlements - --xml "$1" 2>/dev/null || true)"
  [ -z "$xml" ] || plutil -convert xml1 -o - - <<< "$xml"
}

# A release re-signs the driver with the committed entitlements, so a pin
# whose upstream set differs fails here and gets reviewed, never shipped as is.
entitlements_match() {
  local actual
  actual="$(binary_entitlements "$1")"
  [ -n "$actual" ] && [ "$actual" = "$(plutil -convert xml1 -o - "$ENTITLEMENTS")" ]
}

if [ "$VERIFY" = 0 ] && [ -f "$MARKER" ] && [ "$(cat "$MARKER")" = "$ARTIFACT_TAG" ] &&
   artifact_is_complete "$OUTPUT_DIR" && entitlements_match "$OUTPUT_DIR/cua-driver"; then
  exit 0
fi

# An install replaces the directory, so concurrent runs take turns. The kernel
# drops the lock if its holder dies, and the rerun under it repeats the check
# above, so a run that waited skips the download.
if [ -z "${OTTAM_FETCH_CUA_DRIVER_LOCKED:-}" ]; then
  mkdir -p "$(dirname "$LOCK_FILE")"
  OTTAM_FETCH_CUA_DRIVER_LOCKED=1 exec lockf -k -t 600 "$LOCK_FILE" "$ROOT_DIR/scripts/fetch-cua-driver.sh" "$@"
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ottam-cua-driver.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading $ARTIFACT_TAG"
curl --fail --show-error --location --retry 5 --retry-all-errors \
  -o "$TMP_DIR/$ARCHIVE_NAME" \
  "https://github.com/$ARTIFACT_REPO/releases/download/$ARTIFACT_TAG/$ARCHIVE_NAME"

ACTUAL_SHA256="$(shasum -a 256 "$TMP_DIR/$ARCHIVE_NAME" | awk '{print $1}')"
if [ "$ACTUAL_SHA256" != "$ARTIFACT_SHA256" ]; then
  echo "$ARCHIVE_NAME checksum mismatch: expected $ARTIFACT_SHA256, got $ACTUAL_SHA256" >&2
  exit 1
fi

mkdir "$TMP_DIR/cua-driver"
tar -xzf "$TMP_DIR/$ARCHIVE_NAME" -C "$TMP_DIR/cua-driver" cua-driver
if ! artifact_is_complete "$TMP_DIR/cua-driver"; then
  echo "$ARCHIVE_NAME has no universal cua-driver executable" >&2
  exit 1
fi

if ! entitlements_match "$TMP_DIR/cua-driver/cua-driver"; then
  echo "$ARTIFACT_TAG's entitlements differ from ${ENTITLEMENTS#"$ROOT_DIR"/}:" >&2
  binary_entitlements "$TMP_DIR/cua-driver/cua-driver" >&2 || true
  echo "(end of upstream entitlements; empty means none)" >&2
  exit 1
fi

# The app keeps agents' browser profile in Ottam's home through a variable
# upstream doesn't document; a pin without it would put the profile in the
# driver's shared folder, so it is refused here (docs/architecture/README.md).
PROFILE_ROOT_VARIABLE="CUA_DRIVER_BROWSER_PROFILE_ROOT"
if ! LC_ALL=C grep -a -q -F "$PROFILE_ROOT_VARIABLE" "$TMP_DIR/cua-driver/cua-driver"; then
  echo "$ARTIFACT_TAG no longer reads $PROFILE_ROOT_VARIABLE" >&2
  exit 1
fi

# A worktree's link points at the main checkout's copy, which another pin may
# still need, so this replaces the link rather than writing through it.
if [ -L "$OUTPUT_DIR" ]; then
  rm "$OUTPUT_DIR"
else
  rm -rf "$OUTPUT_DIR"
fi
mkdir -p "$(dirname "$OUTPUT_DIR")"
mv "$TMP_DIR/cua-driver" "$OUTPUT_DIR"
printf '%s\n' "$ARTIFACT_TAG" > "$MARKER"
