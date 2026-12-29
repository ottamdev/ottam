"""Keep one Cargo target dir under a size cap without breaking a build in it.

`scripts/prune-rust-target.sh` validates the cap and runs this as
`prune_rust_target.py <target-dir> <cap-bytes>`. Over the cap it removes
incremental compilation data, least recently compiled first, down to
LOW_WATERMARK of the cap; that keeps every finished artifact, so up-to-date
builds stay no-ops. Only if the target is still over the cap does it clean
the profile dirs fully, which makes the next build cold.

It changes nothing unless it holds every Cargo lock of every profile dir it
found, and it works only inside those dirs, through descriptors opened
without following symlinks, checked against what was listed, and kept on the
target's filesystem and mount. It assumes a target dir owned by the
developer: an unusual layout is refused with a notice, not defended against,
and a pruning problem never fails the calling build.
Policy: docs/operations/rust-targets.md.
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
# An earlier version kept it at the top of the target; that one is removed
# only while every lock is held, and never counts toward the cap.
TRASH = ".ottam-prune-trash"
# The dirs Cargo keeps in a profile dir; a full clean moves only these and
# the regular files beside them.
CARGO_PROFILE_DIRS = ("deps", "build", ".fingerprint", "incremental", "examples")
# Cargo's own small files at the top of a target; never worth a notice.
CARGO_METADATA = ("CACHEDIR.TAG", ".rustc_info.json")
# Linux mount identity. Cargo takes no locks on NFS there, so holding them
# proves nothing; a filesystem that cannot be classified is skipped too.
MOUNTINFO = "/proc/self/mountinfo"
FDINFO = "/proc/self/fdinfo"
NFS_TYPES = ("nfs", "nfs4")
PLATFORM = sys.platform
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
# Non-blocking, so a FIFO in place of a lock file cannot stall the open.
LOCK_FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
GIB = 1 << 30


class Skip(Exception):
    """Stop pruning and leave the rest of the target as it is."""


def notice(message: str) -> None:
    print(f"prune-rust-target: {message}", file=sys.stderr)


def gib(size: int) -> str:
    return f"{size / GIB:.2f} GB"


def on_linux() -> bool:
    return PLATFORM.startswith("linux")


def mount_id(descriptor: int):
    """The Linux mount ID of an open descriptor, or None when it cannot be read."""
    try:
        with open(f"{FDINFO}/{descriptor}") as info:
            match = re.search(r"^mnt_id:\s*(\d+)\s*$", info.read(), re.M)
    except OSError:
        return None
    return int(match.group(1)) if match else None


def filesystem_type(mount: int, mountinfo: str):
    """The filesystem type of one mount ID in Linux's mount table, or None."""
    try:
        with open(mountinfo) as table:
            lines = table.read().splitlines()
    except OSError:
        return None
    for line in lines:
        fields = line.split()
        if fields and fields[0] == str(mount) and "-" in fields:
            separator = fields.index("-")
            if separator + 1 < len(fields):
                return fields[separator + 1]
    return None


def entries(dir_fd: int):
    """(name, lstat) for each entry of an open dir; never follows a symlink."""
    with os.scandir(dir_fd) as listing:
        for entry in listing:
            try:
                yield entry.name, entry.stat(follow_symlinks=False)
            except FileNotFoundError:
                continue


def lstat_at(dir_fd: int, name: str):
    try:
        return os.stat(name, dir_fd=dir_fd, follow_symlinks=False)
    except FileNotFoundError:
        return None


