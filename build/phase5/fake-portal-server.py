#!/usr/bin/env python3
"""Fake captive-portal server for `dracnet portal` verification.

Serves ONE canned HTTP response on 127.0.0.1:<port>, then exits.
Usage: fake-portal-server.py <port> <mode>
Modes: 204 | redirect | login200 | ok200
"""
import socket
import sys

RESPONSES = {
    "204": b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
    "redirect": (
        b"HTTP/1.1 302 Found\r\n"
        b"Location: http://portal.local/login\r\n"
        b"Connection: close\r\n\r\n"
    ),
    "login200": (
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n"
        b"Connection: close\r\n\r\n"
        b"<html><body>portal login - sign in to continue</body></html>"
    ),
    "ok200": (
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n"
        b"Connection: close\r\n\r\nSuccess\n"
    ),
}


def main():
    if len(sys.argv) != 3 or sys.argv[2] not in RESPONSES:
        print(f"usage: {sys.argv[0]} <port> <{'|'.join(RESPONSES)}>", file=sys.stderr)
        return 2
    port = int(sys.argv[1])
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as srv:
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", port))
        srv.listen(1)
        conn, _ = srv.accept()
        with conn:
            conn.settimeout(5)
            try:
                conn.recv(4096)
            except OSError:
                pass
            conn.sendall(RESPONSES[sys.argv[2]])
    return 0


if __name__ == "__main__":
    sys.exit(main())
