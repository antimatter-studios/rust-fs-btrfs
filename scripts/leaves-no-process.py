#!/usr/bin/env python3
"""leaves-no-process.py COMMAND...  run COMMAND, and fail if it leaves a process running.

A script test that boots the stand-in guest left the harness's watchdog behind,
in a session of its own, so stopping the test's process group never reached it.

Linux only: this process becomes the subreaper of everything COMMAND starts, so
what COMMAND leaves becomes this process's own child, whatever session or group
it moved to. Only those exact pids are judged, named and stopped; nothing is
looked up by name. What ends within LEAVES_NO_PROCESS_WAIT seconds (10) is fine.
COMMAND's failing status is kept. A leftover after a pass exits 70.
Any other host has no subreaper: COMMAND runs, and the check says it did not.
"""
import ctypes
import os
import signal
import subprocess
import sys
import time

PR_SET_CHILD_SUBREAPER = 36


def reap_ended():
    """Reap every child that has ended. False when no child is left at all."""
    try:
        while os.waitpid(-1, os.WNOHANG)[0]:
            pass
    except ChildProcessError:
        return False
    return True


def children():
    """This process's children as {pid: command line}."""
    found = {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open(f"/proc/{pid}/stat", errors="replace") as stat:
                parent = stat.read().rpartition(")")[2].split()[1]
            if int(parent) == os.getpid():
                with open(f"/proc/{pid}/cmdline", errors="replace") as line:
                    found[int(pid)] = line.read().replace("\0", " ").strip()
        except (OSError, IndexError):
            continue  # it ended while it was being read
    return found


def main():
    command = sys.argv[1:]
    if not command:
        print("usage: leaves-no-process.py COMMAND...", file=sys.stderr)
        return 64
    if not sys.platform.startswith("linux"):
        print("leaves-no-process.py: NOT CHECKED, only Linux can: " + " ".join(command), file=sys.stderr)
        return subprocess.call(command)
    if ctypes.CDLL(None, use_errno=True).prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        print("FAIL  cannot become a subreaper: " + os.strerror(ctypes.get_errno()), file=sys.stderr)
        return 70
    bound = float(os.environ.get("LEAVES_NO_PROCESS_WAIT", "10"))

    # Blocked until the handlers know the pid, so a signal cannot fall between.
    signals = {signal.SIGHUP, signal.SIGINT, signal.SIGTERM}
    signal.pthread_sigmask(signal.SIG_BLOCK, signals)
    # The Popen object is kept: dropping it lets its finalizer reap the child
    # with waitpid(pid, WNOHANG), and the wait below would then find no child.
    child = subprocess.Popen(
        command, preexec_fn=lambda: signal.pthread_sigmask(signal.SIG_UNBLOCK, signals)
    )
    main_pid = child.pid
    running = True

    def forward(number, _frame):
        if running:
            os.kill(main_pid, number)

    for number in signals:
        signal.signal(number, forward)
    signal.pthread_sigmask(signal.SIG_UNBLOCK, signals)

    # Orphans are reaped as they end, as init would: a test asks `kill -0`
    # whether what it stopped is gone, and an unreaped one still answers.
    while running:
        pid, raw = os.waitpid(-1, 0)
        if pid == main_pid:
            running = False
            status = os.waitstatus_to_exitcode(raw)
    status = status if status >= 0 else 128 - status

    deadline = time.monotonic() + bound
    while left := reap_ended():
        if time.monotonic() >= deadline:
            break
        time.sleep(0.05)
    if not left:
        return status

    print(f"FAIL  still running {bound:g}s after it ended, left by: {' '.join(command)}", file=sys.stderr)
    # A child cannot lose its pid to another process before it is reaped here,
    # so each signal reaches what it was meant for. Stopping one can hand its
    # own children to this process, so this repeats until there are none.
    named = set()
    deadline = time.monotonic() + bound
    while reap_ended() and time.monotonic() < deadline:
        for pid, line in children().items():
            if pid not in named:
                named.add(pid)
                print(f"  pid {pid}: {line}", file=sys.stderr)
            os.kill(pid, signal.SIGKILL)
        time.sleep(0.05)
    return status or 70


sys.exit(main())
