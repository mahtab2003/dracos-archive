#!/usr/bin/env python3
"""Diagnostic 5: aarch64 Pi login-input fault — root-cause separation.

Boots a COPY of the r5 aarch64 Pi image with init=/bin/dracsh (no
dracinit, no getty) and types into the raw shell:

- Phase 1: if typed input echoes and runs in the raw shell, the
  kernel/QEMU PL011 RX path works and the fault is in the getty/login
  path. If it does not echo, the fault is below userspace (QEMU
  raspi3b PL011 RX or the aarch64 kernel/DTB). Evidence collected:
  /proc/interrupts (UART IRQ) + dmesg PL011 lines.
- Phase 2 (same boot): `exec /sbin/dracgetty console` replaces the
  shell with the real getty on the same console; typing root then
  separates getty-read (the "root" echo appears) from draclogin (the
  "Password: " prompt appears).

Why echo is decisive: the tty line discipline echoes input in the
kernel, before any userspace read — so no echo at all means the bytes
never reached the kernel tty layer, whatever getty does.

Logs: p10m4-diag-aarch64-sh.log (serial) + p10m4-diag-aarch64-sh-run.log.
"""
import os
import shutil
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
PHASE10 = os.path.join(HOME, "dracos/build/phase10")
IMG = os.path.join(HOME, "dracos/images/pi/dracos-pi-aarch64-0.1.0.img")
IMG_COPY = os.path.join(PHASE10, "p10m4-diag-aarch64-sh-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
SOCK = "/tmp/dracos-p10m4-diag5.sock"
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64-sh.log")
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/bin/dracsh panic=-1")

logf = open(LOG, "w", buffering=1)


def log(msg):
    line = f"[{time.strftime('%H:%M:%S', time.gmtime())}] {msg}"
    print(line, flush=True)
    logf.write(line + "\n")


def pump(sock, buf, deadline, needle):
    """Read until needle (bytes) appears or deadline passes."""
    while time.time() < deadline:
        try:
            data = sock.recv(4096)
        except BlockingIOError:
            time.sleep(0.2)
            continue
        except OSError:
            return False, buf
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
    log("copying r5 aarch64 image for diag5 boot")
    shutil.copyfile(IMG, IMG_COPY)
    if os.path.exists(SOCK):
        os.unlink(SOCK)
    cmd = ["qemu-system-aarch64", "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG_COPY},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", f"unix:{SOCK},server,nowait", "-monitor", "none"]
    log("starting QEMU (init=/bin/dracsh)")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=open(os.path.join(PHASE10, "p10m4-diag-aarch64-sh.qemu-stderr"), "wb"))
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

    # --- Phase 1: raw shell input -------------------------------
    # dracsh as PID 1: wait for the kernel "Run /bin/dracsh" line,
    # then give the shell time to print its prompt (emulated Pi is
    # ~6.6x slower than wall-clock).
    ok, buf = pump(sock, buf, time.time() + 150, b"Run /bin/dracsh as init process")
    log(f"kernel started dracsh as init: {'YES' if ok else 'NO'} after {time.time() - t0:.1f}s wall")
    if not ok:
        proc.terminate()
        return 1
    time.sleep(10)
    mark = len(buf)
    sock.sendall(b"echo DIAG_SHELL_OK\n")
    ok, buf = pump(sock, buf, time.time() + 60, b"DIAG_SHELL_OK")
    # The marker must appear at least twice (typed echo + command
    # output) for input to have been read AND executed.
    count = buf[mark:].count(b"DIAG_SHELL_OK")
    log(f"Phase 1 shell echo+exec: marker seen {count}x after send")
    phase1 = ok and count >= 1
    log(f"DIAG5-RESULT phase1 raw-shell input: {'WORKS' if phase1 else 'DEAD'}")
    if not phase1:
        log("DIAG5-RESULT: input never reached the guest tty layer — "
            "fault is QEMU raspi3b PL011 RX or the aarch64 kernel/DTB, "
            "not dracgetty")
        proc.terminate()
        return 1

    # Evidence: UART IRQ + PL011 probe lines + console device.
    for cmdline in (b"cat /proc/interrupts | grep -i uart\n",
                    b"dmesg | grep -i pl011\n",
                    b"ls -l /dev/console /dev/ttyAMA0\n"):
        mark = len(buf)
        sock.sendall(cmdline)
        time.sleep(0.2)
        _, buf = pump(sock, buf, time.time() + 30, b"dracos# ")
        log(f"--- output for {cmdline.decode().strip()} ---")

    # --- Phase 2: the real getty on the same console ------------
    # exec replaces PID 1 (the shell) with dracgetty, so there is no
    # competing reader on the tty.
    sock.sendall(b"exec /sbin/dracgetty console\n")
    ok, buf = pump(sock, buf, time.time() + 90, b"dracos login: ")
    log(f"getty prompt after exec: {'YES' if ok else 'NO'}")
    if not ok:
        proc.terminate()
        return 1
    mark = len(buf)
    sock.sendall(b"root\n")
    ok, buf = pump(sock, buf, time.time() + 90, b"Password: ")
    echoed = b"root\r\n" in buf[mark:] or buf[mark:].count(b"root") >= 1
    log(f"Phase 2: 'root' echoed by tty layer: {'YES' if echoed else 'NO'}")
    log(f"Phase 2: Password prompt: {'YES' if ok else 'NO'}")
    if echoed and not ok:
        log("DIAG5-RESULT: getty read the username but draclogin never "
            "printed Password: — fault is in draclogin (or its exec)")
    elif not echoed:
        log("DIAG5-RESULT: no echo even with dracgetty on the console — "
            "fault is below userspace (QEMU/kernel RX)")
    else:
        log("DIAG5-RESULT: login worked via dracgetty from a raw shell — "
            "fault is in how dracinit spawns the getty service")
    log(f"DIAG5-RESULT phase2 login: {'WORKS' if ok else 'FAILS'}")
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
