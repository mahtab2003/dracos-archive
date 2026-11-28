#!/usr/bin/env python3
"""Phase 9 M6 host pty e2e for `dracinstall tui` (step 2).

Drives the real TUI binary in a pty against a fabricated
sysfs/dev tree (one 8 GiB disk `vda`, no partition table) and
a sparse regular file as the "disk", and asserts the flow the
unit tests cannot see: real terminal rendering, real key
parsing, the engine running in its worker thread, live
progress events reaching the Progress screen, and the
failure path back to Summary.

The fake disk is a regular file, not a block device, so the
engine genuinely fails: the MBR write succeeds, then the
kernel re-read / partition-node wait fails — which proves the
partition phase completed ([x]) and the format phase was
running when the run failed ([!]), with the error shown. A
full success path needs a real block device and is the
in-guest M6 run (test-m6-tui.py), not this script.

Harness notes (learned the hard way, 2026-11-28):
- The TUI renderer is diff-based: the raw stream holds only
  changed cells, so screen text arrives with holes ('Use and
  hostname', 'Paritioing'). `wait_for` forces a full redraw
  via a pty resize before matching, and `strip` keeps
  non-ASCII text (probe summaries use em-dashes).
- Which step fails depends on the host: where `partprobe`
  exists it exits 0 on the regular file (it reads the valid
  MBR) and the run fails later at `wait-partitions`; where it
  is absent the run fails at `reread-partitions`. Both are
  honest engine failures; the script accepts either.

Usage:
    python3 m6-tui-pty.py --bin PATH-TO-DRACINSTALL [--workdir DIR]
Exit 0 when every check passes, 1 otherwise. Prints
M6-PTY-... markers like the other phase9 scripts.
"""

import argparse
import os
import pty
import re
import select
import shutil
import signal
import subprocess
import sys
import time

ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07|\x1b[@-_]|\x07")


def strip(data: bytes) -> str:
    """Strip ANSI escapes only. Non-ASCII text (em-dashes in
    probe summaries, box-drawing borders) is KEPT: deleting it
    broke patterns that legitimately contain it."""
    return ANSI.sub("", data.decode("utf-8", "replace")).replace("\r", "")


