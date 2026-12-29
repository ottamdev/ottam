"""Keep one Cargo target dir under a size cap without breaking a build in it.

`scripts/prune-rust-target.sh` validates the cap and runs this as
`prune_rust_target.py <target-dir> <cap-bytes>`. Over the cap it removes
incremental compilation data, least recently compiled first, down to
LOW_WATERMARK of the cap; that keeps every finished artifact, so up-to-date
builds stay no-ops. Only if the target is still over the cap does it clean
the profile dirs fully, which makes the next build cold.

It changes nothing unless it holds every Cargo lock of every profile dir it
found, and it works only inside those dirs, through descriptors opened
without following symlinks and without leaving the target's filesystem.
Anything it cannot do safely is skipped with a notice; it never fails the
calling build. Policy: docs/operations/rust-targets.md.
"""
from __future__ import annotations

import errno
import fcntl
import os
import re
import stat
import sys

# The locks Cargo holds on each profile dir (`debug`, `release`,
# `<triple>/debug`, ...) while it builds there.
LOCK_NAMES = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")
LOW_WATERMARK = 0.75
# Removed entries are renamed into this dir inside their own profile dir first,
# so an interrupted prune leaves only this dir; the next locked run deletes it.
TRASH = ".ottam-prune-trash"
# Cargo's own small files at the top of a target; never worth a notice.
CARGO_METADATA = ("CACHEDIR.TAG", ".rustc_info.json")
# Cargo does not lock on NFS on Linux, so holding the lock proves nothing there.
MOUNTINFO = "/proc/self/mountinfo"
PLATFORM = sys.platform
NFS_TYPES = ("nfs", "nfs4")
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
GIB = 1 << 30


class Skip(Exception):
    """Stop pruning and leave the rest of the target as it is."""


def notice(message: str) -> None:
    print(f"prune-rust-target: {message}", file=sys.stderr)


def gib(size: int) -> str:
    return f"{size / GIB:.2f} GB"


def open_dir(name: str, dir_fd: int | None = None) -> int:
    """A real directory: a symlink in the last component fails instead."""
    return os.open(name, DIR_FLAGS, dir_fd=dir_fd)


def entries(dir_fd: int):
    """(name, lstat) for each entry of an open dir; never follows a symlink."""
    with os.scandir(dir_fd) as listing:
        for entry in listing:
            try:
                yield entry.name, entry.stat(follow_symlinks=False)
            except FileNotFoundError:
                continue


def walk(dir_fd: int, device: int):
    """((st_dev, st_ino), bytes) for everything under an open dir, dirs included.

    Symlinks are counted as themselves, and anything on another filesystem is
    left out.
    """
    for name, status in list(entries(dir_fd)):
        if status.st_dev != device:
            continue
        yield (status.st_dev, status.st_ino), status.st_blocks * 512
        if stat.S_ISDIR(status.st_mode):
            try:
                child = open_dir(name, dir_fd)
            except OSError:
                continue
            try:
                yield from walk(child, device)
            finally:
                os.close(child)


class Usage:
    """Allocated bytes in the target; a hard-linked file counts once."""

    def __init__(self, target_fd: int, device: int) -> None:
        self.device = device
        self.size: dict = {}
        self.links: dict = {}
        root = os.fstat(target_fd)
        self.add((root.st_dev, root.st_ino), root.st_blocks * 512)
        for key, size in walk(target_fd, device):
            self.add(key, size)
        self.used = sum(self.size.values())

    def add(self, key, size: int) -> None:
        self.size[key] = size
        self.links[key] = self.links.get(key, 0) + 1

    def forget(self, parent_fd: int, name: str) -> None:
        """Account for removing one entry and everything under it."""
        status = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
        keys = [(status.st_dev, status.st_ino)]
        if stat.S_ISDIR(status.st_mode):
            child = open_dir(name, parent_fd)
            try:
                keys += [key for key, _ in walk(child, self.device)]
            finally:
                os.close(child)
        for key in keys:
            if key in self.links:
                self.links[key] -= 1
                if self.links[key] == 0:
                    self.used -= self.size[key]


