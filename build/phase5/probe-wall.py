#!/usr/bin/env python3
"""One-off probe: boot p5m6 image, apply default wall, dump live ruleset."""
import importlib.util, os, sys, time
M4 = os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py")
spec = importlib.util.spec_from_file_location("m4_driver", M4)
m4 = importlib.util.module_from_spec(spec); spec.loader.exec_module(m4)
Guest = m4.phase2.Guest; Check = m4.phase2.Check
boot_and_login_root = m4.boot_and_login_root
run_rc = m4.run_rc; NetGuest = m4.NetGuest
INITRD = os.path.expanduser("~/dracos/images/x86_64/initramfs-p5m6-6.18.65-dracos.cpio.gz")
LOG = os.path.expanduser("~/dracos/build/phase5/logs/probe-wall-20261126.serial.log")
chk = Check()
guest = NetGuest(INITRD, LOG)
try:
    assert guest.start(), "qemu did not start"
    assert boot_and_login_root(guest, chk), "boot/login failed"
    m4.apply_dhcp_profile(guest, chk)
    ok, mark = run_rc(guest, chk, "dracnet wall apply", "wall apply RC=0")
    ok, mark = run_rc(guest, chk, "nft list ruleset", "nft list ruleset RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        print("=== LIVE RULESET AFTER DEFAULT wall apply ===", flush=True)
        print(out, flush=True)
    ok, mark = run_rc(guest, chk,
        "nft list ruleset | grep -q 'tcp dport 22 ct state new limit rate 5/minute accept'",
        "grep ssh limit in live ruleset")
    ok, mark = run_rc(guest, chk, "dracnet wall show --tcp 22,80",
                      "wall show --tcp 22,80 RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        print("=== wall show --tcp 22,80 ===", flush=True)
        print(out, flush=True)
    chk.summary()
finally:
    guest.stop()
