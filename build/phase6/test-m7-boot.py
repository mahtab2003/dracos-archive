#!/usr/bin/env python3
"""dracOS Phase 6 M7 — gate driver: break-it + power-cut mid-install.

Boots the p6m6 Core image in QEMU with one virtio-blk drive (vda,
ext4) and exercises the adversarial cases the per-milestone
drivers did not cover (design §M7 breakit list):

  breakit        single boot:
    §1 bad packages (staged in the image under /opt/dracpkg-bad,
       crafted by build/phase6/mk-bad-pkgs.py): corrupt (flipped
       zstd byte), unsigned (no sig entry), traversal (payload
       `../evil`, signed with the repo key so the refusal is
       provably the tar path rule), setuid (mode 4755, signed).
       Each must fail BOTH `verify` and local-file `install`
       cleanly (non-zero exit, no panic), leave no DB record,
       and — for traversal — create no file outside the root.
    §2 tampered index: `update` from
       /opt/dracpkg-test-repo-v4-tampered (one flipped index
       byte, original .sig) must fail closed AND the cached
       index must stay usable (search still lists libfoo).
    §3 conflicting deps (repo-v4): install libbar (pins libfoo
       < 2.0.0); install appconf (needs libfoo >= 2.0.0) and
       `upgrade libfoo` must both refuse; install ghostdep
       (missing dep) must refuse; installing bad-unsigned by
       name must refuse at download-verify. Remove libbar, then
       appconf installs — the solver refuses, it is not a
       blanket failure. verify-installed clean throughout.
    §4 full disk: a 1 MiB tmpfs root, install of the 4,000-file
       hello-drac 0.3.0 must fail with ENOSPC, leave no DB
       record, and `list` must stay empty.
    §5 panic sweep — neither serial log may contain a Rust
       panic ("panicked").
  powercut       two boots: boot1 installs hello-drac 0.1.0, then
                 starts the 12,000-file 0.4.0 install in the
                 background and the driver SIGKILLs QEMU once the
                 STAGING dir holds a strictly partial file count
                 while the live tree is still empty — proof the cut
                 lands mid-stage (plain `install` stages every
                 file before placing any; the M6 power cut already
                 proved the sysupgrade path). Boot2 must show: the
                 DB still records 0.1.0 (the DB write is last),
                 the live tree is untouched (verify-installed
                 clean), no 0-byte .db records (the M6 step-2 bug
                 class), and re-running the install clears the
                 partial staging dir and completes cleanly with
                 all 12,000 files present.

The install root and the state dir both live on the persistent
drive, so the power cut tests the real install machinery, not
tmpfs state that would vanish on reboot.

Usage:
  test-m7-boot.py [--initrd PATH] [--scenario breakit|powercut|all] [--logdir DIR]
Exit 0 iff every check passes. The full serial logs are saved under --logdir.
"""
import argparse
import importlib.util
import os
import subprocess
import sys
import time

M4 = os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py")
spec = importlib.util.spec_from_file_location("m4_driver", M4)
m4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m4)

M7 = os.path.expanduser("~/dracos/build/phase4/test-m7-boot.py")
spec7 = importlib.util.spec_from_file_location("m7_driver", M7)
m7 = importlib.util.module_from_spec(spec7)
spec7.loader.exec_module(m7)

Guest = m4.phase2.Guest
Check = m4.phase2.Check
login_as = m4.phase2.login_as
poweroff_via_sigterm = m4.phase2.poweroff_via_sigterm
QEMU = m4.phase2.QEMU
KERNEL = m4.phase2.KERNEL
SOCK = m4.phase2.SOCK

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

SingleGuest = m7.SingleGuest
make_drive = m7.make_drive

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p6m6-6.18.65-dracos.cpio.gz"
)
PHASE6_DIR = os.path.expanduser("~/dracos/build/phase6")
DRIVE = os.path.join(PHASE6_DIR, "m7-test-drive.img")

REPO_V2 = "file:///opt/dracpkg-test-repo-v2"
REPO_V3 = "file:///opt/dracpkg-test-repo-v3"
REPO_V4 = "file:///opt/dracpkg-test-repo-v4"
REPO_V4_TAMPERED = "file:///opt/dracpkg-test-repo-v4-tampered"
BAD_DIR = "/opt/dracpkg-bad"
STATE = "/mnt/persist/state"
ROOT = "/mnt/persist/root"

# dracpkg takes its options AFTER the subcommand (argv[1] must be
# the subcommand — flags before it print usage, RC=2; found
# 2026-11-26, first p6m6 run). update takes --state-dir but no
# --root; install/verify take both via --root/--state-dir.
SFLAGS = f"--state-dir {STATE} --root {ROOT}"
STATE_ONLY = f"--state-dir {STATE}"


