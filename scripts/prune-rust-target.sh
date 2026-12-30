#!/usr/bin/env bash
set -euo pipefail

# Cargo never deletes stale artifacts: every dependency, feature, flag, or
# toolchain change writes new hashed copies beside the old ones, so a checkout
# that switches branches grows its target dir without bound. Rust build entry
# points call this first. Past the cap it drops incremental data, oldest
# first, and cleans fully (a cold next build) only when that is not enough. It
# never touches a target another Cargo is building in. Policy:
# docs/operations/rust-targets.md.
#
#     OTTAM_RUST_TARGET_MAX_GB=40 ./scripts/prune-rust-target.sh [target-dir]
#
# The cap defaults to 20 GB, accepts decimals, and 0 disables pruning. The
# target is the one Cargo builds into: the argument when a caller passes
# Cargo `--target-dir`, else CARGO_TARGET_DIR, else backend/target. Only a
# malformed cap fails; a pruning problem is reported and the build goes on.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
max_gb="${OTTAM_RUST_TARGET_MAX_GB:-20}"
target_dir="${1:-${CARGO_TARGET_DIR:-$ROOT_DIR/backend/target}}"

if ! awk -v n="$max_gb" 'BEGIN { exit !(n ~ /^[0-9]+([.][0-9]+)?$/) }'; then
  echo "OTTAM_RUST_TARGET_MAX_GB must be a number of GB, got '$max_gb'" >&2
  exit 64
fi
max_kb="$(awk -v gb="$max_gb" 'BEGIN { printf "%d", gb * 1048576 }')"
if (( max_kb == 0 )) || [[ ! -d "$target_dir" ]]; then
  exit 0
fi

python3 "$ROOT_DIR/scripts/lib/prune_rust_target.py" "$target_dir" "$(( max_kb * 1024 ))" \
  || echo "prune-rust-target: pruning $target_dir failed (status $?); left it as it is" >&2
