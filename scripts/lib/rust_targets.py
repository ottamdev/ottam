"""List what scripts/test-rust-core.sh selects, from `cargo metadata --no-deps`
on stdin, so every target Cargo knows is either run or refused.

Prints tab-separated lines:
  no-lib   <package>            a crate without a library
  fixture  <binary> <package>   a package whose files name a fixture binary
  test     <name>   <package>   an integration test
"""
from __future__ import annotations

import json
from pathlib import Path
import sys

FIXTURE_PREFIX = "ottam-test-"
LIBRARY_KINDS = {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}


def names_in_sources(directory: Path, names: list[str]) -> set[str]:
    found = set()
    for path in directory.rglob("*.rs"):
        text = path.read_text(encoding="utf-8")
        found.update(name for name in names if name in text)
    return found


def describe(metadata: dict) -> list[tuple[str, ...]]:
    """The lines to print; ValueError names a target no selection would run."""
    lines, tests, fixtures = [], {}, []
    for package in metadata["packages"]:
        has_library = False
        for target in package["targets"]:
            kinds = set(target["kind"])
            if kinds & LIBRARY_KINDS:
                has_library = True
            elif "test" in kinds:
                tests.setdefault(target["name"], []).append(package["name"])
            elif "bin" in kinds:
                if target["name"].startswith(FIXTURE_PREFIX):
                    fixtures.append(target["name"])
            elif target["test"]:
                raise ValueError(f"{package['name']}: no test selection runs {'/'.join(sorted(kinds))} "
                                 f"target '{target['name']}'")
        if not has_library:
            lines.append(("no-lib", package["name"]))
    for package in metadata["packages"]:
        directory = Path(package["manifest_path"]).parent
        for fixture in sorted(names_in_sources(directory, fixtures)):
            lines.append(("fixture", fixture, package["name"]))
    for name, packages in sorted(tests.items()):
        if len(packages) > 1:
            raise ValueError(f"integration test '{name}' is in more than one crate, and `--workspace --test` "
                             f"would run them all; rename one: {', '.join(sorted(packages))}")
        lines.append(("test", name, packages[0]))
    return lines


def main() -> int:
    try:
        lines = describe(json.load(sys.stdin))
    except ValueError as error:
        print(f"rust_targets.py: {error}", file=sys.stderr)
        return 1
    for line in lines:
        print("\t".join(line))
    return 0


if __name__ == "__main__":
    sys.exit(main())