def out_since(guest, mark):
    return guest.buf[mark:].decode(errors="replace")


def mount_persist(guest, chk):
    run_rc(guest, chk, "mkdir -p /mnt/persist && mount -t ext4 /dev/vda /mnt/persist",
           "mount ext4 test drive at /mnt/persist")


def scenario_breakit(guest, chk):
    mount_persist(guest, chk)
    # Baseline: a good install works first, so the refusals below
    # are proven against working machinery, not a broken image.
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V2} {STATE_ONLY}",
           "dracpkg update (v2 repo) RC=0")
    run_rc(guest, chk,
           f"dracpkg install hello-drac --version 0.1.0 --repo {REPO_V2} {SFLAGS}",
           "install hello-drac 0.1.0 RC=0")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after baseline install")

    # --- §1 bad packages: verify + local-file install must refuse --
    for bad in ("bad-corrupt", "bad-unsigned", "bad-traversal", "bad-setuid"):
        pkg = f"{BAD_DIR}/{bad}_1.0.0_x86_64.drac"
        run_rc_fail(guest, chk, f"dracpkg verify {pkg}",
                    f"verify {bad} refused")
        run_rc_fail(guest, chk, f"dracpkg install {pkg} {SFLAGS}",
                    f"install {bad} (local file) refused")
    # The refusals left no DB record behind.
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}", "dracpkg list RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("list shows only hello-drac 0.1.0 after refusals",
                   "hello-drac 0.1.0" in out and "bad-" not in out)
    # The traversal payload must not have escaped the install root:
    # `../evil` relative to $ROOT is /mnt/persist/evil.
    run_rc_fail(guest, chk, "test -f /mnt/persist/evil",
                "traversal package created no file outside the root")
    run_rc_fail(guest, chk, "test -f /evil",
                "traversal package created no file at /evil")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after bad-package refusals")

    # --- §2 tampered index: update fails closed, cache survives -----
    # The good v4 index is cached first, so the search afterwards
    # proves the tampered update did not replace it.
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V4} {STATE_ONLY}",
           "dracpkg update (v4 repo) RC=0")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg search libfoo {STATE_ONLY}",
                      "search libfoo (good v4 index) RC=0")
    if ok:
        chk.record("search lists libfoo 1.0.0 + 2.0.0 from the good index",
                   "libfoo 1.0.0" in out_since(guest, mark)
                   and "libfoo 2.0.0" in out_since(guest, mark))
    run_rc_fail(guest, chk,
                f"dracpkg update --repo {REPO_V4_TAMPERED} {STATE_ONLY}",
                "update from tampered repo refused")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg search libfoo {STATE_ONLY}",
                      "search after tampered update RC=0")
    if ok:
        chk.record("cached index still usable after tampered update",
                   "libfoo 1.0.0" in out_since(guest, mark)
                   and "libfoo 2.0.0" in out_since(guest, mark))

    # --- §3 conflicting / missing deps (repo-v4) ---------------------
    run_rc_fail(guest, chk,
                f"dracpkg install bad-unsigned --repo {REPO_V4} {SFLAGS}",
                "install bad-unsigned by name refused at download-verify")
    run_rc(guest, chk,
           f"dracpkg install libbar --repo {REPO_V4} {SFLAGS}",
           "install libbar (pins libfoo 1.0.0) RC=0")
    run_rc_fail(guest, chk,
                f"dracpkg install appconf --repo {REPO_V4} {SFLAGS}",
                "install appconf refused (libfoo >= 2.0.0 vs libbar < 2.0.0)")
    run_rc_fail(guest, chk,
                f"dracpkg upgrade libfoo --repo {REPO_V4} {SFLAGS}",
                "upgrade libfoo refused (would break libbar)")
    run_rc_fail(guest, chk,
                f"dracpkg install ghostdep --repo {REPO_V4} {SFLAGS}",
                "install ghostdep refused (dependency ghost missing)")
    run_rc(guest, chk, f"dracpkg remove libbar {SFLAGS}",
           "remove libbar RC=0")
    run_rc(guest, chk,
           f"dracpkg install appconf --repo {REPO_V4} {SFLAGS}",
           "install appconf works once libbar is gone")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after conflict round-trip")

    # --- §4 full disk: 1 MiB tmpfs root, 4,000-file install ---------
    run_rc(guest, chk,
           "mkdir -p /mnt/small && mount -t tmpfs -o size=1M tmpfs /mnt/small",
           "mount 1 MiB tmpfs at /mnt/small")
    # The state dir must exist before `list` / `verify-installed`
    # read it (an install that fails before creating it would make
    # those commands error instead of reporting empty).
    run_rc(guest, chk, "mkdir -p /mnt/small/root /mnt/small/state",
           "mkdir small root + state")
    run_rc_fail(guest, chk,
                f"dracpkg install hello-drac --version 0.3.0 --repo {REPO_V3} "
                "--root /mnt/small/root --state-dir /mnt/small/state",
                "install on a full disk fails")
    ok, mark = run_rc(guest, chk,
                      "dracpkg list --root /mnt/small/root --state-dir /mnt/small/state",
                      "dracpkg list (small root) RC=0")
    if ok:
        chk.record("list empty after failed full-disk install",
                   "no packages installed" in out_since(guest, mark))
    run_rc_fail(guest, chk,
                "test -f /mnt/small/state/installed/hello-drac.db",
                "failed full-disk install left no DB record")
    ok, mark = run_rc(guest, chk,
                      "dracpkg verify-installed --root /mnt/small/root "
                      "--state-dir /mnt/small/state",
                      "verify-installed (small root) RC=0")
    if ok:
        chk.record("verify-installed clean on the empty small root",
                   "0 package(s)" in out_since(guest, mark))
    run_rc(guest, chk, "umount /mnt/small",
           "unmount small tmpfs")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean on the real root after full-disk test")
    poweroff(guest, chk)


