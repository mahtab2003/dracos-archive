#!/usr/bin/env python3
"""dracOS Phase 4 M3c — QEMU integration test for the storage tools.

Boots the M3c Core image (M4c image + e2fsprogs/util-linux/btrfs-progs/
dosfstools/xfsprogs from M3 + sysroot-linked dracdisk) in QEMU with a
second virtio-blk drive, and exercises the tools on it over the serial
console.

Scenarios:
  storage  fresh 256 MB drive: dracdisk list/info sees vda; mkfs.ext4 +
           mount + write + read + df + umount + e2fsck clean; wipefs,
           mkfs.btrfs + mount + write + read + umount; wipefs, mkfs.vfat
           + mount + write + read + umount + fsck.fat clean
  resize   128 MB drive: mkfs.ext4 + mount + write sentinel + umount +
           e2fsck clean, poweroff; host grows the image to 256 MB;
           second boot: blockdev sees 256 MB, resize2fs grows the fs,
           sentinel file intact, block count 65536, e2fsck clean

Usage:
  test-m3c-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-m3c-6.18.65-dracos.cpio.gz"
)
DRIVE_DIR = os.path.expanduser("~/dracos/build/phase4")
DRIVE_PATH = os.path.join(DRIVE_DIR, "m3c-test-drive.img")


class DriveGuest(Guest):
    """Guest with one extra virtio-blk drive (the M3c test disk)."""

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


def grow_drive(mb):
    subprocess.run(["truncate", "-s", f"{mb}M", DRIVE_PATH], check=True)
    print(f"test drive grown to {mb} MiB", flush=True)


def wait_prompt(guest, timeout=10):
    """Wait until the shell is quiescent at a fresh prompt before sending.

    RACE (found 2026-11-25, first M3c storage run): the driver sent
    `blkid /dev/vda` immediately after an expect() matched, and only
    `blkid /` reached dracsh's line editor — the `dev/vda\\n` bytes were
    lost, so the later `kill -TERM 1` completed the same line
    (`blkid /kill -TERM 1`) and the poweroff never happened. The expect
    returns as soon as the matched output appears, which is BEFORE
    dracsh has printed the next prompt and re-entered read_line; input
    arriving in that window can be dropped (same class as the M4b
    pasted-lines bug, whose KeyParser fix did not close this window).
    Waiting for the prompt in the buffer tail closes it: by the time the
    prompt is visible, the shell is blocked in read() waiting for input.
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
    # Storage tools live in /sbin + /usr/sbin, outside the login PATH.
    send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
    return True


def scenario_storage(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "ls -l /dev/vda\n")
    # Require the block-device listing line (brw-rw----): the bare name
    # also appears in the echoed command line and would false-match.
    chk.record("/dev/vda node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/vda", timeout=30))
    send_cmd(guest, "dracdisk list\n")
    chk.record("dracdisk list sees vda",
               guest.expect(r"vda", timeout=30))
    send_cmd(guest, "dracdisk info vda\n")
    chk.record("dracdisk info vda: 524288 sectors (256 MiB)",
               guest.expect(r"524288", timeout=30))
    # --- ext4 ---
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda", "mkfs.ext4 on vda")
    run_rc(guest, chk, "mount /dev/vda /mnt", "mount ext4 on /mnt")
    send_cmd(guest, "echo hello-ext4 > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("ext4 write + read back",
               guest.expect(r"hello-ext4", timeout=30))
    send_cmd(guest, "df /mnt\n")
    chk.record("df shows /dev/vda mounted",
               guest.expect(r"/dev/vda", timeout=30))
    run_rc(guest, chk, "umount /mnt", "umount ext4")
    run_rc(guest, chk, "e2fsck -fn /dev/vda", "e2fsck clean after ext4 use")
    # --- btrfs ---
    run_rc(guest, chk, "wipefs -a /dev/vda", "wipefs clears ext4 signature")
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda", "mkfs.btrfs on vda")
    run_rc(guest, chk, "mount /dev/vda /mnt", "mount btrfs on /mnt")
    send_cmd(guest, "echo hello-btrfs > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("btrfs write + read back",
               guest.expect(r"hello-btrfs", timeout=30))
    send_cmd(guest, "btrfs filesystem show /dev/vda\n")
    chk.record("btrfs filesystem show lists the device",
               guest.expect(r"devid", timeout=30))
    run_rc(guest, chk, "umount /mnt", "umount btrfs")
    # --- vfat ---
    run_rc(guest, chk, "wipefs -a /dev/vda", "wipefs clears btrfs signature")
    run_rc(guest, chk, "mkfs.vfat /dev/vda", "mkfs.vfat on vda")
    run_rc(guest, chk, "mount /dev/vda /mnt", "mount vfat on /mnt")
    send_cmd(guest, "echo hello-vfat > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("vfat write + read back",
               guest.expect(r"hello-vfat", timeout=30))
    run_rc(guest, chk, "umount /mnt", "umount vfat")
    run_rc(guest, chk, "fsck.fat -n /dev/vda", "fsck.fat clean after vfat use")
    send_cmd(guest, "blkid /dev/vda\n")
    chk.record("blkid reports vfat after final format",
               guest.expect(r'TYPE="vfat"', timeout=30))
    poweroff(guest, chk)


