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
import shutil
import signal
import subprocess
import sys
import threading
import time
import uuid
from typing import Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rust_build_support as support  # noqa: E402

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BUILD_TOOLS = ("cargo", "rustc")


class ReservationError(Exception):
    """A run or scratch directory already exists; nothing was created."""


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


def worktree_registered(path: str) -> bool:
    listing = capture(["git", "worktree", "list", "--porcelain"], cwd=REPO_ROOT) or ""
    target = os.path.realpath(path)
    return any(line.startswith("worktree ") and os.path.realpath(line[len("worktree "):]) == target
               for line in listing.splitlines())


def stop_process_group(process: subprocess.Popen, grace: float = 10.0):
    """Interrupt cargo's process group, escalate to SIGKILL, and reap cargo."""
    def signal_group(number):
        try:
            os.killpg(process.pid, number)
        except (ProcessLookupError, PermissionError):
            pass

    signal_group(signal.SIGINT)
    try:
        process.wait(timeout=grace)
    except subprocess.TimeoutExpired:
        signal_group(signal.SIGKILL)
        process.wait()
    # rustc children may outlive cargo briefly.
    signal_group(signal.SIGKILL)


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
        self.unavailable = 0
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
        if foreign is None:
            self.unavailable += 1
            return
        self.samples.append(len(foreign))
        self.foreign_peak = max(self.foreign_peak, len(foreign))
        self.foreign_examples.update(foreign[:5])
        self.load_peak = max(self.load_peak, load)

    def report(self) -> dict:
        return {
            "samples": len(self.samples),
            "unavailableSamples": self.unavailable,
            "foreignBuildProcessesPeak": self.foreign_peak,
            "foreignBuildProcessExamples": sorted(self.foreign_examples)[:10],
            "loadAverage1mPeak": round(self.load_peak, 2),
        }


def foreign_build_processes(own_pid: int) -> Optional[list]:
    """cargo/rustc processes not descended from us; None when ps fails."""
    output = capture(["ps", "-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="])
    if output is None:
        return None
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
    """Power source and thermal limit from pmset; "unknown" when unreadable."""
    battery = capture(["pmset", "-g", "batt"])
    thermal = capture(["pmset", "-g", "therm"])
    if battery is None:
        source = "unknown"
    else:
        source = "ac" if "AC Power" in battery else "battery" if "Battery Power" in battery else "unknown"
    limit, warnings = None, []
    for line in (thermal or "").splitlines():
        if "CPU_Speed_Limit" in line:
            digits = "".join(character for character in line.split("=")[-1] if character.isdigit())
            limit = int(digits) if digits else None
        elif "warning level" in line and "No " not in line:
            warnings.append(line.strip())
    return {"powerSource": source, "thermalKnown": thermal is not None, "cpuSpeedLimit": limit,
            "thermalWarnings": warnings}