class Dirs:
    """Every descriptor this run opens, closed together at the end."""

    def __init__(self) -> None:
        self.open: list = []
        self.device = None
        self.mount = None

    def register(self, descriptor: int) -> int:
        self.open.append(descriptor)
        return descriptor

    def close(self, descriptor: int) -> None:
        self.open.remove(descriptor)
        os.close(descriptor)

    def close_all(self) -> None:
        while self.open:
            os.close(self.open.pop())

    def open_target(self, path: str) -> int:
        descriptor = self.register(os.open(path, DIR_FLAGS))
        self.device = os.fstat(descriptor).st_dev
        if on_linux():
            self.mount = mount_id(descriptor)
        return descriptor

    def classify_target(self, descriptor: int) -> None:
        """On Linux, refuse an NFS target or one whose filesystem is unknown."""
        if not on_linux():
            return
        kind = filesystem_type(self.mount, MOUNTINFO) if self.mount is not None else None
        if kind is None:
            raise Skip("its filesystem could not be classified from the mount table")
        if kind in NFS_TYPES:
            raise Skip("it is on NFS, where Cargo takes no locks")

    def descend(self, parent_fd: int, name: str, label: str, seen=None) -> int:
        """Open a subdir that is still the entry listed, on the target's mount."""
        seen = seen if seen is not None else lstat_at(parent_fd, name)
        if seen is None or not stat.S_ISDIR(seen.st_mode):
            raise Skip(f"{label} is not a real directory")
        if seen.st_dev != self.device:
            raise Skip(f"{label} is on another filesystem")
        try:
            descriptor = self.register(os.open(name, DIR_FLAGS, dir_fd=parent_fd))
        except OSError as error:
            raise Skip(f"{label} could not be opened ({error.strerror})")
        opened = os.fstat(descriptor)
        if (opened.st_dev, opened.st_ino) != (seen.st_dev, seen.st_ino):
            self.close(descriptor)
            raise Skip(f"{label} changed while it was being opened")
        if on_linux() and mount_id(descriptor) != self.mount:
            self.close(descriptor)
            raise Skip(f"{label} is on another mount")
        return descriptor


def walk(dirs: Dirs, dir_fd: int, label: str, strict: bool, omit=()):
    """((st_dev, st_ino), bytes) for everything under an open dir, dirs included.

    Symlinks count as themselves. Another filesystem or mount is left out,
    or, when `strict`, stops the prune.
    """
    for name, status in list(entries(dir_fd)):
        if name in omit:
            continue
        path = f"{label}/{name}"
        if status.st_dev != dirs.device:
            if strict:
                raise Skip(f"{path} is on another filesystem")
            continue
        yield (status.st_dev, status.st_ino), status.st_blocks * 512
        if stat.S_ISDIR(status.st_mode):
            try:
                child = dirs.descend(dir_fd, name, path, status)
            except Skip:
                if strict:
                    raise
                continue
            try:
                yield from walk(dirs, child, path, strict)
            finally:
                dirs.close(child)


class Usage:
    """Allocated bytes in the target; a hard-linked file counts once."""

    def __init__(self, dirs: Dirs, target_fd: int, omit=()) -> None:
        self.dirs = dirs
        self.size: dict = {}
        self.links: dict = {}
        root = os.fstat(target_fd)
        self.add((root.st_dev, root.st_ino), root.st_blocks * 512)
        for key, size in walk(dirs, target_fd, ".", strict=False, omit=omit):
            self.add(key, size)
        self.used = sum(self.size.values())

    def add(self, key, size: int) -> None:
        self.size[key] = size
        self.links[key] = self.links.get(key, 0) + 1

    def forget(self, parent_fd: int, name: str, label: str) -> None:
        """Account for removing one entry and everything under it.

        Strict: an entry holding another filesystem or mount stops the prune
        before it is moved.
        """
        status = lstat_at(parent_fd, name)
        if status is None:
            return
        keys = [(status.st_dev, status.st_ino)]
        if stat.S_ISDIR(status.st_mode):
            child = self.dirs.descend(parent_fd, name, label, status)
            try:
                keys += [key for key, _ in walk(self.dirs, child, label, strict=True)]
            finally:
                self.dirs.close(child)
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
        self.trash_fd = None
        self.taken = 0

    def take(self, dirs: Dirs, parent_fd: int, name: str) -> None:
        """Rename an entry into this profile's trash, a checked dir on the same mount."""
        if self.trash_fd is None:
            try:
                os.mkdir(TRASH, dir_fd=self.fd)
            except FileExistsError:
                pass
            self.trash_fd = dirs.descend(self.fd, TRASH, f"{self.label}/{TRASH}")
        self.taken += 1
        os.rename(name, f"{os.getpid()}-{self.taken}-{name}",
                  src_dir_fd=parent_fd, dst_dir_fd=self.trash_fd)

    def empty_trash(self, dirs: Dirs) -> None:
        if self.trash_fd is not None:
            dirs.close(self.trash_fd)
            self.trash_fd = None
        if lstat_at(self.fd, TRASH) is not None:
            remove(dirs, self.fd, TRASH, f"{self.label}/{TRASH}")


