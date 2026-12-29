#!/usr/bin/env python3
"""Compare the iPhone transcript lab's containers and print a table.

    scripts/performance/measure-ios-transcript.py --device           # the paired iPhone
    scripts/performance/measure-ios-transcript.py --simulator UDID   # correctness only

Builds the optimized Profile configuration, installs it, then launches a fresh
process per run. Rounds alternate the containers, so each round is one matched
set. Raw results go to .build/performance/ios-transcript/<time>/.
On a phone: unlock it, keep it awake and on power, and leave it alone, except
in `fling`: it waits for your finger, then measures 15 seconds of scrolling.
"""
from __future__ import annotations

import argparse
import datetime
import itertools
import json
import pathlib
import statistics
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[2]
DERIVED = ROOT / ".build/ios-lab"
SCENARIOS = ("stream", "detached", "scroll", "scan")


def build(destination: str, sdk: str, extra: list[str]) -> pathlib.Path:
    log = ROOT / ".build/ios-lab-build.log"
    log.parent.mkdir(exist_ok=True)
    command = [
        "xcodebuild", "build", "-quiet", "-project", str(ROOT / "ios/Ottam.xcodeproj"), "-scheme", "Ottam",
        "-configuration", "Profile", "-destination", destination, "-derivedDataPath", str(DERIVED), *extra,
    ]
    with log.open("w") as output:
        status = subprocess.run(command, stdout=output, stderr=subprocess.STDOUT).returncode
    if status:
        sys.exit(f"build failed; see {log.relative_to(ROOT)}\n" + "\n".join(log.read_text().splitlines()[-20:]))
    return DERIVED / f"Build/Products/Profile-{sdk}/Ottam.app"


def bundle_id(app: pathlib.Path) -> str:
    return subprocess.check_output(
        ["plutil", "-extract", "CFBundleIdentifier", "raw", str(app / "Info.plist")], text=True).strip()


def paired_iphone() -> str:
    path = ROOT / ".build/ios-devices.json"
    subprocess.run(["xcrun", "devicectl", "list", "devices", "--json-output", str(path)],
                   check=True, stdout=subprocess.DEVNULL)
    phones = [
        device["hardwareProperties"]["udid"] for device in json.loads(path.read_text())["result"]["devices"]
        if device["hardwareProperties"].get("reality") == "physical"
        and device["hardwareProperties"].get("deviceType") == "iPhone"
        and device["connectionProperties"].get("tunnelState") != "unavailable"
    ]
    if len(phones) != 1:
        sys.exit(f"expected one reachable iPhone, found {len(phones)}; pass --device UDID")
    return phones[0]


def launch(command: list[str], timeout: int) -> dict:
    asked = False
    while True:
        try:
            output = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            return {"failure": f"no result in {timeout} s"}
        if "BSErrorCodeDescription = Locked" not in output.stdout + output.stderr:
            break
        if not asked:
            print("(waiting for the phone to be unlocked)", end=" ", flush=True)
            asked = True
        time.sleep(5)
    for line in output.stdout.splitlines():
        if "LAB_RESULT " in line:
            return json.loads(line.split("LAB_RESULT ", 1)[1])
    return {"failure": (output.stdout + output.stderr).strip()[-400:] or "no result"}


def median(runs: list[dict], *keys: str) -> str:
    values = []
    for run in runs:
        value = run
        for key in keys:
            value = value.get(key, {}) if isinstance(value, dict) else {}
        if isinstance(value, (int, float)):
            values.append(value)
    if not values:
        return "-"
    return f"{statistics.median(values):.1f}" + (f" ({min(values):.1f}-{max(values):.1f})" if len(values) > 1 else "")


