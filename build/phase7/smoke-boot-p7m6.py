#!/usr/bin/env python3
"""dracOS Phase 7 M6 — smoke boot of the rebuilt kernel.

Boots the p7m6 kernel (images/x86_64/bzImage-6.18.65-dracos, now with
CONFIG_USER_NS=y) with the current p6m6 Core initramfs and waits for
the dracinit getty login prompt. Proves the rebuilt kernel actually
boots before the long M6 verify runs. No login is attempted; QEMU is
stopped by SIGTERM once the prompt is seen.

Usage: smoke-boot-p7m6.py [--initrd PATH] [--logdir DIR]
Exit 0 iff the kernel banner and the login prompt both appear.
"""
import argparse
import importlib.util
import os
import sys

M4 = os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py")
spec = importlib.util.spec_from_file_location("m4_driver", M4)
m4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m4)

Guest = m4.phase2.Guest
Check = m4.phase2.Check

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p6m6-6.18.65-dracos.cpio.gz"
)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase7/logs"))
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "smoke-boot-p7m6.log")
    chk = Check()
    guest = Guest(args.initrd, log_path)
    try:
        if not guest.start():
            print("SMOKE-BOOT: QEMU did not start", flush=True)
            return 1
        chk.record("kernel banner 6.18.65-dracos",
                   guest.expect(r"Linux version 6\.18\.65-dracos", timeout=60))
        chk.record("getty login prompt",
                   guest.expect(r"dracos login: ", timeout=120))
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"SMOKE-BOOT-EXIT={0 if ok else 1}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
