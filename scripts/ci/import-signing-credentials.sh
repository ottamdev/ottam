#!/usr/bin/env bash
# Loads the Developer ID identity and the notary profile into a keychain of
# their own on a GitHub runner. release.yml and edge.yml pass the secrets in
# the environment; later steps get RELEASE_KEYCHAIN and RELEASE_SECRETS, a
# private directory for other keys. Never run it on a developer's Mac: it
# changes the keychain search list.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "import-signing-credentials: only runs in GitHub Actions" >&2; exit 64; }

umask 077
secrets="$RUNNER_TEMP/release-secrets"
keychain="$RUNNER_TEMP/release.keychain-db"
keychain_password="$(uuidgen)"
mkdir "$secrets"
echo "RELEASE_KEYCHAIN=$keychain" >> "$GITHUB_ENV"
echo "RELEASE_SECRETS=$secrets" >> "$GITHUB_ENV"

# Developer ID in a keychain of its own, searched before the login one.
printf '%s' "$DEVELOPER_ID_P12" | base64 --decode > "$secrets/developer-id.p12"
security create-keychain -p "$keychain_password" "$keychain"
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"
security import "$secrets/developer-id.p12" -k "$keychain" \
  -P "$DEVELOPER_ID_P12_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain" >/dev/null
# shellcheck disable=SC2046 # One argument per keychain.
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
rm "$secrets/developer-id.p12"

# The notary profile release-app.sh expects, stored in that keychain.
printf '%s' "$NOTARY_API_KEY" > "$secrets/notary.p8"
xcrun notarytool store-credentials ottam-notary --key "$secrets/notary.p8" \
  --key-id "$NOTARY_API_KEY_ID" --issuer "$NOTARY_API_ISSUER" --keychain "$keychain"
rm "$secrets/notary.p8"
