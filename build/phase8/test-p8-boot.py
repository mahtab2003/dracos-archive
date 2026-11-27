#!/usr/bin/env python3
"""dracOS Phase 8 M7 (gate) — QEMU integration test for the Phase 8 TUI rootfs.

Boots the p8 TUI image (p7m6 base + signed TUI test repo, NO TUI
binaries pre-installed) in QEMU and exercises the whole Phase 8
stack end to end over the serial console:

  main       boot (5 services incl. dracdod), root login, `dracinit
             ctl` against the REAL PID 1 (status / stop / start of
             dracdod.service — the control channel's server side,
             host-verified only against a fake server until now),
             Core-state check (the four TUI binaries absent),
             `dracpkg update` + `group install drac-tui` from the
             signed file:// repo (real .drac packages), then each
             TUI app open / navigate / quit cleanly in the guest:
             dracfm-tui, dracedit, dracmon-tui, dracsettings-tui,
             dracpkg tui, dracnet tui, dracdisk tui, draclog view.
             `group remove drac-tui` returns the guest to Core
             (binaries gone, list empty, verify-installed clean).
             Budgets (§1, design decision 14): initramfs size
             <= 1.1 GB, guest idle memory (MemTotal-MemAvailable
             with the TUI set installed) <= 110 MB, and dracmon-tui's
             own RSS read from its process table while it runs.
             Clean poweroff.
  powercut   the Phase 7 account-DB power cut, re-run on the p8
             image (regression: Phase 8 did not touch the account
             DB, but the gate's QEMU list includes a power cut).
  bad-passwd the p7m6 bad-passwd variant initramfs (passwd
             truncated mid-line): draclogin reports "account
             database error", getty re-prompts, PID 1 stays alive.
             The variant is NOT rebuilt for p8 — /etc/passwd is
             identical to the p7m6 image and draclogin is unchanged
             in Phase 8.

TUI driving: the guest console is a serial tty (80x24 — dractui
falls back to 80x24 on a 0x0 winsize), so the apps run with
TERM=xterm (in the dractui allowlist) exactly as on a real console.
The serial stream carries the apps' ANSI output, so the driver
reconstructs the screen from the raw bytes (the Screen class below:
cursor moves, clear, alternate screen, SGR ignored) and asserts on
the reconstructed text — never by grepping the raw transcript for
diff-rendered text (the M4 lesson: the renderer fragments on-screen
text across writes). The quit markers (FM-QUIT-OK etc.) ARE printed
as plain text after the terminal is restored, so those are checked
in the raw stream, and the shell prompt afterwards must accept
input — that proves the raw-mode restore.

Test passwords are the documented fixtures: root `dracos`, drac
`dracos42`.

Usage:
  test-p8-boot.py [--initrd PATH] [--scenario all|main|powercut|bad-passwd] [--logdir DIR]
Exit 0 iff every check passes. The full serial logs are saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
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
    "~/dracos/images/x86_64/initramfs-p8-6.18.65-dracos.cpio.gz"
)
INITRD_BADPASSWD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p7m6-bad-passwd-6.18.65-dracos.cpio.gz"
)
PHASE8_DIR = os.path.expanduser("~/dracos/build/phase8")
DRIVE = os.path.join(PHASE8_DIR, "p8-test-drive.img")
REPO_TUI = "file:///opt/dracpkg-test-repo-tui"

ROOT_PASS = "dracos"
DRAC_PASS = "dracos42"

# §1 budgets (design decision 14): image <= 1.1 GB, TUI idle <= 110 MB.
IMAGE_BUDGET_BYTES = 1100 * 1024 * 1024
IDLE_RAM_BUDGET_KB = 110 * 1024


class Screen:
    """Minimal VT screen reconstruction: 80x24 grid fed with the raw
    serial bytes of a dractui app. Handles cursor moves, clear,
    alternate-screen enter/exit, SGR (ignored), CR/LF/BS and
    printable text. Anything unhandled is ignored, never fatal —
    the grid just degrades, and the WAIT then fails loudly."""

    COLS = 80
    ROWS = 24

    def __init__(self):
        self.grid = [[" "] * self.COLS for _ in range(self.ROWS)]
        self.x = 0
        self.y = 0
        self.saved = (0, 0)

    def clear(self):
        self.grid = [[" "] * self.COLS for _ in range(self.ROWS)]

    def put(self, ch):
        if self.y < 0 or self.y >= self.ROWS:
            return
        if self.x >= self.COLS:
            self.x = 0
            self.y = min(self.y + 1, self.ROWS - 1)
        self.grid[self.y][self.x] = ch
        self.x += 1

    def csi(self, params, final):
        nums = []
        for part in params.replace("?", "").split(";"):
            if part == "":
                nums.append(0)
            elif part.isdigit():
                nums.append(int(part))
        def n(i, default):
            v = nums[i] if i < len(nums) else 0
            return v if v != 0 else default
        if final in ("H", "f"):
            self.y = max(0, min(self.ROWS - 1, n(0, 1) - 1))
            self.x = max(0, min(self.COLS - 1, n(1, 1) - 1))
        elif final == "A":
            self.y = max(0, self.y - n(0, 1))
        elif final == "B":
            self.y = min(self.ROWS - 1, self.y + n(0, 1))
        elif final == "C":
            self.x = min(self.COLS - 1, self.x + n(0, 1))
        elif final == "D":
            self.x = max(0, self.x - n(0, 1))
        elif final == "G":
            self.x = max(0, min(self.COLS - 1, n(0, 1) - 1))
        elif final == "d":
            self.y = max(0, min(self.ROWS - 1, n(0, 1) - 1))
        elif final == "J":
            mode = nums[0] if nums else 0
            if mode in (2, 3):
                self.clear()
            elif mode == 0:
                for xx in range(self.x, self.COLS):
                    self.grid[self.y][xx] = " "
                for yy in range(self.y + 1, self.ROWS):
                    self.grid[yy] = [" "] * self.COLS
        elif final == "K":
            mode = nums[0] if nums else 0
            if mode == 0:
                for xx in range(self.x, self.COLS):
                    self.grid[self.y][xx] = " "
            elif mode == 2:
                self.grid[self.y] = [" "] * self.COLS
        elif final == "s":
            self.saved = (self.x, self.y)
        elif final == "u":
            self.x, self.y = self.saved
        elif final in ("h", "l"):
            # Alternate screen (?1049h/?1049l) starts a fresh frame.
            if "1049" in params:
                self.clear()
                self.x = 0
                self.y = 0
        # m, r and everything else: ignored (SGR / scroll region).

    def feed(self, data):
        text = data.decode("utf-8", errors="replace")
        i = 0
        while i < len(text):
            ch = text[i]
            if ch == "\x1b":
                if i + 1 < len(text) and text[i + 1] == "[":
                    j = i + 2
                    while j < len(text) and not ("@" <= text[j] <= "~"):
                        j += 1
                    if j < len(text):
                        self.csi(text[i + 2:j], text[j])
                        i = j + 1
                        continue
                    break  # truncated sequence: wait for more bytes
                if i + 1 < len(text) and text[i + 1] == "]":
                    # OSC: skip to BEL or ST.
                    j = text.find("\x07", i + 2)
                    k = text.find("\x1b\\", i + 2)
                    ends = [e for e in (j, k) if e != -1]
                    if ends:
                        i = min(ends) + (1 if min(ends) == j else 2)
                        continue
                    break
                if i + 1 < len(text) and text[i + 1] == "7":
                    self.saved = (self.x, self.y)
                    i += 2
                    continue
                if i + 1 < len(text) and text[i + 1] == "8":
                    self.x, self.y = self.saved
                    i += 2
                    continue
                if i + 1 < len(text) and text[i + 1] == "M":
                    self.y = max(0, self.y - 1)
                    i += 2
                    continue
                if i + 1 < len(text) and text[i + 1] == "c":
                    self.clear()
                    self.x = 0
                    self.y = 0
                    i += 2
                    continue
                i += 1
                continue
            if ch == "\r":
                self.x = 0
            elif ch == "\n":
                self.y = min(self.y + 1, self.ROWS - 1)
            elif ch == "\x08":
                self.x = max(0, self.x - 1)
            elif ch == "\x07":
                pass
            elif ord(ch) >= 0x20 and ch != "\x7f":
                self.put(ch)
            i += 1

    def text(self):
        return "\n".join("".join(row).rstrip() for row in self.grid)

    def contains(self, needle):
        return any(needle in "".join(row) for row in self.grid)


def screen_since(guest, mark):
    """Reconstruct the screen from the serial bytes after `mark`."""
    scr = Screen()
    scr.feed(guest.buf[mark:])
    return scr


def wait_screen(guest, mark, needle, timeout=30):
    """True iff `needle` appears on the reconstructed screen within
    `timeout` s (reconstructed from `mark` on every poll, so later
    frames overwrite earlier ones)."""
    end = time.time() + timeout
    while time.time() < end:
        guest._drain()
        if screen_since(guest, mark).contains(needle):
            return True
        time.sleep(0.2)
        guest._pump(0.2)
    return screen_since(guest, mark).contains(needle)


def run_tui(guest, chk, launch, waits, keys, quit_marker, name,
           quit_key="q", post_waits=(), quit_timeout=30):
    """Launch one TUI app, wait for its screen content, send
    navigation keys, optionally wait for post-key screen content,
    send the quit key, wait for the quit marker, then prove the
    shell is back and accepts input (the raw-mode restore).
    `keys` is a list of (bytes-as-str, pause-seconds). Returns True
    iff all checks pass. The driver sends the launch line via
    send_marked, so the mark covers the app's whole run."""
    mark = send_marked(guest, launch + "\n")
    ok = True
    # The TUI must actually enter the alternate screen. Without
    # this, a failed launch that prints usage (or an error) on the
    # main screen passes the `waits` vacuously: the reconstructed
    # screen still holds the echoed command line, which contains
    # the app name (gate run 2: stale dracpkg/dracnet printed usage
    # yet "screen shows 'dracpkg tui'" / "'lo'" PASSED on the echo).
    # Every dractui app enters the alt screen in Terminal::enter.
    time.sleep(1.0)
    guest._drain()
    entered = b"\x1b[?1049h" in guest.buf[mark:]
    chk.record(f"{name}: entered alternate screen", entered)
    ok = ok and entered
    if entered:
        for w in waits:
            got = wait_screen(guest, mark, w, timeout=30)
            chk.record(f"{name}: screen shows {w!r}", got)
            ok = ok and got
            if not got:
                break
    if ok:
        for k, pause in keys:
            guest.send(k)
            time.sleep(pause)
        for w in post_waits:
            got = wait_screen(guest, mark, w, timeout=30)
            chk.record(f"{name}: screen shows {w!r} after keys", got)
            ok = ok and got
            if not got:
                break
    if ok:
        guest.send(quit_key)
        time.sleep(0.5)
        # The marker is followed by CRLF for the bare markers, but
        # dracfm-tui prints `FM-QUIT-OK <cwd>` and dracedit prints
        # `EDIT-QUIT-OK <path>` (by design, documented in their
        # crate headers) — gate run 2 failed both on a marker +
        # `\r\n` regex that could never match. Accept any
        # whitespace (or end of stream) after the marker.
        got = expect_fresh(guest, re.escape(quit_marker) + r"(?:\s|$)",
                           mark, timeout=quit_timeout)
        chk.record(f"{name}: quit marker {quit_marker}", got)
        ok = ok and got
    elif entered:
        # The app started and is (probably) still holding the
        # console: try `q` / Ctrl-Q once so the next step can
        # proceed instead of cascading every later check.
        guest.send("q")
        time.sleep(0.5)
        guest.send("\x11")
        time.sleep(0.5)
    # else: the app never started, so the prompt is already clean —
    # send NO recovery keys; they would be typed as a command line.
    # Shell back? A fresh prompt that accepts input proves the
    # terminal was restored (a TUI that dies leaving raw mode set
    # swallows the echo). The marker must appear as its own output
    # line: the bare string also occurs in the echoed command line
    # itself, and gate run 2 passed this check vacuously on the
    # "2qecho ...-BACK-OK: command not found" echo.
    mark2 = send_marked(guest, f"echo {name}-BACK-OK\n")
    got = expect_fresh(guest,
                       r"\r\n" + re.escape(f"{name}-BACK-OK") + r"\r\n",
                       mark2, timeout=30)
    chk.record(f"{name}: shell accepts input after quit", got)
    return ok and got


