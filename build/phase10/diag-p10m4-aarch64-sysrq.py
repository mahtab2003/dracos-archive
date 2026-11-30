#!/usr/bin/env python3
"""Diagnostic 6: SysRq-via-serial probe for the aarch64 login-input fault.

Diag5 proved typed input never reaches the guest tty layer (no echo in
a raw dracsh init shell), and the prime suspect is QEMU 6.2's raspi3b
model never delivering the PL011 RX interrupt (TX works: console writes
poll the FIFO). This probe tests kernel RX directly, below userspace:

  1. Boot the delivered r6 aarch64 Pi image with init=/bin/dracsh
     (raw shell, no getty/login in the path) over -serial telnet.
  2. Reproduce the fault: type `echo SYSRQ_PROBE_TYPED` and watch for
     the echo (expected: NONE, as in diag5).
  3. Send telnet IAC BREAK (0xFF 0xF3) + 'h'. The kernel has
     CONFIG_MAGIC_SYSRQ=y + CONFIG_MAGIC_SYSRQ_SERIAL=y, so a BREAK
     that reaches the PL011 driver prints the SysRq help list
     ("SysRq : HELP : ...") to the console.
  4. If help appears, follow with BREAK + 'm' (memory info) as a
     second data point.

Verdicts:
  SYSRQ-HELP-YES -> the BREAK reached the kernel: the UART RX path is
    alive at the kernel level and the fault is ABOVE it (line
    discipline / tty layer / something that eats normal chars but not
    BREAKs). The "PL011 RX interrupt never fires" suspect is dead.
  SYSRQ-HELP-NO  -> even a BREAK never reaches the kernel: the
    raspi3b PL011 RX path is dead in QEMU 6.2. Next step is a newer
    QEMU build on the VPS; real-Pi hardware is the owner-only fallback.

QEMU's telnet chardev converts IAC BREAK into a break event on the
serial backend, which the PL011 model presents as a break condition.
"""
import os
import shutil
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
PHASE10 = os.path.join(HOME, "dracos/build/phase10")
# Boot a fresh copy of the DELIVERED r6 image (never the image itself).
IMG_SRC = os.path.join(HOME, "dracos/images/pi/dracos-pi-aarch64-0.1.0.img")
IMG = os.path.join(PHASE10, "p10m4-diag-aarch64-sysrq-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64-sysrq.log")
PORT = 45312
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/bin/dracsh panic=-1")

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


def drain(sock, seconds):
    """Collect whatever arrives for `seconds`; return the bytes."""
    buf = b""
    end = time.time() + seconds
    while time.time() < end:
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
    return buf


def main():
    log("copying delivered r6 aarch64 image for sysrq probe")
    shutil.copyfile(IMG_SRC, IMG)
    cmd = ["qemu-system-aarch64", "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", f"telnet:127.0.0.1:{PORT},server,nowait",
           "-monitor", "none"]
    log("starting QEMU (-serial telnet, init=/bin/dracsh)")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=open(os.path.join(PHASE10, "p10m4-diag-aarch64-sysrq.qemu-stderr"), "wb"))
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
    ok, buf = pump(sock, buf, time.time() + 300, b"dracos# ")
    log(f"dracsh prompt: {'YES' if ok else 'NO'} after {time.time() - t0:.1f}s wall")
    if not ok:
        proc.terminate()
        return 1
    # Step 2: reproduce the fault — typed input should NOT echo.
    sock.sendall(b"echo SYSRQ_PROBE_TYPED\n")
    typed_buf = drain(sock, 20)
    echoed = b"SYSRQ_PROBE_TYPED" in typed_buf
    log(f"typed echo: {'YES (fault NOT reproduced on r6 kernel)' if echoed else 'NO (fault reproduced, as in diag5)'}")
    # Step 3: IAC BREAK + 'h' — SysRq help if the BREAK reaches the kernel.
    log("sending IAC BREAK + 'h'")
    sock.sendall(b"\xff\xf3h")
    help_buf = drain(sock, 30)
    help_seen = b"SysRq" in help_buf
    log(f"SysRq help: {'YES' if help_seen else 'NO'}")
    if help_seen:
        log("sending IAC BREAK + 'm' (second data point)")
        sock.sendall(b"\xff\xf3m")
        mem_buf = drain(sock, 30)
        log(f"SysRq meminfo: {'YES' if b'MemTotal' in mem_buf or b'SysRq' in mem_buf else 'NO'}")
    proc.terminate()
    try:
        proc.wait(timeout=30)
    except subprocess.TimeoutExpired:
        proc.kill()
    if help_seen:
        log("SYSRQ-RESULT: HELP-YES — kernel RX is alive; PL011-RX-interrupt suspect DEAD; fault is above the UART RX path")
    else:
        log("SYSRQ-RESULT: HELP-NO — even a BREAK never reaches the kernel; raspi3b PL011 RX dead in QEMU 6.2 (next: newer QEMU build; real Pi is the owner-only fallback)")
    return 0 if help_seen else 1


if __name__ == "__main__":
    sys.exit(main())
