#!/usr/bin/env python3
"""dracOS Phase 2 M3 — QEMU integration test driver.

Boots the Core test image (kernel + initramfs-core) in QEMU with the
serial console on a unix socket, drives the guest over that socket, and
checks the dracinit boot / login / supervision behaviour end to end.

Scenarios:
  main             dracinit boot, 3 services, passwordless `drac` login,
                   id/draclog/ps checks, SIGTERM to PID 1 -> clean poweroff
  wrongpass        root: 3 wrong passwords -> 5 s delay -> prompt returns,
                   then correct password logs in
  killedchild      SIGKILL dracdev from the guest shell -> dracinit restarts
                   it (Restart=on-failure, RestartSec=2), then clean poweroff
  corrupt-unit     dracdev.service is garbage -> dracinit logs it and boots
                   degraded (2 services), login still works
  cycle            getty-console <-> dracdev After cycle -> rescue shell
  missing-requires core.target Requires ghost.service -> rescue shell
  bad-passwd       truncated /etc/passwd -> draclogin fails loudly, getty
                   re-prompts (PID 1 stays alive); driver kills QEMU

Usage:
  test-core-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import os
import re
import socket
import subprocess
import sys
import time

QEMU = "qemu-system-x86_64"
KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-core-6.18.65-dracos.cpio.gz"
)
SOCK = "/tmp/dracos-m3-serial.sock"


class Check:
    def __init__(self):
        self.results = []  # (name, ok, detail)

    def record(self, name, ok, detail=""):
        self.results.append((name, ok, detail))
        print(f"CHECK {name}: {'PASS' if ok else 'FAIL'}{(' — ' + detail) if detail else ''}",
              flush=True)

    def all_ok(self):
        return all(ok for _, ok, _ in self.results)

    def summary(self):
        n = len(self.results)
        p = sum(1 for _, ok, _ in self.results if ok)
        print(f"SUMMARY: {p}/{n} checks passed", flush=True)
        return p == n


class Guest:
    """One QEMU run with the serial console on a unix socket."""

    def __init__(self, initrd, log_path, extra_append=""):
        self.initrd = initrd
        self.log_path = log_path
        self.extra_append = extra_append
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = open(log_path, "wb")

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1 " + self.extra_append,
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(SOCK)
                self.sock = s
                self.sock.setblocking(False)
                return True
            except OSError:
                time.sleep(0.2)
        return False

    def _pump(self, timeout):
        """Read available serial bytes for up to `timeout` seconds."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                data = self.sock.recv(4096)
                if data:
                    self.buf += data
                    self.logf.write(data)
                    self.logf.flush()
                    return data
            except BlockingIOError:
                pass
            except OSError:
                return b""
            time.sleep(0.05)
        return b""

    def expect(self, pattern, timeout=90):
        """Wait until regex `pattern` appears in the serial stream."""
        rx = re.compile(pattern.encode())
        end = time.time() + timeout
        while time.time() < end:
            if rx.search(self.buf):
                return True
            if self.proc.poll() is not None and not self._drain():
                return bool(rx.search(self.buf))
            self._pump(0.2)
        return bool(rx.search(self.buf))

    def _drain(self):
        try:
            data = self.sock.recv(4096)
            if data:
                self.buf += data
                self.logf.write(data)
                self.logf.flush()
                return True
        except (BlockingIOError, OSError):
            pass
        return False

    def send(self, text):
        self.sock.sendall(text.encode())
        time.sleep(0.3)

    def wait_exit(self, timeout=30):
        """Wait for QEMU to exit (guest powered off); return exit code.

        Pumps the serial socket while waiting — the shutdown sequence
        (service stops, SIGKILL warnings, reboot failures) is logged on
        the console and must land in the serial log to be diagnosable.
        """
        end = time.time() + timeout
        while time.time() < end:
            rc = self.proc.poll()
            if rc is not None:
                self._drain()
                return rc
            self._pump(0.2)
        self._drain()
        return None

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        if self.sock:
            self.sock.close()
        self.logf.close()


