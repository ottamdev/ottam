#!/usr/bin/env bash
# Publishes a build from scripts/release-app.sh --edge to the edge feed.
# Archives and the appcast are assets of one rolling `edge` pre-release.
# The appcast is uploaded last: until then, no client can see the build.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/lib/release-version.sh
source "$ROOT_DIR/scripts/lib/release-version.sh"
# shellcheck source=scripts/lib/release-feed.sh
source "$ROOT_DIR/scripts/lib/release-feed.sh"
# shellcheck source=scripts/lib/release-disk-image.sh
source "$ROOT_DIR/scripts/lib/release-disk-image.sh"
# shellcheck source=scripts/lib/release-appcast.sh
source "$ROOT_DIR/scripts/lib/release-appcast.sh"

REPO="${OTTAM_RELEASE_REPO:-ottamdev/ottam}"
# Where release-app.sh's build leaves Sparkle's tools.
SPARKLE_BIN="${OTTAM_SPARKLE_BIN:-$ROOT_DIR/.build/swift-release/artifacts/sparkle/Sparkle/bin}"
POLL_SECONDS="${OTTAM_PUBLISH_POLL_SECONDS:-15}"
POLL_ATTEMPTS="${OTTAM_PUBLISH_POLL_ATTEMPTS:-40}"
TAG=edge
FEED=edge
FEED_URL="$RELEASE_EDGE_FEED_URL"
DOWNLOAD_PREFIX="https://github.com/$REPO/releases/download/$TAG/"
KEEP_VERSIONS=10
# Sparkle holds on to an update it offered, so archives outlive the feed.
KEEP_ARCHIVE_DAYS=14
KEY_FILE=""
NEXT=0
COMMIT=""

usage() {
  cat <<'USAGE'
Usage:
  scripts/publish-edge.sh --next [--commit <sha>]
  scripts/publish-edge.sh --ed-key-file <file>

--next prints `commit=<sha>` for the newest commit on main that passed
full-tests, and nothing when the edge feed already has it. --commit names one
known to have passed, in case GitHub doesn't list its run yet. It needs the
full history of main.

--ed-key-file publishes the build of HEAD, signed with the Sparkle private key,
and deletes archives that are off the feed and over two weeks old.

OTTAM_RELEASE_REPO overrides the GitHub repository (default ottamdev/ottam).
USAGE
}

refuse() {
  echo "Edge publish refused: $*" >&2
  exit 65
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --next) NEXT=1; shift ;;
    --commit) COMMIT="${2:?--commit requires a commit}"; shift 2 ;;
    --ed-key-file) KEY_FILE="${2:?--ed-key-file requires a file}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 64 ;;
  esac
done
[ "$NEXT" = 1 ] || [ -n "$KEY_FILE" ] || { usage >&2; exit 64; }

work="$(mktemp -d "${TMPDIR:-/tmp}/ottam-edge.XXXXXX")"
trap 'release_detach_disk_image "$work/volume"; rm -rf "$work"' EXIT

# "release", then each asset name; empty before the first edge build. Listing
# tells a missing release apart from a failed request.
assets="$(gh api --paginate "repos/$REPO/releases?per_page=100" \
  --jq '.[] | select(.tag_name == "edge") | "release", .assets[].name')" || refuse "couldn't list GitHub releases"
published_versions=""
if grep -qx appcast.xml <<< "$assets"; then
  gh release download "$TAG" --repo "$REPO" --pattern appcast.xml --output "$work/published.xml" ||
    refuse "couldn't download the published appcast"
  published_versions="$(python3 "$ROOT_DIR/scripts/lib/appcast_items.py" "$work/published.xml" | cut -f 1)" ||
    refuse "the published edge feed isn't a readable appcast"
fi

# Succeeds when version $1 is newer than everything in the feed.
newer_than_published() {
  local published
  for published in $published_versions; do
    release_version_is_newer "$1" "$published" || return 1
  done
}

