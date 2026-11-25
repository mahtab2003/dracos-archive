#!/usr/bin/env python3
"""dracOS Phase 5 M1 — one-off check that the p5 kernel actually booted.

Boots the M6 image with the staged bzImage-6.18.65-dracos and reads
/proc/config.gz in the guest: WIREGUARD/NF_TABLES/TUN must be =y.
Also prints the guest kernel version string.
"""
import importlib.util
import os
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

INITRD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m6-6.18.65-dracos.cpio.gz")
LOGDIR = os.path.expanduser("~/dracos/build/phase5/logs")


def main():
    os.makedirs(LOGDIR, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    log_path = os.path.join(LOGDIR, f"p5-kernel-config-{stamp}.serial.log")
    guest = Guest(INITRD, log_path)
    chk = Check()
    try:
        if not guest.start():
            print("FAIL — QEMU did not start", flush=True)
            return 1
        chk.record("dracinit banner (PID 1)",
                   guest.expect(r"starting \(PID 1\)", timeout=120))
        if not login_as(guest, chk, "root", password="root",
                        shell_marker="ROOT_OK"):
            return 1
        guest.send("uname -a\n")
        chk.record("guest kernel is 6.18.65-dracos",
                   guest.expect(r"6\.18\.65-dracos", timeout=30))
        guest.send(
            "zcat /proc/config.gz | grep -E "
            "'CONFIG_(WIREGUARD|NF_TABLES|NFT_MASQ|NFT_NAT|TUN|NFT_FIB_INET)='\n")
        for opt in ("WIREGUARD", "NF_TABLES", "NFT_MASQ", "NFT_NAT",
                    "TUN", "NFT_FIB_INET"):
            chk.record(f"guest /proc/config.gz: CONFIG_{opt}=y",
                       guest.expect(rf"CONFIG_{opt}=y", timeout=30))
        poweroff_via_sigterm(guest, chk)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — p5 kernel config check",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
