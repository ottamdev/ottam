#!/usr/bin/env python3
"""Measure Rust build and focused test work in isolated, disposable trials.

Each trial checks a revision out into its own detached worktree and target
directory, runs the fixed step sequence from rust_build_support.STEPS with
`cargo --timings`, and writes an immutable run directory. With --feature,
baseline and feature trials alternate as matched pairs. Method and comparison
rules: docs/operations/performance/README.md.
"""
from __future__ import annotations

import argparse
import datetime
import json
import os
import platform
import resource
import shutil
import subprocess
import sys
import threading
import time
from typing import Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rust_build_support as support  # noqa: E402

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BUILD_TOOLS = ("cargo", "rustc")
# Environment that changes what cargo compiles or how; recorded, and a wrapper
# invalidates the trial because it can serve cached artifacts.
RECORDED_ENVIRONMENT = (
    "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_INCREMENTAL", "CARGO_BUILD_JOBS", "CARGO_PROFILE_DEV_DEBUG", "RUSTUP_TOOLCHAIN",
)


def capture(command: list, cwd: Optional[str] = None, env: Optional[dict] = None) -> Optional[str]:
    try:
        result = subprocess.run(command, cwd=cwd, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, text=True, check=False)
    except OSError:
        return None
    return result.stdout.strip() if result.returncode == 0 else None


def git(*arguments: str, cwd: str = REPO_ROOT) -> str:
    return subprocess.run(["git", *arguments], cwd=cwd, check=True, stdout=subprocess.PIPE,
                          text=True).stdout.strip()


def default_output_root() -> str:
    """The main checkout's .build, so results outlive a removed worktree."""
    common = git("rev-parse", "--path-format=absolute", "--git-common-dir")
    return os.path.join(os.path.dirname(common), ".build", "performance", "rust-builds")


class LoadSampler:
    """Samples, once a second, cargo/rustc processes that are not ours."""

    def __init__(self, interval: float = 1.0):
        self.interval = interval
        self.samples: list = []
        self.foreign_peak = 0
        self.foreign_examples: set = set()
        self.load_peak = 0.0
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def __enter__(self):
        self._sample()
        self._thread.start()
        return self

    def __exit__(self, *_):
        self._stop.set()
        self._thread.join()

    def _run(self):
        while not self._stop.wait(self.interval):
            self._sample()

    def _sample(self):
        foreign = foreign_build_processes(os.getpid())
        try:
            load = os.getloadavg()[0]
        except OSError:
            load = 0.0
        self.samples.append(len(foreign))
        self.foreign_peak = max(self.foreign_peak, len(foreign))
        self.foreign_examples.update(foreign[:5])
        self.load_peak = max(self.load_peak, load)

    def report(self) -> dict:
        return {
            "samples": len(self.samples),
            "foreignBuildProcessesPeak": self.foreign_peak,
            "foreignBuildProcessExamples": sorted(self.foreign_examples)[:10],
            "loadAverage1mPeak": round(self.load_peak, 2),
        }


def foreign_build_processes(own_pid: int) -> list:
    output = capture(["ps", "-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="])
    if output is None:
        return []
    parents, names = {}, {}
    for line in output.splitlines():
        parts = line.split(None, 2)
        if len(parts) < 3 or not parts[0].isdigit() or not parts[1].isdigit():
            continue
        pid, ppid = int(parts[0]), int(parts[1])
        parents[pid], names[pid] = ppid, os.path.basename(parts[2].strip())
    foreign = []
    for pid, name in names.items():
        if name not in BUILD_TOOLS:
            continue
        ancestor, hops = pid, 0
        while ancestor not in (own_pid, 0, 1) and ancestor in parents and hops < 64:
            ancestor, hops = parents[ancestor], hops + 1
        if ancestor != own_pid:
            foreign.append(f"{pid}:{name}")
    return foreign


def machine_identity() -> dict:
    def sysctl(name):
        return capture(["sysctl", "-n", name])

    identity = {
        "system": platform.system(),
        "release": platform.release(),
        "machine": platform.machine(),
        "model": sysctl("hw.model"),
        "cpu": sysctl("machdep.cpu.brand_string"),
        "logicalCPUs": os.cpu_count(),
        "memoryBytes": sysctl("hw.memsize"),
        "macOS": capture(["sw_vers", "-productVersion"]),
    }
    identity["virtualMachine"] = sysctl("kern.hv_vmm_present") == "1" or "Virtual" in (identity["cpu"] or "")
    identity["identitySHA256"] = support.digest(identity)
    return identity