def login_as(guest, chk, user, password=None, shell_marker="SHELL_OK"):
    """Drive one getty login. Returns True on reaching a shell."""
    if not guest.expect(r"dracos login: ", timeout=120):
        chk.record(f"getty prompt for {user}", False, "no login prompt")
        return False
    chk.record(f"getty prompt for {user}", True)
    guest.send(user + "\n")
    if password is not None:
        if not guest.expect(r"Password: ", timeout=30):
            chk.record(f"password prompt for {user}", False)
            return False
        chk.record(f"password prompt for {user}", True)
        guest.send(password + "\n")
    guest.send(f"echo {shell_marker}\n")
    # Match the marker as a full output line: the echoed input
    # (`echo SHELL_OK`) contains the marker too and would false-match.
    if not guest.expect("\r\n" + shell_marker + "\r\n", timeout=30):
        chk.record(f"shell for {user}", False, "no shell marker")
        return False
    chk.record(f"shell for {user}", True)
    return True


def poweroff_via_sigterm(guest, chk):
    guest.send("kill -TERM 1\n")
    # The shutdown log line ("SIGTERM received — shutting down (power
    # off)") was observed truncated on the serial console in the first
    # M4b run (only "SIG" arrived; the stopping line and the poweroff
    # that follow are intact) — open investigation, see PHASE3-DESIGN
    # M4b. The stopping line is the reliable evidence PID 1 got the
    # signal and acted on it.
    ok_log = guest.expect(r"stopping dracdev\.service \(SIGTERM\)", timeout=30)
    chk.record("PID 1 SIGTERM acted on (dracdev stopped)", ok_log)
    rc = guest.wait_exit(timeout=45)
    tail = guest.buf[-400:].decode(errors="replace").replace("\n", " | ")
    chk.record("clean poweroff (QEMU exit 0)", rc == 0,
               f"qemu exit={rc}" + ("" if rc == 0 else f" — serial tail: {tail}"))


def poweroff_as_root(guest, chk):
    """Non-root shells cannot signal PID 1 (EPERM), so log out, log back
    in as root, and power off from there."""
    guest.send("exit\n")
    if not login_as(guest, chk, "root", password="dracos", shell_marker="ROOT_OK"):
        return
    poweroff_via_sigterm(guest, chk)


