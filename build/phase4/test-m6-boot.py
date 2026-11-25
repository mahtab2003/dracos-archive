#!/usr/bin/env python3
"""dracOS Phase 4 M6 — QEMU integration test for quotas + zram.

Boots the M6 Core image (M5 image + sysroot-linked dracdisk with the
quota/zram subcommands + zram.service) in QEMU with a second
virtio-blk drive, and exercises quotas and zram over the serial
console.

Scenarios:
  quota          single boot: zram.service already ran at boot
                 (status shows 256M swap active; re-setup refuses);
                 zram off/on cycle; ext4 quotas on a 256 MB drive
                 (mkfs.ext4 -O quota, mount -o usrquota,grpquota,
                 set/report, EDQUOT enforcement for user drac,
                 off/on cycle re-enables via the remount path and
                 preserves limits); external-file fallback on a
                 plain mkfs.ext4 (no -O quota)
  quota-persist  two boots: boot1 sets a user limit and writes as
                 drac; boot2 mounts with usrquota and reports the
                 same limits + usage (limits survive a reboot)

Usage:
  test-m6-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-m6-6.18.65-dracos.cpio.gz"
)
DRIVE_DIR = os.path.expanduser("~/dracos/build/phase4")
DRIVE_PATH = os.path.join(DRIVE_DIR, "m6-test-drive.img")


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
    """Send one command line, waiting for the prompt first (see above).

    Then verify the line actually reached the shell: dracsh echoes
    input, so the tail of the command must appear in the buffer. If
    it does not within 3 s, the line was lost to the dracsh
    input-window race (Phase 3 debt — the first M6 run lost the
    external-scenario mount line this way, cascading the whole
    scenario) — wait for a fresh prompt and resend once.
    """
    wait_prompt(guest)
    mark = len(guest.buf)
    guest.send(text)
    tail = text.rstrip("\n")[-25:]
    end = time.time() + 3
    while time.time() < end:
        guest._drain()
        if tail.encode() in guest.buf[mark:]:
            return
        time.sleep(0.2)
        guest._pump(0.2)
    print("send_cmd: echo missing, resending once", flush=True)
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


def scenario_zram(guest, chk):
    """zram.service ran at boot (50% of 512 MB = 256 MiB)."""
    run_rc(guest, chk, "dracdisk zram status", "zram status runs")
    chk.record("zram: disksize 256 MiB from the boot service",
               guest.expect(r"disksize +268435456 bytes", timeout=30))
    chk.record("zram: default algorithm is lzo-rle (kernel default)",
               guest.expect(r"\[lzo-rle\]", timeout=30))
    chk.record("zram: swap active at boot",
               guest.expect(r"swap active +yes", timeout=30))
    send_cmd(guest, "cat /proc/swaps\n")
    chk.record("/proc/swaps lists /dev/zram0",
               guest.expect(r"/dev/zram0", timeout=30))
    run_rc_fail(guest, chk, "dracdisk zram 128M",
                "guard: zram setup refuses while already configured")
    run_rc(guest, chk, "dracdisk zram off", "zram off (swapoff + reset)")
    run_rc(guest, chk, "dracdisk zram status", "zram status after off")
    chk.record("zram: disksize 0 after off",
               guest.expect(r"disksize +0 bytes", timeout=30))
    chk.record("zram: swap inactive after off",
               guest.expect(r"swap active +no", timeout=30))
    run_rc(guest, chk, "dracdisk zram 128M",
           "zram on again at 128M")
    run_rc(guest, chk, "dracdisk zram status", "zram status at 128M")
    chk.record("zram: disksize 128 MiB after re-setup",
               guest.expect(r"disksize +134217728 bytes", timeout=30))
    run_rc(guest, chk, "dracdisk zram off", "zram off again (leave clean)")


def write_as_drac(guest, chk, path, kib, name):
    """Write `kib` KiB as user drac (uid 1000); expect failure when
    the write crosses the hard limit (EDQUOT at write time — ext4
    reserves quota on delayed allocation at write_begin)."""
    run_rc_fail(
        guest, chk,
        f"su drac -c 'dd if=/dev/zero of={path} bs=1024 count={kib} conv=fsync'",
        name, timeout=120)


def quota_file_size(guest, chk, path, lo, hi, name):
    """`stat -c %s` must land in [lo, hi] bytes.

    `Guest.expect` returns only a bool, so the number is read out of
    the cumulative buffer directly: after the prompt is back, the
    stat output is the last all-digits line in the tail.
    """
    send_cmd(guest, f"stat -c %s {path}\n")
    if not wait_prompt(guest, timeout=30):
        chk.record(name, False)
        return None
    tail = guest.buf[-2000:].decode(errors="replace")
    nums = re.findall(r"(?m)^(\d+)\r?$", tail)
    if not nums:
        chk.record(name, False)
        return None
    size = int(nums[-1])
    chk.record(f"{name} (size {size} in [{lo}, {hi}])", lo <= size <= hi)
    return size


def scenario_quota_hidden(guest, chk):
    """Quotas via the hidden inodes (mkfs.ext4 -O quota)."""
    run_rc(guest, chk, "mkfs.ext4 -F -O quota /dev/vda",
           "mkfs.ext4 -O quota on vda", timeout=120)
    run_rc(guest, chk, "dumpe2fs -h /dev/vda | grep -i quota",
           "dumpe2fs shows the quota feature")
    chk.record("dumpe2fs: quota feature present",
               guest.expect(r"quota", timeout=30))
    run_rc(guest, chk,
           "mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
           "mount -o usrquota,grpquota on /mnt/q")
    send_cmd(guest, "cat /proc/mounts | grep /mnt/q\n")
    chk.record("/proc/mounts shows usrquota+grpquota",
               guest.expect(r"usrquota,grpquota|grpquota,usrquota", timeout=30))
    # --- guard negatives: unmounted device, unknown user ---
    run_rc_fail(guest, chk, "dracdisk quota on /dev/vdb",
                "guard: quota on an unmounted device refuses")
    run_rc_fail(guest, chk, "dracdisk quota set /dev/vda user no-such-user-xyz 1 2",
                "guard: quota set for an unknown user refuses")
    # --- on at mount, set, report ---
    run_rc(guest, chk, "dracdisk quota report /dev/vda",
           "quota report runs")
    chk.record("report: user quotas on",
               guest.expect(r"user quotas: on", timeout=30))
    chk.record("report: group quotas on",
               guest.expect(r"group quotas: on", timeout=30))
    run_rc(guest, chk, "dracdisk quota on /dev/vda",
           "quota on is idempotent when already on")
    run_rc(guest, chk, "dracdisk quota set /dev/vda user drac 1024 2048",
           "quota set drac: soft 1024 hard 2048 (1K units)")
    run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
           "quota report for drac runs")
    chk.record("report: drac row shows the limits",
               guest.expect(r"drac\s+1000\s+\d+\s+1024\s+2048", timeout=30))
    # --- enforcement: write 3 MiB as drac past the 2 MiB hard limit ---
    run_rc(guest, chk, "mkdir -p /mnt/q/w && chown drac /mnt/q/w",
           "write dir owned by drac")
    run_rc(guest, chk, "su drac -c id",
           "su to drac works (uid 1000)")
    chk.record("su drac reports uid 1000",
               guest.expect(r"uid=1000\(drac\)", timeout=30))
    write_as_drac(guest, chk, "/mnt/q/w/big", 3000,
                  "EDQUOT: 3 MiB write as drac past the 2 MiB hard limit fails")
    quota_file_size(guest, chk, "/mnt/q/w/big", 2_000_000, 2_097_152,
                    "EDQUOT: file capped at the hard limit")
    run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
           "quota report after the failed write")
    chk.record("report: drac usage is at the hard limit (2048 x 1K)",
               guest.expect(r"drac\s+1000\s+2048\s+1024\s+2048", timeout=30))
    # --- off: writes succeed again; on: limits are preserved ---
    run_rc(guest, chk, "dracdisk quota off /dev/vda",
           "quota off")
    run_rc(guest, chk, "dracdisk quota report /dev/vda",
           "quota report after off")
    chk.record("report: user quotas off after quota off",
               guest.expect(r"user quotas: off", timeout=30))
    run_rc(guest, chk,
           "su drac -c 'dd if=/dev/zero of=/mnt/q/w/big2 bs=1024 count=3000 conv=fsync'",
           "write past the limit succeeds while quotas are off", timeout=120)
    run_rc(guest, chk, "dracdisk quota on /dev/vda",
           "quota on again (remount cycle re-enables the hidden store)")
    run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
           "quota report after re-enable")
    chk.record("report: limits preserved across off/on (hidden inode store)",
               guest.expect(r"drac\s+1000\s+\d+\s+1024\s+2048", timeout=30))
    chk.record("report: user quotas on again",
               guest.expect(r"user quotas: on", timeout=30))
    run_rc(guest, chk, "rm /mnt/q/w/big /mnt/q/w/big2",
           "clean up the quota test files")
    run_rc(guest, chk, "umount /mnt/q", "umount /mnt/q")


def scenario_quota_external(guest, chk):
    """Quotas via the external-file Q_QUOTAON path (no -O quota)."""
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda",
           "external-file: mkfs.ext4 without -O quota", timeout=120)
    run_rc(guest, chk,
           "mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
           "external-file: mount -o usrquota,grpquota")
    run_rc(guest, chk, "dracdisk quota report /dev/vda",
           "external-file: quota report runs (quotas off at mount)")
    chk.record("external-file: user quotas off before quota on",
               guest.expect(r"user quotas: off", timeout=30))
    run_rc(guest, chk, "dracdisk quota on /dev/vda",
           "external-file: quota on (Q_QUOTAON with aquota.user)")
    run_rc(guest, chk, "ls -l /mnt/q/aquota.user /mnt/q/aquota.group",
           "external-file: quota files exist at the fs root")
    chk.record("external-file: aquota.user is 0600",
               guest.expect(r"-rw-------.*aquota\.user", timeout=30))
    run_rc(guest, chk, "dracdisk quota report /dev/vda",
           "external-file: quota report after on")
    chk.record("external-file: user quotas on",
               guest.expect(r"user quotas: on", timeout=30))
    run_rc(guest, chk, "dracdisk quota set /dev/vda user drac 1024 2048",
           "external-file: quota set drac 1024/2048")
    run_rc(guest, chk, "mkdir -p /mnt/q/w && chown drac /mnt/q/w",
           "external-file: write dir owned by drac")
    write_as_drac(guest, chk, "/mnt/q/w/big", 3000,
                  "external-file: EDQUOT enforced on the external store")
    quota_file_size(guest, chk, "/mnt/q/w/big", 2_000_000, 2_097_152,
                    "external-file: file capped at the hard limit")
    run_rc(guest, chk, "umount /mnt/q", "external-file: umount /mnt/q")


def scenario_quota(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    send_cmd(guest, "ls -l /dev/vda /dev/zram0\n")
    chk.record("/dev/vda node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/vda", timeout=30))
    chk.record("/dev/zram0 node exists (dracdev coldplug)",
               guest.expect(r"brw-rw----.* /dev/zram0", timeout=30))
    scenario_zram(guest, chk)
    scenario_quota_hidden(guest, chk)
    scenario_quota_external(guest, chk)
    poweroff(guest, chk)


def scenario_quota_persist_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "mkfs.ext4 -F -O quota /dev/vda",
           "persist boot1: mkfs.ext4 -O quota", timeout=120)
    run_rc(guest, chk,
           "mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
           "persist boot1: mount -o usrquota,grpquota")
    run_rc(guest, chk, "dracdisk quota set /dev/vda user drac 1024 2048",
           "persist boot1: quota set drac 1024/2048")
    run_rc(guest, chk, "mkdir -p /mnt/q/w && chown drac /mnt/q/w",
           "persist boot1: write dir owned by drac")
    run_rc(guest, chk,
           "su drac -c 'dd if=/dev/zero of=/mnt/q/w/keep bs=1024 count=1500 conv=fsync'",
           "persist boot1: drac writes 1500 KiB under the limit", timeout=120)
    run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
           "persist boot1: quota report")
    chk.record("persist boot1: drac usage 1500 x 1K (+1 for the dir block)",
               guest.expect(r"drac\s+1000\s+15\d\d\s+1024\s+2048", timeout=30))
    run_rc(guest, chk, "umount /mnt/q", "persist boot1: umount")
    poweroff(guest, chk)


def scenario_quota_persist_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk,
           "mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
           "persist boot2: mount -o usrquota,grpquota after reboot")
    run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
           "persist boot2: quota report")
    chk.record("persist boot2: limits survived the reboot",
               guest.expect(r"drac\s+1000\s+15\d\d\s+1024\s+2048", timeout=30))
    send_cmd(guest, "ls -l /mnt/q/w/keep\n")
    chk.record("persist boot2: the file written in boot1 is still there",
               guest.expect(r"keep", timeout=30))
    run_rc(guest, chk, "umount /mnt/q", "persist boot2: umount")
    poweroff(guest, chk)


SCENARIOS = {
    "quota": "single-boot quota + zram suite",
    "quota-persist": "two-boot quota-limits-survive-reboot suite",
}


def run_one(initrd, logdir, stamp, tag, scenario_fn, drive_mb=None):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    if drive_mb is not None:
        make_drive(drive_mb)
    log_path = os.path.join(logdir, f"m6-{tag}-{stamp}.serial.log")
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
    ap.add_argument("--scenario", default="quota",
                    choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase4/logs"))
    args = ap.parse_args()

    if not os.path.isfile(args.initrd):
        print(f"missing: {args.initrd}", file=sys.stderr)
        return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())

    if args.scenario == "quota":
        chk = run_one(args.initrd, args.logdir, stamp, "quota",
                      scenario_quota, drive_mb=256)
    else:
        chk1 = run_one(args.initrd, args.logdir, stamp, "qpersist-boot1",
                       scenario_quota_persist_boot1, drive_mb=256)
        if not chk1.all_ok():
            print("quota-persist boot1 FAILED — not running boot2", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "qpersist-boot2",
                      scenario_quota_persist_boot2)
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
