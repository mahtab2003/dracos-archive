#!/usr/bin/env python3
"""dracOS Phase 12 M3 step 2 — QEMU guest listing check for the file
manager.

Boots the p12m3 test initramfs (p8 rootfs + stripped dracfm-gui +
libxkbcommon + DejaVu, see package-guest-fm.sh) in QEMU with a plain
serial console (no virtio-gpu — no compositor runs in this guest),
logs in as root, and runs `dracfm-gui --selftest --dir <real guest
dir>` on two real guest directories: the listing must be the actual
contents of the guest filesystem, proven by comparing the entry
count the selftest reports against `ls <dir> | wc -l` (the default
listing hides dotfiles, exactly like `ls`).

Checks:
  boot banner / multi-user target / getty prompt
  root login (fixture password dracos)
  /usr/bin/dracfm-gui exists in the guest
  --selftest --dir /etc prints FM-SELFTEST-OK, entries == ls /etc | wc -l
  --selftest --dir /usr/bin prints FM-SELFTEST-OK, entries == ls /usr/bin | wc -l
  the /etc frame extracted over serial as base64 for local pixel +
  visual inspection (saved to build/phase12/)
  clean poweroff, QEMU exit 0

Guest driver pattern (Guest class, login_as, poweroff) copied from the
proven build/phase11/test-p11m5s3-guest.py; the only QEMU change is
dropping the virtio-gpu device (display stays none).

Usage: test-p12m3-guest.py [--initrd PATH] [--logdir DIR]
Exit 0 iff every check passes.
"""
import argparse
import base64
import os
import re
import socket
import subprocess
import sys
import time

QEMU = "qemu-system-x86_64"
KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p12m3-6.18.65-dracos.cpio.gz")
SOCK = "/tmp/dracos-p12m3-serial.sock"
FRAME_PNG = os.path.expanduser("~/dracos/build/phase12/frame-m3-guest-etc.png")


class Check:
    def __init__(self):
        self.n_pass = 0
        self.n_fail = 0
        self.failures = []

    def record(self, name, ok, detail=""):
        if ok:
            self.n_pass += 1
            print(f"PASS {name}", flush=True)
        else:
            self.n_fail += 1
            self.failures.append(name)
            print(f"FAIL {name} {detail}", flush=True)

    def summary(self):
        print(f"SUMMARY {self.n_pass}/{self.n_pass + self.n_fail}", flush=True)
        return self.n_fail == 0


class Guest:
    """One QEMU run with the serial console on a unix socket."""

    def __init__(self, initrd, log_path):
        self.initrd = initrd
        self.log_path = log_path
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = open(log_path, "wb")

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            # KVM is REQUIRED, not an optimisation: without it QEMU
            # falls back to TCG and the guest CPU runs ~10-20x slower
            # than the host. -enable-kvm fails loudly when /dev/kvm is
            # unavailable instead of silently emulating.
            QEMU, "-enable-kvm", "-cpu", "host", "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
        ]
        print("QEMU: " + " ".join(cmd), flush=True)
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(SOCK)
                self.sock = s
                self.sock.setblocking(False)
                return True
            except OSError:
                time.sleep(0.2)
        return False

    def _pump(self, timeout):
        end = time.time() + timeout
        while time.time() < end:
            try:
                data = self.sock.recv(65536)
                if data:
                    self.buf += data
                    self.logf.write(data)
                    self.logf.flush()
                    return data
            except BlockingIOError:
                pass
            except OSError:
                return b""
            time.sleep(0.05)
        return b""

    def expect(self, pattern, timeout=90):
        rx = re.compile(pattern.encode())
        end = time.time() + timeout
        while time.time() < end:
            if rx.search(self.buf):
                return True
            if self.proc.poll() is not None and not self._drain():
                return bool(rx.search(self.buf))
            self._pump(0.2)
        return bool(rx.search(self.buf))

    def _drain(self):
        try:
            data = self.sock.recv(65536)
            if data:
                self.buf += data
                self.logf.write(data)
                self.logf.flush()
                return True
        except (BlockingIOError, OSError):
            pass
        return False

    def send(self, text):
        self.sock.sendall(text.encode())
        time.sleep(0.3)

    def wait_exit(self, timeout=30):
        end = time.time() + timeout
        while time.time() < end:
            rc = self.proc.poll()
            if rc is not None:
                self._drain()
                return rc
            self._pump(0.2)
        self._drain()
        return None

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        if self.sock:
            self.sock.close()
        self.logf.close()


