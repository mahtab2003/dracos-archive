#!/usr/bin/env python3
"""dracOS Phase 9 M5 — live-media verification driver.

Boots the live ISO in QEMU (BIOS/SeaBIOS or UEFI/OVMF), logs in on
the serial console as root (live-media fixture root / dracos), and
runs a full offline install INSIDE the live guest over that console:

  mount the ISO cdrom (/dev/sr0) -> /mnt/cdrom, install Core/ext4
  from the signed on-media repo with -net none (the guest has no
  network at all), stage the kernel + live initramfs into the
  target /boot, install GRUB from the trees on the ISO, unmount,
  power off — then reboot from the installed disk (no cdrom) and
  prove the installed system reaches a login prompt as the
  installed user (drac / correct-horse).

The driver types every in-guest command over the serial console
(dracsh supports heredocs, so the install plan goes in as one).
Each command is followed by `echo TAG rc=$?` so its real exit
code is recorded — never the always-0 bare echo shape.

Known limitation (recorded, not hidden): the installed system
locks root (no root password in the plan), so there is no clean
poweroff path from the drac shell — after the disk-boot checks
the driver syncs and terminates QEMU from the host instead.

If the installed boot falls to the rescue shell (e.g. the
installer never shipped /etc/dracinit/services units, so
multi-user.target cannot start), the driver records that
explicitly and dumps `ls /etc/dracinit/services` from the rescue
shell as the diagnosis — it does not mistake rescue for a login.

Usage:
  test-m5-live.py --iso ISO --image IMG --mode bios|uefi [--logdir DIR]
Exit 0 iff every check passes. Serial logs land under --logdir.
"""
import argparse
import importlib.util
import os
import re
import shutil
import socket
import subprocess
import sys
import time

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)

QEMU = phase2.QEMU
Check = phase2.Check
login_as = phase2.login_as
poweroff_via_sigterm = phase2.poweroff_via_sigterm

OVMF_CODE = "/usr/share/OVMF/OVMF_CODE.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS.fd"
SOCK_LIVE = "/tmp/dracos-m5-live-serial.sock"
SOCK_DISK = "/tmp/dracos-m5-disk-serial.sock"

_cmd_n = [0]


def expect_re(guest, pattern, timeout=90, start=0):
    """Wait until regex `pattern` appears in the serial stream at/after
    byte offset `start`; return the match or None."""
    rx = re.compile(pattern.encode())
    end = time.time() + timeout
    while time.time() < end:
        m = rx.search(guest.buf, start)
        if m:
            return m
        if guest.proc.poll() is not None and not guest._drain():
            return rx.search(guest.buf, start)
        guest._pump(0.2)
    return rx.search(guest.buf, start)


def run_cmd(guest, chk, name, cmd, timeout=120):
    """Send `cmd; echo TAG rc=$?`; record pass iff the real exit is 0."""
    _cmd_n[0] += 1
    tag = f"M5C{_cmd_n[0]}"
    start = len(guest.buf)
    guest.send(cmd + f"; echo {tag} rc=$?\n")
    m = expect_re(guest, tag + r" rc=([0-9]+)", timeout, start)
    if m is None:
        chk.record(name, False, "no completion marker (timeout or guest died)")
        return False
    rc = int(m.group(1))
    chk.record(name, rc == 0, f"exit {rc}")
    return rc == 0


def run_capture(guest, chk, name, cmd, pattern, timeout=60):
    """Run `cmd; echo TAG done rc=$?` and capture the first group of
    `pattern` in the command's output segment. Returns the text or
    None.

    The marker carries `rc=$?`, like run_cmd does: the echoed
    command line contains the literal `$?`, which never matches the
    `rc=[0-9]+` the real output prints — so expect_re cannot match
    the terminal echo of the command itself and search the buffer
    before the command's output has arrived. Verify run 2 proved
    the old bare `TAG done` marker false-matches its own echo:
    both run_capture checks failed "pattern not in output" although
    the guest had printed `20` (M5C8) and the marker was in the
    serial log — the driver matched the echoed `M5C8 done` and
    searched too early, and the M5C12 UUID output never reached
    the log at all because the driver killed QEMU on the false
    failure. (The run-1 triage's `(?m)^\\s*20\\s*$` pattern change
    was a red herring: the `20` was in the output all along.)"""
    _cmd_n[0] += 1
    tag = f"M5C{_cmd_n[0]}"
    start = len(guest.buf)
    guest.send(cmd + f"; echo {tag} done rc=$?\n")
    if not expect_re(guest, tag + r" done rc=[0-9]+", timeout, start):
        chk.record(name, False, "no completion marker")
        return None
    m = re.search(pattern.encode(), guest.buf[start:])
    if not m:
        chk.record(name, False, "pattern not in output")
        return None
    chk.record(name, True)
    # The pool-count pattern has no capture group (the match itself
    # IS the answer); the UUID pattern captures group 1. Returning
    # group(1) unconditionally crashed the driver the first time a
    # group-less pattern ever matched (verify run 3: the pool-count
    # check recorded PASS and then the driver died on IndexError).
    return (m.group(1) if m.lastindex else m.group(0)).decode()


