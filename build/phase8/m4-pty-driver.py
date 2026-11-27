#!/usr/bin/env python3
"""PTY driver for the Phase 8 M4 e2e script (dracmon-tui + draclog view).

Usage:
    m4-pty-driver.py <cols> <rows> <script> -- <cmd...>

The script is a list of steps, one per line:
    WAIT <text>       wait up to 10 s for <text> on the screen
    SEND <escaped>    send bytes (\\x1b, \\r, \\x7f, plain text, ...)
    SLEEP <seconds>   pause
    RESIZE <cols,rows> resize the pty once

Escapes in SEND are decoded with unicode_escape, so
`SEND \\x1b[B` sends Down and `SEND hello` types hello.

WAIT matches against a reconstructed terminal screen (see
`Screen`): dractui's diff renderer only emits changed cells,
so a label that was already on screen never reappears in the
raw byte stream — grepping the transcript for it would fail
even though it is visibly there. The screen is the truth;
the raw transcript is only a fallback (for text printed after
the app leaves the alternate screen).

Like the M1/M2 drivers it verifies the terminal is restored: the
pty slave's termios is captured before the fork and compared
after the child exits. A mismatch is a driver failure (exit 1)
even if the child exited 0. The full transcript goes to stdout;
the exit code is the child's (or 1 on a driver failure, 2 on
a WAIT timeout).
"""
import codecs
import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time

TIOCSCTTY = 0x540E
WAIT_TIMEOUT = 10.0
DEADLINE = 90.0


def decode(s: str) -> bytes:
    return codecs.escape_decode(s.encode("utf-8"))[0]


class Screen:
    """A minimal terminal emulator for the sequences dractui emits:
    printable UTF-8, ESC[{row};{col}H, ESC[2J, ESC[H, SGR and
    private modes (ignored, except ?1049l which returns to the
    main screen and clears the grid). WAIT matches against this
    screen, so a diff-rendered frame still reads as the full
    visible text."""

    def __init__(self, cols: int, rows: int):
        self.cols = cols
        self.rows = rows
        self.grid = [[" "] * cols for _ in range(rows)]
        self.cx = 0
        self.cy = 0
        self._esc = ""

    def resize(self, cols: int, rows: int) -> None:
        self.cols = cols
        self.rows = rows
        self.grid = [[" "] * cols for _ in range(rows)]
        self.cx = 0
        self.cy = 0

    def clear(self) -> None:
        for row in self.grid:
            for i in range(len(row)):
                row[i] = " "
        self.cx = 0
        self.cy = 0

    def feed(self, text: str) -> None:
        for ch in text:
            if self._esc:
                self._esc += ch
                if ch == "\x1b":
                    # A new ESC aborts the pending sequence.
                    self._esc = "\x1b"
                elif self._esc == "\x1b[":
                    pass  # CSI just started; collect parameters.
                elif len(self._esc) >= 2 and self._esc[1] == "[":
                    if ch.isalpha() or ch in "@`":
                        self._csi(self._esc[2:-1], ch)
                        self._esc = ""
                    elif ch in "?0123456789;":
                        pass
                    else:
                        self._esc = ""  # unknown intermediate: drop
                elif len(self._esc) == 2:
                    self._esc = ""  # two-char escape: drop
                continue
            if ch == "\x1b":
                self._esc = "\x1b"
            elif ch == "\r":
                self.cx = 0
            elif ch == "\n":
                self.cy += 1
                if self.cy >= self.rows:
                    self.grid.pop(0)
                    self.grid.append([" "] * self.cols)
                    self.cy = self.rows - 1
            elif ch == "\x08":
                self.cx = max(0, self.cx - 1)
            elif ch >= " ":
                if 0 <= self.cy < self.rows and 0 <= self.cx < self.cols:
                    self.grid[self.cy][self.cx] = ch
                self.cx += 1
                if self.cx >= self.cols:
                    self.cx = self.cols - 1

    def _csi(self, params: str, final: str) -> None:
        if final == "H":
            parts = params.split(";") if params else []
            try:
                r = int(parts[0]) if len(parts) > 0 and parts[0] else 1
                c = int(parts[1]) if len(parts) > 1 and parts[1] else 1
            except ValueError:
                return
            self.cy = min(max(r - 1, 0), self.rows - 1)
            self.cx = min(max(c - 1, 0), self.cols - 1)
        elif final == "J":
            if params in ("2", "3"):
                self.clear()
        elif final == "l" and "1049" in params:
            # Leaving the alternate screen: back to the main
            # screen, whose content is unknown — clear the grid.
            self.clear()
        # m (SGR), K, h/l and everything else: ignored.

    def text(self) -> str:
        return "\n".join("".join(row) for row in self.grid)


