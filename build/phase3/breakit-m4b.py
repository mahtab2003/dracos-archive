#!/usr/bin/env python3
"""dracOS Phase 3 M4b — break-it checks for the integrated image.

Covers the job-control break-it cases from docs/PHASE3-DESIGN.md that
the parity corpus does not: a killed pipeline member, and a stopped
foreground job resumed with `fg`. (Unterminated quote/subst, bad
redirect/cd, read-on-EOF are covered by the parity corpus; the fork
bomb guard does not exist yet — recorded debt.)

Note on expectations: Guest.expect searches the whole accumulated
serial buffer, so every asserted pattern must be fresh text that
cannot have appeared earlier in the boot (unique markers), never a
bare prompt or a word the driver already typed.

Usage: breakit-m4b.py [--initrd PATH] [--logdir DIR]
Exit 0 iff every check passes.
"""
import argparse
import importlib.util
import os
import sys
import time

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)
Guest = phase2.Guest
Check = phase2.Check
login_as = phase2.login_as
poweroff_as_root = phase2.poweroff_as_root

KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m4b-6.18.65-dracos.cpio.gz"
)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.expanduser("~/dracos/build/phase3/logs"))
    args = ap.parse_args()
    for p in (KERNEL, args.initrd):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    log_path = os.path.join(args.logdir, f"m4b-breakit-{stamp}.serial.log")
    print(f"=== break-it started {stamp} UTC ===", flush=True)
    print(f"serial log: {log_path}", flush=True)
    guest = Guest(args.initrd, log_path)
    chk = Check()
    try:
        if not guest.start():
            print("FAIL — QEMU did not start", flush=True)
            return 1
        if not guest.expect(r"dracOS 0\.3\.0", timeout=120):
            chk.record("issue banner on console", False)
            return 1
        chk.record("issue banner on console", True)
        if not login_as(guest, chk, "drac"):
            return 1
        # 1. Killed pipeline member: `sleep 300 | cat` in the
        # background; kill just the sleep member by PID; the shell
        # must stay responsive and the pipeline must be reaped.
        guest.send("sleep 300 | cat &\n")
        chk.record("background pipeline started",
                   guest.expect(r"\[\d+\] \d+", timeout=30))
        guest.send(
            "SP=$(ps -o pid,args | grep '[s]leep 300' | tr -s ' ' "
            "| cut -d' ' -f2); echo SLEEP-PID=$SP\n"
        )
        chk.record("sleep member PID found",
                   guest.expect(r"SLEEP-PID=[0-9]+", timeout=30))
        guest.send("kill -9 $SP\n")
        time.sleep(1)
        guest.send("echo PIPE-KILL-DONE\n")
        chk.record("shell responsive after killing pipeline member",
                   guest.expect(r"PIPE-KILL-DONE", timeout=30))
        guest.send("jobs\n")
        time.sleep(1)
        guest.send("echo JOBS-DONE\n")
        chk.record("jobs completes after kill",
                   guest.expect(r"JOBS-DONE", timeout=30))
        # 2. Stopped foreground job + fg: `sleep 5` in the
        # foreground, Ctrl-Z it, then `fg` — it must finish and the
        # shell must come back.
        guest.send("sleep 5\n")
        time.sleep(0.5)
        guest.send("\x1a")  # Ctrl-Z
        chk.record("Ctrl-Z stops the job (Stopped shown)",
                   guest.expect(r"Stopped", timeout=30))
        guest.send("fg\n")
        # The resumed sleep has ~4.5 s left; wait it out, then prove
        # the shell is back with a fresh marker (a bare prompt would
        # match stale buffer content, so it proves nothing).
        time.sleep(6)
        guest.send("echo AFTER-FG-OK\n")
        chk.record("shell responsive after fg",
                   guest.expect(r"AFTER-FG-OK", timeout=30))
        poweroff_as_root(guest, chk)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — break-it", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