class Profile:
    """A profile dir found before locking; everything later goes through `fd`."""

    def __init__(self, label: str, top: str, fd: int) -> None:
        self.label = label
        self.top = top
        self.fd = fd
        self.trash_fd: int | None = None
        self.taken = 0

    def has(self, name: str) -> bool:
        try:
            os.stat(name, dir_fd=self.fd, follow_symlinks=False)
            return True
        except FileNotFoundError:
            return False

    def take(self, parent_fd: int, name: str) -> None:
        """Rename an entry into this profile's trash; never copies across filesystems."""
        if self.trash_fd is None:
            try:
                os.mkdir(TRASH, dir_fd=self.fd)
            except FileExistsError:
                pass
            self.trash_fd = open_dir(TRASH, self.fd)
        self.taken += 1
        os.rename(name, f"{os.getpid()}-{self.taken}-{name}",
                  src_dir_fd=parent_fd, dst_dir_fd=self.trash_fd)

    def empty_trash(self, device: int) -> None:
        if self.trash_fd is not None:
            os.close(self.trash_fd)
            self.trash_fd = None
        if self.has(TRASH):
            remove(self.fd, TRASH, device, f"{self.label}/{TRASH}")

    def close(self) -> None:
        for descriptor in (self.trash_fd, self.fd):
            if descriptor is not None:
                os.close(descriptor)


def remove(parent_fd: int, name: str, device: int, label: str) -> None:
    """Delete one entry without following symlinks or entering another filesystem."""
    status = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
    if not stat.S_ISDIR(status.st_mode):
        os.unlink(name, dir_fd=parent_fd)
        return
    if status.st_dev != device:
        raise Skip(f"{label} is on another filesystem")
    child = open_dir(name, parent_fd)
    try:
        for entry, _ in list(entries(child)):
            remove(child, entry, device, f"{label}/{entry}")
    finally:
        os.close(child)
    os.rmdir(name, dir_fd=parent_fd)


def is_profile(dir_fd: int) -> bool:
    names = {name for name, _ in entries(dir_fd)}
    return ".fingerprint" in names or any(name in names for name in LOCK_NAMES)


def find_profiles(target_fd: int, device: int) -> list:
    """Open `<profile>` and `<triple>/<profile>` dirs on the target's filesystem."""
    found = []

    def real_dirs(dir_fd):
        for name, status in sorted(entries(dir_fd)):
            if stat.S_ISDIR(status.st_mode) and status.st_dev == device and name != TRASH:
                try:
                    yield name, open_dir(name, dir_fd)
                except OSError:
                    continue

    for name, top_fd in real_dirs(target_fd):
        if is_profile(top_fd):
            found.append(Profile(name, name, top_fd))
            continue
        try:
            for child, child_fd in real_dirs(top_fd):
                if is_profile(child_fd):
                    found.append(Profile(f"{name}/{child}", name, child_fd))
                else:
                    os.close(child_fd)
        finally:
            os.close(top_fd)
    return found


def lock(profiles: list, held: list) -> None:
    """Every Cargo lock of every profile, taken without waiting; appends to `held`."""
    for profile in profiles:
        for name in LOCK_NAMES:
            path = f"{profile.label}/{name}"
            try:
                descriptor = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=profile.fd)
            except FileNotFoundError:
                raise Skip(f"{path} is missing, so this Cargo's lock layout is unknown")
            except OSError as error:
                raise Skip(f"{path} could not be opened ({error.strerror})")
            held.append(descriptor)
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Skip(f"{path} is held by a running Cargo")
            except OSError as error:
                raise Skip(f"{path} could not be locked ({error.strerror})")


def on_nfs(path: str, mountinfo: str) -> bool:
    """Whether the innermost mount holding `path` is NFS, from Linux's mount table."""
    try:
        with open(mountinfo) as table:
            lines = table.read().splitlines()
    except OSError:
        return False
    unescape = lambda field: re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), field)
    best, best_type = "", ""
    for line in lines:
        fields = line.split()
        if "-" not in fields or len(fields) < 5:
            continue
        mount_point = unescape(fields[4])
        fs_type = fields[fields.index("-") + 1] if fields.index("-") + 1 < len(fields) else ""
        inside = path == mount_point or path.startswith(mount_point.rstrip("/") + "/")
        # Later lines stack over earlier ones at the same mount point.
        if inside and len(mount_point) >= len(best):
            best, best_type = mount_point, fs_type
    return best_type in NFS_TYPES


