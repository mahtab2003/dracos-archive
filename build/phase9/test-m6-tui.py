#!/usr/bin/env python3
"""dracOS Phase 9 M6 — TUI installer in-guest verification driver.

Boots the live ISO in QEMU (BIOS/SeaBIOS or UEFI/OVMF), logs in on
the serial console as root (live-media fixture root / dracos), and
drives the REAL `dracinstall tui` installer over that console —
every keypress the pty e2e used, but against a real virtio disk
and the real on-media repo:

  Welcome -> Disk (vda) -> Layout (Erase) -> Encryption (off)
  -> User (drac / dracos) -> Edition (Core + TUI, the default)
  -> Summary -> Progress (engine: apply + install + bootloader)
  -> Done -> INSTALL-COMPLETE

Then, back at the root shell, the driver verifies the engine
staged the kernel + live initramfs into the target /boot
(the engine stages them itself since M6 verify run 3 — the
fused engine failed at bootloader-kernel on an empty /boot
before that fix), rewrites the cmdline and patches grub.cfg's
linux line to add console=ttyS0, unmounts and powers off —
then reboots from the installed disk and proves the installed
system reaches a login prompt as drac / correct-horse (the
M5 disk phase, reused verbatim, plus a TUI-edition check).

Driver facts that are NOT product defects (recorded, not hidden):
- The installer writes NO console= into /etc/dracos/cmdline
  (build_kernel_cmdline: `root=UUID=... ro`), so the installed
  grub.cfg has no serial console either. On real hardware the
  installed system boots to a tty1 login — this is only a
  test-harness need. The driver therefore patches the target's
  cmdline AND grub.cfg's linux line after the TUI quits, and
  records both patches as explicit harness steps; the bootloader
  proof itself (the engine's own grub.cfg carrying root=UUID)
  is checked BEFORE the patch.
- The TUI is a diff renderer: the serial stream holds only
  changed cells, so screen text arrives with single-character
  holes wherever the new text coincides with the previous
  frame at the same position — and the border title's
  unchanged prefix is never re-emitted at all. The pty e2e
  avoids this by forcing full redraws via resize; the serial
  console cannot, so this driver matches screen text FUZZILY
  (expected text with up to 1–2 characters missing — 3 for
  the Summary's Edition line, whose needle holds three
  spaces the renderer drops at once, verify run 2) and only
  ever asserts text that changed on that transition. One
  line cannot be matched even fuzzily: the packages detail
  changes "drac-core" -> "drac-tui" in place, so the
  renderer emits only "tui" and the full "Installing package
  group drac-tui" never appears contiguously (verify run 3:
  the check burned its whole 300 s timeout while the group
  genuinely installed). That check waits for the changed
  fragment "tui" as a plain substring from just after the
  drac-core match instead, and the post-install log grep
  proves the group itself landed.
- The probe filters ram/loop/sr/zram out of the disk list
  (M6 verify run 1: the unfiltered list held ~26 entries and
  defaulted to ram0). The driver still navigates with Down
  until the "> vda" marker appears, and records the press
  count — 0 in the live guest proves the filter works.
- The serial console's winsize is 0x0 until set, and
  Terminal::enter refuses anything under 40x10 — so the driver
  runs `stty cols 80 rows 24` (live /bin/stty exists) and exports
  TERM=xterm-256color before launching the TUI.
- Signature verification on the TUI path: the engine passes
  pubkey None, but dracpkg update ALWAYS verifies the index +
  groups signatures, defaulting to
  /usr/share/dracpkg/dracos-repo-signing.pub (client.rs:902,964
  + DEFAULT_PUBKEY_PATH) — the install cannot succeed against
  a tampered repo. The M5 CLI passed the pubkey explicitly;
  the TUI relies on the same default.

Usage:
  test-m6-tui.py --iso ISO --image IMG --mode bios|uefi [--logdir DIR]
Exit 0 iff every check passes. Serial logs land under --logdir.
"""
import argparse
import importlib.util
import os
import re
import shutil
import sys
import time

M5_DRIVER = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                         "test-m5-live.py")
spec = importlib.util.spec_from_file_location("m5_driver", M5_DRIVER)
m5 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m5)

QEMU = m5.QEMU
Check = m5.Check
login_as = m5.login_as
poweroff_via_sigterm = m5.poweroff_via_sigterm
expect_re = m5.expect_re
run_cmd = m5.run_cmd
run_capture = m5.run_capture
check_segment = m5.check_segment
rescue_diagnosis = m5.rescue_diagnosis
disk_phase = m5.disk_phase
LiveGuest = m5.LiveGuest
DiskGuest = m5.DiskGuest
OVMF_CODE = m5.OVMF_CODE
OVMF_VARS = m5.OVMF_VARS

ANSI = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07|\x1b[@-_]|\x07")


