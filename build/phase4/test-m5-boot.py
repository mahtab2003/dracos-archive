#!/usr/bin/env python3
"""dracOS Phase 4 M5 — QEMU integration test for btrfs snapshots/rollback.

Boots the M5 Core image (M4 image + sysroot-linked dracdisk with the
snapshot subcommands) in QEMU with a second virtio-blk drive, and
exercises snapshots on it over the serial console.

Scenarios:
  snapshot         fresh 256 MB drive: guard negatives (snapshot of a
                   plain dir, delete/rollback without --force, list on
                   non-btrfs, create onto an existing dest); snapshot
                   create (writable + --readonly) + dracdisk list and
                   `btrfs subvolume list` cross-check; modify the live
                   root, rollback, state file + `btrfs subvolume
                   get-default` cross-check, plain remount shows the
                   OLD sentinel; mounted-delete guard + delete of the
                   unmounted root and the read-only snapshot
  snapshot-persist 256 MB drive, two boots: boot1 snapshot + modify +
                   rollback; boot2 plain mount shows the OLD sentinel
                   (rollback survives a reboot), get-default still
                   snap1, list shows both subvolumes

Usage:
  test-m5-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
import socket
import subprocess
import sys
import time

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)
Guest = phase2.Guest
Check = phase2.Check
login_as = phase2.login_as
poweroff_via_sigterm = phase2.poweroff_via_sigterm
QEMU = phase2.QEMU
KERNEL = phase2.KERNEL
SOCK = phase2.SOCK

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m5-6.18.65-dracos.cpio.gz"
)
DRIVE_DIR = os.path.expanduser("~/dracos/build/phase4")
DRIVE_PATH = os.path.join(DRIVE_DIR, "m5-test-drive.img")


class DriveGuest(Guest):
    """Guest with one extra virtio-blk drive (the M4 test disk)."""

    def __init__(self, initrd, log_path, drive_path):
        super().__init__(initrd, log_path)
        self.drive_path = drive_path

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
            "-drive", f"file={self.drive_path},format=raw,if=virtio",
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(SOCK)
                self.sock = s
                self.sock.setblocking(False)
                return True
            except OSError:
                time.sleep(0.2)
        return False


def make_drive(mb):
    """Create a fresh zeroed test-drive image of `mb` MiB."""
    subprocess.run(["truncate", "-s", f"{mb}M", DRIVE_PATH], check=True)
    print(f"test drive: {DRIVE_PATH} ({mb} MiB)", flush=True)


def wait_prompt(guest, timeout=10):
    """Wait until the shell is quiescent at a fresh prompt before sending.

    RACE (found 2026-11-25, M3b/M3c runs): the driver sent a command
    immediately after an expect() matched, and the bytes in the window
    before dracsh re-entered read_line were dropped. Waiting for the
    prompt in the buffer tail closes it: by the time the prompt is
    visible, the shell is blocked in read() waiting for input.
    """
    end = time.time() + timeout
    while time.time() < end:
        guest._drain()
        tail = guest.buf[-40:].decode(errors="replace")
        if tail.endswith("dracos# ") or tail.endswith("dracos$ "):
            return True
        time.sleep(0.2)
        guest._pump(0.2)
    return False


def send_cmd(guest, text):
    """Send one command line, waiting for the prompt first (see above)."""
    wait_prompt(guest)
    guest.send(text)


def poweroff(guest, chk):
    """poweroff_via_sigterm, waiting for the prompt first (same race)."""
    wait_prompt(guest)
    poweroff_via_sigterm(guest, chk)


def run_rc(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for RC=0 on its own line."""
    send_cmd(guest, f"{cmd}; echo RC=$?\n")
    ok = guest.expect(r"RC=0\r\n", timeout=timeout)
    chk.record(name, ok)
    return ok


