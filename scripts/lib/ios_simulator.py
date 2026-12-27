"""Print the UDID of the iOS Simulator to use. Run by scripts/test-shared.sh and
scripts/build-ios.sh.

OTTAM_IOS_SIMULATOR names one by device name or UDID. Without it, pick a booted
iPhone, else the first iPhone on the newest iOS, among the iOS versions that
shared/ supports and the selected Xcode has an SDK for.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys

# The deployment target in shared/Package.swift.
MINIMUM = (26, 0)


def major_minor(version: str) -> tuple[int, int]:
    major, minor = (re.split(r"[.-]", version) + ["0"])[:2]
    return int(major), int(minor)


def choose(listing: dict, sdk: tuple[int, int], wanted: str = "") -> str:
    """The chosen UDID; LookupError says why there is none."""
    devices = [
        (major_minor(runtime.split(".iOS-")[1]), device)
        for runtime, found in listing["devices"].items()
        if ".iOS-" in runtime
        for device in found
    ]
    # Stable, so devices keep simctl's order within one iOS version.
    devices.sort(key=lambda entry: entry[0], reverse=True)

    if wanted:
        named = [entry for entry in devices if wanted in (entry[1]["udid"], entry[1]["name"])]
        if not named:
            raise LookupError(f"no iOS Simulator named '{wanted}'")
        version, device = named[0]
        if version < MINIMUM:
            raise LookupError("'{}' runs iOS {}.{}; iOS {}.{} or later is needed".format(
                wanted, *version, *MINIMUM))
        return device["udid"]

    iphones = [
        device for version, device in devices
        if MINIMUM <= version <= sdk and ".iPhone-" in device["deviceTypeIdentifier"]
    ]
    if not iphones:
        raise LookupError("no iPhone simulator with iOS {}.{} to {}.{} is installed".format(
            *MINIMUM, *sdk))
    return min(iphones, key=lambda device: device["state"] != "Booted")["udid"]


def xcrun(*arguments: str) -> str:
    return subprocess.check_output(["xcrun", *arguments], text=True)


if __name__ == "__main__":
    try:
        print(choose(
            json.loads(xcrun("simctl", "list", "devices", "available", "--json")),
            major_minor(xcrun("--sdk", "iphonesimulator", "--show-sdk-version").strip()),
            os.environ.get("OTTAM_IOS_SIMULATOR", ""),
        ))
    except LookupError as error:
        sys.exit(str(error))
