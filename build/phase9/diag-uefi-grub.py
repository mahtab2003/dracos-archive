#!/usr/bin/env python3
"""One-off diagnostic: what does the ISO's UEFI GRUB see?

Boots the live ISO under OVMF, waits for the `grub>` prompt, and
asks GRUB itself: `set` (root/prefix), `ls`, `ls /EFI/dracos`,
then tries to load the config from both candidate locations.
The serial log is the diagnosis — do not guess from it, read it.
"""
import argparse
import importlib.util
import os
import sys
import time

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)

M5 = os.path.expanduser("~/dracos/build/phase9/test-m5-live.py")
_m5spec = importlib.util.spec_from_file_location("m5_driver", M5)
m5 = importlib.util.module_from_spec(_m5spec)
_m5spec.loader.exec_module(m5)

OVMF_CODE = "/usr/share/OVMF/OVMF_CODE.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS.fd"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", required=True)
    ap.add_argument("--logdir", default="/tmp/p9m5-diag-uefi")
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    import shutil
    vars_copy = os.path.join(args.logdir, "OVMF_VARS.fd")
    shutil.copyfile(OVMF_VARS, vars_copy)
    log_path = os.path.join(args.logdir, "diag-uefi.serial")
    guest = m5.LiveGuest(args.iso, "/dev/null", "uefi", log_path, vars_copy)
    # LiveGuest passes the image as a virtio drive; /dev/null is not a
    # valid drive file, so override: boot with no target disk at all.
    # (Rebuild the start command without the drive.)
    import socket
    import subprocess
    if os.path.exists(m5.SOCK_LIVE):
        os.unlink(m5.SOCK_LIVE)
    cmd = [
        m5.QEMU, "-m", "512",
        "-cdrom", args.iso,
        "-display", "none",
        "-serial", f"unix:{m5.SOCK_LIVE},server,nowait",
        "-monitor", "none",
        "-net", "none",
        "-drive", f"file={OVMF_CODE},if=pflash,format=raw,unit=0,readonly=on",
        "-drive", f"file={vars_copy},if=pflash,format=raw,unit=1",
    ]
    guest.proc = subprocess.Popen(
        cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    guest.sock = m5.wait_socket(m5.SOCK_LIVE)
    if guest.sock is None:
        print("DIAG-FAIL: QEMU serial socket never appeared")
        return 1
    if not guest.expect(r"grub> ", timeout=120):
        print("DIAG-FAIL: no grub> prompt (serial log has the boot)")
        guest.stop()
        return 1
    print("DIAG: grub> prompt reached")
    for line in [
        "set",
        "echo ROOT=$root PREFIX=$prefix",
        "ls",
        "ls /EFI/dracos",
        "ls (cd)/",
        "ls (cd)/boot/grub",
    ]:
        guest.send(line + "\n")
        time.sleep(1.5)
    guest.send("configfile /EFI/dracos/grub.cfg\n")
    time.sleep(3)
    guest.send("echo AFTER-CFG1\n")
    time.sleep(1.5)
    guest.send("configfile (cd)/boot/grub/grub.cfg\n")
    time.sleep(3)
    guest.send("echo AFTER-CFG2\n")
    time.sleep(2)
    guest.stop()
    print(f"DIAG-DONE: serial log at {log_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
