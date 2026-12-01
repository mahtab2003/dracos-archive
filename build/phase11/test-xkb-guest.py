#!/usr/bin/env python3
"""Minimal guest probe: run the diagnostic /usr/bin/xkbtest in the dracOS
guest and report what libxkbcommon does under the guest glibc 2.44.

Boots the p11m4s3 initramfs, logs in as root (password dracos), runs
xkbtest, and powers off. Prints XKB-GUEST-OK / XKB-GUEST-FAIL.

Usage (on the VPS, in ~/dracos):
    python3 build/phase11/test-xkb-guest.py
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
SOCK = "/tmp/dracos-xkb-serial.sock"
LOGDIR = os.path.join(HOME, "dracos/build/phase11/p11m4s3-xkb-guest")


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
    logf = open(os.path.join(LOGDIR, "p11m4s3-xkb-guest.serial"), "wb")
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
        g.send("/usr/bin/xkbtest; echo XKBTEST-EXIT=$?\n")
        done = g.expect(r"XKBTEST-EXIT=", timeout=30)
        # Give any segfault line time to land in the serial log.
        time.sleep(2)
        g._pump(1)
        seg = re.search(rb"segfault at .* in libxkbcommon", g.buf)
        ctx_null = b"CTX-NULL" in g.buf
        ctx = re.search(rb"ctx=(0x[0-9a-f]+|\(nil\))", g.buf)
        km = re.search(rb"keymap=(0x[0-9a-f]+|\(nil\))", g.buf)
        st = re.search(rb"state=(0x[0-9a-f]+|\(nil\))", g.buf)
        print(f"XKB-GUEST ctx={ctx.group(1).decode() if ctx else '?'} "
              f"keymap={km.group(1).decode() if km else '?'} "
              f"state={st.group(1).decode() if st else '?'} "
              f"ctx_null={ctx_null} segfault={bool(seg)}", flush=True)
        g.send("kill -TERM 1\n")
        rc = g.wait_exit(timeout=30)
        print(f"QEMU exit={rc}", flush=True)
        if seg:
            print("XKB-GUEST-FAIL libxkbcommon segfaulted in guest",
                  flush=True)
            return 1
        if ctx_null:
            print("XKB-GUEST-FAIL xkb_context_new returned NULL in guest",
                  flush=True)
            return 1
        if done and b"DONE" in g.buf:
            print("XKB-GUEST-OK xkbtest ran clean in guest", flush=True)
            return 0
        print("XKB-GUEST-FAIL xkbtest did not complete in guest", flush=True)
        return 1
    finally:
        g.stop()


if __name__ == "__main__":
    sys.exit(main())
