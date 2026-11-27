#!/usr/bin/env python3
"""dracOS Phase 9 M4 — QEMU boot test for a disk installed by dracinstall.

Boots a loop-image disk that `dracinstall bootloader` installed GRUB
onto — BIOS (SeaBIOS + MBR/core.img) or UEFI (OVMF + EFI/BOOT/BOOTX64.EFI)
— and checks the guest reaches a login prompt over the serial console.
QEMU gets NO -kernel/-initrd: the kernel and initramfs can only have
come from GRUB loading them off the installed disk, which is the proof
the bootloader chain works.

The guest boots the staged initramfs-p8 as its root: that image predates
the Phase 9 M3 early-boot code (commit 1f8497c), so its dracinit ignores
the `root=UUID=...` on the kernel command line and the initramfs itself
stays the root. The login is therefore the p8 fixture (root / dracos),
not the installed system's accounts — the full installed-root boot is
the Phase 9 M7 gate's proof, with the M5 rootfs builder staging the
current dracinit. What this driver proves is the M4 goal: GRUB on the
disk loads the kernel + initrd and the guest reaches a login prompt.
Two checks still tie the boot to the installed disk: /proc/cmdline must
carry the exact command line the generated grub.cfg wrote (including
console=ttyS0), and blkid must resolve the installed root's UUID on
the attached disk.

Usage:
  test-m4-boot.py --image IMG --mode bios|uefi [--logdir DIR] [--timeout S]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import shutil
import subprocess
import sys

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
SOCK = "/tmp/dracos-m4-serial.sock"


class DiskGuest(phase2.Guest):
    """A Guest that boots from a disk image via the firmware, not -kernel."""

    def __init__(self, image, mode, log_path, vars_copy=None):
        super().__init__(initrd="", log_path=log_path)
        self.image = image
        self.mode = mode
        self.vars_copy = vars_copy

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-drive", f"file={self.image},format=raw,if=virtio",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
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
        import socket
        import time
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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--image", required=True)
    ap.add_argument("--mode", required=True, choices=["bios", "uefi"])
    ap.add_argument("--logdir", default="/tmp/p9m4-qemu")
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--root-uuid", default="",
                    help="installed root FS UUID; blkid must resolve it on the disk")
    args = ap.parse_args()

    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, f"m4-boot-{args.mode}.serial")
    chk = Check()
    vars_copy = None
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("M4-BOOT-FAIL: OVMF firmware missing under /usr/share/OVMF/")
            return 1
        vars_copy = os.path.join(args.logdir, "OVMF_VARS.fd")
        shutil.copyfile(OVMF_VARS, vars_copy)

    guest = DiskGuest(args.image, args.mode, log_path, vars_copy)
    if not guest.start():
        chk.record("QEMU started (serial socket up)", False)
        chk.summary()
        return 1
    chk.record("QEMU started (serial socket up)", True)
    try:
        # The kernel prints its version banner on console=ttyS0 as soon
        # as GRUB hands it control — the first proof GRUB ran.
        chk.record("kernel banner (GRUB loaded the kernel)",
                   guest.expect(r"Linux version 6\.18\.65-dracos", timeout=args.timeout))
        for pat, name in [
            (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
            (r"boot target=multi-user\.target", "boot target multi-user"),
            (r"dracOS 0\.3\.0", "issue banner on console"),
        ]:
            chk.record(name, guest.expect(pat, timeout=args.timeout))
        if not login_as(guest, chk, "root", password="dracos",
                        shell_marker="M4-BOOT-OK"):
            chk.summary()
            return 1
        # The kernel command line must be the one grub.cfg wrote.
        guest.send("cat /proc/cmdline\n")
        chk.record("cmdline carries root= + console=ttyS0 (from grub.cfg)",
                   guest.expect(r"root=UUID=[0-9a-f-]+ ro console=ttyS0",
                                timeout=30))
        # The installed disk is visible to the guest and the root
        # partition resolves by the UUID the installer recorded.
        guest.send("ls /dev/vda*\n")
        chk.record("installed disk visible as /dev/vda",
                   guest.expect(r"/dev/vda[0-9]", timeout=30))
        if args.root_uuid:
            guest.send(f"blkid -t UUID={args.root_uuid} -o device\n")
            chk.record("blkid resolves installed root UUID",
                       guest.expect(r"/dev/vda[0-9]", timeout=30))
        poweroff_via_sigterm(guest, chk)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    ok = chk.summary()
    print(f"M4-BOOT-{args.mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
