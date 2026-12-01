#!/usr/bin/env python3
"""dracOS Phase 12 M5 step 2 — QEMU guest install check for the
software centre.

Boots the p12m5 test initramfs (p8 rootfs + stripped dracstore-gui +
libxkbcommon + DejaVu + the repo's own index and hello-drac .drac,
see package-guest-store.sh) in QEMU with a plain serial console (no
virtio-gpu — no compositor runs in this guest), logs in as root, and
proves the store reads real installed state written by a real
dracpkg install:

  1. `dracpkg install` the local hello-drac .drac into a scratch
     root (/tmp/store-root) — the signature is verified against the
     repo pubkey the base staging already carries, no network.
  2. `dracpkg list --root /tmp/store-root` shows hello-drac 0.1.0.
  3. `dracstore-gui --index <repo index> --installed-root
     /tmp/store-root` prints `STORE-INDEX-OK 1 packages,
     1 installed` — the store's own count line, from the real
     installed record the install just wrote.
  4. The rendered frame is extracted over serial as base64 for
     local pixel + visual inspection (saved to build/phase12/).

Checks:
  boot banner / multi-user target / getty prompt
  root login (fixture password dracos)
  /usr/bin/dracstore-gui + /usr/bin/dracpkg exist in the guest
  install prints "installed hello-drac 0.1.0"
  list shows "hello-drac 0.1.0 x86_64"
  store prints STORE-INDEX-OK with "1 packages, 1 installed"
  the frame extracted over serial as base64 for local inspection
  clean poweroff, QEMU exit 0

Guest driver pattern (Guest class, login_as, poweroff) copied from
the proven build/phase12/test-p12m3-guest.py; the only QEMU change
is the initramfs.

Usage: test-p12m5-guest.py [--initrd PATH] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-p12m5-6.18.65-dracos.cpio.gz")
SOCK = "/tmp/dracos-p12m5-serial.sock"
FRAME_PNG = os.path.expanduser("~/dracos/build/phase12/frame-m5-guest-store.png")

REPO_INDEX = "/opt/dracstore-test/index.json"
PKG_FILE = "/opt/dracstore-test/pool/hello-drac_0.1.0_x86_64.drac"
ROOT = "/tmp/store-root"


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


def run_rc(guest, chk, cmd, name, expect_pat=None, timeout=120):
    """Send one command, wait for its output marker, record RC=0 via
    the shell's own `$?` (the M4 driver rule: never trust the
    command's output alone — the exit code is the proof). The RC
    wait is scoped to the slice after `start`: a bare
    expect("RC=0") matches the PREVIOUS command's RC line (the M3
    stale-match bug — run 1's `list` check failed exactly this way:
    the install's RC=0 satisfied the wait before `list` even ran,
    so the output pattern was checked against an empty slice)."""
    start = len(guest.buf)
    guest.send(cmd + "; echo RC=$?\n")
    rc = None
    end = time.time() + timeout
    while time.time() < end:
        m = re.search(rb"\r\nRC=(\d+)\r\n", guest.buf[start:])
        if m:
            rc = int(m.group(1))
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if rc != 0:
        chk.record(name, False, f"command exited RC={rc}")
        return False
    chk.record(name, True)
    if expect_pat is not None:
        out = guest.buf[start:]
        chk.record(f"{name} (output shows {expect_pat})",
                   re.search(expect_pat.encode(), out) is not None)
    return True


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase12/p12m5-guest"))
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "p12m5-guest.serial")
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

        guest.send("ls -l /usr/bin/dracstore-gui /usr/bin/dracpkg\n")
        chk.record("/usr/bin/dracstore-gui + /usr/bin/dracpkg exist",
                   guest.expect(r"dracstore-gui", timeout=30)
                   and guest.expect(r"dracpkg", timeout=30))
        # The staged .so closure lives in /lib64 (the M3 driver
        # exports the same path before running a staged binary).
        guest.send("export LD_LIBRARY_PATH=/lib64\n")
        guest.send(f"ls -l {REPO_INDEX} {PKG_FILE}\n")
        chk.record("test repo files present in guest",
                   guest.expect(r"index\.json", timeout=30)
                   and guest.expect(r"hello-drac_0\.1\.0", timeout=30))

        # 1. Real install: the local .drac file, signature verified
        # against the repo pubkey the base staging carries.
        run_rc(guest, chk,
               f"dracpkg install {PKG_FILE} --root {ROOT}",
               "dracpkg install hello-drac 0.1.0 RC=0",
               expect_pat=r"installed hello-drac 0\.1\.0")
        run_rc(guest, chk,
               f"dracpkg list --root {ROOT}",
               "dracpkg list shows the install RC=0",
               expect_pat=r"hello-drac 0\.1\.0 x86_64")
        run_rc(guest, chk,
               f"dracpkg verify-installed --root {ROOT}",
               "dracpkg verify-installed clean RC=0")

        # 2. The store reads the record the install just wrote.
        start = len(guest.buf)
        guest.send(f"/usr/bin/dracstore-gui --index {REPO_INDEX} "
                   f"--installed-root {ROOT} --out-dir /tmp/store-guest\n")
        ok = guest.expect(r"STORE-INDEX-OK 1 packages, 1 installed",
                          timeout=120)
        chk.record("store reports 1 packages, 1 installed", ok)
        if ok:
            out = guest.buf[start:]
            chk.record("store index line is the repo index",
                       b"file /opt/dracstore-test/index.json - parse only" in out)
            chk.record("store lists hello-drac 0.1.0",
                       re.search(rb"STORE-INDEX hello-drac 0\.1\.0 x86_64 475 B", out) is not None)

        # 3. Extract the rendered frame for local pixel + visual
        # inspection (the M3 base64 pattern: filter to pure base64
        # lines — dracsh echoes typed commands char-by-char with
        # \x1b[K re-renders, and those echo letters ARE base64
        # alphabet chars).
        guest.send("echo PNG-B64-BEGIN\n")
        guest.send("base64 /tmp/store-guest/frame-m5-real-index.png\n")
        guest.send("echo PNG-B64-END\n")
        if guest.expect(r"PNG-B64-END", timeout=120):
            m = re.search(rb"PNG-B64-BEGIN\r\n(.*?)PNG-B64-END",
                          guest.buf, re.S)
            if m:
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
                                   "(store never rendered a frame)")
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