if [ "$NEXT" = 1 ]; then
  # Without the redirect, installed edge builds would never see an update.
  redirect="$(curl -sS -o /dev/null -w '%{redirect_url}' "$FEED_URL")" || refuse "couldn't reach $FEED_URL"
  [ "$redirect" = "${DOWNLOAD_PREFIX}appcast.xml" ] ||
    refuse "$FEED_URL doesn't redirect to ${DOWNLOAD_PREFIX}appcast.xml"
  tested="$(gh api "repos/$REPO/actions/workflows/full-tests.yml/runs?branch=main&event=push&status=success&per_page=1" \
    --jq '.workflow_runs[0].head_sha // empty')" || refuse "couldn't read full-tests runs"
  commit="" VERSION=""
  for candidate in $tested $COMMIT; do
    version="$(release_edge_version "$ROOT_DIR" "$candidate")" || refuse "$candidate has no edge version"
    if [ -z "$VERSION" ] || release_version_is_newer "$version" "$VERSION"; then
      commit="$candidate" VERSION="$version"
    fi
  done
  [ -n "$commit" ] || refuse "no passing full-tests run on main"
  if newer_than_published "$VERSION"; then
    echo "commit=$commit"
  else
    echo "The edge feed already has $VERSION" >&2
  fi
  exit 0
fi

commit="$(git -C "$ROOT_DIR" rev-parse HEAD)"
VERSION="$(release_edge_version "$ROOT_DIR" HEAD)" || refuse "HEAD has no edge version"
ARCHIVE_NAME="Ottam-$VERSION.dmg"
ARCHIVE="$ROOT_DIR/.build/release/$ARCHIVE_NAME"
# Every edge build shares a tag, so the name keeps each URL distinct.
ASSET_NAME="$ARCHIVE_NAME"
NOTES="$work/notes.md"
release_require_tested "$commit"
newer_than_published "$VERSION" || refuse "$VERSION is not newer than the edge feed"
printf 'Built from `main` at [%s](https://github.com/%s/commits/%s).\n' "${commit:0:9}" "$REPO" "$commit" > "$NOTES"

release_build_appcast "$work/published.xml"

if [ -z "$assets" ]; then
  gh release create "$TAG" --repo "$REPO" --target "$commit" --prerelease --title "Ottam edge" \
    --notes "Signed builds of main. Each one is replaced within days; use the latest release unless you work on Ottam." >/dev/null
fi
# An archive left by a run that never reached the feed may be replaced.
gh release upload "$TAG" "$work/feed/$ASSET_NAME" --repo "$REPO" --clobber
release_check_public_archive "Rerun the workflow"

# Replacing an asset deletes it first, so a failed upload leaves no feed at all.
upload_feed() {
  local attempt
  for attempt in 1 2 3 4 5; do
    gh release upload "$TAG" "$1" --repo "$REPO" --clobber && return 0
    sleep "$POLL_SECONDS"
  done
  return 1
}

echo "Publishing the edge feed"
upload_feed "$work/feed/appcast.xml" || {
  if [ -f "$work/published.xml" ]; then
    mkdir "$work/previous"
    cp "$work/published.xml" "$work/previous/appcast.xml"
    upload_feed "$work/previous/appcast.xml" || echo "The previous feed couldn't be restored either." >&2
  fi
  refuse "couldn't upload the feed. Rerun the workflow"
}
release_await_feed "the redirect in the updates repository"

listed="$(python3 "$ROOT_DIR/scripts/lib/appcast_items.py" "$work/feed/appcast.xml" | cut -f 2)"
expired="$(gh api "repos/$REPO/releases/tags/$TAG" \
  --jq ".assets[] | select((.created_at | fromdateiso8601) < now - $KEEP_ARCHIVE_DAYS * 86400) | .name")" ||
  refuse "published $VERSION, but couldn't list old archives"
for asset in $expired; do
  case "$asset" in
    Ottam-*.dmg)
      grep -Fqx "$DOWNLOAD_PREFIX$asset" <<< "$listed" ||
        gh release delete-asset "$TAG" "$asset" --repo "$REPO" --yes
      ;;
  esac
done
echo "Published $VERSION to the edge feed: $FEED_URL"
