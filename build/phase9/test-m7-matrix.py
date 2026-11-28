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
  powercut      — SIGKILL mid-install (the moment the engine
                  reports "Installing package group drac-core"),
                  then a second live boot proves the partial
                  install is detectable — layout applied, target
                  formatted, apply-phase log copied, but no base
                  config (no cmdline/fstab) and no bootloader
                  (no grub.cfg) — and a full TUI re-install over
                  the same disk completes and the installed
                  system boots. The engine's documented recovery
                  is a re-run from the same plan (engine.rs);
                  the host kill is SIGKILL, the closest a test
                  harness gets to a power cut.
  luks          — the TUI Encryption step (Space toggles LUKS2 on,
                  --passphrase-file) drives a full Core+TUI install
                  onto an encrypted ext4 root: Summary shows
                  "Encryption: LUKS2 on root", the engine luksFormats
                  vda3 + opens it as /dev/mapper/dracos-root, the
                  install completes, and the installed system boots
                  from disk after dracinit's unlock prompt takes the
                  passphrase, with / on the mapper.
  dual-boot     — UEFI ONLY (chainloader entries name .efi files,
                  which BIOS GRUB cannot chainload, and the detector
                  is ESP-based — a BIOS-mode Windows is undetectable
                  by design). The host seeds a 6 GiB GPT disk first
                  (seed-dual-boot-disk.sh): vda1 ESP with
                  bootmgfw.efi (Windows) + ubuntu grubx64.efi on the
                  shared ESP, vda2 fake Ubuntu root (os-release +
                  boot files), ~3581 MiB free. The live guest then
                  runs the CLI (the TUI refuses Alongside honestly):
                  apply-layout with an Alongside plan over the free
                  region, install Core+TUI, bootloader with
                  --other-esp vda1:/mnt/esp --other vda2:/mnt/ubuntu.
                  The checks prove the M7 alongside fix (the new
                  partitions are vda3/vda4/vda5 and the seeded
                  vda1/vda2 survive apply + install byte-for-byte),
                  Windows detected + chainloaded in grub.cfg, Ubuntu
                  detected but SKIPPED (documented: root evidence
                  names no .efi file), and the installed dracOS
                  boots from disk via its own fallback loader.
  btrfs         — the TUI filesystem selector (d94b409) drives
                  a full Core+TUI install onto a btrfs root:
                  Tab + Down on the Layout step, Summary shows
                  "Filesystem: btrfs", the engine formats vda2
                  btrfs, the install completes, and the installed
                  system boots from disk with / on btrfs
                  (compress=zstd in fstab).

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
- The dual-boot scenario is UEFI-only and CLI-driven (see its
  docstring). The seed's .efi / vmlinuz files are a few bytes of
  text, never executed — only detected and listed. The detector
  reports ONE OS per ESP listing (Windows wins on a shared ESP,
  dualboot.rs), and a root detected via --other carries no .efi
  evidence, so the bootloader SKIPS it by design (bootloader.rs
  docstring: "An OS with no bootable EFI evidence is SKIPPED,
  never guessed") — the driver asserts that skip line, it does
  not treat it as a failure. The seed carries no BOOTX64.EFI on
  the Windows ESP on purpose: a fake at the firmware fallback
  path would test OVMF's invalid-image handling, not dracOS;
  the only fallback loader on the finished disk is dracOS's own.
- The full-disk boundary is exact, from plan.rs: BIOS +
  unencrypted Erase has 1024 MiB fixed (swap) + 1536 MiB
  minimum root for the TUI edition = 2560 MiB needed, so a
  2048 MiB disk refuses and a 3 GiB disk would pass.
- SeaBIOS tries the hard disk before the CD-ROM, and a
  partitioned-but-bootloader-less disk traps it: a valid
  0x55AA MBR with zeroed boot code makes SeaBIOS print
  "Booting from Hard Disk..." and hang — no fall-through to
  the CD, no serial output, QEMU alive (matrix run 7). Any
  live boot over a partitioned disk must force CD-ROM first
  (LiveGuest boot_order="d"); this is a harness boot-order
  fact, not a product defect — the partial disk has no
  bootloader yet by design, and on real hardware the live
  media is booted by the firmware's own boot order.

Usage:
  test-m7-matrix.py --scenario NAME --iso ISO [--mode bios|uefi]
                    [--image IMG] [--logdir DIR]
Exit 0 iff every check passes; exit 2 if the scenario is not
written yet. Serial logs land under --logdir.
"""
import argparse
import importlib.util
import os
import re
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
check_segment = m6.check_segment
expect_re = m6.expect_re
rescue_diagnosis = m6.rescue_diagnosis
LiveGuest = m6.LiveGuest
DiskGuest = m6.DiskGuest
disk_phase = m6.disk_phase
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


# The dual-boot seed (seed-dual-boot-disk.sh): a 6 GiB disk is
# 12,582,912 sectors; GPT last usable LBA is 12,582,878. The
# seeded ESP is 2048..1,050,623 and the Ubuntu root is
# 1,050,624..5,244,927, so the alongside free region is
# 5,244,928..12,582,878 = 7,333,951 sectors (~3581 MiB). The
# UEFI TUI alongside layout needs EFI 512 + swap 1024 + min root
# 1536 + 1 slack = 3073 MiB, so it fits; the new partitions land
# as vda3 (EFI 512 MiB), vda4 (swap 1024 MiB), vda5 (root, rest).
DUAL_BOOT_FREE_START = 5244928
DUAL_BOOT_FREE_SECTORS = 7333951
DUAL_BOOT_DISK_BYTES = 6442450944


def seed_dual_boot(image):
    """Seed `image` with the Windows+Ubuntu dual-boot disk (host
    side, before QEMU starts). Returns True iff the seed script
    printed SEED-OK."""
    seed = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                        "seed-dual-boot-disk.sh")
    try:
        r = subprocess.run(["bash", seed, image], capture_output=True,
                           text=True, timeout=300)
    except subprocess.TimeoutExpired:
        return False
    return r.returncode == 0 and "SEED-OK" in r.stdout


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


def drive_to_summary(guest, chk, repo=None, fs_down=0,
                     encrypt=False, passphrase_file=None):
    """Drive the TUI from Welcome to Summary (Erase layout,
    encryption off, user drac / dracos, default edition) and
    return the stripped-stream offset of the Summary frame, or
    None. `repo` overrides the repo URL (--repo); `fs_down`
    picks a non-default root filesystem on the Layout step
    (Tab to the filesystem list, then that many Down presses)
    — 0 keeps ext4. `encrypt` presses Space on the Encryption
    step (the toggle emits only the changed 'x' cell, so the
    Summary's "Encryption: LUKS2 on root" line is the proof it
    took); `passphrase_file` is passed as --passphrase-file
    (required when encryption is on — to_plan refuses an
    encrypted install without it). Every Enter is "\\r"."""
    cmd = ("dracinstall tui --user-password-file /tmp/user-pass "
           "--target-root /mnt/target --log /tmp/install.log")
    if passphrase_file is not None:
        cmd += f" --passphrase-file {passphrase_file}"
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
    if encrypt:
        # Space toggles (Up/Down/k/j do too — tui.rs
        # handle_key, unit test encryption_toggles_and_advances).
        # The toggle re-emits only the one changed cell, so no
        # full "[x] Encrypt ..." string ever appears in the
        # stream; the Summary line proves it took.
        guest.send(" ")
        time.sleep(0.5)
        guest._pump(0.5)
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


def scenario_btrfs(iso, image, mode, logdir):
    """Full Core+TUI install onto a btrfs root, driven through
    the TUI filesystem selector (Tab + Down on the Layout step,
    fs list order ext4/btrfs/xfs — fs_down=1). The Summary must
    show "Filesystem: btrfs", the engine must format vda2 as
    btrfs (BIOS: swap vda1, root vda2), the install must reach
    Done / INSTALL-COMPLETE, and the installed system must
    boot from disk with / on btrfs (fstab compress=zstd)."""
    chk = Check()
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-btrfs-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        if not boot_live(guest, chk):
            chk.summary()
            return 1
        summary_start = drive_to_summary(guest, chk, fs_down=1)
        if summary_start is None:
            chk.summary()
            return 1
        # The Summary frame is the proof the selector took: the
        # fs list order is ext4/btrfs/xfs, so one Down from the
        # ext4 default must land on btrfs. "Filesystem: btrfs"
        # holds one space, so max_holes=2 covers the diff
        # renderer dropping it (the M6 Edition line needed 3
        # for its three spaces).
        for pat, name, holes in [
            ("Disk: vda", "summary names the disk", 2),
            ("Filesystem: btrfs", "summary names the btrfs filesystem", 2),
            ("User: drac", "summary names the user", 2),
            ("Hostname: dracos", "summary names the hostname", 2),
            ("Edition: Core + TUI", "summary names the TUI edition", 3),
        ]:
            ok = wait_fuzzy(guest, pat, 30, summary_start,
                            max_holes=holes) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        ok, progress_start = drive(guest, chk, "Summary -> Progress (engine starts)",
                                   "\r", "Installing", timeout=60)
        if not ok:
            chk.summary()
            return 1
        for pat, name, timeout in [
            ("Formatting /dev/vda", "engine formats the target disk", 180),
            ("Installing package group drac-core", "engine installs drac-core", 300),
        ]:
            ok = wait_fuzzy(guest, pat, timeout, progress_start) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        # Same diff-renderer trap as M6 run 3: the packages
        # detail changes "drac-core" -> "drac-tui" in place, so
        # only "tui" is ever emitted; the log grep below proves
        # the group itself landed.
        core_end = len(stripped_text(guest.buf))
        ok = wait_substring(guest, "tui", 300, core_end)
        chk.record("engine installs drac-tui", ok)
        if not ok:
            chk.summary()
            return 1
        ok = wait_fuzzy(guest, ["Install complete", "dracOS is installed"],
                        300, progress_start) is not None
        chk.record("install reaches the Done screen", ok)
        if not ok:
            chk.summary()
            return 1
        start = len(stripped_text(guest.buf))
        guest.send("\r")  # Done -> quit
        ok = wait_fuzzy(guest, "INSTALL-COMPLETE", 30, start) is not None
        chk.record("Done -> INSTALL-COMPLETE on exit", ok)
        if not ok:
            chk.summary()
            return 1
        chk.record("exit line names the Done step",
                   "INSTALLER-QUIT step=Done" in stripped_text(guest.buf))
        guest.send("echo M7-SHELL-BACK\n")
        if not guest.expect("\r\nM7-SHELL-BACK\r\n", timeout=30):
            chk.record("shell back after the TUI quits", False)
            chk.summary()
            return 1
        chk.record("shell back after the TUI quits", True)

        # --- Post-install from the shell: the root really is
        # btrfs, in the disk, in the mount, in the log, in fstab.
        uuid = run_capture(guest, chk, "root UUID from the installed cmdline",
                           "cat /mnt/target/etc/dracos/cmdline",
                           r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
        if uuid is None:
            chk.summary()
            return 1
        run_cmd(guest, chk, "installer wrote blkid cache with root UUID",
                f"grep -q '{uuid}' /mnt/target/etc/blkid.tab")
        run_cmd(guest, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
                "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
        run_cmd(guest, chk, "install log exists and is non-empty",
                "test -s /tmp/install.log")
        run_cmd(guest, chk, "install log records the drac-tui group landing",
                "grep -q 'dracfm-tui' /tmp/install.log")
        run_cmd(guest, chk, "engine staged kernel + live initramfs into target /boot",
                "ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
        run_cmd(guest, chk, "root partition vda2 is btrfs (blkid TYPE)",
                "blkid -o value -s TYPE /dev/vda2 | grep -qx btrfs")
        run_cmd(guest, chk, "mounted target root is btrfs",
                "grep -q ' /mnt/target btrfs ' /proc/mounts")
        run_cmd(guest, chk, "install log records the btrfs format of vda2",
                "grep -q 'btrfs dracos-root on /dev/vda2' /tmp/install.log")
        run_cmd(guest, chk, "fstab mounts the root btrfs with compress=zstd",
                "grep -q 'btrfs.*compress=zstd' /mnt/target/etc/fstab")
        if mode == "uefi":
            cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
        else:
            cfg = "/mnt/target/boot/grub/grub.cfg"
        run_cmd(guest, chk, "grub.cfg has the dracOS entry (as the engine wrote it)",
                f"grep -q \"menuentry 'dracOS'\" {cfg}")
        run_cmd(guest, chk, "grub.cfg linux line carries root=UUID + ro (as the engine wrote it)",
                f"grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro$' {cfg}")
        run_cmd(guest, chk, "HARNESS: cmdline rewritten with console=ttyS0 (serial visibility only)",
                f"printf 'root=UUID={uuid} ro console=ttyS0' > /mnt/target/etc/dracos/cmdline; grep -q 'root=UUID={uuid} ro console=ttyS0' /mnt/target/etc/dracos/cmdline")
        run_cmd(guest, chk, "HARNESS: grub.cfg linux line patched with console=ttyS0",
                f"sed -i '/^    linux / s/ ro$/ ro console=ttyS0/' {cfg}; grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro console=ttyS0' {cfg}")
        run_cmd(guest, chk, "grub.cfg has exactly one linux line",
                f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
        if mode == "uefi":
            run_cmd(guest, chk, "unmount target /boot/efi",
                    "umount /mnt/target/boot/efi")
        run_cmd(guest, chk, "unmount target root", "umount /mnt/target")
        run_cmd(guest, chk, "unmount cdrom + sync", "umount /mnt/cdrom; sync")
        poweroff_via_sigterm(guest, chk)
        if guest.proc.poll() is None:
            chk.record("live guest powered off (no second QEMU on the disk)",
                       False, "QEMU still running after SIGTERM poweroff")
            chk.summary()
            return 1
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print(f"M7-BTRFS-{mode.upper()}-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    # The live boot may have written the OVMF vars, so refresh
    # them first (the M6 main does the same).
    if mode == "uefi":
        shutil.copyfile(OVMF_VARS, os.path.join(logdir, "OVMF_VARS.fd"))
    log_disk = os.path.join(logdir, f"m7-disk-{mode}.serial")
    guest2 = DiskGuest(image, mode, log_disk,
                       os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest2, chk, mode, uuid)
        if ok:
            # The point of this scenario: the installed system
            # itself runs on btrfs, not just the installer
            # having formatted it. /proc/mounts needs no tool.
            run_cmd(guest2, chk, "installed root is btrfs (/proc/mounts)",
                    "grep -q ' / btrfs ' /proc/mounts")
            run_cmd(guest2, chk, "installed root is btrfs (findmnt /)",
                    "findmnt -no FSTYPE / | grep -qx btrfs")
            run_cmd(guest2, chk, "TUI edition installed "
                    "(dracfm-tui/dracedit/dracmon-tui/dracsettings-tui)",
                    "ls /usr/bin/dracfm-tui /usr/bin/dracedit "
                    "/usr/bin/dracmon-tui /usr/bin/dracsettings-tui")
            ok = chk.all_ok()
    finally:
        if guest2.proc is not None and guest2.proc.poll() is None:
            guest2.proc.terminate()
            try:
                guest2.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                guest2.proc.kill()
        try:
            guest2.logf.close()
        except Exception:
            pass
    ok = chk.summary() and ok
    print(f"M7-BTRFS-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


LUKS_PASSPHRASE = "correct-horse-luks"


def disk_phase_luks(guest, chk, mode, luks_uuid, fs_uuid):
    """Reboot from the LUKS-encrypted installed disk: answer
    dracinit's unlock prompt, then the installed-system proofs
    with the mapper as the root device. Mirrors m5 disk_phase
    (same two-occurrence multi-user rule, same login + uid +
    hostname + tool checks); the cmdline and blkid checks name
    the mapper and both UUIDs instead of a plain root UUID.
    Order on the wire (dracinit.rs main: banner, target line,
    then setup_root, which unlocks): kernel banner, dracinit
    banner, the initramfs target line, the unlock prompt, the
    installed root's target line, the login prompt."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
    ]:
        chk.record(name, guest.expect(pat, timeout=240))
    m1 = expect_re(guest, r"boot target=multi-user\.target", timeout=240)
    if m1 is None:
        if re.search(rb"rescue shell", guest.buf):
            chk.record("installed boot fell to the rescue shell (no login prompt)",
                       False, "multi-user.target never started")
            rescue_diagnosis(guest)
            return False
        chk.record("installed boot target multi-user", False,
                   "neither multi-user.target nor a rescue shell appeared")
        return False
    m = expect_re(guest, r"dracOS unlock passphrase: ", timeout=240)
    chk.record("dracinit asks for the unlock passphrase", m is not None)
    if m is None:
        return False
    # Echo is off for the prompt, so the passphrase never
    # appears in the serial log; read_passphrase reads one line.
    guest.send(LUKS_PASSPHRASE + "\n")
    m2 = expect_re(guest, r"boot target=multi-user\.target", timeout=240,
                   start=m.end())
    if m2 is None:
        if re.search(rb"rescue shell", guest.buf):
            chk.record("installed boot fell to the rescue shell (no login prompt)",
                       False, "only the initramfs announcement appeared")
            rescue_diagnosis(guest)
            return False
        chk.record("installed boot target multi-user", False,
                   "only the initramfs announcement appeared — the installed root's dracinit never started")
        return False
    chk.record("installed boot target multi-user (after unlock)", True)
    if not login_as(guest, chk, "drac", password="correct-horse",
                    shell_marker="M7-DISK-OK"):
        return False
    guest.send("id\n")
    chk.record("login uid=1000(drac)",
               guest.expect(r"uid=1000\(drac\)", timeout=30))
    start = len(guest.buf)
    guest.send("hostname\n")
    chk.record("hostname dracos",
               expect_re(guest, r"(?m)^dracos\r?$", timeout=30,
                         start=start) is not None)
    guest.send("cat /proc/cmdline\n")
    chk.record("cmdline carries mapper root + dracos.root + console=ttyS0 (from grub.cfg)",
               guest.expect(rf"root=/dev/mapper/dracos-root dracos\.root=UUID={luks_uuid} ro console=ttyS0",
                            timeout=30))
    guest.send(f"blkid -t UUID={luks_uuid} -o device\n")
    chk.record("blkid resolves the LUKS UUID to vda3",
               guest.expect(r"/dev/vda3", timeout=30))
    guest.send(f"blkid -t UUID={fs_uuid} -o device\n")
    chk.record("blkid resolves the filesystem UUID to the mapper",
               guest.expect(r"/dev/mapper/dracos-root", timeout=30))
    run_cmd(guest, chk, "installed root is mounted from the mapper (findmnt /)",
            "findmnt -no SOURCE / | grep -qx /dev/mapper/dracos-root")
    run_cmd(guest, chk, "installed system has dracpkg + dracinit + util-linux",
            "ls /usr/bin/dracpkg /sbin/dracinit /usr/bin/blkid /sbin/blkid /sbin/mkswap /sbin/swapon /sbin/swapoff")
    run_cmd(guest, chk, "sync before host-side stop", "sync")
    chk.record("QEMU stopped from the host (installed root is locked; "
               "no clean poweroff path from the drac shell)", True)
    return True


