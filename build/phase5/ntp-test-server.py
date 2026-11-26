#!/usr/bin/env python3
"""Test NTP server for dracOS Phase 5 M4 QEMU integration.

Listens on UDP `port` (default 1123 — non-privileged, so the driver
runs it as the ubuntu user) and answers every request with a valid
NTP server reply whose receive/transmit timestamps are `offset`
seconds ahead of the host clock. The originate timestamp echoes the
client's transmit timestamp, as RFC 5905 requires (dracnet rejects a
reply whose originate does not match its request).

Usage: ntp-test-server.py [PORT] [OFFSET_SECONDS]
Runs until killed. No privileges needed.
"""
import socket
import struct
import sys
import time

NTP_UNIX_OFFSET = 2_208_988_800


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 1123
    offset = float(sys.argv[2]) if len(sys.argv) > 2 else 3600.0
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(("0.0.0.0", port))
    print(f"ntp test server: UDP {port}, offset +{offset}s", flush=True)
    while True:
        try:
            data, addr = sock.recvfrom(512)
        except OSError:
            continue
        if len(data) < 48:
            continue
        now = time.time() + offset
        secs = int(now) + NTP_UNIX_OFFSET
        frac = int((now % 1.0) * 4294967296.0)
        pkt = bytearray(48)
        pkt[0] = 0x24  # LI 0, VN 4, Mode 4 (server)
        pkt[1] = 2  # stratum 2
        pkt[24:32] = data[40:48]  # originate = client's transmit
        pkt[32:36] = struct.pack(">I", secs)
        pkt[36:40] = struct.pack(">I", frac)
        pkt[40:44] = struct.pack(">I", secs)
        pkt[44:48] = struct.pack(">I", frac)
        sock.sendto(bytes(pkt), addr)


if __name__ == "__main__":
    main()
