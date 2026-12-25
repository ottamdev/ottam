"""Rust build benchmark contracts, driven by fake cargo, ps and pmset."""
from __future__ import annotations

import importlib.util
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace

PERFORMANCE = Path(__file__).resolve().parents[1] / "performance"
sys.path.insert(0, str(PERFORMANCE))

import rust_build_support as support  # noqa: E402

FAKE_CARGO = r'''#!/usr/bin/env python3
import os, sys
arguments = sys.argv[1:]
with open(os.environ["FAKE_CARGO_LOG"], "a") as log:
    log.write(" ".join(arguments) + "\n")
if arguments[:1] == ["-V"]:
    print("cargo 1.0.0-fake"); sys.exit(0)
if arguments[:1] == ["fetch"]:
    sys.exit(0)
target = os.environ["CARGO_TARGET_DIR"]
assert os.environ["CARGO_BUILD_BUILD_DIR"] == target
tests = os.environ.get("FAKE_TESTS", "git::tests::a diff::tests::b").split()
ignored = os.environ.get("FAKE_IGNORED", "").split()
harness = arguments[arguments.index("--") + 1:] if "--" in arguments else []
if "--list" in harness:
    for name in (ignored if "--ignored" in harness else tests):
        print(name + ": test")
    sys.exit(0)
if arguments[0] == "test" and "--no-run" not in arguments:
    failed = int(os.environ.get("FAKE_FAILED", "0"))
    passed = len(tests) - len(ignored) - failed
    print(f"test result: ok. {passed} passed; {failed} failed; {len(ignored)} ignored; 0 measured; "
          f"40 filtered out; finished in 0.25s")
    sys.exit(1 if failed else 0)
if os.environ.get("FAKE_CARGO_HANG") and arguments[0] == "build":
    import subprocess, time
    child = subprocess.Popen(["sleep", "60"])
    with open(os.environ["FAKE_CHILD_PID"], "w") as handle:
        handle.write(str(child.pid))
    time.sleep(60)
if os.environ.get("FAKE_LOCK_TARGET"):
    locked = os.path.join(target, "locked")
    os.makedirs(locked, exist_ok=True)
    open(os.path.join(locked, "file"), "w").close()
    os.chmod(locked, 0o500)
deps = os.path.join(target, "debug", "deps")
os.makedirs(deps, exist_ok=True)
archive = os.path.join(deps, "libottam_core-abc.rlib")
if not os.path.exists(archive):
    with open(archive, "wb") as handle:
        handle.write(b"x" * 65536)
    os.link(archive, os.path.join(target, "debug", "libottam_core.rlib"))
if "--timings" in arguments:
    timings = os.path.join(target, "cargo-timings")
    os.makedirs(timings, exist_ok=True)
    count = len(os.listdir(timings))
    with open(os.path.join(timings, f"cargo-timing-{count:04d}.html"), "w") as handle:
        handle.write("<html>" + " ".join(arguments) + "</html>")
'''

FAKE_RUSTC = "#!/bin/sh\necho 'rustc 1.0.0-fake'\necho 'host: fake'\n"
FAKE_PS = "#!/bin/sh\nprintf '%s\\n' \"${FAKE_PS_OUTPUT:-}\"\n"
# FAKE_POWER_SWITCH_AFTER=n reports battery from the n-th `pmset -g batt` on.
FAKE_PMSET = r'''#!/bin/sh
[ -z "${FAKE_PMSET_MISSING:-}" ] || exit 1
if [ "$2" = therm ]; then
  echo "Note: No thermal warning level has been recorded"
  [ -z "${FAKE_THERMAL_WARNING:-}" ] || echo "Thermal warning level set to 2."
  exit 0
fi
power="${FAKE_POWER:-AC Power}"
if [ -n "${FAKE_POWER_SWITCH_AFTER:-}" ]; then
  echo x >> "$FAKE_POWER_COUNTER"
  [ "$(wc -l < "$FAKE_POWER_COUNTER")" -lt "$FAKE_POWER_SWITCH_AFTER" ] || power="Battery Power"
fi
echo "Now drawing from '$power'"
'''