def power_state() -> dict:
    battery = capture(["pmset", "-g", "batt"]) or ""
    thermal = capture(["pmset", "-g", "therm"]) or ""
    source = "ac" if "AC Power" in battery else "battery" if "Battery Power" in battery else None
    limit = None
    for line in thermal.splitlines():
        if "CPU_Speed_Limit" in line:
            digits = "".join(character for character in line.split("=")[-1] if character.isdigit())
            limit = int(digits) if digits else None
    return {"powerSource": source, "cpuSpeedLimit": limit}


def newest_timing_report(target: str) -> Optional[str]:
    directory = os.path.join(target, "cargo-timings")
    if not os.path.isdir(directory):
        return None
    reports = [os.path.join(directory, name) for name in os.listdir(directory)
               if name.startswith("cargo-timing-") and name.endswith(".html")]
    return max(reports, key=os.path.getmtime) if reports else None


class Trial:
    def __init__(self, arguments, run: str, variant: str, pair: int, revision: str, output_root: str):
        self.arguments = arguments
        self.run = run
        self.variant = variant
        self.pair = pair
        self.revision = revision
        self.directory = os.path.join(output_root, run)
        self.scratch = os.path.join(output_root, ".scratch", run)
        self.source = os.path.join(self.scratch, "src")
        self.target = os.path.join(self.scratch, "target")
        self.invalid: list = []
        self.edit_values = {"git": 0, "transport": 0}
        self.trial_number = int(time.time())

    def environment(self) -> dict:
        env = dict(os.environ)
        env["CARGO_TARGET_DIR"] = self.target
        env["CARGO_TERM_COLOR"] = "never"
        env["CARGO_TERM_PROGRESS_WHEN"] = "never"
        return env

    def cargo(self, step: str, arguments: list, timed: bool = True) -> dict:
        log = os.path.join(self.directory, "logs", f"{step}.log")
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        started = time.monotonic()
        with LoadSampler() as sampler:
            result = subprocess.run(["cargo", *arguments], cwd=os.path.join(self.source, "backend"),
                                    env=self.environment(), stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, check=False)
        wall = time.monotonic() - started
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        with open(log, "w", encoding="utf-8") as handle:
            handle.write("$ cargo " + " ".join(arguments) + "\n" + result.stdout)
        record = {
            "command": ["cargo", *arguments],
            "exitStatus": result.returncode,
            "load": sampler.report(),
        }
        if timed:
            record["wallSeconds"] = round(wall, 3)
            record["cpuSeconds"] = round((after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime), 3)
        if result.returncode != 0:
            self.invalid.append(f"{step}: cargo exited {result.returncode}")
        if sampler.foreign_peak:
            self.invalid.append(f"{step}: {sampler.foreign_peak} concurrent cargo/rustc processes from other trees")
        record["_output"] = result.stdout
        return record

    def keep_timings(self, step: str) -> Optional[str]:
        report = newest_timing_report(self.target)
        if report is None:
            return None
        destination = os.path.join(self.directory, "timings", f"{step}.html")
        shutil.move(report, destination)
        return os.path.relpath(destination, self.directory)

    def prepare(self) -> dict:
        if os.path.exists(self.directory):
            raise SystemExit(f"run directory already exists, refusing to overwrite: {self.directory}")
        for name in ("logs", "timings"):
            os.makedirs(os.path.join(self.directory, name))
        if os.path.exists(self.scratch):
            shutil.rmtree(self.scratch)
        os.makedirs(self.scratch)
        git("worktree", "add", "--quiet", "--detach", self.source, self.revision)
        self.dirty = bool(git("status", "--porcelain", cwd=self.source))
        if self.dirty:
            self.invalid.append("source checkout is not clean")
        backend = os.path.join(self.source, "backend")
        env = self.environment()
        return {
            "rustcVerbose": capture(["rustc", "-Vv"], cwd=backend, env=env),
            "cargoVersion": capture(["cargo", "-V"], cwd=backend, env=env),
        }

    def measure(self) -> dict:
        started = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        toolchain = self.prepare()
        recorded_env = {name: os.environ[name] for name in RECORDED_ENVIRONMENT if name in os.environ}
        for wrapper in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
            if os.environ.get(wrapper):
                self.invalid.append(f"{wrapper} is set; cached compilation is not measured")
        power = power_state()
        if power["powerSource"] == "battery":
            self.invalid.append("running on battery power")
        if power["cpuSpeedLimit"] is not None and power["cpuSpeedLimit"] < 100:
            self.invalid.append(f"CPU speed limited to {power['cpuSpeedLimit']}%")
        selection = support.resolve_selection(self.source, self.arguments.selection)
        summary = {
            "methodVersion": support.METHOD_VERSION,
            "run": self.run,
            "runPrefix": self.arguments.run_prefix,
            "variant": self.variant,
            "pair": self.pair,
            "startedAt": started,
            "revision": {"requested": self.revision, "commit": git("rev-parse", "HEAD", cwd=self.source),
                         "dirty": self.dirty},
            "cargoLockSHA256": support.digest(open(os.path.join(self.source, "backend", "Cargo.lock"),
                                                   encoding="utf-8").read()),
            "toolchain": toolchain,
            "machine": machine_identity(),
            "power": power,
            "environment": recorded_env,
            "profile": "dev",
            "executable": {"cargoArgs": support.EXECUTABLE_ARGS, "features": []},
            "selection": {key: selection[key] for key in ("name", "cargo_args", "filters", "strip_prefixes")},
            "mixed": bool(self.arguments.mixed),
            "edits": {},
            "steps": {},
        }
        fetch = self.cargo("fetch", ["fetch", "--locked"], timed=False)
        fetch.pop("_output")
        summary["fetch"] = fetch
        steps = list(support.STEPS) + ([support.MIXED_STEP] if self.arguments.mixed else [])
        for step in steps:
            if step.get("edit"):
                edit = step["edit"]
                self.edit_values[edit] += 1
                value = self.trial_number * 100 + self.edit_values[edit]
                path = support.apply_edit(self.source, edit, value)
                summary["edits"].setdefault(edit, {"path": path, "appliedBefore": []})
                summary["edits"][edit]["appliedBefore"].append(step["name"])
            record = self.run_step(step, selection, summary)
            record.pop("_output", None)
            summary["steps"][step["name"]] = record
            if step["name"] == "build-fresh":
                summary.setdefault("disk", {})["afterFreshBuild"] = support.disk_usage(self.target)
        summary["disk"]["endOfTrial"] = support.disk_usage(self.target)
        summary["coreArchiveCount"] = support.core_archive_count(self.target)
        summary["invalidReasons"] = self.invalid
        summary["valid"] = not self.invalid
        summary["finishedAt"] = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        return summary

    def run_step(self, step: dict, selection: dict, summary: dict) -> dict:
        name, kind = step["name"], step["kind"]
        if kind == "build":
            record = self.cargo(name, ["build", "--timings", *support.EXECUTABLE_ARGS])
        elif kind == "test-compile":
            record = self.cargo(name, ["test", "--timings", "--no-run", *selection["cargo_args"]])
            if name == "test-compile-first":
                self.list_tests(selection, summary)
        elif kind == "test-run":
            record = self.cargo(name, ["test", *support.test_args(selection)])
            results = support.parse_test_results(record["_output"])
            summary["tests"] = results
            if results["failed"]:
                self.invalid.append(f"{name}: {results['failed']} tests failed")
            if results["passed"] == 0:
                self.invalid.append(f"{name}: no tests ran")
            listed = len(summary.get("selection", {}).get("testNames", []))
            if results["passed"] + results["ignored"] != listed:
                self.invalid.append(f"{name}: ran {results['passed'] + results['ignored']} tests, listed {listed}")
        else:
            record = self.cargo(name, ["build", "--timings", "-p", "ottam-test-acp", "-p", "ottam-test-mcp"])
            self.keep_timings(f"{name}-fixtures")
            workspace = self.cargo(f"{name}-workspace-tests",
                                   ["test", "--timings", "--no-run", "--workspace", "--lib", "--bins"])
            for key in ("wallSeconds", "cpuSeconds"):
                record[key] = round(record[key] + workspace[key], 3)
            record["command"] = [record["command"], workspace["command"]]
            record["exitStatus"] = record["exitStatus"] or workspace["exitStatus"]
        timings = self.keep_timings(name) if kind != "test-run" else None
        if timings:
            record["timingsReport"] = timings
        return record

    def list_tests(self, selection: dict, summary: dict):
        record = self.cargo("test-list", ["test", *support.test_args(selection, "--list", "--format", "terse")],
                            timed=False)
        names = support.parse_test_list(record["_output"])
        normalized = support.normalize_names(names, selection["strip_prefixes"])
        with open(os.path.join(self.directory, "tests.txt"), "w", encoding="utf-8") as handle:
            handle.write("".join(name + "\n" for name in names))
        summary["selection"].update({
            "testCount": len(names),
            "testNames": names,
            "normalizedTestNamesSHA256": support.digest(normalized),
        })
        if not names:
            self.invalid.append("test-list: the selection lists no tests")

    def cleanup(self):
        subprocess.run(["git", "worktree", "remove", "--force", self.source], cwd=REPO_ROOT,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        if self.arguments.keep_target:
            print(f"kept target: {self.target}", file=sys.stderr)
            if os.path.exists(self.source):
                shutil.rmtree(self.source, ignore_errors=True)
        else:
            shutil.rmtree(self.scratch, ignore_errors=True)
        subprocess.run(["git", "worktree", "prune"], cwd=REPO_ROOT, check=False)


def parse_arguments(argv: list):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--run-prefix", required=True,
                        help="run names become <prefix>-<variant>-<pair>")
    parser.add_argument("--baseline", required=True, help="baseline revision")
    parser.add_argument("--feature", help="feature revision; trials alternate baseline then feature")
    parser.add_argument("--trials", type=int, default=support.MIN_VALID_TRIALS,
                        help=f"trials (pairs with --feature) to run; default {support.MIN_VALID_TRIALS}")
    parser.add_argument("--selection", default="git", choices=sorted(support.SELECTIONS))
    parser.add_argument("--mixed", action="store_true",
                        help="also build test fixtures and all workspace unit tests into the same target")
    parser.add_argument("--output-root", help="default: <main checkout>/.build/performance/rust-builds")
    parser.add_argument("--keep-target", action="store_true", help="keep each trial's target directory")
    arguments = parser.parse_args(argv)
    if arguments.trials < 1:
        parser.error("--trials must be at least 1")
    return arguments


