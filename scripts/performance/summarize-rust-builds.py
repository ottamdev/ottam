#!/usr/bin/env python3
"""Summarize Rust build benchmark trials and compare two groups.

Usage: summarize-rust-builds.py [--compare GROUP GROUP] [--unpaired] RUN_DIRECTORY ...

A group is `<runPrefix>/<variant>` from one invocation. Every trial is listed
once, however often its directory is passed; only valid trials are
aggregated. Two groups are compared only when every valid trial agrees on the
comparability fields. By default only matched pairs count: the same pair of
one invocation, valid on both sides. --unpaired compares two independent
series, such as repeated baselines, each needing enough valid trials. With
exactly two groups, they are compared without --compare.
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


def deduplicate(trials: list) -> tuple:
    """Each trial counts once, however often its directory is passed."""
    unique, duplicates, seen = [], [], set()
    for trial in trials:
        identity = trial.get("trialId") or ("run", trial.get("run"), trial.get("startedAt"))
        if identity in seen:
            duplicates.append(trial.get("run"))
            continue
        seen.add(identity)
        unique.append(trial)
    return unique, duplicates


def summarize(trials: list, compare_groups=None, unpaired: bool = False) -> dict:
    trials, duplicates = deduplicate(trials)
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
        "duplicatesIgnored": duplicates,
        "comparabilityProblems": mismatches(valid, support.COMPARABILITY_FIELDS) if valid else [],
        "groups": {},
    }
    for name, members in sorted(groups.items()):
        report["groups"][name] = {
            "validTrials": len(members),
            "problems": mismatches(members, ("revision.commit", "invocationId")),
            "metrics": group_metrics(members),
        }
    if compare_groups is None and len(groups) == 2:
        compare_groups = sorted(groups)
    if compare_groups:
        report["comparison"] = comparison(report, groups, *compare_groups, unpaired=unpaired)
    return report


def group_metrics(members: list) -> dict:
    metric_values: dict = {}
    for trial in members:
        for metric, value in support.metrics(trial).items():
            metric_values.setdefault(metric, []).append(value)
    return {metric: support.stats(values) for metric, values in sorted(metric_values.items())}


def comparison(report: dict, groups: dict, baseline: str, feature: str, unpaired: bool = False) -> dict:
    """Paired (default): only pairs from one invocation with both sides valid.
    Unpaired: two independent series, such as repeated baselines, each from
    one invocation and each with enough valid trials."""
    result = {"baseline": baseline, "feature": feature, "pairing": "unpaired" if unpaired else "paired",
              "problems": list(report["comparabilityProblems"])}
    if baseline == feature:
        result["problems"].append(f"{baseline} cannot be compared with itself")
        result["complete"] = False
        return result
    by_pair = {}
    for name in (baseline, feature):
        group = report["groups"].get(name)
        if group is None:
            result["problems"].append(f"no valid trials in {name}")
            continue
        result["problems"].extend(f"{name}: {problem}" for problem in group["problems"])
        by_pair[name] = {}
        for trial in groups[name]:
            key = (trial.get("invocationId"), trial.get("pair"))
            if key in by_pair[name]:
                result["problems"].append(f"{name} has more than one valid trial for pair {trial.get('pair')}")
            by_pair[name][key] = trial
    if len(by_pair) == 2 and unpaired:
        for name in by_pair:
            if len(by_pair[name]) < support.MIN_VALID_TRIALS:
                result["problems"].append(
                    f"{name} has {len(by_pair[name])} valid trials, needs {support.MIN_VALID_TRIALS}")
        selected = {name: list(by_pair[name].values()) for name in by_pair}
    elif len(by_pair) == 2:
        if not {key[0] for key in by_pair[baseline]} & {key[0] for key in by_pair[feature]}:
            result["problems"].append("the groups come from different invocations, so they have no matched "
                                      "pairs; compare independent series with --unpaired")
        matched = sorted(set(by_pair[baseline]) & set(by_pair[feature]), key=str)
        result["matchedPairs"] = [pair for _, pair in matched]
        result["unmatchedTrials"] = sorted(
            trial.get("run") for name in by_pair for key, trial in by_pair[name].items() if key not in matched)
        if len(matched) < support.MIN_VALID_TRIALS:
            result["problems"].append(
                f"{len(matched)} matched pairs with both sides valid, needs {support.MIN_VALID_TRIALS}")
        selected = {name: [by_pair[name][key] for key in matched] for name in by_pair}
    if result["problems"]:
        result["complete"] = False
        return result
    base = group_metrics(selected[baseline])
    feat = group_metrics(selected[feature])
    result["complete"] = True
    result["metrics"] = {metric: dict(support.compare(base[metric], feat[metric]),
                                      baselineMedian=base[metric]["median"], featureMedian=feat[metric]["median"])
                         for metric in sorted(set(base) & set(feat))}
    result["materialChanges"] = [metric for metric, value in result["metrics"].items() if value["material"]]
    return result


def main(argv: list) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--compare", nargs=2, metavar=("BASELINE_GROUP", "FEATURE_GROUP"))
    parser.add_argument("--unpaired", action="store_true",
                        help="compare two independent series (for example, repeated baselines)")
    parser.add_argument("runs", nargs="+", metavar="RUN_DIRECTORY")
    arguments = parser.parse_args(argv)
    trials = [load(os.path.abspath(directory)) for directory in arguments.runs]
    report = summarize(trials, arguments.compare, arguments.unpaired)
    json.dump(report, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
