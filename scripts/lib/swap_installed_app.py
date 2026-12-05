"""Quit the installed Ottam, swap in a staged build, and relaunch it.

Usage: swap_installed_app.py <staged app> <installed app> [quit timeout]

install-local.sh runs this, possibly from a terminal inside the app being
replaced, so the work happens in a session of its own that outlives the app.
"""
import ctypes
import os
import shutil
import subprocess
import sys
import time

RENAME_SWAP = 2  # <sys/stdio.h>

# Quits one process the way its Quit menu item would, so Ottam can still ask
# about working agents. Quitting by name or bundle id could hit another copy.
QUIT = """
ObjC.import("AppKit")
function run(argv) {
  return $.NSRunningApplication
    .runningApplicationWithProcessIdentifier(Number(argv[0])).terminate
}
"""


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


def install(staged, installed, quit_timeout):
    if not os.path.exists(installed):
        os.rename(staged, installed)
        print(f"Installed {installed}.")
        return 0

    executable = f"{installed}/Contents/MacOS/Ottam"
    pids = running(executable)
    for pid in pids:
        subprocess.run(["osascript", "-l", "JavaScript", "-e", QUIT, pid], stdout=subprocess.DEVNULL)
    if not wait_for_exit(executable, quit_timeout):
        print("Ottam didn't quit, so nothing was installed.")
        return 1
    # ottam-core finishes its own shutdown just after the app exits.
    wait_for_exit(f"{installed}/Contents/", 10)

    try:
        swap(staged, installed)
    except OSError as error:
        print(f"Couldn't replace the app, so the old one is still installed: {error}")
        if pids:
            launch(installed)
        return 1
    if pids and not launch(installed):
        swap(staged, installed)
        launch(installed)
        print("The new app didn't open, so the old one is back.")
        return 1
    print(f"Installed {installed}.")
    return 0


def main():
    staged, installed = sys.argv[1:3]
    quit_timeout = float(sys.argv[3]) if len(sys.argv) > 3 else 120
    child = os.fork()
    if child:
        sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]))
    os.setsid()
    try:
        status = install(staged, installed, quit_timeout)
    finally:
        # The replaced app after a swap, or the unused build without one. Its
        # folder goes only if that leaves it empty.
        shutil.rmtree(staged, ignore_errors=True)
        try:
            os.rmdir(os.path.dirname(staged))
        except OSError:
            pass
    sys.exit(status)


if __name__ == "__main__":
    main()
