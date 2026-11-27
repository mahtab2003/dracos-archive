#!/usr/bin/env python3
"""PTY driver for the Phase 8 M1 e2e script.

Usage:
    m1-pty-driver.py <cols> <rows> -- <cmd...>

Opens a pty of the given size, forks <cmd> with the pty as its
controlling terminal, and drives the dractui-demo: waits for the
"dractui demo" title (up to 10 s), sends Down twice, then `q`, and
waits for the child to exit (up to 10 s). If the title never appears
(the child refused the terminal, e.g. unknown TERM or too small),
no keys are sent — the transcript and the child's exit code are
still reported, and the e2e script asserts on them.

The driver also verifies the terminal is restored: the pty slave's
termios is captured *before* the fork (the child sets raw mode
after exec, so capturing after the fork would race) and compared
after the child exits. A mismatch is reported as a failure line on
stderr and forces exit code 1 even if the child exited 0.

The full transcript goes to stdout; the exit code is the child's
(or 1 on a driver failure).
"""
import fcntl
import os
import pty
import select
import struct
import sys
import termios
import time

TITLE = b"dractui demo"
TIOCSCTTY = 0x540E


def main() -> int:
    args = sys.argv[1:]
    try:
        sep = args.index("--")
    except ValueError:
        print("usage: m1-pty-driver.py <cols> <rows> -- <cmd...>", file=sys.stderr)
        return 2
    try:
        cols = int(args[0])
        rows = int(args[1])
    except (IndexError, ValueError):
        print("usage: m1-pty-driver.py <cols> <rows> -- <cmd...>", file=sys.stderr)
        return 2
    cmd = args[sep + 1:]
    if not cmd:
        print("usage: m1-pty-driver.py <cols> <rows> -- <cmd...>", file=sys.stderr)
        return 2

    master, slave = pty.openpty()
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    # Capture BEFORE the fork: the child enters raw mode after exec.
    before = termios.tcgetattr(slave)
    # Optional mid-run resize: DRIVER_RESIZE="cols,rows" applies once
    # the title has been seen (tests the app's SIGWINCH-free size
    # re-check path).
    resize = os.environ.get("DRIVER_RESIZE")
    resize_target = None
    if resize:
        try:
            rcols, rrows = (int(v) for v in resize.split(","))
            resize_target = (rcols, rrows)
        except ValueError:
            print("DRIVER-FAIL: bad DRIVER_RESIZE", file=sys.stderr)
            return 2

    pid = os.fork()
    if pid == 0:
        try:
            os.close(master)
            os.setsid()
            fcntl.ioctl(slave, TIOCSCTTY, 0)
            os.dup2(slave, 0)
            os.dup2(slave, 1)
            os.dup2(slave, 2)
            if slave > 2:
                os.close(slave)
            os.execvp(cmd[0], cmd)
        except BaseException:
            os._exit(127)
    os.close(slave)
    fd = master

    out = b""
    title_seen = False
    sent_down = 0
    quit_sent = False
    child_rc = None
    deadline = time.monotonic() + 30
    last_key_at = time.monotonic()

    while True:
        if time.monotonic() > deadline:
            print("DRIVER-TIMEOUT", file=sys.stderr)
            break
        r, _, _ = select.select([fd], [], [], 0.2)
        if r:
            try:
                chunk = os.read(fd, 4096)
            except OSError:
                chunk = b""
            if not chunk:
                break
            out += chunk
        if not title_seen and TITLE in out:
            title_seen = True
            last_key_at = time.monotonic()
            if resize_target is not None:
                rcols, rrows = resize_target
                fcntl.ioctl(fd, termios.TIOCSWINSZ,
                            struct.pack("HHHH", rrows, rcols, 0, 0))
                resize_target = None
        if title_seen and sent_down < 2 and time.monotonic() - last_key_at > 0.5:
            os.write(fd, b"\x1b[B")
            sent_down += 1
            last_key_at = time.monotonic()
            continue
        if title_seen and sent_down == 2 and not quit_sent:
            os.write(fd, b"q")
            quit_sent = True
        wpid, status = os.waitpid(pid, os.WNOHANG)
        if wpid == pid:
            child_rc = os.waitstatus_to_exitcode(status)
            # Drain whatever is left, then stop.
            while True:
                r, _, _ = select.select([fd], [], [], 0.5)
                if not r:
                    break
                try:
                    chunk = os.read(fd, 4096)
                except OSError:
                    break
                if not chunk:
                    break
                out += chunk
            break

    if child_rc is None:
        try:
            _, status = os.waitpid(pid, 0)
            child_rc = os.waitstatus_to_exitcode(status)
        except ChildProcessError:
            child_rc = 1

    after = termios.tcgetattr(fd)
    os.close(fd)
    sys.stdout.buffer.write(out)
    sys.stdout.flush()
    if before != after:
        print("DRIVER-FAIL: termios not restored", file=sys.stderr)
        print(f"before={before}", file=sys.stderr)
        print(f"after={after}", file=sys.stderr)
        return 1
    if not title_seen and child_rc == 0:
        # A clean exit without ever showing the UI is suspicious.
        print("DRIVER-FAIL: title never seen but exit 0", file=sys.stderr)
        return 1
    return child_rc


if __name__ == "__main__":
    sys.exit(main())
