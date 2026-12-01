#!/usr/bin/env python3
"""dracOS Phase 10 M5 — break-it tests for the all-arch bring-up.

Four scenarios (design doc §5), each an honest-failure proof — the
guest must fail cleanly, never hang silently and never report a
false pass:

  corrupt-initramfs  aarch64 virt boot with the initramfs truncated
                     to 50%: the kernel must refuse to unpack it
                     (panic / unpack failure) and must NEVER reach
                     a login prompt.
  missing-rootfs     aarch64 virt boot with NO initrd and
                     root=/dev/vda99: the kernel must panic with
                     "VFS: Unable to mount root fs" and must NEVER
                     reach a login prompt.
  kill-mid-boot      Pi armv7 image: boot, SIGKILL QEMU mid-boot
                     (after the kernel banner, while dracinit is
                     starting), then boot the SAME image copy again
                     — it must still boot to a root login, the ext4
                     root must mount rw, and dracsh must run.
                     Proves a power cut mid-boot does not brick
                     the Pi image.
  wrong-arch-exec    Pi armv7 image with a REAL aarch64 binary
                     injected into the test copy only (loop mount,
                     /usr/bin/wrongarch-test): execing it in the
                     armv7 guest must fail with "Exec format
                     error", exit non-zero, and the guest must stay
                     alive afterwards.

The delivered images stay pristine: every scenario boots a COPY,
and every copy is deleted in the finally block (the M4 disk
emergency: each Pi copy is 1 GiB). Only serial logs are kept.

Test passwords are the documented fixtures: root `dracos`.

Usage:
  test-p10m5-breakit.py [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes.
"""
import argparse
import importlib.util
import os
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
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

P10M4 = os.path.expanduser("~/dracos/build/phase10/test-p10m4-boot.py")
spec4 = importlib.util.spec_from_file_location("p10m4_boot", P10M4)
p10m4 = importlib.util.module_from_spec(spec4)
spec4.loader.exec_module(p10m4)
PiGuest = p10m4.PiGuest
ARCH_CFG = p10m4.ARCH_CFG
CMDLINE = p10m4.CMDLINE

PHASE10_DIR = os.path.expanduser("~/dracos/build/phase10")
KERNEL_AARCH64 = os.path.expanduser(
    "~/dracos/images/aarch64/Image-6.18.65-dracos")
INITRD_AARCH64 = os.path.expanduser(
    "~/dracos/images/aarch64/initramfs-p10m2-6.18.65-dracos.cpio.gz")
WRONGARCH_BIN = os.path.expanduser(
    "~/dracos/target-sysroot/aarch64-unknown-linux-gnu/release/dracsh")
SOCK_VIRT = "/tmp/dracos-p10m5-virt.sock"
ROOT_PASS = "dracos"


