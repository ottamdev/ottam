#!/usr/bin/env bash
# Release version rules. A version is YY.M.N: the two-digit UTC year and month
# of the cut, then a counter of releases within that month. No part has a
# leading zero, because Cargo requires valid semver.
#
# Only the cut reads the date. Everything after it reads the tag, so a rerun
# that crosses a month boundary keeps its version.

release_version_is_valid() {
  [[ "${1:-}" =~ ^[1-9][0-9]\.([1-9]|1[0-2])\.(0|[1-9][0-9]*)$ ]]
}

# An edge build is YY.M.N.B: the Cargo version on main, then main's commit
# count. Sparkle orders it after release YY.M.N and before the next one. A
# semver pre-release can't do that: Sparkle ignores everything after a dash.
release_edge_version_is_valid() {
  [[ "${1:-}" =~ ^(.+)\.[1-9][0-9]*$ ]] && release_version_is_valid "${BASH_REMATCH[1]}"
}

# Prints what people see for version $1 built from commit $2: a release as it
# is, an edge build as "YY.M.N (B, commit)".
release_display_version() {
  if release_edge_version_is_valid "$1"; then
    echo "${1%.*} (${1##*.}, $2)"
  else
    echo "$1"
  fi
}

# Prints the edge version of commit $2 in the repository at $1. Fails in a
# shallow clone, where the commit count is wrong.
release_edge_version() {
  local count version
  [ "$(git -C "$1" rev-parse --is-shallow-repository)" = false ] || return 1
  count="$(git -C "$1" rev-list --count "$2")" || return 1
  version="$(release_cargo_version <(git -C "$1" show "$2:backend/Cargo.toml")).$count"
  release_edge_version_is_valid "$version" || return 1
  echo "$version"
}

# Succeeds when version $1 is strictly higher than version $2. A release is
# build 0 of its version.
release_version_is_newer() {
  local a_year a_month a_count a_build b_year b_month b_count b_build
  IFS=. read -r a_year a_month a_count a_build <<< "$1"
  IFS=. read -r b_year b_month b_count b_build <<< "$2"
  [ "$a_year" -gt "$b_year" ] && return 0
  [ "$a_year" -lt "$b_year" ] && return 1
  [ "$a_month" -gt "$b_month" ] && return 0
  [ "$a_month" -lt "$b_month" ] && return 1
  [ "$a_count" -gt "$b_count" ] && return 0
  [ "$a_count" -lt "$b_count" ] && return 1
  [ "${a_build:-0}" -gt "${b_build:-0}" ]
}

# Prints the version a release cut on UTC date $1 (YYYY-MM-DD) gets, given the
# repository's tags as the remaining arguments. Tags that aren't release tags
# are ignored.
release_next_version() {
  local date="${1:-}"
  if ! [[ "$date" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
    echo "Invalid release date: $date" >&2
    return 64
  fi
  shift

  local year="${date:2:2}" month
  month="$((10#${date:5:2}))"
  local prefix="$year.$month." count=-1 latest="" tag version part
  for tag in "$@"; do
    version="${tag#v}"
    [ "$version" != "$tag" ] || continue
    release_version_is_valid "$version" || continue
    if [ -z "$latest" ] || release_version_is_newer "$version" "$latest"; then
      latest="$version"
    fi
    case "$version" in
      "$prefix"*)
        part="${version#"$prefix"}"
        [ "$part" -le "$count" ] || count="$part"
        ;;
    esac
  done

  local next="$year.$month.$((count + 1))"
  if ! release_version_is_valid "$next"; then
    echo "Release date $date does not produce a valid version: $next" >&2
    return 65
  fi
  if [ -n "$latest" ] && ! release_version_is_newer "$next" "$latest"; then
    echo "Next version $next is not newer than v$latest; check the system clock." >&2
    return 65
  fi
  echo "$next"
}

# Prints the version in the [workspace.package] table of the Cargo.toml at $1.
release_cargo_version() {
  awk '
    /^\[/ { in_table = ($0 == "[workspace.package]"); next }
    in_table && /^version[[:space:]]*=/ {
      value = $0
      sub(/^[^"]*"/, "", value)
      sub(/".*$/, "", value)
      print value
      exit
    }
  ' "$1"
}