def executable(path: Path, text: str):
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def load_driver(path: Path):
    spec = importlib.util.spec_from_file_location("measure_rust_build", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class SupportTests(unittest.TestCase):
    def test_edit_replaces_the_previous_benchmark_edit(self):
        once = support.edit_text("fn main() {}", "git", 1)
        twice = support.edit_text(once, "git", 2)
        self.assertTrue(twice.startswith("fn main() {}\n" + support.EDIT_MARKER))
        self.assertEqual(twice.count(support.EDIT_MARKER), 1)
        self.assertIn("#[used]", twice)
        self.assertIn("static OTTAM_BENCHMARK_EDIT_GIT: u64 = 2;", twice)

    def test_every_compilation_after_an_edit_sees_exactly_that_edit(self):
        seen = dict(support.edits_seen(support.STEPS))
        self.assertEqual(seen["build-after-git-edit"], ["git"])
        self.assertEqual(seen["test-compile-after-git-edit"], ["git"])
        self.assertEqual(seen["test-compile-after-repeat-git-edit"], ["git"])
        self.assertEqual(seen["build-after-repeat-git-edit"], ["git"])
        self.assertEqual(seen["build-after-transport-edit"], ["transport"])
        self.assertEqual(seen["test-compile-after-transport-edit"], ["transport"])
        for name, edits in seen.items():
            self.assertLessEqual(len(edits), 1, name)

    def test_edits_and_selection_prefer_an_extracted_crate(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            core = root / "backend/crates/ottam-core/src"
            core.mkdir(parents=True)
            (core / "git.rs").write_text("pub fn a() {}\n")
            self.assertEqual(support.resolve_edit_path(directory, "git"), "backend/crates/ottam-core/src/git.rs")
            self.assertEqual(support.resolve_selection(directory, "git")["cargo_args"][1], "ottam-core")
            extracted = root / "backend/crates/ottam-git"
            (extracted / "src").mkdir(parents=True)
            (extracted / "Cargo.toml").write_text("")
            (extracted / "src/lib.rs").write_text("")
            self.assertEqual(support.resolve_edit_path(directory, "git"), "backend/crates/ottam-git/src/lib.rs")
            self.assertEqual(support.resolve_selection(directory, "git")["cargo_args"][1], "ottam-git")
            with self.assertRaises(FileNotFoundError):
                support.apply_edit(directory, "transport", 1)

    def test_edits_refuse_symlinks(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            outside = root / "other-checkout.rs"
            outside.write_text("pub fn other() {}\n")
            source = root / "source"
            core = source / "backend/crates/ottam-core/src"
            core.mkdir(parents=True)
            (core / "git.rs").symlink_to(outside)
            with self.assertRaises(ValueError):
                support.apply_edit(str(source), "git", 1)
            self.assertEqual(outside.read_text(), "pub fn other() {}\n")
            (core / "git.rs").unlink()
            (root / "elsewhere").mkdir()
            (root / "elsewhere/transport.rs").write_text("")
            (core / "server").symlink_to(root / "elsewhere")
            with self.assertRaises(ValueError):
                support.apply_edit(str(source), "transport", 1)
            self.assertEqual((root / "elsewhere/transport.rs").read_text(), "")

    def test_run_names_are_one_path_component(self):
        for name in ("split", "git-split_2", "v1.2"):
            self.assertTrue(support.safe_run_name(name), name)
        for name in ("../saved", "a/b", ".hidden", "..", "", "a..b", "-x"):
            self.assertFalse(support.safe_run_name(name), name)

    def test_build_settings_record_environment_config_and_wrappers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout = root / "checkout"
            (checkout / "backend/.cargo").mkdir(parents=True)
            (checkout / "backend/.cargo/config.toml").write_text("[alias]\nx = 'build'\n")
            home = root / "cargo-home"
            home.mkdir()
            environ = {"CARGO_BUILD_JOBS": "1", "PATH": "/bin", "CARGO_TARGET_DIR": "/elsewhere"}
            plain = support.build_settings(environ, str(checkout / "backend"), str(home), str(checkout))
            self.assertEqual(plain["environment"], {"CARGO_BUILD_JOBS": "1"})
            self.assertEqual(plain["checkoutCargoConfig"], ["backend/.cargo/config.toml"])
            self.assertEqual(plain["wrappers"], [])
            default = support.build_settings({}, str(checkout / "backend"), str(home), str(checkout))
            self.assertNotEqual(plain["SHA256"], default["SHA256"])
            (home / "config.toml").write_text("[build]\nrustc-wrapper = \"sccache\"\n")
            wrapped = support.build_settings({}, str(checkout / "backend"), str(home), str(checkout))
            self.assertEqual(len(wrapped["wrappers"]), 1)
            self.assertNotEqual(wrapped["SHA256"], default["SHA256"])
            environment = support.build_settings({"CARGO_BUILD_RUSTC_WRAPPER": "sccache"},
                                                 str(checkout / "backend"), str(root / "none"), str(checkout))
            self.assertEqual(environment["wrappers"], ["CARGO_BUILD_RUSTC_WRAPPER=sccache"])
            # Cargo reads only the extensionless file when both exist.
            (home / "config").write_text("[build]\njobs = 4\n")
            preferred = support.build_settings({}, str(checkout / "backend"), str(home), str(checkout))
            self.assertEqual(preferred["wrappers"], [])
            self.assertEqual(list(preferred["externalCargoConfigSHA256"]), [str(home / "config")])

    def test_credentials_are_never_recorded(self):
        environment = support.build_environment({
            "CARGO_REGISTRIES_PRIVATE_TOKEN": "secret-1", "CARGO_BUILD_TOKEN": "secret-2",
            "CARGO_PROFILE_DEV_PASSWORD": "secret-3", "CARGO_BUILD_JOBS": "4"})
        self.assertNotIn("secret", json.dumps(environment))
        self.assertEqual(environment, {"CARGO_BUILD_JOBS": "4", "CARGO_BUILD_TOKEN": support.REDACTED,
                                       "CARGO_PROFILE_DEV_PASSWORD": support.REDACTED})

    def test_config_scan_finds_every_wrapper_spelling_and_includes(self):
        for text in ('[build]\n"rustc-wrapper" = "sccache"\n',
                     "[build]\n'rustc-workspace-wrapper' = 'sccache'\n",
                     'build.rustc-wrapper = "sccache"\n',
                     'build = { jobs = 2, rustc-wrapper = "sccache" }\n',
                     '[build]\nrustc-wrapper = "sccache" # cache\n'):
            with self.subTest(text=text):
                self.assertEqual(len(support.config_problems(text)[0]), 1)
        for text in ('[build]\nrustc-wrapper = ""\n', '# rustc-wrapper = "sccache"\n',
                     '[env]\nNOTE = "see rustc-wrapper docs # here"\n'):
            with self.subTest(text=text):
                self.assertEqual(support.config_problems(text), ([], []))
        for text in ('include = "shared.toml"\n', 'include = ["a.toml"]\n', '[[include]]\npath = "a.toml"\n',
                     '"include" = "a.toml"\n'):
            with self.subTest(text=text):
                self.assertEqual(len(support.config_problems(text)[1]), 1)

    def test_disk_usage_counts_hard_links_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "debug/deps").mkdir(parents=True)
            (root / "debug/deps/libx.rlib").write_bytes(b"x" * 100_000)
            os.link(root / "debug/deps/libx.rlib", root / "debug/libx.rlib")
            usage = support.disk_usage(directory)
            self.assertEqual(usage["files"], 1)
            self.assertEqual(usage["hardLinksSkipped"], 1)
            self.assertGreaterEqual(usage["apparentBytes"], 100_000)
            self.assertLess(usage["apparentBytes"], 200_000)
            self.assertEqual(list(usage["byChild"]), ["debug"])

    def test_test_names_and_results(self):
        listed = "git::tests::b: test\nnoise\ndiff::tests::a: test\n2 tests, 0 benchmarks\n"
        self.assertEqual(support.parse_test_list(listed), ["diff::tests::a", "git::tests::b"])
        self.assertEqual(support.normalize_names(["git::tests::a", "tests::b"], ["git::"]),
                         ["tests::a", "tests::b"])
        output = ("test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 9 filtered out; finished in 0.50s\n"
                  "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s\n")
        results = support.parse_test_results(output)
        self.assertEqual((results["passed"], results["ignored"], results["binaries"]), (5, 1, 2))
        self.assertEqual(results["harnessSeconds"], 0.75)
        self.assertEqual(support.test_args({"cargo_args": ["-p", "x"], "filters": []}), ["-p", "x"])

    def test_material_change_needs_threshold_and_disjoint_ranges(self):
        base = support.stats([10.0, 10.5, 11.0])
        self.assertTrue(support.compare(base, support.stats([8.0, 8.2, 8.4]))["material"])
        self.assertFalse(support.compare(base, support.stats([8.0, 8.2, 10.6]))["material"])
        self.assertFalse(support.compare(base, support.stats([9.8, 9.9, 9.95]))["material"])
        self.assertTrue(support.stats([1.0, 2.0, 1.5])["noisy"])


def synthetic_trial(directory: Path, run: str, variant: str, pair: int, seconds: float, **fields) -> Path:
    summary = {
        "methodVersion": support.METHOD_VERSION, "trialId": f"{run}-id", "invocationId": "invocation-1",
        "run": run, "runPrefix": "s",
        "variant": variant, "pair": pair, "valid": True, "invalidReasons": [],
        "revision": {"commit": variant}, "toolchain": {"rustcVerbose": "rustc"},
        "machine": {"identitySHA256": "m"}, "profile": "dev", "mixed": False,
        "selection": {"name": "git", "normalizedTestNamesSHA256": "t", "normalizedIgnoredTestNamesSHA256": "i"},
        "buildSettings": {"SHA256": "b"},
        "steps": {"build-fresh": {"wallSeconds": seconds, "cpuSeconds": seconds * 4}},
    }
    summary.update(fields)
    path = directory / run
    path.mkdir()
    (path / "summary.json").write_text(json.dumps(summary))
    return path


class SummarizerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)

    def tearDown(self):
        self.temporary.cleanup()

    def summarize(self, *directories):
        result = subprocess.run([sys.executable, str(PERFORMANCE / "summarize-rust-builds.py"),
                                 *map(str, directories)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_repeating_one_directory_counts_once(self):
        base = synthetic_trial(self.root, "s-baseline-1", "baseline", 1, 10.0)
        feature = synthetic_trial(self.root, "s-feature-1", "feature", 1, 5.0)
        report = self.summarize(base, base, base, feature, feature, feature)
        self.assertEqual(report["duplicatesIgnored"], ["s-baseline-1", "s-baseline-1", "s-feature-1", "s-feature-1"])
        self.assertFalse(report["comparison"]["complete"])
        self.assertIn("1 matched pairs with both sides valid, needs 3", report["comparison"]["problems"])

    def test_only_matched_pairs_are_compared(self):
        runs = []
        for pair in range(1, 6):
            runs.append(synthetic_trial(self.root, f"s-baseline-{pair}", "baseline", pair, 10.0,
                                        valid=pair <= 3))
            runs.append(synthetic_trial(self.root, f"s-feature-{pair}", "feature", pair, 5.0, valid=pair >= 3))
        report = self.summarize(*runs)
        self.assertEqual(report["comparison"]["matchedPairs"], [3])
        self.assertFalse(report["comparison"]["complete"])
        self.assertEqual(report["comparison"]["unmatchedTrials"],
                         ["s-baseline-1", "s-baseline-2", "s-feature-4", "s-feature-5"])

    def test_complete_comparison_over_three_matched_pairs(self):
        runs = []
        for pair, (base, feature) in enumerate([(10.0, 5.0), (10.5, 5.2), (11.0, 5.1)], start=1):
            runs.append(synthetic_trial(self.root, f"s-baseline-{pair}", "baseline", pair, base))
            runs.append(synthetic_trial(self.root, f"s-feature-{pair}", "feature", pair, feature))
        comparison = self.summarize(*runs)["comparison"]
        self.assertTrue(comparison["complete"], comparison["problems"])
        self.assertEqual(comparison["materialChanges"], ["build-fresh.cpuSeconds", "build-fresh.wallSeconds"])

    def test_pairs_never_cross_invocations(self):
        first, second = self.root / "first", self.root / "second"
        first.mkdir()
        second.mkdir()
        runs = []
        for pair in range(1, 4):
            runs.append(synthetic_trial(first, f"s-baseline-{pair}", "baseline", pair, 10.0))
            runs.append(synthetic_trial(second, f"s-feature-{pair}", "feature", pair, 5.0,
                                        invocationId="invocation-2", trialId=f"second-{pair}"))
        comparison = self.summarize(*runs)["comparison"]
        self.assertFalse(comparison["complete"])
        self.assertEqual(comparison["matchedPairs"], [])
        self.assertTrue(any("different invocations" in problem for problem in comparison["problems"]))
        unpaired = self.summarize("--unpaired", *runs)["comparison"]
        self.assertTrue(unpaired["complete"], unpaired["problems"])
        self.assertEqual(unpaired["pairing"], "unpaired")
        short = self.summarize("--unpaired", *runs[:5])["comparison"]
        self.assertIn("s/feature has 2 valid trials, needs 3", short["problems"])

    def test_a_group_mixing_invocations_is_reported(self):
        runs = [synthetic_trial(self.root, f"s-baseline-{pair}", "baseline", pair, 10.0,
                                invocationId=f"invocation-{pair}") for pair in range(1, 4)]
        report = self.summarize(*runs)
        self.assertEqual(report["groups"]["s/baseline"]["problems"], ["mismatched invocationId"])

    def test_comparing_a_group_with_itself_is_a_diagnostic(self):
        runs = [synthetic_trial(self.root, f"s-baseline-{pair}", "baseline", pair, 10.0) for pair in range(1, 4)]
        comparison = self.summarize("--compare", "s/baseline", "s/baseline", *runs)["comparison"]
        self.assertEqual(comparison["problems"], ["s/baseline cannot be compared with itself"])
        self.assertFalse(comparison["complete"])

    def test_build_settings_and_ignored_tests_must_match(self):
        runs = []
        for pair in range(1, 4):
            runs.append(synthetic_trial(self.root, f"s-baseline-{pair}", "baseline", pair, 10.0))
            runs.append(synthetic_trial(
                self.root, f"s-feature-{pair}", "feature", pair, 5.0, buildSettings={"SHA256": "jobs=1"},
                selection={"name": "git", "normalizedTestNamesSHA256": "t",
                           "normalizedIgnoredTestNamesSHA256": "six-ignored"}))
        problems = self.summarize(*runs)["comparison"]["problems"]
        self.assertIn("mismatched buildSettings.SHA256", problems)
        self.assertIn("mismatched selection.normalizedIgnoredTestNamesSHA256", problems)


class DriverTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        # Resolved, because git reports the canonical path (/var -> /private/var on macOS).
        self.root = Path(self.temporary.name).resolve()
        self.repo = self.root / "repo"
        scripts = self.repo / "scripts/performance"
        scripts.mkdir(parents=True)
        for name in ("measure-rust-build.py", "summarize-rust-builds.py", "rust_build_support.py"):
            shutil.copy2(PERFORMANCE / name, scripts / name)
        core = self.repo / "backend/crates/ottam-core/src"
        (core / "server").mkdir(parents=True)
        (core / "git.rs").write_text("pub fn git() {}\n")
        (core / "server/transport.rs").write_text("pub fn transport() {}\n")
        (self.repo / "backend/Cargo.lock").write_text("# lock\n")
        (self.repo / ".gitignore").write_text(".build/\n")
        self.git("init", "--quiet")
        self.git("add", ".")
        self.commit("base")
        tools = self.root / "bin"
        tools.mkdir()
        executable(tools / "cargo", FAKE_CARGO)
        executable(tools / "rustc", FAKE_RUSTC)
        executable(tools / "ps", FAKE_PS)
        executable(tools / "pmset", FAKE_PMSET)
        self.log = self.root / "cargo.log"
        (self.root / "cargo-home").mkdir()
        self.env = {name: value for name, value in os.environ.items()
                    if not (name.startswith("CARGO_") or name.startswith("RUST"))}
        self.env.update(PATH=f"{tools}{os.pathsep}{os.environ['PATH']}", FAKE_CARGO_LOG=str(self.log),
                        CARGO_HOME=str(self.root / "cargo-home"), FAKE_POWER_COUNTER=str(self.root / "power"))
        self.output = self.root / "results"

    def tearDown(self):
        self.temporary.cleanup()

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.repo, check=True, stdout=subprocess.DEVNULL)

    def commit(self, message):
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "--allow-empty",
                 "-m", message)

    def measure(self, *arguments, **env):
        return subprocess.run([sys.executable, str(self.repo / "scripts/performance/measure-rust-build.py"),
                               *arguments], cwd=self.root, env=dict(self.env, **env),
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def baseline(self, prefix, *arguments, **env):
        return self.measure("--run-prefix", prefix, "--baseline", "HEAD", "--trials", "1",
                            "--output-root", str(self.output), *arguments, **env)

    def summary(self, run, root=None) -> dict:
        return json.loads(((root or self.output) / run / "summary.json").read_text())

    def summarize(self, *directories):
        result = subprocess.run([sys.executable, str(self.repo / "scripts/performance/summarize-rust-builds.py"),
                                 *map(str, directories)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def worktree_count(self) -> int:
        listing = subprocess.run(["git", "worktree", "list"], cwd=self.repo, stdout=subprocess.PIPE, text=True)
        return len(listing.stdout.strip().splitlines())

    def test_alternating_pairs_write_complete_isolated_trials(self):
        self.commit("feature")
        result = self.measure("--run-prefix", "split", "--baseline", "HEAD~1", "--feature", "HEAD",
                              "--trials", "3", "--mixed")
        self.assertEqual(result.returncode, 0, result.stderr)
        output_root = self.repo / ".build/performance/rust-builds"
        self.assertEqual(result.stdout.strip(), str(output_root))
        order = [line.split()[1] for line in result.stderr.splitlines() if line.startswith("== ")]
        self.assertEqual(order, ["split-baseline-1", "split-feature-1", "split-baseline-2",
                                 "split-feature-2", "split-baseline-3", "split-feature-3"])
        summary = self.summary("split-baseline-1", output_root)
        self.assertTrue(summary["valid"], summary["invalidReasons"])
        self.assertEqual(summary["methodVersion"], support.METHOD_VERSION)
        self.assertEqual(set(summary["steps"]),
                         {step["name"] for step in support.STEPS} | {support.MIXED_STEP["name"]})
        self.assertEqual(summary["selection"]["testNames"], ["diff::tests::b", "git::tests::a"])
        self.assertEqual(summary["selection"]["ignoredTestNames"], [])
        self.assertEqual(summary["tests"]["passed"], 2)
        self.assertEqual(summary["edits"]["git"]["path"], "backend/crates/ottam-core/src/git.rs")
        self.assertEqual(summary["edits"]["git"]["appliedBefore"],
                         ["build-after-git-edit", "test-compile-after-repeat-git-edit"])
        self.assertEqual(summary["edits"]["transport"]["path"], "backend/crates/ottam-core/src/server/transport.rs")
        self.assertEqual(summary["disk"]["endOfTrial"]["hardLinksSkipped"], 1)
        self.assertEqual(summary["coreArchiveCount"], 1)
        self.assertEqual(len(summary["power"]), len(summary["steps"]) + 1)
        self.assertTrue(all(sample["powerSource"] == "ac" for sample in summary["power"]))
        self.assertEqual(summary["buildSettings"]["wrappers"], [])
        self.assertFalse(summary["revision"]["dirty"])
        timings = output_root / "split-baseline-1/timings"
        self.assertIn("-p ottam-core", (timings / "build-fresh.html").read_text())
        mixed = support.MIXED_STEP["name"]
        self.assertIn("ottam-test-acp", (timings / f"{mixed}-fixtures.html").read_text())
        self.assertIn("--workspace", (timings / f"{mixed}.html").read_text())
        self.assertTrue((output_root / "split-baseline-1/tests.txt").is_file())
        self.assertFalse((output_root / ".scratch/split-baseline-1").exists())
        self.assertEqual(self.worktree_count(), 1)
        self.assertEqual((self.repo / "backend/crates/ottam-core/src/git.rs").read_text(), "pub fn git() {}\n")
        commands = self.log.read_text().splitlines()
        self.assertIn("build --timings -p ottam-core", commands)
        self.assertIn("test -p ottam-core --lib -- git:: diff::", commands)
        self.assertIn("test -p ottam-core --lib -- git:: diff:: --ignored --list --format terse", commands)

        comparison = self.summarize(*sorted(output_root.glob("split-*")))["comparison"]
        self.assertTrue(comparison["complete"], comparison["problems"])
        self.assertEqual((comparison["baseline"], comparison["feature"]), ("split/baseline", "split/feature"))
        self.assertEqual(comparison["matchedPairs"], [1, 2, 3])
        invocations = {self.summary(path.name, output_root)["invocationId"] for path in output_root.glob("split-*")}
        self.assertEqual(len(invocations), 1)
        self.assertIn("build-fresh.wallSeconds", comparison["metrics"])

        rerun = self.measure("--run-prefix", "split", "--baseline", "HEAD", "--trials", "1")
        self.assertEqual(rerun.returncode, 1)
        self.assertIn("refusing to overwrite", rerun.stderr)

    def test_run_prefix_cannot_leave_the_output_root(self):
        saved = self.output / ".scratch" / ".." / "saved-baseline-1"
        saved.mkdir(parents=True)
        (saved / "keep").write_text("keep")
        result = self.baseline("../saved")
        self.assertEqual(result.returncode, 2)
        self.assertIn("--run-prefix", result.stderr)
        self.assertEqual((saved / "keep").read_text(), "keep")

    def test_a_lost_reservation_deletes_nothing(self):
        driver = load_driver(self.repo / "scripts/performance/measure-rust-build.py")
        arguments = SimpleNamespace(run_prefix="race", keep_target=False, mixed=False, selection="git")
        self.output.mkdir()
        winner = driver.Trial(arguments, "race-baseline-1", "baseline", 1, "HEAD", str(self.output))
        winner.reserve()
        (Path(winner.scratch) / "in-use").write_text("cargo is building here")
        loser = driver.Trial(arguments, "race-baseline-1", "baseline", 1, "HEAD", str(self.output))
        with self.assertRaises(driver.ReservationError):
            loser.reserve()
        self.assertEqual(loser.cleanup(), [])
        self.assertTrue((Path(winner.scratch) / "in-use").exists())

        stale = self.output / ".scratch" / "stale-baseline-1"
        stale.mkdir(parents=True)
        (stale / "left").write_text("")
        result = self.baseline("stale")
        self.assertEqual(result.returncode, 1)
        self.assertTrue((stale / "left").exists())

    def test_a_worktree_git_cannot_remove_is_left_and_reported(self):
        driver = load_driver(self.repo / "scripts/performance/measure-rust-build.py")
        arguments = SimpleNamespace(run_prefix="locked", keep_target=False, mixed=False, selection="git")
        self.output.mkdir()
        trial = driver.Trial(arguments, "locked-baseline-1", "baseline", 1, "HEAD", str(self.output))
        trial.reserve()
        trial.checkout()
        self.git("worktree", "lock", trial.source)
        problems = trial.cleanup()
        self.assertEqual(len(problems), 1)
        self.assertIn("left in place", problems[0])
        self.assertTrue(Path(trial.source, "backend/Cargo.lock").exists())
        self.assertEqual(self.worktree_count(), 2)
        self.git("worktree", "unlock", trial.source)
        self.assertEqual(trial.cleanup(), [])
        self.assertFalse(Path(trial.scratch).exists())

    def test_a_symlinked_scratch_directory_is_refused(self):
        elsewhere = self.root / "elsewhere"
        elsewhere.mkdir()
        self.output.mkdir()
        (self.output / ".scratch").symlink_to(elsewhere)
        result = self.baseline("linked")
        self.assertEqual(result.returncode, 1)
        self.assertIn("symlinked scratch", result.stderr)
        self.assertEqual(list(elsewhere.iterdir()), [])
        self.assertFalse((self.output / "linked-baseline-1").exists())

    def test_checkout_hooks_do_not_run_and_a_failed_add_is_unregistered(self):
        hooks = self.repo / ".git/hooks"
        executable(hooks / "post-checkout", "#!/bin/sh\nexit 1\n")
        result = self.baseline("hooked")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.worktree_count(), 1)

        driver = load_driver(self.repo / "scripts/performance/measure-rust-build.py")
        real_git = driver.git

        def failing_add(*arguments, **options):
            output = real_git(*arguments, **options)
            if "add" in arguments:
                raise subprocess.CalledProcessError(1, ["git", *arguments])
            return output

        driver.git = failing_add
        arguments = SimpleNamespace(run_prefix="broken", keep_target=False, mixed=False, selection="git")
        trial = driver.Trial(arguments, "broken-baseline-1", "baseline", 1, "HEAD", str(self.output))
        trial.reserve()
        with self.assertRaises(subprocess.CalledProcessError):
            trial.checkout()
        self.assertEqual(self.worktree_count(), 2)
        self.assertEqual(trial.cleanup(), [])
        self.assertEqual(self.worktree_count(), 1)
        self.assertFalse(Path(trial.scratch).exists())

    def test_an_interrupt_stops_cargo_before_cleanup(self):
        child_pid = self.root / "child.pid"
        process = subprocess.Popen(
            [sys.executable, str(self.repo / "scripts/performance/measure-rust-build.py"), "--run-prefix", "stop",
             "--baseline", "HEAD", "--trials", "1", "--output-root", str(self.output)],
            cwd=self.root, env=dict(self.env, FAKE_CARGO_HANG="1", FAKE_CHILD_PID=str(child_pid)),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        for _ in range(200):
            if child_pid.exists() and child_pid.read_text():
                break
            time.sleep(0.05)
        else:
            process.kill()
            self.fail("fake cargo never started")
        process.send_signal(signal.SIGINT)
        process.communicate(timeout=30)
        self.assertNotEqual(process.returncode, 0)
        pid = int(child_pid.read_text())
        for _ in range(100):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.05)
        else:
            os.kill(pid, signal.SIGKILL)
            self.fail("cargo's child survived the interrupt")
        self.assertIn("interrupted", self.summary("stop-baseline-1")["invalidReasons"])
        self.assertFalse((self.output / ".scratch/stop-baseline-1").exists())
        self.assertEqual(self.worktree_count(), 1)

    def test_a_cleanup_failure_is_recorded_and_later_trials_run(self):
        try:
            result = self.measure("--run-prefix", "locked", "--baseline", "HEAD", "--trials", "2",
                                  "--output-root", str(self.output), FAKE_LOCK_TARGET="1")
            self.assertEqual(result.returncode, 1, result.stderr)
            for pair in (1, 2):
                reasons = self.summary(f"locked-baseline-{pair}")["invalidReasons"]
                self.assertTrue(any(reason.startswith("cleanup: could not remove scratch") for reason in reasons),
                                reasons)
        finally:
            for locked in self.output.glob(".scratch/*/target/locked"):
                locked.chmod(0o700)

    def test_invalid_trials_are_kept_and_excluded(self):
        cases = {
            "busy": ({"FAKE_PS_OUTPUT": "99999 1 /usr/bin/rustc"}, "concurrent cargo/rustc"),
            "failing": ({"FAKE_FAILED": "1"}, "tests failed"),
            "battery": ({"FAKE_POWER": "Battery Power"}, "start: power source is battery, not AC"),
            "unplugged": ({"FAKE_POWER_SWITCH_AFTER": "4"}, "power source is battery, not AC"),
            "nopower": ({"FAKE_PMSET_MISSING": "1"}, "start: power source is unknown, not AC"),
            "hot": ({"FAKE_THERMAL_WARNING": "1"}, "thermal: Thermal warning level set to 2."),
            "wrapped": ({"CARGO_BUILD_RUSTC_WRAPPER": "sccache"}, "compiler wrapper configured"),
        }
        for prefix, (env, reason) in cases.items():
            with self.subTest(prefix):
                result = self.baseline(prefix, **env)
                self.assertEqual(result.returncode, 1, result.stderr)
                reasons = self.summary(f"{prefix}-baseline-1")["invalidReasons"]
                self.assertTrue(any(reason in text for text in reasons), reasons)
        unplugged = self.summary("unplugged-baseline-1")
        self.assertEqual(unplugged["power"][0]["powerSource"], "ac")
        self.assertFalse(any(text.startswith("start:") for text in unplugged["invalidReasons"]))
        report = self.summarize(*sorted(self.output.glob("*-baseline-1")))
        self.assertEqual(sorted(report["excluded"]), sorted(f"{prefix}-baseline-1" for prefix in cases))
        self.assertEqual(report["groups"], {})

    def test_ignored_tests_change_the_selection(self):
        plain = self.baseline("plain")
        self.assertEqual(plain.returncode, 0, plain.stderr)
        ignored = self.baseline("ignored", FAKE_IGNORED="git::tests::a")
        self.assertEqual(ignored.returncode, 0, ignored.stderr)
        summary = self.summary("ignored-baseline-1")
        self.assertEqual((summary["tests"]["passed"], summary["tests"]["ignored"]), (1, 1))
        self.assertEqual(summary["selection"]["testNames"], self.summary("plain-baseline-1")["selection"]["testNames"])
        self.assertNotEqual(summary["selection"]["normalizedIgnoredTestNamesSHA256"],
                            self.summary("plain-baseline-1")["selection"]["normalizedIgnoredTestNamesSHA256"])
        self.assertIn("(ignored)", (self.output / "ignored-baseline-1/tests.txt").read_text())


if __name__ == "__main__":
    unittest.main()
