#!/usr/bin/env python3
"""Phase 5 M4 wireguard debug #4 — TCP banner probe (NOT a gate test).

Same guest setup as debug-wg-route.py, then probes the tunnel with
TCP instead of UDP: bash /dev/tcp/10.99.0.1/22 reads the host sshd's
banner through the tunnel. TCP/22 is already ACCEPTed by the host
UFW (INPUT -p tcp --dport 22), so this needs NO host firewall
change — it proves bidirectional tunnel traffic at the app level.
Also re-runs the SNTP tunnel query once to confirm the UFW
rejection is reproducible (host ICMP admin-prohibited, pcap
m4-debug-wg3).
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
log_path = os.path.join(LOGDIR, f"m4-debug-wg4-{stamp}.serial.log")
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
    time.sleep(6)  # let the handshake complete before probing
    tcp_probe = ("bash -c 'exec 3<>/dev/tcp/10.99.0.1/22; "
                 "IFS= read -r -t 5 banner <&3; echo BANNER=$banner; "
                 "exec 3>&-'\n")
    for c in ["wg show wg0",
              tcp_probe,
              f"dracnet time query {m4.WG_HOST_ADDR}:{m4.NTP_PORT}",
              "wg show wg0"]:
        m4.wait_prompt(guest)
        mark = m4.send_marked(guest, c)
        time.sleep(8)
        guest._drain()
        print(f"--- sent: {c.strip()[:60]}", flush=True)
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
