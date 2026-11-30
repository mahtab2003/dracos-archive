#!/usr/bin/env python3
"""dracOS Phase 10 M4 — QEMU boot test for the Pi disk images.

Boots a COPY of the Pi image (the delivered .img stays pristine: the
group-install round-trip writes to the root partition) on QEMU's Pi
machine with the SD card attached, root on the ext4 partition:

  aarch64  qemu-system-aarch64 -M raspi3b -cpu cortex-a53,
           kernel8.img (Image) + bcm2837-rpi-3-b.dtb
  armv7    qemu-system-arm -M raspi2b -cpu cortex-a7,
           kernel7.img (zImage) + bcm2836-rpi-2-b.dtb

Checks: kernel banner, dracinit PID 1, multi-user target, root login,
guest arch, root device is /dev/mmcblk0p2 (from /proc/cmdline + mount),
boot FAT partition mounts and holds config.txt/cmdline.txt/kernel/dtb,
dracsh/busybox/drac-coreutils smoke, dracbox in-guest proof, Core state,
dracpkg group install drac-tui from the bundled signed file:// repo +
--help probes + group remove, drac login (uid 1000, wrong password
rejected), clean poweroff.

The cmdline used here is the image's own cmdline.txt verbatim
(console=ttyAMA0,115200 — the PL011; console=serial0 yields no console
with this kernel/DTB, proven by the M4 manual runs). It lists a SINGLE
console on purpose: /dev/console is the last console listed, so
`console=tty1` would move dracinit's banner and the getty-console
login prompt to the framebuffer and leave the serial silent after the
kernel banner (boot r3, 2026-11-30).

Test passwords are the documented fixtures: root `dracos`, drac
`dracos42`.

Usage:
  test-p10m4-boot.py --arch aarch64|armv7 [--img PATH] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
import shutil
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

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

PHASE10_DIR = os.path.expanduser("~/dracos/build/phase10")
PI_DIR = os.path.join(PHASE10_DIR, "pi")
REPO_TUI = "file:///opt/dracpkg-test-repo-tui"
ROOT_PASS = "dracos"
DRAC_PASS = "dracos42"
TUI_BINARIES = ["dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"]

ARCH_CFG = {
    "aarch64": {
        "qemu": "qemu-system-aarch64",
        "machine": "raspi3b",
        "cpu": "cortex-a53",
        "kernel": os.path.expanduser(
            "~/dracos/images/aarch64/Image-6.18.65-dracos"),
        "dtb": os.path.join(PI_DIR, "boot-aarch64", "bcm2837-rpi-3-b.dtb"),
        "img": os.path.expanduser(
            "~/dracos/images/pi/dracos-pi-aarch64-0.1.0.img"),
        "uname": "aarch64",
        "kernel_img": "kernel8.img",
    },
    "armv7": {
        "qemu": "qemu-system-arm",
        "machine": "raspi2b",
        "cpu": "cortex-a7",
        "kernel": os.path.expanduser(
            "~/dracos/images/armv7/zImage-6.18.65-dracos"),
        "dtb": os.path.join(PI_DIR, "boot-armv7", "bcm2836-rpi-2-b.dtb"),
        "img": os.path.expanduser(
            "~/dracos/images/pi/dracos-pi-armv7-0.1.0.img"),
        "uname": "armv7l",
        "kernel_img": "kernel7.img",
    },
}
# The image's own cmdline.txt, verbatim. Single console on purpose:
# /dev/console is the LAST console listed, so a `console=tty1` here
# would silently move dracinit's banner and the getty-console login
# prompt to the framebuffer and leave the serial silent after the
# kernel banner (boot r3, 2026-11-30).
CMDLINE = ("console=ttyAMA0,115200 "
           "root=/dev/mmcblk0p2 rootfstype=ext4 rootwait rw "
           "init=/sbin/dracinit panic=-1")


class PiGuest(Guest):
    """QEMU Pi machine, SD card attached, root on mmcblk0p2."""

    def __init__(self, cfg, img_copy, log_path, sock):
        super().__init__(img_copy, log_path)
        self.cfg = cfg
        self.img_copy = img_copy
        self.sock_path = sock
        self.stderr_f = None

    def start(self):
        if os.path.exists(self.sock_path):
            os.unlink(self.sock_path)
        # QEMU stderr goes to a file, NOT /dev/null: the first M4 boot
        # runs failed with zero serial output and no diagnosis because
        # stderr was discarded — the real error ("Invalid SD card
        # size: 641 MiB") only surfaced in a manual re-run.
        self.stderr_f = open(
            os.path.join(os.path.dirname(self.log_path),
                         "qemu.stderr.log"), "wb")
        cmd = [
            self.cfg["qemu"], "-machine", self.cfg["machine"],
            # raspi3b/raspi2b in QEMU 6.2 demand exactly 1 GiB
            # ("Invalid RAM size, should be 1 GiB" at -m 512 — the
            # first M4 boot run). This bends the design's "guests
            # ≤512 MB" rule, but only as an allocation: QEMU pages
            # are demand-allocated and the guest touches ~100-200 MB;
            # the VPS has 4 GB swap behind it.
            "-cpu", self.cfg["cpu"], "-m", "1024",
            "-kernel", self.cfg["kernel"],
            "-dtb", self.cfg["dtb"],
            "-drive", f"file={self.img_copy},format=raw,if=sd",
            "-append", CMDLINE,
            "-display", "none",
            "-serial", f"unix:{self.sock_path},server,nowait",
            "-monitor", "none",
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=self.stderr_f)
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(self.sock_path)
                self.sock = s
                self.sock.setblocking(False)
                return True
            except OSError:
                time.sleep(0.2)
        return False

    def stop(self):
        super().stop()
        if self.stderr_f:
            self.stderr_f.close()
            self.stderr_f = None


def run_help(guest, chk, binary):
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
    ap.add_argument("--arch", required=True, choices=["aarch64", "armv7"])
    ap.add_argument("--img", default=None)
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()
    cfg = ARCH_CFG[args.arch]
    img = args.img or cfg["img"]
    logdir = args.logdir or os.path.join(PHASE10_DIR, f"p10m4-boot-{args.arch}")
    os.makedirs(logdir, exist_ok=True)
    sock = f"/tmp/dracos-p10m4-{args.arch}.sock"
    log_path = os.path.join(logdir, f"p10m4-boot-{args.arch}.serial")

    for p in (cfg["kernel"], cfg["dtb"], img):
        if not os.path.exists(p):
            print(f"missing: {p}")
            return 2

    # Boot a COPY: the group-install round-trip writes to the root
    # partition; the delivered image must stay pristine.
    img_copy = os.path.join(logdir, f"dracos-pi-{args.arch}-test.img")
    print(f"copying image for test boot: {img_copy}", flush=True)
    shutil.copyfile(img, img_copy)

    chk = Check()
    guest = PiGuest(cfg, img_copy, log_path, sock)
    if not guest.start():
        print("FAIL — QEMU did not start / serial socket never appeared",
              flush=True)
        print(f"QEMU exit code: {guest.proc.poll()}", flush=True)
        err_path = os.path.join(logdir, "qemu.stderr.log")
        try:
            with open(err_path, errors="replace") as f:
                print("--- QEMU stderr ---", flush=True)
                print(f.read(), flush=True)
        except OSError:
            print(f"(no QEMU stderr log at {err_path})", flush=True)
        guest.stop()
        return 1
    try:
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1

        # --- the guest is the right arch, root is the SD partition --
        mark = send_marked(guest, "uname -m\n")
        chk.record(f"guest uname -m is {cfg['uname']}",
                   expect_fresh(guest, cfg["uname"] + r"\r\n", mark,
                                timeout=30))
        mark = send_marked(guest, "cat /proc/cmdline\n")
        chk.record("cmdline root=/dev/mmcblk0p2",
                   expect_fresh(guest, r"root=/dev/mmcblk0p2", mark,
                                timeout=30))
        chk.record("cmdline init=/sbin/dracinit",
                   expect_fresh(guest, r"init=/sbin/dracinit", mark,
                                timeout=30))
        mark = send_marked(guest, "mount | grep ' on / '\n")
        # The kernel mounts the root= device as /dev/root (its alias
        # for the root= device), so /proc/mounts shows "/dev/root on /"
        # even though root=/dev/mmcblk0p2 is in the cmdline (boot r5:
        # armv7 61/62 on this check alone). Accept either spelling.
        chk.record("root mounted from /dev/mmcblk0p2",
                   expect_fresh(guest, r"(/dev/mmcblk0p2|/dev/root) on / type ext4",
                                mark, timeout=30))

        # --- boot FAT partition mounts in-guest ---------------------
        run_rc(guest, chk, "mkdir -p /mnt/boot",
               "mkdir /mnt/boot RC=0")
        run_rc(guest, chk, "mount -t vfat /dev/mmcblk0p1 /mnt/boot",
               "mount boot FAT partition RC=0")
        for f in ["config.txt", "cmdline.txt", cfg["kernel_img"],
                  "README-pi.txt"]:
            run_rc(guest, chk, f"test -f /mnt/boot/{f}",
                   f"boot partition holds {f}")
        mark = send_marked(guest, "ls /mnt/boot/*.dtb\n")
        chk.record("boot partition holds .dtb files",
                   expect_fresh(guest, r"\.dtb\r\n", mark, timeout=30))
        mark = send_marked(guest, "cat /mnt/boot/cmdline.txt\n")
        chk.record("in-guest cmdline.txt matches boot cmdline",
                   expect_fresh(guest, r"root=/dev/mmcblk0p2", mark,
                                timeout=30))

        # --- dracsh / busybox / drac-coreutils smoke ---------------
        mark = send_marked(
            guest, "dracsh -c 'echo DRACSH_OK; x=$((6*7)); echo arith=$x'\n")
        chk.record("dracsh -c runs (DRACSH_OK)",
                   expect_fresh(guest, r"DRACSH_OK\r\n", mark, timeout=30))
        chk.record("dracsh arithmetic (arith=42)",
                   expect_fresh(guest, r"arith=42\r\n", mark, timeout=30))
        mark = send_marked(guest, "busybox echo BUSYBOX_OK\n")
        chk.record("busybox runs (BUSYBOX_OK)",
                   expect_fresh(guest, r"BUSYBOX_OK\r\n", mark, timeout=30))
        run_rc(guest, chk, "drac-coreutils uname -s -r",
               "drac-coreutils uname RC=0")

        # --- dracinit ctl against the real PID 1 -------------------
        run_rc(guest, chk, "dracinit ctl status dracdod.service",
               "dracinit ctl status dracdod.service RC=0")

        # --- dracbox in the guest (real Pi kernel) -----------------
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

        # --- dracpkg repo path (bundled signed TUI repo) ------------
        mark = send_marked(guest, f"dracpkg update --repo {REPO_TUI}; echo RC=$?\n")
        chk.record("dracpkg update (TUI repo) RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=60))
        mark = send_marked(
            guest, f"dracpkg group install drac-tui --repo {REPO_TUI}; echo RC=$?\n")
        chk.record("group install drac-tui RC=0",
                   expect_fresh(guest, r"RC=0\r\n", mark, timeout=120))
        for b in TUI_BINARIES:
            run_rc(guest, chk, f"test -x /usr/bin/{b}",
                   f"/usr/bin/{b} present after group install")
        run_rc(guest, chk, "dracpkg verify-installed",
               "verify-installed clean after group install")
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

        # --- clean poweroff (must run as ROOT) ----------------------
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
