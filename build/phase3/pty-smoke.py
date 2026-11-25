#!/usr/bin/env python3
"""PTY smoke test for the dracsh REPL line editor + history.

Spawns dracsh on a pty, feeds keystrokes in chunks with delays (so
the shell sets raw mode before the bytes arrive), and dumps the
terminal output. Checks for the expected visible results.
Usage: pty-smoke.py [path-to-dracsh]
"""
import os
import pty
import select
import sys
import time

DRACSH = sys.argv[1] if len(sys.argv) > 1 else "./target/release/dracsh"

# (bytes to send, seconds to wait after)
CHUNKS = [
    (b"echo one\n", 0.4),      # run, prints "one"
    (b"\x1b[A", 0.3),           # Up: recall "echo one"
    (b"\x7f\x7f\x7f", 0.3),     # Backspace x3: delete "one"
    (b"two\n", 0.4),           # run "echo two", prints "two"
    (b"cat <<EOF\n", 0.3),     # heredoc start -> PS2 continuation
    (b"hello\n", 0.3),         # heredoc body
    (b"EOF\n", 0.4),           # delimiter -> cat prints "hello"
    (b"echo partial\x03", 0.3),  # partial line, Ctrl-C clears it
    (b"history\n", 0.4),       # list history
    # Regression (M4b): two lines in one write must both run — the old
    # line editor dropped every line after the first in a chunk.
    (b"echo paste-one\necho paste-two\n", 0.6),
    (b"\x04", 0.5),            # Ctrl-D at empty prompt -> EOF, exit
]


def drain(fd, out, timeout=0.25):
    end = time.time() + timeout
    while True:
        left = end - time.time()
        if left <= 0:
            break
        r, _, _ = select.select([fd], [], [], left)
        if not r:
            break
        try:
            data = os.read(fd, 4096)
        except OSError:
            break
        if not data:
            break
        out.append(data)


def main():
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(DRACSH, ["dracsh"])
    out = []
    drain(fd, out, 0.6)  # let the shell start and print its prompt
    for chunk, wait in CHUNKS:
        os.write(fd, chunk)
        time.sleep(wait)
        drain(fd, out, 0.25)
    # Wait for the child to exit (Ctrl-D should have ended it).
    _, status = os.waitpid(pid, 0)
    drain(fd, out, 0.3)
    raw = b"".join(out)
    print("=== raw terminal output (repr) ===")
    print(repr(raw))
    print("=== exit status:", os.waitstatus_to_exitcode(status))
    text = raw.decode("utf-8", "replace")
    # Strip the escape sequences the editor uses for redraws, so the
    # visible text can be checked.
    import re

    visible = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text)
    visible = visible.replace("\r", "")
    checks = {
        "echo one printed": "\none\n" in visible or visible.startswith("one\n"),
        "echo two printed": "\ntwo\n" in visible,
        "heredoc printed hello": "\nhello\n" in visible,
        "history listed echo one": "echo one" in visible,
        "history listed echo two": "echo two" in visible,
        "pasted line one ran": "\npaste-one\n" in visible,
        "pasted line two ran": "\npaste-two\n" in visible,
    }
    print("=== checks ===")
    ok = True
    for name, passed in checks.items():
        print(f"  {'PASS' if passed else 'FAIL'}: {name}")
        ok = ok and passed
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
