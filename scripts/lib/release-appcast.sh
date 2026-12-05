#!/usr/bin/env bash
# Publishing steps shared by publish-release.sh and publish-edge.sh, which
# set the globals used here and define `refuse`, which exits.

# Refuses unless commit $1 passed full-tests as a push to main, where it runs
# every gate.
release_require_tested() {
  local passed
  passed="$(gh api "repos/$REPO/actions/workflows/full-tests.yml/runs?head_sha=$1&branch=main&event=push&status=success" \
    --jq .total_count)" || refuse "couldn't read full-tests runs for $1"
  [ "${passed:-0}" -gt 0 ] ||
    refuse "no passing full-tests run on main for $1; wait for it to pass, then rerun"
}

# Signs $ARCHIVE into a candidate appcast at $work/feed/appcast.xml that builds
# on the published feed at $1, when that file exists, and checks the result.
release_build_appcast() {
  local published="$1" plist bundle_feed bundle_version item item_url item_length item_signature
  [ -f "$ARCHIVE" ] || refuse "no archive at $ARCHIVE"
  [ "$(basename "$ARCHIVE")" = "$ARCHIVE_NAME" ] || refuse "the archive must be named $ARCHIVE_NAME"
  [ -s "$KEY_FILE" ] || refuse "no Sparkle key at $KEY_FILE"
  [ -x "$SPARKLE_BIN/generate_appcast" ] && [ -x "$SPARKLE_BIN/sign_update" ] ||
    refuse "Sparkle tools missing from $SPARKLE_BIN; build the app first"

  # What ships must update from this feed, at this version.
  release_attach_disk_image "$ARCHIVE" "$work/volume" || refuse "couldn't mount $ARCHIVE"
  plist="$work/volume/Ottam.app/Contents/Info.plist"
  [ -f "$plist" ] || refuse "the archive holds no Ottam.app"
  bundle_feed="$(plutil -extract SUFeedURL raw -o - "$plist" 2>/dev/null || true)"
  bundle_version="$(plutil -extract CFBundleVersion raw -o - "$plist")"
  release_detach_disk_image "$work/volume"
  [ "$bundle_feed" = "$FEED_URL" ] ||
    refuse "the archive updates from '${bundle_feed:-nothing}', not the $FEED feed $FEED_URL"
  [ "$bundle_version" = "$VERSION" ] || refuse "the archive is version $bundle_version, not $VERSION"

  mkdir "$work/feed"
  if [ -f "$published" ]; then
    "$SPARKLE_BIN/sign_update" --verify --ed-key-file "$KEY_FILE" "$published" >/dev/null 2>&1 ||
      refuse "the published $FEED feed doesn't verify with this key"
    cp "$published" "$work/feed/appcast.xml"
  fi

  echo "Signing the archive and the candidate $FEED appcast"
  cp "$ARCHIVE" "$work/feed/$ASSET_NAME"
  # generate_appcast embeds the notes whose base name matches the archive's.
  cp "$NOTES" "$work/feed/${ASSET_NAME%.dmg}.md"
  "$SPARKLE_BIN/generate_appcast" --ed-key-file "$KEY_FILE" --download-url-prefix "$DOWNLOAD_PREFIX" \
    --maximum-versions "${KEEP_VERSIONS:-3}" --embed-release-notes "$work/feed" > "$work/generate.log" 2>&1 || {
    cat "$work/generate.log" >&2
    exit 70
  }
  if grep -q 'does not match' "$work/generate.log"; then
    cat "$work/generate.log" >&2
    refuse "the Sparkle key doesn't match the bundle's SUPublicEDKey"
  fi

  item="$(python3 "$ROOT_DIR/scripts/lib/appcast_items.py" "$work/feed/appcast.xml" |
    awk -F '\t' -v version="$VERSION" '$1 == version')"
  IFS="$(printf '\t')" read -r _ item_url item_length item_signature <<< "$item"
  [ "${item_url:-}" = "$DOWNLOAD_PREFIX$ASSET_NAME" ] ||
    refuse "the candidate appcast points $VERSION at '${item_url:-nothing}'"
  [ "${item_length:-}" = "$(stat -f %z "$ARCHIVE")" ] || refuse "the candidate appcast has the wrong archive length"
  [ -n "${item_signature:-}" ] || refuse "the candidate appcast has no archive signature"
  "$SPARKLE_BIN/sign_update" --verify --ed-key-file "$KEY_FILE" "$ARCHIVE" "$item_signature" >/dev/null ||
    refuse "the archive signature doesn't verify"
  "$SPARKLE_BIN/sign_update" --verify --ed-key-file "$KEY_FILE" "$work/feed/appcast.xml" >/dev/null ||
    refuse "the candidate appcast signature doesn't verify"
}

# Clients download without credentials, so check exactly that. $1 says how to
# recover.
release_check_public_archive() {
  curl -fsSL --retry 5 --retry-delay 5 -o "$work/public.dmg" "$DOWNLOAD_PREFIX$ASSET_NAME" ||
    refuse "the public asset didn't download; the feed is unchanged. $1"
  cmp -s "$ARCHIVE" "$work/public.dmg" ||
    refuse "the public asset differs from the archive; the feed is unchanged. $1"
}

# Waits until $FEED_URL serves the candidate. $1 says what to check if it
# never does.
release_await_feed() {
  local attempt=1
  echo "Waiting for $FEED_URL to serve it"
  until curl -fsSL -H 'Cache-Control: no-cache' -o "$work/public-feed.xml" "$FEED_URL" 2>/dev/null &&
      cmp -s "$work/feed/appcast.xml" "$work/public-feed.xml"; do
    [ "$attempt" -lt "$POLL_ATTEMPTS" ] || {
      echo "The feed was published but $FEED_URL still serves something else; check $1." >&2
      exit 70
    }
    attempt=$((attempt + 1))
    sleep "$POLL_SECONDS"
  done
  "$SPARKLE_BIN/sign_update" --verify --ed-key-file "$KEY_FILE" "$work/public-feed.xml" >/dev/null ||
    refuse "the public feed doesn't verify"
}
