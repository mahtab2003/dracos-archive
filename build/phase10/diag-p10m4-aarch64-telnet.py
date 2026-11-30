#!/usr/bin/env python3
"""Diagnostic 3: aarch64 Pi boot with -serial telnet (not unix socket).

Same timed root-login probe as diag-p10m4-aarch64.py, but the serial
backend is a TCP telnet server. If input works here, the unix-socket
serial backend is the problem (QEMU raspi3b quirk); if it fails the
same way, the fault is the raspi3b PL011 emulation or the aarch64 guest.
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
IMG = os.path.join(PHASE10, "p10m4-diag-aarch64-telnet-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64-telnet.log")
PORT = 45311
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/sbin/dracinit panic=-1")

logf = open(LOG, "w", buffering=1)


def log(msg):
    line = f"[{time.strftime('%H:%M:%S', time.gmtime())}] {msg}"
    print(line, flush=True)
    logf.write(line + "\n")


def pump(sock, buf, deadline, needle):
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
    log("copying delivered r5 aarch64 image for diag3 boot")
    shutil.copyfile(IMG_SRC, IMG)
    cmd = ["qemu-system-aarch64", "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", f"telnet:127.0.0.1:{PORT},server,nowait",
           "-monitor", "none"]
    log("starting QEMU (-serial telnet)")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=open(os.path.join(PHASE10, "p10m4-diag-aarch64-telnet.qemu-stderr"), "wb"))
    t0 = time.time()
    sock = None
    for _ in range(100):
        try:
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            s.connect(("127.0.0.1", PORT))
            sock = s
            break
        except OSError:
            time.sleep(0.2)
    if sock is None:
        log("FATAL: telnet serial port never appeared")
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
    ok, buf = pump(sock, buf, time.time() + 120, b"Password: ")
    log(f"Password prompt: {'YES' if ok else 'NO'} after {time.time() - t1:.1f}s wall")
    if not ok:
        log("DIAG3-RESULT: no Password prompt within 120s wall via telnet either")
        proc.terminate()
        return 1
    sock.sendall(b"dracos\n")
    sock.sendall(b"echo DIAG3_SHELL_OK\n")
    ok, buf = pump(sock, buf, time.time() + 60, b"DIAG3_SHELL_OK")
    log(f"shell: {'YES' if ok else 'NO'}")
    if ok:
        sock.sendall(b"zcat /proc/config.gz | grep -E 'CONFIG_ZRAM|CONFIG_BLK_DEV_ZRAM'; echo ZCFG_RC=$?\n")
        time.sleep(10)
        try:
            while True:
                data = sock.recv(4096)
                if not data:
                    break
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
        except BlockingIOError:
            pass
        sock.sendall(b"kill -TERM 1\n")
        try:
            proc.wait(timeout=60)
            log(f"QEMU exited {proc.returncode}")
        except subprocess.TimeoutExpired:
            proc.kill()
            log("QEMU did not exit; killed")
    else:
        proc.terminate()
    log("DIAG3-RESULT: login worked via telnet" if ok else "DIAG3-RESULT: login failed via telnet too")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
