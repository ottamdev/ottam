#!/usr/bin/env bash
# Migrations are append-only once committed. Diesel records only a migration's
# version, so a home that already ran one never sees a later edit to it, and
# its schema silently drifts from schema.rs. Add a new migration instead.
#
#   check-migrations.sh --staged      staged changes against HEAD (pre-commit)
#   check-migrations.sh BASE HEAD     HEAD against its merge base with BASE (CI)
#
# Pre-commit is strict because this checkout's own home may already have run a
# migration it committed. CI compares the whole range, so a pull request may
# keep fixing a migration it adds, while a hook bypass that edits one the base
# already has is still caught.
#
# OTTAM_ALLOW_MIGRATION_EDIT=1 skips the check for an approved reset.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# Each migration history: its root, then the root it moved from. A move keeps
# every migration's path below the root, and so its version, and its bytes.
HISTORIES=(
  "backend/crates/ottam-storage/migrations backend/crates/ottam-core/migrations"
  "backend/crates/ottam-storage/src/payload/migrations backend/crates/ottam-core/src/storage/payload/migrations"
)
DIRECTORIES=()
for history in "${HISTORIES[@]}"; do
  read -r current previous <<<"$history"
  DIRECTORIES+=("$current" "$previous")
done

usage() {
  echo "usage: $0 --staged | $0 BASE HEAD" >&2
  exit 2
}

violations=()

# The blob at `path` in `tree` (a commit, or empty for the index), or nothing.
blob() {
  git rev-parse -q --verify "$1:$2" 2>/dev/null || true
}

# A change is allowed when it adds a file to a migration directory that did
# not exist in the parent under either root, or when it moves a file between
# a history's roots unchanged: the same path below the root, the same bytes.
check_change() {
  local parent="$1" target="$2" status="$3" path="$4" where="$5"
  local history current previous root other relative
  for history in "${HISTORIES[@]}"; do
    read -r current previous <<<"$history"
    if [[ "$path" == "$current/"* ]]; then
      root="$current" other="$previous"
    elif [[ "$path" == "$previous/"* ]]; then
      root="$previous" other="$current"
    else
      continue
    fi
    relative="${path#"$root"/}"
    case "$status" in
      A)
        # Arrived from the other root: allowed only byte for byte.
        if [[ -n "$(blob "$parent" "$other/$relative")" ]]; then
          [[ "$(blob "$target" "$path")" == "$(blob "$parent" "$other/$relative")" ]] && return
        elif ! git cat-file -e "$parent:$current/${relative%/*}" 2>/dev/null \
          && ! git cat-file -e "$parent:$previous/${relative%/*}" 2>/dev/null; then
          return
        fi
        ;;
      D)
        # Left for the other root: allowed only if it arrived there unchanged.
        if [[ -n "$(blob "$target" "$other/$relative")" ]] \
          && [[ "$(blob "$target" "$other/$relative")" == "$(blob "$parent" "$path")" ]]; then
          return
        fi
        ;;
    esac
    break
  done
  violations+=("$where: $status $path")
}

case "${1:-}" in
  --staged)
    [[ $# -eq 1 ]] || usage
    git rev-parse --verify -q HEAD >/dev/null || exit 0
    while IFS=$'\t' read -r status path; do
      check_change HEAD "" "$status" "$path" "staged"
    done < <(git diff --cached --name-status --no-renames -- "${DIRECTORIES[@]}")
    ;;
  "")
    usage
    ;;
  *)
    [[ $# -eq 2 ]] || usage
    base="$(git merge-base "$1" "$2")"
    changes="$(git diff --name-status --no-renames "$base" "$2" -- "${DIRECTORIES[@]}")"
    while IFS=$'\t' read -r status path; do
      [[ -n "$status" ]] || continue
      check_change "$base" "$2" "$status" "$path" "$(git rev-parse --short "$base")..$(git rev-parse --short "$2")"
    done <<<"$changes"
    ;;
esac

if (( ${#violations[@]} == 0 )); then
  exit 0
fi
if [[ "${OTTAM_ALLOW_MIGRATION_EDIT:-}" == 1 ]]; then
  echo "check-migrations: OTTAM_ALLOW_MIGRATION_EDIT=1, allowing:" >&2
  printf '  %s\n' "${violations[@]}" >&2
  exit 0
fi
echo "check-migrations: committed migrations are append-only." >&2
printf '  %s\n' "${violations[@]}" >&2
cat >&2 <<'EOF'
A home that already ran a migration never runs it again, so an edit leaves
that home's schema behind schema.rs. Add a new migration instead. For an
explicitly approved reset, set OTTAM_ALLOW_MIGRATION_EDIT=1.
EOF
exit 1