def remove(dirs: Dirs, parent_fd: int, name: str, label: str) -> None:
    """Delete one entry without following symlinks or leaving the target's mount."""
    status = lstat_at(parent_fd, name)
    if status is None:
        return
    if not stat.S_ISDIR(status.st_mode):
        os.unlink(name, dir_fd=parent_fd)
        return
    child = dirs.descend(parent_fd, name, label, status)
    try:
        for entry, _ in list(entries(child)):
            remove(dirs, child, entry, f"{label}/{entry}")
    finally:
        dirs.close(child)
    os.rmdir(name, dir_fd=parent_fd)


def is_profile(dir_fd: int) -> bool:
    names = {name for name, _ in entries(dir_fd)}
    return ".fingerprint" in names or any(name in names for name in LOCK_NAMES)


def find_profiles(dirs: Dirs, target_fd: int) -> list:
    """Open `<profile>` and `<triple>/<profile>` dirs on the target's mount."""
    found = []

    def real_dirs(dir_fd, prefix):
        for name, status in sorted(entries(dir_fd)):
            if name == TRASH or not stat.S_ISDIR(status.st_mode):
                continue
            try:
                yield name, dirs.descend(dir_fd, name, f"{prefix}{name}", status)
            except Skip:
                continue

    for name, top_fd in real_dirs(target_fd, ""):
        if is_profile(top_fd):
            found.append(Profile(name, name, top_fd))
            continue
        for child, child_fd in real_dirs(top_fd, f"{name}/"):
            if is_profile(child_fd):
                found.append(Profile(f"{name}/{child}", name, child_fd))
            else:
                dirs.close(child_fd)
        dirs.close(top_fd)
    return found


def nested_profile(dirs: Dirs, profile: Profile):
    """A child dir holding Cargo lock files: a custom profile named like a triple
    can hold a cross build's profile, which this run never locked."""
    for name, status in list(entries(profile.fd)):
        if name == TRASH or not stat.S_ISDIR(status.st_mode):
            continue
        try:
            child = dirs.descend(profile.fd, name, f"{profile.label}/{name}", status)
        except Skip:
            continue
        try:
            if any(entry in LOCK_NAMES for entry, _ in entries(child)):
                return name
        finally:
            dirs.close(child)
    return None


def lock(dirs: Dirs, profiles: list) -> None:
    """Every Cargo lock of every profile, taken without waiting."""
    for profile in profiles:
        for name in LOCK_NAMES:
            path = f"{profile.label}/{name}"
            try:
                descriptor = dirs.register(os.open(name, LOCK_FLAGS, dir_fd=profile.fd))
            except FileNotFoundError:
                raise Skip(f"{path} is missing, so this Cargo's lock layout is unknown")
            except OSError as error:
                raise Skip(f"{path} could not be opened ({error.strerror})")
            if not stat.S_ISREG(os.fstat(descriptor).st_mode):
                raise Skip(f"{path} is not a regular file")
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Skip(f"{path} is held by a running Cargo")
            except OSError as error:
                raise Skip(f"{path} could not be locked ({error.strerror})")


def evict_incremental(dirs: Dirs, profiles: list, usage: Usage, goal: int) -> int:
    """Remove incremental unit dirs, least recently compiled first, until `goal`."""
    units = []
    for profile in profiles:
        label = f"{profile.label}/incremental"
        if lstat_at(profile.fd, "incremental") is None:
            continue
        try:
            incremental = dirs.descend(profile.fd, "incremental", label)
        except Skip as reason:
            notice(f"skipped {label}: {reason}")
            continue
        for name, status in entries(incremental):
            if not stat.S_ISDIR(status.st_mode):
                continue
            # rustc writes a new session dir on every compilation of the unit.
            newest = status.st_mtime
            try:
                unit = dirs.descend(incremental, name, f"{label}/{name}", status)
            except Skip:
                continue
            try:
                for _, child in entries(unit):
                    newest = max(newest, child.st_mtime)
            finally:
                dirs.close(unit)
            units.append((newest, label, name, profile, incremental))
    removed = 0
    for _, label, name, profile, incremental in sorted(units, key=lambda unit: unit[:3]):
        if usage.used <= goal:
            break
        usage.forget(incremental, name, f"{label}/{name}")
        profile.take(dirs, incremental, name)
        removed += 1
    return removed


