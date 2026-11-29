#!/usr/bin/env python3
"""dracOS Phase 10 M2 — QEMU integration test for the aarch64 Core+TUI rootfs.

Boots the p10m2 aarch64 image (p8 base + aarch64 sysroot binaries + aarch64
busybox + aarch64 kernel modules + signed aarch64 TUI test repo, NO TUI
binaries pre-installed — the p8 Core-state invariant) in
qemu-system-aarch64 (-M virt, cortex-a57, 512 MB) and exercises the
stack over the serial console (ttyAMA0, the virt PL011):

  boot         kernel banner, dracinit PID 1, multi-user target,
               issue banner, root login; `uname -m` proves the guest
               is 64-bit AArch64 (aarch64).
  shell        dracsh -c smoke (arith), busybox applet (echo),
               drac-coreutils applets (ls, uname), `dracinit ctl
               status dracdod.service` against the REAL PID 1.
  dracbox      in-guest sandbox proof (the sysroot verify skips its
               dracbox smoke: qemu-user 6.2.0 returns EINVAL for
               unshare(CLONE_NEWUSER), so it cannot run under
               qemu-aarch64-static): `dracbox -- dracsh -c` runs,
               `--net=none --ro-root` runs as PID 1, and the
               `dracbox.run` audit record lands in
               /var/log/dracaudit.log. A wrong aarch64 seccomp
               filter would kill the child with SIGSYS, so this
               passing proves the filter too.
  core-state   the four TUI binaries absent before group install.
  repo         `dracpkg update` + `group list` + `group install
               drac-tui` from the signed file:// aarch64 repo (real
               .drac packages), `verify-installed` clean, then each
               TUI app's --help probe (non-interactive: the apps
               refuse a non-tty, so --help is the runnable proof —
               the sysroot verify already proved the same --help
               strings under the sysroot loader).
  remove       `group remove drac-tui` returns the guest to Core
               (binaries gone, verify-installed clean).
  drac         login as drac (uid 1000, wheel), wrong password
               rejected first.
  poweroff     clean poweroff via SIGTERM to PID 1.

What is NOT tested here (M2 debt, see build-rootfs-aarch64.sh): the
x86_64-only C userland (bash, iproute2, dropbear, wg, openvpn,
wpa_supplicant, nft) has no aarch64 cross-build yet and is absent
from the image; dracnet's firewall_up() degrades gracefully to
None without `nft`. The TUI apps are NOT driven interactively —
the 80x24 serial Screen driving is the p8 driver's job on x86_64;
here --help + the group round-trip is the M2 runnable proof.

Test passwords are the documented fixtures: root `dracos`, drac
`dracos42`.

Usage:
  test-p10m2-boot.py [--initrd PATH] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
import socket
import subprocess
import sys
import time

M4 = os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py")
spec = importlib.util.spec_from_file_location("m4_driver", M4)
m4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m4)

Guest = m4.phase2.Guest
Check = m4.phase2.Check
login_as = m4.phase2.login_as
poweroff_via_sigterm = m4.phase2.poweroff_via_sigterm

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/aarch64/initramfs-p10m2-6.18.65-dracos.cpio.gz"
)
KERNEL_AARCH64 = os.path.expanduser("~/dracos/images/aarch64/Image-6.18.65-dracos")
PHASE10_DIR = os.path.expanduser("~/dracos/build/phase10")
REPO_TUI = "file:///opt/dracpkg-test-repo-tui"
SOCK = "/tmp/dracos-p10m2-serial.sock"

ROOT_PASS = "dracos"
DRAC_PASS = "dracos42"
TUI_BINARIES = ["dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"]


class Aarch64Guest(Guest):
    """qemu-system-aarch64, -M virt -cpu cortex-a57, 512 MB (design §3).
    No netdev: the M2 scenario needs no network (file:// repo, serial
    only). Serial is the virt PL011 (console=ttyAMA0)."""

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            "qemu-system-aarch64", "-machine", "virt", "-cpu", "cortex-a57",
            "-m", "512",
            "-kernel", KERNEL_AARCH64,
            "-initrd", self.initrd,
            "-append", "console=ttyAMA0 panic=-1",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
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


def run_help(guest, chk, binary):
    """`<binary> --help` must exit 0 and print a usage line — the
    non-interactive runnable proof for a TUI app (it refuses a
    non-tty, so --help is the probe the sysroot verify uses too)."""
    mark = send_marked(guest, f"{binary} --help; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=0\r\n", mark, timeout=30)
    chk.record(f"{binary} --help RC=0", ok)
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record(f"{binary} --help prints usage",
                   f"usage: {binary}" in out)
    return ok


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=os.path.join(PHASE10_DIR, "p10m2-boot-logs"))
    args = ap.parse_args()

    for p in (KERNEL_AARCH64, args.initrd):
        if not os.path.exists(p):
            print(f"missing: {p}")
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "p10m2-boot.serial")
    chk = Check()
    guest = Aarch64Guest(args.initrd, log_path)
    if not guest.start():
        print("FAIL — QEMU did not start / serial socket never appeared",
              flush=True)
        return 1
    try:
        # --- boot + root login (m4 helper: banner, multi-user,
        # --- issue banner, root login, PATH export) ----------------
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1

        # --- the guest is 32-bit ----------------------------------
        mark = send_marked(guest, "uname -m\n")
        chk.record("guest uname -m is aarch64",
                   expect_fresh(guest, r"aarch64\r\n", mark, timeout=30))

        # --- dracsh smoke -----------------------------------------
        mark = send_marked(
            guest, "dracsh -c 'echo DRACSH_OK; x=$((6*7)); echo arith=$x'\n")
        chk.record("dracsh -c runs (DRACSH_OK)",
                   expect_fresh(guest, r"DRACSH_OK\r\n", mark, timeout=30))
        chk.record("dracsh arithmetic (arith=42)",
                   expect_fresh(guest, r"arith=42\r\n", mark, timeout=30))

        # --- busybox applet (the aarch64 static build) ---------------
        mark = send_marked(guest, "busybox echo BUSYBOX_OK\n")
        chk.record("busybox aarch64 runs (BUSYBOX_OK)",
                   expect_fresh(guest, r"BUSYBOX_OK\r\n", mark, timeout=30))

        # --- drac-coreutils applets -------------------------------
        run_rc(guest, chk, "drac-coreutils ls / | head -3",
               "drac-coreutils ls RC=0")
        run_rc(guest, chk, "drac-coreutils uname -s -r",
               "drac-coreutils uname RC=0")
        mark = send_marked(guest, "drac-coreutils uname -m\n")
        chk.record("drac-coreutils uname -m is aarch64",
                   expect_fresh(guest, r"aarch64\r\n", mark, timeout=30))

        # --- dracinit ctl against the real PID 1 -------------------
        run_rc(guest, chk, "dracinit ctl status dracdod.service",
               "dracinit ctl status dracdod.service RC=0")

        # --- dracbox in the guest (real kernel) --------------------
        # The sysroot verify SKIPS its dracbox smoke by design:
        # qemu-user 6.2.0 returns EINVAL for unshare(CLONE_NEWUSER),
        # so the smoke cannot run under qemu-aarch64-static (the i686
        # verify only passed it because i686 runs natively on the
        # x86_64 host). This is the aarch64 dracbox proof instead:
        # the same true + pid-1 + audit checks, inside the guest
        # against the real kernel. dracbox needs the aarch64 seccomp
        # filter (commit 0251bbc) — a wrong filter kills the child
        # with SIGSYS, so DRACBOX_OK passing here proves the filter.
        mark = send_marked(
            guest, "dracbox -- dracsh -c 'echo DRACBOX_OK'\n")
        chk.record("dracbox runs dracsh in sandbox (DRACBOX_OK)",
                   expect_fresh(guest, r"DRACBOX_OK\r\n", mark, timeout=30))
        mark = send_marked(
            guest, "dracbox --net=none --ro-root -- dracsh -c 'echo $$'\n")
        chk.record("dracbox --net=none --ro-root runs as PID 1",
                   expect_fresh(guest, r"\r\n1\r\n", mark, timeout=30))
        run_rc(guest, chk, "grep -q dracbox.run /var/log/dracaudit.log",
               "dracbox audit record present")

        # --- Core state: no TUI binary before group install -------
        for b in TUI_BINARIES:
            run_rc_fail(guest, chk, f"test -e /usr/bin/{b}",
                        f"Core state: /usr/bin/{b} absent before group install")

        # --- dracpkg repo path (signed aarch64 TUI repo) --------------
        mark = send_marked(guest, f"dracpkg update --repo {REPO_TUI}; echo RC=$?\n")
        chk.record("dracpkg update (aarch64 TUI repo) RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=60))
        mark = send_marked(guest, "dracpkg group list; echo RC=$?\n")
        chk.record("dracpkg group list RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=30))
        chk.record("group list shows drac-tui",
                   expect_fresh(guest, r"drac-tui", mark, timeout=30))
        mark = send_marked(
            guest, f"dracpkg group install drac-tui --repo {REPO_TUI}; echo RC=$?\n")
        chk.record("group install drac-tui RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=120))
        for b in TUI_BINARIES:
            run_rc(guest, chk, f"test -x /usr/bin/{b}",
                   f"/usr/bin/{b} present after group install")
        run_rc(guest, chk, "dracpkg verify-installed",
               "verify-installed clean after group install")

        # --- TUI apps run on aarch64 (--help probe) -------------------
        for b in TUI_BINARIES:
            run_help(guest, chk, b)

        # --- group remove returns the guest to Core ---------------
        mark = send_marked(guest, "dracpkg group remove drac-tui; echo RC=$?\n")
        chk.record("group remove drac-tui RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=120))
        for b in TUI_BINARIES:
            run_rc_fail(guest, chk, f"test -e /usr/bin/{b}",
                        f"/usr/bin/{b} gone after group remove")
        run_rc(guest, chk, "dracpkg verify-installed",
               "verify-installed clean after group remove")

        # --- login as drac (uid 1000, wheel) -----------------------
        guest.send("exit\n")
        chk.record("getty prompt for drac",
                   guest.expect(r"dracos login: ", timeout=120))
        guest.send("drac\n")
        chk.record("password prompt for drac",
                   guest.expect(r"Password: ", timeout=30))
        guest.send("wrongpass\n")
        chk.record("wrong drac password rejected",
                   guest.expect(r"Login incorrect", timeout=30))
        chk.record("re-prompt after wrong password",
                   guest.expect(r"Password: ", timeout=30))
        guest.send(DRAC_PASS + "\n")
        guest.send("echo DRAC_OK\n")
        chk.record("drac login with correct password",
                   guest.expect("\r\nDRAC_OK\r\n", timeout=30))
        mark = send_marked(guest, "id\n")
        chk.record("drac uid=1000",
                   expect_fresh(guest, r"uid=1000\(drac\)", mark, timeout=30))

        # --- clean poweroff (must run as ROOT: a uid-1000 shell
        # --- cannot signal root-owned PID 1 — the M1 run 1 proved it with
        # --- "kill: 1: Operation not permitted", 47/49) --------------
        guest.send("exit\n")
        if not login_as(guest, chk, "root", password=ROOT_PASS,
                        shell_marker="ROOT_OK"):
            return 1
        send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
        poweroff(guest, chk)
    finally:
        guest.stop()
    print(f"serial log: {log_path}")
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
