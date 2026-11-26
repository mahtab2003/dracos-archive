#!/usr/bin/env python3
"""Phase 5 M4b debug — interactive DHCP diagnosis in the p5m4 guest.

Boots the p5m4 image, logs in as root, and runs link/DHCP probes
step by step, dumping everything to the serial log. NOT a gate
test — a one-off diagnostic (do not count as a phase test).
"""
import importlib.util
import os
import sys
import time

_spec = importlib.util.spec_from_file_location(
    "m4_driver", os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py"))
m4 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(m4)

INITRD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p5m4-6.18.65-dracos.cpio.gz")
LOGDIR = os.path.expanduser("~/dracos/build/phase5/logs")
os.makedirs(LOGDIR, exist_ok=True)
stamp = time.strftime("%Y%m%d-%H%M%S")
log_path = os.path.join(LOGDIR, f"m4-debug-dhcp-{stamp}.serial.log")
chk = m4.phase2.Check()
guest = m4.NetGuest(INITRD, log_path)
print("booting...", flush=True)
assert guest.start(), "QEMU failed to start"
print("booting + logging in...", flush=True)
assert m4.boot_and_login_root(guest, chk), "boot/login failed"

cmds = [
    "dracnet link",
    "cat /proc/net/dev",
    "dracnet link",
    "dracnet profile apply eth0; echo RC=$?",
    "dracnet link",
    "ip addr",
    "ip route",
    "cat /proc/net/dev",
]
for c in cmds:
    m4.wait_prompt(guest)
    mark = m4.send_marked(guest, c + "\n")
    time.sleep(2)
    guest._drain()
    print(f"--- sent: {c}", flush=True)

m4.wait_prompt(guest)
m4.poweroff_via_sigterm(guest, chk)
guest.wait_exit(timeout=30)
print("done; serial log:", log_path)
print(chk.summary())