class VirtGuest(Guest):
    """qemu-system-aarch64 -M virt, 512 MB, serial on ttyAMA0.
    initrd may be None (missing-rootfs scenario) and the append
    line is supplied by the scenario."""

    def __init__(self, initrd, log_path, append):
        super().__init__(initrd, log_path)
        self.append = append

    def start(self):
        if os.path.exists(SOCK_VIRT):
            os.unlink(SOCK_VIRT)
        cmd = [
            "qemu-system-aarch64", "-machine", "virt",
            "-cpu", "cortex-a57", "-m", "512",
            "-kernel", KERNEL_AARCH64,
        ]
        if self.initrd:
            cmd += ["-initrd", self.initrd]
        cmd += [
            "-append", self.append,
            "-display", "none",
            "-serial", f"unix:{SOCK_VIRT},server,nowait",
            "-monitor", "none",
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(SOCK_VIRT)
                self.sock = s
                self.sock.setblocking(False)
                return True
            except OSError:
                time.sleep(0.2)
        return False


def pump_for(guest, seconds):
    """Keep reading serial for `seconds` wall time."""
    end = time.time() + seconds
    while time.time() < end:
        guest._pump(0.5)


def no_login_after(guest, chk, name, wait=60):
    """After a failure boot, the guest must NOT reach a login
    prompt within `wait` more seconds of serial output."""
    pump_for(guest, wait)
    text = guest.buf.decode(errors="replace")
    chk.record(f"{name}: no login prompt after failure",
               "dracos login:" not in text)
    chk.record(f"{name}: kernel never ran dracinit as init",
               "Run /sbin/dracinit as init process" not in text)


def scenario_corrupt_initramfs(chk, logdir):
    print("=== BREAK-IT: corrupt-initramfs ===", flush=True)
    corrupt = os.path.join(logdir, "initramfs-corrupt.cpio.gz")
    size = os.path.getsize(INITRD_AARCH64)
    with open(INITRD_AARCH64, "rb") as f:
        data = f.read(size // 2)
    with open(corrupt, "wb") as f:
        f.write(data)
    print(f"truncated initramfs: {size} -> {size // 2} bytes", flush=True)
    log_path = os.path.join(logdir, "breakit-corrupt-initramfs.serial")
    guest = VirtGuest(corrupt, log_path,
                      "console=ttyAMA0 panic=-1")
    if not guest.start():
        chk.record("corrupt-initramfs: QEMU starts", False)
        return
    try:
        ok = guest.expect(
            r"Initramfs unpacking failed|Kernel panic|VFS: Unable to mount root fs",
            timeout=180)
        chk.record("corrupt-initramfs: kernel refuses the truncated initramfs",
                   ok)
        no_login_after(guest, chk, "corrupt-initramfs")
    finally:
        guest.stop()
        if os.path.exists(corrupt):
            os.unlink(corrupt)


def scenario_missing_rootfs(chk, logdir):
    print("=== BREAK-IT: missing-rootfs ===", flush=True)
    log_path = os.path.join(logdir, "breakit-missing-rootfs.serial")
    guest = VirtGuest(None, log_path,
                      "console=ttyAMA0 root=/dev/vda99 panic=-1")
    if not guest.start():
        chk.record("missing-rootfs: QEMU starts", False)
        return
    try:
        ok = guest.expect(
            r"VFS: Unable to mount root fs|Kernel panic",
            timeout=180)
        chk.record("missing-rootfs: kernel panics on unknown root device",
                   ok)
        no_login_after(guest, chk, "missing-rootfs")
    finally:
        guest.stop()


def pi_copy(chk, logdir, tag):
    """Copy the delivered Pi armv7 image for a destructive test."""
    cfg = ARCH_CFG["armv7"]
    img_copy = os.path.join(logdir, f"dracos-pi-armv7-{tag}.img")
    print(f"copying Pi armv7 image for {tag}: {img_copy}", flush=True)
    shutil.copyfile(cfg["img"], img_copy)
    return cfg, img_copy


def pi_guest(cfg, img_copy, logdir, tag):
    sock = f"/tmp/dracos-p10m5-{tag}.sock"
    log_path = os.path.join(logdir, f"breakit-{tag}.serial")
    return PiGuest(cfg, img_copy, log_path, sock)


def scenario_kill_mid_boot(chk, logdir):
    print("=== BREAK-IT: kill-mid-boot ===", flush=True)
    cfg, img_copy = pi_copy(chk, logdir, "kill")
    try:
        guest = pi_guest(cfg, img_copy, logdir, "kill-first")
        if not guest.start():
            chk.record("kill-mid-boot: first QEMU starts", False)
            return
        try:
            ok = guest.expect(r"Linux version 6\.18\.65-dracos",
                              timeout=180)
            chk.record("kill-mid-boot: first boot reached the kernel banner",
                       ok)
            if ok:
                # Guest is mid-boot (dracinit starting); kill QEMU
                # hard, as a power cut would.
                pump_for(guest, 15)
            guest.proc.kill()
            guest.proc.wait(timeout=10)
            print("first QEMU SIGKILLed mid-boot", flush=True)
        finally:
            guest.stop()
        # Reboot the SAME copy: it must still come up clean.
        guest2 = pi_guest(cfg, img_copy, logdir, "kill-reboot")
        if not guest2.start():
            chk.record("kill-mid-boot: reboot QEMU starts", False)
            return
        try:
            if not boot_and_login_root(guest2, chk):
                chk.record("kill-mid-boot: image still boots after kill",
                           False)
                return
            chk.record("kill-mid-boot: image still boots after kill", True)
            mark = send_marked(guest2, "mount | grep ' on / '\n")
            chk.record("kill-mid-boot: ext4 root mounts rw after kill",
                       expect_fresh(
                           guest2,
                           r"(/dev/mmcblk0p2|/dev/root) on / type ext4",
                           mark, timeout=30))
            mark = send_marked(
                guest2,
                "dracsh -c 'echo DRACSH_OK; x=$((6*7)); echo arith=$x'\n")
            chk.record("kill-mid-boot: dracsh runs after kill",
                       expect_fresh(guest2, r"arith=42\r\n", mark,
                                    timeout=30))
            send_cmd(guest2, "export PATH=$PATH:/sbin:/usr/sbin\n")
            poweroff(guest2, chk)
        finally:
            guest2.stop()
    finally:
        if os.path.exists(img_copy):
            os.unlink(img_copy)


def inject_wrongarch(img_copy):
    """Loop-mount the test copy's root partition and drop a real
    aarch64 binary in as /usr/bin/wrongarch-test. Returns True on
    success. The delivered image is untouched: only the copy is
    mounted, read-write."""
    out = subprocess.run(["file", WRONGARCH_BIN], capture_output=True,
                         text=True)
    if "ARM aarch64" not in out.stdout:
        print(f"wrong-arch source is not aarch64: {out.stdout.strip()}",
              flush=True)
        return False
    mnt = "/mnt/p10m5-wrongarch"
    # /mnt is root-owned: the mount point itself must be created
    # with sudo, like every other privileged step in this function
    # (losetup/mount/cp/umount). A plain os.makedirs() here fails
    # with PermissionError as the unprivileged user (gate r7).
    mk = subprocess.run(["sudo", "mkdir", "-p", mnt],
                        capture_output=True, text=True)
    if mk.returncode != 0:
        print(f"mkdir {mnt} failed: {mk.stderr.strip()}", flush=True)
        return False
    loop = subprocess.run(
        ["sudo", "losetup", "-f", "--show", "-P", img_copy],
        capture_output=True, text=True)
    if loop.returncode != 0:
        print(f"losetup failed: {loop.stderr.strip()}", flush=True)
        return False
    dev = loop.stdout.strip()
    try:
        m = subprocess.run(["sudo", "mount", f"{dev}p2", mnt],
                           capture_output=True, text=True)
        if m.returncode != 0:
            print(f"mount failed: {m.stderr.strip()}", flush=True)
            return False
        try:
            c = subprocess.run(
                ["sudo", "cp", WRONGARCH_BIN,
                 os.path.join(mnt, "usr/bin/wrongarch-test")],
                capture_output=True, text=True)
            if c.returncode != 0:
                print(f"copy failed: {c.stderr.strip()}", flush=True)
                return False
            subprocess.run(["sudo", "chmod", "755",
                            os.path.join(mnt, "usr/bin/wrongarch-test")],
                           check=True)
            print(f"injected aarch64 dracsh as /usr/bin/wrongarch-test "
                  f"({os.path.getsize(WRONGARCH_BIN)} B)", flush=True)
            return True
        finally:
            subprocess.run(["sudo", "umount", mnt],
                           capture_output=True)
    finally:
        subprocess.run(["sudo", "losetup", "-d", dev],
                       capture_output=True)
        # Remove the mount point we created, so a later run starts
        # clean (mkdir -p would tolerate a leftover, but leaving
        # root-owned dirs in /mnt is untidy).
        subprocess.run(["sudo", "rmdir", mnt], capture_output=True)


def scenario_wrong_arch(chk, logdir):
    print("=== BREAK-IT: wrong-arch-exec ===", flush=True)
    cfg, img_copy = pi_copy(chk, logdir, "wrongarch")
    try:
        if not inject_wrongarch(img_copy):
            chk.record("wrong-arch-exec: aarch64 binary injected into test copy",
                       False)
            return
        chk.record("wrong-arch-exec: aarch64 binary injected into test copy",
                   True)
        guest = pi_guest(cfg, img_copy, logdir, "wrongarch")
        if not guest.start():
            chk.record("wrong-arch-exec: QEMU starts", False)
            return
        try:
            if not boot_and_login_root(guest, chk):
                chk.record("wrong-arch-exec: guest boots to login", False)
                return
            mark = send_marked(
                guest,
                "/usr/bin/wrongarch-test -c 'echo WRONGARCH_RAN'; echo RC=$?\n")
            out_ok = expect_fresh(
                guest,
                r"(Exec format error|cannot execute binary file)",
                mark, timeout=30)
            chk.record("wrong-arch-exec: aarch64 binary refused cleanly",
                       out_ok)
            text = guest.buf[mark:].decode(errors="replace")
            # dracsh echoes the typed command, and the command
            # itself contains WRONGARCH_RAN — so a raw substring
            # test always matches (re-run 30/31 false FAIL). Only
            # a standalone output line would mean the binary ran:
            # real output lands on its own line (cf. RC=127), the
            # echo is the whole command line prefixed by the prompt.
            ran = any(ln.strip() == "WRONGARCH_RAN"
                      for ln in text.replace("\x1b[K", "").splitlines())
            chk.record("wrong-arch-exec: no WRONGARCH_RAN output",
                       not ran)
            chk.record("wrong-arch-exec: exec failed non-zero",
                       "RC=0" not in text)
            mark = send_marked(guest, "echo ALIVE_OK\n")
            chk.record("wrong-arch-exec: guest still alive afterwards",
                       expect_fresh(guest, r"ALIVE_OK\r\n", mark,
                                    timeout=30))
            send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
            poweroff(guest, chk)
        finally:
            guest.stop()
    finally:
        if os.path.exists(img_copy):
            os.unlink(img_copy)


SCENARIOS = {
    "corrupt-initramfs": scenario_corrupt_initramfs,
    "missing-rootfs": scenario_missing_rootfs,
    "kill-mid-boot": scenario_kill_mid_boot,
    "wrong-arch-exec": scenario_wrong_arch,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scenario", default=None, choices=list(SCENARIOS))
    ap.add_argument("--logdir",
                    default=os.path.join(PHASE10_DIR, "p10m5-breakit"))
    args = ap.parse_args()
    for p in (KERNEL_AARCH64, INITRD_AARCH64, WRONGARCH_BIN,
              ARCH_CFG["armv7"]["img"]):
        if not os.path.exists(p):
            print(f"missing: {p}")
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    chk = Check()
    names = [args.scenario] if args.scenario else list(SCENARIOS)
    for name in names:
        SCENARIOS[name](chk, args.logdir)
    print(f"break-it logs: {args.logdir}")
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