def table(results: list[dict]) -> str:
    lines = []
    groups: dict[tuple, list[dict]] = {}
    for run in results:
        groups.setdefault((run["scenario"], run["history"], run["reply"], run["container"], run["text"], run["animations"], run["speed"]), []).append(run)
    for (scenario, history, reply, container, text, animations, speed), runs in sorted(groups.items()):
        lines.append(f"\n{scenario} · {history} history · {reply} reply · {container} · {text} text · animations {animations} · {speed} tokens/s · {len(runs)} run(s)")
        failures = [run["failure"] for run in runs if run.get("failure")]
        lines += [f"  FAILED: {failure}" for failure in failures]
        runs = [run for run in runs if not run.get("failure")]
        for phase in ("phase", "phase-up", "phase-down"):
            if any(phase in run for run in runs):
                lines.append("  {:<10} hitch {} ms/s · worst frame {} ms · turn p99 {} max {} ms · {} of {} turns/s over 8.3 ms · CPU {} %".format(
                    phase, *(median(runs, phase, key) for key in (
                        "hitchMsPerSecond", "worstFrameMs", "turnP99Ms", "turnMaxMs",
                        "slowTurnsPerSecond", "turnsPerSecond", "cpuPercent"))))
        lines += [f"  {name}: {run[name]}" for run in runs for name in ("follow", "back", "hold") if name in run]
        if any("detachedMoved" in run for run in runs):
            lines.append(f"  scrolled away by {median(runs, 'detachedFromEnd')} pt, then moved {median(runs, 'detachedMoved')} pt")
        for key, wrong in (("openedAtEnd", "did not open at the end"),
                           ("replyMatchesFullParse", "streamed reply differs from the full parse")):
            bad = sum(run.get(key) is False for run in runs)
            lines += [f"  WRONG in {bad} run(s): {wrong}"] if bad else []
        lines.append("  memory MB: model {} · open {} · end {} · peak {}   open {} ms".format(
            *(median(runs, key) for key in ("memory-model", "memory-open", "memory-end", "memory-peak", "openMs"))))
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--device", nargs="?", const="", metavar="UDID")
    where.add_argument("--simulator", metavar="UDID")
    parser.add_argument("--containers", default="stack,collection", help="also: list")
    parser.add_argument("--texts", default="swiftui")
    parser.add_argument("--histories", default="long", help="short is 250 KB, long is 4 MB")
    parser.add_argument("--replies", default="mixed", help="text leaves out code, tables and images")
    parser.add_argument("--animations", default="on", help="the text fade and the trailer's logo: on, off or both, as on,off")
    parser.add_argument("--speeds", default="100,400", help="tokens per second; models write 50 to 150, the fastest 300 to 400")
    parser.add_argument("--scenarios", default=",".join(SCENARIOS), help="also: idle, fling, and selected for native text")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--no-build", action="store_true", help="reuse the app from the last build")
    options = parser.parse_args()

    if options.simulator:
        udid, sdk = options.simulator, "iphonesimulator"
        destination, extra = f"platform=iOS Simulator,id={udid}", []
    else:
        udid, sdk = options.device or paired_iphone(), "iphoneos"
        if not (ROOT / "ios/Configuration/Signing.local.xcconfig").exists():
            sys.exit("ios/Configuration/Signing.local.xcconfig is missing; see the example beside it")
        destination, extra = f"platform=iOS,id={udid}", ["-allowProvisioningUpdates"]

    app = DERIVED / f"Build/Products/Profile-{sdk}/Ottam.app"
    if not options.no_build:
        app = build(destination, sdk, extra)
    if options.simulator:
        subprocess.run(["xcrun", "simctl", "install", udid, str(app)], check=True)
        start = ["xcrun", "simctl", "launch", "--console-pty", "--terminate-running-process", udid]
    else:
        subprocess.run(["xcrun", "devicectl", "device", "install", "app", "--device", udid, str(app)],
                       check=True, stdout=subprocess.DEVNULL)
        start = ["xcrun", "devicectl", "device", "process", "launch", "--console", "--terminate-existing",
                 "--device", udid, "--"]  # what follows belongs to the app, not devicectl
    start.append(bundle_id(app))

    out = ROOT / ".build/performance/ios-transcript" / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True)
    source = {
        "commit": subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip(),
        "status": subprocess.check_output(["git", "-C", str(ROOT), "status", "--porcelain"], text=True),
        "xcode": subprocess.check_output(["xcodebuild", "-version"], text=True),
    }
    (out / "source.json").write_text(json.dumps(source, indent=2))

    results = []
    variants = list(itertools.product(*(
        getattr(options, name).split(",") for name in ("scenarios", "histories", "replies", "animations", "speeds", "texts", "containers"))))
    for round_number in range(1, options.rounds + 1):
        for scenario, history, reply, animations, speed, text, container in variants:
            name = f"{round_number}-{scenario}-{history}-{reply}-{container}-{text}-{animations}-{speed}"
            print(name, end=" ", flush=True)
            run = launch(start + [
                "-lab-container", container, "-lab-text", text, "-lab-history", history,
                "-lab-reply", reply, "-lab-animations", animations, "-lab-speed", speed, "-lab-scenario", scenario,
            ], timeout=240)
            run.update(container=container, text=text, history=history, reply=reply, scenario=scenario,
                       animations=animations, speed=speed, round=round_number)
            (out / f"{name}.json").write_text(json.dumps(run, indent=2, sort_keys=True))
            results.append(run)
            print("failed" if run.get("failure") else "ok", flush=True)
    summary = table(results)
    (out / "summary.txt").write_text(summary + "\n")
    print(summary)
    print(f"\nRaw results: {out.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