def stripped_text(buf):
    """The serial stream with ANSI escapes removed (non-ASCII
    text — em-dashes, box drawing — is KEPT, like the pty
    harness's strip). The TUI is a diff renderer, so this is
    the text the guest actually emitted, holes and all."""
    return ANSI.sub(b"", buf).decode("utf-8", "replace").replace("\r", "")


def fuzzy_contains(text, needle, max_holes=2):
    """True iff `needle` appears in `text` with at most
    `max_holes` characters missing. The diff renderer emits
    only changed cells, so screen text arrives with
    single-character holes wherever the new text coincides
    with the previous frame at the same position (M6 verify
    run 1: "Step 2/9: Choose a disk" never appeared — "Step "
    and "/9: " were unchanged from the Welcome title and
    never re-emitted; "Review the install" arrived as
    "Review the i" + "nstall"). The pty e2e avoids this by
    forcing full redraws via resize; the serial console
    cannot, so the in-guest driver matches fuzzily instead.
    One hole for short needles, two for longer ones: the
    deletion test is exact-match-first, so a clean emission
    always passes, and a 1–2 char hole still does."""
    if needle in text:
        return True
    n = len(needle)
    holes = 1 if n < 12 else max_holes
    for h in range(1, holes + 1):
        for idxs in __import__("itertools").combinations(range(n), h):
            if "".join(c for i, c in enumerate(needle) if i not in idxs) in text:
                return True
    return False


def wait_fuzzy(guest, needles, timeout=30, start=0, max_holes=2):
    """Pump the serial socket until any of `needles` (a str or
    a list) fuzzy-matches the stripped stream at/after char
    offset `start`. Returns the needle that matched, or None.
    `start` is a char offset into the STRIPPED text, which is
    append-only, so an offset captured before a keypress stays
    valid — the same-frame trap the first version of this
    driver fell into (a fresh raw offset after the title
    matched misses body text that already landed).
    `max_holes` is 2 by default; the Summary's Edition line
    needs 3 — "Edition: Core + TUI" arrives as
    "Edition:Core+TUI", three spaces coinciding with the
    previous frame (verify run 2) — and the caller says so
    explicitly rather than loosening every check."""
    if isinstance(needles, str):
        needles = [needles]
    end = time.time() + timeout
    while time.time() < end:
        text = stripped_text(guest.buf)[start:]
        for needle in needles:
            if fuzzy_contains(text, needle, max_holes=max_holes):
                return needle
        guest._pump(0.2)
    text = stripped_text(guest.buf)[start:]
    for needle in needles:
        if fuzzy_contains(text, needle, max_holes=max_holes):
            return needle
    return None


def wait_substring(guest, needle, timeout=30, start=0):
    """Pump the serial socket until the PLAIN substring
    `needle` appears in the stripped stream at/after char
    offset `start`. Unlike wait_fuzzy this does no hole
    deletion, so it cannot false-positive on a 1-hole
    variant ("ti" in "Partitioning") — it is for needles
    that are themselves the whole changed fragment the diff
    renderer emitted ("tui" when the packages detail changes
    groups), where the caller has already excluded everything
    before `start`. Returns True, or False on timeout."""
    end = time.time() + timeout
    while time.time() < end:
        if needle in stripped_text(guest.buf)[start:]:
            return True
        guest._pump(0.2)
    return needle in stripped_text(guest.buf)[start:]


def drive(guest, chk, name, keys, title_pat, extra=(), timeout=30):
    """Send `keys`, then pass iff the new screen's title AND
    every extra pattern fuzzy-match the stripped stream
    afterwards. ALL patterns are searched from ONE stripped
    offset recorded BEFORE the keypress: the TUI writes a
    whole frame in one write, so the title (top of frame) and
    the body (below it) arrive together. Title patterns name
    only the text that CHANGED on that transition — the
    border title's unchanged prefix ("dracOS Installer —
    Step " and "/9: ") is never re-emitted, so a pattern
    containing it can never match (run 1)."""
    start = len(stripped_text(guest.buf))
    guest.send(keys)
    ok = wait_fuzzy(guest, title_pat, timeout, start) is not None
    chk.record(name, ok, "" if ok else f"pattern {title_pat!r} never appeared")
    if not ok:
        return False, start
    for pat, ename in extra:
        ok2 = wait_fuzzy(guest, pat, timeout, start) is not None
        chk.record(ename, ok2, "" if ok2 else f"pattern {pat!r} never appeared")
        if not ok2:
            return False, start
    return True, start


