#!/usr/bin/env python3
"""dracOS Phase 6 M6 — QEMU integration test for dracpkg.

Boots the p6m6 Core image (p5m6 base + sysroot dracpkg/dracdisk/zstd +
signed test repos) in QEMU with one virtio-blk drive (vda, ext4) and
exercises the package manager end to end over the serial console:

  smoke      `zstd --version`, `dracpkg info` on a test .drac, a
             1-byte-tampered copy is refused.
  install    mount vda at /mnt/persist; `dracpkg update` + `install
             hello-drac` from the file:// v2 repo into a disk-backed
             root/state; file content is 0.1.0; `list` + `verify-
             installed` clean.
  sysupgrade dry-run shows 0.1.0 -> 0.2.0 and changes nothing; the
             real sysupgrade moves to 0.2.0, leaves an `applied`
             marker; `--status` / `--boot-check` (boot 1 of 3) /
             `--confirm-boot` clear it; verify-installed clean.
  powercut   switch to the v3 repo (adds hello-drac 0.3.0, a 4,000-
             file package whose apply takes tens of seconds — long
             enough for the driver poll to observe a partial state);
             start its sysupgrade in the background
             and poll until the marker is in-progress AND the file
             count under usr/share/hello-drac is strictly partial —
             proof the cut lands mid-apply — then SIGKILL QEMU.
  boot2      remount vda; the marker is still in-progress;
             `sysupgrade --boot-check` rolls the incomplete upgrade
             back; hello-drac is 0.2.0 again, no 0.3.0 files remain,
             verify-installed clean, no marker; a clean sysupgrade
             to 0.3.0 afterwards still works (the rollback did not
             corrupt the package DB).
  group      (M6 step 3) the v3 repo ships a signed groups.toml:
             `drac-tui` = [draclog, hello-drac]. `group list` shows
             it; `group install drac-tui` adds draclog only
             (hello-drac is already at 0.3.0) and the installed
             draclog binary runs; an unknown group fails; plain
             `remove draclog` works (the driver never exercised
             `remove` before step 3); re-install draclog, then
             `group remove drac-tui` removes both members and the
             DB is empty and clean again.

The install root and the state dir both live on the persistent drive,
so the power cut tests the real transaction machinery (file-level
backup + marker + restore), not tmpfs state that would vanish on
reboot. The dracinit `--boot-check` hook uses the default state dir
(/var/lib/dracpkg, tmpfs here), so boot2 invokes `--boot-check`
explicitly with the same --state-dir/--root — the code path is the
same; hook integration with a disk-backed state dir is a Phase 7/9
item for real disk installs.

Usage:
  test-m6-boot.py [--initrd PATH] [--scenario all|powercut] [--logdir DIR]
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
DRIVE = os.path.join(PHASE6_DIR, "m6-test-drive.img")

REPO_V2 = "file:///opt/dracpkg-test-repo-v2"
REPO_V3 = "file:///opt/dracpkg-test-repo-v3"
STATE = "/mnt/persist/state"
ROOT = "/mnt/persist/root"
PKG_V2 = "/opt/dracpkg-test-repo-v2/stable/x86_64/pool/hello-drac_0.2.0_x86_64.drac"

# dracpkg takes its options AFTER the subcommand (argv[1] must be
# the subcommand — flags before it print usage, RC=2; found
# 2026-11-26, first p6m6 run). update takes --state-dir but no
# --root; sysupgrade --status / --boot-check / --confirm-boot /
# --rollback take both.
SFLAGS = f"--state-dir {STATE} --root {ROOT}"
STATE_ONLY = f"--state-dir {STATE}"


def out_since(guest, mark):
    return guest.buf[mark:].decode(errors="replace")


def scenario_boot1(guest, chk):
    # --- smoke: zstd + dracpkg present, info + tamper -------------------
    run_rc(guest, chk, "zstd --version", "zstd --version RC=0")
    ok, mark = run_rc(guest, chk, f"dracpkg info {PKG_V2}",
                      "dracpkg info hello-drac 0.2.0 RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("info shows hello-drac 0.2.0, zstd framing",
                   "hello-drac" in out and "0.2.0" in out
                   and "zstd" in out)
    run_rc(guest, chk,
           f"cp {PKG_V2} /tmp/t.drac && printf '\\xFF' | dd of=/tmp/t.drac "
           "bs=1 seek=20 conv=notrunc 2>/dev/null",
           "stage tampered .drac")
    run_rc_fail(guest, chk, "dracpkg info /tmp/t.drac",
                "tampered .drac refused by dracpkg info")

    # --- persistent drive + install 0.1.0 from the v2 repo ---------------
    run_rc(guest, chk, "mkdir -p /mnt/persist && mount -t ext4 /dev/vda /mnt/persist",
           "mount ext4 test drive at /mnt/persist")
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V2} {STATE_ONLY}",
           "dracpkg update (v2 repo) RC=0")
    # NOTE: `install <name>` without --version installs the HIGHEST
    # version in the index (0.2.0 here) — the exact solver, by design.
    # The 0.1.0 -> 0.2.0 upgrade path needs 0.1.0 installed first, so
    # pin it (found 2026-11-26, second p6m6 run: install pulled 0.2.0).
    ok, mark = run_rc(guest, chk,
                      f"dracpkg install hello-drac --version 0.1.0 --repo {REPO_V2} {SFLAGS}",
                      "install hello-drac 0.1.0 RC=0")
    if ok:
        chk.record("install pulled hello-drac 0.1.0",
                   "hello-drac 0.1.0" in out_since(guest, mark))
    run_rc(guest, chk,
           "test \"$(cat /mnt/persist/root/usr/bin/hello-drac)\" = \"hello-drac 0.1.0\"",
           "installed file content is hello-drac 0.1.0")
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}", "dracpkg list RC=0")
    if ok:
        chk.record("list shows hello-drac 0.1.0",
                   "hello-drac" in out_since(guest, mark)
                   and "0.1.0" in out_since(guest, mark))
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after install")

    # --- sysupgrade 0.1.0 -> 0.2.0 (dry-run, then real) ------------------
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --dry-run --repo {REPO_V2} {SFLAGS}",
                      "sysupgrade --dry-run RC=0")
    if ok:
        chk.record("dry-run shows 0.1.0 -> 0.2.0",
                   "would upgrade hello-drac 0.1.0 -> 0.2.0"
                   in out_since(guest, mark))
    run_rc(guest, chk,
           "test \"$(cat /mnt/persist/root/usr/bin/hello-drac)\" = \"hello-drac 0.1.0\"",
           "dry-run changed nothing")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --repo {REPO_V2} {SFLAGS}",
                      "sysupgrade to 0.2.0 RC=0")
    if ok:
        chk.record("sysupgrade upgraded hello-drac 0.1.0 -> 0.2.0",
                   "upgraded hello-drac 0.1.0 -> 0.2.0"
                   in out_since(guest, mark))
    run_rc(guest, chk,
           "test \"$(cat /mnt/persist/root/usr/bin/hello-drac)\" = \"hello-drac 0.2.0\"",
           "installed file content is hello-drac 0.2.0")
    ok, mark = run_rc(guest, chk,
                      f"grep -q 'status = \"applied\"' {STATE}/sysupgrade.pending",
                      "pending marker is applied after sysupgrade")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --status {SFLAGS}",
                      "sysupgrade --status RC=0")
    if ok:
        chk.record("status shows applied, 0.1.0 -> 0.2.0",
                   "status: applied" in out_since(guest, mark)
                   and "0.1.0 -> 0.2.0" in out_since(guest, mark))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --boot-check {SFLAGS}",
                      "sysupgrade --boot-check RC=0")
    if ok:
        chk.record("boot-check counts unconfirmed boot 1 of 3",
                   "unconfirmed boot 1 of 3" in out_since(guest, mark))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --confirm-boot {SFLAGS}",
                      "sysupgrade --confirm-boot RC=0")
    if ok:
        chk.record("confirm-boot confirms the boot",
                   "sysupgrade boot confirmed" in out_since(guest, mark))
    # NOTE: do NOT write `test ! -f ...` — dracsh lexes `!` as a
    # pipeline negator anywhere it is followed by whitespace, so
    # `test ! -f x` runs `test` then `! -f` (command not found,
    # negated to RC=0) and the check passes vacuously (found
    # 2026-11-26, first p6m6 run — a Phase 3 dracsh debt). Assert
    # absence with `test -f` expecting failure instead.
    run_rc_fail(guest, chk,
                f"test -f {STATE}/sysupgrade.pending",
                "marker gone after confirm-boot")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --status {SFLAGS}",
                      "sysupgrade --status (nothing pending) RC=0")
    if ok:
        chk.record("status clear after confirm-boot",
                   "no sysupgrade pending" in out_since(guest, mark))
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after sysupgrade")

    # --- power cut: start the big 0.3.0 sysupgrade, kill mid-apply ------
    run_rc(guest, chk,
           f"dracpkg update --repo {REPO_V3} {STATE_ONLY}",
           "dracpkg update (v3 repo) RC=0")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --dry-run --repo {REPO_V3} {SFLAGS}",
                      "sysupgrade --dry-run (v3) RC=0")
    if ok:
        chk.record("dry-run shows 0.2.0 -> 0.3.0",
                   "would upgrade hello-drac 0.2.0 -> 0.3.0"
                   in out_since(guest, mark))
    # The mid-apply poll must be a SHORT command: dracsh echoes
    # char-by-char, so a ~200-char poll line costs seconds per
    # iteration and could miss the apply window entirely. Write the
    # poll as a script file once (before launch), then each poll is
    # just `sh /tmp/poll.sh` (~15 chars). The marker check is a plain
    # substring (`in-progress` occurs only in the status line), so no
    # nested quoting is needed.
    run_rc(guest, chk,
           "printf '%s\\n' '#!/bin/sh' "
           "'grep -q in-progress /mnt/persist/state/sysupgrade.pending 2>/dev/null; M=$?' "
           "'N=$(find /mnt/persist/root/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d \" \")' "
           "'echo POLL marker=$M files=$N' "
           "'test $M -eq 0 -a $N -gt 0 -a $N -lt 4000' > /tmp/poll.sh",
           "write /tmp/poll.sh")
    run_rc_fail(guest, chk, "sh /tmp/poll.sh",
                "poll script fails before launch (no marker yet)")
    # The launch must be a SHORT command: dracsh echoes char-by-char,
    # so the ~120-char sysupgrade line costs >10 s to echo and
    # send_marked resends it — launching the sysupgrade TWICE
    # (found 2026-11-26, m6 run 2: SYSUPGRADE_STARTED twice in the
    # serial log, two concurrent applies). Write it as a script file
    # once (like poll.sh), then each launch is just `sh
    # /tmp/launch.sh`. The script backgrounds dracpkg and exits;
    # dracpkg reparents to PID 1 and keeps running.
    run_rc(guest, chk,
           "printf '%s\\n' '#!/bin/sh' "
           f"'dracpkg sysupgrade --repo {REPO_V3} {SFLAGS} >/tmp/sysupgrade.log 2>&1 & ' "
           "'echo SYSUPGRADE_STARTED' > /tmp/launch.sh",
           "write /tmp/launch.sh")
    send_cmd(guest, "sh /tmp/launch.sh\n")
    # Poll until the apply is provably mid-flight: the marker is
    # in-progress AND the 0.3.0 file count is strictly partial
    # (0.2.0 has no files under usr/share/hello-drac; 0.3.0 has
    # 4,000). Only then cut the power — a fixed sleep could land
    # before the marker or after the apply. The expect timeout is
    # 3 s, not 10: a non-matching poll (RC=1) would otherwise burn
    # the whole 10 s, so each iteration costs ~14 s and the apply
    # slips between two polls — the m6 run-2 miss (38 polls, the
    # 1,200-file apply finished between polls 3 and 4). With a
    # 3 s timeout the iteration is ~4 s and the 4,000-file apply
    # takes tens of seconds, so several polls land inside the window.
    cut = False
    for _ in range(60):
        mark = send_marked(guest, "sh /tmp/poll.sh; echo RC=$?\n")
        if expect_fresh(guest, r"RC=0\r\n", mark, timeout=3):
            cut = True
            break
        time.sleep(0.2)
    chk.record("power cut landed mid-apply (marker in-progress + partial files)",
               cut)
    if not cut:
        # The apply finished (or never started) before we observed a
        # partial state: do NOT kill — a cut now would prove nothing.
        # Leave the guest up for the boot2 checks to report honestly.
        run_rc(guest, chk, "cat /tmp/sysupgrade.log",
               "sysupgrade log readable after missed cut")
        poweroff(guest, chk)
        return
    guest.proc.kill()  # power cut: SIGKILL, no clean shutdown
    rc = guest.wait_exit(timeout=10)
    chk.record("QEMU killed by SIGKILL (power cut)", rc == -9,
               f"exit={rc}")


def scenario_boot2(guest, chk):
    run_rc(guest, chk, "mkdir -p /mnt/persist && mount -t ext4 /dev/vda /mnt/persist",
           "mount ext4 test drive at /mnt/persist (boot2)")
    ok, mark = run_rc(guest, chk, f"cat {STATE}/sysupgrade.pending",
                      "pending marker readable after the cut")
    if ok:
        chk.record("marker is still in-progress after the cut",
                   'status = "in-progress"' in out_since(guest, mark))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --boot-check {SFLAGS}",
                      "sysupgrade --boot-check (boot2) RC=0")
    if ok:
        chk.record("boot-check rolled the incomplete upgrade back",
                   "incomplete sysupgrade rolled back" in out_since(guest, mark)
                   and "hello-drac" in out_since(guest, mark))
    run_rc(guest, chk,
           "test \"$(cat /mnt/persist/root/usr/bin/hello-drac)\" = \"hello-drac 0.2.0\"",
           "hello-drac is 0.2.0 again after rollback")
    run_rc(guest, chk,
           "test $(find /mnt/persist/root/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d ' ') -eq 0",
           "no partial 0.3.0 files remain after rollback")
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}", "dracpkg list (boot2) RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("list shows only hello-drac 0.2.0",
                   "hello-drac" in out and "0.2.0" in out
                   and "0.3.0" not in out)
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after rollback")
    run_rc_fail(guest, chk,
                f"test -f {STATE}/sysupgrade.pending",
                "marker gone after boot-check rollback")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --status {SFLAGS}",
                      "sysupgrade --status (boot2) RC=0")
    if ok:
        chk.record("status clear after rollback",
                   "no sysupgrade pending" in out_since(guest, mark))
    # The rollback must not have corrupted the package DB: a clean
    # sysupgrade to 0.3.0 afterwards still works.
    # NOTE: the 4,000-file apply takes well over the 60 s default —
    # every file is fsynced (backup + install, M6 durability fix) —
    # so give this one a 300 s window. Test3 proved the command
    # itself succeeds (RC=0 in the serial log, all 4,000 files
    # present, verify-installed clean); the driver had simply
    # stopped waiting at 60 s and recorded FAIL.
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --repo {REPO_V3} {SFLAGS}",
                      "clean sysupgrade to 0.3.0 after rollback RC=0",
                      timeout=300)
    if ok:
        chk.record("sysupgrade upgraded hello-drac 0.2.0 -> 0.3.0",
                   "upgraded hello-drac 0.2.0 -> 0.3.0"
                   in out_since(guest, mark))
    run_rc(guest, chk,
           "test $(find /mnt/persist/root/usr/share/hello-drac -type f 2>/dev/null | wc -l | tr -d ' ') -eq 4000",
           "all 4,000 hello-drac 0.3.0 files present")
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean at 0.3.0")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg sysupgrade --confirm-boot {SFLAGS}",
                      "confirm-boot at 0.3.0 RC=0")
    if ok:
        chk.record("confirm-boot confirms the 0.3.0 boot",
                   "sysupgrade boot confirmed" in out_since(guest, mark))

    # --- group install/remove (M6 step 3) ----------------------------------
    # The v3 repo (cached index + groups) ships groups.toml:
    # drac-tui = [draclog, hello-drac]. hello-drac is already at
    # 0.3.0, so the group install only adds draclog — the real
    # workspace-crate binary packaged as a .drac.
    ok, mark = run_rc(guest, chk,
                      f"dracpkg group list {STATE_ONLY}",
                      "dracpkg group list RC=0")
    if ok:
        chk.record("group list shows drac-tui with draclog + hello-drac",
                   "drac-tui: draclog, hello-drac" in out_since(guest, mark))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg group install drac-tui --repo {REPO_V3} {SFLAGS}",
                      "group install drac-tui RC=0")
    if ok:
        chk.record("group install installed draclog 0.1.0",
                   "installed draclog 0.1.0" in out_since(guest, mark))
    run_rc(guest, chk,
           "/mnt/persist/root/usr/bin/draclog --help",
           "installed draclog binary runs (--help RC=0)")
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}",
                      "dracpkg list (group) RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("list shows draclog 0.1.0 + hello-drac 0.3.0",
                   "draclog 0.1.0" in out and "hello-drac 0.3.0" in out)
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after group install")
    run_rc_fail(guest, chk,
                f"dracpkg group install drac-nope --repo {REPO_V3} {SFLAGS}",
                "group install of an unknown group fails")
    # Plain `remove` (never exercised by the driver before step 3).
    run_rc(guest, chk, f"dracpkg remove draclog {SFLAGS}",
           "dracpkg remove draclog RC=0")
    run_rc_fail(guest, chk,
                "test -f /mnt/persist/root/usr/bin/draclog",
                "draclog file gone after remove")
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}",
                      "dracpkg list (after remove) RC=0")
    if ok:
        out = out_since(guest, mark)
        chk.record("list shows only hello-drac 0.3.0 after remove",
                   "hello-drac 0.3.0" in out and "draclog" not in out)
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after remove")
    # Re-install draclog, then remove the whole group: both members
    # go and the DB is empty and clean again.
    run_rc(guest, chk,
           f"dracpkg install draclog --repo {REPO_V3} {SFLAGS}",
           "install draclog (plain) RC=0")
    ok, mark = run_rc(guest, chk,
                      f"dracpkg group remove drac-tui {SFLAGS}",
                      "group remove drac-tui RC=0")
    if ok:
        chk.record("group remove removed 2 packages",
                   "group drac-tui removed (2 package(s))"
                   in out_since(guest, mark))
    run_rc_fail(guest, chk,
                "test -f /mnt/persist/root/usr/bin/hello-drac",
                "hello-drac file gone after group remove")
    run_rc_fail(guest, chk,
                "test -f /mnt/persist/root/usr/bin/draclog",
                "draclog file gone after group remove")
    ok, mark = run_rc(guest, chk, f"dracpkg list {SFLAGS}",
                      "dracpkg list (after group remove) RC=0")
    if ok:
        chk.record("list empty after group remove",
                   "no packages installed" in out_since(guest, mark))
    run_rc(guest, chk, f"dracpkg verify-installed {SFLAGS}",
           "verify-installed clean after group remove")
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
    log_path = os.path.join(logdir, f"m6-{tag}-{stamp}.serial.log")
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
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE6_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")

    for p in (KERNEL, args.initrd):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1

    # Fresh 256 MiB drive, ext4, for boot1. Boot2 reuses it (the
    # filesystem — and the interrupted sysupgrade — must survive).
    make_drive(DRIVE, 256, zero=True)
    r = subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "dracpkg-test", DRIVE],
                       capture_output=True, text=True)
    if r.returncode != 0:
        print(f"mkfs.ext4 failed: {r.stdout} {r.stderr}", flush=True)
        return 1
    print(f"test drive: {DRIVE} (256 MiB, ext4)", flush=True)

    chk1, log1 = run_one(args.initrd, logdir, stamp, "powercut-boot1",
                         scenario_boot1)
    check_no_panic(log1, chk1, "no Rust panic in the boot1 log")
    ok1 = chk1.summary()
    chk2, log2 = run_one(args.initrd, logdir, stamp, "powercut-boot2",
                         scenario_boot2)
    check_no_panic(log2, chk2, "no Rust panic in the boot2 log")
    ok2 = chk2.summary()
    ok = ok1 and ok2

    print(f"RESULT: {'PASS' if ok else 'FAIL'} — phase6 m6 QEMU",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
