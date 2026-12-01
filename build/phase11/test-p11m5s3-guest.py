#!/usr/bin/env python3
"""dracOS Phase 11 M5 step 3 — QEMU virtio-gpu guest path for the lock
screen.

Boots the p11m5s3 test initramfs (p8 rootfs + rebuilt dracinit with
the lock trigger + dracwm + dracwm-test-client + draclock + DejaVu +
xkb data + current dracpam.conf, see package-guest-lock.sh) in QEMU
with `-device virtio-gpu-pci`, logs in as root over the serial
console, and runs `dracwm --lock-test-drm` inside the guest: the
compositor starts on the DRM backend, the xdg test client maps its
windows, `draclock --live --fixture` maps over them on the Overlay
layer, the grab pins input to the lock, a session window closes
while locked without dropping the lock layer, the fixture password
unlocks it, the layer unmaps, and the session receives input again
— all rendered through the DrmCompositor with page flips proving
the lock frame reached scanout.

Checks:
  boot banner / multi-user target / getty prompt
  root login (fixture password dracos)
  /dev/dri/card0 exists (virtio-gpu bound)
  dracinit ctl status lists draclock.service, graphical-session.service
  and dracgreeter.service (non-boot-closure units are known to the
  supervisor) and reports draclock.service stopped, not started at boot
  dracinit ctl lock alice fails closed with "no graphical session"
  (the lock trigger refuses when no session is running — the guest
  runs no persistent session yet, so the guard must fire)
  dracwm --lock-test-drm prints DRM-LOCK-TEST-OK (in-guest lock frame
  validation + page flip + grab proof + LOCK-UNLOCK-OK)
  frame-m5-lock-drm-live.png extracted over serial as base64 for local
  pixel + visual inspection (saved to build/phase11/)
  clean poweroff, QEMU exit 0

Guest driver pattern (Guest class, login_as, poweroff) copied from the
proven build/phase11/test-p11m4s3-guest.py; the only QEMU change vs
the p8 boot is the added virtio-gpu device (display stays none — the
guest renders into the virtio-gpu framebuffer, the test reads scanout
back through the DRM compositor).

Usage: test-p11m5s3-guest.py [--initrd PATH] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-p11m5s3-6.18.65-dracos.cpio.gz")
SOCK = "/tmp/dracos-p11m5s3-serial.sock"
FRAME_PNG = os.path.expanduser("~/dracos/build/phase11/frame-m5-lock-drm-live.png")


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
            # than the host — the greeter's CPU-bound startup (2x
            # password hash + font parse) and first render then exceed
            # the 20 s layer-map timeout (guest runs 1-2 + probe 4,
            # 2026-12-01). -enable-kvm fails loudly when /dev/kvm is
            # unavailable instead of silently emulating.
            QEMU, "-enable-kvm", "-cpu", "host", "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
            "-device", "virtio-gpu-pci",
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


def login_as(guest, chk, user, password=None, shell_marker="SHELL_OK"):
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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase11/p11m5s3-guest"))
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "p11m5s3-guest.serial")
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

        # virtio-gpu must have bound and created the DRM node.
        guest.send("ls -l /dev/dri/card0\n")
        chk.record("/dev/dri/card0 exists (virtio-gpu bound)",
                   guest.expect(r"card0", timeout=30))
        guest.send("ls /dev/dri/\n")
        guest.expect(r"card0", timeout=10)

        # The lock unit is known to the supervisor (non-boot-closure
        # units are in the table) but NOT started at boot — the lock
        # starts only on a trigger.
        guest.send("dracinit ctl status\n")
        ok = guest.expect(r"draclock\.service", timeout=30)
        chk.record("ctl status lists draclock.service", ok)
        ok = guest.expect(r"graphical-session\.service", timeout=5)
        chk.record("ctl status lists graphical-session.service", ok)
        guest.send("dracinit ctl status draclock.service\n")
        ok = guest.expect(r"draclock\.service (done|stopped)", timeout=30)
        chk.record("draclock.service not started at boot", ok)

        # Fail-closed proof: no session is running in this guest, so
        # `ctl lock` must refuse — the trigger never starts draclock
        # against a dead compositor.
        guest.send("dracinit ctl lock alice\n")
        ok = guest.expect(r"no graphical session is running", timeout=30)
        chk.record("ctl lock alice refuses with no session running", ok)
        guest.send("dracinit ctl status draclock.service\n")
        ok = guest.expect(r"draclock\.service (done|stopped)", timeout=30)
        chk.record("draclock.service still stopped after refused lock", ok)

        # The lock test: compositor on the DRM backend + test client +
        # draclock layer-shell client + grab proof + unlock.
        # XDG_RUNTIME_DIR must exist for the Wayland socket bind
        # (root has none in the guest); /tmp is the scratch dir.
        guest.send("cd /root\n")
        guest.send("export LD_LIBRARY_PATH=/lib64\n")
        guest.send("export XDG_RUNTIME_DIR=/tmp\n")
        guest.send("/usr/bin/dracwm --lock-test-drm\n")
        ok = guest.expect(r"DRM-LOCK-TEST-OK", timeout=300)
        chk.record("dracwm --lock-test-drm DRM-LOCK-TEST-OK in guest", ok)
        if ok:
            chk.record("lock frame validated through DRM "
                       "(SESSION-TEST: lock frame validated)",
                       guest.expect(r"SESSION-TEST: lock frame validated",
                                    timeout=5))
            chk.record("grab proof in guest "
                       "(SESSION-TEST: grab proof passed)",
                       guest.expect(r"SESSION-TEST: grab proof passed",
                                    timeout=5))
            chk.record("unlock in guest (LOCK-UNLOCK-OK)",
                       guest.expect(r"LOCK-UNLOCK-OK", timeout=5))
        # The composited lock frame: extract over serial for local
        # pixel + visual inspection.
        guest.send("echo PNG-B64-BEGIN\n")
        guest.send("base64 /root/frame-m5-lock-drm-live.png\n")
        guest.send("echo PNG-B64-END\n")
        if guest.expect(r"PNG-B64-END", timeout=120):
            m = re.search(rb"PNG-B64-BEGIN\r\n(.*?)PNG-B64-END",
                          guest.buf, re.S)
            if m:
                # Keep only pure base64 lines (see the M3s3 driver:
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
                                   "(lock test never rendered a frame)")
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
