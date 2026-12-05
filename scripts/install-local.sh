#!/usr/bin/env bash
# Builds this checkout at release speed and replaces the installed Ottam.app.
# The running app stays open until the new one is built and verified.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

usage() {
  cat <<'USAGE'
Usage: scripts/install-local.sh [options]

Builds Ottam.app from a clean main checkout, then quits the installed app,
swaps in the new one, and relaunches it. Safe to run from a terminal in Ottam.
A local build has no update feed, so it doesn't update itself.

Options:
  --any-checkout  Allow another branch or uncommitted changes
  --allow-adhoc   Allow an ad-hoc signature, which loses macOS privacy
                  permissions on every install
  -h, --help      Show this help

Environment:
  OTTAM_INSTALL_DIR        Where Ottam.app goes (default: /Applications)
  OTTAM_CODESIGN_IDENTITY  Signing identity (default: see build-app.sh)
USAGE
}

fail() {
  echo "$*" >&2
  exit 1
}

# The certificate $1 is signed with; empty when ad hoc.
signer() {
  codesign --display --verbose=2 "$1" 2>&1 | awk '/^Authority=/ && !found++ { sub(/^Authority=/, ""); print }'
}

# macOS ties privacy permissions to the installed app's designated
# requirement, so ask codesign whether the new app meets it.
confirm_permissions_survive() {
  local requirement installed answer
  requirement="$(codesign --display --requirements - "$dest" 2>/dev/null | sed -nE 's/^(# )?designated => //p')" || true
  [ -n "$requirement" ] || return 0
  ! codesign --verify -R "=$requirement" "$staged" 2>/dev/null || return 0

  installed="$(signer "$dest")" || true
  echo "Warning: the installed app is signed by ${installed:-an ad-hoc signature}." >&2
  echo "Replacing it resets Ottam's macOS permissions (Accessibility, Screen Recording, Microphone)." >&2
  [ -z "$installed" ] || echo "To keep them, rerun with OTTAM_CODESIGN_IDENTITY=\"$installed\"." >&2
  printf 'Install anyway? [y/N] ' >&2
  read -r answer || answer=""
  [[ "$answer" =~ ^[Yy] ]] || fail "Nothing was installed."
}

# In a function so bash has read the whole script before a long build, during
# which the checkout may change.
main() {
  local any_checkout=0 allow_adhoc=0 install_dir identity log
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --any-checkout) any_checkout=1 ;;
      --allow-adhoc) allow_adhoc=1 ;;
      -h|--help) usage; exit 0 ;;
      *) echo "Unknown option: $1" >&2; usage >&2; exit 64 ;;
    esac
    shift
  done

  if [ "$any_checkout" = 0 ]; then
    [ "$(git -C "$ROOT_DIR" symbolic-ref --quiet --short HEAD)" = main ] ||
      fail "This checkout isn't on main. Use --any-checkout to install it anyway."
    [ -z "$(git -C "$ROOT_DIR" status --porcelain)" ] ||
      fail "This checkout has uncommitted changes. Use --any-checkout to install it anyway."
  fi

  install_dir="$(cd "${OTTAM_INSTALL_DIR:-/Applications}" && pwd -P)"
  dest="$install_dir/Ottam.app"
  # Beside the installed app, so the swap is a rename on one volume.
  stage="$(mktemp -d "$install_dir/.Ottam.app.installing.XXXXXX")"
  staged="$stage/Ottam.app"
  trap '[ -z "$stage" ] || rm -rf "$stage"' EXIT
  trap 'exit 130' INT TERM HUP

  "$ROOT_DIR/scripts/build-app.sh" --release --output-root "$stage"
  codesign --verify --deep --strict "$staged"

  identity="$(signer "$staged")"
  echo "Signed by: ${identity:-ad hoc}"
  [ -n "$identity" ] || [ "$allow_adhoc" = 1 ] ||
    fail "Refusing an ad-hoc signature. Set OTTAM_CODESIGN_IDENTITY, or use --allow-adhoc."
  [ ! -d "$dest" ] || confirm_permissions_survive

  log="$ROOT_DIR/.build/install-local-last.log"
  mkdir -p "$(dirname "$log")"
  echo "Replacing $dest once Ottam quits; Ctrl+C cancels until then (log: $log)"
  # The helper owns the staging folder from here: if this terminal is inside
  # Ottam, this script dies when the app quits. The helper handles Ctrl+C.
  stage=""
  trap '' INT
  local status=0
  /usr/bin/python3 "$ROOT_DIR/scripts/lib/swap_installed_app.py" "$staged" "$dest" \
    > "$log" 2>&1 < /dev/null || status="$?"
  cat "$log"
  exit "$status"
}

main "$@"