class PtySession:
    """A child on a pty master; output accumulates stripped."""

    def __init__(self, argv, cwd):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(cwd)
            # Set the size BEFORE exec: the parent's ioctl after
            # fork() races the child's Terminal::enter, which
            # refuses a 0x0 winsize — in this VM the pristine
            # tree died at startup on exactly this race (M6
            # verify run 3: every wait_for timed out from
            # 'welcome' on), while the same binary rendered
            # fine when the parent won the race. Setting it
            # here makes the size deterministic.
            try:
                import fcntl
                import struct
                import termios

                fcntl.ioctl(
                    1, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0)
                )
            except OSError:
                pass
            os.execv(argv[0], argv)
        self.buf = ""
        self.raw = b""
        # 80x24, like the unit tests draw.
        import fcntl
        import struct
        import termios

        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    def pump(self, timeout=0.2):
        end = time.time() + timeout
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], max(0.0, end - time.time()))
            if not r:
                break
            try:
                chunk = os.read(self.fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            self.raw += chunk
            self.buf += strip(chunk)

    def send(self, data: bytes, settle=0.4):
        os.write(self.fd, data)
        self.pump(settle)

    def set_size(self, cols, rows):
        import fcntl
        import struct
        import termios

        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def force_redraw(self):
        """Force a full-screen render: the TUI's renderer is
        diff-based, so the accumulated stream otherwise holds
        only changed cells ('Use and hostname', 'Paritioing')
        and a pattern for the whole screen never matches. A
        size change makes the loop reset its previous buffer
        and emit the complete current screen; toggling back
        restores 80x24."""
        self.set_size(81, 24)
        self.pump(0.4)
        self.set_size(80, 24)
        self.pump(0.4)

    def wait_for(self, pattern, timeout=30.0, label=""):
        """Wait until `pattern` (regex) appears in the stripped output."""
        # Redraw first: match against a full screen, not diffs.
        self.force_redraw()
        end = time.time() + timeout
        while time.time() < end:
            self.pump(0.2)
            if re.search(pattern, self.buf):
                return True
        print(f"M6-PTY-FAIL: timed out waiting for {label or pattern!r}")
        return False

    def wait_exit(self, timeout=10.0):
        end = time.time() + timeout
        while time.time() < end:
            try:
                pid, status = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                return 0
            if pid == self.pid:
                return status
            self.pump(0.2)
        return None

    def kill(self):
        try:
            os.kill(self.pid, signal.SIGKILL)
        except OSError:
            pass
        try:
            os.waitpid(self.pid, 0)
        except OSError:
            pass


def fake_tree(workdir):
    """Fabricated /sys + /dev + /proc trees (mirrors the probe
    fixture in crates/dracinstall/src/probe.rs)."""
    sys_root = os.path.join(workdir, "sys")
    dev_root = os.path.join(workdir, "dev")
    proc_root = os.path.join(workdir, "proc")
    disk_dir = os.path.join(sys_root, "block", "vda")
    os.makedirs(os.path.join(disk_dir, "queue"), exist_ok=True)
    with open(os.path.join(disk_dir, "size"), "w") as f:
        f.write("16777216\n")  # 8 GiB in 512-byte sectors
    with open(os.path.join(disk_dir, "dev"), "w") as f:
        f.write("253:0\n")
    with open(os.path.join(disk_dir, "queue", "rotational"), "w") as f:
        f.write("0\n")
    with open(os.path.join(disk_dir, "queue", "logical_block_size"), "w") as f:
        f.write("512\n")
    os.makedirs(dev_root, exist_ok=True)
    # The "disk": a sparse 8 GiB regular file. The MBR write
    # lands in it; the kernel re-read then fails, which is the
    # failure this e2e exercises.
    disk_file = os.path.join(dev_root, "vda")
    with open(disk_file, "wb") as f:
        f.truncate(8 * 1024 * 1024 * 1024)
    os.makedirs(proc_root, exist_ok=True)
    with open(os.path.join(proc_root, "mounts"), "w") as f:
        f.write("")
    return sys_root, dev_root, proc_root


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True, help="dracinstall binary to drive")
    ap.add_argument("--workdir", default="/tmp/p9m6-pty")
    args = ap.parse_args()

    workdir = args.workdir
    shutil.rmtree(workdir, ignore_errors=True)
    os.makedirs(workdir, exist_ok=True)
    # The TUI renders ANSI; the pty is a terminal this harness
    # owns, so set its type unconditionally — setdefault()
    # does not help when the parent shell exports TERM=dumb
    # (M6 verify run 3: the TUI died at startup with
    # 'dractui does not know terminal type "dumb"', and every
    # wait_for timed out from 'welcome' on).
    os.environ["TERM"] = "xterm-256color"
    sys_root, dev_root, proc_root = fake_tree(workdir)
    pw_file = os.path.join(workdir, "user-pass")
    with open(pw_file, "w") as f:
        f.write("correct-horse\n")
    log_path = os.path.join(workdir, "install.log")
    target_root = os.path.join(workdir, "target")

    argv = [
        args.bin,
        "tui",
        "--sys-root", sys_root,
        "--dev-root", dev_root,
        "--user-password-file", pw_file,
        "--target-root", target_root,
        "--log", log_path,
        "--repo", "file:///nonexistent",
        "--dracpkg-bin", "/bin/false",
        "--grub-pc-dir", "/nonexistent",
        "--grub-efi-dir", "/nonexistent",
    ]
    ok = True

    def check(name, cond):
        nonlocal ok
        print(f"M6-PTY-{'PASS' if cond else 'FAIL'}: {name}")
        ok = ok and cond

    # --- Scenario A: q on Welcome quits at once. ---
    s = PtySession(argv, workdir)
    check("welcome renders", s.wait_for(r"Welcome to dracOS", label="welcome"))
    s.send(b"q")
    status = s.wait_exit()
    check("q on Welcome quits", status is not None)
    check(
        "quit line names the Welcome step",
        "INSTALLER-QUIT step=Welcome" in s.buf,
    )
    s.kill()

    # --- Scenario B: full flow to a failed install, back to Summary. ---
    s = PtySession(argv, workdir)
    check("welcome renders (B)", s.wait_for(r"Welcome to dracOS", label="welcome"))
    s.send(b"\r")  # Welcome -> Disk
    check(
        "disk list shows the fake vda",
        s.wait_for(r"vda — 8\.0G — no table — 0 partitions", label="disk list"),
    )
    s.send(b"\r")  # Disk -> Layout
    check("layout step renders", s.wait_for(r"Partition layout", label="layout"))
    s.send(b"\r")  # Layout (Erase) -> Encryption
    check("encryption step renders", s.wait_for(r"Encryption", label="encryption"))
    s.send(b"\r")  # Encryption (off) -> User
    check("user step renders", s.wait_for(r"User and hostname", label="user"))
    for ch in b"drac":
        s.send(bytes([ch]), settle=0.05)
    s.send(b"\t")  # next field
    for ch in b"dracos":
        s.send(bytes([ch]), settle=0.05)
    s.send(b"\r")  # User -> Edition
    check("edition step renders", s.wait_for(r"Edition", label="edition"))
    s.send(b"\r")  # Edition (Core+TUI) -> Summary
    check("summary shows the plan", s.wait_for(r"Review the install", label="summary"))
    check("summary names the disk", re.search(r"Disk: vda", s.buf) is not None)
    check("summary names the user", re.search(r"User: drac", s.buf) is not None)
    check("summary names the hostname", re.search(r"Hostname: dracos", s.buf) is not None)
    s.send(b"\r")  # Summary -> Progress (engine starts)
    check(
        "progress shows the live phase list",
        s.wait_for(r"Partitioning the disk", label="progress list"),
    )
    check(
        "engine fails honestly on the fake disk",
        s.wait_for(
            r"Install failed: (reread-partitions|wait-partitions)",
            timeout=60.0,
            label="install failed",
        ),
    )
    # The marks changed by single-cell diffs after the last
    # full redraw, so "[x] ..."/"[!] ..." never appear
    # contiguously in the accumulated stream (M6 verify run 3:
    # both checks failed on a run whose engine failed
    # honestly). Redraw first, so the search sees the
    # post-failure screen whole.
    s.force_redraw()
    check(
        "partition phase completed before the failure",
        re.search(r"\[x\] Partitioning the disk", s.buf) is not None,
    )
    check(
        "format phase is the failed one",
        re.search(r"\[!\] Formatting partitions", s.buf) is not None,
    )
    s.send(b"\x1b")  # Esc: Progress (failed) -> Summary
    check(
        "esc after failure returns to Summary",
        s.wait_for(r"Review the install", label="back to summary"),
    )
    s.send(b"\x03")  # Ctrl-C quits
    status = s.wait_exit()
    check("ctrl-c quits from Summary", status is not None)
    check(
        "quit line names the Summary step",
        "INSTALLER-QUIT step=Summary" in s.buf,
    )
    check(
        "failed install reported on exit",
        "INSTALL-FAILED" in s.buf,
    )
    s.kill()

    print(f"M6-PTY-{'EXIT=0' if ok else 'EXIT=1'}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