def power_problems(state: dict) -> list:
    problems = []
    if state["powerSource"] != "ac":
        problems.append(f"power source is {state['powerSource']}, not AC")
    if not state["thermalKnown"]:
        problems.append("thermal state is unknown")
    elif state["cpuSpeedLimit"] is not None and state["cpuSpeedLimit"] < 100:
        problems.append(f"CPU speed limited to {state['cpuSpeedLimit']}%")
    problems.extend(f"thermal: {warning}" for warning in state["thermalWarnings"])
    return problems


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
        self.trial_id = str(uuid.uuid4())
        # Shared by every trial of one invocation: only its trials form matched pairs.
        self.invocation_id = getattr(arguments, "invocation_id", None)
        self.invalid: list = []
        self.edit_values = {"git": 0, "transport": 0}
        self.trial_number = int(time.time())
        self.dirty = None
        # Cleanup only ever removes what this trial created.
        self.owns_directory = self.owns_scratch = self.owns_worktree = False

    def invalidate(self, reason: str):
        if reason not in self.invalid:
            self.invalid.append(reason)

    def reserve(self):
        """Claim the run and scratch directories atomically, or fail without
        touching either: a concurrent or earlier run keeps what it owns."""
        scratch_root = os.path.dirname(self.scratch)
        if os.path.islink(scratch_root):
            raise ReservationError(f"refusing a symlinked scratch directory: {scratch_root}")
        try:
            os.mkdir(self.directory)
        except FileExistsError:
            raise ReservationError(f"run directory already exists, refusing to overwrite: {self.directory}")
        self.owns_directory = True
        for name in ("logs", "timings"):
            os.mkdir(os.path.join(self.directory, name))
        os.makedirs(os.path.dirname(self.scratch), exist_ok=True)
        try:
            os.mkdir(self.scratch)
        except FileExistsError:
            raise ReservationError(f"scratch directory already exists; check that no run uses it, then remove it: "
                                   f"{self.scratch}")
        self.owns_scratch = True

    def environment(self) -> dict:
        env = dict(os.environ)
        # Both the final and the intermediate artifacts stay in this trial's target.
        env["CARGO_TARGET_DIR"] = self.target
        env["CARGO_BUILD_BUILD_DIR"] = self.target
        env["CARGO_TERM_COLOR"] = "never"
        env["CARGO_TERM_PROGRESS_WHEN"] = "never"
        return env

    def cargo(self, step: str, arguments: list, timed: bool = True) -> dict:
        """Run cargo, timing only cargo itself: the sampler's first scan happens
        before the clock starts, and CPU comes from cargo's own wait4 rusage,
        so the sampler's ps processes are not counted."""
        log = os.path.join(self.directory, "logs", f"{step}.log")
        header = "$ cargo " + " ".join(arguments) + "\n"
        sampler = LoadSampler()
        with open(log, "w", encoding="utf-8") as handle:
            handle.write(header)
            handle.flush()
            with sampler:
                started = time.monotonic()
                # Its own process group, so an interrupted driver can stop cargo
                # and every rustc it started before cleanup removes their files.
                process = subprocess.Popen(["cargo", *arguments], cwd=os.path.join(self.source, "backend"),
                                           env=self.environment(), stdout=handle, stderr=subprocess.STDOUT,
                                           start_new_session=True)
                try:
                    _, status, usage = os.wait4(process.pid, 0)
                except BaseException:
                    stop_process_group(process)
                    raise
                wall = time.monotonic() - started
            process.returncode = os.waitstatus_to_exitcode(status)
        with open(log, encoding="utf-8", errors="replace") as handle:
            output = handle.read()[len(header):]
        record = {
            "command": ["cargo", *arguments],
            "exitStatus": process.returncode,
            "load": sampler.report(),
        }
        if timed:
            record["wallSeconds"] = round(wall, 3)
            record["cpuSeconds"] = round(usage.ru_utime + usage.ru_stime, 3)
        if process.returncode != 0:
            self.invalidate(f"{step}: cargo exited {process.returncode}")
        if sampler.foreign_peak:
            self.invalidate(f"{step}: {sampler.foreign_peak} concurrent cargo/rustc processes from other trees")
        if sampler.unavailable:
            self.invalidate(f"{step}: could not list processes to check for concurrent builds")
        record["_output"] = output
        return record

    def check_power(self, when: str, samples: list):
        state = power_state()
        samples.append(dict(state, after=when))
        for problem in power_problems(state):
            self.invalidate(f"{when}: {problem}")

    def keep_timings(self, step: str) -> Optional[str]:
        report = newest_timing_report(self.target)
        if report is None:
            return None
        destination = os.path.join(self.directory, "timings", f"{step}.html")
        shutil.move(report, destination)
        return os.path.relpath(destination, self.directory)

    def checkout(self) -> dict:
        # Hooks off: the measured checkout is plain source, not a developer worktree.
        try:
            git("-c", f"core.hooksPath={os.devnull}", "worktree", "add", "--quiet", "--detach", self.source,
                self.revision)
        except subprocess.CalledProcessError:
            # Git can register the worktree before failing; cleanup must still remove it.
            self.owns_worktree = worktree_registered(self.source)
            raise
        self.owns_worktree = True
        self.dirty = bool(git("status", "--porcelain", cwd=self.source))
        if self.dirty:
            self.invalidate("source checkout is not clean")
        backend = os.path.join(self.source, "backend")
        env = self.environment()
        return {
            "rustcVerbose": capture(["rustc", "-Vv"], cwd=backend, env=env),
            "cargoVersion": capture(["cargo", "-V"], cwd=backend, env=env),
        }

    def base_summary(self) -> dict:
        return {
            "methodVersion": support.METHOD_VERSION,
            "trialId": self.trial_id,
            "invocationId": self.invocation_id,
            "run": self.run,
            "runPrefix": self.arguments.run_prefix,
            "variant": self.variant,
            "pair": self.pair,
            "revision": {"requested": self.revision, "dirty": self.dirty},
        }

    def failure_summary(self, reason: str) -> dict:
        self.invalidate(reason)
        return dict(self.base_summary(), invalidReasons=self.invalid, valid=False)

    def measure(self) -> dict:
        started = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        toolchain = self.checkout()
        cargo_home = os.environ.get("CARGO_HOME") or os.path.join(os.path.expanduser("~"), ".cargo")
        settings = support.build_settings(os.environ, os.path.join(self.source, "backend"), cargo_home,
                                          self.source)
        settings["overriddenByDriver"] = {name: os.environ[name] for name in support.DRIVER_ENVIRONMENT
                                          if name in os.environ}
        for wrapper in settings["wrappers"]:
            self.invalidate(f"compiler wrapper configured ({wrapper}); cached compilation is not measured")
        for line in settings["unreadConfig"]:
            self.invalidate(f"Cargo config includes files that are not checked for wrappers ({line})")
        power: list = []
        self.check_power("start", power)
        selection = support.resolve_selection(self.source, self.arguments.selection)
        with open(os.path.join(self.source, "backend", "Cargo.lock"), encoding="utf-8") as handle:
            lock_digest = support.digest(handle.read())
        summary = dict(self.base_summary())
        summary.update({
            "startedAt": started,
            "cargoLockSHA256": lock_digest,
            "toolchain": toolchain,
            "machine": machine_identity(),
            "power": power,
            "buildSettings": settings,
            "profile": "dev",
            "executable": {"cargoArgs": support.EXECUTABLE_ARGS, "features": []},
            "selection": {key: selection[key] for key in ("name", "cargo_args", "filters", "strip_prefixes")},
            "mixed": bool(self.arguments.mixed),
            "edits": {},
            "steps": {},
        })
        summary["revision"]["commit"] = git("rev-parse", "HEAD", cwd=self.source)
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
            self.check_power(step["name"], power)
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
            listed = summary["selection"].get("testCount", 0)
            ignored = summary["selection"].get("ignoredTestCount", 0)
            if results["failed"]:
                self.invalidate(f"{name}: {results['failed']} tests failed")
            if results["passed"] == 0:
                self.invalidate(f"{name}: no tests ran")
            if (results["passed"], results["ignored"]) != (listed - ignored, ignored):
                self.invalidate(f"{name}: {results['passed']} passed and {results['ignored']} ignored, "
                                f"but {listed} were listed with {ignored} ignored")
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
        listed = self.cargo("test-list", ["test", *support.test_args(selection, "--list", "--format", "terse")],
                            timed=False)
        ignored = self.cargo("test-list-ignored",
                             ["test", *support.test_args(selection, "--ignored", "--list", "--format", "terse")],
                             timed=False)
        names = support.parse_test_list(listed["_output"])
        ignored_names = support.parse_test_list(ignored["_output"])
        strip = selection["strip_prefixes"]
        with open(os.path.join(self.directory, "tests.txt"), "w", encoding="utf-8") as handle:
            handle.write("".join(name + (" (ignored)" if name in ignored_names else "") + "\n" for name in names))
        summary["selection"].update({
            "testCount": len(names),
            "testNames": names,
            "ignoredTestCount": len(ignored_names),
            "ignoredTestNames": ignored_names,
            "normalizedTestNamesSHA256": support.digest(support.normalize_names(names, strip)),
            "normalizedIgnoredTestNamesSHA256": support.digest(support.normalize_names(ignored_names, strip)),
        })
        if not names:
            self.invalidate("test-list: the selection lists no tests")

    def cleanup(self) -> list:
        """Remove only what this trial created. A worktree git will not remove
        (for example, a locked one) is left in place with its scratch."""
        problems = []
        if self.owns_worktree:
            result = subprocess.run(["git", "worktree", "remove", "--force", self.source], cwd=REPO_ROOT,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, check=False)
            if result.returncode != 0:
                problems.append(f"cleanup: git could not remove the trial worktree {self.source}, left in place: "
                                f"{result.stderr.strip()}")
                return problems
            self.owns_worktree = False
        if self.owns_scratch:
            if self.arguments.keep_target:
                print(f"kept target: {self.target}", file=sys.stderr)
            else:
                try:
                    shutil.rmtree(self.scratch)
                except OSError as error:
                    problems.append(f"cleanup: could not remove scratch {self.scratch}: {error}")
        return problems


