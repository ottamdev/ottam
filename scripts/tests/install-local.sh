#!/usr/bin/env bash
# install-local.sh in a throwaway repository and install folder, with a fake
# build, codesign, swift, and open. The "running app" is a sleep process
# named after the fake install path, so no real Ottam is found or touched.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
test_root="$(mktemp -d "${TMPDIR:-/tmp}/ottam-install-local-test.XXXXXX")"
test_root="$(cd "$test_root" && pwd -P)"
app_pid=""
trap 'stop_apps; rm -rf "$test_root"' EXIT

# Stops every fake process this test started.
stop_apps() {
  local pid
  for pid in $app_pid $(cat "$test_root/relaunched" 2>/dev/null || true); do
    kill "$pid" 2>/dev/null || true
  done
}

fail() {
  echo "FAILED: $*" >&2
  cat "$test_root/output.log" >&2 2>/dev/null || true
  exit 1
}

stubs="$test_root/stubs"
checkout="$test_root/checkout"
apps="$test_root/Apps (test.1)"
app="$apps/Ottam.app"
developer_id="Developer ID Application: Test (TEAM)"
development="Apple Development: Test (DEV)"
mkdir -p "$stubs" "$checkout/scripts/lib"

# --- fake tools

# A bundle's signer is the text in its Signer file; empty is ad hoc. Its
# designated requirement is that text, met by a bundle with the same one.
cat > "$stubs/codesign" <<'STUB'
#!/bin/bash
signer="$(cat "${@: -1}/Signer")"
case "$*" in
  "--display --requirements"*) echo "designated => signer ${signer:-cdhash}" ;;
  "--display"*) [ -z "$signer" ] || printf 'Authority=%s\nAuthority=Apple Root CA\n' "$signer" >&2 ;;
  "--verify -R"*) [ -n "$signer" ] && [ "$3" = "=signer $signer" ] ;;
  "--verify --deep --strict"*) exit "${FAKE_INVALID:-0}" ;;
  *) exit 64 ;;
esac
STUB

# swift: quits the pid it is given, as quit_app.swift asks the app to.
# FAKE_QUIT=unsent fails to ask, =refused leaves the app running, =locked also
# makes the install folder read-only so the swap fails, and =terminal kills the
# installer's process group, as quitting does when its terminal is inside Ottam.
cat > "$stubs/swift" <<STUB
#!/bin/bash
[[ "\$1" == */quit_app.swift ]] || exit 64
[ "\${FAKE_QUIT:-}" != unsent ] || exit 1
echo "\$2" >> "$test_root/quit-pids"
[ "\${FAKE_QUIT:-}" != refused ] || exit 0
[ "\${FAKE_QUIT:-}" != locked ] || chmod a-w "$apps"
[ "\${FAKE_QUIT:-}" != terminal ] || kill -KILL -- "-\$(cat "$test_root/group")"
kill "\$2"
STUB

# open: starts the app, and records its version and the environment it would
# inherit. The new build fails to open when the test holds a "wont-open" file,
# and exits at once when it holds a "crashes" file.
cat > "$stubs/open" <<STUB
#!/bin/bash
[ "\$#" = 1 ] || exit 64
cat "\$1/Version" >> "$test_root/opened"
env > "$test_root/open-environment"
if [ "\$(cat "\$1/Version")" = new ]; then
  [ ! -e "$test_root/wont-open" ] || exit 1
  [ ! -e "$test_root/crashes" ] || exit 0
fi
(exec -a "\$1/Contents/MacOS/Ottam" sleep 120) > /dev/null 2>&1 < /dev/null &
echo "\$!" >> "$test_root/relaunched"
STUB