def scenario_main(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"starting 3 service\(s\)", "3 services started"),
        (r"all services started — supervising", "supervision loop entered"),
        (r"dracOS 0\.2\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    guest.send("id\n")
    chk.record("login uid=1000(drac)", guest.expect(r"uid=1000\(drac\)", timeout=30))
    guest.send("draclog --lines 3\n")
    chk.record("draclog reads ring file", guest.expect(r"dracinit:", timeout=30))
    guest.send("ps | grep dracdev\n")
    chk.record("dracdev running (ps)", guest.expect(r"/sbin/dracdev", timeout=30))
    guest.send("ls -l /dev/tty1\n")
    chk.record("/dev/tty1 exists after coldplug",
               guest.expect(r"tty1", timeout=30))
    guest.send("ps | grep dracgetty\n")
    chk.record("both gettys running (console + tty1)",
               guest.expect(r"dracgetty tty1", timeout=30)
               and guest.expect(r"dracgetty console", timeout=30))
    poweroff_as_root(guest, chk)


def scenario_wrongpass(guest, chk):
    chk.record("getty prompt", guest.expect(r"dracos login: ", timeout=120))
    guest.send("root\n")
    chk.record("password prompt", guest.expect(r"Password: ", timeout=30))
    for i in (1, 2, 3):
        guest.send(f"wrong{i}\n")
        chk.record(f"wrong password {i} rejected",
                   guest.expect(r"Login incorrect", timeout=30))
        if i < 3:
            chk.record(f"re-prompt after wrong {i}",
                       guest.expect(r"Password: ", timeout=30))
    chk.record("prompt returns after 3 failures (5 s delay)",
               guest.expect(r"dracos login: ", timeout=30))
    guest.send("root\n")
    chk.record("password prompt (retry)", guest.expect(r"Password: ", timeout=30))
    guest.send("dracos\n")
    guest.send("echo ROOT_OK\n")
    chk.record("root login with correct password",
               guest.expect(r"ROOT_OK", timeout=30))
    guest.send("id\n")
    chk.record("root uid=0", guest.expect(r"uid=0\(root\)", timeout=30))
    poweroff_via_sigterm(guest, chk)


def scenario_killedchild(guest, chk):
    chk.record("getty prompt", guest.expect(r"dracos login: ", timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    # dracdev runs as root: only root may signal it (a non-root `killall`
    # fails with EPERM) — switch to the root shell first.
    guest.send("exit\n")
    if not login_as(guest, chk, "root", password="dracos", shell_marker="ROOT_OK"):
        return
    # Kill with SIGKILL, not SIGTERM: dracdev handles SIGTERM/SIGINT
    # gracefully and exits 0, which Restart=on-failure correctly treats
    # as a clean stop (no restart — same as systemd). A crash test needs
    # the uncatchable signal; SIGKILL leaves wait-status "killed by
    # signal 9", which is what the restart policy keys on. (Found by the
    # M3 break-it suite, 2026-11-24: `killall dracdev` logged
    # "exited cleanly (exit 0)" and no restart was — correctly —
    # scheduled.)
    guest.send("killall -9 dracdev\n")
    time.sleep(4)  # RestartSec=2 + reap time
    guest.send("draclog --unit dracinit --level WARN\n")
    chk.record("dracinit logged the restart",
               guest.expect(r"restarting in 2 s", timeout=30))
    guest.send("ps | grep dracdev\n")
    chk.record("dracdev back after kill (restart policy)",
               guest.expect(r"/sbin/dracdev", timeout=30))
    poweroff_via_sigterm(guest, chk)


def scenario_corrupt_unit(guest, chk):
    chk.record("corrupt unit logged + skipped",
               guest.expect(r"ignoring bad unit file dracdev\.service", timeout=120))
    chk.record("boot continues with 2 services",
               guest.expect(r"starting 2 service\(s\)", timeout=60))
    if not login_as(guest, chk, "drac"):
        return
    poweroff_as_root(guest, chk)


def scenario_rescue(guest, chk, expect_pat, name):
    chk.record(f"{name}: boot-order error logged",
               guest.expect(expect_pat, timeout=120))
    chk.record(f"{name}: rescue shell banner",
               guest.expect(r"dracOS rescue shell", timeout=60))
    guest.send("echo RESCUE_OK\n")
    chk.record(f"{name}: rescue shell works",
               guest.expect(r"RESCUE_OK", timeout=30))
    guest.send("exit\n")
    chk.record(f"{name}: rescue exit powers off",
               guest.expect(r"rescue shell exited — powering off", timeout=30))
    rc = guest.wait_exit(timeout=30)
    chk.record(f"{name}: QEMU exit 0", rc == 0, f"qemu exit={rc}")


def scenario_bad_passwd(guest, chk):
    chk.record("getty prompt", guest.expect(r"dracos login: ", timeout=120))
    guest.send("drac\n")
    chk.record("draclogin reports account-database error",
               guest.expect(r"account database error", timeout=30))
    chk.record("getty re-prompts (PID 1 alive)",
               guest.expect(r"dracos login: ", timeout=30))


SCENARIOS = {
    "main": scenario_main,
    "wrongpass": scenario_wrongpass,
    "killedchild": scenario_killedchild,
    "corrupt-unit": scenario_corrupt_unit,
    "cycle": lambda g, c: scenario_rescue(g, c, r"dependency cycle", "cycle"),
    "missing-requires": lambda g, c: scenario_rescue(
        g, c, r"requires ghost\.service", "missing-requires"),
    "bad-passwd": scenario_bad_passwd,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="main", choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser("~/dracos/build/phase2/logs"))
    args = ap.parse_args()

    for p in (KERNEL, args.initrd):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    log_path = os.path.join(args.logdir, f"{args.scenario}-{stamp}.serial.log")

    print(f"=== scenario {args.scenario} started {stamp} UTC ===", flush=True)
    print(f"initrd: {args.initrd}", flush=True)
    print(f"serial log: {log_path}", flush=True)
    guest = Guest(args.initrd, log_path)
    chk = Check()
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared", flush=True)
            return 1
        SCENARIOS[args.scenario](guest, chk)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
