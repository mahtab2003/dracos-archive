#!/usr/bin/env python3
"""PTY driver for the Phase 7 M2 e2e script.

Usage:
    m2-pty-driver.py <pw1> [pw2 ...] -- <cmd...>

Forks a pty, runs <cmd> with the pty as its controlling terminal, and
answers every "Password:" prompt with the next password in order (the
last one repeats when prompts outnumber passwords — the wrong-password
draclogin case prompts 3 times for one password). The full transcript
goes to stdout; the exit code is the child's.

Prompts matched: "Password:" (draclogin) and "password:" (the passwd
applet's "Current password:" / "New password:" / "Retype new
password:" all contain the lowercase form, so match case-insensitively
on "password:").
"""
import os
import pty
import select
import sys

args = sys.argv[1:]
sep = args.index("--")
passwords = args[:sep]
cmd = args[sep + 1:]
if not passwords or not cmd:
    print("usage: m2-pty-driver.py <pw...> -- <cmd...>", file=sys.stderr)
    sys.exit(2)

pid, fd = pty.fork()
if pid == 0:
    os.execvp(cmd[0], cmd)

out = b""
sent = 0


def prompts_seen(buf: bytes) -> int:
    return buf.lower().count(b"password:")


while True:
    r, _, _ = select.select([fd], [], [], 30)
    if not r:
        break
    try:
        chunk = os.read(fd, 4096)
    except OSError:
        break
    if not chunk:
        break
    out += chunk
    while prompts_seen(out) > sent:
        pw = passwords[min(sent, len(passwords) - 1)]
        os.write(fd, (pw + "\n").encode())
        sent += 1

_, status = os.waitpid(pid, 0)
sys.stdout.buffer.write(out)
sys.stdout.flush()
sys.exit(os.waitstatus_to_exitcode(status))
