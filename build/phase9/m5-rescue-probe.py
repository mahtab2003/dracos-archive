#!/usr/bin/env python3
"""dracOS Phase 9 M5 — rescue-shell probe (verify run 7 triage).

Boots the LIVE initramfs directly (-kernel/-initrd, no ISO, no disk)
with dracos.rescue=1 and watches whether the rescue shell stays up
and answers on the serial console.

Verify run 7: the installed boot fell to the rescue shell, which
exited ~180 ms later with no prompt ("rescue shell exited — powering
off"), so the driver's rescue diagnosis died with BrokenPipeError and
the serial evidence of the real failure was almost lost. Suspect:
dracinit opens /dev/console for stdio BEFORE devtmpfs is mounted,
when the initramfs /dev holds only dev/urandom — so the open fails
and PID 1's stdio is whatever the kernel left, and dracsh sees a
non-tty stdin, reads EOF and exits at once.

Exit 0 iff the rescue shell prints a prompt and answers `echo`.
"""
import importlib.util
import os
import sys
import time

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)

INITRD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-live-6.18.65-dracos.cpio.gz"
)
LOG = "/tmp/p9m5-rescue-probe.serial"


def main():
    g = phase2.Guest(INITRD, LOG, extra_append="dracos.rescue=1")
    if not g.start():
        print("PROBE: QEMU did not start")
        return 1
    ok = g.expect(r"dracOS rescue shell", timeout=120)
    print(f"PROBE rescue banner: {ok}")
    if not ok:
        g.proc.kill()
        return 1
    # Give the shell a moment, then check QEMU is still alive.
    time.sleep(3)
    alive = g.proc.poll() is None
    print(f"PROBE QEMU alive after 3s: {alive}")
    if not alive:
        print("PROBE RESULT: rescue shell exited on its own (poweroff) — BUG CONFIRMED")
        g.logf.close()
        return 1
    g.send("echo M5-RESCUE-PROBE-OK\n")
    answered = g.expect(r"M5-RESCUE-PROBE-OK", timeout=30)
    print(f"PROBE shell answered echo: {answered}")
    # Inspect PID 1's stdio from the rescue shell itself.
    g.send("ls -l /proc/1/fd\n")
    time.sleep(1)
    g.send("ls -l /dev/console; tty\n")
    time.sleep(1)
    g._pump(1)
    alive = g.proc.poll() is None
    print(f"PROBE QEMU alive at end: {alive}")
    try:
        g.send("exit\n")
    except OSError:
        pass
    try:
        rc = g.wait_exit(timeout=15)
        print(f"PROBE QEMU exit: {rc}")
    except Exception as e:
        print(f"PROBE wait_exit: {e}")
        g.proc.kill()
    g.logf.close()
    print(f"PROBE serial log: {LOG}")
    return 0 if answered else 1


if __name__ == "__main__":
    sys.exit(main())