def run_rc_expect(guest, chk, cmd, want, name, timeout=60):
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, rf"RC={want}\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


def scenario_main(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"starting 5 service\(s\)", "5 services started (dracdev+zram+dracdod+2 gettys)"),
        (r"all services started — supervising", "supervision loop entered"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))

    if not boot_and_login_root(guest, chk):
        return
    # The TUI apps need a TERM in the allowlist; the serial console
    # reports a 0x0 winsize, which dractui falls back to 80x24.
    send_cmd(guest, "export TERM=xterm\n")

    # --- dracinit control channel, server side (real PID 1) -----------
    # Host verification used a fake server; this is the first time
    # the channel is exercised against the real supervisor.
    # NOTE (gate run 3): the driver expected the WIRE reply format
    # ("OK ..."), but `dracinit ctl` prints `reply.text` — parse_reply
    # strips the "OK " prefix before printing (control.rs). The guest
    # replies are "dracdod.service running pid 67" / "stopped" /
    # "started (pid 78)" — exactly what the host M7CTL e2e §E asserts
    # ("dracdod.service running pid 1234", "started (pid 4321)"). No
    # code bug; expect the printed text. The stop regex is anchored
    # to its own output line: PID 1 also logs "dracdod.service
    # stopped (killed by signal 15)", which a bare `stopped` would
    # match vacuously.
    ok, mark = run_rc_expect(guest, chk,
                             "dracinit ctl status dracdod.service", 0,
                             "ctl status dracdod.service RC=0")
    if ok:
        chk.record("ctl status reports dracdod running with a pid",
                   expect_fresh(guest, r"dracdod\.service running pid [0-9]+",
                                mark, timeout=30))
    ok, mark = run_rc_expect(guest, chk,
                             "dracinit ctl stop dracdod.service", 0,
                             "ctl stop dracdod.service RC=0")
    if ok:
        chk.record("ctl stop replies stopped",
                   expect_fresh(guest, r"\r\nstopped\r\n", mark, timeout=30))
    time.sleep(1)
    # NOTE (gate run 3): `ps | grep -q /sbin/dracdod` matches grep's
    # OWN cmdline, so the "gone" check always saw RC=0 — the stop
    # genuinely worked (PID 1 logged the SIGTERM kill, no restart
    # followed, and `ctl start` later replied "started (pid 78)",
    # not "already running"). The `[d]` bracket keeps grep from
    # matching itself: its argv holds "[d]racdod", never "dracdod".
    run_rc_fail(guest, chk, "ps | grep -q '/sbin/[d]racdod'",
                "dracdod gone after ctl stop (no restart-policy re-apply)")
    ok, mark = run_rc_expect(guest, chk,
                             "dracinit ctl start dracdod.service", 0,
                             "ctl start dracdod.service RC=0")
    if ok:
        chk.record("ctl start replies started (pid N)",
                   expect_fresh(guest, r"started \(pid [0-9]+\)",
                                mark, timeout=30))
    time.sleep(1)
    run_rc(guest, chk, "ps | grep -q '/sbin/[d]racdod'",
           "dracdod back after ctl start")

    # --- Core state: the TUI binaries are NOT in the image ------------
    for b in ("dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"):
        run_rc_fail(guest, chk, f"test -e /usr/bin/{b}",
                    f"Core state: /usr/bin/{b} absent before group install")

    # --- group install drac-tui (real packages, signed repo) ----------
    ok, mark = run_rc(guest, chk,
                      f"dracpkg update --repo {REPO_TUI}",
                      "dracpkg update (TUI repo) RC=0")
    if ok:
        # update prints "updated <channel>/<arch>: N packages, index
        # M bytes, signature valid (cache ...)" — RC=0 alone is not
        # enough: a cached stale index could also exit 0.
        chk.record("update fetched the signed TUI index",
                   expect_fresh(guest, r"signature valid", mark,
                                timeout=10))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg group list",
                      "dracpkg group list RC=0")
    if ok:
        chk.record("group list shows real drac-tui (4 members)",
                   "drac-tui: dracedit, dracfm-tui, dracmon-tui, dracsettings-tui"
                   in guest.buf[mark:].decode(errors="replace"))
    ok, mark = run_rc(guest, chk,
                      f"dracpkg group install drac-tui --repo {REPO_TUI}",
                      "group install drac-tui RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        for b in ("dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"):
            chk.record(f"group install installed {b} 0.1.0",
                       f"installed {b} 0.1.0" in out)
    for b in ("dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"):
        run_rc(guest, chk, f"test -x /usr/bin/{b}",
               f"/usr/bin/{b} present after group install")
    run_rc(guest, chk, "dracpkg verify-installed",
           "verify-installed clean after group install")

    # --- budgets: idle memory with the TUI set installed ---------------
    mark = send_marked(guest, "grep -E 'MemTotal|MemAvailable' /proc/meminfo\n")
    ok = expect_fresh(guest, r"MemAvailable:", mark, timeout=30)
    chk.record("meminfo readable for the idle budget", ok)
    idle_kb = None
    if ok:
        m = re.search(rb"MemTotal:\s+(\d+) kB.*MemAvailable:\s+(\d+) kB",
                      guest.buf[mark:], re.S)
        if m:
            idle_kb = int(m.group(1)) - int(m.group(2))
            print(f"P8-BUDGET idle memory used: {idle_kb} KiB "
                  f"(MemTotal {m.group(1).decode()} KiB, "
                  f"MemAvailable {m.group(2).decode()} KiB)",
                  flush=True)
            chk.record(f"idle memory used {idle_kb} KiB <= 110 MiB",
                       idle_kb <= IDLE_RAM_BUDGET_KB)
        else:
            chk.record("idle memory parsed from meminfo", False)

    # --- the eight TUI entry points, in the guest -----------------------
    # Fixtures for the file manager / editor.
    run_rc(guest, chk, "printf 'hello dracos\\nsecond line\\n' > /tmp/note.txt",
           "fixture /tmp/note.txt written")
    run_rc(guest, chk, "printf 'fm probe\\n' > /tmp/fm-probe.txt",
           "fixture /tmp/fm-probe.txt written")

    run_tui(guest, chk, "dracfm-tui /tmp",
            ["dracfm", "fm-probe.txt"],
            [("\x1b[B", 0.5)],
            "FM-QUIT-OK", "dracfm-tui")

    run_tui(guest, chk, "dracedit /tmp/note.txt",
            ["dracedit", "hello dracos"],
            [("\x1b[B", 0.5)],
            "EDIT-QUIT-OK", "dracedit", quit_key="\x11")  # Ctrl-Q quits

    # dracmon-tui: also read its own RSS from the process table while
    # it runs — a genuine in-guest per-app measurement.
    mark = send_marked(guest, "dracmon-tui\n")
    time.sleep(1.0)
    guest._drain()
    mon_entered = b"\x1b[?1049h" in guest.buf[mark:]
    chk.record("dracmon-tui: entered alternate screen", mon_entered)
    mon_ok = wait_screen(guest, mark, "dracmon-tui", timeout=30) and mon_entered
    chk.record("dracmon-tui: screen shows dracmon-tui", mon_ok)
    mon_ok = wait_screen(guest, mark, "PID", timeout=30) and mon_ok
    chk.record("dracmon-tui: screen shows process table", mon_ok)
    rss_kb = None
    if mon_ok:
        time.sleep(1.5)  # let one 1 s refresh land
        guest._drain()
        scr = screen_since(guest, mark)
        for row in scr.text().splitlines():
            # The selected row carries the `>` cursor in column 0
            # (gate run 2: the dracmon-tui row is selected, so the
            # old `^\s*(\d+)` never matched and the RSS read failed
            # although the table was on screen).
            mm = re.match(
                r"\s*>?\s*(\d+)\s+\S+\s+[\d.]+\s+[\d.]+\s+"
                r"(\d+(?:\.\d+)?)([KM])\s+(\S.*)$", row)
            if mm and "dracmon-tui" in mm.group(4):
                val = float(mm.group(2))
                rss_kb = int(val * 1024) if mm.group(3) == "M" else int(val)
                print(f"P8-BUDGET dracmon-tui RSS: {rss_kb} KiB "
                      f"(row: {row.strip()!r})", flush=True)
                chk.record(f"dracmon-tui RSS {rss_kb} KiB <= 110 MiB",
                           rss_kb <= IDLE_RAM_BUDGET_KB)
                break
        if rss_kb is None:
            chk.record("dracmon-tui RSS parsed from its process table",
                       False)
    if mon_ok:
        guest.send("q")
        time.sleep(0.5)
    elif mon_entered:
        # Started but the table never showed: try to quit so the
        # next step can proceed instead of cascading.
        guest.send("q")
        time.sleep(0.5)
    # else: never started — send no keys at the shell prompt.
    got = expect_fresh(guest, r"MON-QUIT-OK(?:\s|$)", mark, timeout=30)
    chk.record("dracmon-tui: quit marker MON-QUIT-OK", got)
    mark2 = send_marked(guest, "echo dracmon-tui-BACK-OK\n")
    chk.record("dracmon-tui: shell accepts input after quit",
               expect_fresh(guest, r"\r\ndracmon-tui-BACK-OK\r\n",
                            mark2, timeout=30))

    run_tui(guest, chk, "dracsettings-tui",
            ["dracsettings-tui", "Hostname:"],
            [("3", 0.5)],  # Services view
            "SET-QUIT-OK", "dracsettings-tui",
            post_waits=["dracdod.service"])

    run_tui(guest, chk, f"dracpkg tui --repo {REPO_TUI}",
            ["dracpkg tui"],
            [("2", 0.5)],  # Available view
            "PKG-QUIT-OK", "dracpkg tui",
            post_waits=["dracfm-tui 0.1.0"])

    run_tui(guest, chk, "dracnet tui",
            ["dracnet tui", "lo"],
            [("2", 0.5)],  # Profiles view
            "NET-QUIT-OK", "dracnet tui")

    run_tui(guest, chk, "dracdisk tui",
            ["dracdisk tui"],
            [("2", 0.5)],  # Mounts view
            "DISK-QUIT-OK", "dracdisk tui")

    run_tui(guest, chk, "draclog view",
            ["draclog view"],
            [],
            "LOGVIEW-QUIT-OK", "draclog view")

    # --- group remove returns the guest to Core ------------------------
    ok, mark = run_rc(guest, chk,
                      "dracpkg group remove drac-tui",
                      "group remove drac-tui RC=0")
    if ok:
        chk.record("group remove removed 4 packages",
                   "group drac-tui removed (4 package(s))"
                   in guest.buf[mark:].decode(errors="replace"))
    for b in ("dracfm-tui", "dracedit", "dracmon-tui", "dracsettings-tui"):
        run_rc_fail(guest, chk, f"test -e /usr/bin/{b}",
                    f"/usr/bin/{b} gone after group remove")
    ok, mark = run_rc(guest, chk, "dracpkg list", "dracpkg list RC=0")
    if ok:
        chk.record("list empty after group remove",
                   "dracfm-tui" not in guest.buf[mark:].decode(errors="replace")
                   and "dracedit" not in guest.buf[mark:].decode(errors="replace"))
    run_rc(guest, chk, "dracpkg verify-installed",
           "verify-installed clean after group remove")

    poweroff_via_sigterm(guest, chk)


def scenario_powercut(guest, chk):
    """Boot1: useradd loop against a drive-backed account DB, killed
    mid-loop. Boot2 (same drive): the DB is a consistent prefix."""
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "mkdir -p /mnt/persist && mount -t ext4 /dev/vda /mnt/persist",
           "mount ext4 test drive at /mnt/persist")
    run_rc(guest, chk, "mkdir -p /mnt/persist/etc && cp /etc/passwd /etc/shadow /etc/group /mnt/persist/etc/",
           "copy account DB to the drive")
    send_marked(guest, "export DRAC_ACCOUNT_ROOT=/mnt/persist\n")
    send_marked(guest, "for i in $(seq 1 200); do drac-coreutils useradd u$i 2>/dev/null; done &\n")
    time.sleep(2)
    print("POWERCUT: killing QEMU mid-useradd-loop", flush=True)
    guest.stop()
    chk.record("boot1 killed mid-loop (QEMU stopped, no guest poweroff)",
               guest.proc.poll() is not None)


