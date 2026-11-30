#!/usr/bin/env python3
"""Diagnostic 4: armv7 Pi image on the raspi3b machine (cortex-a7).

Separates machine/DTB from arch: the aarch64 image fails login input
on raspi3b (diag1 unix socket + diag3 telnet), while the armv7 image
passes login on raspi2b. If armv7-on-raspi3b also fails input, the fault
is the raspi3b machine/DTB (QEMU 6.2); if it passes, the fault is
aarch64-specific (64-bit kernel PL011 RX or the aarch64 userspace).
"""
import os
import shutil
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
PHASE10 = os.path.join(HOME, "dracos/build/phase10")
IMG_SRC = os.path.join(HOME, "dracos/images/pi/dracos-pi-armv7-0.1.0.img")
IMG = os.path.join(PHASE10, "p10m4-diag-armv7-raspi3b-test.img")
KERNEL = os.path.join(HOME, "dracos/images/armv7/zImage-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
SOCK = "/tmp/dracos-p10m4-diag4.sock"
LOG = os.path.join(PHASE10, "p10m4-diag-armv7-raspi3b.log")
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
    log("copying armv7 image for diag4 boot")
    shutil.copyfile(IMG_SRC, IMG)
    if os.path.exists(SOCK):
        os.unlink(SOCK)
    cmd = ["qemu-system-arm", "-machine", "raspi3b",
           "-cpu", "cortex-a7", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", f"unix:{SOCK},server,nowait", "-monitor", "none"]
    log("starting QEMU (armv7 on raspi3b)")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=open(os.path.join(PHASE10, "p10m4-diag-armv7-raspi3b.qemu-stderr"), "wb"))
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
    ok, buf = pump(sock, buf, time.time() + 120, b"Password: ")
    log(f"Password prompt: {'YES' if ok else 'NO'} after {time.time() - t1:.1f}s wall")
    if not ok:
        log("DIAG4-RESULT: armv7-on-raspi3b ALSO fails login input — fault is raspi3b machine/DTB, not aarch64")
        proc.terminate()
        return 1
    sock.sendall(b"dracos\n")
    sock.sendall(b"echo DIAG4_SHELL_OK\n")
    ok, buf = pump(sock, buf, time.time() + 60, b"DIAG4_SHELL_OK")
    log(f"shell: {'YES' if ok else 'NO'}")
    if ok:
        sock.sendall(b"kill -TERM 1\n")
        try:
            proc.wait(timeout=60)
            log(f"QEMU exited {proc.returncode}")
        except subprocess.TimeoutExpired:
            proc.kill()
            log("QEMU did not exit; killed")
    else:
        proc.terminate()
    log("DIAG4-RESULT: armv7-on-raspi3b login WORKS — fault is aarch64-specific" if ok else "DIAG4-RESULT: login failed")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