def login_as(guest, chk, user, password="dracos", shell_marker="SHELL_OK"):
    if not guest.expect(r"dracos login: ", timeout=120):
        chk.record(f"getty prompt for {user}", False, "no login prompt")
        return False
    chk.record(f"getty prompt for {user}", True)
    guest.send(user + "\n")
    if password is not None:
        if not guest.expect(r"Password: ", timeout=30):
            chk.record(f"password prompt for {user}", False)
            return False
        chk.record(f"password prompt for {user}", True)
        guest.send(password + "\n")
    guest.send(f"echo {shell_marker}\n")
    if not guest.expect("\r\n" + shell_marker + "\r\n", timeout=30):
        chk.record(f"shell for {user}", False, "no shell marker")
        return False
    chk.record(f"shell for {user}", True)
    return True


def selftest_dir(guest, chk, dirname):
    """Run the fm selftest on one real guest directory and compare
    its entry count against `ls | wc -l`. Returns the entry count
    the selftest reported, or None on failure."""
    guest.send(f"/usr/bin/dracfm-gui --selftest --dir {dirname} "
               "--out-dir /tmp/fm-guest\n")
    # Wait for THIS directory's entries line (dirname-scoped, so a
    # stale FM-SELFTEST-OK from an earlier run cannot satisfy the
    # wait — the run-1 bug: a bare expect(FM-SELFTEST-OK) matched
    # the /etc run's output while the /usr/bin run was still going).
    pat = (r"FM-SELFTEST: dir=" + re.escape(dirname)
           + r" entries=(\d+) skipped=(\d+) error=None")
    if not guest.expect(pat, timeout=120):
        chk.record(f"selftest --dir {dirname} entries line seen",
                   False, "no FM-SELFTEST line in serial buffer")
        return None
    m = re.search(pat.encode(), guest.buf)
    entries = int(m.group(1))
    skipped = int(m.group(2))
    chk.record(f"selftest --dir {dirname} entries line parsed "
               f"(entries={entries} skipped={skipped})", True)
    chk.record(f"selftest --dir {dirname} skipped=0", skipped == 0,
               f"skipped={skipped}")
    ok = guest.expect(r"FM-SELFTEST-OK", timeout=30)
    chk.record(f"selftest --dir {dirname} FM-SELFTEST-OK", ok)
    if not ok:
        return None
    # The wc count: record the buffer offset BEFORE sending, then
    # pump until the marker OUTPUT line lands — expecting the bare
    # marker text matches dracsh's char-by-char command echo (the
    # echo contains the marker before the command even runs), so the
    # wait must be for the "\r\nLS-DONE…\r\n" line, which only the
    # real output produces (the run-2 bug: expect returned on the
    # echo and the count had not arrived yet).
    tag = dirname.replace("/", "_")
    start = len(guest.buf)
    guest.send(f"ls {dirname} | wc -l; echo LS-DONE{tag}\n")
    if not guest.expect(f"\r\nLS-DONE{tag}\r\n", timeout=30):
        chk.record(f"ls {dirname} count read", False,
                   "LS-DONE marker never arrived")
        return None
    m2 = re.search(rb"\r\n(\d+)\r\nLS-DONE" + tag.encode() + rb"\r\n",
                   guest.buf[start:])
    if not m2:
        chk.record(f"ls {dirname} count read", False,
                   "no wc -l output in serial buffer")
        return None
    ls_count = int(m2.group(1))
    print(f"COUNT {dirname}: selftest={entries} ls={ls_count}", flush=True)
    chk.record(f"selftest --dir {dirname} count matches ls "
               f"({entries} == {ls_count})", entries == ls_count,
               f"selftest={entries} ls={ls_count}")
    return entries


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase12/p12m3-guest"))
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "p12m3-guest.serial")
    for p in (KERNEL, args.initrd):
        if not os.path.exists(p):
            print(f"FAIL missing file: {p}", flush=True)
            return 1
    print(f"kernel: {KERNEL}", flush=True)
    print(f"initrd: {args.initrd} ({os.path.getsize(args.initrd)} B)",
          flush=True)

    chk = Check()
    guest = Guest(args.initrd, log_path)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start", flush=True)
            return 1
        chk.record("QEMU started (serial socket up)", True)

        for pat, name in [
            (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
            (r"boot target=multi-user\.target", "boot target multi-user"),
            (r"dracOS 0\.\d+\.\d+", "issue banner on console"),
        ]:
            chk.record(name, guest.expect(pat, timeout=120))

        if not login_as(guest, chk, "root", password="dracos",
                        shell_marker="ROOT_OK"):
            return 1

        guest.send("ls -l /usr/bin/dracfm-gui\n")
        chk.record("/usr/bin/dracfm-gui exists in guest",
                   guest.expect(r"dracfm-gui", timeout=30))
        # The staged .so closure lives in /lib64 (the M5 driver
        # exports the same path before running a staged binary).
        guest.send("export LD_LIBRARY_PATH=/lib64\n")

        # /etc first: its frame is the one extracted for inspection.
        selftest_dir(guest, chk, "/etc")
        guest.send("echo PNG-B64-BEGIN\n")
        guest.send("base64 /tmp/fm-guest/frame-m3-dir.png\n")
        guest.send("echo PNG-B64-END\n")
        if guest.expect(r"PNG-B64-END", timeout=120):
            m = re.search(rb"PNG-B64-BEGIN\r\n(.*?)PNG-B64-END",
                          guest.buf, re.S)
            if m:
                # Keep only pure base64 lines (see the M5s3 driver:
                # dracsh echoes typed commands char-by-char with
                # \x1b[K re-renders, and those echo letters ARE
                # base64-alphabet chars — filter by whole lines).
                lines = [ln for ln in m.group(1).split(b"\r\n")
                         if re.fullmatch(rb"[A-Za-z0-9+/=]+", ln)]
                b64 = b"".join(lines)
                try:
                    png = base64.b64decode(b64, validate=True)
                    with open(FRAME_PNG, "wb") as f:
                        f.write(png)
                    print(f"FRAME-PNG {FRAME_PNG} {len(png)} B",
                          flush=True)
                    if len(png) == 0:
                        chk.record("frame PNG extracted from guest", False,
                                   "frame file was 0 B in guest "
                                   "(selftest never rendered a frame)")
                    else:
                        chk.record("frame PNG extracted from guest", True)
                except Exception as e:  # noqa: BLE001 - report, don't crash
                    chk.record("frame PNG extracted from guest", False,
                               f"decode failed: {e} "
                               f"({len(lines)} b64 lines, {len(b64)} chars)")
            else:
                chk.record("frame PNG extracted from guest", False,
                           "no base64 block in serial buffer")
        else:
            chk.record("frame PNG extracted from guest", False,
                       "PNG-B64-END never arrived")

        selftest_dir(guest, chk, "/usr/bin")

        guest.send("kill -TERM 1\n")
        ok_log = guest.expect(r"stopping dracdev\.service \(SIGTERM\)",
                              timeout=30)
        chk.record("PID 1 SIGTERM acted on (dracdev stopped)", ok_log)
        rc = guest.wait_exit(timeout=45)
        chk.record("clean poweroff (QEMU exit 0)", rc == 0,
                   f"qemu exit={rc}")
    finally:
        guest.stop()
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