def scenario_powercut_boot2(guest, chk):
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "mkdir -p /mnt/persist && mount -t ext4 /dev/vda /mnt/persist",
           "mount ext4 test drive at /mnt/persist (boot2)")
    run_rc(guest, chk,
           "awk -F: 'NF!=7 {bad++} END {print \"BAD=\" bad+0}' /mnt/persist/etc/passwd | grep -q 'BAD=0'",
           "every passwd line has 7 fields after the cut")
    mark = send_marked(guest, "N=$(grep -c '^u[0-9]*:' /mnt/persist/etc/passwd); echo N=$N; test \"$N\" -gt 0 -a \"$N\" -lt 200; echo RC=$?\n")
    chk.record("cut landed mid-loop (0 < users < 200)",
               expect_fresh(guest, r"RC=0\r\n", mark, timeout=30))
    run_rc(guest, chk,
           "DRAC_ACCOUNT_ROOT=/mnt/persist drac-coreutils passwd -S drac | grep -q '^drac P '",
           "passwd -S drac still works after the cut (P)")
    run_rc(guest, chk,
           "DRAC_ACCOUNT_ROOT=/mnt/persist drac-coreutils useradd u999",
           "fresh useradd still works after the cut")
    run_rc(guest, chk,
           "DRAC_ACCOUNT_ROOT=/mnt/persist drac-coreutils passwd -S u999 | grep -q '^u999 L '",
           "new user present and locked after the cut")
    poweroff_via_sigterm(guest, chk)