def scenario_luks(iso, image, mode, logdir):
    """Full Core+TUI install onto a LUKS2-encrypted ext4 root,
    driven through the TUI (Space on the Encryption step,
    --passphrase-file /tmp/luks-pass): the Summary must show
    "Encryption: LUKS2 on root", the engine must luksFormat vda3
    + open it as /dev/mapper/dracos-root, the install must reach
    Done / INSTALL-COMPLETE, and the installed system must boot
    from disk after dracinit's unlock prompt takes the
    passphrase, with / on the mapper.

    The encrypted BIOS layout is NOT the plain one (plan.rs
    guided_erase_layout: EFI (UEFI only), /boot (encrypted root
    only), swap, root): vda1 is the unencrypted /boot, vda2 is
    swap, vda3 is the LUKS root — so every partition number
    here names vda3, and GRUB's linux line is /vmlinuz-... (its
    root is the /boot partition), not /boot/vmlinuz-...."""
    chk = Check()
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-luks-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    luks_uuid = None
    fs_uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        if not boot_live(guest, chk):
            chk.summary()
            return 1
        run_cmd(guest, chk, "LUKS passphrase file written (correct-horse-luks)",
                "printf 'correct-horse-luks\\n' > /tmp/luks-pass; chmod 600 /tmp/luks-pass; test -s /tmp/luks-pass")
        summary_start = drive_to_summary(guest, chk, encrypt=True,
                                         passphrase_file="/tmp/luks-pass")
        if summary_start is None:
            chk.summary()
            return 1
        for pat, name, holes in [
            ("Disk: vda", "summary names the disk", 2),
            ("Filesystem: ext4", "summary names the ext4 filesystem", 2),
            ("Encryption: LUKS2 on root", "summary names LUKS2 encryption", 3),
            ("User: drac", "summary names the user", 2),
            ("Hostname: dracos", "summary names the hostname", 2),
            ("Edition: Core + TUI", "summary names the TUI edition", 3),
        ]:
            ok = wait_fuzzy(guest, pat, 30, summary_start,
                            max_holes=holes) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        ok, progress_start = drive(guest, chk, "Summary -> Progress (engine starts)",
                                   "\r", "Installing", timeout=60)
        if not ok:
            chk.summary()
            return 1
        for pat, name, timeout in [
            ("Formatting /dev/vda", "engine formats the target disk", 180),
            ("Installing package group drac-core", "engine installs drac-core", 300),
        ]:
            ok = wait_fuzzy(guest, pat, timeout, progress_start) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        # Same diff-renderer trap as M6 run 3: the packages
        # detail changes "drac-core" -> "drac-tui" in place, so
        # only "tui" is ever emitted; the log grep below proves
        # the group itself landed.
        core_end = len(stripped_text(guest.buf))
        ok = wait_substring(guest, "tui", 300, core_end)
        chk.record("engine installs drac-tui", ok)
        if not ok:
            chk.summary()
            return 1
        ok = wait_fuzzy(guest, ["Install complete", "dracOS is installed"],
                        300, progress_start) is not None
        chk.record("install reaches the Done screen", ok)
        if not ok:
            chk.summary()
            return 1
        start = len(stripped_text(guest.buf))
        guest.send("\r")  # Done -> quit
        ok = wait_fuzzy(guest, "INSTALL-COMPLETE", 30, start) is not None
        chk.record("Done -> INSTALL-COMPLETE on exit", ok)
        if not ok:
            chk.summary()
            return 1
        chk.record("exit line names the Done step",
                   "INSTALLER-QUIT step=Done" in stripped_text(guest.buf))
        guest.send("echo M7-SHELL-BACK\n")
        if not guest.expect("\r\nM7-SHELL-BACK\r\n", timeout=30):
            chk.record("shell back after the TUI quits", False)
            chk.summary()
            return 1
        chk.record("shell back after the TUI quits", True)

        # --- Post-install from the shell: the root really is a
        # LUKS volume opened as the mapper, in the disk, in the
        # mount, in the log, in fstab, in the cmdline.
        luks_uuid = run_capture(guest, chk, "LUKS UUID from the installed cmdline",
                                "cat /mnt/target/etc/dracos/cmdline",
                                r"dracos\.root=UUID=([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
        if luks_uuid is None:
            chk.summary()
            return 1
        run_cmd(guest, chk, "installed cmdline names the mapper as root",
                "grep -q 'root=/dev/mapper/dracos-root' /mnt/target/etc/dracos/cmdline")
        fs_uuid = run_capture(guest, chk, "filesystem UUID from the mapper",
                              "blkid -o value -s UUID /dev/mapper/dracos-root",
                              r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
        if fs_uuid is None:
            chk.summary()
            return 1
        run_cmd(guest, chk, "installer wrote blkid cache with LUKS UUID",
                f"grep -q '{luks_uuid}' /mnt/target/etc/blkid.tab")
        run_cmd(guest, chk, "installer wrote blkid cache with filesystem UUID",
                f"grep -q '{fs_uuid}' /mnt/target/etc/blkid.tab")
        run_cmd(guest, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
                "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
        run_cmd(guest, chk, "install log exists and is non-empty",
                "test -s /tmp/install.log")
        run_cmd(guest, chk, "install log records the drac-tui group landing",
                "grep -q 'dracfm-tui' /tmp/install.log")
        run_cmd(guest, chk, "engine staged kernel + live initramfs into target /boot",
                "ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
        run_cmd(guest, chk, "root partition vda3 is LUKS (blkid TYPE)",
                "blkid -o value -s TYPE /dev/vda3 | grep -qx crypto_LUKS")
        run_cmd(guest, chk, "mapper device exists (volume is open)",
                "test -e /dev/mapper/dracos-root")
        run_cmd(guest, chk, "mounted target root is the mapper",
                "grep -q '/dev/mapper/dracos-root /mnt/target ext4 ' /proc/mounts")
        run_cmd(guest, chk, "install log records the LUKS2 format of vda3",
                "grep -q 'LUKS2 on /dev/vda3' /tmp/install.log")
        run_cmd(guest, chk, "install log records the mapper open",
                "grep -q '/dev/vda3 opened as /dev/mapper/dracos-root' /tmp/install.log")
        run_cmd(guest, chk, "install log records the ext4 format on the mapper",
                "grep -q 'ext4 dracos-root on /dev/mapper/dracos-root' /tmp/install.log")
        # No POSIX classes here: the live guest's grep is the
        # drac-coreutils one, whose dracsh regex engine parses
        # `[[:space:]]` as a literal class of `[`, `:`, `s`,
        # `p`, `a`, `c`, `e` — it never matches a tab (run 5).
        # The fstab is tab-separated (proven on the kept image),
        # so `.` spans the separators and the UUID is unique to
        # the root line, which is ext4.
        run_cmd(guest, chk, "fstab mounts the root by filesystem UUID",
                f"grep -q 'UUID={fs_uuid}.*ext4' /mnt/target/etc/fstab")
        if mode == "uefi":
            cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
        else:
            cfg = "/mnt/target/boot/grub/grub.cfg"
        run_cmd(guest, chk, "grub.cfg has the dracOS entry (as the engine wrote it)",
                f"grep -q \"menuentry 'dracOS'\" {cfg}")
        run_cmd(guest, chk, "grub.cfg linux line carries mapper root + dracos.root (as the engine wrote it)",
                f"grep -q 'linux /vmlinuz-6.18.65-dracos root=/dev/mapper/dracos-root dracos.root=UUID={luks_uuid} ro$' {cfg}")
        run_cmd(guest, chk, "HARNESS: cmdline rewritten with console=ttyS0 (serial visibility only)",
                f"printf 'root=/dev/mapper/dracos-root dracos.root=UUID={luks_uuid} ro console=ttyS0' > /mnt/target/etc/dracos/cmdline; grep -q 'root=/dev/mapper/dracos-root dracos.root=UUID={luks_uuid} ro console=ttyS0' /mnt/target/etc/dracos/cmdline")
        run_cmd(guest, chk, "HARNESS: grub.cfg linux line patched with console=ttyS0",
                f"sed -i '/^    linux / s/ ro$/ ro console=ttyS0/' {cfg}; grep -q 'linux /vmlinuz-6.18.65-dracos root=/dev/mapper/dracos-root dracos.root=UUID={luks_uuid} ro console=ttyS0' {cfg}")
        run_cmd(guest, chk, "grub.cfg has exactly one linux line",
                f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
        if mode == "uefi":
            run_cmd(guest, chk, "unmount target /boot/efi",
                    "umount /mnt/target/boot/efi")
        # The encrypted layout mounts /boot as its own partition
        # (vda1), so it must come off before the root unmount —
        # run 5's plain `umount /mnt/target` failed EBUSY here.
        run_cmd(guest, chk, "unmount target /boot",
                "umount /mnt/target/boot")
        run_cmd(guest, chk, "unmount target root", "umount /mnt/target")
        run_cmd(guest, chk, "unmount cdrom + sync", "umount /mnt/cdrom; sync")
        poweroff_via_sigterm(guest, chk)
        if guest.proc.poll() is None:
            chk.record("live guest powered off (no second QEMU on the disk)",
                       False, "QEMU still running after SIGTERM poweroff")
            chk.summary()
            return 1
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if luks_uuid is None or fs_uuid is None:
        chk.summary()
        print(f"M7-LUKS-{mode.upper()}-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    # The live boot may have written the OVMF vars, so refresh
    # them first (the M6 main does the same).
    if mode == "uefi":
        shutil.copyfile(OVMF_VARS, os.path.join(logdir, "OVMF_VARS.fd"))
    log_disk = os.path.join(logdir, f"m7-disk-{mode}.serial")
    guest2 = DiskGuest(image, mode, log_disk,
                       os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase_luks(guest2, chk, mode, luks_uuid, fs_uuid)
        if ok:
            # The point of this scenario: the installed system
            # itself runs on the unlocked mapper, not just the
            # installer having formatted it.
            run_cmd(guest2, chk, "installed root is on the mapper (/proc/mounts)",
                    "grep -q '/dev/mapper/dracos-root / ext4 ' /proc/mounts")
            run_cmd(guest2, chk, "TUI edition installed "
                    "(dracfm-tui/dracedit/dracmon-tui/dracsettings-tui)",
                    "ls /usr/bin/dracfm-tui /usr/bin/dracedit "
                    "/usr/bin/dracmon-tui /usr/bin/dracsettings-tui")
            ok = chk.all_ok()
    finally:
        if guest2.proc is not None and guest2.proc.poll() is None:
            guest2.proc.terminate()
            try:
                guest2.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                guest2.proc.kill()
        try:
            guest2.logf.close()
        except Exception:
            pass
    ok = chk.summary() and ok
    print(f"M7-LUKS-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


def scenario_powercut(iso, image, mode, logdir):
    """SIGKILL mid-install, then prove the partial install is
    detectable and a re-install over it succeeds (the engine's
    documented recovery is a re-run from the same plan —
    engine.rs). The kill lands the moment the engine reports
    "Installing package group drac-core", so the install is
    provably mid-package when QEMU dies; the host kill is
    SIGKILL (guest.proc.kill()), the closest a test harness
    gets to a power cut — the raw image keeps whatever QEMU
    already wrote, and ext4 journal replay on the next mount
    is the filesystem's own recovery. A second live boot on
    the SAME image (never truncated again) then proves the
    partial state — layout applied, root formatted, the
    apply-phase install log copied, but no cmdline, no fstab
    and no grub.cfg — before the full TUI install runs again
    on the same disk and the installed system boots from it.
    Both live boots force CD-ROM first (-boot order=d): the
    second boot's disk is partitioned, and SeaBIOS's default
    order tries it first and hangs in the zeroed MBR boot code
    (matrix run 7 — 0 serial bytes, socket up, "Booting from
    Hard Disk..." then nothing). The BIOS erase layout is swap
    vda1, root vda2."""
    chk = Check()
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-powercut-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None,
                      boot_order="d")
    uuid = None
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
        for pat, name, holes in [
            ("Disk: vda", "summary names the disk", 2),
            ("Filesystem: ext4", "summary names the ext4 filesystem", 2),
            ("User: drac", "summary names the user", 2),
            ("Hostname: dracos", "summary names the hostname", 2),
            ("Edition: Core + TUI", "summary names the TUI edition", 3),
        ]:
            ok = wait_fuzzy(guest, pat, 30, summary_start,
                            max_holes=holes) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        ok, progress_start = drive(guest, chk, "Summary -> Progress (engine starts)",
                                   "\r", "Installing", timeout=60)
        if not ok:
            chk.summary()
            return 1
        ok = wait_fuzzy(guest, "Formatting /dev/vda", 180, progress_start) is not None
        chk.record("engine formats the target disk", ok)
        if not ok:
            chk.summary()
            return 1
        # The kill lands the moment the package install starts:
        # the engine is provably mid-install, not before it.
        ok = wait_fuzzy(guest, "Installing package group drac-core", 300,
                        progress_start) is not None
        chk.record("engine starts installing drac-core (mid-install point)", ok)
        if not ok:
            chk.summary()
            return 1
        # --- POWER CUT: SIGKILL QEMU from the host. ---
        guest.proc.kill()
        try:
            guest.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            chk.record("QEMU died on SIGKILL (power cut)", False,
                       "process survived kill()")
            chk.summary()
            return 1
        chk.record("QEMU died on SIGKILL (power cut)", True)
        # Drain whatever the dying guest still had buffered, so
        # the preserved serial holds the kill point.
        time.sleep(1)
        guest._drain()
        chk.record("serial proves the engine reached the package phase before the kill",
                   "Installing package group drac-core" in stripped_text(guest.buf))
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if not chk.all_ok():
        chk.summary()
        print(f"M7-POWERCUT-{mode.upper()}-EXIT=1 (install phase failed)")
        return 1

    # --- Second live boot on the SAME image: inspect the
    # partial install, then re-install over it. CD-ROM first:
    # the disk is partitioned now, and SeaBIOS's default order
    # hangs in the zeroed MBR (see the docstring / run 7). ---
    guest2 = LiveGuest(iso, image, mode,
                       os.path.join(logdir, f"m7-powercut-reboot-{mode}.serial"),
                       os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None,
                       boot_order="d")
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        if not boot_live(guest2, chk):
            chk.summary()
            return 1
        run_cmd(guest2, chk, "partial layout survived the kill (vda1 swap + vda2 root)",
                "test -e /dev/vda1 && test -e /dev/vda2")
        # Journal replay on mount is the filesystem's own
        # recovery from the unclean shutdown.
        run_cmd(guest2, chk, "partial root mounts (journal replay)",
                "mount -t ext4 /dev/vda2 /mnt/target")
        run_cmd(guest2, chk, "partial install detected: no grub.cfg (bootloader never ran)",
                "test ! -e /mnt/target/boot/grub/grub.cfg")
        run_cmd(guest2, chk, "partial install detected: no cmdline (base config never ran)",
                "test ! -e /mnt/target/etc/dracos/cmdline")
        run_cmd(guest2, chk, "partial install detected: no fstab (base config never ran)",
                "test ! -e /mnt/target/etc/fstab")
        run_cmd(guest2, chk, "apply-phase install log copied to the target before the kill",
                "grep -q 'partition-table' /mnt/target/var/log/dracinstall.log")
        run_cmd(guest2, chk, "unmount partial target before the re-install (apply guards a mounted disk)",
                "umount /mnt/target; sync")
        # --- Re-install: the full TUI flow again, same disk. ---
        summary_start = drive_to_summary(guest2, chk)
        if summary_start is None:
            chk.summary()
            return 1
        for pat, name, holes in [
            ("Disk: vda", "re-install summary names the disk", 2),
            ("Filesystem: ext4", "re-install summary names the ext4 filesystem", 2),
            ("User: drac", "re-install summary names the user", 2),
            ("Hostname: dracos", "re-install summary names the hostname", 2),
            ("Edition: Core + TUI", "re-install summary names the TUI edition", 3),
        ]:
            ok = wait_fuzzy(guest2, pat, 30, summary_start,
                            max_holes=holes) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        ok, progress_start = drive(guest2, chk, "Summary -> Progress (re-install starts)",
                                   "\r", "Installing", timeout=60)
        if not ok:
            chk.summary()
            return 1
        for pat, name, timeout in [
            ("Formatting /dev/vda", "re-install formats the target disk", 180),
            ("Installing package group drac-core", "re-install installs drac-core", 300),
        ]:
            ok = wait_fuzzy(guest2, pat, timeout, progress_start) is not None
            chk.record(name, ok)
            if not ok:
                chk.summary()
                return 1
        # Same diff-renderer trap as M6 run 3: the packages
        # detail changes "drac-core" -> "drac-tui" in place, so
        # only "tui" is ever emitted; the log grep below proves
        # the group itself landed.
        core_end = len(stripped_text(guest2.buf))
        ok = wait_substring(guest2, "tui", 300, core_end)
        chk.record("re-install installs drac-tui", ok)
        if not ok:
            chk.summary()
            return 1
        ok = wait_fuzzy(guest2, ["Install complete", "dracOS is installed"],
                        300, progress_start) is not None
        chk.record("re-install reaches the Done screen", ok)
        if not ok:
            chk.summary()
            return 1
        start = len(stripped_text(guest2.buf))
        guest2.send("\r")  # Done -> quit
        ok = wait_fuzzy(guest2, "INSTALL-COMPLETE", 30, start) is not None
        chk.record("Done -> INSTALL-COMPLETE on exit", ok)
        if not ok:
            chk.summary()
            return 1
        chk.record("exit line names the Done step",
                   "INSTALLER-QUIT step=Done" in stripped_text(guest2.buf))
        guest2.send("echo M7-SHELL-BACK\n")
        if not guest2.expect("\r\nM7-SHELL-BACK\r\n", timeout=30):
            chk.record("shell back after the TUI quits", False)
            chk.summary()
            return 1
        chk.record("shell back after the TUI quits", True)

        # --- Post-install from the shell: the re-install really
        # landed, on the same disk the kill interrupted. ---
        uuid = run_capture(guest2, chk, "root UUID from the installed cmdline",
                           "cat /mnt/target/etc/dracos/cmdline",
                           r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
        if uuid is None:
            chk.summary()
            return 1
        run_cmd(guest2, chk, "installer wrote blkid cache with root UUID",
                f"grep -q '{uuid}' /mnt/target/etc/blkid.tab")
        run_cmd(guest2, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
                "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
        run_cmd(guest2, chk, "install log exists and is non-empty",
                "test -s /tmp/install.log")
        run_cmd(guest2, chk, "install log records the drac-tui group landing",
                "grep -q 'dracfm-tui' /tmp/install.log")
        run_cmd(guest2, chk, "engine staged kernel + live initramfs into target /boot",
                "ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
        run_cmd(guest2, chk, "root partition vda2 is ext4 (blkid TYPE)",
                "blkid -o value -s TYPE /dev/vda2 | grep -qx ext4")
        run_cmd(guest2, chk, "mounted target root is ext4",
                "grep -q ' /mnt/target ext4 ' /proc/mounts")
        run_cmd(guest2, chk, "fstab mounts the root by UUID",
                f"grep -q 'UUID={uuid}' /mnt/target/etc/fstab")
        if mode == "uefi":
            cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
        else:
            cfg = "/mnt/target/boot/grub/grub.cfg"
        run_cmd(guest2, chk, "grub.cfg has the dracOS entry (as the engine wrote it)",
                f"grep -q \"menuentry 'dracOS'\" {cfg}")
        run_cmd(guest2, chk, "grub.cfg linux line carries root=UUID + ro (as the engine wrote it)",
                f"grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro$' {cfg}")
        run_cmd(guest2, chk, "HARNESS: cmdline rewritten with console=ttyS0 (serial visibility only)",
                f"printf 'root=UUID={uuid} ro console=ttyS0' > /mnt/target/etc/dracos/cmdline; grep -q 'root=UUID={uuid} ro console=ttyS0' /mnt/target/etc/dracos/cmdline")
        run_cmd(guest2, chk, "HARNESS: grub.cfg linux line patched with console=ttyS0",
                f"sed -i '/^    linux / s/ ro$/ ro console=ttyS0/' {cfg}; grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro console=ttyS0' {cfg}")
        run_cmd(guest2, chk, "grub.cfg has exactly one linux line",
                f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
        if mode == "uefi":
            run_cmd(guest2, chk, "unmount target /boot/efi",
                    "umount /mnt/target/boot/efi")
        run_cmd(guest2, chk, "unmount target root", "umount /mnt/target")
        run_cmd(guest2, chk, "unmount cdrom + sync", "umount /mnt/cdrom; sync")
        poweroff_via_sigterm(guest2, chk)
        if guest2.proc.poll() is None:
            chk.record("live guest powered off (no second QEMU on the disk)",
                       False, "QEMU still running after SIGTERM poweroff")
            chk.summary()
            return 1
    finally:
        if guest2.proc is not None and guest2.proc.poll() is None:
            guest2.proc.kill()
        try:
            guest2.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print(f"M7-POWERCUT-{mode.upper()}-EXIT=1 (re-install phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    # The live boot may have written the OVMF vars, so refresh
    # them first (the M6 main does the same).
    if mode == "uefi":
        shutil.copyfile(OVMF_VARS, os.path.join(logdir, "OVMF_VARS.fd"))
    log_disk = os.path.join(logdir, f"m7-disk-{mode}.serial")
    guest3 = DiskGuest(image, mode, log_disk,
                       os.path.join(logdir, "OVMF_VARS.fd") if mode == "uefi" else None)
    ok = False
    try:
        if not guest3.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest3, chk, mode, uuid)
        if ok:
            run_cmd(guest3, chk, "TUI edition installed "
                    "(dracfm-tui/dracedit/dracmon-tui/dracsettings-tui)",
                    "ls /usr/bin/dracfm-tui /usr/bin/dracedit "
                    "/usr/bin/dracmon-tui /usr/bin/dracsettings-tui")
            ok = chk.all_ok()
    finally:
        if guest3.proc is not None and guest3.proc.poll() is None:
            guest3.proc.terminate()
            try:
                guest3.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                guest3.proc.kill()
        try:
            guest3.logf.close()
        except Exception:
            pass
    ok = chk.summary() and ok
    print(f"M7-POWERCUT-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


def scenario_dual_boot(iso, image, mode, logdir):
    """UEFI alongside install onto a seeded Windows+Ubuntu disk,
    driven through the CLI (the TUI refuses Alongside honestly,
    so there is no TUI path to drive here).

    The host seeds the image first (seed_dual_boot): GPT, vda1
    ESP (bootmgfw.efi + ubuntu grubx64.efi), vda2 fake Ubuntu
    root (os-release ID=ubuntu + /boot files), ~3581 MiB free.
    The live guest then runs apply-layout / install / bootloader
    by hand (the M5 CLI flow) with an Alongside plan over the
    free region and --other-esp vda1:/mnt/esp --other
    vda2:/mnt/ubuntu into the bootloader step.

    The checks prove, in order: the seeded partitions exist and
    hold their marker files before anything writes; apply-layout
    names the new partitions vda3/vda4/vda5 (the M7 alongside
    fix — before it they were vda1/vda2/vda3 and step 7 would
    format the seeded partitions); the seeded ESP and Ubuntu
    root survive apply AND install byte-for-byte (blkid TYPE +
    marker files, mounted read-only); Windows is detected from
    the ESP and chainloaded in grub.cfg; Ubuntu is detected from
    its root and SKIPPED by design (no .efi in root evidence);
    the installed dracOS boots from disk via its own fallback
    loader on the new ESP.

    Both live boots force CD-ROM first (-boot order=d): the disk
    is partitioned from the start, and SeaBIOS's default order
    would hang in the MBR the same way matrix run 7 proved —
    and OVMF must not be left to try the disk first either.
    The fake .efi files are never executed."""
    if mode != "uefi":
        print("M7-DUAL-BOOT-NOT-UEFI: dual-boot needs --mode uefi "
              "(chainloader entries name .efi files; the detector "
              "is ESP-based)")
        return 2
    chk = Check()
    if not seed_dual_boot(image):
        chk.record("host seeded the dual-boot disk "
                   "(GPT + ESP + Ubuntu root + free space)", False,
                   "seed-dual-boot-disk.sh failed")
        chk.summary()
        print("M7-DUAL-BOOT-UEFI-EXIT=1 (seed failed)")
        return 1
    chk.record("host seeded the dual-boot disk "
               "(GPT + ESP + Ubuntu root + free space)", True)
    guest = LiveGuest(iso, image, mode,
                      os.path.join(logdir, f"m7-dual-boot-{mode}.serial"),
                      os.path.join(logdir, "OVMF_VARS.fd"),
                      boot_order="d")
    uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        if not boot_live(guest, chk):
            chk.summary()
            return 1
        # --- The seed, as the guest sees it (before anything writes). ---
        run_cmd(guest, chk, "seeded partitions visible (vda1 ESP + vda2 Ubuntu root)",
                "ls /dev/vda1 /dev/vda2")
        run_cmd(guest, chk, "seeded ESP is FAT32 (blkid TYPE)",
                "blkid -o value -s TYPE /dev/vda1 | grep -qx vfat")
        run_cmd(guest, chk, "seeded Ubuntu root is ext4 (blkid TYPE)",
                "blkid -o value -s TYPE /dev/vda2 | grep -qx ext4")
        run_cmd(guest, chk, "seeded ESP holds bootmgfw.efi (read-only mount)",
                "mkdir -p /mnt/esp /mnt/ubuntu; mount -t vfat -o ro /dev/vda1 /mnt/esp; "
                "test -f /mnt/esp/EFI/Microsoft/Boot/bootmgfw.efi; test -f /mnt/esp/EFI/ubuntu/grubx64.efi")
        run_cmd(guest, chk, "seeded Ubuntu root holds os-release + boot files (read-only mount)",
                "mount -t ext4 -o ro /dev/vda2 /mnt/ubuntu; "
                "grep -q 'ID=ubuntu' /mnt/ubuntu/etc/os-release; "
                "test -f /mnt/ubuntu/boot/vmlinuz-6.18.65-dracos; test -f /mnt/ubuntu/boot/grub/grub.cfg")
        run_cmd(guest, chk, "unmount the seed mounts (installer must see a clean disk)",
                "umount /mnt/esp /mnt/ubuntu; sync")
        # --- Alongside plan over the host-known free region. ---
        guest.send("cat > /tmp/plan.json <<'EOF'\n")
        for line in [
            f'{{"disk": "vda", "disk_size_bytes": {DUAL_BOOT_DISK_BYTES}, "efi": true,',
            ' "root_fs": "ext4", "edition": "tui",',
            f' "layout": {{"alongside": {{"free_start_sector": {DUAL_BOOT_FREE_START}, "free_sectors": {DUAL_BOOT_FREE_SECTORS}}}}},',
            ' "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",',
            ' "keyboard": "us", "username": "drac", "user_password": "correct-horse"}',
        ]:
            guest.send(line + "\n")
        guest.send("EOF\n")
        run_cmd(guest, chk, "alongside plan written (free region 5244928 + 7333951 sectors)",
                "grep -q '\"free_start_sector\": 5244928' /tmp/plan.json")
        # --- apply-layout: the alongside fix is proven here. ---
        if not run_cmd(guest, chk, "apply-layout (partition + format + mount)",
                       "dracinstall apply-layout --plan /tmp/plan.json --target-root /mnt/target --log /tmp/install.log --layout-out /tmp/layout.json",
                       timeout=180):
            chk.summary()
            return 1
        # The layout JSON names the applied devices: with the fix
        # they are vda3/vda4/vda5 (offset by the 2 existing
        # entries); before the fix they were vda1/vda2/vda3 and
        # the format step would have destroyed the seed.
        run_cmd(guest, chk, "applied layout names the new EFI vda3",
                "grep -q '\"device\":\"/dev/vda3\"' /tmp/layout.json")
        run_cmd(guest, chk, "applied layout names the new swap vda4",
                "grep -q '\"device\":\"/dev/vda4\"' /tmp/layout.json")
        run_cmd(guest, chk, "applied layout names the new root vda5",
                "grep -q '\"device\":\"/dev/vda5\"' /tmp/layout.json")
        # The layout JSON is a single line, so plain `grep -c`
        # counts 1 for any match (matrix run 10): count
        # occurrences with -o, one line per match span.
        run_cmd(guest, chk, "applied layout has exactly 3 new partitions",
                "grep -o '\"device\":\"/dev/vda' /tmp/layout.json | grep -c '/dev/vda' > /tmp/n.txt; grep -qx 3 /tmp/n.txt")
        run_cmd(guest, chk, "applied layout names NO seeded partition (vda1/vda2 untouched)",
                "grep -c '\"device\":\"/dev/vda1\"' /tmp/layout.json > /tmp/n1.txt; grep -qx 0 /tmp/n1.txt; "
                "grep -c '\"device\":\"/dev/vda2\"' /tmp/layout.json > /tmp/n2.txt; grep -qx 0 /tmp/n2.txt")
        # --- The seed survived apply: the format step ran on the
        # new partitions only. ---
        run_cmd(guest, chk, "seeded ESP still FAT32 after apply",
                "blkid -o value -s TYPE /dev/vda1 | grep -qx vfat")
        run_cmd(guest, chk, "seeded Ubuntu root still ext4 after apply",
                "blkid -o value -s TYPE /dev/vda2 | grep -qx ext4")
        run_cmd(guest, chk, "new EFI vda3 is FAT32 after apply",
                "blkid -o value -s TYPE /dev/vda3 | grep -qx vfat")
        run_cmd(guest, chk, "new swap vda4 is swap after apply",
                "blkid -o value -s TYPE /dev/vda4 | grep -qx swap")
        run_cmd(guest, chk, "new root vda5 is ext4 after apply",
                "blkid -o value -s TYPE /dev/vda5 | grep -qx ext4")
        run_cmd(guest, chk, "seeded ESP marker files intact after apply",
                "mount -t vfat -o ro /dev/vda1 /mnt/esp; "
                "test -f /mnt/esp/EFI/Microsoft/Boot/bootmgfw.efi; test -f /mnt/esp/EFI/ubuntu/grubx64.efi; umount /mnt/esp")
        run_cmd(guest, chk, "seeded Ubuntu root marker files intact after apply",
                "mount -t ext4 -o ro /dev/vda2 /mnt/ubuntu; "
                "grep -q 'ID=ubuntu' /mnt/ubuntu/etc/os-release; "
                "test -f /mnt/ubuntu/boot/vmlinuz-6.18.65-dracos; umount /mnt/ubuntu")
        # --- install Core+TUI from the on-media repo (M5 CLI flow). ---
        if not run_cmd(guest, chk, "install Core+TUI from the on-media repo (offline)",
                       "dracinstall install --plan /tmp/plan.json --layout /tmp/layout.json --repo file:///mnt/cdrom/repo --pubkey /usr/share/dracpkg/dracos-repo-signing.pub --dracpkg-bin /usr/bin/dracpkg --log /tmp/install.log",
                       timeout=600):
            chk.summary()
            return 1
        run_cmd(guest, chk, "installed system has /sbin/init + dracpkg + install log",
                "ls /mnt/target/sbin/init /mnt/target/usr/bin/dracpkg /mnt/target/var/log/dracinstall.log")
        run_cmd(guest, chk, "installed user drac in /etc/passwd",
                "grep -q '^drac:' /mnt/target/etc/passwd")
        run_cmd(guest, chk, "install log records the drac-tui group landing",
                "grep -q 'dracfm-tui' /tmp/install.log")
        # Only the new root is ext4 on vda5: vda2 is ext4 too (the
        # seeded Ubuntu root), so the UUID must be scoped by
        # device, not by TYPE the way the M5 flow does it.
        uuid = run_capture(guest, chk, "root UUID from vda5 (scoped by device)",
                           "blkid -s UUID -o value /dev/vda5",
                           r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
        if uuid is None:
            chk.summary()
            return 1
        run_cmd(guest, chk, "installer wrote blkid cache with root UUID",
                f"grep -q '{uuid}' /mnt/target/etc/blkid.tab")
        run_cmd(guest, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
                "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
        run_cmd(guest, chk, "fstab mounts the root by UUID",
                f"grep -q 'UUID={uuid}' /mnt/target/etc/fstab")
        # --- The seed survived install too. ---
        run_cmd(guest, chk, "seeded ESP marker files intact after install",
                "mount -t vfat -o ro /dev/vda1 /mnt/esp; "
                "test -f /mnt/esp/EFI/Microsoft/Boot/bootmgfw.efi; test -f /mnt/esp/EFI/ubuntu/grubx64.efi; umount /mnt/esp")
        run_cmd(guest, chk, "seeded Ubuntu root marker files intact after install",
                "mount -t ext4 -o ro /dev/vda2 /mnt/ubuntu; "
                "grep -q 'ID=ubuntu' /mnt/ubuntu/etc/os-release; "
                "test -f /mnt/ubuntu/boot/vmlinuz-6.18.65-dracos; umount /mnt/ubuntu")
        # --- Kernel staging + cmdline (M5 CLI flow: the shell
        # stages between install and bootloader). ---
        run_cmd(guest, chk, "stage kernel + live initramfs into target /boot",
                "mkdir -p /mnt/target/boot; cp /mnt/cdrom/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/vmlinuz-6.18.65-dracos; cp /mnt/cdrom/boot/initrd.img-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos; ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
        run_cmd(guest, chk, "cmdline: root=UUID + console=ttyS0",
                f"printf 'root=UUID={uuid} ro console=ttyS0' > /mnt/target/etc/dracos/cmdline; grep -q 'root=UUID={uuid} ro console=ttyS0' /mnt/target/etc/dracos/cmdline")
        # --- Detection, then the bootloader with both --other flags. ---
        run_cmd(guest, chk, "mount the seeded ESP + Ubuntu root read-only for detection",
                "mount -t vfat -o ro /dev/vda1 /mnt/esp; mount -t ext4 -o ro /dev/vda2 /mnt/ubuntu")
        det = run_capture(guest, chk, "detect names the Ubuntu root (vda2: Linux Ubuntu 22.04)",
                          "dracinstall detect --root /mnt/ubuntu --partition vda2",
                          r"vda2: Linux Ubuntu 22\.04")
        if det is None:
            chk.summary()
            return 1
        start = len(guest.buf)
        if not run_cmd(guest, chk, "bootloader install (GRUB from the ISO trees, --other-esp + --other)",
                       "dracinstall bootloader --plan /tmp/plan.json --layout /tmp/layout.json --grub-pc-dir /mnt/cdrom/usr/share/dracos/grub/pc --grub-efi-dir /mnt/cdrom/usr/share/dracos/grub/efi --other-esp vda1:/mnt/esp --other vda2:/mnt/ubuntu --log /tmp/install.log",
                       timeout=180):
            chk.summary()
            return 1
        check_segment(guest, chk, "bootloader detected Windows on the ESP",
                      start, r"DETECTED vda1: Windows")
        check_segment(guest, chk, "bootloader detected Ubuntu from its root",
                      start, r"DETECTED vda2: Linux Ubuntu")
        check_segment(guest, chk, "bootloader mode uefi",
                      start, r"BOOTLOADER uefi")
        # ENTRIES = 1 (dracOS) + 2 others - 1 skipped (Ubuntu) = 2.
        check_segment(guest, chk, "bootloader ENTRIES 2 (dracOS + Windows)",
                      start, r"ENTRIES 2")
        check_segment(guest, chk, "bootloader SKIPPED Ubuntu (no .efi in root evidence, by design)",
                      start, r"SKIPPED Ubuntu on vda2: no bootable EFI file in its evidence")
        cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
        run_cmd(guest, chk, "grub.cfg has the dracOS entry",
                f"grep -q \"menuentry 'dracOS'\" {cfg}")
        # The pattern is a REGEX (drac-coreutils grep): literal
        # parens in the title must be escaped, or `(on vda1)`
        # parses as a group matching "on vda1" without the parens
        # and the check fails on the correct file (run 12).
        run_cmd(guest, chk, "grub.cfg chainloads Windows (on vda1)",
                f"grep -q \"menuentry 'Windows \\(on vda1\\)'\" {cfg}")
        run_cmd(guest, chk, "grub.cfg Windows entry chainloads bootmgfw.efi",
                f"grep -q 'chainloader /EFI/Microsoft/Boot/bootmgfw.efi' {cfg}")
        run_cmd(guest, chk, "grub.cfg has NO Ubuntu entry (skipped, as reported)",
                f"grep -c \"menuentry 'Ubuntu\" {cfg} > /tmp/n.txt; grep -qx 0 /tmp/n.txt")
        run_cmd(guest, chk, "grub.cfg linux line carries root=UUID + console=ttyS0",
                f"grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro console=ttyS0' {cfg}")
        run_cmd(guest, chk, "grub.cfg has exactly one linux line",
                f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
        run_cmd(guest, chk, "new ESP holds dracOS grubx64.efi + fallback BOOTX64.EFI",
                "ls /mnt/target/boot/efi/EFI/dracos/grubx64.efi /mnt/target/boot/efi/EFI/BOOT/BOOTX64.EFI")
        # Unmount deepest first (new EFI under /boot under /),
        # then the detection mounts, then the cdrom.
        run_cmd(guest, chk, "unmount target /boot/efi",
                "umount /mnt/target/boot/efi")
        run_cmd(guest, chk, "unmount target root", "umount /mnt/target")
        run_cmd(guest, chk, "unmount detection mounts + cdrom + sync",
                "umount /mnt/esp /mnt/ubuntu /mnt/cdrom; sync")
        poweroff_via_sigterm(guest, chk)
        if guest.proc.poll() is None:
            chk.record("live guest powered off (no second QEMU on the disk)",
                       False, "QEMU still running after SIGTERM poweroff")
            chk.summary()
            return 1
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print("M7-DUAL-BOOT-UEFI-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom. The live boot may
    # have written the OVMF vars, so refresh them first (the M6
    # main does the same). The disk's only fallback loader is
    # dracOS's own on the new ESP (vda3) — the seeded Windows ESP
    # carries no BOOTX64.EFI by design (see the seed script).
    shutil.copyfile(OVMF_VARS, os.path.join(logdir, "OVMF_VARS.fd"))
    log_disk = os.path.join(logdir, f"m7-disk-{mode}.serial")
    guest2 = DiskGuest(image, mode, log_disk,
                       os.path.join(logdir, "OVMF_VARS.fd"))
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest2, chk, mode, uuid)
        if ok:
            run_cmd(guest2, chk, "TUI edition installed "
                    "(dracfm-tui/dracedit/dracmon-tui/dracsettings-tui)",
                    "ls /usr/bin/dracfm-tui /usr/bin/dracedit "
                    "/usr/bin/dracmon-tui /usr/bin/dracsettings-tui")
            ok = chk.all_ok()
    finally:
        if guest2.proc is not None and guest2.proc.poll() is None:
            guest2.proc.terminate()
            try:
                guest2.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                guest2.proc.kill()
        try:
            guest2.logf.close()
        except Exception:
            pass
    ok = chk.summary() and ok
    print(f"M7-DUAL-BOOT-{mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


SCENARIOS = {
    "full-disk": scenario_full_disk,
    "corrupt-index": scenario_corrupt_index,
    "btrfs": scenario_btrfs,
    "luks": scenario_luks,
    "powercut": scenario_powercut,
    "dual-boot": scenario_dual_boot,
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