def scenario_resize_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda", "resize boot1: mkfs.ext4")
    run_rc(guest, chk, "mount /dev/vda /mnt", "resize boot1: mount")
    send_cmd(guest, "echo resize-sentinel-42 > /mnt/sentinel.txt; cat /mnt/sentinel.txt\n")
    chk.record("resize boot1: sentinel written",
               guest.expect(r"resize-sentinel-42", timeout=30))
    run_rc(guest, chk, "umount /mnt", "resize boot1: umount")
    run_rc(guest, chk, "e2fsck -fn /dev/vda", "resize boot1: e2fsck clean")
    poweroff(guest, chk)


def scenario_resize_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "blockdev --getsize64 /dev/vda\n")
    chk.record("resize boot2: blockdev sees 256 MiB (268435456 bytes)",
               guest.expect(r"268435456", timeout=30))
    # resize2fs refuses ("Please run 'e2fsck -f /dev/vda' first") until a
    # forced fsck has run: the fs was mounted twice since its last check
    # (Mount count 2; e2fsck -f resets it to 0). This is upstream
    # behaviour, verified on the host with the same sysroot tools
    # (e2fsck -fy exit 0 -> resize2fs grows to 262144 blocks). -fy, not
    # -f: a plain -f refuses outright when stdin is not a terminal
    # ("need terminal for interactive repairs"), and -fy answers any
    # repair prompt instead of hanging the driver.
    run_rc(guest, chk, "e2fsck -fy /dev/vda",
           "resize boot2: e2fsck -f before resize")
    run_rc(guest, chk, "resize2fs /dev/vda", "resize boot2: resize2fs grows fs")
    send_cmd(guest, "dumpe2fs -h /dev/vda 2>/dev/null | grep 'Block count'\n")
    # mkfs.ext4 chose 1 KiB blocks for the 128 MiB fs (Block size 1024,
    # verified on the host), so 256 MiB = 262144 blocks — NOT 65536,
    # which wrongly assumed 4 KiB blocks (fixed 2026-11-25).
    chk.record("resize boot2: block count is 262144 (256 MiB / 1 KiB)",
               guest.expect(r"Block count: +262144", timeout=30))
    run_rc(guest, chk, "mount /dev/vda /mnt", "resize boot2: mount grown fs")
    send_cmd(guest, "cat /mnt/sentinel.txt\n")
    chk.record("resize boot2: sentinel file intact after grow",
               guest.expect(r"resize-sentinel-42", timeout=30))
    run_rc(guest, chk, "umount /mnt", "resize boot2: umount")
    run_rc(guest, chk, "e2fsck -fn /dev/vda", "resize boot2: e2fsck clean")
    poweroff(guest, chk)


