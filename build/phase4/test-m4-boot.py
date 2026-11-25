#!/usr/bin/env python3
"""dracOS Phase 4 M4 — QEMU integration test for LUKS2 encryption.

Boots the M4 Core image (M4c image + M3 storage tools + cryptsetup
2.8.9 + sysroot-linked dracdisk with the luks* subcommands) in QEMU
with a second virtio-blk drive, and exercises LUKS2 on it over the
serial console.

Scenarios:
  luks         fresh 256 MB drive: guard negatives (no --force, outside
               /dev, bad mapper name, close of a missing mapper,
               luksDump before format, world-readable key file);
               dracdisk luksFormat (argon2id, 64 MiB memory cost — the
               1 GiB default does not fit the 512 MB guest) + dracdisk
               luksDump (checksum verified) + cryptsetup luksDump
               cross-check; luksOpen, mkfs.ext4 on the mapped device,
               mount + write + umount, luksClose; wrong passphrase
               fails cleanly with no mapper node; reopen, sentinel
               intact, close, poweroff
  luks-persist 256 MB drive, two boots: boot1 format + open + mkfs +
               write sentinel + close; boot2 reopen + mount + sentinel
               intact + close (data survives a reboot)

Usage:
  test-m4-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-m4-6.18.65-dracos.cpio.gz"
)
DRIVE_DIR = os.path.expanduser("~/dracos/build/phase4")
DRIVE_PATH = os.path.join(DRIVE_DIR, "m4-test-drive.img")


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


def scenario_luks(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "ls -l /dev/vda\n")
    chk.record("/dev/vda node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/vda", timeout=30))
    send_cmd(guest, "ls -l /dev/mapper/control\n")
    # dracdev creates nodes 0660 (crw-rw----), like /dev/vda above —
    # NOT 0600 (the first run's `crw-------` pattern was wrong).
    chk.record("/dev/mapper/control exists (dracdev coldplug, dm)",
               guest.expect(r"crw-rw----.* /dev/mapper/control", timeout=30))
    # Does /dev/mapper exist yet, or does libdevmapper/cryptsetup have
    # to create it? Record the answer; mkdir unconditionally so the
    # rest of the scenario does not depend on it.
    send_cmd(guest, "[ -d /dev/mapper ] && echo MAPPER-DIR-EXISTS || echo MAPPER-DIR-MISSING\n")
    chk.record("/dev/mapper dir state recorded",
               guest.expect(r"MAPPER-DIR-(EXISTS|MISSING)", timeout=30))
    send_cmd(guest, "mkdir -p /dev/mapper\n")
    send_cmd(guest, "cryptsetup --version\n")
    chk.record("cryptsetup 2.8.9 in the image",
               guest.expect(r"cryptsetup 2\.8\.9", timeout=30))
    # --- guard negatives (no tool may run, nothing may be formatted) ---
    run_rc_fail(guest, chk, "dracdisk luksFormat /dev/vda",
                "guard: luksFormat without --force refuses")
    run_rc_fail(guest, chk, "dracdisk luksFormat /tmp/evil.img --force",
                "guard: luksFormat outside /dev refuses")
    run_rc_fail(guest, chk, "dracdisk luksOpen /dev/vda ../evil --key-file /tmp/luks.key",
                "guard: luksOpen with a bad mapper name refuses")
    run_rc_fail(guest, chk, "dracdisk luksClose nosuchvol",
                "guard: luksClose of a missing mapper refuses")
    run_rc_fail(guest, chk, "dracdisk luksDump /dev/vda",
                "guard: luksDump on a non-LUKS device refuses")
    # --- key file ---
    make_keyfile(guest, chk)
    send_cmd(guest, "chmod 644 /tmp/luks.key\n")
    run_rc_fail(guest, chk,
                "dracdisk luksFormat /dev/vda --force --key-file /tmp/luks.key",
                "guard: world-readable key file refuses")
    send_cmd(guest, "chmod 600 /tmp/luks.key\n")
    # --- format ---
    # Argon2id's default memory cost is 1 GiB, which does not fit the
    # 512 MB guest: use 64 MiB + 1 CPU for the test volume (the
    # production default is unchanged — dracdisk only passes what it
    # is told). Generous timeout: argon2id + keyslot area writes.
    run_rc(guest, chk,
           "dracdisk luksFormat /dev/vda --force --key-file /tmp/luks.key "
           "--label dracos-test --pbkdf-memory 65536 --pbkdf-parallel 1",
           "dracdisk luksFormat LUKS2 on vda", timeout=180)
    # --- dump (ours) + dump (upstream) cross-check ---
    # Run the dump through run_rc (not a bare send_cmd + expect):
    # the RC=0 expect guarantees the command finished and ALL its
    # output is in the buffer before the content expects run. The
    # first luks run showed the bare form racing: the "Version: 2"
    # expect timed out after 30 s while the later content expects
    # passed on the same output block (the dump line was processed
    # late by dracsh — same input-window race as the M3b wait_prompt
    # finding, in a new guise).
    run_rc(guest, chk, "dracdisk luksDump /dev/vda",
           "dracdisk luksDump runs")
    chk.record("luksDump: version 2",
               guest.expect(r"Version: +2", timeout=30))
    chk.record("luksDump: label dracos-test",
               guest.expect(r"Label: +dracos-test", timeout=30))
    chk.record("luksDump: checksum sha256 verified",
               guest.expect(r"Checksum: +sha256 \(verified\)", timeout=30))
    chk.record("luksDump: aes-xts-plain64 segment",
               guest.expect(r"encryption +aes-xts-plain64", timeout=30))
    chk.record("luksDump: argon2id keyslot",
               guest.expect(r"kdf +argon2id", timeout=30))
    run_rc(guest, chk, "cryptsetup isLuks /dev/vda",
           "cryptsetup isLuks agrees (upstream cross-check)")
    send_cmd(guest, "cryptsetup luksDump /dev/vda\n")
    chk.record("upstream luksDump: cipher aes-xts-plain64",
               guest.expect(r"cipher: +aes-xts-plain64", timeout=30))
    chk.record("upstream luksDump: 512-bit key",
               guest.expect(r"Key: +512 bits", timeout=30))
    # --- open + use ---
    run_rc(guest, chk,
           "dracdisk luksOpen /dev/vda testvol --key-file /tmp/luks.key",
           "dracdisk luksOpen testvol")
    # /dev/mapper/<name> is EITHER a real node (brw-------, libdevmapper
    # mknod) OR a symlink to /dev/dm-N (libdevmapper's no-udev fallback
    # when dracdev's hotplug already created /dev/dm-0) — which form
    # appears is a race between dracdev's netlink hotplug and
    # libdevmapper's node creation (run 1: node, run 2: symlink). Both
    # forms are usable block devices, so assert that property with
    # `test -b` (which follows the symlink) instead of an ls pattern.
    run_rc(guest, chk, "[ -b /dev/mapper/testvol ]",
           "/dev/mapper/testvol is a block device (node or symlink)")
    # --- wrong passphrase fails cleanly (break-it) ---
    run_rc(guest, chk,
           "printf 'wrong-passphrase' > /tmp/wrong.key && chmod 600 /tmp/wrong.key",
           "wrong key file created (0600)")
    run_rc_fail(guest, chk,
                "dracdisk luksOpen /dev/vda testvol2 --key-file /tmp/wrong.key",
                "wrong passphrase: luksOpen fails", timeout=120)
    send_cmd(guest, "ls /dev/mapper/testvol2 2>&1\n")
    chk.record("wrong passphrase: no mapper node created",
               guest.expect(r"No such file or directory", timeout=30))
    # --- filesystem inside the LUKS volume ---
    run_rc(guest, chk, "dracdisk mkfs ext4 /dev/mapper/testvol --force",
           "mkfs ext4 inside the LUKS volume")
    run_rc(guest, chk, "dracdisk mount /dev/mapper/testvol /mnt",
           "mount LUKS volume on /mnt")
    send_cmd(guest, "echo luks-sentinel-42 > /mnt/sentinel.txt; cat /mnt/sentinel.txt\n")
    chk.record("LUKS volume: write + read back",
               guest.expect(r"luks-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "umount LUKS volume")
    run_rc(guest, chk, "dracdisk fsck /dev/mapper/testvol",
           "fsck inside the LUKS volume, clean")
    # --- close + reopen in the same boot ---
    run_rc(guest, chk, "dracdisk luksClose testvol", "dracdisk luksClose testvol")
    send_cmd(guest, "ls /dev/mapper/testvol 2>&1\n")
    chk.record("luksClose: mapper node gone",
               guest.expect(r"No such file or directory", timeout=30))
    run_rc(guest, chk,
           "dracdisk luksOpen /dev/vda testvol --key-file /tmp/luks.key",
           "reopen testvol with the same key file")
    run_rc(guest, chk, "dracdisk mount /dev/mapper/testvol /mnt",
           "mount reopened LUKS volume")
    send_cmd(guest, "cat /mnt/sentinel.txt\n")
    chk.record("reopened volume: sentinel intact",
               guest.expect(r"luks-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "umount reopened volume")
    run_rc(guest, chk, "dracdisk luksClose testvol", "close reopened volume")
    poweroff(guest, chk)


def scenario_luks_persist_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    make_keyfile(guest, chk)
    send_cmd(guest, "mkdir -p /dev/mapper\n")
    run_rc(guest, chk,
           "dracdisk luksFormat /dev/vda --force --key-file /tmp/luks.key "
           "--label dracos-persist --pbkdf-memory 65536 --pbkdf-parallel 1",
           "persist boot1: luksFormat", timeout=180)
    run_rc(guest, chk,
           "dracdisk luksOpen /dev/vda persistvol --key-file /tmp/luks.key",
           "persist boot1: luksOpen")
    run_rc(guest, chk, "dracdisk mkfs ext4 /dev/mapper/persistvol --force",
           "persist boot1: mkfs ext4 inside")
    run_rc(guest, chk, "dracdisk mount /dev/mapper/persistvol /mnt",
           "persist boot1: mount")
    send_cmd(guest, "echo persist-sentinel-42 > /mnt/sentinel.txt; cat /mnt/sentinel.txt\n")
    chk.record("persist boot1: sentinel written",
               guest.expect(r"persist-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk umount /mnt", "persist boot1: umount")
    run_rc(guest, chk, "dracdisk luksClose persistvol", "persist boot1: luksClose")
    poweroff(guest, chk)


def scenario_luks_persist_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    make_keyfile(guest, chk)
    send_cmd(guest, "mkdir -p /dev/mapper\n")
    run_rc(guest, chk,
           "dracdisk luksOpen /dev/vda persistvol --key-file /tmp/luks.key",
           "persist boot2: luksOpen after reboot")
    run_rc(guest, chk, "dracdisk mount /dev/mapper/persistvol /mnt",
           "persist boot2: mount")
    send_cmd(guest, "cat /mnt/sentinel.txt\n")
    chk.record("persist boot2: sentinel intact after reboot",
               guest.expect(r"persist-sentinel-42", timeout=30))
    run_rc(guest, chk, "dracdisk fsck /dev/mapper/persistvol",
           "persist boot2: fsck clean")
    run_rc(guest, chk, "dracdisk umount /mnt", "persist boot2: umount")
    run_rc(guest, chk, "dracdisk luksClose persistvol", "persist boot2: luksClose")
    poweroff(guest, chk)


SCENARIOS = {
    "luks": "single-boot LUKS2 format/dump/open/close + wrong-passphrase suite",
    "luks-persist": "two-boot LUKS2 data-survives-reboot suite",
}


def run_one(initrd, logdir, stamp, tag, scenario_fn, drive_mb=None):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    if drive_mb is not None:
        make_drive(drive_mb)
    log_path = os.path.join(logdir, f"m4-{tag}-{stamp}.serial.log")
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
    ap.add_argument("--scenario", default="luks",
                    choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase4/logs"))
    args = ap.parse_args()

    if not os.path.isfile(args.initrd):
        print(f"missing: {args.initrd}", file=sys.stderr)
        return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())

    if args.scenario == "luks":
        chk = run_one(args.initrd, args.logdir, stamp, "luks",
                      scenario_luks, drive_mb=256)
    else:
        chk1 = run_one(args.initrd, args.logdir, stamp, "lpersist-boot1",
                       scenario_luks_persist_boot1, drive_mb=256)
        if not chk1.all_ok():
            print("luks-persist boot1 FAILED — not running boot2", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "lpersist-boot2",
                      scenario_luks_persist_boot2)
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
