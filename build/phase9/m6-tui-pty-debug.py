#!/usr/bin/env python3
"""Debug driver: run dracinstall tui in a pty against the fake
tree and dump the stripped screen text after each key, so a
failing m6-tui-pty.py pattern can be inspected directly."""
import os
import pty
import re
import select
import shutil
import sys
import time

import importlib.util

_spec = importlib.util.spec_from_file_location(
    "m6_tui_pty", os.path.join(os.path.dirname(os.path.abspath(__file__)), "m6-tui-pty.py")
)
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)
fake_tree, strip = _mod.fake_tree, _mod.strip

BIN = os.path.expanduser("~/workspace/dracos/target/release/dracinstall")
WORKDIR = "/tmp/p9m6-dbg"


def main():
    shutil.rmtree(WORKDIR, ignore_errors=True)
    os.makedirs(WORKDIR, exist_ok=True)
    os.environ.setdefault("TERM", "xterm-256color")
    sys_root, dev_root, proc_root = fake_tree(WORKDIR)
    pw_file = os.path.join(WORKDIR, "user-pass")
    with open(pw_file, "w") as f:
        f.write("correct-horse\n")
    argv = [
        BIN, "tui",
        "--sys-root", sys_root,
        "--dev-root", dev_root,
        "--user-password-file", pw_file,
        "--target-root", os.path.join(WORKDIR, "target"),
        "--log", os.path.join(WORKDIR, "install.log"),
        "--repo", "file:///nonexistent",
        "--dracpkg-bin", "/bin/false",
        "--grub-pc-dir", "/nonexistent",
        "--grub-efi-dir", "/nonexistent",
    ]
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(WORKDIR)
        os.execv(argv[0], argv)
    import fcntl
    import struct
    import termios

    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    buf = ""

    def pump(timeout=0.5):
        nonlocal buf
        end = time.time() + timeout
        while time.time() < end:
            r, _, _ = select.select([fd], [], [], max(0.0, end - time.time()))
            if not r:
                break
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            buf += strip(chunk)

    def send(data, settle=0.5):
        os.write(fd, data)
        pump(settle)

    def dump(label):
        print(f"===== {label} =====")
        # Show the LAST full screen worth: the stream is a
        # diff, so print the whole accumulated buffer tail.
        print(repr(buf[-3000:]))
        print()

    pump(1.0)
    dump("welcome")
    send(b"\r")
    dump("disk")
    send(b"\r")
    dump("layout")
    send(b"\r")
    dump("encryption")
    send(b"\r")
    dump("user")
    for ch in b"drac":
        send(bytes([ch]), settle=0.1)
    send(b"\t")
    for ch in b"dracos":
        send(bytes([ch]), settle=0.1)
    dump("user-filled")
    send(b"\r")
    dump("edition")
    send(b"\r")
    dump("summary")
    send(b"\r")
    pump(3.0)
    dump("progress")
    os.write(fd, b"\x03")
    pump(0.5)
    try:
        os.waitpid(pid, 0)
    except OSError:
        pass


if __name__ == "__main__":
    main()