def scenario_bad_passwd(guest, chk):
    chk.record("getty prompt", guest.expect(r"dracos login: ", timeout=120))
    guest.send("drac\n")
    chk.record("draclogin reports account-database error",
               guest.expect(r"account database error", timeout=30))
    chk.record("getty re-prompts (PID 1 alive)",
               guest.expect(r"dracos login: ", timeout=30))


SCENARIOS = {
    "main": scenario_main,
    "powercut": scenario_powercut,
    "powercut-boot2": scenario_powercut_boot2,
    "bad-passwd": scenario_bad_passwd,
}


def run_one(scenario, initrd, logdir, drive=None):
    os.makedirs(logdir, exist_ok=True)
    log_path = os.path.join(logdir, f"{scenario}.serial.log")
    chk = Check()
    if drive is not None:
        guest = SingleGuest(initrd, log_path, drive)
    else:
        guest = Guest(initrd, log_path)
    try:
        if not guest.start():
            print(f"FAIL — QEMU did not start for {scenario}", flush=True)
            return False
        SCENARIOS[scenario](guest, chk)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {scenario}", flush=True)
    return ok


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="all",
                    choices=["all", "main", "powercut", "bad-passwd"])
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase8/logs"))
    args = ap.parse_args()

    for p in (KERNEL, args.initrd):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    size = os.path.getsize(args.initrd)
    print(f"initramfs size: {size} bytes "
          f"({size / (1024 * 1024):.1f} MiB, budget 1100 MiB)", flush=True)
    if size > IMAGE_BUDGET_BYTES:
        print("P8-BUDGET FAIL: initramfs exceeds the 1.1 GB budget",
              flush=True)
    else:
        print("P8-BUDGET OK: initramfs within the 1.1 GB budget",
              flush=True)
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    print(f"=== test-p8-boot started {stamp} UTC ===", flush=True)
    print(f"initrd: {args.initrd}", flush=True)

    ok = True
    if size > IMAGE_BUDGET_BYTES:
        ok = False
    if args.scenario in ("all", "main"):
        ok &= run_one("main", args.initrd,
                      os.path.join(args.logdir, stamp))
    if args.scenario in ("all", "powercut"):
        # Fresh blank drive: no stale filesystem may survive, or
        # boot2 would find the previous scenario's ext4 superblock
        # (Phase 6 M7 gate lesson).
        make_drive(DRIVE, 64, zero=True)
        r = subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "dracos-p8-test", DRIVE],
                           capture_output=True, text=True)
        if r.returncode != 0:
            print(f"mkfs.ext4 failed: {r.stdout} {r.stderr}", flush=True)
            return 1
        print(f"test drive: {DRIVE} (64 MiB, ext4)", flush=True)
        ok &= run_one("powercut", args.initrd,
                      os.path.join(args.logdir, stamp), drive=DRIVE)
        ok &= run_one("powercut-boot2", args.initrd,
                      os.path.join(args.logdir, stamp), drive=DRIVE)
    if args.scenario in ("all", "bad-passwd"):
        if not os.path.isfile(INITRD_BADPASSWD):
            print(f"missing: {INITRD_BADPASSWD}", file=sys.stderr)
            return 2
        ok &= run_one("bad-passwd", INITRD_BADPASSWD,
                      os.path.join(args.logdir, stamp))
    print(f"P8-BOOT-EXIT={0 if ok else 1}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