cat > "$checkout/scripts/build-app.sh" <<STUB
#!/bin/bash
[ "\$1 \$2" = "--release --output-root" ] || exit 64
touch "$test_root/built"
[ ! -e "$test_root/app-pid" ] || kill -0 "\$(cat "$test_root/app-pid")" || exit 65
mkdir -p "\$3/Ottam.app"
echo new > "\$3/Ottam.app/Version"
printf '%s' "\${FAKE_SIGNER-$development}" > "\$3/Ottam.app/Signer"
[ "\${FAKE_BUILD:-}" != interrupted ] || kill -INT "\$PPID"
[ -z "\${FAKE_BUILD:-}" ]
STUB
chmod +x "$stubs"/* "$checkout/scripts/build-app.sh"

cp "$repo_root/scripts/install-local.sh" "$checkout/scripts/"
# The real helper with its waits cut to a second.
sed -E 's/^(ORPHAN_GRACE|HELPER_TIMEOUT|SETTLE_TIME) = [0-9]+/\1 = 1/' \
  "$repo_root/scripts/lib/swap_installed_app.py" > "$checkout/scripts/lib/swap_installed_app.py"
[ "$(grep -c ' = 1 ' "$checkout/scripts/lib/swap_installed_app.py")" = 3 ] || fail "the helper's waits moved"
echo .build/ > "$checkout/.gitignore"
git -C "$checkout" init --quiet --initial-branch=main
git -C "$checkout" add .
git -C "$checkout" -c user.name=Test -c user.email=test@example.com -c commit.gpgsign=false \
  commit --quiet --no-verify -m fixture

# --- helpers

# Installs an old app signed by $1 and starts it.
reset() {
  stop_apps
  rm -rf "$apps" "$test_root"/{built,opened,open-environment,quit-pids,relaunched,wont-open,crashes}
  mkdir -p "$app"
  echo old > "$app/Version"
  printf '%s' "${1-$development}" > "$app/Signer"
  (exec -a "$app/Contents/MacOS/Ottam" sleep 120) &
  app_pid="$!"
  disown "$app_pid"
  echo "$app_pid" > "$test_root/app-pid"
}

# run <status> <text in the output> [VAR=value ...] [-- option ...]
run() {
  local expected="$1" text="$2" status=0 environment=()
  shift 2
  while [ "$#" -gt 0 ] && [ "$1" != -- ]; do environment+=("$1"); shift; done
  [ "$#" = 0 ] || shift
  env -u OTTAM_CODESIGN_IDENTITY PATH="$stubs:$PATH" OTTAM_INSTALL_DIR="$apps" OTTAM_HOME=/leaked \
    "${environment[@]+"${environment[@]}"}" "$checkout/scripts/install-local.sh" "$@" \
    > "$test_root/output.log" 2>&1 < "${answer:-/dev/null}" || status="$?"
  [ "$status" = "$expected" ] || fail "expected status $expected, got $status"
  [ -z "$text" ] || grep -Fq -- "$text" "$test_root/output.log" || fail "the output doesn't mention <$text>"
}

assert_untouched() {
  [ "$(cat "$app/Version")" = old ] || fail "the installed app changed"
  kill -0 "$app_pid" 2>/dev/null || fail "the running app was quit"
  [ ! -e "$test_root/quit-pids" ] || fail "the running app was asked to quit"
  assert_clean
}

# Starts the installer in a process group of its own, as a terminal would.
start_in_terminal() {
  set -m
  env PATH="$stubs:$PATH" OTTAM_INSTALL_DIR="$apps" "$@" \
    /bin/bash -c 'echo "$$" > "$1"; exec "$2"' _ "$test_root/group" "$checkout/scripts/install-local.sh" \
    > "$test_root/output.log" 2>&1 < /dev/null &
  installer="$!"
  set +m
}

# Waits up to 10 seconds for a command to succeed.
eventually() {
  local _
  for _ in {1..100}; do
    ! "$@" 2>/dev/null || return 0
    sleep 0.1
  done
  fail "timed out waiting for: $*"
}

assert_clean_quietly() {
  [ "$(ls -A "$apps")" = Ottam.app ]
}

assert_clean() {
  assert_clean_quietly || fail "left files behind: $(ls -A "$apps")"
}

# --- cases

# The running app survives the build, is the only process quit, and comes back
# as the new build with none of this shell's variables.
reset
run 0 "Installed $app"
[ "$(cat "$app/Version")" = new ] || fail "the new app isn't installed"
[ "$(cat "$test_root/quit-pids")" = "$app_pid" ] || fail "quit the wrong process"
[ "$(cat "$test_root/opened")" = new ] || fail "didn't relaunch the new app once"
! grep -q '^OTTAM_' "$test_root/open-environment" || fail "OTTAM_* variables reached the app"
grep -Fq "Signed by: $development" "$test_root/output.log" || fail "didn't report the signer"
assert_clean

# From a terminal inside Ottam: quitting kills the script, not the install.
reset
start_in_terminal FAKE_QUIT=terminal
! wait "$installer" 2>/dev/null || fail "the installer outlived its terminal; the detached swap is untested"
eventually test -e "$test_root/opened"
eventually assert_clean_quietly
[ "$(cat "$app/Version") $(cat "$test_root/opened")" = "new new" ] || fail "the install died with its terminal"

# While Ottam asks about working agents, Ctrl+C cancels the install, and so
# does losing the terminal. Either way the app keeps running.
reset
start_in_terminal FAKE_QUIT=refused
eventually test -e "$test_root/quit-pids"
sleep 0.5
kill -INT -- "-$(cat "$test_root/group")"
! wait "$installer" 2>/dev/null || fail "a cancelled install succeeded"
grep -Fq "Cancelled; nothing was installed" "$test_root/output.log" || fail "didn't say it was cancelled"
rm "$test_root/quit-pids"
assert_untouched
start_in_terminal FAKE_QUIT=refused
eventually test -e "$test_root/quit-pids"
kill -KILL -- "-$(cat "$test_root/group")"
wait "$installer" 2>/dev/null || true
eventually assert_clean_quietly
rm "$test_root/quit-pids"
assert_untouched

# Nothing that fails before the swap touches the running app.
reset
run 1 "" FAKE_BUILD=failed
assert_untouched
run 130 "" FAKE_BUILD=interrupted
assert_untouched
run 1 "" FAKE_INVALID=1
assert_untouched
run 1 "Refusing an ad-hoc signature" FAKE_SIGNER=
assert_untouched
run 1 "Couldn't ask Ottam to quit" FAKE_QUIT=unsent
assert_untouched

# A signer that would reset macOS permissions asks first, before the quit.
reset "$developer_id"
run 1 "OTTAM_CODESIGN_IDENTITY=\"$developer_id\""
assert_untouched
echo y > "$test_root/yes"
answer="$test_root/yes" run 0 "resets Ottam's macOS permissions"
[ "$(cat "$app/Version")" = new ] || fail "a confirmed install didn't happen"
reset
answer="$test_root/yes" run 0 "Signed by: ad hoc" FAKE_SIGNER= -- --allow-adhoc

# Failures after the quit leave the old app installed and running again.
reset
run 1 "the old one is still installed" FAKE_QUIT=locked
chmod u+w "$apps"
rm -rf "$apps"/.Ottam.app.installing.*
[ "$(cat "$app/Version") $(cat "$test_root/opened")" = "old old" ] || fail "a failed swap lost the old app"
for failure in wont-open crashes; do
  reset
  touch "$test_root/$failure"
  run 1 "the old one is back"
  [ "$(cat "$app/Version")" = old ] || fail "a new app that $failure stayed installed"
  [ "$(tail -n 1 "$test_root/opened")" = old ] || fail "the old app wasn't reopened"
  assert_clean
done
# ottam-core outliving the app holds its lock, so the swap doesn't go ahead.
reset
(exec -a "$app/Contents/MacOS/ottam-core" sleep 120) &
core_pid="$!"
disown "$core_pid"
echo "$core_pid" > "$test_root/relaunched"
run 1 "Ottam is still running (pid $core_pid)"
[ "$(cat "$app/Version") $(cat "$test_root/opened")" = "old old" ] || fail "swapped under a running core"
assert_clean

# A first install has nothing to quit and opens nothing.
reset
kill "$app_pid"
rm -rf "$app" "$test_root/app-pid"
run 0 "Installed $app"
[ ! -e "$test_root/opened" ] || fail "opened an app that wasn't running"
assert_clean

# Only a clean main checkout, unless asked; refused before the build.
reset
touch "$checkout/untracked"
run 1 "uncommitted changes"
rm "$checkout/untracked"
git -C "$checkout" checkout --quiet -b feature
run 1 "isn't on main"
[ ! -e "$test_root/built" ] || fail "built before refusing the checkout"
assert_untouched
run 0 "Installed $app" -- --any-checkout

echo "install-local: passed"