def scenario_powercut_boot1(guest, chk, cut_flag):
    mount_persist(guest, chk)
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V2} {STATE_ONLY}",
           "dracpkg update (v2 repo) RC=0")
    run_rc(guest, chk,
           f"dracpkg install hello-drac --version 0.1.0 --repo {REPO_V2} {SFLAGS}",
           "install hello-drac 0.1.0 RC=0")
    # The cut target is the 12,000-file hello-drac 0.4.0 (repo-v4):
    # staging it (4,000-file 0.3.0 stages too fast to catch
    # reliably) takes long enough for the poll to land mid-stage.
    # The poll watches the STAGING dir, not the live tree: install
    # stages every file first and only then places them, so a cut
    # on a partial staging count with a still-empty live tree is
    # provably mid-stage, before anything went live.
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V4} {STATE_ONLY}",
           "dracpkg update (v4 repo) RC=0")
    # Short poll script + short launch script (dracsh echoes
    # char-by-char; long lines cost seconds and get resent — the
    # M6 lesson). N = staged 0.4.0 files, L = live 0.4.0 files.
    run_rc(guest, chk,
           "printf '%s\\n' '#!/bin/sh' "
           "'N=$(find /mnt/persist/state/staging/hello-drac-0.4.0/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d \" \")' "
           "'L=$(find /mnt/persist/root/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d \" \")' "
           "'echo POLL staged=$N live=$L' "
           "'test $N -gt 0 -a $N -lt 12000 -a $L -eq 0' > /tmp/poll.sh",
           "write /tmp/poll.sh")
    run_rc_fail(guest, chk, "sh /tmp/poll.sh",
                "poll script fails before launch (nothing staged yet)")
    run_rc(guest, chk,
           "printf '%s\\n' '#!/bin/sh' "
           f"'dracpkg install hello-drac --version 0.4.0 --repo {REPO_V4} {SFLAGS} >/tmp/install.log 2>&1 & ' "
           "'echo INSTALL_STARTED' > /tmp/launch.sh",
           "write /tmp/launch.sh")
    send_cmd(guest, "sh /tmp/launch.sh\n")
    # 150 polls at ~2-4 s each (~5-10 min): the pre-staging
    # verifies of the 12,000-file package are slow under the
    # TCG guest even after the M7 verify fixes, so the window
    # must comfortably cover them plus the staging itself.
    cut = False
    for _ in range(150):
        mark = send_marked(guest, "sh /tmp/poll.sh; echo RC=$?\n")
        if expect_fresh(guest, r"RC=0\r\n", mark, timeout=2):
            cut = True
            break
        time.sleep(0.2)
    cut_flag.append(cut)
    chk.record("power cut landed mid-stage (partial staging, empty live tree)",
               cut)
    if not cut:
        # The stage finished (or never started) before we observed
        # a partial state: do NOT kill — a cut now would prove
        # nothing, and boot2's cut-based assertions would cascade.
        # Leave the guest to power off cleanly; main() skips boot2.
        run_rc(guest, chk, "cat /tmp/install.log",
               "install log readable after missed cut")
        poweroff(guest, chk)
        return
    guest.proc.kill()  # power cut: SIGKILL, no clean shutdown
    rc = guest.wait_exit(timeout=10)
    chk.record("QEMU killed by SIGKILL (power cut)", rc == -9,
               f"exit={rc}")


