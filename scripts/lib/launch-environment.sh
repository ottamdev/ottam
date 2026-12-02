# Bundle launch environment (Info.plist LSEnvironment) for build-app.sh --env.
# LaunchServices applies it on every launch, including relaunches macOS starts
# itself (Screen Recording's Quit & Reopen), which `open --env` can't reach.

# Succeeds when every argument is KEY=VALUE with a shell-style key.
launch_environment_is_valid() {
  local entry
  for entry in "$@"; do
    if ! [[ "$entry" =~ ^[A-Za-z_][A-Za-z0-9_]*= ]]; then
      echo "Invalid --env entry (expected KEY=VALUE): $entry" >&2
      return 1
    fi
  done
}

# write_launch_environment <Info.plist> KEY=VALUE...
# Replaces LSEnvironment with exactly these entries. Call before signing: the
# signature seals Info.plist.
write_launch_environment() {
  local plist="$1" entry
  shift
  plutil -replace LSEnvironment -dictionary "$plist"
  for entry in "$@"; do
    plutil -replace "LSEnvironment.${entry%%=*}" -string "${entry#*=}" "$plist"
  done
}