def check_tree(dirs: Dirs, parent_fd: int, name: str, label: str, seen) -> None:
    """Refuse a dir holding a symlinked-in, replaced, or mounted dir anywhere below."""
    child = dirs.descend(parent_fd, name, label, seen)
    try:
        for _ in walk(dirs, child, label, strict=True):
            pass
    finally:
        dirs.close(child)


def clean_fully(dirs: Dirs, target_fd: int, profiles: list) -> None:
    """Empty each locked profile dir of what Cargo keeps there.

    Only the dirs in CARGO_PROFILE_DIRS, each checked all the way down, and
    the regular files at the top move; the lock files stay, so a Cargo
    waiting on one, or starting next, locks the same file this run holds.
    Any other entry, such as a profile dir nested after the ambiguity check,
    stays. Nothing outside the locked dirs is touched.
    """
    for profile in profiles:
        for name, status in list(entries(profile.fd)):
            if name in LOCK_NAMES or name == TRASH:
                continue
            label = f"{profile.label}/{name}"
            try:
                if stat.S_ISDIR(status.st_mode) and name in CARGO_PROFILE_DIRS:
                    check_tree(dirs, profile.fd, name, label, status)
                elif not stat.S_ISREG(status.st_mode):
                    raise Skip("not an entry Cargo keeps in a profile dir")
                elif status.st_dev != dirs.device:
                    raise Skip(f"{label} is on another filesystem")
            except Skip as reason:
                notice(f"left {label} in place: {reason}")
                continue
            profile.take(dirs, profile.fd, name)
    locked_tops = {profile.top for profile in profiles}
    unlocked = sorted(name for name, _ in entries(target_fd)
                      if name not in locked_tops and name not in CARGO_METADATA and name != TRASH)
    if unlocked:
        notice(f"left {', '.join(unlocked)} in place: not a Cargo profile dir it had locked")


def prune(target: str, cap: int) -> None:
    target = os.path.realpath(target)
    dirs = Dirs()
    over_cap = has_trash = legacy = False
    try:
        try:
            target_fd = dirs.open_target(target)
        except OSError:
            return
        legacy = lstat_at(target_fd, TRASH) is not None
        usage = Usage(dirs, target_fd, omit=(TRASH,))
        profiles = find_profiles(dirs, target_fd)
        over_cap = usage.used > cap
        has_trash = legacy or any(lstat_at(profile.fd, TRASH) is not None for profile in profiles)
        if not over_cap and not has_trash:
            return
        dirs.classify_target(target_fd)
        if not profiles:
            raise Skip("no Cargo profile dir found")
        lock(dirs, profiles)
        working = []
        for profile in profiles:
            nested = nested_profile(dirs, profile)
            if nested:
                notice(f"skipped {profile.label}: it holds {nested}, another profile dir with Cargo locks")
            else:
                working.append(profile)
        if legacy:
            # Every lock is held, so no build can be using it.
            remove(dirs, target_fd, TRASH, TRASH)
        for profile in working:
            profile.empty_trash(dirs)
        usage = Usage(dirs, target_fd)
        if usage.used <= cap or not working:
            return
        before = usage.used
        removed = evict_incremental(dirs, working, usage, int(cap * LOW_WATERMARK))
        if usage.used <= cap:
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap; removed {removed} "
                   f"incremental dirs, now {gib(usage.used)} (finished artifacts kept)")
        else:
            clean_fully(dirs, target_fd, working)
            notice(f"{target} was {gib(before)}, over the {gib(cap)} cap, and incremental data "
                   "was not enough; cleaned it (next build is cold)")
        for profile in working:
            profile.empty_trash(dirs)
    except Skip as reason:
        report_skip(target, cap, over_cap, legacy, str(reason))
    except OSError as error:
        # EXDEV from a rename, a permission problem, an entry that vanished.
        code = errno.errorcode.get(error.errno, "OSError")
        report_skip(target, cap, over_cap, legacy, f"{code}: {error.strerror or error}")
    finally:
        dirs.close_all()


def report_skip(target: str, cap: int, over_cap: bool, legacy: bool, reason: str) -> None:
    if over_cap:
        notice(f"{target} is over the {gib(cap)} cap, but pruning was skipped: {reason}")
    else:
        notice(f"{target}: left the trash of an earlier prune in place: {reason}")
    if legacy:
        notice(f"{target}/{TRASH}, left by an earlier version, stays until a locked run "
               "removes it; it does not count toward the cap")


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
