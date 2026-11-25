#!/usr/bin/env python3
"""Reproduce the gate-run-3 §7/§8 anomaly in a live guest.

Sends the exact §7 tail sequence, including the driver's resend
(double execution) of the remount command, then checks /proc/mounts
after the final umount. Prints the mount count after each step.
"""
import importlib.util
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.expanduser("~/dracos/build/phase4"))
spec = importlib.util.spec_from_file_location(
    "m7", os.path.expanduser("~/dracos/build/phase4/test-m7-boot.py"))
m7 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m7)

DRIVE = os.path.expanduser("~/dracos/build/phase4/repro-drive.img")
subprocess.run(["truncate", "-s", "0", DRIVE], check=True)
subprocess.run(["truncate", "-s", "256M", DRIVE], check=True)

INITRD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m6-6.18.65-dracos.cpio.gz")
LOGDIR = os.path.expanduser("~/dracos/build/phase4/logs")
stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
log_path = os.path.join(LOGDIR, f"repro-mount-{stamp}.serial.log")
guest = m7.SingleGuest(INITRD, log_path, DRIVE)
chk = m7.Check()
assert guest.start(), "QEMU did not start"
try:
    if not m7.boot_and_login_root(guest, chk):
        print("BOOT/LOGIN FAILED")
        sys.exit(1)

    def mounts():
        mark = m7.send_marked(guest, "grep -c /dev/vda /proc/mounts; echo RC=$?\n")
        m7.wait_prompt(guest, timeout=10)
        tail = guest.buf[mark:].decode(errors="replace")
        import re
        nums = re.findall(r"^(\d+)\s*$", tail, re.M)
        return nums[-1] if nums else "?"

    def run(cmd, note):
        ok, mark = m7.run_rc(guest, chk, cmd, note, timeout=120)
        print(f"{note}: {'PASS' if ok else 'FAIL'}  mounts(vda)={mounts()}", flush=True)

    run("mkfs.ext4 -F /dev/vda", "mkfs.ext4")
    run("mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
        "mount quota fs")
    run("dracdisk quota on /dev/vda", "quota on")
    run("dracdisk quota set /dev/vda user drac 1024 2048", "quota set")
    run("dracdisk quota off /dev/vda", "quota off")
    run("umount /mnt/q", "umount before remount")
    # The remount command, sent TWICE (simulating the driver's resend).
    remount = ("mount -o usrquota,grpquota /dev/vda /mnt/q && "
               "rm -f /mnt/q/aquota.user /mnt/q/aquota.group")
    run(remount, "remount (1st send)")
    run(remount, "remount (2nd send = resend)")
    run("dracdisk quota on /dev/vda", "quota on again (1st)")
    run("dracdisk quota on /dev/vda", "quota on again (2nd)")
    run("dracdisk quota report /dev/vda user drac", "quota report")
    run("umount /mnt/q", "final umount")
    # Direct evidence: list the mounts and try mkfs.
    mark = m7.send_marked(guest, "cat /proc/mounts | grep vda; echo RC=$?\n")
    m7.wait_prompt(guest, timeout=10)
    print("--- /proc/mounts vda lines after final umount ---", flush=True)
    print(guest.buf[mark:].decode(errors="replace"), flush=True)
    run("mkfs.ext4 -F /dev/vda", "mkfs.ext4 after final umount")
    m7.poweroff(guest, chk)
finally:
    guest.stop()
print("REPRO DONE", flush=True)
