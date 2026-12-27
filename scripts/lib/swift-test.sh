# Run `swift test` on one package and judge the run by its output, not only by
# its exit status. Source lib/xcode-developer-dir.sh first.
#
#   run_swift_tests <name> <package path> <scratch path> [swift test options]
#
# <name> is the calling script without .sh: it prefixes messages and names the
# full log, .build/<name>-last.log. --verbose prints every line.
run_swift_tests() {
  local name="$1" package="$2" scratch="$3" verbose=0 status arg
  local started finished tests
  local args=()
  shift 3
  for arg in "$@"; do
    if [[ "$arg" == --verbose ]]; then verbose=1; else args+=("$arg"); fi
  done

  # The exit status alone is not a verdict. A test that tears the process down
  # mid-run (see docs, `userScrollControlsPinning`) leaves `swift test`
  # reporting 0 with the run unfinished and the summary line missing, so a
  # suite with real failures looks green. Keep the output and insist on a
  # summary from every test target: each runs, and reports, on its own.
  swift_test_log="$(mktemp "${TMPDIR:-/tmp}/ottam-$name.XXXXXX")"
  trap 'rm -f "$swift_test_log"' EXIT

  set +e
  swift test \
    --package-path "$package" \
    --scratch-path "$scratch" \
    -Xswiftc -warnings-as-errors \
    ${args[@]+"${args[@]}"} 2>&1 | tee "$swift_test_log" | awk -v verbose="$verbose" '
    function emit(line) { print line; fflush() }
    verbose { emit($0); next }
    # Parameterized test starts can contain newlines inside argument values.
    /^◇ Test case / { pending = $0; if ($0 ~ /started[.]$/) pending = ""; next }
    pending != "" {
      if ($0 ~ /^(◇|✔|✘|warning:|error:)/) { emit(pending); pending = "" }
      else { pending = pending "\n" $0; if ($0 ~ /started[.]$/) pending = ""; next }
    }
    /^(◇|✔) (Test|Suite) / && /(started[.]|passed.*[.])$/ && !/Test run / { next }
    { emit($0) }
    END { if (pending != "") emit(pending) }
  '
  status=${PIPESTATUS[0]}
  set -e

  # grep -c prints 0 and exits 1 when nothing matches.
  started="$(grep -c 'Test run started' "$swift_test_log" || true)"
  finished="$(grep -cE 'Test run with .* (passed|failed)' "$swift_test_log" || true)"
  if (( finished < started )); then
    echo >&2
    echo "$name.sh: $started test targets started but $finished reported a summary — one died" >&2
    echo "partway through. Whatever status swift test returned ($status) is meaningless;" >&2
    echo "the rest of that target's tests did not run." >&2
    status=70
  fi

  # `swift test` that runs nothing exits 0; neither a filter typo nor a package
  # that lost its tests may look green. Count across targets, because a filter
  # can match in only one.
  if (( status == 0 )); then
    tests="$(sed -nE 's/.*Test run with ([0-9]+) tests? .*/\1/p' "$swift_test_log" |
      awk '{ total += $1 } END { print total + 0 }')"
    if (( tests == 0 )); then
      if [[ " ${args[*]-} " == *" --filter "* ]]; then
        echo "$name.sh: 0 tests matched the filter" >&2
      else
        echo "$name.sh: no tests ran" >&2
      fi
      status=65
    fi
  fi

  mkdir -p .build
  cp "$swift_test_log" ".build/$name-last.log"
  echo "$name.sh: full log: .build/$name-last.log" >&2
  if (( status != 0 )); then
    tail -n 60 "$swift_test_log" >&2
  fi
  return "$status"
}
