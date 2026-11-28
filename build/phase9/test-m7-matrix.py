#!/usr/bin/env python3
"""dracOS Phase 9 M7 — gate matrix driver (BIOS only; UEFI is
covered by the M6 regression for ext4).

One scenario per invocation, each booting the live ISO in QEMU
and driving the REAL `dracinstall tui` installer over the serial
console — the same harness idiom as test-m6-tui.py (diff-renderer
fuzzy matching, `stty cols 80 rows 24`, TERM=xterm-256color,
root / dracos on the live media):

  full-disk     — 2 GiB disk: the TUI refuses on Summary
                  ("disk is 2048 MiB; the layout needs at least
                  2560 MiB"), no engine starts, no partition is
                  created, no install log is opened, and quitting
                  reports INSTALL-FAILED with the reason.
  corrupt-index — the on-media repo index with one byte changed
                  (a trailing space: the JSON still parses, the
                  Ed25519 signature no longer verifies): the
                  engine applies the layout, then fails at the
                  repo update; the TUI shows "Install failed",
                  the install log records "index signature
                  verification failed", no package group ever
                  installs, and quitting reports INSTALL-FAILED.
  powercut      — not written yet (M7 TODO)
  luks          — not written yet (M7 TODO)
  dual-boot     — not written yet (M7 TODO)
  btrfs         — not written yet (M7 TODO; the TUI filesystem
                  selector it needs landed in d94b409 — Tab +
                  Down on the Layout step picks btrfs)

Driver facts that are NOT product defects (recorded, not hidden):
- The TUI is a diff renderer: see test-m6-tui.py's docstring.
  This driver reuses its fuzzy helpers verbatim (imported, not
  copied) and only ever asserts text that changed on the
  transition being driven.
- The corrupt-index tamper is a copy, not the ISO itself: the
  live guest copies only index.json + index.json.sig into
  /tmp/repo-bad (the failure is at `dracpkg update`, before
  any package fetch, so no .drac files are needed there) and
  the TUI runs with --repo file:///tmp/repo-bad. Copying the
  whole pool into the 512 MB guest's tmpfs would not fit.
- The refusal paths: a plan `to_plan` rejects reaches the
  TUI through `install_refused`, which sets last_error so
  the exit line reports INSTALL-FAILED (fixed for M7; before
  it the exit line named only the step). The Alongside/Manual
  refusal inside `handle_key` still sets only the message —
  open debt, not exercised here.
- The full-disk boundary is exact, from plan.rs: BIOS +
  unencrypted Erase has 1024 MiB fixed (swap) + 1536 MiB
  minimum root for the TUI edition = 2560 MiB needed, so a
  2048 MiB disk refuses and a 3 GiB disk would pass.

Usage:
  test-m7-matrix.py --scenario NAME --iso ISO [--mode bios|uefi]
                    [--image IMG] [--logdir DIR]
Exit 0 iff every check passes; exit 2 if the scenario is not
written yet. Serial logs land under --logdir.
"""
import argparse
import importlib.util
import os
import shutil
import subprocess
import sys
import time

M6_DRIVER = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                         "test-m6-tui.py")
spec = importlib.util.spec_from_file_location("m6_driver", M6_DRIVER)
m6 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m6)

Check = m6.Check
login_as = m6.login_as
poweroff_via_sigterm = m6.poweroff_via_sigterm
run_cmd = m6.run_cmd
run_capture = m6.run_capture
LiveGuest = m6.LiveGuest
OVMF_CODE = m6.OVMF_CODE
OVMF_VARS = m6.OVMF_VARS
stripped_text = m6.stripped_text
fuzzy_contains = m6.fuzzy_contains
wait_fuzzy = m6.wait_fuzzy
wait_substring = m6.wait_substring
drive = m6.drive
select_disk_vda = m6.select_disk_vda
type_text = m6.type_text

# MiB the driver truncates the scenario image to. full-disk's
# 2048 is the refusal boundary (see the module docstring);
# the install scenarios take the M6 6 GiB size.
IMAGE_MIB = {
    "full-disk": 2048,
    "corrupt-index": 6144,
    "powercut": 6144,
    "luks": 6144,
    "dual-boot": 6144,
    "btrfs": 6144,
}


