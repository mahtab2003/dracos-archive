#!/usr/bin/env python3
"""dracOS Phase 9 M5 — blkid probe (verify run 11 triage).

Boots the KEPT BIOS image /tmp/p9m5-a.img from verify run 11 (the
installed disk, read-only root) and inspects why `blkid -t
UUID=<root-uuid> -o device` printed nothing there while the same
command works in the live guest as root.

Leading hypothesis: /dev/vda2 is 0600 root (devtmpfs default) and
blkid as uid 1000 (drac) cannot open any block device — and there is
no blkid cache (/run/blkid/blkid.tab) on the fresh installed root for
an unprivileged blkid to read, the way Debian's root-populated cache
lets users resolve UUIDs. The live guest runs blkid as root, so it
never sees this.

Exit 0 iff the probe boots, logs in as drac, and the diagnostics run.
The serial log is the evidence; the verdict is read off it.
"""
import importlib.util
import os
import sys
import time

DRIVER = os.path.expanduser("~/dracos/build/phase9/test-m5-live.py")
spec = importlib.util.spec_from_file_location("m5_driver", DRIVER)
m5 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m5)

IMG = "/tmp/p9m5-a.img"  # kept BIOS image, verify run 11
UUID = "f6188d3f-d354-4410-b28c-845c42c78fff"  # root UUID, run-11 BIOS
LOG = "/tmp/p9m5-blkid-probe.serial"


def main():
    chk = m5.Check()
    g = m5.DiskGuest(IMG, "bios", LOG)
    if not g.start():
        print("PROBE: QEMU did not start")
        return 1
    ok = m5.login_as(g, chk, "drac", password="dracos",
                     shell_marker="M5-BLKID-PROBE-OK")
    print(f"PROBE login as drac: {ok}", flush=True)
    if not ok:
        g.proc.kill()
        return 1
    cmds = [
        "id",
        "cat /proc/cmdline",
        "ls -l /dev/vda*",
        "ls /dev",
        "cat /proc/partitions",
        "mount",
        "ls -ld /run /run/blkid; ls -l /run/blkid /etc/blkid.tab 2>&1",
        "ls -l /dev/disk/by-uuid/ 2>&1",
        "blkid; echo BLKID_ALL_RC=$?",
        "blkid -t UUID=%s -o device; echo BLKID_UUID_RC=$?" % UUID,
        "blkid /dev/vda2; echo BLKID_VDA2_RC=$?",
        "blkid -p /dev/vda2; echo BLKID_P_RC=$?",
        "cat /dev/vda2 >/dev/null 2>&1; echo CAT_VDA2_RC=$?",
        "head -c 16 /dev/vda2 >/dev/null 2>&1; echo HEAD_VDA2_RC=$?",
    ]
    for c in cmds:
        g.send(c + "\n")
        time.sleep(2)
        g._pump(1)
    time.sleep(1)
    g._pump(1)
    alive = g.proc.poll() is None
    print(f"PROBE QEMU alive at end: {alive}", flush=True)
    try:
        g.proc.terminate()
        g.wait_exit(timeout=15)
    except Exception as e:
        print(f"PROBE stop: {e}", flush=True)
        g.proc.kill()
    g.logf.close()
    print(f"PROBE serial log: {LOG}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
