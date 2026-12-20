"""Rust build benchmark contracts, driven by fake cargo, ps and pmset."""
from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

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
harness = arguments[arguments.index("--") + 1:] if "--" in arguments else []
if "--list" in harness:
    for name in os.environ.get("FAKE_TESTS", "git::tests::a diff::tests::b").split():
        print(name + ": test")
    print("2 tests, 0 benchmarks")
    sys.exit(0)
if arguments[0] == "test" and "--no-run" not in arguments:
    failed = int(os.environ.get("FAKE_FAILED", "0"))
    count = len(os.environ.get("FAKE_TESTS", "git::tests::a diff::tests::b").split())
    print(f"test result: ok. {count - failed} passed; {failed} failed; 0 ignored; 0 measured; "
          f"40 filtered out; finished in 0.25s")
    sys.exit(1 if failed else 0)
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
FAKE_PMSET = "#!/bin/sh\necho \"Now drawing from '${FAKE_POWER:-AC Power}'\"\n"


def executable(path: Path, text: str):
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


class SupportTests(unittest.TestCase):
    def test_edit_replaces_the_previous_benchmark_edit(self):
        once = support.edit_text("fn main() {}", "git", 1)
        twice = support.edit_text(once, "git", 2)
        self.assertTrue(twice.startswith("fn main() {}\n" + support.EDIT_MARKER))
        self.assertEqual(twice.count(support.EDIT_MARKER), 1)
        self.assertIn("#[used]", twice)
        self.assertIn("static OTTAM_BENCHMARK_EDIT_GIT: u64 = 2;", twice)
        self.assertNotEqual(once, twice)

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


class DriverTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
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
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "base")
        tools = self.root / "bin"
        tools.mkdir()
        executable(tools / "cargo", FAKE_CARGO)
        executable(tools / "rustc", FAKE_RUSTC)
        executable(tools / "ps", FAKE_PS)
        executable(tools / "pmset", FAKE_PMSET)
        self.log = self.root / "cargo.log"
        self.env = dict(os.environ, PATH=f"{tools}{os.pathsep}{os.environ['PATH']}", FAKE_CARGO_LOG=str(self.log))
        for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_TARGET_DIR"):
            self.env.pop(name, None)

    def tearDown(self):
        self.temporary.cleanup()

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.repo, check=True, stdout=subprocess.DEVNULL)

    def measure(self, *arguments, **env):
        return subprocess.run([sys.executable, str(self.repo / "scripts/performance/measure-rust-build.py"),
                               *arguments], cwd=self.root, env=dict(self.env, **env),
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def summarize(self, *arguments):
        result = subprocess.run([sys.executable, str(self.repo / "scripts/performance/summarize-rust-builds.py"),
                                 *map(str, arguments)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_alternating_pairs_write_complete_isolated_trials(self):
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "--allow-empty",
                 "-m", "feature")
        result = self.measure("--run-prefix", "split", "--baseline", "HEAD~1", "--feature", "HEAD",
                              "--trials", "3", "--mixed")
        self.assertEqual(result.returncode, 0, result.stderr)
        output_root = self.repo / ".build/performance/rust-builds"
        self.assertEqual(result.stdout.strip(), str(output_root))
        order = [line.split()[1] for line in result.stderr.splitlines() if line.startswith("== ")]
        self.assertEqual(order, ["split-baseline-1", "split-feature-1", "split-baseline-2",
                                 "split-feature-2", "split-baseline-3", "split-feature-3"])
        summary = json.loads((output_root / "split-baseline-1/summary.json").read_text())
        self.assertTrue(summary["valid"], summary["invalidReasons"])
        self.assertEqual(summary["methodVersion"], support.METHOD_VERSION)
        self.assertEqual(set(summary["steps"]),
                         {step["name"] for step in support.STEPS} | {support.MIXED_STEP["name"]})
        self.assertEqual(summary["selection"]["testNames"], ["diff::tests::b", "git::tests::a"])
        self.assertEqual(summary["tests"]["passed"], 2)
        self.assertEqual(summary["edits"]["git"]["path"], "backend/crates/ottam-core/src/git.rs")
        self.assertEqual(summary["edits"]["git"]["appliedBefore"],
                         ["build-after-git-edit", "test-compile-after-repeat-git-edit"])
        self.assertEqual(summary["edits"]["transport"]["path"], "backend/crates/ottam-core/src/server/transport.rs")
        self.assertEqual(summary["disk"]["endOfTrial"]["hardLinksSkipped"], 1)
        self.assertEqual(summary["coreArchiveCount"], 1)
        self.assertEqual(summary["power"]["powerSource"], "ac")
        self.assertFalse(summary["revision"]["dirty"])
        timings = output_root / "split-baseline-1/timings"
        self.assertIn("-p ottam-core", (timings / "build-fresh.html").read_text())
        mixed = support.MIXED_STEP["name"]
        self.assertIn("ottam-test-acp", (timings / f"{mixed}-fixtures.html").read_text())
        self.assertIn("--workspace", (timings / f"{mixed}.html").read_text())
        self.assertTrue((output_root / "split-baseline-1/tests.txt").is_file())
        self.assertFalse((output_root / ".scratch/split-baseline-1").exists())
        worktrees = subprocess.run(["git", "worktree", "list"], cwd=self.repo, stdout=subprocess.PIPE,
                                   text=True).stdout
        self.assertEqual(len(worktrees.strip().splitlines()), 1)
        self.assertEqual((self.repo / "backend/crates/ottam-core/src/git.rs").read_text(), "pub fn git() {}\n")
        commands = self.log.read_text().splitlines()
        self.assertIn("build --timings -p ottam-core", commands)
        self.assertIn("test -p ottam-core --lib -- git:: diff::", commands)
        self.assertIn("test -p ottam-core --lib -- git:: diff:: --list --format terse", commands)

        report = self.summarize(*sorted(output_root.glob("split-*")))
        comparison = report["comparison"]
        self.assertTrue(comparison["complete"], comparison["problems"])
        self.assertEqual((comparison["baseline"], comparison["feature"]), ("split/baseline", "split/feature"))
        self.assertIn("build-fresh.wallSeconds", comparison["metrics"])
        self.assertEqual(report["groups"]["split/baseline"]["validTrials"], 3)

        rerun = self.measure("--run-prefix", "split", "--baseline", "HEAD", "--trials", "1")
        self.assertEqual(rerun.returncode, 1)
        self.assertIn("refusing to overwrite", rerun.stderr)

    def test_invalid_trials_are_kept_and_excluded(self):
        output = self.root / "results"
        busy = self.measure("--run-prefix", "busy", "--baseline", "HEAD", "--trials", "1",
                            "--output-root", str(output), FAKE_PS_OUTPUT="99999 1 /usr/bin/rustc")
        self.assertEqual(busy.returncode, 1)
        failing = self.measure("--run-prefix", "failing", "--baseline", "HEAD", "--trials", "1",
                               "--output-root", str(output), FAKE_FAILED="1")
        self.assertEqual(failing.returncode, 1)
        battery = self.measure("--run-prefix", "battery", "--baseline", "HEAD", "--trials", "1",
                               "--output-root", str(output), FAKE_POWER="Battery Power")
        self.assertEqual(battery.returncode, 1)
        reasons = {name: json.loads((output / f"{name}-baseline-1/summary.json").read_text())["invalidReasons"]
                   for name in ("busy", "failing", "battery")}
        self.assertTrue(any("concurrent cargo/rustc" in reason for reason in reasons["busy"]), reasons["busy"])
        self.assertTrue(any("tests failed" in reason for reason in reasons["failing"]), reasons["failing"])
        self.assertIn("running on battery power", reasons["battery"])
        report = self.summarize(*sorted(output.glob("*-baseline-1")))
        self.assertEqual(sorted(report["excluded"]), ["battery-baseline-1", "busy-baseline-1", "failing-baseline-1"])
        self.assertEqual(report["groups"], {})

    def test_comparison_requires_identical_selection_and_enough_trials(self):
        output = self.root / "results"
        first = self.measure("--run-prefix", "a", "--baseline", "HEAD", "--trials", "3", "--output-root", str(output))
        self.assertEqual(first.returncode, 0, first.stderr)
        second = self.measure("--run-prefix", "b", "--baseline", "HEAD", "--trials", "2", "--output-root",
                              str(output), FAKE_TESTS="git::tests::a")
        self.assertEqual(second.returncode, 0, second.stderr)
        report = self.summarize(*sorted(output.glob("[ab]-*")))
        problems = report["comparison"]["problems"]
        self.assertFalse(report["comparison"]["complete"])
        self.assertIn("mismatched selection.normalizedTestNamesSHA256", problems)
        self.assertIn("b/baseline has 2 valid trials, needs 3", problems)


if __name__ == "__main__":
    unittest.main()
