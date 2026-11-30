#!/usr/bin/env python3
"""Diagnostic 7: real-break + IRQ-counter probe for the aarch64 RX fault.

State of the fault (STATUS.md, 2026-11-30): typed input never reaches
the guest tty layer under QEMU 6.2 on any chardev backend -- unix
socket (boot tests), telnet (diag5/6), pty (diag2c: login prompt YES,
Password prompt NO after 120 s). Diag6 proved even a telnet IAC BREAK
produces no SysRq help, under both QEMU 6.2 and 9.2.4 (rerun this run:
HELP-NO, DIAG6-Q924-SYSRQ-SCREEN-EXIT=1). DTB and kernel config are
exonerated; prime suspect is QEMU's raspi3b model never delivering
the PL011 RX interrupt (TX works: console writes poll the FIFO).

Diag2c already killed "pty typed input works". What diag7 still adds:

  1. A REAL break condition via termios.tcsendbreak() on the pty
     master -- no telnet negotiation, no socket framing, straight to
     the PL011 model. No previous diag has sent a real break.
  2. Guest-side counters: a custom init (injected into the TEST COPY
     of the image only) dumps /proc/interrupts and
     /proc/tty/driver/serial to the console every 5 s, so the host
     can see whether the PL011 IRQ count and the UART rx counter move
     while it types and breaks.
  3. All of it under QEMU 9.2.4 (diag2c was 6.2).

Verdicts:
  SYSRQ-YES -> the BREAK reached the kernel: the earlier HELP-NO was
    a chardev artifact (telnet IAC BREAK not converted). Re-run the
    boot test over a pty-backed serial.
  IRQ-MOVES / RX-MOVES (no SysRq) -> bytes reach the driver; the
    fault is above the UART (tty layer / console config).
  RX-DEAD (no IRQ/rx movement, no SysRq) -> even a real break over a
    pty never reaches the kernel: the raspi3b PL011 RX path is dead
    in QEMU (both 6.2 and 9.2.4). Real-Pi hardware is the remaining
    test; the M5 gate call then rests on armv7 62/62 + validate 68/68
    with the aarch64 login fault documented as a QEMU-side defect.

Usage: diag7-p10m4-aarch64-break.py [--qemu PATH]
Exit 0 iff SysRq help appears (or typed echo works); 1 otherwise.
The full serial transcript is saved to p10m4-diag-aarch64-pty7.serial.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import termios
import time

HOME = os.path.expanduser("~")
PHASE10 = os.path.join(HOME, "dracos/build/phase10")
IMG_SRC = os.path.join(HOME, "dracos/images/pi/dracos-pi-aarch64-0.1.0.img")
IMG = os.path.join(PHASE10, "p10m4-diag7-aarch64-test.img")
KERNEL = os.path.join(HOME, "dracos/images/aarch64/Image-6.18.65-dracos")
DTB = os.path.join(PHASE10, "pi/boot-aarch64/bcm2837-rpi-3-b.dtb")
LOG = os.path.join(PHASE10, "p10m4-diag-aarch64-pty7.log")
MNT = "/tmp/dracos-diag7-mnt"
CMDLINE = ("console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 "
           "rootwait rw init=/sbin/diag7-init panic=-1")

INIT_SCRIPT = """#!/bin/busybox sh
mount -t proc proc /proc 2>/dev/null
mount -t sysfs sysfs /sys 2>/dev/null
mount -t devtmpfs devtmpfs /dev 2>/dev/null
echo "DIAG7-INIT-START"
echo "DIAG7-IRQ-DUMP"
cat /proc/interrupts
echo "DIAG7-SERIAL-DUMP"
cat /proc/tty/driver/serial
( while true; do sleep 5; echo "DIAG7-IRQ-DUMP"; grep -i -E "pl011|uart|AMA" /proc/interrupts; echo "DIAG7-SERIAL-DUMP"; cat /proc/tty/driver/serial; done ) &
exec /bin/dracsh
"""

logf = open(LOG, "w", buffering=1)


def log(msg):
    line = f"[{time.strftime('%H:%M:%S', time.gmtime())}] {msg}"
    print(line, flush=True)
    logf.write(line + "\n")


def run(cmd, check=True):
    r = subprocess.run(cmd, capture_output=True, text=True)
    if check and r.returncode != 0:
        log(f"FAILED: {' '.join(cmd)}\n{r.stdout}\n{r.stderr}")
        raise SystemExit(2)
    return r


def inject_init():
    """Write /sbin/diag7-init into the TEST COPY only (loop mount)."""
    log("copying delivered r6 aarch64 image for pty-break probe")
    shutil.copyfile(IMG_SRC, IMG)
    os.makedirs(MNT, exist_ok=True)
    r = run(["sudo", "losetup", "-fP", "--show", IMG], check=True)
    loop = r.stdout.strip()
    log(f"loop device: {loop}")
    try:
        run(["sudo", "mount", f"{loop}p2", MNT])
        with open(os.path.join(MNT, "sbin/diag7-init"), "w") as f:
            f.write(INIT_SCRIPT)
        run(["sudo", "chmod", "0755", os.path.join(MNT, "sbin/diag7-init")])
        run(["sudo", "sync"])
        run(["sudo", "umount", MNT])
    finally:
        run(["sudo", "losetup", "-d", loop], check=False)
    log("diag7-init injected into test copy (delivered image untouched)")


def drain(fd, seconds, transcript):
    """Collect whatever arrives for `seconds`; append to transcript."""
    buf = b""
    end = time.time() + seconds
    while time.time() < end:
        try:
            data = os.read(fd, 4096)
        except BlockingIOError:
            time.sleep(0.2)
            continue
        except OSError:
            break
        if not data:
            time.sleep(0.2)
            continue
        buf += data
        transcript.write(data)
        transcript.flush()
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
    return buf


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--qemu", default="qemu-system-aarch64")
    args = ap.parse_args()

    inject_init()
    transcript = open(os.path.join(PHASE10, "p10m4-diag-aarch64-pty7.serial"),
                      "wb", buffering=0)
    # QEMU prints "char device redirected to /dev/pts/N" to STDOUT,
    # not stderr (proven by diag2) -- merge both into one file.
    err_path = os.path.join(PHASE10, "p10m4-diag-aarch64-pty7.qemu-out")
    errf = open(err_path, "wb")
    cmd = [args.qemu, "-machine", "raspi3b",
           "-cpu", "cortex-a53", "-m", "1024",
           "-kernel", KERNEL, "-dtb", DTB,
           "-drive", f"file={IMG},format=raw,if=sd",
           "-append", CMDLINE, "-display", "none",
           "-serial", "pty",
           "-monitor", "none"]
    log(f"starting QEMU ({args.qemu}) -serial pty, init=/sbin/diag7-init")
    proc = subprocess.Popen(cmd, stdout=errf, stderr=errf)
    pts = None
    for _ in range(100):
        time.sleep(0.2)
        errf.flush()
        with open(err_path, errors="replace") as f:
            m = re.search(r"char device redirected to (/dev/pts/\d+)", f.read())
        if m:
            pts = m.group(1)
            break
    if pts is None:
        log("FATAL: QEMU never printed a pty path")
        proc.terminate()
        return 1
    log(f"serial pty: {pts}")
    fd = os.open(pts, os.O_RDWR | os.O_NONBLOCK)
    # Raw mode on the master so our bytes pass through untouched.
    attrs = termios.tcgetattr(fd)
    attrs[0] = attrs[0] & ~(termios.IXON | termios.ICRNL)
    attrs[1] = attrs[1] & ~termios.OPOST
    attrs[3] = attrs[3] & ~(termios.ECHO | termios.ICANON)
    termios.tcsetattr(fd, termios.TCSANOW, attrs)

    t0 = time.time()
    buf = b""
    deadline = time.time() + 300
    prompt_ok = False
    while time.time() < deadline:
        try:
            data = os.read(fd, 4096)
        except BlockingIOError:
            time.sleep(0.2)
            continue
        if not data:
            time.sleep(0.2)
            continue
        buf += data
        transcript.write(data)
        transcript.flush()
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
        if b"dracos# " in buf:
            prompt_ok = True
            break
    log(f"dracsh prompt: {'YES' if prompt_ok else 'NO'} after {time.time() - t0:.1f}s wall")
    if not prompt_ok:
        proc.terminate()
        return 1

    # Let at least one periodic IRQ dump land before we start typing.
    pre = drain(fd, 7, transcript)
    # Step 2: typed input over the pty.
    os.write(fd, b"echo DIAG7_TYPED\n")
    typed_buf = drain(fd, 15, transcript)
    echoed = b"DIAG7_TYPED" in typed_buf
    log(f"typed echo: {'YES (fault NOT reproduced over pty)' if echoed else 'NO (fault reproduced over pty)'}")
    # Step 3: real break condition + 'h'.
    log("sending tcsendbreak + 'h'")
    termios.tcsendbreak(fd, 0)
    os.write(fd, b"h")
    help_buf = drain(fd, 25, transcript)
    help_seen = b"SysRq" in help_buf
    log(f"SysRq help: {'YES' if help_seen else 'NO'}")
    if help_seen:
        log("sending tcsendbreak + 'm' (second data point)")
        termios.tcsendbreak(fd, 0)
        os.write(fd, b"m")
        mem_buf = drain(fd, 25, transcript)
        log(f"SysRq meminfo: {'YES' if b'MemTotal' in mem_buf or b'SysRq' in mem_buf else 'NO'}")
    # Final counter dump: did the PL011 IRQ hit-count move?
    # NOTE (2026-12-01, diag7 run): /proc/tty/driver/serial belongs
    # to the 8250 driver -- its rx: counter is the MINI-UART's
    # (uart1, mmio 0x3f215040), NOT the PL011's, so it is NOT used
    # as PL011 evidence. The PL011 evidence is /proc/interrupts:
    # line " 99: <c0> <c1> <c2> <c3> ... uart-pl011" -- the HIT COUNT
    # is the first number AFTER the colon (the number before it is
    # the IRQ number, 99). An earlier version of this script regexed
    # the pre-colon number and reported bogus "IRQ counts ['99'...]".
    final = drain(fd, 6, transcript)
    all_out = buf + pre + typed_buf + help_buf + final
    irq_hits = [int(m.group(1)) for m in
                re.finditer(rb"^\s*99:\s+(\d+)\s+\d+\s+\d+\s+\d+.*uart-pl011",
                            all_out, re.MULTILINE)]
    mini_rx = re.findall(rb"uart:16550[^\n]*rx:(\d+)", all_out)
    log(f"PL011 IRQ 99 hit-counts seen in transcript: {irq_hits}")
    log(f"mini-UART (uart1) rx counts seen (NOT PL011 evidence): {[c.decode() for c in mini_rx]}")
    irq_moved = len(set(irq_hits)) > 1
    log(f"PL011 IRQ hit-count moved while typing/breaking: {'YES' if irq_moved else 'NO'}")
    proc.terminate()
    try:
        proc.wait(timeout=30)
    except subprocess.TimeoutExpired:
        proc.kill()
    os.close(fd)
    transcript.close()
    if help_seen or echoed:
        log("DIAG7-RESULT: RX-ALIVE — bytes/break reach the kernel over a pty; earlier HELP-NO was a chardev artifact")
    elif irq_moved:
        log("DIAG7-RESULT: IRQ-MOVES — PL011 IRQ hit-count moved but no echo/SysRq: interrupt fires, data never reaches the tty layer")
    else:
        log("DIAG7-RESULT: RX-DEAD — even a real break over a pty never reaches the kernel; raspi3b PL011 RX dead in QEMU (real Pi is the remaining test)")
    return 0 if (help_seen or echoed) else 1


if __name__ == "__main__":
    sys.exit(main())
