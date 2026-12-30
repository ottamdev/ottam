#!/usr/bin/env bash
set -euo pipefail

# No selectors runs the full CI gate. Selectors run only ottam-core tests.
selector= target= filter=
rust_only=0
while (( $# )); do
  case "$1" in
    --help|-h)
      echo 'Usage: test-rust-core.sh [--lib | --test <target>] [--filter <pattern>]'
      echo '--rust-only runs the full portable gate without Swift integration (CI/Linux).'
      echo 'Without selectors: full gate. --filter alone implies --lib.'
      echo 'Examples: --test chat_storage; --lib --filter storage'
      echo 'Set OTTAM_TEST_VERBOSE=1 to restore Cargo output.'
      exit 0 ;;
    --rust-only) rust_only=1; shift ;;
    --lib)
      [[ -z "$selector" ]] || { echo 'Conflicting test selectors' >&2; exit 64; }
      selector=lib; shift ;;
    --test|--filter)
      [[ $# -ge 2 && -n "$2" && "$2" != -* ]] || { echo "Missing value for $1" >&2; exit 64; }
      if [[ "$1" == --test ]]; then
        [[ -z "$selector" ]] || { echo 'Conflicting test selectors' >&2; exit 64; }
        selector=test; target="$2"
      else
        [[ -z "$filter" ]] || { echo 'Duplicate filter' >&2; exit 64; }
        filter="$2"
      fi
      shift 2 ;;
    *) echo "Unknown argument: $1" >&2; exit 64 ;;
  esac
done
if [[ "$rust_only" == 1 && -n "$selector$filter" ]]; then
  echo '--rust-only cannot be combined with test selectors' >&2
  exit 64
fi
# Bash 3.2 under nounset cannot expand an empty array: use conditional expansion.
quiet=()
[[ "${OTTAM_TEST_VERBOSE:-0}" == 1 ]] || quiet=(--quiet)
# Capture each test invocation so failures remain intact and successful workspace
# invocations can report one aggregate result instead of anonymous harness rows.
# Every invocation, stdout and stderr, is also appended to a log that outlives
# the run.
test_log="$(mktemp "${TMPDIR:-/tmp}/ottam-rust-tests.XXXXXX")"
last_log="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.build/test-rust-core-last.log"
mkdir -p "${last_log%/*}"
: > "$last_log"
trap 'rm -f "$test_log"; echo "test-rust-core.sh: full log: .build/test-rust-core-last.log" >&2' EXIT
cargo_test() {
  local label="$1" status=0
  shift
  if [[ "${OTTAM_TEST_VERBOSE:-0}" == 1 ]]; then
    cargo test "$@" 2>&1 | tee "$test_log" || status=$?
  else
    cargo test --quiet "$@" > "$test_log" 2>&1 || status=$?
  fi
  if (( status == 0 )); then
    printf '== %s\n' "$label" >> "$last_log"
  else
    printf '== %s (failed)\n' "$label" >> "$last_log"
  fi
  cat "$test_log" >> "$last_log"
  if (( status != 0 )); then
    if [[ "${OTTAM_TEST_VERBOSE:-0}" != 1 ]]; then
      printf 'FAIL  %s\n' "$label" >&2
      cat "$test_log" >&2
    fi
    return "$status"
  fi
  # A filter that matches nothing is a typo, not a pass.
  if [[ -n "$filter" ]] &&
     awk '/^test result: ok[.] / { n += $4 + $8 } END { exit n > 0 }' "$test_log"; then
    printf "FAIL  %s: 0 tests matched filter '%s'\n" "$label" "$filter" >&2
    return 1
  fi
  [[ "${OTTAM_TEST_VERBOSE:-0}" != 1 ]] || return 0
  awk -v label="$label" '
    /^running [0-9]+ tests?$/ { next }
    /^[.i]+([[:space:]]+[0-9]+\/[0-9]+)?$/ { next }
    /^test result: ok[.] / {
      summaries++; passed += $4; ignored += $8; filtered += $12
      duration = $0; sub(/^.*finished in /, "", duration); seconds += duration + 0
      next
    }
    NF { print }
    END {
      if (summaries) {
        printf "PASS  %s: %d passed", label, passed
        if (ignored) printf ", %d ignored", ignored
        if (filtered) printf ", %d filtered out", filtered
        printf " (%.2fs)\n", seconds
      }
    }
  ' "$test_log"
}
cd "$(dirname "${BASH_SOURCE[0]}")/../backend"
../scripts/prune-rust-target.sh
# Cargo resolves features per selection, so every test selection here resolves
# the whole workspace's and shares one build of Core and its dependencies (see
# docs/operations/rust-targets.md). `--lib` cannot narrow `--workspace` to
# Core, so Core is selected with the crates that have no library: they add
# their features and no tests.
core_lib=(-p ottam-core)
for manifest in crates/*/Cargo.toml; do
  crate="${manifest%/Cargo.toml}"
  [[ ! -f "$manifest" || -f "$crate/src/lib.rs" ]] || core_lib+=(-p "${crate##*/}")