def boot_live(guest, chk):
    """Boot banner + login + the live-media preamble shared by
    every scenario (the M6 live_phase preamble, factored out).
    Returns True iff the guest is at a root shell with the
    cdrom mounted and the TUI prerequisites in place."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=live\.target", "boot target live.target"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="M7-LIVE-OK"):
        return False
    run_cmd(guest, chk, "PATH includes /usr/sbin",
            "export PATH=/usr/bin:/bin:/sbin:/usr/sbin; echo $PATH | grep -q /usr/sbin")
    run_cmd(guest, chk, "live marker /etc/dracos-live",
            "grep -q 'live media' /etc/dracos-live")
    run_cmd(guest, chk, "target disk + cdrom visible",
            "ls /dev/vda /dev/sr0")
    run_cmd(guest, chk, "dracinstall --help",
            "dracinstall --help 2>&1 | grep -q 'dracinstall install'")
    run_cmd(guest, chk, "mkfs.ext4 1.47.4 in the live rootfs",
            "mkfs.ext4 -V 2>&1 | grep -q 1.47.4")
    run_cmd(guest, chk, "mount the ISO cdrom",
            "mkdir -p /mnt/cdrom /mnt/target; mount -t iso9660 /dev/sr0 /mnt/cdrom")
    run_cmd(guest, chk, "on-media repo index present",
            "ls /mnt/cdrom/repo/stable/x86_64/index.json")
    run_capture(guest, chk, "on-media repo has 22 packages",
                "ls /mnt/cdrom/repo/stable/x86_64/pool/ > /tmp/pool.txt; grep -c '\\.drac$' /tmp/pool.txt",
                r"(?m)^\s*22\s*$")
    run_cmd(guest, chk, "GRUB trees on the ISO",
            "ls /mnt/cdrom/usr/share/dracos/grub/pc/sbin/grub-install /mnt/cdrom/usr/share/dracos/grub/efi/bin/grub-mkimage")
    run_cmd(guest, chk, "user password file written (drac / correct-horse)",
            "printf 'correct-horse\\n' > /tmp/user-pass; chmod 600 /tmp/user-pass; test -s /tmp/user-pass")
    run_cmd(guest, chk, "serial console sized 80x24 + TERM set",
            "export TERM=xterm-256color; stty cols 80 rows 24; stty size | grep -qx '24 80'")
    return chk.all_ok()


def drive_to_summary(guest, chk, repo=None, fs_down=0):
    """Drive the TUI from Welcome to Summary (Erase layout,
    encryption off, user drac / dracos, default edition) and
    return the stripped-stream offset of the Summary frame, or
    None. `repo` overrides the repo URL (--repo); `fs_down`
    picks a non-default root filesystem on the Layout step
    (Tab to the filesystem list, then that many Down presses)
    — 0 keeps ext4. Every Enter is "\\r"."""
    cmd = ("dracinstall tui --user-password-file /tmp/user-pass "
           "--target-root /mnt/target --log /tmp/install.log")
    if repo is not None:
        cmd += f" --repo {repo}"
    cmd += "; echo M7-TUI-EXIT rc=$?\n"
    start = len(stripped_text(guest.buf))
    guest.send(cmd)
    ok = wait_fuzzy(guest, "Welcome to dracOS", 60, start) is not None
    chk.record("TUI welcome renders", ok)
    if not ok:
        return None
    ok, disk_start = drive(guest, chk, "Welcome -> Disk", "\r",
                           "Choose a disk")
    if not ok:
        return None
    if not select_disk_vda(guest, chk, disk_start):
        return None
    ok, _ = drive(guest, chk, "Disk -> Layout", "\r",
                  "Partition layout",
                  [("Erase disk and install dracOS", "layout offers Erase (default)")])
    if not ok:
        return None
    if fs_down > 0:
        # Tab moves the cursor to the filesystem list (the
        # User step's Tab idiom); Down picks the next entry.
        guest.send("\t")
        time.sleep(0.5)
        guest._pump(0.5)
        for _ in range(fs_down):
            guest.send("\x1b[B")
            time.sleep(0.5)
            guest._pump(0.5)
    ok, _ = drive(guest, chk, "Layout -> Encryption", "\r",
                  "Encryption",
                  [("[ ] Encrypt the root partition", "encryption off by default")])
    if not ok:
        return None
    ok, _ = drive(guest, chk, "Encryption -> User", "\r",
                  "and hostname")
    if not ok:
        return None
    type_text(guest, "drac")
    guest.send("\t")  # next field: hostname
    type_text(guest, "dracos")
    ok, _ = drive(guest, chk, "User -> Edition (fields accepted)", "\r",
                  "Editio",
                  [("Core + TUI", "edition offers Core + TUI (default)")])
    if not ok:
        return None
    ok, summary_start = drive(guest, chk, "Edition -> Summary", "\r",
                              "Summary",
                              [("Review the install", "summary shows the plan")])
    if not ok:
        return None
    return summary_start


def quit_tui_expect_failed(guest, chk, reason_needle):
    """Ctrl-C out of the TUI and expect the exit lines: the
    quit line naming the step, an INSTALL-FAILED line, and the
    reason somewhere in that line. The reason is checked as a
    separate substring AFTER the INSTALL-FAILED marker, not
    adjacent to it: the engine-failure path reports the full
    error chain ("INSTALL-FAILED packages-update: ... exited
    exit status: 1: dracpkg update: index signature
    verification failed"), so "INSTALL-FAILED <reason>"
    contiguously never appears (matrix run 1, 35/36 — a driver
    bug, not a product defect). The region starts at the quit
    (captured before Ctrl-C), so a reason shown earlier on the
    Summary screen cannot pass it. Then prove the shell is
    back. Returns True iff all hold."""
    start = len(stripped_text(guest.buf))
    guest.send("\x03")
    ok = wait_substring(guest, "INSTALLER-QUIT step=Summary", 30, start)
    chk.record("exit line names the Summary step", ok)
    if not ok:
        return False
    ok = wait_substring(guest, "INSTALL-FAILED", 30, start)
    chk.record("exit line reports INSTALL-FAILED", ok)
    if not ok:
        return False
    # The reason must follow the INSTALL-FAILED marker in the
    # post-quit region (the region holds only the two exit
    # lines and the shell echo, so this is the same line).
    end = time.time() + 30
    found = False
    while time.time() < end:
        region = stripped_text(guest.buf)[start:]
        i = region.find("INSTALL-FAILED")
        if i >= 0 and reason_needle in region[i:]:
            found = True
            break
        guest._pump(0.2)
    chk.record(f"exit line reports INSTALL-FAILED ({reason_needle})", found)
    if not found:
        return False
    guest.send("echo M7-SHELL-BACK\n")
    ok = guest.expect("\r\nM7-SHELL-BACK\r\n", timeout=30)
    chk.record("shell back after the TUI quits", ok)
    return ok


def scenario_full_disk(iso, image, mode, logdir):
    """2 GiB disk: the plan validation refuses on Summary.
    Nothing is written: no engine, no partition, no log."""
    chk = Check()
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-full-disk-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        if not boot_live(guest, chk):
            chk.summary()
            return 1
        summary_start = drive_to_summary(guest, chk)
        if summary_start is None:
            chk.summary()
            return 1
        # Enter on Summary: to_plan fails, install_refused
        # shows the first validation error on the Summary step.
        start = len(stripped_text(guest.buf))
        guest.send("\r")
        ok = wait_fuzzy(guest, "disk is 2048 MiB", 30, start) is not None
        chk.record("refusal names the 2048 MiB disk", ok)
        ok = wait_fuzzy(guest, "layout needs at least 2560 MiB", 30, start) is not None
        chk.record("refusal names the 2560 MiB minimum", ok)
        # The engine never started: no "Installing" anywhere
        # after the Summary frame arrived.
        after = stripped_text(guest.buf)[summary_start:]
        chk.record("no engine started (no Installing after Summary)",
                   "Installing" not in after)
        if not quit_tui_expect_failed(guest, chk, "disk is 2048 MiB"):
            chk.summary()
            return 1
        run_cmd(guest, chk, "no partition was created (no /dev/vda1)",
                "test ! -e /dev/vda1")
        run_cmd(guest, chk, "no install log was opened",
                "test ! -e /tmp/install.log")
        poweroff_via_sigterm(guest, chk)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    ok = chk.summary()
    print(f"M7-FULL-DISK-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


def scenario_corrupt_index(iso, image, mode, logdir):
    """One byte changed in the on-media repo index: the Ed25519
    signature no longer verifies, so `dracpkg update` fails
    and the install stops before any package is fetched."""
    chk = Check()
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-corrupt-index-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        if not boot_live(guest, chk):
            chk.summary()
            return 1
        # Stage the tampered repo: only the index + signature
        # are needed (the failure is at update, before any
        # package fetch), and a trailing space keeps the JSON
        # parseable while breaking the signature over the bytes.
        run_cmd(guest, chk, "tampered repo dir staged (index + signature only)",
                "mkdir -p /tmp/repo-bad/stable/x86_64 && cp /mnt/cdrom/repo/stable/x86_64/index.json /mnt/cdrom/repo/stable/x86_64/index.json.sig /tmp/repo-bad/stable/x86_64/")
        run_cmd(guest, chk, "index.json tampered (one trailing byte)",
                "printf ' ' >> /tmp/repo-bad/stable/x86_64/index.json")
        run_cmd(guest, chk, "tampered index differs from the signed one",
                "! cmp -s /mnt/cdrom/repo/stable/x86_64/index.json /tmp/repo-bad/stable/x86_64/index.json")
        summary_start = drive_to_summary(guest, chk,
                                         repo="file:///tmp/repo-bad")
        if summary_start is None:
            chk.summary()
            return 1
        # Enter on Summary: the engine applies the layout, then
        # the install step's `dracpkg update` fails on the
        # tampered index. The Progress screen shows the failure.
        start = len(stripped_text(guest.buf))
        guest.send("\r")
        ok = wait_fuzzy(guest, "Install failed", 300, start) is not None
        chk.record("engine reports Install failed", ok)
        if not ok:
            chk.summary()
            return 1
        # Esc returns to Summary for a retry (the M6 contract);
        # Ctrl-C quits and the exit line names the reason.
        guest.send("\x1b")
        time.sleep(1.0)
        guest._pump(1.0)
        if not quit_tui_expect_failed(guest, chk,
                                      "index signature verification failed"):
            chk.summary()
            return 1
        run_cmd(guest, chk, "install log records the signature failure",
                "grep -q 'index signature verification failed' /tmp/install.log")
        run_cmd(guest, chk, "no package group ever installed (dracfm-tui absent from the log)",
                "! grep -q 'dracfm-tui' /tmp/install.log")
        run_cmd(guest, chk, "apply ran first (root partition exists despite the install failure)",
                "test -e /dev/vda2")
        poweroff_via_sigterm(guest, chk)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    ok = chk.summary()
    print(f"M7-CORRUPT-INDEX-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


SCENARIOS = {
    "full-disk": scenario_full_disk,
    "corrupt-index": scenario_corrupt_index,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scenario", required=True,
                    choices=["powercut", "corrupt-index", "full-disk",
                             "luks", "dual-boot", "btrfs"])
    ap.add_argument("--iso", required=True)
    ap.add_argument("--mode", default="bios", choices=["bios", "uefi"])
    ap.add_argument("--image", default=None)
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    fn = SCENARIOS.get(args.scenario)
    if fn is None:
        print(f"M7-SCENARIO-NOT-WRITTEN: {args.scenario} "
              f"(driver pending: implement test-m7-matrix.py "
              f"scenario_{args.scenario.replace('-', '_')})")
        return 2
    if not os.path.isfile(args.iso):
        print(f"missing: {args.iso}", file=sys.stderr)
        return 2
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("M7-BOOT-FAIL: OVMF firmware missing under /usr/share/OVMF/")
            return 1
    logdir = args.logdir or f"/tmp/p9m7-qemu-{args.scenario}"
    os.makedirs(logdir, exist_ok=True)
    if args.mode == "uefi":
        shutil.copyfile(OVMF_VARS, os.path.join(logdir, "OVMF_VARS.fd"))
    image = args.image or f"/tmp/p9m7-{args.scenario}.img"
    # Always truncate fresh: a kept image from a failed run
    # must never be reused silently (the M6 stale-image trap).
    if os.path.exists(image):
        os.unlink(image)
    subprocess.run(["truncate", "-s", f"{IMAGE_MIB[args.scenario]}M", image],
                   check=True)
    return fn(args.iso, image, args.mode, logdir)


if __name__ == "__main__":
    sys.exit(main())