def scenario_wrappers(guest, chk):
    """dracdisk wrapper subcommands on a fresh 256 MB drive, plus the
    safety guard's negatives (each must fail with a non-zero RC and
    must NOT format/mount anything)."""
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "ls -l /dev/vda\n")
    chk.record("/dev/vda node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/vda", timeout=30))
    # --- guard negatives (no tool may run) ---
    run_rc_fail(guest, chk, "dracdisk mkfs ext4 /dev/vda",
                "guard: mkfs without --force refuses")
    run_rc_fail(guest, chk, "dracdisk mkfs ext4 /tmp/evil.img --force",
                "guard: mkfs outside /dev refuses")
    run_rc_fail(guest, chk, "dracdisk mkfs zfs /dev/vda --force",
                "guard: mkfs unknown type refuses")
    run_rc_fail(guest, chk, "dracdisk fsck /dev/vda",
                "guard: fsck with no signature refuses")
    # --- ext4 via the wrappers ---
    run_rc(guest, chk, "dracdisk mkfs ext4 /dev/vda --force --label wrapper",
           "wrappers: mkfs ext4 --force")
    run_rc(guest, chk, "dracdisk mount /dev/vda /mnt",
           "wrappers: mount ext4")
    send_cmd(guest, "echo hello-wrapper > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("wrappers: ext4 write + read back",
               guest.expect(r"hello-wrapper", timeout=30))
    run_rc_fail(guest, chk, "dracdisk mkfs ext4 /dev/vda --force",
                "guard: mkfs on a mounted fs refuses")
    run_rc_fail(guest, chk, "dracdisk mount /dev/vda /mnt",
                "guard: mount of an already-mounted device refuses")
    run_rc(guest, chk, "dracdisk umount /mnt", "wrappers: umount ext4")
    run_rc_fail(guest, chk, "dracdisk umount /mnt",
                "guard: umount of a non-mounted dir refuses")
    run_rc(guest, chk, "dracdisk fsck /dev/vda",
           "wrappers: fsck detects ext4 via blkid, clean")
    run_rc(guest, chk, "dracdisk fsck /dev/vda --type ext4 --repair",
           "wrappers: fsck --repair on clean ext4")
    # --- btrfs via the wrappers ---
    run_rc(guest, chk, "wipefs -a /dev/vda", "wrappers: wipefs clears ext4")
    run_rc(guest, chk, "dracdisk mkfs btrfs /dev/vda --force",
           "wrappers: mkfs btrfs --force")
    run_rc(guest, chk, "dracdisk mount /dev/vda /mnt",
           "wrappers: mount btrfs")
    send_cmd(guest, "echo hello-btrfs-w > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("wrappers: btrfs write + read back",
               guest.expect(r"hello-btrfs-w", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "wrappers: umount btrfs")
    run_rc(guest, chk, "dracdisk fsck /dev/vda --type btrfs",
           "wrappers: fsck btrfs check clean")
    # --- vfat via the wrappers ---
    run_rc(guest, chk, "wipefs -a /dev/vda", "wrappers: wipefs clears btrfs")
    run_rc(guest, chk, "dracdisk mkfs vfat /dev/vda --force",
           "wrappers: mkfs vfat --force")
    run_rc(guest, chk, "dracdisk mount /dev/vda /mnt",
           "wrappers: mount vfat")
    send_cmd(guest, "echo hello-vfat-w > /mnt/test.txt; cat /mnt/test.txt\n")
    chk.record("wrappers: vfat write + read back",
               guest.expect(r"hello-vfat-w", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "wrappers: umount vfat")
    run_rc(guest, chk, "dracdisk fsck /dev/vda",
           "wrappers: fsck detects vfat via blkid, clean")
    poweroff(guest, chk)


def scenario_wrappers_resize_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "dracdisk mkfs ext4 /dev/vda --force",
           "wresize boot1: dracdisk mkfs ext4")
    run_rc(guest, chk, "dracdisk mount /dev/vda /mnt",
           "wresize boot1: dracdisk mount")
    send_cmd(guest, "echo wresize-sentinel-42 > /mnt/sentinel.txt; cat /mnt/sentinel.txt\n")
    chk.record("wresize boot1: sentinel written",
               guest.expect(r"wresize-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "wresize boot1: dracdisk umount")
    run_rc(guest, chk, "dracdisk fsck /dev/vda", "wresize boot1: dracdisk fsck clean")
    poweroff(guest, chk)


def scenario_wrappers_resize_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "blockdev --getsize64 /dev/vda\n")
    chk.record("wresize boot2: blockdev sees 256 MiB (268435456 bytes)",
               guest.expect(r"268435456", timeout=30))
    # Same upstream precondition as M3b: resize2fs wants a forced fsck
    # first (Mount count 2); dracdisk fsck --repair is the wrapper for it.
    run_rc(guest, chk, "dracdisk fsck /dev/vda --type ext4 --repair",
           "wresize boot2: dracdisk fsck --repair before resize")
    run_rc(guest, chk, "dracdisk resize /dev/vda --type ext4",
           "wresize boot2: dracdisk resize grows fs")
    send_cmd(guest, "dumpe2fs -h /dev/vda 2>/dev/null | grep 'Block count'\n")
    chk.record("wresize boot2: block count is 262144 (256 MiB / 1 KiB)",
               guest.expect(r"Block count: +262144", timeout=30))
    run_rc(guest, chk, "dracdisk mount /dev/vda /mnt",
           "wresize boot2: dracdisk mount grown fs")
    send_cmd(guest, "cat /mnt/sentinel.txt\n")
    chk.record("wresize boot2: sentinel file intact after grow",
               guest.expect(r"wresize-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "wresize boot2: dracdisk umount")
    run_rc(guest, chk, "dracdisk fsck /dev/vda",
           "wresize boot2: dracdisk fsck clean")
    poweroff(guest, chk)


SCENARIOS = {
    "storage": "single-boot ext4/btrfs/vfat suite",
    "resize": "two-boot resize2fs grow suite",
    "wrappers": "single-boot dracdisk mkfs/mount/fsck + guard suite",
    "wrappers-resize": "two-boot dracdisk resize grow suite",
}


def run_one(initrd, logdir, stamp, tag, scenario_fn, drive_mb=None,
            grow_mb=None):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    if drive_mb is not None:
        make_drive(drive_mb)
    if grow_mb is not None:
        grow_drive(grow_mb)
    log_path = os.path.join(logdir, f"m3c-{tag}-{stamp}.serial.log")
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
    ap.add_argument("--scenario", default="storage",
                    choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase4/logs"))
    args = ap.parse_args()

    if not os.path.isfile(args.initrd):
        print(f"missing: {args.initrd}", file=sys.stderr)
        return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())

    if args.scenario == "storage":
        chk = run_one(args.initrd, args.logdir, stamp, "storage",
                      scenario_storage, drive_mb=256)
    elif args.scenario == "wrappers":
        chk = run_one(args.initrd, args.logdir, stamp, "wrappers",
                      scenario_wrappers, drive_mb=256)
    elif args.scenario == "wrappers-resize":
        chk1 = run_one(args.initrd, args.logdir, stamp, "wresize-boot1",
                       scenario_wrappers_resize_boot1, drive_mb=128)
        if not chk1.all_ok():
            print("wresize boot1 FAILED — not growing the drive", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "wresize-boot2",
                      scenario_wrappers_resize_boot2, grow_mb=256)
    else:
        chk1 = run_one(args.initrd, args.logdir, stamp, "resize-boot1",
                       scenario_resize_boot1, drive_mb=128)
        if not chk1.all_ok():
            print("resize boot1 FAILED — not growing the drive", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "resize-boot2",
                      scenario_resize_boot2, grow_mb=256)
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
