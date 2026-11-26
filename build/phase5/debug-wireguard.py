#!/usr/bin/env python3
"""Phase 5 M4 wireguard debug — one-off diagnostic (NOT a gate test).

Boots the p5m4 image, applies the DHCP profile, sets up the guest
wg0 + host wgtest exactly like the wireguard scenario, then dumps
`dracnet addr`, `dracnet route`, `ip route`, `wg show wg0` and tries
the SNTP query over the tunnel. Run 2 of the wireguard scenario got
a handshake but `dracnet time query 10.99.0.1:1123` failed with
EHOSTUNREACH — this shows whether the wg0 connected route exists.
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
log_path = os.path.join(LOGDIR, f"m4-debug-wg-{stamp}.serial.log")
chk = m4.phase2.Check()
ntp = None
guest = m4.NetGuest(INITRD, log_path)
try:
    ntp = m4.start_ntp_server()
    host_pub, guest_priv = m4.wg_host_setup()
    print("booting...", flush=True)
    assert guest.start(), "QEMU failed to start"
    assert m4.boot_and_login_root(guest, chk), "boot/login failed"
    m4.apply_dhcp_profile(guest, chk)
    m4.send_marked(guest, f"echo '{guest_priv}' > /tmp/wg-guest.key\n")
    m4.run_rc(guest, chk, "ip link add wg0 type wireguard", "wg0 created")
    m4.run_rc(guest, chk, "wg set wg0 private-key /tmp/wg-guest.key", "wg0 key set")
    m4.run_rc(guest, chk,
              f"wg set wg0 peer '{host_pub}' allowed-ips 10.99.0.0/24 "
              f"endpoint 10.0.2.2:{m4.WG_LISTEN_PORT} persistent-keepalive 5",
              "wg0 peer set")
    m4.run_rc(guest, chk, f"dracnet addr add wg0 {m4.WG_GUEST_ADDR}/24",
              "wg0 address added")
    m4.run_rc(guest, chk, "dracnet link set wg0 up", "wg0 up")
    for c in ["dracnet addr", "dracnet route", "ip route", "wg show wg0",
              f"dracnet time query {m4.WG_HOST_ADDR}:{m4.NTP_PORT}"]:
        m4.wait_prompt(guest)
        mark = m4.send_marked(guest, c + "\n")
        time.sleep(3)
        guest._drain()
        print(f"--- sent: {c}", flush=True)
    m4.wait_prompt(guest)
    m4.poweroff_via_sigterm(guest, chk)
    guest.wait_exit(timeout=30)
    print("done; serial log:", log_path)
    print(chk.summary())
finally:
    m4.stop_proc(ntp, "ntp test server")
    try:
        m4.wg_host_teardown()
    except Exception as e:
        print(f"wg teardown: {e}", flush=True)
    guest.stop()
