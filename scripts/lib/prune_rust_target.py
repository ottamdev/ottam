"""Keep one Cargo target dir under a size cap without breaking a build in it.

`scripts/prune-rust-target.sh` validates the cap and runs this as
`prune_rust_target.py <target-dir> <cap-bytes>`. Over the cap it removes
incremental compilation data, least recently compiled first, down to
LOW_WATERMARK of the cap; that keeps every finished artifact, so up-to-date
builds stay no-ops. Only if the target is still over the cap does it clean
fully, which makes the next build cold. It removes nothing unless it holds
every Cargo lock in the target, and skips instead of waiting when one is held
or the expected lock files are missing. Policy: docs/operations/rust-targets.md.
"""
from __future__ import annotations

import fcntl
import os
import shutil
import sys

# The locks Cargo holds on each profile dir (`debug`, `release`,
# `<triple>/debug`, ...) while it builds there.
LOCK_NAMES = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")
LOW_WATERMARK = 0.75
# Removed entries are renamed in here first, so an interrupted prune leaves
# only this dir behind; the next locked run deletes it.
TRASH = ".ottam-prune-trash"
KEEP_AT_TOP = ("CACHEDIR.TAG", TRASH)
GIB = 1 << 30


def notice(message: str) -> None:
    print(f"prune-rust-target: {message}", file=sys.stderr)


def gib(size: int) -> str:
    return f"{size / GIB:.2f} GB"


class Usage:
    """Allocated bytes under a dir, counting a hard-linked file once."""

    def __init__(self, top: str) -> None:
        self.size_of: dict[int, int] = {}
        self.links: dict[int, int] = {}
        for path, inode, size in files_under(top):
            self.size_of[inode] = size
            self.links[inode] = self.links.get(inode, 0) + 1
        self.used = sum(self.size_of.values())

    def forget(self, top: str) -> None:
        """Account for removing `top`: a file's bytes go once no link remains."""
        for _, inode, _ in files_under(top):
            if inode not in self.links:
                continue
            self.links[inode] -= 1
            if self.links[inode] == 0:
                self.used -= self.size_of[inode]


def files_under(top: str):
    for root, _, names in os.walk(top):
        for name in names:
            path = os.path.join(root, name)
            try:
                status = os.lstat(path)
            except FileNotFoundError:
                continue
            yield path, status.st_ino, status.st_blocks * 512


def profile_dirs(target: str) -> list[str]:
    """`<target>/<profile>` and `<target>/<triple>/<profile>` dirs."""
    def is_profile(path: str) -> bool:
        return os.path.isdir(os.path.join(path, ".fingerprint")) or any(
            os.path.lexists(os.path.join(path, name)) for name in LOCK_NAMES)

    found = []
    for entry in sorted(os.scandir(target), key=lambda e: e.name):
        if entry.name == TRASH or not entry.is_dir(follow_symlinks=False):
            continue
        if is_profile(entry.path):
            found.append(entry.path)
            continue
        for child in sorted(os.scandir(entry.path), key=lambda e: e.name):
            if child.is_dir(follow_symlinks=False) and is_profile(child.path):
                found.append(child.path)
    return found


def lock_target(target: str) -> tuple[list[int], str]:
    """Every Cargo lock in the target, taken without waiting, or why not."""
    profiles = profile_dirs(target)
    if not profiles:
        return [], "no Cargo profile dir found"
    held: list[int] = []
    for profile in profiles:
        for name in LOCK_NAMES:
            path = os.path.join(profile, name)
            try:
                descriptor = os.open(path, os.O_RDONLY)
            except FileNotFoundError:
                release(held)
                return [], f"{path} is missing, so this Cargo's lock layout is unknown"
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(descriptor)
                release(held)
                return [], f"{path} is held by a running Cargo"
            held.append(descriptor)
    return held, ""


def release(descriptors: list[int]) -> None:
    for descriptor in descriptors:
        os.close(descriptor)


def incremental_units(target: str) -> list[str]:
    """Incremental unit dirs, least recently compiled first."""
    units = []
    for profile in profile_dirs(target):
        incremental = os.path.join(profile, "incremental")
        if not os.path.isdir(incremental):
            continue
        for entry in os.scandir(incremental):
            if not entry.is_dir(follow_symlinks=False):
                continue
            # rustc writes a new session dir on every compilation of the unit.
            newest = entry.stat(follow_symlinks=False).st_mtime
            for child in os.scandir(entry.path):
                newest = max(newest, child.stat(follow_symlinks=False).st_mtime)
            units.append((newest, entry.path))
    return [path for _, path in sorted(units)]


class Trash:
    def __init__(self, target: str) -> None:
        self.root = os.path.join(target, TRASH)
        self.count = 0

    def take(self, path: str) -> None:
        os.makedirs(self.root, exist_ok=True)
        self.count += 1
        os.rename(path, os.path.join(self.root, f"{self.count}-{os.path.basename(path)}"))

    def empty(self) -> None:
        if os.path.lexists(self.root):
            shutil.rmtree(self.root)


def clean_fully(target: str, trash: Trash) -> None:
    """Remove everything but the lock files and the dirs that hold them.

    The lock files stay so a Cargo waiting on one, or starting next, still
    locks the same file this run holds.
    """
    keep_files = {os.path.join(target, name) for name in KEEP_AT_TOP}
    keep_dirs = {target}
    for profile in profile_dirs(target):
        keep_files.update(os.path.join(profile, name) for name in LOCK_NAMES)
        parent = profile
        while parent != target:
            keep_dirs.add(parent)
            parent = os.path.dirname(parent)

    def evacuate(directory: str) -> None:
        for entry in sorted(os.scandir(directory), key=lambda e: e.name):
            if entry.path in keep_files:
                continue
            if entry.path in keep_dirs and entry.is_dir(follow_symlinks=False):
                evacuate(entry.path)
            else:
                trash.take(entry.path)

    evacuate(target)


def prune(target: str, cap: int) -> None:
    trash = Trash(target)
    over_cap = Usage(target).used > cap
    if not over_cap and not os.path.lexists(trash.root):
        return
    held, reason = lock_target(target)
    if not held:
        if over_cap:
            notice(f"{target} is over the {gib(cap)} cap, but pruning was skipped: {reason}")
        return
    try:
        trash.empty()
        usage = Usage(target)
        if usage.used <= cap:
            return
        before = usage.used
        goal = int(cap * LOW_WATERMARK)
        removed = 0
        for unit in incremental_units(target):
            if usage.used <= goal:
                break
            usage.forget(unit)
            trash.take(unit)
            removed += 1
        if usage.used <= cap:
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap; removed {removed} "
                   f"incremental dirs, now {gib(usage.used)} (finished artifacts kept)")
        else:
            clean_fully(target, trash)
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap, and incremental data "
                   "was not enough; cleaned it (next build is cold)")
        trash.empty()
    finally:
        release(held)


def main(argv: list[str]) -> int:
    if len(argv) != 3 or not argv[2].isdigit():
        print("usage: prune_rust_target.py <target-dir> <cap-bytes>", file=sys.stderr)
        return 64
    prune(os.path.abspath(argv[1]), int(argv[2]))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
