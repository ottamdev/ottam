"""Quit the installed Ottam, swap in a staged build, and relaunch it.

Usage: swap_installed_app.py <staged app> <installed app>

install-local.sh runs this, possibly from a terminal inside the app being
replaced, so the work happens in a session of its own that outlives the app.
Ctrl+C cancels it until the app has quit.
"""
import ctypes
import os
import shutil
import signal
import subprocess
import sys
import time

RENAME_SWAP = 2  # <sys/stdio.h>

# Seconds.
ORPHAN_GRACE = 30  # for the app to quit after the terminal that asked is gone
HELPER_TIMEOUT = 30  # for ottam-core and other helpers to exit after the app
SETTLE_TIME = 5  # the new app must stay open before the old one is deleted


class Cancelled(Exception):
    pass


def cancel(*_):
    raise Cancelled


def running(path):
    """Pids of the executable at path, or of any inside it when it ends in /."""
    listing = subprocess.run(
        ["ps", "-axo", "pid=,comm="], capture_output=True, text=True, errors="replace", check=True
    ).stdout
    rows = (line.split(None, 1) for line in listing.splitlines())
    return [
        row[0] for row in rows
        if len(row) == 2 and (row[1] == path or path.endswith("/") and row[1].startswith(path))
    ]


def wait_for_exit(path, timeout):
    deadline = time.monotonic() + timeout
    while running(path):
        if time.monotonic() > deadline:
            return False
        time.sleep(0.2)
    return True


def request_quit(pid):
    script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "quit_app.swift")
    return subprocess.run(["swift", script, pid]).returncode == 0


def wait_for_quit(executable, parent):
    """Wait as long as Ottam's quit question stays open.

    Losing the terminal is normal when it is inside Ottam, but then the app
    exits too. If it stays open, nobody is waiting for this install any more.
    """
    orphaned = None
    while running(executable):
        if os.getppid() != parent:
            orphaned = orphaned or time.monotonic()
            if time.monotonic() - orphaned > ORPHAN_GRACE:
                raise Cancelled
        time.sleep(0.2)


def swap(staged, installed):
    """Exchange the two bundles in one step, so neither path is ever missing."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(staged), os.fsencode(installed), RENAME_SWAP) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), installed)


def launch(app):
    # `open` hands its environment to the app, so it gets none of this shell's:
    # OTTAM_* variables would point the app at another home.
    environment = {name: os.environ[name] for name in ("HOME", "USER", "LOGNAME") if name in os.environ}
    environment["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
    return subprocess.run([shutil.which("open"), app], env=environment).returncode == 0


def discard(staged):
    """Delete the bundle in the staging folder, and the folder if that empties it."""
    shutil.rmtree(staged, ignore_errors=True)
    try:
        os.rmdir(os.path.dirname(staged))
    except OSError:
        pass


def install(staged, installed, parent):
    if not os.path.exists(installed):
        os.rename(staged, installed)
        discard(staged)
        print(f"Installed {installed}.")
        return 0

    executable = f"{installed}/Contents/MacOS/Ottam"
    pids = running(executable)

    def give_up(message):
        """Leave the old app installed, and open if it was."""
        print(message)
        discard(staged)
        if pids and not running(executable):
            launch(installed)
        return 1

    try:
        for pid in pids:
            if not request_quit(pid) and running(executable):
                return give_up("Couldn't ask Ottam to quit, so nothing was installed.")
        wait_for_quit(executable, parent)
        # Too late to cancel. Not SIG_IGN, which child processes would inherit.
        signal.signal(signal.SIGTERM, lambda *_: None)
    except Cancelled:
        return give_up("Cancelled; nothing was installed. If Ottam is still asking to quit, cancel that too.")

    if not wait_for_exit(f"{installed}/Contents/", HELPER_TIMEOUT):
        left = ", ".join(running(f"{installed}/Contents/"))
        return give_up(f"Ottam is still running (pid {left}), so nothing was installed.")
    try:
        swap(staged, installed)
    except OSError as error:
        return give_up(f"Couldn't replace the app, so the old one is still installed: {error}")

    if pids:
        opened = launch(installed)
        time.sleep(SETTLE_TIME)
        if not opened or not running(executable):
            wait_for_exit(f"{installed}/Contents/", HELPER_TIMEOUT)
            try:
                swap(staged, installed)
            except OSError as error:
                print(f"The new app didn't stay open. The old one is at {staged}: {error}")
                return 1
            return give_up("The new app didn't stay open, so the old one is back.")
    discard(staged)
    print(f"Installed {installed}.")
    return 0


def main():
    staged, installed = sys.argv[1:3]
    parent = os.getpid()
    child = os.fork()
    if child:
        # Replaces the ignored SIGINT inherited from install-local.sh.
        signal.signal(signal.SIGINT, lambda *_: os.kill(child, signal.SIGTERM))
        sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]))
    signal.signal(signal.SIGTERM, cancel)
    os.setsid()
    sys.exit(install(staged, installed, parent))


if __name__ == "__main__":
    main()
