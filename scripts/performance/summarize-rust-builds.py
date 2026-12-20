#!/usr/bin/env python3
"""Summarize Rust build benchmark trials and compare two groups.

Usage: summarize-rust-builds.py [--compare GROUP GROUP] RUN_DIRECTORY ...

A group is `<runPrefix>/<variant>`. Every trial is listed; only valid trials
are aggregated. Groups are compared only when every valid trial agrees on the
comparability fields and each group has enough valid trials. With exactly two
groups, they are compared without --compare.
"""
from __future__ import annotations

import argparse
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rust_build_support as support  # noqa: E402


def load(directory: str) -> dict:
    path = os.path.join(directory, "summary.json")
    try:
        with open(path, encoding="utf-8") as handle:
            summary = json.load(handle)
    except (OSError, ValueError) as error:
        return {"run": os.path.basename(directory.rstrip(os.sep)), "valid": False,
                "invalidReasons": [f"unreadable summary: {error}"]}
    return summary


def group_name(summary: dict) -> str:
    return f"{summary.get('runPrefix')}/{summary.get('variant')}"


def mismatches(trials: list, fields) -> list:
    reasons = []
    for name in fields:
        values = {json.dumps(support.field(trial, name), sort_keys=True) for trial in trials}
        if "null" in values:
            reasons.append(f"missing {name}")
        elif len(values) > 1:
            reasons.append(f"mismatched {name}")
    return reasons


def summarize(trials: list, compare_groups=None) -> dict:
    valid = [trial for trial in trials if trial.get("valid")]
    groups: dict = {}
    for trial in valid:
        groups.setdefault(group_name(trial), []).append(trial)
    report = {
        "methodVersion": support.METHOD_VERSION,
        "policy": {
            "minValidTrials": support.MIN_VALID_TRIALS,
            "materialChangePercent": support.MATERIAL_CHANGE_PERCENT,
            "noisySpreadPercent": support.NOISY_SPREAD_PERCENT,
        },
        "trials": [
            {"run": trial.get("run"), "group": group_name(trial), "valid": bool(trial.get("valid")),
             "commit": support.field(trial, "revision.commit"),
             "invalidReasons": trial.get("invalidReasons", [])}
            for trial in trials
        ],
        "excluded": [trial.get("run") for trial in trials if not trial.get("valid")],
        "comparabilityProblems": mismatches(valid, support.COMPARABILITY_FIELDS) if valid else [],
        "groups": {},
    }
    for name, members in sorted(groups.items()):
        metric_values: dict = {}
        for trial in members:
            for metric, value in support.metrics(trial).items():
                metric_values.setdefault(metric, []).append(value)
        report["groups"][name] = {
            "validTrials": len(members),
            "problems": mismatches(members, ("revision.commit",)),
            "metrics": {metric: support.stats(values) for metric, values in sorted(metric_values.items())},
        }
    if compare_groups is None and len(groups) == 2:
        compare_groups = sorted(groups)
    if compare_groups:
        report["comparison"] = comparison(report, *compare_groups)
    return report


def comparison(report: dict, baseline: str, feature: str) -> dict:
    result = {"baseline": baseline, "feature": feature, "problems": list(report["comparabilityProblems"])}
    for name in (baseline, feature):
        group = report["groups"].get(name)
        if group is None:
            result["problems"].append(f"no valid trials in {name}")
        else:
            if group["validTrials"] < support.MIN_VALID_TRIALS:
                result["problems"].append(
                    f"{name} has {group['validTrials']} valid trials, needs {support.MIN_VALID_TRIALS}")
            result["problems"].extend(f"{name}: {problem}" for problem in group["problems"])
    if result["problems"]:
        result["complete"] = False
        return result
    base, feat = report["groups"][baseline]["metrics"], report["groups"][feature]["metrics"]
    result["complete"] = True
    result["metrics"] = {metric: support.compare(base[metric], feat[metric])
                         for metric in sorted(set(base) & set(feat))}
    result["materialChanges"] = [metric for metric, value in result["metrics"].items() if value["material"]]
    return result


def main(argv: list) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--compare", nargs=2, metavar=("BASELINE_GROUP", "FEATURE_GROUP"))
    parser.add_argument("runs", nargs="+", metavar="RUN_DIRECTORY")
    arguments = parser.parse_args(argv)
    trials = [load(os.path.abspath(directory)) for directory in arguments.runs]
    report = summarize(trials, arguments.compare)
    json.dump(report, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