done
# Sets `package` to the one crate holding an integration test. `--workspace
# --test` runs every test of that name, so a name must be unique.
find_test_package() {
  local name="$1" file found=()
  for file in crates/*/tests/"$name".rs; do
    [[ ! -f "$file" ]] || found+=("$file")
  done
  case "${#found[@]}" in
    1) package="${found[0]#crates/}"; package="${package%%/*}" ;;
    0) echo "No integration test named '$name' in backend/crates/*/tests" >&2; exit 64 ;;
    *) echo "Integration test '$name' is in more than one crate; rename one: ${found[*]}" >&2; exit 64 ;;
  esac
}
resolved_features() {
  cargo tree --quiet --locked "$@" -e normal,build,dev --prefix none -f '{p} [{f}]' |
    sed 's/ (\*)$//' | LC_ALL=C sort -u
}
# Fails when the library selection resolves a feature set the workspace does
# not, which would build Core and its dependents a second time.
check_test_features() {
  local library workspace extra
  library="$(resolved_features "${core_lib[@]}")"
  workspace="$(resolved_features --workspace)"
  extra="$(LC_ALL=C comm -23 <(printf '%s\n' "$library") <(printf '%s\n' "$workspace"))"
  if [[ -n "$extra" ]]; then
    echo 'Core library tests resolve other features than the workspace, so Core builds twice:' >&2
    printf '%s\n' "$extra" >&2
    return 1
  fi
}
if [[ -n "$selector$filter" ]]; then
  # `--test chat_storage` is ottam-storage's; the library selector is always
  # Core's.
  package=ottam-core
  [[ "$selector" != test ]] || find_test_package "$target"
  # Only Core's tests spawn the fixture agents; its MCP upstream tests spawn
  # the fixture server from the library too. Storage runs build neither.
  if [[ "$package" == ottam-core ]]; then
    fixtures=(--bin ottam-test-mcp)
    [[ "$selector" != test ]] || fixtures+=(--bin ottam-test-acp)
    cargo build ${quiet[@]+"${quiet[@]}"} --workspace "${fixtures[@]}"
  fi
  if [[ "$selector" == test ]]; then
    args=(--workspace --test "$target")
  else
    args=("${core_lib[@]}" --lib)
  fi
  [[ -z "$filter" ]] || args+=("$filter")
  args+=(--)
  [[ "$target" != jsonl_protocol ]] || args+=(--test-threads=4)
  cargo_test "$package / ${target:-library}${filter:+ [filter: $filter]}" "${args[@]}"
  exit 0
fi
echo "Checks"
"../scripts/check-architecture-rules.sh"
"../scripts/check-diesel-schema.sh"
check_test_features
cargo build ${quiet[@]+"${quiet[@]}"} --workspace --bin ottam-test-acp --bin ottam-test-mcp
printf "\nTests\n"
cargo_test "workspace libraries and binaries" --workspace --lib --bins
for test_file in crates/*/tests/*.rs; do
  test_target="${test_file##*/}"
  test_target="${test_target%.rs}"
  find_test_package "$test_target"
  if [[ "$package" == "ottam-core" && "$test_target" == "jsonl_protocol" ]]; then
    continue
  fi
  cargo_test "$package / $test_target" --workspace --test "$test_target"
done
cargo_test "ottam-core / jsonl_protocol" --workspace --test jsonl_protocol -- --test-threads=4
cargo_test "workspace doctests" --workspace --doc
printf "\nIntegration and lint\n"
cargo build ${quiet[@]+"${quiet[@]}"} -p ottam-core
if [[ "$rust_only" == 0 ]]; then
  OTTAM_BACKEND_CLIENT_INTEGRATION_CORE="$PWD/target/debug/ottam-core" \
  OTTAM_REPO_ROOT="$(cd .. && pwd)" \
    swift run ${quiet[@]+"${quiet[@]}"} --package-path ../app --scratch-path ../.build/swift OttamBackendClientTests
fi
cargo clippy ${quiet[@]+"${quiet[@]}"} --all-targets -- -D warnings
echo "PASS  Clippy"