def main() -> int:
    args = sys.argv[1:]
    try:
        sep = args.index("--")
    except ValueError:
        print("usage: m4-pty-driver.py <cols> <rows> <script> -- <cmd...>", file=sys.stderr)
        return 2
    try:
        cols = int(args[0])
        rows = int(args[1])
        script_path = args[2]
    except (IndexError, ValueError):
        print("usage: m4-pty-driver.py <cols> <rows> <script> -- <cmd...>", file=sys.stderr)
        return 2
    cmd = args[sep + 1:]
    if not cmd:
        print("usage: m4-pty-driver.py <cols> <rows> <script> -- <cmd...>", file=sys.stderr)
        return 2
    try:
        with open(script_path, "r", encoding="utf-8") as f:
            steps = [
                line.rstrip("\n")
                for line in f
                if line.strip() and not line.lstrip().startswith("#")
            ]
    except OSError as e:
        print(f"DRIVER-FAIL: cannot read script: {e}", file=sys.stderr)
        return 2

    master, slave = pty.openpty()
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    before = termios.tcgetattr(slave)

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
    child_rc = None
    deadline = time.monotonic() + DEADLINE
    failed = False
    screen = Screen(cols, rows)
    decoder = codecs.getincrementaldecoder("utf-8")("replace")

    def feed(chunk: bytes) -> None:
        nonlocal out
        out += chunk
        screen.feed(decoder.decode(chunk))

    def drain(timeout: float) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            r, _, _ = select.select([fd], [], [], 0.05)
            if r:
                try:
                    chunk = os.read(fd, 4096)
                except OSError:
                    return
                if not chunk:
                    return
                feed(chunk)

    def wait_for(needle: str) -> bool:
        # The screen is the truth (see the module docstring); the
        # raw transcript is only a fallback for text printed after
        # the app leaves the alternate screen.
        end = time.monotonic() + WAIT_TIMEOUT
        while time.monotonic() < end:
            if needle in screen.text() or needle.encode("utf-8") in out:
                return True
            r, _, _ = select.select([fd], [], [], 0.1)
            if r:
                try:
                    chunk = os.read(fd, 4096)
                except OSError:
                    return needle in screen.text() or needle.encode("utf-8") in out
                if not chunk:
                    return needle in screen.text() or needle.encode("utf-8") in out
                feed(chunk)
            if child_rc is not None:
                return needle in screen.text() or needle.encode("utf-8") in out
        return needle in screen.text() or needle.encode("utf-8") in out

    for step in steps:
        if time.monotonic() > deadline:
            print("DRIVER-TIMEOUT", file=sys.stderr)
            failed = True
            break
        # Reap the child without blocking, so wait_for can stop
        # early when the child has already exited. Only while it
        # has not been reaped yet — a second waitpid raises
        # ChildProcessError.
        if child_rc is None:
            try:
                wpid, status = os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                child_rc = 1
                wpid = 0
            if wpid == pid:
                child_rc = os.waitstatus_to_exitcode(status)
        kind, _, rest = step.partition(" ")
        if kind == "WAIT":
            if not wait_for(rest):
                print(f"DRIVER-FAIL: WAIT timeout for {rest!r}", file=sys.stderr)
                print("--- screen at failure ---", file=sys.stderr)
                print(screen.text(), file=sys.stderr)
                failed = True
                break
        elif kind == "SEND":
            try:
                os.write(fd, decode(rest))
            except OSError as e:
                print(f"DRIVER-FAIL: SEND failed: {e}", file=sys.stderr)
                failed = True
                break
            time.sleep(0.3)
            drain(0.2)
        elif kind == "SLEEP":
            try:
                time.sleep(float(rest))
            except ValueError:
                print(f"DRIVER-FAIL: bad SLEEP {rest!r}", file=sys.stderr)
                failed = True
                break
            drain(0.2)
        elif kind == "RESIZE":
            try:
                rc, rr = (int(v) for v in rest.split(","))
                fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rr, rc, 0, 0))
                screen.resize(rc, rr)
            except ValueError:
                print(f"DRIVER-FAIL: bad RESIZE {rest!r}", file=sys.stderr)
                failed = True
                break
            drain(0.3)
        else:
            print(f"DRIVER-FAIL: unknown step {step!r}", file=sys.stderr)
            failed = True
            break

    # Wait for the child to exit (up to 10 s after the script),
    # draining whatever it prints on the way out. When the run
    # already failed, the child is usually still waiting for
    # input — kill it instead of blocking on it forever.
    if failed:
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, OSError):
            pass
    end = time.monotonic() + 10
    while child_rc is None and time.monotonic() < end:
        try:
            wpid, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            child_rc = 1
            break
        if wpid == pid:
            child_rc = os.waitstatus_to_exitcode(status)
            break
        drain(0.2)
    if child_rc is None:
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, OSError):
            pass
        try:
            _, status = os.waitpid(pid, 0)
            child_rc = os.waitstatus_to_exitcode(status)
        except ChildProcessError:
            child_rc = 1
    # Final drain, then the termios check.
    drain(0.5)

    after = termios.tcgetattr(fd)
    os.close(fd)
    sys.stdout.buffer.write(out)
    sys.stdout.flush()
    # A failed run killed the child mid-frame, so its terminal was
    # never restored — that is the driver's doing, not the app's,
    # and is not checked. A clean run must restore the terminal.
    if before != after and not failed:
        print("DRIVER-FAIL: termios not restored", file=sys.stderr)
        print(f"before={before}", file=sys.stderr)
        print(f"after={after}", file=sys.stderr)
        return 1
    if failed:
        return 1
    return child_rc


if __name__ == "__main__":
    sys.exit(main())
