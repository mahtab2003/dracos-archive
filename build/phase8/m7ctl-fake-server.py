#!/usr/bin/env python3
"""Fake dracinit control server for the M7 §E e2e.

Binds the REAL /run/dracinit.sock (so `dracinit ctl` and the
settings TUI need no test-only path override), logs every
request line to the log file given as argv[1], and replies with
canned OK/ERR lines. Run under sudo — only root can create
/run/dracinit.sock. Exits on SIGTERM/SIGINT (unlinking the
socket) or after 120 s without a connection, so a forgotten
server cannot squat on the socket path.
"""
import os
import signal
import socket
import sys

PATH = "/run/dracinit.sock"


def main():
    logpath = sys.argv[1]
    log = open(logpath, "a", buffering=1)
    if os.path.exists(PATH):
        os.unlink(PATH)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(PATH)
    os.chmod(PATH, 0o600)
    srv.listen(4)
    srv.settimeout(120)

    def stop(signum, frame):
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        while True:
            conn, _ = srv.accept()
            f = conn.makefile("rw")
            line = f.readline().strip()
            log.write(line + "\n")
            if line.startswith("STATUS"):
                f.write("OK dracdod.service running pid 1234; idle.service stopped\n")
            elif line == "START dracdod.service":
                f.write("OK started (pid 4321)\n")
            elif line == "STOP dracdod.service":
                f.write("OK stopped\n")
            elif line.startswith("START ") or line.startswith("STOP "):
                f.write("ERR unknown unit 'x'\n")
            else:
                f.write("ERR unknown command\n")
            f.flush()
            conn.close()
    except SystemExit:
        pass
    except socket.timeout:
        pass
    finally:
        srv.close()
        if os.path.exists(PATH):
            os.unlink(PATH)


if __name__ == "__main__":
    main()