def parse_arguments(argv: list):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--run-prefix", required=True,
                        help="run names become <prefix>-<variant>-<pair>; letters, digits, '-', '_', '.'")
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
    if not support.safe_run_name(arguments.run_prefix):
        parser.error("--run-prefix must be one path component of letters, digits, '-', '_' and inner '.'")
    return arguments


def write_summary(trial: Trial, summary: dict, problems: list):
    for problem in problems:
        trial.invalidate(problem)
    summary["invalidReasons"] = trial.invalid
    summary["valid"] = not trial.invalid
    with open(os.path.join(trial.directory, "summary.json"), "w", encoding="utf-8") as handle:
        json.dump(summary, handle, indent=2, sort_keys=True)
        handle.write("\n")


def main(argv: list) -> int:
    arguments = parse_arguments(argv)
    output_root = os.path.abspath(arguments.output_root or default_output_root())
    os.makedirs(output_root, exist_ok=True)
    variants = [("baseline", git("rev-parse", "--verify", arguments.baseline + "^{commit}"))]
    if arguments.feature:
        variants.append(("feature", git("rev-parse", "--verify", arguments.feature + "^{commit}")))
    planned = [(f"{arguments.run_prefix}-{variant}-{pair}", variant, pair, revision)
               for pair in range(1, arguments.trials + 1) for variant, revision in variants]
    arguments.invocation_id = str(uuid.uuid4())
    # Early refusal for the common mistake; Trial.reserve is the authoritative check.
    scratch_root = os.path.join(output_root, ".scratch")
    if os.path.islink(scratch_root):
        print(f"refusing a symlinked scratch directory: {scratch_root}", file=sys.stderr)
        return 1
    for run, *_ in planned:
        for path in (os.path.join(output_root, run), os.path.join(output_root, ".scratch", run)):
            if os.path.exists(path):
                print(f"already exists, refusing to overwrite: {path}", file=sys.stderr)
                return 1
    status = 0
    for run, variant, pair, revision in planned:
        trial = Trial(arguments, run, variant, pair, revision, output_root)
        print(f"== {run} ({revision[:12]})", file=sys.stderr)
        try:
            trial.reserve()
        except ReservationError as error:
            print(error, file=sys.stderr)
            if trial.owns_directory:
                write_summary(trial, trial.failure_summary(str(error)), [])
            return 1
        summary = None
        try:
            summary = trial.measure()
        except Exception as error:  # recorded as an invalid trial, then the next trial runs
            summary = trial.failure_summary(f"error: {error!r}")
        finally:
            try:
                problems = trial.cleanup()
            except Exception as error:  # the summary is written whatever cleanup does
                problems = [f"cleanup: {error!r}"]
            if summary is None:
                summary = trial.failure_summary("interrupted")
            write_summary(trial, summary, problems)
        verdict = "valid" if summary["valid"] else "INVALID: " + "; ".join(summary["invalidReasons"])
        print(f"   {verdict}", file=sys.stderr)
        if not summary["valid"]:
            status = 1
    print(output_root)
    return status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
