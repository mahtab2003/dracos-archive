#!/usr/bin/env python3
"""Probe (v2): why does the greeter never paint in the DRM guest run?

Runs `dracwm --greeter-test-drm` in the FOREGROUND exactly like the
full guest driver (a background dracwm never even spawns a connecting
greeter — probe v1, a probe artifact, not the product bug), with a
timed watcher job sampling the greeter child mid-run:
  - ps: is dracgreeter alive, and is its CPU time growing (loop)?
  - /proc/<pid>/syscall + State: what is it blocked in?
  - /tmp/dracgreeter-live-*.shm: did paint reach the shm-file stage?
  - /proc/<pid>/fd: does it hold the shm fd / Wayland socket?
The watcher writes to /root/probe-watch.txt; the probe reads it back
after the test fails and powers off.

Usage (on the VPS, in ~/dracos):
    python3 build/phase11/probe-greeter-guest.py
"""
import os
import re
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
KERNEL = os.path.join(HOME, "dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD = os.path.join(
    HOME, "dracos/images/x86_64/initramfs-p11m4s3-6.18.65-dracos.cpio.gz")
SOCK = "/tmp/dracos-probe-serial.sock"
LOGDIR = os.path.join(HOME, "dracos/build/phase11/p11m4s3-probe-guest")

WATCHER = (
    "(for i in 1 2 3 4; do sleep 8; "
    "echo \"=== WATCH $i ===\"; date; "
    "ps -eo pid,ppid,stat,etime,time,cmd | grep -E 'dracgreeter|dracwm' | grep -v grep; "
    "GPID=$(pidof dracgreeter); echo greeter-pid=$GPID; "
    "if [ -n \"$GPID\" ]; then "
    "grep -E 'State|VmRSS' /proc/$GPID/status; echo -n 'syscall: '; cat /proc/$GPID/syscall; echo; "
    "echo -n 'fds: '; ls /proc/$GPID/fd | wc -l; "
    "fi; "
    "ls -la /tmp/ | grep -i greeter || echo 'no greeter files in /tmp'; "
    "done > /root/probe-watch.txt 2>&1 &) \n"
)


class Guest:
    def __init__(self, logf):
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = logf

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        # KVM is REQUIRED, not an optimisation: without it QEMU falls
        # back to TCG and the guest CPU runs ~10-20x slower than the
        # host — the greeter's CPU-bound startup (2x password hash +
        # font parse) and first render then exceed the 20 s layer-map
        # timeout (guest runs 1-2 + probe 4, 2026-12-01). -enable-kvm
        # fails loudly when /dev/kvm is unavailable instead of
        # silently emulating.
        cmd = ["qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-m", "512",
               "-kernel", KERNEL, "-initrd", INITRD,
               "-append", "console=ttyS0 panic=-1",
               "-display", "none",
               "-serial", f"unix:{SOCK},server,nowait",
               "-monitor", "none", "-net", "none",
               "-device", "virtio-gpu-pci"]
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
            if self.proc.poll() is not None:
                return bool(rx.search(self.buf))
            self._pump(0.2)
        return bool(rx.search(self.buf))

    def send(self, text):
        self.sock.sendall(text.encode())
        time.sleep(0.3)

    def wait_exit(self, timeout=30):
        end = time.time() + timeout
        while time.time() < end:
            rc = self.proc.poll()
            if rc is not None:
                return rc
            self._pump(0.2)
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


def main():
    os.makedirs(LOGDIR, exist_ok=True)
    logf = open(os.path.join(LOGDIR, "p11m4s3-probe-guest.serial"), "wb")
    for p in (KERNEL, INITRD):
        if not os.path.exists(p):
            print(f"FAIL missing file: {p}", flush=True)
            return 1
    g = Guest(logf)
    try:
        if not g.start():
            print("FAIL QEMU did not come up", flush=True)
            return 1
        print("PASS QEMU started", flush=True)
        if not g.expect(r"dracos login: ", timeout=120):
            print("FAIL no login prompt", flush=True)
            return 1
        g.send("root\n")
        if not g.expect(r"Password: ", timeout=30):
            print("FAIL no password prompt", flush=True)
            return 1
        g.send("dracos\n")
        g.send("echo SHELL_OK\n")
        if not g.expect(r"SHELL_OK", timeout=30):
            print("FAIL no shell", flush=True)
            return 1
        print("PASS root shell", flush=True)
        # Same setup as the full guest driver.
        g.send("cd /root\n")
        g.send("export LD_LIBRARY_PATH=/lib64\n")
        g.send("export XDG_RUNTIME_DIR=/tmp\n")
        # Watcher samples the greeter while dracwm runs in foreground.
        g.send(WATCHER)
        g.send("echo WATCHER-STARTED\n")
        if not g.expect(r"WATCHER-STARTED", timeout=30):
            print("FAIL watcher did not start", flush=True)
            return 1
        g.send("/usr/bin/dracwm --greeter-test-drm\n")
        done = g.expect(r"GREETER-TEST-DRM-FAIL|DRM-GREETER-TEST-OK", timeout=180)
        print(f"greeter test ended: ok={done}", flush=True)
        time.sleep(2)
        g._pump(1)
        # Read the watcher output back, then power off.
        g.send("echo WATCH-OUT-BEGIN\n")
        g.send("cat /root/probe-watch.txt\n")
        g.send("echo WATCH-OUT-END\n")
        g.expect(r"WATCH-OUT-END", timeout=30)
        time.sleep(1)
        g._pump(1)
        g.send("kill -TERM 1\n")
        rc = g.wait_exit(timeout=30)
        print(f"QEMU exit={rc}", flush=True)
        print("PROBE-OK inspect p11m4s3-probe-guest.serial for WATCH-*", flush=True)
        return 0
    finally:
        g.stop()


if __name__ == "__main__":
    sys.exit(main())