def run_rc_fail(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for a NON-zero RC (guard refuses)."""
    send_cmd(guest, f"{cmd}; echo RC=$?\n")
    ok = guest.expect(r"RC=[1-9][0-9]*\r\n", timeout=timeout)
    chk.record(name, ok)
    return ok


def boot_and_login_root(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="ROOT_OK"):
        return False
    # Storage + crypt tools live in /sbin + /usr/sbin, outside the login PATH.
    send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
    return True


def make_keyfile(guest, chk, path="/tmp/luks.key", content="test-passphrase-42"):
    """Create the test passphrase file with mode 0600 (dracdisk refuses
    a key file readable by group/other)."""
    run_rc(guest, chk,
           f"printf '{content}' > {path} && chmod 600 {path}",
           f"key file {path} created (0600)")


def scenario_snapshot(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "ls -l /dev/vda\n")
    chk.record("/dev/vda node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/vda", timeout=30))
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda",
           "mkfs.btrfs on vda", timeout=120)
    run_rc(guest, chk, "mkdir -p /mnt/data && mount -t btrfs /dev/vda /mnt/data",
           "mount btrfs on /mnt/data")
    run_rc(guest, chk, "btrfs subvolume create /mnt/data/root",
           "btrfs subvolume create root")
    send_cmd(guest, "echo OLD-SENTINEL-42 > /mnt/data/root/sentinel.txt; cat /mnt/data/root/sentinel.txt\n")
    chk.record("sentinel written in root subvolume",
               guest.expect(r"OLD-SENTINEL-42", timeout=30))
    # --- guard negatives (no subvolume is created or deleted) ---
    run_rc(guest, chk, "mkdir -p /mnt/data/plain",
           "plain dir created for the guard test")
    run_rc_fail(guest, chk,
                "dracdisk snapshot create /mnt/data/plain /mnt/data/snapX",
                "guard: snapshot of a plain dir (not a subvolume) refuses")
    run_rc_fail(guest, chk,
                "dracdisk snapshot delete /mnt/data/root",
                "guard: snapshot delete without --force refuses")
    run_rc_fail(guest, chk,
                "dracdisk snapshot rollback /mnt/data/root",
                "guard: snapshot rollback without --force refuses")
    run_rc_fail(guest, chk,
                "dracdisk snapshot list /tmp",
                "guard: snapshot list on non-btrfs refuses")
    # --- create ---
    run_rc(guest, chk,
           "dracdisk snapshot create /mnt/data/root /mnt/data/snap1",
           "dracdisk snapshot create snap1")
    run_rc_fail(guest, chk,
                "dracdisk snapshot create /mnt/data/root /mnt/data/snap1",
                "guard: snapshot create onto an existing dest refuses")
    run_rc(guest, chk,
           "dracdisk snapshot create /mnt/data/root /mnt/data/snap-ro --readonly",
           "dracdisk snapshot create snap-ro (read-only)")
    # Behavioural proof the snapshot is read-only, independent of the
    # flags bit dracdisk reports: a write into it must fail (EROFS).
    run_rc_fail(guest, chk,
                "echo probe > /mnt/data/snap-ro/probe.txt",
                "guard: write into a read-only snapshot fails")
    # --- list (ours) + list (upstream) cross-check ---
    run_rc(guest, chk, "dracdisk snapshot list /mnt/data",
           "dracdisk snapshot list runs")
    chk.record("list: snap1 present",
               guest.expect(r"id [0-9]+ +snap1", timeout=30))
    chk.record("list: snap1 is a snapshot",
               guest.expect(r"snap1.*\(snapshot of", timeout=30))
    chk.record("list: snap-ro marked read-only",
               guest.expect(r"snap-ro \[readonly\]", timeout=30))
    run_rc(guest, chk, "btrfs subvolume list /mnt/data",
           "btrfs subvolume list runs (upstream cross-check)")
    chk.record("upstream list: snap1 present",
               guest.expect(r"ID [0-9]+ gen [0-9]+ top level [0-9]+ path snap1", timeout=30))
    chk.record("upstream list: snap-ro present",
               guest.expect(r"ID [0-9]+ gen [0-9]+ top level [0-9]+ path snap-ro", timeout=30))
    # --- modify the live root, then roll back to the snapshot ---
    send_cmd(guest, "echo NEW-SENTINEL-99 > /mnt/data/root/sentinel.txt; cat /mnt/data/root/sentinel.txt\n")
    chk.record("live root modified to NEW sentinel",
               guest.expect(r"NEW-SENTINEL-99", timeout=30))
    run_rc(guest, chk,
           "dracdisk snapshot rollback /mnt/data/snap1 --force",
           "dracdisk snapshot rollback to snap1")
    send_cmd(guest, "cat /etc/dracos/snapshot-state\n")
    chk.record("rollback state file records snap1",
               guest.expect(r"snapshot=snap1", timeout=30))
    chk.record("rollback state file records the subvol id",
               guest.expect(r"subvolid=[0-9]+", timeout=30))
    run_rc(guest, chk, "btrfs subvolume get-default /mnt/data",
           "btrfs subvolume get-default runs")
    chk.record("upstream get-default: snap1 is the default",
               guest.expect(r"path snap1", timeout=30))
    # --- the default now mounts as snap1: plain remount shows OLD ---
    run_rc(guest, chk, "umount /mnt/data", "umount before remount")
    run_rc(guest, chk, "mount -t btrfs /dev/vda /mnt/data",
           "plain remount (default subvolume is snap1)")
    send_cmd(guest, "cat /mnt/data/sentinel.txt\n")
    chk.record("remounted default: OLD sentinel is back (rollback works)",
               guest.expect(r"OLD-SENTINEL-42", timeout=30))
    # --- mounted-delete guard, via the top-level view ---
    run_rc(guest, chk, "umount /mnt/data", "umount snap1 view")
    run_rc(guest, chk, "mount -t btrfs -o subvolid=5 /dev/vda /mnt/data",
           "mount top-level view (subvolid=5)")
    run_rc(guest, chk,
           "mkdir -p /mnt/root2 && mount -t btrfs -o subvol=root /dev/vda /mnt/root2",
           "mount root subvolume separately at /mnt/root2")
    run_rc_fail(guest, chk,
                "dracdisk snapshot delete /mnt/data/root --force",
                "guard: delete of a mounted subvolume refuses")
    run_rc(guest, chk, "umount /mnt/root2", "umount /mnt/root2")
    run_rc(guest, chk,
           "dracdisk snapshot delete /mnt/data/root --force",
           "dracdisk snapshot delete root (unmounted)")
    run_rc(guest, chk,
           "dracdisk snapshot delete /mnt/data/snap-ro --force",
           "dracdisk snapshot delete snap-ro (read-only snapshot)")
    run_rc(guest, chk, "dracdisk snapshot list /mnt/data",
           "dracdisk snapshot list after deletes")
    chk.record("list after deletes: snap1 still present",
               guest.expect(r"id [0-9]+ +snap1", timeout=30))
    poweroff(guest, chk)


def scenario_snapshot_persist_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda",
           "persist boot1: mkfs.btrfs", timeout=120)
    run_rc(guest, chk, "mkdir -p /mnt/data && mount -t btrfs /dev/vda /mnt/data",
           "persist boot1: mount btrfs")
    run_rc(guest, chk, "btrfs subvolume create /mnt/data/root",
           "persist boot1: subvolume create root")
    send_cmd(guest, "echo OLD-SENTINEL-42 > /mnt/data/root/sentinel.txt\n")
    run_rc(guest, chk,
           "dracdisk snapshot create /mnt/data/root /mnt/data/snap1",
           "persist boot1: snapshot create snap1")
    send_cmd(guest, "echo NEW-SENTINEL-99 > /mnt/data/root/sentinel.txt; cat /mnt/data/root/sentinel.txt\n")
    chk.record("persist boot1: live root modified to NEW",
               guest.expect(r"NEW-SENTINEL-99", timeout=30))
    run_rc(guest, chk,
           "dracdisk snapshot rollback /mnt/data/snap1 --force",
           "persist boot1: rollback to snap1")
    send_cmd(guest, "cat /etc/dracos/snapshot-state\n")
    chk.record("persist boot1: state file records snap1",
               guest.expect(r"snapshot=snap1", timeout=30))
    poweroff(guest, chk)


def scenario_snapshot_persist_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    # Plain mount: the default subvolume is snap1 after boot1's
    # rollback, so the mountpoint shows the snapshot's content.
    run_rc(guest, chk, "mkdir -p /mnt/data && mount -t btrfs /dev/vda /mnt/data",
           "persist boot2: plain mount after reboot")
    send_cmd(guest, "cat /mnt/data/sentinel.txt\n")
    chk.record("persist boot2: OLD sentinel is back after reboot",
               guest.expect(r"OLD-SENTINEL-42", timeout=30))
    run_rc(guest, chk, "umount /mnt/data", "persist boot2: umount")
    run_rc(guest, chk, "mount -t btrfs -o subvolid=5 /dev/vda /mnt/data",
           "persist boot2: mount top-level view")
    run_rc(guest, chk, "btrfs subvolume get-default /mnt/data",
           "persist boot2: get-default runs")
    chk.record("persist boot2: default is still snap1 after reboot",
               guest.expect(r"path snap1", timeout=30))
    run_rc(guest, chk, "dracdisk snapshot list /mnt/data",
           "persist boot2: dracdisk list on the top level")
    chk.record("persist boot2: snap1 listed",
               guest.expect(r"id [0-9]+ +snap1", timeout=30))
    chk.record("persist boot2: root listed (not deleted by the rollback)",
               guest.expect(r"id [0-9]+ +root", timeout=30))
    poweroff(guest, chk)

SCENARIOS = {
    "snapshot": "single-boot snapshot create/list/rollback/delete suite",
    "snapshot-persist": "two-boot rollback-survives-reboot suite",
}


def run_one(initrd, logdir, stamp, tag, scenario_fn, drive_mb=None):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    if drive_mb is not None:
        make_drive(drive_mb)
    log_path = os.path.join(logdir, f"m5-{tag}-{stamp}.serial.log")
    print(f"=== {tag} started {stamp} UTC ===", flush=True)
    print(f"initrd: {initrd}", flush=True)
    print(f"serial log: {log_path}", flush=True)
    guest = DriveGuest(initrd, log_path, DRIVE_PATH)
    chk = Check()
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            chk.record("QEMU start", False)
            return chk
        scenario_fn(guest, chk)
    finally:
        guest.stop()
    return chk


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="snapshot",
                    choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase4/logs"))
    args = ap.parse_args()

    if not os.path.isfile(args.initrd):
        print(f"missing: {args.initrd}", file=sys.stderr)
        return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())

    if args.scenario == "snapshot":
        chk = run_one(args.initrd, args.logdir, stamp, "snapshot",
                      scenario_snapshot, drive_mb=256)
    else:
        chk1 = run_one(args.initrd, args.logdir, stamp, "spersist-boot1",
                       scenario_snapshot_persist_boot1, drive_mb=256)
        if not chk1.all_ok():
            print("snapshot-persist boot1 FAILED — not running boot2", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "spersist-boot2",
                      scenario_snapshot_persist_boot2)
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