def evict_incremental(profiles: list, usage: Usage, goal: int) -> int:
    """Remove incremental unit dirs, least recently compiled first, until `goal`."""
    units = []
    open_fds = []
    try:
        for profile in profiles:
            try:
                incremental = open_dir("incremental", profile.fd)
            except FileNotFoundError:
                continue
            except OSError:
                notice(f"skipped {profile.label}/incremental: not a real directory")
                continue
            open_fds.append(incremental)
            if os.fstat(incremental).st_dev != usage.device:
                notice(f"skipped {profile.label}/incremental: it is on another filesystem")
                continue
            for name, status in entries(incremental):
                if not stat.S_ISDIR(status.st_mode) or status.st_dev != usage.device:
                    continue
                # rustc writes a new session dir on every compilation of the unit.
                newest = status.st_mtime
                try:
                    unit = open_dir(name, incremental)
                except OSError:
                    continue
                try:
                    for _, child in entries(unit):
                        newest = max(newest, child.st_mtime)
                finally:
                    os.close(unit)
                units.append((newest, profile.label, name, profile, incremental))
        removed = 0
        for _, _, name, profile, incremental in sorted(units, key=lambda unit: unit[:3]):
            if usage.used <= goal:
                break
            usage.forget(incremental, name)
            profile.take(incremental, name)
            removed += 1
        return removed
    finally:
        for descriptor in open_fds:
            os.close(descriptor)


def clean_fully(target_fd: int, profiles: list, device: int) -> None:
    """Empty each locked profile dir except its lock files.

    The lock files stay so a Cargo waiting on one, or starting next, locks
    the same file this run holds. Nothing outside the locked dirs is touched.
    """
    for profile in profiles:
        for name, status in list(entries(profile.fd)):
            if name in LOCK_NAMES or name == TRASH:
                continue
            if status.st_dev != device:
                notice(f"left {profile.label}/{name} in place: it is on another filesystem")
                continue
            profile.take(profile.fd, name)
    locked_tops = {profile.top for profile in profiles}
    unlocked = sorted(name for name, _ in entries(target_fd)
                      if name not in locked_tops and name not in CARGO_METADATA)
    if unlocked:
        notice(f"left {', '.join(unlocked)} in place: not a Cargo profile dir it had locked")


def prune(target: str, cap: int) -> None:
    target = os.path.realpath(target)
    try:
        target_fd = open_dir(target)
    except OSError:
        return
    profiles: list = []
    held: list = []
    over_cap = has_trash = False
    try:
        device = os.fstat(target_fd).st_dev
        usage = Usage(target_fd, device)
        profiles = find_profiles(target_fd, device)
        over_cap = usage.used > cap
        has_trash = any(profile.has(TRASH) for profile in profiles)
        if not over_cap and not has_trash:
            return
        if PLATFORM.startswith("linux") and on_nfs(target, MOUNTINFO):
            raise Skip("it is on NFS, where Cargo takes no locks")
        if not profiles:
            raise Skip("no Cargo profile dir found")
        lock(profiles, held)
        for profile in profiles:
            profile.empty_trash(device)
        usage = Usage(target_fd, device)
        if usage.used <= cap:
            return
        before = usage.used
        removed = evict_incremental(profiles, usage, int(cap * LOW_WATERMARK))
        if usage.used <= cap:
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap; removed {removed} "
                   f"incremental dirs, now {gib(usage.used)} (finished artifacts kept)")
        else:
            clean_fully(target_fd, profiles, device)
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap, and incremental data "
                   "was not enough; cleaned it (next build is cold)")
        for profile in profiles:
            profile.empty_trash(device)
    except Skip as reason:
        report_skip(target, cap, over_cap, str(reason))
    except OSError as error:
        # EXDEV from a rename, a permission problem, an entry that vanished.
        code = errno.errorcode.get(error.errno, "OSError")
        report_skip(target, cap, over_cap, f"{code}: {error.strerror or error}")
    finally:
        for descriptor in held:
            os.close(descriptor)
        for profile in profiles:
            profile.close()
        os.close(target_fd)


def report_skip(target: str, cap: int, over_cap: bool, reason: str) -> None:
    if over_cap:
        notice(f"{target} is over the {gib(cap)} cap, but pruning was skipped: {reason}")
    else:
        notice(f"{target}: left the trash of an earlier prune in place: {reason}")


def main(argv: list) -> int:
    if len(argv) != 3 or not argv[2].isdigit():
        print("usage: prune_rust_target.py <target-dir> <cap-bytes>", file=sys.stderr)
        return 64
    try:
        prune(argv[1], int(argv[2]))
    except Exception as error:  # A prune problem must never fail the build.
        notice(f"pruning {argv[1]} failed and was skipped: {error!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