def select_disk_vda(guest, chk, disk_start):
    """Move the Disk-step selection to vda and press nothing
    else. The list is sorted by name and the default is the
    first entry, which is vda in the live guest once the
    probe filters ram/loop/sr/zram — but real hardware may
    hold other real disks first, so this presses Down until
    the "> vda" marker appears (at most 30 presses) and
    records how many it took: 0 in the live guest proves the
    filter works (run 1 needed 25, to get past loop0-7,
    ram0-15 and sr0). The marker is matched fuzzily: the
    space between ">" and "vda" is a cell the previous frame
    may already have had, so it can arrive holed (">vda").
    The first check waits for the Disk frame to arrive; the
    per-press checks are quick (the TUI answers a key in
    ~100 ms), so a long wait per press would waste minutes."""
    if wait_fuzzy(guest, "> vda", timeout=10, start=disk_start) is not None:
        chk.record("vda selected on the Disk step", True,
                   "after 0 Down presses (first in the list)")
        return True
    for downs in range(1, 31):
        guest.send("\x1b[B")
        time.sleep(0.5)
        guest._pump(0.5)
        if fuzzy_contains(stripped_text(guest.buf)[disk_start:], "> vda"):
            chk.record("vda selected on the Disk step", True,
                       f"after {downs} Down press(es)")
            return True
    chk.record("vda selected on the Disk step", False,
               "30 Down presses and vda never became selected")
    return False


def type_text(guest, text):
    """Type `text` one char at a time (the pty e2e's idiom: the
    key parser sees the same byte stream either way, and one
    char per send keeps the settle behaviour identical)."""
    for ch in text:
        guest.send(ch)


