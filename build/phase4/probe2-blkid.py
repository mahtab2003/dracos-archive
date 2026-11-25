#!/usr/bin/env python3
"""Probe 2: reproduce the M7 gate resize-online boot2 exactly, but
instrumented — run the blkid variants + a manual superblock read BEFORE
`dracdisk resize`, to find why detect_fstype returned empty there.
Re-creates the drives via the driver's own boot1, then grows them.
"""
import importlib.util
import os
import sys
import time

M7 = os.path.expanduser("~/dracos/build/phase4/test-m7-boot.py")
spec = importlib.util.spec_from_file_location("m7", M7)
m7 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m7)


def clean_tail(buf):
    raw = buf.decode(errors="replace").replace("\x1b[K", "")
    raw = raw.replace("\r\n", "\n").replace("\r", "\n")
    return [l for l in raw.split("\n")
            if l.strip() and not l.startswith("dracos#")
            and not l.startswith("[")]


def run_show(guest, cmd, timeout=60):
    mark = m7.send_marked(guest, cmd + "\n")
    ok = m7.expect_fresh(guest, r"RC=\d+", mark, timeout=timeout)
    time.sleep(0.5)
    guest._drain()
    print(f"### $ {cmd}   (RC seen: {ok})", flush=True)
    for l in clean_tail(guest.buf[mark:]):
        print(f"    {l}", flush=True)


def scenario_probe_boot2(guest, chk):
    if not m7.boot_and_login_root(guest, chk):
        return
    m7.run_rc(guest, chk,
              "mkdir -p /mnt/b /mnt/x && mount -t btrfs /dev/vda /mnt/b",
              "probe2: remount btrfs")
    m7.run_rc(guest, chk, "mount -t xfs /dev/vdb /mnt/x",
              "probe2: remount xfs")
    run_show(guest, "blockdev --getsize64 /dev/vda; echo RC=$?")
    run_show(guest, "dd if=/dev/vda bs=1 skip=65600 count=8 2>/dev/null | od -An -c; echo RC=$?")
    run_show(guest, "blkid /dev/vda; echo RC=$?")
    run_show(guest, "blkid -o value -s TYPE /dev/vda; echo RC=$?")
    run_show(guest, "blkid -p -o value -s TYPE /dev/vda; echo RC=$?")
    run_show(guest, "blkid -c /dev/null -o value -s TYPE /dev/vda; echo RC=$?")
    run_show(guest, "ls -l /run/blkid/ /etc/blkid.tab 2>&1; echo RC=$?")
    run_show(guest, "dracdisk resize /dev/vda; echo RC=$?", timeout=120)
    run_show(guest, "df -k /mnt/b; echo RC=$?")
    m7.run_rc(guest, chk, "umount /mnt/b && umount /mnt/x",
              "probe2: umount")
    m7.poweroff(guest, chk)


def main():
    logdir = os.path.expanduser("~/dracos/build/phase4/logs")
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    chk1 = m7.run_one(m7.INITRD_DEFAULT, logdir, stamp, "probe2-boot1",
                      m7.scenario_resize_boot1, m7.DualGuest,
                      [m7.DRIVE_A, m7.DRIVE_B], drive_mb=[128, 320])
    if not chk1.all_ok():
        print("probe2 boot1 FAILED — not running boot2", flush=True)
        chk1.summary()
        return 1
    chk = m7.run_one(m7.INITRD_DEFAULT, logdir, stamp, "probe2-boot2",
                     scenario_probe_boot2, m7.DualGuest,
                     [m7.DRIVE_A, m7.DRIVE_B], drive_mb=[256, 512])
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — probe2 boot2", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
