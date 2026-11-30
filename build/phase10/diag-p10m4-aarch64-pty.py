#!/usr/bin/env python3
"""Diagnostic 2: aarch64 Pi boot with -serial pty (not unix socket).

Same timed root-login probe as diag-p10m4-aarch64.py, but the serial
backend is a pty. If input works here, the unix-socket serial mode is
the problem (QEMU raspi3b quirk); if it fails the same way, the guest
or the raspi3b PL011 input path is at fault.
"""
import os
import pty
import re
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
IMG = os.path.join(PHASE10, "p10m4-diag-aarch64-pty-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64-pty.log")
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/sbin/dracinit panic=-1")

logf = open(LOG, "w", buffering=1)


def log(msg):
    line = f"[{time.strftime('%H:%M:%S', time.gmtime())}] {msg}"
    print(line, flush=True)
    logf.write(line + "\n")


def pump(fd, buf, deadline, needle):
    """Read from fd until needle appears or deadline. Returns (found, buf)."""
    import select
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.2)
        if not r:
            continue
        try:
            data = os.read(fd, 4096)
        except OSError:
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
    log("copying delivered r5 aarch64 image for diag2 boot")
    shutil.copyfile(IMG_SRC, IMG)
    err_path = os.path.join(PHASE10, "p10m4-diag-aarch64-pty.qemu-stderr")
    errf = open(err_path, "wb")
    cmd = ["qemu-system-aarch64", "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", "pty", "-monitor", "none"]
    log("starting QEMU (-serial pty)")
    # QEMU 6.2 prints "char device redirected to /dev/pts/N" to
    # STDOUT, not stderr (proven 2026-11-30: the first diag2 run sent
    # stdout to DEVNULL and grepped stderr, so it never saw the line
    # and died "no pty path" while QEMU was running fine). Merge
    # stdout into the same file the poll below reads.
    proc = subprocess.Popen(cmd, stdout=errf, stderr=errf)
    pty_path = None
    for _ in range(50):
        time.sleep(0.2)
        errf.flush()
        try:
            with open(err_path, errors="replace") as f:
                m = re.search(r"char device redirected to (/dev/pts/\d+)", f.read())
            if m:
                pty_path = m.group(1)
                break
        except OSError:
            pass
    if not pty_path:
        log("FATAL: no pty path in QEMU stderr")
        try:
            with open(err_path, errors="replace") as f:
                log("--- QEMU stderr ---\n" + f.read())
        except OSError:
            pass
        proc.terminate()
        return 1
    log(f"pty: {pty_path}")
    fd = os.open(pty_path, os.O_RDWR | os.O_NONBLOCK)
    t0 = time.time()
    buf = b""
    ok, buf = pump(fd, buf, time.time() + 300, b"dracos login: ")
    log(f"login prompt: {'YES' if ok else 'NO'} after {time.time() - t0:.1f}s wall")
    if not ok:
        proc.terminate()
        return 1
    t1 = time.time()
    os.write(fd, b"root\n")
    ok, buf = pump(fd, buf, time.time() + 120, b"Password: ")
    log(f"Password prompt: {'YES' if ok else 'NO'} after {time.time() - t1:.1f}s wall")
    if not ok:
        log("DIAG2-RESULT: no Password prompt within 120s wall via pty either")
        proc.terminate()
        return 1
    os.write(fd, b"dracos\n")
    os.write(fd, b"echo DIAG2_SHELL_OK\n")
    ok, buf = pump(fd, buf, time.time() + 60, b"DIAG2_SHELL_OK")
    log(f"shell: {'YES' if ok else 'NO'}")
    if ok:
        os.write(fd, b"zcat /proc/config.gz | grep -E 'CONFIG_ZRAM|CONFIG_BLK_DEV_ZRAM'; echo ZCFG_RC=$?\n")
        time.sleep(10)
        import select
        while True:
            r, _, _ = select.select([fd], [], [], 0.5)
            if not r:
                break
            try:
                data = os.read(fd, 4096)
            except OSError:
                break
            if not data:
                break
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
        os.write(fd, b"kill -TERM 1\n")
        try:
            proc.wait(timeout=60)
            log(f"QEMU exited {proc.returncode}")
        except subprocess.TimeoutExpired:
            proc.kill()
            log("QEMU did not exit; killed")
    else:
        proc.terminate()
    log("DIAG2-RESULT: login worked via pty" if ok else "DIAG2-RESULT: login failed via pty too")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
