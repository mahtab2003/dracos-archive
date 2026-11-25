#!/usr/bin/env python3
"""Probe 3: isolate why guest blkid returns RC=2 on a valid mounted
btrfs /dev/vda. Same drives as probe2 (btrfs fs intact — resize failed
there, so nothing changed). Tests blkid unmounted vs mounted, and on a
1 MiB file copy of the superblock region (file vs block device).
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


def scenario_probe3(guest, chk):
    if not m7.boot_and_login_root(guest, chk):
        return
    # Unmounted blkid first.
    run_show(guest, "blkid -o value -s TYPE /dev/vda; echo RC=$?")
    run_show(guest, "blkid -p -o full /dev/vda; echo RC=$?")
    # File copy of the superblock region: does blkid see btrfs in a file?
    run_show(guest, "dd if=/dev/vda of=/tmp/sb.img bs=1K count=1024 2>/dev/null; echo RC=$?")
    run_show(guest, "blkid -o value -s TYPE /tmp/sb.img; echo RC=$?")
    run_show(guest, "blkid -p -o value -s TYPE /tmp/sb.img; echo RC=$?")
    # Does the btrfs tool itself see the device?
    run_show(guest, "btrfs filesystem show /dev/vda; echo RC=$?", timeout=60)
    # Now mount and repeat.
    m7.run_rc(guest, chk, "mkdir -p /mnt/b && mount -t btrfs /dev/vda /mnt/b",
              "probe3: mount btrfs")
    run_show(guest, "blkid -o value -s TYPE /dev/vda; echo RC=$?")
    run_show(guest, "blkid /dev/vda; echo RC=$?")
    run_show(guest, "cat /proc/mounts | grep vda; echo RC=$?")
    m7.run_rc(guest, chk, "umount /mnt/b", "probe3: umount")
    m7.poweroff(guest, chk)


def main():
    logdir = os.path.expanduser("~/dracos/build/phase4/logs")
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    chk = m7.run_one(m7.INITRD_DEFAULT, logdir, stamp, "probe3",
                     scenario_probe3, m7.DualGuest,
                     [m7.DRIVE_A, m7.DRIVE_B])
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — probe3", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