def main(argv: list) -> int:
    arguments = parse_arguments(argv)
    output_root = os.path.abspath(arguments.output_root or default_output_root())
    os.makedirs(output_root, exist_ok=True)
    variants = [("baseline", git("rev-parse", "--verify", arguments.baseline + "^{commit}"))]
    if arguments.feature:
        variants.append(("feature", git("rev-parse", "--verify", arguments.feature + "^{commit}")))
    planned = [(f"{arguments.run_prefix}-{variant}-{pair}", variant, pair, revision)
               for pair in range(1, arguments.trials + 1) for variant, revision in variants]
    for run, *_ in planned:
        if os.path.exists(os.path.join(output_root, run)):
            print(f"run directory already exists, refusing to overwrite: {os.path.join(output_root, run)}",
                  file=sys.stderr)
            return 1
    status = 0
    for run, variant, pair, revision in planned:
        trial = Trial(arguments, run, variant, pair, revision, output_root)
        print(f"== {run} ({revision[:12]})", file=sys.stderr)
        try:
            summary = trial.measure()
        finally:
            trial.cleanup()
        with open(os.path.join(trial.directory, "summary.json"), "w", encoding="utf-8") as handle:
            json.dump(summary, handle, indent=2, sort_keys=True)
            handle.write("\n")
        verdict = "valid" if summary["valid"] else "INVALID: " + "; ".join(summary["invalidReasons"])
        print(f"   {verdict}", file=sys.stderr)
        if not summary["valid"]:
            status = 1
    print(output_root)
    return status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
