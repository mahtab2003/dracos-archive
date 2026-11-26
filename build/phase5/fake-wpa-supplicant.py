#!/usr/bin/env python3
"""Fake wpa_supplicant control interface (Phase 5, M5 host tests).

Binds a Unix datagram socket at <ctrl_dir>/<iface> and answers the
commands dracnet's WpaCtrl client sends, with canned replies taken
from real wpa_supplicant output shapes. Lets the `dracnet wifi ...`
CLI be exercised end to end on the VPS host with no radio and no
real daemon.

Usage: fake-wpa-supplicant.py <ctrl_dir> <iface>
Runs until killed. Commands are logged to stderr.
"""
import os
import socket
import sys

STATUS = (
    "bssid=02:00:00:00:01:02\n"
    "ssid=home-net\n"
    "id=0\n"
    "mode=station\n"
    "key_mgmt=WPA2-PSK\n"
    "wpa_state=COMPLETED\n"
    "ip_address=192.168.1.20\n"
)

SCAN_RESULTS = (
    "bssid / frequency / signal level / flags / ssid\n"
    "02:00:00:00:01:02\t2412\t-42\t[WPA2-PSK-CCMP][ESS]\thome-net\n"
    "02:00:00:00:01:03\t2437\t-67\t[ESS]\topen-cafe\n"
    "02:00:00:00:01:04\t5180\t-71\t[WEP][ESS]\told-router\n"
)

LIST_NETWORKS = (
    "network id / ssid / bssid / flags\n"
    "0\thome-net\tany\t[CURRENT]\n"
    "1\t\"quoted ssid\"\tany\t[DISABLED]\n"
)


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: fake-wpa-supplicant.py <ctrl_dir> <iface>", file=sys.stderr)
        return 2
    ctrl_dir, iface = sys.argv[1], sys.argv[2]
    os.makedirs(ctrl_dir, exist_ok=True)
    path = os.path.join(ctrl_dir, iface)
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    sock.bind(path)
    print(f"fake wpa_supplicant listening on {path}", file=sys.stderr, flush=True)
    while True:
        data, peer = sock.recvfrom(4096)
        cmd = data.decode("utf-8", "replace").strip()
        print(f"cmd: {cmd}", file=sys.stderr, flush=True)
        if cmd == "PING":
            reply = "PONG\n"
        elif cmd == "STATUS":
            reply = STATUS
        elif cmd == "SCAN":
            reply = "OK\n"
        elif cmd == "SCAN_RESULTS":
            reply = SCAN_RESULTS
        elif cmd == "LIST_NETWORKS":
            reply = LIST_NETWORKS
        elif cmd == "ADD_NETWORK":
            reply = "0\n"
        elif (
            cmd.startswith("SET_NETWORK")
            or cmd.startswith("ENABLE_NETWORK")
            or cmd.startswith("DISABLE_NETWORK")
            or cmd.startswith("REMOVE_NETWORK")
            or cmd in ("DISCONNECT", "REASSOCIATE", "SAVE_CONFIG", "RECONFIGURE")
        ):
            reply = "OK\n"
        else:
            reply = "FAIL\n"
        sock.sendto(reply.encode(), peer)


if __name__ == "__main__":
    sys.exit(main())