def live_phase(guest, chk, mode):
    """Boot the live ISO, drive the TUI installer to a Core+TUI
    install, then finish the bootable system from the shell.
    Returns the installed root UUID on success, else None."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=live\.target", "boot target live.target"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="M6-LIVE-OK"):
        return None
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

    # --- TUI prerequisites: the password file + a real terminal.
    # The TUI reads the secret file before touching the terminal
    # (fail fast), needs TERM set (unknown TERM is refused) and a
    # winsize >= 40x10 (the serial console reports 0x0 until set).
    run_cmd(guest, chk, "user password file written (drac / correct-horse)",
            "printf 'correct-horse\\n' > /tmp/user-pass; chmod 600 /tmp/user-pass; test -s /tmp/user-pass")
    run_cmd(guest, chk, "serial console sized 80x24 + TERM set",
            "export TERM=xterm-256color; stty cols 80 rows 24; stty size | grep -qx '24 80'")

    # --- Drive the TUI. Every Enter is "\r"; the engine runs in
    # the worker thread after Summary, and the TUI quits to the
    # shell with INSTALL-COMPLETE on Done.
    start = len(stripped_text(guest.buf))
    guest.send(
        "dracinstall tui --user-password-file /tmp/user-pass "
        "--target-root /mnt/target --log /tmp/install.log; "
        "echo M6-TUI-EXIT rc=$?\n"
    )
    ok = wait_fuzzy(guest, "Welcome to dracOS", 60, start) is not None
    chk.record("TUI welcome renders", ok)
    if not ok:
        return None
    # Title patterns name only the text that CHANGED on each
    # transition (see drive()): "User and hostname" arrives as
    # "Use" + " and hostname" (the 'r' coincides with the old
    # title), and "Edition" as "Editio" (the 'n' coincides) —
    # so those two are matched on their intact tails.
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
    # The Edition line needs max_holes=3 (see wait_fuzzy):
    # its needle holds three spaces and the diff renderer
    # drops all three on this transition. Proven against the
    # real run-2 serial: 2 holes fail, 3 pass, and no 3-hole
    # match exists anywhere before the Summary frame.
    for pat, name, holes in [
        ("Disk: vda", "summary names the disk", 2),
        ("User: drac", "summary names the user", 2),
        ("Hostname: dracos", "summary names the hostname", 2),
        ("Edition: Core + TUI", "summary names the TUI edition", 3),
    ]:
        ok = wait_fuzzy(guest, pat, 30, summary_start,
                        max_holes=holes) is not None
        chk.record(name, ok)
        if not ok:
            return None
    ok, progress_start = drive(guest, chk, "Summary -> Progress (engine starts)",
                               "\r", "Installing", timeout=60)
    if not ok:
        return None
    # The engine runs apply + install + bootloader in the guest:
    # minutes under TCG. The progress evidence is the engine's
    # Detail lines (fresh text in the detail row, matched
    # fuzzily) — NOT the [x] phase rows: a phase's mark changes
    # by ONE cell ("[>]" -> "[x]"), so the "x" is emitted alone
    # and "[x] <label>" never appears contiguously; the pty
    # e2e covers the [x] rendering with forced full redraws,
    # which the serial console cannot do. Done is the terminal
    # proof: run_install sends it only after all three steps
    # succeed.
    for pat, name, timeout in [
        ("Formatting /dev/vda", "engine formats the target disk", 180),
        ("Installing package group drac-core", "engine installs drac-core", 300),
    ]:
        ok = wait_fuzzy(guest, pat, timeout, progress_start) is not None
        chk.record(name, ok)
        if not ok:
            return None
    # The drac-tui group is proven by the detail row's CHANGED
    # text, not the full line (see the module docstring): the
    # row reads "Installing package group drac-core" first, and
    # when the group changes the renderer emits only "tui".
    # The search starts after the drac-core match, so the only
    # "tui" in the window is the group change — proven against
    # the real run-3 serial — and the post-install log grep
    # below proves the group itself landed.
    core_end = len(stripped_text(guest.buf))
    ok = wait_substring(guest, "tui", 300, core_end)
    chk.record("engine installs drac-tui", ok)
    if not ok:
        return None
    ok = wait_fuzzy(guest, ["Install complete", "dracOS is installed"],
                    300, progress_start) is not None
    chk.record("install reaches the Done screen", ok)
    if not ok:
        return None
    start = len(stripped_text(guest.buf))
    guest.send("\r")  # Done -> quit
    ok = wait_fuzzy(guest, "INSTALL-COMPLETE", 30, start) is not None
    chk.record("Done -> INSTALL-COMPLETE on exit", ok)
    if not ok:
        return None
    chk.record("exit line names the Done step",
               "INSTALLER-QUIT step=Done" in stripped_text(guest.buf))
    guest.send("echo M6-SHELL-BACK\n")
    if not guest.expect("\r\nM6-SHELL-BACK\r\n", timeout=30):
        chk.record("shell back after the TUI quits", False)
        return None
    chk.record("shell back after the TUI quits", True)

    # --- Post-install from the shell (the engine stages the
    # kernel itself since M6 verify run 3, and writes no
    # console= — see the module doc).
    uuid = run_capture(guest, chk, "root UUID from the installed cmdline",
                       "cat /mnt/target/etc/dracos/cmdline",
                       r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
    if uuid is None:
        return None
    run_cmd(guest, chk, "installer wrote blkid cache with root UUID",
            f"grep -q '{uuid}' /mnt/target/etc/blkid.tab")
    run_cmd(guest, chk, "installer wrote blkid.conf pointing at /etc/blkid.tab",
            "grep -qx 'CACHE_FILE=/etc/blkid.tab' /mnt/target/etc/blkid.conf")
    run_cmd(guest, chk, "installer wrote /etc/dracos/cmdline",
            "grep -q 'root=UUID=' /mnt/target/etc/dracos/cmdline")
    run_cmd(guest, chk, "install log exists and is non-empty",
            "test -s /tmp/install.log")
    run_cmd(guest, chk, "install log records the drac-tui group landing",
            "grep -q 'dracfm-tui' /tmp/install.log")
    # The engine stages the kernel itself now (M6 verify run
    # 3): the driver only verifies the staged pair is in
    # /boot. The console patch below is still harness-only.
    run_cmd(guest, chk, "engine staged kernel + live initramfs into target /boot",
            "ls -l /mnt/target/boot/vmlinuz-6.18.65-dracos /mnt/target/boot/initrd.img-6.18.65-dracos")
    if mode == "uefi":
        cfg = "/mnt/target/boot/efi/EFI/dracos/grub.cfg"
    else:
        cfg = "/mnt/target/boot/grub/grub.cfg"
    # The bootloader proof FIRST (the engine's own grub.cfg),
    # then the harness-only console patch for serial visibility.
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
        return None
    return uuid


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", required=True)
    ap.add_argument("--image", required=True)
    ap.add_argument("--mode", required=True, choices=["bios", "uefi"])
    ap.add_argument("--logdir", default="/tmp/p9m6-live")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    for p in (args.iso, args.image):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("M6-BOOT-FAIL: OVMF firmware missing under /usr/share/OVMF/")
            return 1
    vars_copy = os.path.join(args.logdir, "OVMF_VARS.fd")
    if args.mode == "uefi":
        shutil.copyfile(OVMF_VARS, vars_copy)

    chk = Check()
    log_live = os.path.join(args.logdir, f"m6-live-{args.mode}.serial")
    guest = LiveGuest(args.iso, args.image, args.mode, log_live, vars_copy)
    uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial socket up)", True)
        uuid = live_phase(guest, chk, args.mode)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print(f"M6-LIVE-{args.mode.upper()}-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    if args.mode == "uefi":
        shutil.copyfile(OVMF_VARS, vars_copy)
    log_disk = os.path.join(args.logdir, f"m6-disk-{args.mode}.serial")
    guest2 = DiskGuest(args.image, args.mode, log_disk, vars_copy)
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest2, chk, args.mode, uuid)
        if ok:
            # The TUI edition is the point of M6: its group must
            # have landed on the installed root, not just Core.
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
    print(f"M6-LIVE-{args.mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