def scenario_powercut_boot2(guest, chk):
    mount_persist(guest, chk)
    # The DB write is last and placement never started: the
    # interrupted install must still be recorded as 0.1.0, never
    # as a half-written 0.4.0, and the live tree must be untouched.
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}", "dracpkg list (boot2) RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("list still shows hello-drac 0.1.0 after the cut",
                   "hello-drac 0.1.0" in out and "0.4.0" not in out)
    run_rc(guest, chk,
           "test \"$(cat /mnt/persist/root/usr/bin/hello-drac)\" = \"hello-drac 0.1.0\"",
           "installed file content is still hello-drac 0.1.0")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after the cut (live tree untouched)")
    # No 0-byte DB records (the M6 step-2 bug class: a cut mid-DB-write).
    run_rc(guest, chk,
           f"test $(find {STATE}/installed -type f -size 0 2>/dev/null | wc -l | tr -d ' ') -eq 0",
           "no 0-byte DB records after the cut")
    # Repair: re-running the install clears the partial staging dir
    # (stage_package removes it first) and completes cleanly.
    ok, mark = run_rc(guest, chk,
                      f"dracpkg install hello-drac --version 0.4.0 "
                      f"--repo {REPO_V4} {SFLAGS}",
                      "install hello-drac 0.4.0 after the cut RC=0", timeout=300)
    if ok:
        chk.record("install upgraded hello-drac 0.1.0 -> 0.4.0",
                   "upgraded hello-drac 0.1.0 -> 0.4.0"
                   in out_since(guest, mark))
    run_rc(guest, chk,
           "test $(find /mnt/persist/root/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d ' ') -eq 12000",
           "all 12,000 hello-drac 0.4.0 files present after repair")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after repair")
    poweroff(guest, chk)


def check_no_panic(log_path, chk, name):
    """The serial log must contain no Rust panic."""
    try:
        with open(log_path, "rb") as f:
            data = f.read()
    except OSError as e:
        chk.record(name, False, f"cannot read log: {e}")
        return
    chk.record(name, b"panicked" not in data,
               "serial log contains 'panicked'" if b"panicked" in data else "")


def run_one(initrd, logdir, stamp, tag, scenario_fn):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    log_path = os.path.join(logdir, f"m7-{tag}-{stamp}.serial.log")
    print(f"serial log: {log_path}", flush=True)
    chk = Check()
    guest = SingleGuest(initrd, log_path, DRIVE)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            return chk, log_path
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return chk, log_path
        scenario_fn(guest, chk)
    finally:
        guest.stop()
    return chk, log_path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="all",
                    choices=["all", "breakit", "powercut"])
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE6_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")

    for p in (KERNEL, args.initrd):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1

    ok = True
    if args.scenario in ("all", "breakit"):
        # Fresh 256 MiB drive, ext4, for breakit.
        make_drive(DRIVE, 256, zero=True)
        r = subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "dracpkg-m7-test", DRIVE],
                           capture_output=True, text=True)
        if r.returncode != 0:
            print(f"mkfs.ext4 failed: {r.stdout} {r.stderr}", flush=True)
            return 1
        print(f"test drive: {DRIVE} (256 MiB, ext4)", flush=True)
        chk, log = run_one(args.initrd, logdir, stamp, "breakit",
                           scenario_breakit)
        check_no_panic(log, chk, "no Rust panic in the breakit log")
        ok = chk.summary() and ok
    if args.scenario in ("all", "powercut"):
        # Fresh drive again: the powercut boots need a clean DB.
        cut_flag = []
        make_drive(DRIVE, 256, zero=True)
        r = subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "dracpkg-m7-test", DRIVE],
                           capture_output=True, text=True)
        if r.returncode != 0:
            print(f"mkfs.ext4 failed: {r.stdout} {r.stderr}", flush=True)
            return 1
        chk1, log1 = run_one(args.initrd, logdir, stamp, "powercut-boot1",
                             lambda g, c: scenario_powercut_boot1(g, c, cut_flag))
        check_no_panic(log1, chk1, "no Rust panic in the boot1 log")
        ok1 = chk1.summary()
        if not cut_flag or not cut_flag[0]:
            # The cut was missed: boot2's cut-based assertions
            # would cascade, so the scenario ends here — the
            # missed-cut check in boot1 already recorded the FAIL.
            print("powercut: cut missed, skipping boot2", flush=True)
            ok = ok1 and ok
            print(f"RESULT: {'PASS' if ok else 'FAIL'} — phase6 m7 QEMU",
                  flush=True)
            return 0 if ok else 1
        chk2, log2 = run_one(args.initrd, logdir, stamp, "powercut-boot2",
                             scenario_powercut_boot2)
        check_no_panic(log2, chk2, "no Rust panic in the boot2 log")
        ok2 = chk2.summary()
        ok = ok1 and ok2 and ok

    print(f"RESULT: {'PASS' if ok else 'FAIL'} — phase6 m7 QEMU",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
