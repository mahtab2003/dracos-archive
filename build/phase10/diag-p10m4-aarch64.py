#!/usr/bin/env python3
"""Manual diagnostic: aarch64 Pi boot, timed root login + ZRAM probe.

Boots a COPY of the r5 aarch64 Pi image, waits for the getty prompt,
sends root, and times how long "Password: " takes (the r5 harness run
failed this check with a 30 s timeout). If login succeeds, probes
CONFIG_ZRAM via /proc/config.gz and the failing dracdisk zram call.
Logs to p10m4-diag-aarch64.log with wall-clock timestamps.
"""
import os
import shutil
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
PHASE10 = os.path.join(HOME, "dracos/build/phase10")
# The r5 boot test copies were deleted in the 2026-11-30 disk cleanup,
# so boot a fresh copy of the DELIVERED r5 image (never the image itself).
IMG_SRC = os.path.join(HOME, "dracos/images/pi/dracos-pi-aarch64-0.1.0.img")
IMG = os.path.join(PHASE10, "p10m4-diag-aarch64-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
SOCK = "/tmp/dracos-p10m4-diag-aarch64.sock"
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64.log")
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/sbin/dracinit panic=-1")

logf = open(LOG, "w", buffering=1)


def log(msg):
    line = f"[{time.strftime('%H:%M:%S', time.gmtime())}] {msg}"
    print(line, flush=True)
    logf.write(line + "\n")


def pump(sock, buf, deadline, needle):
    """Read until needle (bytes) appears or deadline passes. Returns (found, buf)."""
    while time.time() < deadline:
        try:
            data = sock.recv(4096)
        except BlockingIOError:
            time.sleep(0.2)
            continue
        if not data:
            time.sleep(0.2)
            continue
        buf += data
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
        if needle in buf:
            return True, buf
    return False, buf


def main():
    log("copying delivered r5 aarch64 image for diag boot")
    shutil.copyfile(IMG_SRC, IMG)
    if os.path.exists(SOCK):
        os.unlink(SOCK)
    cmd = ["qemu-system-aarch64", "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", f"unix:{SOCK},server,nowait", "-monitor", "none"]
    log("starting QEMU")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=open(os.path.join(PHASE10, "p10m4-diag-aarch64.qemu-stderr"), "wb"))
    t0 = time.time()
    sock = None
    for _ in range(100):
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(SOCK)
            sock = s
            break
        except OSError:
            time.sleep(0.2)
    if sock is None:
        log("FATAL: serial socket never appeared")
        proc.terminate()
        return 1
    sock.setblocking(False)
    buf = b""
    ok, buf = pump(sock, buf, time.time() + 300, b"dracos login: ")
    log(f"login prompt: {'YES' if ok else 'NO'} after {time.time() - t0:.1f}s wall")
    if not ok:
        proc.terminate()
        return 1
    t1 = time.time()
    sock.sendall(b"root\n")
    ok, buf = pump(sock, buf, time.time() + 180, b"Password: ")
    log(f"Password prompt: {'YES' if ok else 'NO'} after {time.time() - t1:.1f}s wall")
    if not ok:
        log("DIAG-RESULT: no Password prompt within 180s wall after root")
        proc.terminate()
        return 1
    sock.sendall(b"dracos\n")
    ok, buf = pump(sock, buf, time.time() + 60, b"ROOT_OK")
    # ROOT_OK only appears after we echo it; wait for a shell prompt instead:
    # send the marker command and look for it.
    sock.sendall(b"echo DIAG_SHELL_OK\n")
    ok, buf = pump(sock, buf, time.time() + 60, b"DIAG_SHELL_OK")
    log(f"shell: {'YES' if ok else 'NO'}")
    if not ok:
        proc.terminate()
        return 1
    for cmdline in [
        b"zcat /proc/config.gz | grep -E 'CONFIG_ZRAM|CONFIG_BLK_DEV_ZRAM'; echo RC=$?\n",
        b"ls -l /dev/zram* 2>&1; echo RC=$?\n",
        b"dracdisk zram 50%; echo ZRAM_RC=$?\n",
        b"mount | grep ' on / '; mount | grep mmcblk0p2\n",
    ]:
        sock.sendall(cmdline)
        time.sleep(8)
        try:
            while True:
                data = sock.recv(4096)
                if not data:
                    break
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
        except BlockingIOError:
            pass
    log("powering off via SIGTERM to PID 1")
    sock.sendall(b"kill -TERM 1\n")
    try:
        proc.wait(timeout=60)
        log(f"QEMU exited {proc.returncode}")
    except subprocess.TimeoutExpired:
        log("QEMU did not exit; killing")
        proc.kill()
    log("DIAG-RESULT: login worked; see timings above")
    return 0


if __name__ == "__main__":
    sys.exit(main())
