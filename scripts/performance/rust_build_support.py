"""Shared definitions for the Rust build benchmark driver and summarizer.

The workload (steps, controlled edits, focused test selections) and the
validity and comparison rules live here so a trial and its summary always use
the same definitions. Method: docs/operations/performance/README.md.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import statistics
from typing import Iterable, Optional

# Bump when the workload or a recorded metric changes meaning; trials recorded
# with different method versions are never compared.
METHOD_VERSION = 1

# The bundled executable every app build produces.
EXECUTABLE_ARGS = ["-p", "ottam-core"]

# A controlled edit appends one emitted static to the first existing file, so
# the owning crate and its dependents recompile and codegen changes. Later
# candidates keep working after the code moves into its own crate.
EDIT_MARKER = "// ottam-benchmark-edit"
EDITS = {
    "git": [
        "backend/crates/ottam-git/src/lib.rs",
        "backend/crates/ottam-core/src/git.rs",
    ],
    "transport": [
        "backend/crates/ottam-core/src/server/transport.rs",
    ],
}

# Focused test selections. The first candidate whose `requires` path exists is
# used. `strip_prefixes` normalizes test names, so a selection that moved into
# another crate still compares as the same tests.
SELECTIONS = {
    "git": [
        {
            "requires": "backend/crates/ottam-git/Cargo.toml",
            "cargo_args": ["-p", "ottam-git", "--lib"],
            "filters": [],
            "strip_prefixes": [],
        },
        {
            "requires": "backend/crates/ottam-core/src/git.rs",
            "cargo_args": ["-p", "ottam-core", "--lib"],
            "filters": ["git::", "diff::"],
            "strip_prefixes": [],
        },
    ],
}

# Ordered trial steps. `kind` is build (executable), test-compile, or test-run;
# `edit` names a controlled edit applied just before the step.
STEPS = [
    {"name": "build-fresh", "kind": "build"},
    {"name": "build-noop", "kind": "build"},
    {"name": "test-compile-first", "kind": "test-compile"},
    {"name": "test-compile-noop", "kind": "test-compile"},
    {"name": "test-run", "kind": "test-run"},
    {"name": "build-after-git-edit", "kind": "build", "edit": "git"},
    {"name": "test-compile-after-git-edit", "kind": "test-compile"},
    {"name": "test-compile-after-repeat-git-edit", "kind": "test-compile", "edit": "git"},
    {"name": "build-after-transport-edit", "kind": "build", "edit": "transport"},
    {"name": "test-compile-after-transport-edit", "kind": "test-compile"},
]
MIXED_STEP = {"name": "mixed-test-fixtures-and-workspace-tests", "kind": "mixed"}

# Comparison policy, declared before any result is read.
MIN_VALID_TRIALS = 3
MATERIAL_CHANGE_PERCENT = 10.0
NOISY_SPREAD_PERCENT = 20.0

# Every valid trial in one summary must agree on these fields.
COMPARABILITY_FIELDS = (
    "methodVersion",
    "toolchain.rustcVerbose",
    "machine.identitySHA256",
    "selection.name",
    "selection.normalizedTestNamesSHA256",
    "profile",
    "mixed",
)


def resolve_edit_path(source: str, edit: str) -> Optional[str]:
    for relative in EDITS[edit]:
        if os.path.isfile(os.path.join(source, relative)):
            return relative
    return None


def edit_text(text: str, edit: str, value: int) -> str:
    """Replace any earlier benchmark edit with one whose value is `value`."""
    index = text.find("\n" + EDIT_MARKER)
    if index >= 0:
        text = text[: index + 1]
    if not text.endswith("\n"):
        text += "\n"
    name = "OTTAM_BENCHMARK_EDIT_" + re.sub(r"[^A-Z0-9]", "_", edit.upper())
    return text + f"{EDIT_MARKER}\n#[used]\n#[allow(dead_code)]\nstatic {name}: u64 = {value};\n"


def apply_edit(source: str, edit: str, value: int) -> str:
    relative = resolve_edit_path(source, edit)
    if relative is None:
        raise FileNotFoundError(f"no file for the {edit} edit: tried {', '.join(EDITS[edit])}")
    path = os.path.join(source, relative)
    with open(path, encoding="utf-8") as handle:
        text = handle.read()
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(edit_text(text, edit, value))
    return relative


def resolve_selection(source: str, name: str) -> dict:
    if name not in SELECTIONS:
        raise KeyError(f"unknown selection '{name}'; known: {', '.join(sorted(SELECTIONS))}")
    for candidate in SELECTIONS[name]:
        if os.path.exists(os.path.join(source, candidate["requires"])):
            return dict(candidate, name=name)
    raise FileNotFoundError(f"no candidate for selection '{name}' exists in {source}")


def test_args(selection: dict, *extra: str) -> list:
    """`cargo test` arguments; filters go to libtest, which accepts several."""
    harness = list(selection["filters"]) + list(extra)
    return list(selection["cargo_args"]) + (["--", *harness] if harness else [])


def parse_test_list(output: str) -> list:
    """Names from `cargo test -- --list --format terse` (`name: test`)."""
    names = []
    for line in output.splitlines():
        if line.endswith(": test"):
            names.append(line[: -len(": test")])
    return sorted(names)


def normalize_names(names: Iterable[str], strip_prefixes: Iterable[str]) -> list:
    prefixes = sorted(strip_prefixes, key=len, reverse=True)
    normalized = []
    for name in names:
        for prefix in prefixes:
            if name.startswith(prefix):
                name = name[len(prefix):]
                break
        normalized.append(name)
    return sorted(normalized)


def digest(value) -> str:
    text = value if isinstance(value, str) else json.dumps(value, sort_keys=True)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def parse_test_results(output: str) -> dict:
    """Sum libtest `test result:` lines across test binaries."""
    totals = {"passed": 0, "failed": 0, "ignored": 0, "filteredOut": 0, "harnessSeconds": 0.0, "binaries": 0}
    pattern = re.compile(
        r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; \d+ measured; "
        r"(\d+) filtered out; finished in ([0-9.]+)s"
    )
    for match in pattern.finditer(output):
        totals["binaries"] += 1
        totals["passed"] += int(match.group(1))
        totals["failed"] += int(match.group(2))
        totals["ignored"] += int(match.group(3))
        totals["filteredOut"] += int(match.group(4))
        totals["harnessSeconds"] += float(match.group(5))
    totals["harnessSeconds"] = round(totals["harnessSeconds"], 4)
    return totals


def disk_usage(root: str) -> dict:
    """Allocated and apparent bytes, counting each hard-linked inode once."""
    seen = set()
    allocated = apparent = files = links_skipped = 0
    by_child: dict = {}
    if not os.path.isdir(root):
        return {"allocatedBytes": 0, "apparentBytes": 0, "files": 0, "hardLinksSkipped": 0, "byChild": {}}
    for directory, subdirectories, names in os.walk(root):
        subdirectories.sort()
        relative = os.path.relpath(directory, root)
        child = "." if relative == "." else relative.split(os.sep)[0]
        for name in sorted(names) + subdirectories:
            path = os.path.join(directory, name)
            try:
                info = os.lstat(path)
            except FileNotFoundError:
                continue
            key = (info.st_dev, info.st_ino)
            if key in seen:
                links_skipped += 1
                continue
            seen.add(key)
            blocks = getattr(info, "st_blocks", None)
            size = blocks * 512 if blocks is not None else info.st_size
            allocated += size
            apparent += info.st_size
            if name not in subdirectories:
                files += 1
            owner = name if child == "." else child
            by_child[owner] = by_child.get(owner, 0) + size
    return {
        "allocatedBytes": allocated,
        "apparentBytes": apparent,
        "files": files,
        "hardLinksSkipped": links_skipped,
        "byChild": dict(sorted(by_child.items())),
    }


def core_archive_count(target: str, profile: str = "debug") -> int:
    deps = os.path.join(target, profile, "deps")
    if not os.path.isdir(deps):
        return 0
    return sum(1 for name in os.listdir(deps) if name.startswith("libottam_core-") and name.endswith(".rlib"))


def field(summary: dict, dotted: str):
    value = summary
    for part in dotted.split("."):
        if not isinstance(value, dict) or part not in value:
            return None
        value = value[part]
    return value


def metrics(summary: dict) -> dict:
    """Flat metric name -> number for one trial."""
    values = {}
    for name, step in summary.get("steps", {}).items():
        if step.get("wallSeconds") is not None:
            values[f"{name}.wallSeconds"] = step["wallSeconds"]
        if step.get("cpuSeconds") is not None:
            values[f"{name}.cpuSeconds"] = step["cpuSeconds"]
    tests = summary.get("tests", {})
    if tests.get("harnessSeconds") is not None:
        values["test-run.harnessSeconds"] = tests["harnessSeconds"]
    for label, usage in summary.get("disk", {}).items():
        values[f"disk.{label}.allocatedBytes"] = usage.get("allocatedBytes")
    if summary.get("coreArchiveCount") is not None:
        values["coreArchiveCount"] = summary["coreArchiveCount"]
    return {key: value for key, value in values.items() if value is not None}


def stats(values: list) -> dict:
    ordered = sorted(values)
    median = statistics.median(ordered)
    spread = (ordered[-1] - ordered[0]) / median * 100 if median else 0.0
    return {
        "count": len(ordered),
        "values": values,
        "median": round(median, 4),
        "min": ordered[0],
        "max": ordered[-1],
        "spreadPercent": round(spread, 2),
        "noisy": spread > NOISY_SPREAD_PERCENT,
    }


def compare(baseline: dict, feature: dict) -> dict:
    """A change is material when the medians differ by at least the threshold
    and the two trial ranges do not overlap."""
    if not baseline["median"]:
        return {"deltaPercent": None, "material": False}
    delta = (feature["median"] - baseline["median"]) / baseline["median"] * 100
    disjoint = feature["max"] < baseline["min"] or feature["min"] > baseline["max"]
    return {
        "deltaPercent": round(delta, 2),
        "rangesDisjoint": disjoint,
        "material": abs(delta) >= MATERIAL_CHANGE_PERCENT and disjoint,
    }
