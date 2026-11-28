#!/usr/bin/env python3
"""One-off diagnostic: does the live ISO boot under UEFI far enough
for GRUB to load the kernel? Waits only for the kernel banner —
the proof that GRUB found and ran the ISO's grub.cfg. Used to
test the BOOTX64.EFI prefix hypothesis (verify run 1: the run-6
BOOTX64.EFI, prefix /EFI/dracos, drops to the grub> prompt).
"""
import argparse
import importlib.util
import os
import shutil
import sys

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)

M5 = os.path.expanduser("~/dracos/build/phase9/test-m5-live.py")
_m5spec = importlib.util.spec_from_file_location("m5_driver", M5)
m5 = importlib.util.module_from_spec(_m5spec)
_m5spec.loader.exec_module(m5)

OVMF_VARS = "/usr/share/OVMF/OVMF_VARS.fd"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", required=True)
    ap.add_argument("--image", default="/tmp/p9m5-a.img")
    ap.add_argument("--logdir", default="/tmp/p9m5-diag-prefix")
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    vars_copy = os.path.join(args.logdir, "OVMF_VARS.fd")
    shutil.copyfile(OVMF_VARS, vars_copy)
    log_path = os.path.join(args.logdir, "diag-prefix.serial")
    guest = m5.LiveGuest(args.iso, args.image, "uefi", log_path, vars_copy)
    chk = phase2.Check()
    try:
        if not guest.start():
            print("DIAG-FAIL: QEMU did not start")
            return 1
        chk.record("QEMU started (serial socket up)", True)
        ok = guest.expect(r"Linux version 6\.18\.65-dracos", timeout=120)
        chk.record("kernel banner (GRUB loaded the kernel from the ISO config)",
                   ok)
        if ok:
            ok = guest.expect(r"boot target=live\.target", timeout=120)
            chk.record("boot target live.target", ok)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"DIAG-PREFIX-EXIT={0 if ok else 1}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
