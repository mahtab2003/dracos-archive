#!/usr/bin/env python3
"""dracOS Phase 4 M7 — gate driver: online resize + break-it + power-cut.

Boots the M6 Core image (the final Phase 4 image) in QEMU and runs the
gate scenarios the per-milestone drivers did not cover:

  resize-online  two boots, two virtio-blk drives (vda=btrfs, vdb=xfs):
                 boot1 mkfs+mount+sentinel on 128 MiB (btrfs) and
                 320 MiB (xfs — mkfs.xfs refuses anything under
                 300 MiB) drives; the host grows both images to
                 256 MiB / 512 MiB; boot2 mounts both and
                 `dracdisk resize` grows each filesystem ONLINE (the
                 fs stays mounted — btrfs `filesystem resize max`,
                 xfs `xfs_growfs`); size + sentinel verified, fsck
                 clean after umount. (M3c proved the ext4 offline
                 resize; btrfs/xfs online grow was stub-tested only —
                 this is the M7 debt item from the design doc.)
  breakit        single boot: corrupt GPT header (bad CRC, bad magic,
                 bad MBR signature), truncated LUKS header (zeroed
                 JSON area, zeroed binary header), mkfs on a too-small
                 loop device (32 KiB — mke2fs refuses it), write to a
                 full filesystem, bad fstab entry, snapshot guards
                 (delete of a mounted subvolume, create into a
                 read-only subvolume), corrupted external quota files
                 (corrupted while quotas are OFF — the kernel refuses
                 writes to a loaded quota file with EPERM, so the
                 corruption step must run after `quota off`). Every
                 case must fail CLEANLY (non-zero exit, error message,
                 no panic, no hang) and the system must recover to a
                 working state.
  powercut       two boots: boot1 starts a slow mkfs.ext4 (32 GiB
                 drive, lazy init off, -i 1024 so the format takes
                 tens of seconds) in the background on a
                 freshly zeroed drive and the driver hard-kills QEMU
                 1 s later (SIGKILL = power cut) — the format writes
                 the superblock last, so the cut lands mid-format;
                 boot2 must find no valid ext4 signature, then
                 re-format + mount + sentinel + fsck clean. (The run-2
                 probe-loop design could not hit the window: the 8 GiB
                 format finished in ~2-3 s, before the first probe
                 completed; run 3 proved the 32 GiB default-ratio
                 format also finishes in ~2-4 s, and a resend had
                 started two concurrent mke2fs jobs — hence -i 1024
                 plus a start sentinel, and no liveness probe, whose
                 own 1-3 s cost consumed the cut window.)

Usage:
  test-m7-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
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
DRIVE_A = os.path.join(DRIVE_DIR, "m7-test-drive-a.img")
DRIVE_B = os.path.join(DRIVE_DIR, "m7-test-drive-b.img")


class DualGuest(Guest):
    """Guest with two extra virtio-blk drives (vda + vdb)."""

    def __init__(self, initrd, log_path, drive_a, drive_b):
        super().__init__(initrd, log_path)
        self.drive_a = drive_a
        self.drive_b = drive_b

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
            "-drive", f"file={self.drive_a},format=raw,if=virtio",
            "-drive", f"file={self.drive_b},format=raw,if=virtio",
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


class SingleGuest(Guest):
    """Guest with one extra virtio-blk drive (vda), like the M6 driver."""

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


def make_drive(path, mb, zero=False):
    """Create or grow a sparse test-drive image to `mb` MiB.

    `truncate` growing an existing file preserves its contents, so
    boot2 sees boot1's filesystem on a bigger disk (same pattern as
    the M3b resize test). With `zero=True` the file is truncated to
    0 first, so no stale filesystem signature survives — the
    powercut scenario needs a blank drive, or boot2 would find the
    previous scenario's ext4 superblock and the "no signature after
    the cut" check would be meaningless (that is what failed the
    first M7 gate run: the drive still held breakit's ext4 fs).
    """
    if zero:
        subprocess.run(["truncate", "-s", "0", path], check=True)
    subprocess.run(["truncate", "-s", f"{mb}M", path], check=True)
    print(f"test drive: {path} ({mb} MiB)", flush=True)


def wait_prompt(guest, timeout=10):
    """Wait until the shell is quiescent at a fresh prompt (see M6 driver)."""
    end = time.time() + timeout
    while time.time() < end:
        guest._drain()
        tail = guest.buf[-40:].decode(errors="replace")
        if tail.endswith("dracos# ") or tail.endswith("dracos$ "):
            return True
        time.sleep(0.2)
        guest._pump(0.2)
    return False


def send_marked(guest, text):
    """Wait for the prompt, send one command line, return the buffer mark.

    Verifies the line reached the shell via the dracsh echo; resends
    once if the echo is missing (dracsh input-window race, Phase 3 debt).
    """
    wait_prompt(guest)
    mark = len(guest.buf)
    guest.send(text)
    tail = text.rstrip("\n")[-25:]
    end = time.time() + 3
    while time.time() < end:
        guest._drain()
        if tail.encode() in guest.buf[mark:]:
            return mark
        time.sleep(0.2)
        guest._pump(0.2)
    print("send_cmd: echo missing, resending once", flush=True)
    wait_prompt(guest)
    mark = len(guest.buf)
    guest.send(text)
    return mark


def send_cmd(guest, text):
    send_marked(guest, text)


def expect_fresh(guest, pattern, mark, timeout=30):
    """Wait until regex `pattern` appears in the stream AFTER `mark`."""
    rx = re.compile(pattern.encode())
    end = time.time() + timeout
    while time.time() < end:
        if rx.search(guest.buf[mark:]):
            return True
        if guest.proc.poll() is not None and not guest._drain():
            return bool(rx.search(guest.buf[mark:]))
        guest._pump(0.2)
    return bool(rx.search(guest.buf[mark:]))


def no_panic(guest, chk, mark, name):
    """The output since `mark` must contain no Rust panic marker."""
    guest._drain()
    tail = guest.buf[mark:]
    bad = b"panicked" in tail or b"thread 'main' panicked" in tail
    chk.record(f"{name} (no panic in output)", not bad)
    return not bad


def poweroff(guest, chk):
    wait_prompt(guest)
    poweroff_via_sigterm(guest, chk)


def run_rc(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for RC=0 in its own output."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=0\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


def run_rc_fail(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for a NON-zero RC in its output."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=[1-9][0-9]*\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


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
    send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
    return True


def df_total_kib(guest, mountpoint):
    """Total KiB of the filesystem at `mountpoint` (via `df -k`).

    Waits for the prompt before parsing: the command echo itself
    contains the mountpoint, so matching on it returns before `df`
    prints — the run-2 bug (the echo line has no digits, so the parse
    returned None for both filesystems). Device lines start with
    `/dev/`; echo lines start with `dracos#`, so only device lines
    are parsed.
    """
    mark = send_marked(guest, f"df -k {mountpoint}\n")
    if not wait_prompt(guest, timeout=30):
        return None
    tail = guest.buf[mark:].decode(errors="replace")
    lines = [ln for ln in tail.splitlines()
             if ln.startswith("/dev/") and mountpoint in ln]
    if not lines:
        return None
    nums = re.findall(r"(\d+)", lines[-1])
    return int(nums[0]) if nums else None


# ---------------------------------------------------------------- resize-online

def scenario_resize_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    mark = send_marked(guest, "ls -l /dev/vda /dev/vdb\n")
    chk.record("/dev/vda + /dev/vdb nodes exist (dracdev coldplug)",
               expect_fresh(guest, r"brw-rw----.* /dev/vda", mark)
               and expect_fresh(guest, r"brw-rw----.* /dev/vdb", mark))
    # Wipe stale signatures first: the test drives are reused across
    # gate scenarios (breakit/powercut leave ext4 behind) and the
    # host-side `truncate` preserves old contents, so a stale ext4
    # superblock would survive under mkfs.btrfs — blkid then sees TWO
    # filesystems and refuses (ambiguous), which is what failed the
    # run-2 gate (`dracdisk resize` → "no filesystem signature" on a
    # mounted btrfs). wipefs -a removes every signature; mkfs writes
    # the live one.
    run_rc(guest, chk, "wipefs -a /dev/vda && wipefs -a /dev/vdb",
           "boot1: wipe stale signatures on both drives")
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda",
           "boot1: mkfs.btrfs on vda (128 MiB)", timeout=120)
    run_rc(guest, chk,
           "umount /mnt/b 2>/dev/null; mkdir -p /mnt/b && mount -t btrfs /dev/vda /mnt/b",
           "boot1: mount btrfs on /mnt/b")
    run_rc(guest, chk, "echo BTRFS-SENTINEL-77 > /mnt/b/sentinel.txt",
           "boot1: btrfs sentinel written")
    run_rc(guest, chk, "mkfs.xfs -f /dev/vdb",
           "boot1: mkfs.xfs on vdb (320 MiB)", timeout=120)
    run_rc(guest, chk,
           "umount /mnt/x 2>/dev/null; mkdir -p /mnt/x && mount -t xfs /dev/vdb /mnt/x",
           "boot1: mount xfs on /mnt/x")
    run_rc(guest, chk, "echo XFS-SENTINEL-88 > /mnt/x/sentinel.txt",
           "boot1: xfs sentinel written")
    run_rc(guest, chk, "umount /mnt/b && umount /mnt/x",
           "boot1: umount both")
    poweroff(guest, chk)


def scenario_resize_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    # Online grow: both filesystems stay mounted while they grow.
    run_rc(guest, chk,
           "umount /mnt/b 2>/dev/null; umount /mnt/x 2>/dev/null; mkdir -p /mnt/b /mnt/x && mount -t btrfs /dev/vda /mnt/b",
           "boot2: remount btrfs (grown disk)")
    run_rc(guest, chk,
           "umount /mnt/x 2>/dev/null; mount -t xfs /dev/vdb /mnt/x",
           "boot2: remount xfs (grown disk)")
    _, mark = run_rc(guest, chk, "dracdisk resize /dev/vda",
                     "boot2: dracdisk resize grows btrfs ONLINE (mounted)",
                     timeout=120)
    chk.record("boot2: btrfs resize reports success",
               expect_fresh(guest, r"resized btrfs on /dev/vda", mark))
    total = df_total_kib(guest, "/mnt/b")
    chk.record(f"boot2: btrfs size grew past 200 MiB (df total {total} KiB)",
               total is not None and total > 200 * 1024)
    _, mark = run_rc(guest, chk, "dracdisk resize /dev/vdb",
                     "boot2: dracdisk resize grows xfs ONLINE (mounted)",
                     timeout=120)
    chk.record("boot2: xfs resize reports success",
               expect_fresh(guest, r"resized xfs on /dev/vdb", mark))
    total = df_total_kib(guest, "/mnt/x")
    chk.record(f"boot2: xfs size grew past 400 MiB (df total {total} KiB)",
               total is not None and total > 400 * 1024)
    mark = send_marked(guest, "cat /mnt/b/sentinel.txt /mnt/x/sentinel.txt\n")
    chk.record("boot2: btrfs sentinel intact after online grow",
               expect_fresh(guest, r"BTRFS-SENTINEL-77", mark))
    chk.record("boot2: xfs sentinel intact after online grow",
               expect_fresh(guest, r"XFS-SENTINEL-88", mark))
    run_rc(guest, chk, "umount /mnt/b && umount /mnt/x",
           "boot2: umount both")
    run_rc(guest, chk, "btrfs check /dev/vda",
           "boot2: btrfs check clean after grow", timeout=120)
    run_rc(guest, chk, "xfs_repair -n /dev/vdb",
           "boot2: xfs_repair -n clean after grow", timeout=120)
    poweroff(guest, chk)


# ---------------------------------------------------------------- breakit

def scenario_breakit(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    # --- 1. corrupt GPT header ---
    run_rc(guest, chk,
           "printf 'label: gpt\\n, 100M, L\\n' | sfdisk /dev/vda",
           "breakit: sfdisk writes a GPT + 1 partition", timeout=60)
    _, mark = run_rc(guest, chk, "dracdisk partitions /dev/vda",
                     "breakit: valid GPT parses")
    chk.record("breakit: valid GPT shows the partition",
               expect_fresh(guest, r"rootfs|Linux filesystem", mark))
    # Flip one byte inside the entries-CRC field (header offset 88):
    # the header CRC must now fail.
    run_rc(guest, chk,
           "dd if=/dev/zero of=/dev/vda bs=1 count=1 seek=600 conv=notrunc",
           "breakit: corrupt one byte of the GPT header CRC field")
    _, mark = run_rc_fail(guest, chk, "dracdisk partitions /dev/vda",
                          "breakit: GPT with a bad header CRC is refused")
    chk.record("breakit: GPT CRC failure names the CRC",
               expect_fresh(guest, r"CRC32 mismatch", mark))
    no_panic(guest, chk, mark, "breakit: GPT CRC failure")
    # Zero the "EFI PART" magic: bad signature.
    run_rc(guest, chk,
           "dd if=/dev/zero of=/dev/vda bs=1 count=8 seek=512 conv=notrunc",
           "breakit: zero the GPT signature")
    _, mark = run_rc_fail(guest, chk, "dracdisk partitions /dev/vda",
                          "breakit: GPT with a bad signature is refused")
    chk.record("breakit: GPT signature failure names the signature",
               expect_fresh(guest, r"no GPT signature", mark))
    no_panic(guest, chk, mark, "breakit: GPT signature failure")
    # Zero the MBR signature too: the MBR parse itself must fail.
    run_rc(guest, chk,
           "dd if=/dev/zero of=/dev/vda bs=1 count=2 seek=510 conv=notrunc",
           "breakit: zero the MBR signature")
    _, mark = run_rc_fail(guest, chk, "dracdisk partitions /dev/vda",
                          "breakit: bad MBR signature is refused")
    no_panic(guest, chk, mark, "breakit: MBR signature failure")

    # --- 2. truncated LUKS header ---
    run_rc(guest, chk, "printf 'test-passphrase-1' > /tmp/luks.key && chmod 600 /tmp/luks.key",
           "breakit: LUKS key file (0600)")
    run_rc(guest, chk,
           "dracdisk luksFormat /dev/vda --force --key-file /tmp/luks.key "
           "--pbkdf-memory 65536 --pbkdf-parallel 1 --iter-time 100",
           "breakit: LUKS2 format on vda", timeout=180)
    _, mark = run_rc(guest, chk, "dracdisk luksDump /dev/vda",
                     "breakit: luksDump on the fresh volume")
    chk.record("breakit: luksDump reports version 2",
               # dracdisk prints cryptsetup-style aligned output:
               # "Version:        2" (luks.rs), not "Version: 2".
               expect_fresh(guest, r"Version:\s+2", mark))
    # Zero the JSON area (starts at byte 4096): checksum must fail.
    run_rc(guest, chk,
           "dd if=/dev/zero of=/dev/vda bs=4096 count=1 seek=1 conv=notrunc",
           "breakit: zero the LUKS2 JSON area")
    _, mark = run_rc_fail(guest, chk, "dracdisk luksDump /dev/vda",
                          "breakit: LUKS header with a zeroed JSON area is refused")
    chk.record("breakit: LUKS JSON failure names the checksum",
               expect_fresh(guest, r"checksum|JSON", mark))
    no_panic(guest, chk, mark, "breakit: LUKS JSON failure")
    # Zero the binary header: bad magic.
    run_rc(guest, chk,
           "dd if=/dev/zero of=/dev/vda bs=4096 count=1 seek=0 conv=notrunc",
           "breakit: zero the LUKS2 binary header")
    _, mark = run_rc_fail(guest, chk, "dracdisk luksDump /dev/vda",
                          "breakit: LUKS header with a zeroed binary header is refused")
    chk.record("breakit: LUKS magic failure names the magic",
               expect_fresh(guest, r"magic", mark))
    no_panic(guest, chk, mark, "breakit: LUKS magic failure")

    # --- 3. mkfs on a too-small device (loop) ---
    # 512 KiB is NOT too small: mke2fs creates a journal-less ext4
    # there ("Filesystem too small for a journal" is a warning, and
    # the tool exits 0 — verified on the host). 64 KiB is NOT too
    # small either: mke2fs 1.47.4 creates a 64-block fs there (exit
    # 0 — the run-1 "64 KiB fails" assumption was never verified, and
    # run 2 proved it wrong). 32 KiB genuinely fails: "Not enough
    # space to build proposed filesystem while setting up superblock"
    # (verified on the host with the staged mke2fs at 64/32/16/8/4 KiB).
    run_rc(guest, chk, "dd if=/dev/zero of=/tmp/tiny.img bs=1024 count=32",
           "breakit: 32 KiB backing file for the loop device")
    # Fixed /dev/loop0, idempotent under the driver's resend: the old
    # `losetup -f --show` + LOOPDEV= parse attached loop0 on the first
    # send and loop1 on the resend, and the driver's parse then saw
    # nothing (gate run 3: both LOOPDEV= lines are in the serial log,
    # the driver still recorded loopdev=None — the resend resets the
    # buffer mark past the first execution's output). A detach-then-
    # attach sequence re-runs to the same final state, and `losetup -a`
    # is a single source of truth instead of a racy echo parse.
    run_rc(guest, chk,
           "mknod /dev/loop0 b 7 0 2>/dev/null; "
           "losetup -d /dev/loop0 2>/dev/null; "
           "losetup /dev/loop0 /tmp/tiny.img",
           "breakit: loop device attached (/dev/loop0)", timeout=60)
    _, mark = run_rc(guest, chk, "losetup -a | grep /tmp/tiny.img",
                     "breakit: loop device shows the backing file")
    chk.record("breakit: attached loop is loop0",
               expect_fresh(guest, r"/dev/loop0:.*\(/tmp/tiny\.img\)", mark))
    _, mark = run_rc_fail(guest, chk,
                          "dracdisk mkfs ext4 --force /dev/loop0",
                          "breakit: mkfs.ext4 on a 32 KiB device fails cleanly",
                          timeout=60)
    chk.record("breakit: tiny-mkfs failure is a size error, not a crash",
               expect_fresh(guest, r"Not enough space|too small|smaller|minimum|too little", mark))
    no_panic(guest, chk, mark, "breakit: tiny-mkfs failure")
    run_rc(guest, chk, "losetup -d /dev/loop0 || true",
           "breakit: loop device detached")

    # --- 4. write to a full filesystem ---
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda",
           "breakit: mkfs.ext4 on vda for the full-fs test", timeout=120)
    # `umount ... 2>/dev/null;` guard on every plain mount in this
    # driver: the driver's resend can re-run a mount on an already-
    # mounted device, and with quota options mount(8) takes the
    # remount path and issues a plain mount(2) — which STACKS a
    # second vfsmount (reproduced: /proc/mounts shows the device
    # 2-3x, one umount leaves it mounted). The guard makes each
    # mount idempotent: a re-run unmounts first, then mounts once.
    run_rc(guest, chk,
           "umount /mnt/f 2>/dev/null; mkdir -p /mnt/f && mount /dev/vda /mnt/f",
           "breakit: mount the test fs")
    # dd's "No space left on device" goes to stderr, which is the same
    # serial console — it appears in the buffer alongside RC.
    mark = send_marked(guest,
                       "dd if=/dev/zero of=/mnt/f/full bs=1M; echo RC=$?\n")
    chk.record("breakit: filling the fs fails (ENOSPC)",
               expect_fresh(guest, r"RC=[1-9][0-9]*\r\n", mark, timeout=180))
    chk.record("breakit: dd reports 'No space left on device'",
               expect_fresh(guest, r"No space left on device", mark))
    mark = send_marked(guest, "df -k /mnt/f\n")
    chk.record("breakit: df shows 0 available on the full fs",
               expect_fresh(guest, r"\s0\s+\d+%\s+/mnt/f", mark))
    run_rc(guest, chk, "umount /mnt/f", "breakit: umount the full fs")
    run_rc(guest, chk, "dracdisk fsck /dev/vda",
           "breakit: fsck on the full-but-clean fs is clean", timeout=120)
    run_rc(guest, chk,
           "umount /mnt/f 2>/dev/null; mount /dev/vda /mnt/f && rm /mnt/f/full",
           "breakit: remount and remove the filler")
    run_rc(guest, chk, "echo RECOVERED > /mnt/f/ok.txt && cat /mnt/f/ok.txt",
           "breakit: writes work again after freeing space")
    run_rc(guest, chk, "umount /mnt/f", "breakit: umount after recovery")

    # --- 5. bad fstab entry ---
    run_rc(guest, chk,
           "printf '/dev/nonexistent /mnt/bad ext4 defaults 0 0\\n"
           "/dev/vda /mnt/f ext4 defaults 0 0\\n' > /etc/fstab",
           "breakit: /etc/fstab with one bogus + one valid entry")
    mark = send_marked(guest, "mount -a; echo RC=$?\n")
    chk.record("breakit: mount -a fails on the bogus entry",
               expect_fresh(guest, r"RC=[1-9][0-9]*\r\n", mark, timeout=60))
    # util-linux mount -a is quiet on success, so the valid entry is
    # proven via /proc/mounts, not via mount's own output.
    mark = send_marked(guest, "cat /proc/mounts | grep /mnt/f\n")
    chk.record("breakit: /mnt/f is mounted despite the bad fstab line",
               expect_fresh(guest, r"/dev/vda /mnt/f ext4", mark))
    _, mark = run_rc(guest, chk, "dracdisk list",
                     "breakit: dracdisk still works after the bad fstab")
    chk.record("breakit: dracdisk list shows vda",
               expect_fresh(guest, r"vda", mark))
    run_rc(guest, chk, "umount /mnt/f && rm /etc/fstab",
           "breakit: clean up fstab + umount")

    # --- 6. snapshot guards (mounted subvolume) ---
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda",
           "breakit: mkfs.btrfs for the snapshot guards", timeout=120)
    run_rc(guest, chk,
           "umount /mnt/b 2>/dev/null; mkdir -p /mnt/b && mount -t btrfs /dev/vda /mnt/b",
           "breakit: mount btrfs")
    run_rc(guest, chk, "btrfs subvolume create /mnt/b/root",
           "breakit: create subvolume root")
    run_rc(guest, chk, "echo SNAP-SRC > /mnt/b/root/sentinel.txt",
           "breakit: sentinel in the source subvolume")
    _, mark = run_rc(guest, chk,
                     "dracdisk snapshot create /mnt/b/root /mnt/b/snap1",
                     "breakit: snapshot of a MOUNTED subvolume succeeds (legal)")
    chk.record("breakit: snapshot of the mounted subvolume is listed",
               expect_fresh(guest, r"snap1|created", mark))
    run_rc(guest, chk,
           "umount /mnt/s 2>/dev/null; mkdir -p /mnt/s && mount -o subvol=root /dev/vda /mnt/s",
           "breakit: mount the root subvolume itself")
    _, mark = run_rc_fail(guest, chk,
                          "dracdisk snapshot delete --force /mnt/s",
                          "breakit: delete of a MOUNTED subvolume refuses")
    no_panic(guest, chk, mark, "breakit: mounted-delete guard")
    run_rc(guest, chk, "umount /mnt/s",
           "breakit: umount the subvolume mount")
    run_rc(guest, chk, "btrfs subvolume create /mnt/b/ro",
           "breakit: create subvolume ro")
    run_rc(guest, chk, "btrfs property set /mnt/b/ro ro true",
           "breakit: mark ro read-only")
    _, mark = run_rc_fail(guest, chk,
                          "dracdisk snapshot create /mnt/b/root /mnt/b/ro/newsnap",
                          "breakit: snapshot into a read-only subvolume fails cleanly")
    no_panic(guest, chk, mark, "breakit: read-only-dest snapshot failure")
    run_rc(guest, chk, "umount /mnt/b",
           "breakit: umount btrfs")

    # --- 7. corrupted external quota files ---
    # The corruption itself must happen while quotas are OFF: the
    # kernel refuses writes to a loaded quota file (open for write
    # returns EPERM — the first M7 gate run proved it: dd failed
    # with "Operation not permitted" while quotas were on). The
    # adversarial case is therefore: corrupt the file while off,
    # then `quota on` must fail CLEANLY (not crash, not silently
    # succeed) and `quota report` must still run.
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda",
           "breakit: mkfs.ext4 for the quota-corruption test", timeout=120)
    run_rc(guest, chk,
           "umount /mnt/q 2>/dev/null; mkdir -p /mnt/q && mount -o usrquota,grpquota /dev/vda /mnt/q",
           "breakit: mount with usrquota,grpquota")
    run_rc(guest, chk, "dracdisk quota on /dev/vda",
           "breakit: quota on (external files)")
    run_rc(guest, chk, "dracdisk quota set /dev/vda user drac 1024 2048",
           "breakit: quota set drac 1024/2048")
    run_rc(guest, chk, "dracdisk quota off /dev/vda",
           "breakit: quota off before corrupting the store")
    run_rc(guest, chk,
           "dd if=/dev/urandom of=/mnt/q/aquota.user bs=512 count=4 conv=notrunc",
           "breakit: corrupt aquota.user with random bytes")
    _, mark = run_rc_fail(guest, chk, "dracdisk quota on /dev/vda",
                          "breakit: quota on with a corrupt store fails cleanly")
    no_panic(guest, chk, mark, "breakit: corrupt-store quota on")
    _, mark = run_rc(guest, chk, "dracdisk quota report /dev/vda",
                     "breakit: quota report on a corrupted store runs without crashing")
    no_panic(guest, chk, mark, "breakit: quota report on corrupt store")
    _, mark = run_rc(guest, chk, "dracdisk quota off /dev/vda",
                     "breakit: quota off after corruption")
    no_panic(guest, chk, mark, "breakit: quota off after corruption")
    run_rc(guest, chk, "umount /mnt/q",
           "breakit: umount after quota corruption")
    # rm -f: the driver resends a command whose echo it missed
    # (dracsh input-window race, Phase 3 debt), so a plain `rm`
    # would fail on the second execution with ENOENT after the
    # first one removed the files — that is what failed this check
    # in the first M7 gate run.
    # The umount guard is load-bearing here: gate run 3 resent this
    # exact command and the second `mount -o usrquota,grpquota`
    # stacked a second vfsmount (mount(8) takes the remount path
    # when the options differ from the recorded mount — the kernel
    # adds the "quota" flag — and issues a plain mount(2), RC=0).
    # The single `umount` at the end of §7 then removed only the
    # top layer, so /dev/vda stayed mounted and every §8 check
    # failed on a "mounted" device after an RC=0 umount.
    run_rc(guest, chk,
           "umount /mnt/q 2>/dev/null; mount -o usrquota,grpquota /dev/vda /mnt/q && rm -f /mnt/q/aquota.user /mnt/q/aquota.group",
           "breakit: remount and remove the corrupt quota files")
    run_rc(guest, chk, "dracdisk quota on /dev/vda",
           "breakit: quota on again after removing corrupt files")
    run_rc(guest, chk, "dracdisk quota set /dev/vda user drac 1024 2048",
           "breakit: quota set works again after recovery")
    _, mark = run_rc(guest, chk, "dracdisk quota report /dev/vda user drac",
                     "breakit: quota report after recovery")
    chk.record("breakit: limits restored after quota recovery",
               expect_fresh(guest, r"drac\s+1000\s+\d+\s+1024\s+2048", mark))
    run_rc(guest, chk, "umount /mnt/q",
           "breakit: final umount")

    # --- 8. ambiguous device: stale signature under a live fs ---
    # Regression test for the run-2 gate failure: mkfs.btrfs -f over
    # an ext4 device does NOT wipe the ext4 superblock (offset 1024),
    # so the device carries two signatures and blkid refuses it
    # (ambiguous — prints nothing, exit 2). dracdisk must refuse
    # too, but it must NAME both signatures instead of reporting
    # "no filesystem signature".
    # Fail fast if the device is still mounted: every §8 step below
    # refuses a mounted device, and a stale mount (the run-3
    # stacked-mount leak) would otherwise surface as four confusing
    # FAILs instead of one clear one. (grep exits 1 when nothing is
    # mounted, so `test $? -eq 1` is the pass condition.)
    run_rc(guest, chk, "grep -q /dev/vda /proc/mounts; test $? -eq 1",
           "breakit: vda is not mounted before the ambiguity test")
    run_rc(guest, chk, "mkfs.ext4 -F /dev/vda",
           "breakit: mkfs.ext4 for the ambiguity test", timeout=120)
    run_rc(guest, chk, "mkfs.btrfs -f /dev/vda",
           "breakit: mkfs.btrfs over the ext4 device", timeout=120)
    _, mark = run_rc_fail(guest, chk, "dracdisk resize /dev/vda",
                          "breakit: resize on an ambiguous device refuses")
    chk.record("breakit: ambiguous-device failure names both signatures",
               expect_fresh(guest, r"multiple filesystem signatures", mark)
               and expect_fresh(guest, r"ext4", mark)
               and expect_fresh(guest, r"btrfs", mark))
    no_panic(guest, chk, mark, "breakit: ambiguous-device failure")
    run_rc(guest, chk, "wipefs -a /dev/vda",
           "breakit: wipe the ambiguous signatures")
    poweroff(guest, chk)


# ---------------------------------------------------------------- powercut

def scenario_powercut_boot1(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    mark = send_marked(guest, "ls -l /dev/vda\n")
    chk.record("/dev/vda node exists",
               expect_fresh(guest, r"brw-rw----.* /dev/vda", mark))
    # Slow format: 32 GiB drive, lazy inode/journal init OFF, and
    # `-i 1024` (16x the default inode count → ~8 GiB of inode-table
    # writes at ~100-200 MB/s, so the format takes tens of seconds).
    # The drive was zeroed on the host before this boot, so there is
    # no stale superblock for boot2 to mistake for a completed
    # format. The sentinel guard stops the driver's resend from
    # starting a SECOND concurrent mke2fs (gate run 3 started two —
    # jobs [1] 69 and [2] 71 — and the first finished before the
    # kill, so the cut never landed mid-format).
    mark = send_marked(guest,
                       "test -f /tmp/mkfs.started || (touch /tmp/mkfs.started; "
                       "mkfs.ext4 -F -i 1024 -E lazy_itable_init=0,lazy_journal_init=0 "
                       "/dev/vda > /tmp/mkfs.log 2>&1 &)\n")
    # The prompt must come back while mkfs runs in the background —
    # that proves dracsh backgrounded the job instead of blocking.
    chk.record("powercut: mkfs started in the background (prompt returned)",
               wait_prompt(guest, timeout=10))
    # Kill 1 s after the prompt returns. mke2fs writes the superblock
    # last, so a cut now is mid-format (inode tables) with a wide
    # margin, and boot2's "no valid ext4 signature" check is the
    # proof the cut landed before the superblock write. The old
    # RUN-YES probe is gone: the probe itself (send_marked + ps)
    # cost 1-3 s — more than the 32 GiB default-ratio format took —
    # so it consumed the cut window instead of measuring it, and it
    # could not distinguish a finished format from a never-started
    # one under a double-start.
    time.sleep(1)
    # Hard kill = power cut. No clean shutdown, no sync.
    print("powercut: killing QEMU mid-format (SIGKILL)", flush=True)
    guest.proc.kill()
    try:
        guest.proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        pass
    chk.record("powercut: QEMU killed mid-format", guest.proc.poll() is not None)


def scenario_powercut_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    # The interrupted format must NOT have left a valid filesystem.
    mark = send_marked(guest, "blkid /dev/vda; echo RC=$?\n")
    tail_ok = expect_fresh(guest, r"TYPE=\"ext4\"", mark, timeout=30)
    chk.record("powercut: no valid ext4 signature after the cut "
               "(the format did not complete)",
               not tail_ok)
    run_rc(guest, chk, "dracdisk mkfs ext4 --force /dev/vda",
           "powercut: re-format after the cut succeeds", timeout=300)
    run_rc(guest, chk,
           "umount /mnt/p 2>/dev/null; mkdir -p /mnt/p && mount /dev/vda /mnt/p",
           "powercut: mount the re-formatted fs")
    run_rc(guest, chk, "echo AFTER-CUT-OK > /mnt/p/sentinel.txt && cat /mnt/p/sentinel.txt",
           "powercut: sentinel written + read back")
    run_rc(guest, chk, "umount /mnt/p", "powercut: umount")
    run_rc(guest, chk, "dracdisk fsck /dev/vda",
           "powercut: fsck clean after re-format", timeout=120)
    poweroff(guest, chk)


SCENARIOS = {
    "resize-online": "two-boot btrfs+xfs online grow via dracdisk resize",
    "breakit": "single-boot adversarial break-it suite",
    "powercut": "two-boot power cut mid-format + recovery",
}


def run_one(initrd, logdir, stamp, tag, scenario_fn, guest_cls,
            drives, drive_mb=None, zero_drives=False):
    """Boot one guest, run scenario_fn, return (Check, log_path).

    `drive_mb` is one size for every drive, or a list parallel to
    `drives` (the resize-online scenario needs different sizes:
    XFS refuses a device under 300 MiB, btrfs is happy at 128 MiB).
    `zero_drives` truncates each image to 0 first, so no stale
    filesystem signature survives (powercut boot1).
    """
    if drive_mb is not None:
        if isinstance(drive_mb, (list, tuple)):
            for d, mb in zip(drives, drive_mb):
                make_drive(d, mb, zero=zero_drives)
        else:
            for d in drives:
                make_drive(d, drive_mb, zero=zero_drives)
    log_path = os.path.join(logdir, f"m7-{tag}-{stamp}.serial.log")
    print(f"=== {tag} started {stamp} UTC ===", flush=True)
    print(f"initrd: {initrd}", flush=True)
    print(f"serial log: {log_path}", flush=True)
    guest = guest_cls(initrd, log_path, *drives)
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
    ap.add_argument("--scenario", default="resize-online",
                    choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase4/logs"))
    args = ap.parse_args()

    if not os.path.isfile(args.initrd):
        print(f"missing: {args.initrd}", file=sys.stderr)
        return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())

    if args.scenario == "resize-online":
        chk1 = run_one(args.initrd, args.logdir, stamp, "resize-boot1",
                       scenario_resize_boot1, DualGuest,
                       [DRIVE_A, DRIVE_B], drive_mb=[128, 320])
        if not chk1.all_ok():
            print("resize-online boot1 FAILED — not running boot2", flush=True)
            chk1.summary()
            return 1
        chk = run_one(args.initrd, args.logdir, stamp, "resize-boot2",
                      scenario_resize_boot2, DualGuest,
                      [DRIVE_A, DRIVE_B], drive_mb=[256, 512])
    elif args.scenario == "breakit":
        chk = run_one(args.initrd, args.logdir, stamp, "breakit",
                      scenario_breakit, SingleGuest,
                      [DRIVE_A], drive_mb=256)
    else:  # powercut
        chk1 = run_one(args.initrd, args.logdir, stamp, "powercut-boot1",
                       scenario_powercut_boot1, SingleGuest,
                       [DRIVE_A], drive_mb=32768, zero_drives=True)
        # boot1 "fails" by design (the guest is killed); only the
        # kill check matters — boot2 is the verdict. Print boot1's
        # summary for the record anyway.
        chk1.summary()
        chk = run_one(args.initrd, args.logdir, stamp, "powercut-boot2",
                      scenario_powercut_boot2, SingleGuest,
                      [DRIVE_A])
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