def check_segment(guest, chk, name, start, pattern):
    """Pass iff regex `pattern` appears in the serial stream at/after
    byte offset `start` (e.g. a command's printed summary)."""
    ok = re.search(pattern.encode(), guest.buf[start:]) is not None
    chk.record(name, ok)
    return ok


def wait_socket(sock_path, timeout=20):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(sock_path)
            s.setblocking(False)
            return s
        except OSError:
            time.sleep(0.2)
    return None


class LiveGuest(phase2.Guest):
    """Boots the live ISO off the cdrom with a blank virtio target disk.

    `boot_order` (e.g. "d") forces QEMU's boot order; None keeps
    SeaBIOS's default (hard disk first). A partitioned target disk
    traps the default: SeaBIOS reads a valid 0x55AA MBR, prints
    "Booting from Hard Disk..." and jumps into the zeroed MBR boot
    code, which never returns and never falls through to the CD —
    the guest then sits silent with the socket up (matrix run 7).
    A live boot over a partitioned disk must pass order="d"."""

    def __init__(self, iso, image, mode, log_path, vars_copy=None,
                 boot_order=None):
        super().__init__(initrd="", log_path=log_path)
        self.iso = iso
        self.image = image
        self.mode = mode
        self.vars_copy = vars_copy
        self.boot_order = boot_order

    def start(self):
        if os.path.exists(SOCK_LIVE):
            os.unlink(SOCK_LIVE)
        cmd = [
            QEMU, "-m", "512",
            "-drive", f"file={self.image},format=raw,if=virtio",
            "-cdrom", self.iso,
            "-display", "none",
            "-serial", f"unix:{SOCK_LIVE},server,nowait",
            "-monitor", "none",
            "-net", "none",
        ]
        if self.boot_order is not None:
            cmd += ["-boot", f"order={self.boot_order}"]
        if self.mode == "uefi":
            cmd += [
                "-drive", f"file={OVMF_CODE},if=pflash,format=raw,unit=0,readonly=on",
                "-drive", f"file={self.vars_copy},if=pflash,format=raw,unit=1",
            ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        self.sock = wait_socket(SOCK_LIVE)
        return self.sock is not None


class DiskGuest(phase2.Guest):
    """Boots from an installed disk via the firmware, not -kernel."""

    def __init__(self, image, mode, log_path, vars_copy=None):
        super().__init__(initrd="", log_path=log_path)
        self.image = image
        self.mode = mode
        self.vars_copy = vars_copy

    def start(self):
        if os.path.exists(SOCK_DISK):
            os.unlink(SOCK_DISK)
        cmd = [
            QEMU, "-m", "512",
            "-drive", f"file={self.image},format=raw,if=virtio",
            "-display", "none",
            "-serial", f"unix:{SOCK_DISK},server,nowait",
            "-monitor", "none",
            "-net", "none",
        ]
        if self.mode == "uefi":
            cmd += [
                "-drive", f"file={OVMF_CODE},if=pflash,format=raw,unit=0,readonly=on",
                "-drive", f"file={self.vars_copy},if=pflash,format=raw,unit=1",
            ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        self.sock = wait_socket(SOCK_DISK)
        return self.sock is not None


def live_phase(guest, chk, mode):
    """Boot the live ISO and install Core/ext4 offline inside the guest.
    Returns the installed root UUID on success, else None."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=live\.target", "boot target live.target"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="M5-LIVE-OK"):
        return None
    run_cmd(guest, chk, "PATH includes /usr/sbin",
            "export PATH=/usr/bin:/bin:/sbin:/usr/sbin; echo $PATH | grep -q /usr/sbin")
    run_cmd(guest, chk, "live marker /etc/dracos-live",
            "grep -q 'live media' /etc/dracos-live")
    run_cmd(guest, chk, "target disk + cdrom visible",
            "ls /dev/vda /dev/sr0")
    run_cmd(guest, chk, "dracinstall --help",
            # --help prints usage to STDERR (print_usage uses
            # eprintln!), so the pipe needs 2>&1 — without it grep
            # sees an empty stdout and fails (verify run 1).
            "dracinstall --help 2>&1 | grep -q 'dracinstall install'")
    # The M5 debt fix, proven in-guest: the live rootfs must carry
    # the real mkfs tools (not just busybox mkfs.ext2).
    run_cmd(guest, chk, "mkfs.ext4 1.47.4 in the live rootfs",
            "mkfs.ext4 -V 2>&1 | grep -q 1.47.4")
    run_cmd(guest, chk, "mount the ISO cdrom",
            "mkdir -p /mnt/cdrom /mnt/target; mount -t iso9660 /dev/sr0 /mnt/cdrom")
    run_cmd(guest, chk, "on-media repo index present",
            "ls /mnt/cdrom/repo/stable/x86_64/index.json")
    run_capture(guest, chk, "on-media repo has 22 packages",
                "ls /mnt/cdrom/repo/stable/x86_64/pool/ > /tmp/pool.txt; grep -c '\\.drac$' /tmp/pool.txt",
                # The serial console ends lines with \r\n, so a bare
                # ^22$ never matches "22\r" — allow the \r (run 1).
                r"(?m)^\s*22\s*$")
    run_cmd(guest, chk, "GRUB trees on the ISO",
            "ls /mnt/cdrom/usr/share/dracos/grub/pc/sbin/grub-install /mnt/cdrom/usr/share/dracos/grub/efi/bin/grub-mkimage")

    # The install plan (heredoc; dracsh supports it). The disk is
    # the virtio target /dev/vda.
    efi = "true" if mode == "uefi" else "false"
    guest.send("cat > /tmp/plan.json <<'EOF'\n")
    for line in [
        f'{{"disk": "vda", "efi": {efi}, "root_fs": "ext4", "edition": "core",',
        ' "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",',
        ' "keyboard": "us", "username": "drac", "user_password": "correct-horse"}',
    ]:
        guest.send(line + "\n")
    guest.send("EOF\n")
    run_cmd(guest, chk, "plan written (disk vda)",
            "grep -q '\"disk\": \"vda\"' /tmp/plan.json")
    if not run_cmd(guest, chk, "apply-layout (partition + format + mount)",
                   "dracinstall apply-layout --plan /tmp/plan.json --target-root /mnt/target --log /tmp/install.log --layout-out /tmp/layout.json",
                   timeout=180):
        return None
    # Only the root is ext4 (EFI is vfat, swap is swap), so this is
    # the root partition's UUID.
    uuid = run_capture(guest, chk, "root UUID from blkid",
                       "blkid -t TYPE=ext4 -s UUID -o value > /tmp/root-uuid.txt; cat /tmp/root-uuid.txt",
                       r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
    if uuid is None:
        return None
    if not run_cmd(guest, chk, "install Core from the on-media repo (offline)",
                   "dracinstall install --plan /tmp/plan.json --layout /tmp/layout.json --repo file:///mnt/cdrom/repo --pubkey /usr/share/dracpkg/dracos-repo-signing.pub --dracpkg-bin /usr/bin/dracpkg --log /tmp/install.log",
                   timeout=300):
        return None
    run_cmd(guest, chk, "installed system has /sbin/init + dracpkg + install log",
            "ls /mnt/target/sbin/init /mnt/target/usr/bin/dracpkg /mnt/target/var/log/dracinstall.log")
    run_cmd(guest, chk, "installed user drac in /etc/passwd",
            "grep -q '^drac:' /mnt/target/etc/passwd")
    # M5 verify runs 11–12: the installed root had no usable blkid
    # cache, so `blkid -t UUID=… -o device` as drac printed nothing
    # (block devices are 0660 root-only by design). The installer
    # now writes /etc/blkid.tab into the target plus /etc/blkid.conf
    # pointing blkid at it — NOT /run/blkid/blkid.tab: run 12 proved
    # dracinit's tmpfs over /run at every boot hides anything the
    # installer leaves there. The disk phase proves the unprivileged
    # lookup; this pins the mechanism.
    run_cmd(guest, chk, "installer wrote blkid cache with root UUID",
            f"grep -q '{uuid}' /mnt/target/etc/blkid.tab")
    run_cmd(guest, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
            "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
    run_cmd(guest, chk, "installer wrote /etc/dracos/cmdline",
            "grep -q 'root=UUID=' /mnt/target/etc/dracos/cmdline")
    # Kernel staging is the live media's job (M4/M5): the kernel +
    # live initramfs (current dracinit, with the early-boot root
    # switch) go into the target /boot, and the cmdline gains the
    # serial console so the driver can watch the installed boot.
    run_cmd(guest, chk, "stage kernel + live initramfs into target /boot",
            "mkdir -p /mnt/target/boot; cp /mnt/cdrom/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/vmlinuz-6.18.65-dracos; cp /mnt/cdrom/boot/initrd.img-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos; ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
    run_cmd(guest, chk, "cmdline: root=UUID + console=ttyS0",
            f"printf 'root=UUID={uuid} ro console=ttyS0' > /mnt/target/etc/dracos/cmdline; grep -q 'root=UUID={uuid} ro console=ttyS0' /mnt/target/etc/dracos/cmdline")
    start = len(guest.buf)
    if not run_cmd(guest, chk, "bootloader install (GRUB from the ISO trees)",
                   "dracinstall bootloader --plan /tmp/plan.json --layout /tmp/layout.json --grub-pc-dir /mnt/cdrom/usr/share/dracos/grub/pc --grub-efi-dir /mnt/cdrom/usr/share/dracos/grub/efi --log /tmp/install.log",
                   timeout=180):
        return None
    check_segment(guest, chk, f"bootloader mode {mode}",
                  start, rf"BOOTLOADER {mode}")
    check_segment(guest, chk, "bootloader ENTRIES 1", start, r"ENTRIES 1")
    if mode == "uefi":
        cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
    else:
        cfg = "/mnt/target/boot/grub/grub.cfg"
    run_cmd(guest, chk, "grub.cfg has the dracOS entry",
            f"grep -q \"menuentry 'dracOS'\" {cfg}")
    run_cmd(guest, chk, "grub.cfg linux line carries root=UUID + console=ttyS0",
            f"grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro console=ttyS0' {cfg}")
    run_cmd(guest, chk, "grub.cfg has exactly one linux line",
            f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
    # Unmount deepest first (EFI under /boot under /), then the cdrom.
    if mode == "uefi":
        run_cmd(guest, chk, "unmount target /boot/efi",
                "umount /mnt/target/boot/efi")
    run_cmd(guest, chk, "unmount target root", "umount /mnt/target")
    run_cmd(guest, chk, "unmount cdrom + sync", "umount /mnt/cdrom; sync")
    poweroff_via_sigterm(guest, chk)
    if guest.proc.poll() is None:
        chk.record("live guest powered off (no second QEMU on the disk)",
                   False, "QEMU still running after SIGTERM poweroff")
        return None
    return uuid


def rescue_diagnosis(guest):
    """Ask a rescue shell for its diagnosis. The guest may already
    have powered off (verify run 7: the rescue shell exited ~180 ms
    after entry, before the driver could send anything, and the
    bare send raised BrokenPipeError — killing the whole driver
    with a traceback and losing the summary). A dead guest is a
    diagnosis of its own: report it, never crash on it."""
    try:
        guest.send("echo M5-RESCUE-DIAG\n")
        guest.expect(r"M5-RESCUE-DIAG", timeout=30)
        guest.send("ls /etc/dracinit/services\n")
        guest.expect(r"services", timeout=30)
    except (BrokenPipeError, OSError):
        print("M5-RESCUE-DIAG unavailable: guest powered off before the diagnosis ran",
              flush=True)


def disk_phase(guest, chk, mode, root_uuid):
    """Reboot from the installed disk and prove the login prompt."""
    # Timeouts are 240 s, not 120: verify run 10's UEFI disk boot
    # ran the TCG guest ~10x slow (kernel time 16.5 s after 360 s
    # wall — the banner arrived after the 120 s window), while the
    # same installed disk boots to a login prompt in ~60 s wall
    # when the host is unloaded (repro 2026-11-28 08:17Z). The
    # checks are unchanged; only the patience is.
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
    ]:
        chk.record(name, guest.expect(pat, timeout=240))
    # The FIRST "boot target=" line is the initramfs dracinit
    # announcing its target BEFORE the root switch — matching it
    # alone passed verify run 6 while the boot had already fallen
    # to the rescue shell (blkid found no root UUID: no block
    # nodes in the initramfs /dev). The installed root's dracinit
    # prints the line a SECOND time after a successful switch, so
    # require that occurrence: only it proves the installed system
    # reached multi-user.target.
    m1 = expect_re(guest, r"boot target=multi-user\.target", timeout=240)
    if m1 is None:
        # The honest failure: did the installed boot fall to the
        # rescue shell (e.g. no /etc/dracinit/services units were
        # ever installed, so the target cannot start)?
        if re.search(rb"rescue shell", guest.buf):
            chk.record("installed boot fell to the rescue shell (no login prompt)",
                       False, "multi-user.target never started")
            rescue_diagnosis(guest)
            return False
        chk.record("installed boot target multi-user", False,
                   "neither multi-user.target nor a rescue shell appeared")
        return False
    m2 = expect_re(guest, r"boot target=multi-user\.target", timeout=240,
                   start=m1.end())
    if m2 is None:
        if re.search(rb"rescue shell", guest.buf):
            chk.record("installed boot fell to the rescue shell (no login prompt)",
                       False, "only the initramfs announcement appeared")
            rescue_diagnosis(guest)
            return False
        chk.record("installed boot target multi-user", False,
                   "only the initramfs announcement appeared — the installed root's dracinit never started")
        return False
    chk.record("installed boot target multi-user", True)
    if not login_as(guest, chk, "drac", password="correct-horse",
                    shell_marker="M5-DISK-OK"):
        return False
    guest.send("id\n")
    chk.record("login uid=1000(drac)",
               guest.expect(r"uid=1000\(drac\)", timeout=30))
    # The hostname check must match the command's own output line,
    # not the shell prompt: verify run 10 recorded PASS here while
    # `hostname` printed "(none)" — the bare `dracos` pattern
    # matched the "dracos$ " prompt already in the buffer (the
    # kernel hostname was never set; only dracgetty read
    # /etc/hostname). Anchor to the output line after the send.
    start = len(guest.buf)
    guest.send("hostname\n")
    chk.record("hostname dracos",
               expect_re(guest, r"(?m)^dracos\r?$", timeout=30,
                         start=start) is not None)
    guest.send("cat /proc/cmdline\n")
    chk.record("cmdline carries root=UUID + console=ttyS0 (from grub.cfg)",
               guest.expect(rf"root=UUID={root_uuid} ro console=ttyS0",
                            timeout=30))
    guest.send(f"blkid -t UUID={root_uuid} -o device\n")
    chk.record("blkid resolves installed root UUID",
               guest.expect(r"/dev/vda[0-9]", timeout=30))
    # util-linux rides in the Core group (verify run 10): the
    # installed root must carry blkid + the swap tools, or the
    # driver check above and zram.service both fail there.
    run_cmd(guest, chk, "installed system has dracpkg + dracinit + util-linux",
            "ls /usr/bin/dracpkg /sbin/dracinit /usr/bin/blkid /sbin/blkid /sbin/mkswap /sbin/swapon /sbin/swapoff")
    # No clean poweroff path: the installed root is locked, so the
    # drac shell cannot signal PID 1. Sync, then the host stops QEMU.
    run_cmd(guest, chk, "sync before host-side stop", "sync")
    chk.record("QEMU stopped from the host (installed root is locked; "
               "no clean poweroff path from the drac shell)", True)
    return True


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", required=True)
    ap.add_argument("--image", required=True)
    ap.add_argument("--mode", required=True, choices=["bios", "uefi"])
    ap.add_argument("--logdir", default="/tmp/p9m5-live")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    for p in (args.iso, args.image):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("M5-BOOT-FAIL: OVMF firmware missing under /usr/share/OVMF/")
            return 1
    vars_copy = os.path.join(args.logdir, "OVMF_VARS.fd")
    if args.mode == "uefi":
        shutil.copyfile(OVMF_VARS, vars_copy)

    chk = Check()
    log_live = os.path.join(args.logdir, f"m5-live-{args.mode}.serial")
    guest = LiveGuest(args.iso, args.image, args.mode, log_live, vars_copy)
    uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        uuid = live_phase(guest, chk, args.mode)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print(f"M5-LIVE-{args.mode.upper()}-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    if args.mode == "uefi":
        shutil.copyfile(OVMF_VARS, vars_copy)
    log_disk = os.path.join(args.logdir, f"m5-disk-{args.mode}.serial")
    guest2 = DiskGuest(args.image, args.mode, log_disk, vars_copy)
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest2, chk, args.mode, uuid)
    finally:
        if guest2.proc is not None and guest2.proc.poll() is None:
            guest2.proc.terminate()
            try:
                guest2.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                guest2.proc.kill()
        try:
            guest2.logf.close()
        except Exception:
            pass
    ok = chk.summary() and ok
    print(f"M5-LIVE-{args.mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
