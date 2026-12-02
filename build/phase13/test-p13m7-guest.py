#!/usr/bin/env python3
"""dracOS Phase 13 M7 (gate item 6) — QEMU guest run of the
sysroot-built GUI stack.

Boots the p13m7 test initramfs (p8 rootfs + stripped SYSROOT-built
dracwm / dracwm-test-client / dracdesk / dracfm-gui / dracterm /
dracstore-gui / dracsettings-gui / dracnotifyd + the 18 Phase 13 GUI
apps + the GUI .so closure + DejaVu + xkb data + the host zoneinfo
tree with /etc/localtime -> Asia/Karachi, see
package-guest-m7.sh) in QEMU with a plain serial console (no
virtio-gpu — dracwm runs headless Pixman in the guest), logs in as
root, and proves the sysroot-built stack runs on the real dracOS
userland:

  1. `dracwm --session-test` — compositor + 3 test-client windows
     (2 tiled + 1 float), synthetic input, composited frame
     validated, exit 0 + SESSION-TEST-OK.
  2. `dracwm --desk-test` — compositor + `dracdesk --live` shell
     (panel + launcher, query "mark", notification centre + quick
     settings rounds, Enter launches the Marker app — proven by
     the marker file, not by the shell's word alone).
  3. The 18 Phase 13 GUI --selftest smokes under the guest loader
     (calc/edit/image/archive/task/log/disk/update/backup/keychain/
     net/cal/contacts/clip/font/shot/media/pdf).
  4. Live session tests, one per milestone: --calc-test,
     --image-test, --task-test, --update-test, --cal-test
     (SESSION-TEST-OK each; frames extracted for all five).
  5. btrfs backup proof: the packager's 128 MB btrfs image is
     attached as a virtio-blk drive (/dev/vda — virtio-blk + BTRFS_FS
     are =y in this kernel, proven by Phase 4), mounted at the
     backup test dir, two snapshots created with the guest's own
     dracdisk, then `dracwm --backup-test` with
     DRACWM_BACKUP_TEST_KEEP_DIR=1 must reach SESSION-TEST-OK with
     a BACKUP-STATE of snapshots=2 selected=1 (the live list render
     on real snapshots, not the load-failure path).
  6. tzdata proof: /usr/share/zoneinfo/Asia/Karachi present,
     /etc/localtime -> Asia/Karachi, and the guest `date -Iseconds`
     reads +05:00 with the local hour at UTC+5 (Asia/Karachi has no
     DST), against a UTC control reading +00:00.
  7. The composited frames are extracted over serial as base64 for
     local pixel + visual inspection (saved to build/phase13/).

Checks:
  boot banner / multi-user target / getty prompt
  root login (fixture password dracos)
  sysroot-built GUI binaries + closure libs exist in the guest
  zoneinfo + /etc/localtime present; guest clock reads UTC+5
  session-test SESSION-TEST-OK (RC=0)
  session frame extracted (frame-m7-guest-session.png)
  desk-test SESSION-TEST-OK (RC=0) + marker file exists
  desk frame extracted (frame-m7-guest-desk.png)
  18 GUI selftests print their -SELFTEST-OK markers (RC=0)
  5 live session tests SESSION-TEST-OK (RC=0) + frames extracted
  btrfs volume on /dev/vda, mounted, 2 snapshots listed by dracdisk
  backup-test SESSION-TEST-OK with snapshots=2 selected=1 + frame
  clean poweroff, QEMU exit 0

Guest driver pattern (Guest class, login_as, run_rc, poweroff)
copied from the proven build/phase12/test-p12m6-guest.py; the only
QEMU change is the initramfs + the attached btrfs drive.

Usage: test-p13m7-guest.py [--initrd PATH] [--btrfs PATH] [--logdir DIR]
Exit 0 iff every check passes.
"""
import argparse
import base64
import os
import re
import socket
import subprocess
import sys
import time

QEMU = "qemu-system-x86_64"
KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p13m7-6.18.65-dracos.cpio.gz")
BTRFS_IMG = os.path.expanduser(
    "~/dracos/images/x86_64/btrfs-p13m7.img")
SOCK = "/tmp/dracos-p13m7-serial.sock"
FRAME_DIR = os.path.expanduser("~/dracos/build/phase13")
FRAME_SESSION = os.path.join(FRAME_DIR, "frame-m7-guest-session.png")
FRAME_DESK = os.path.join(FRAME_DIR, "frame-m7-guest-desk.png")
FRAME_CALC = os.path.join(FRAME_DIR, "frame-m7-guest-calc.png")
FRAME_IMAGE = os.path.join(FRAME_DIR, "frame-m7-guest-image.png")
FRAME_TASK = os.path.join(FRAME_DIR, "frame-m7-guest-task.png")
FRAME_UPDATE = os.path.join(FRAME_DIR, "frame-m7-guest-update.png")
FRAME_CAL = os.path.join(FRAME_DIR, "frame-m7-guest-cal.png")
FRAME_BACKUP = os.path.join(FRAME_DIR, "frame-m7-guest-backup.png")

GUEST_WORK = "/tmp/guest-m7"

# (binary, -SELFTEST-OK marker) for the 18 Phase 13 GUI apps.
SELFTESTS = [
    ("draccalc-gui", "CALC-SELFTEST-OK"),
    ("dracedit-gui", "EDIT-SELFTEST-OK"),
    ("dracimage-gui", "IMAGE-SELFTEST-OK"),
    ("dracarchive-gui", "ARCHIVE-SELFTEST-OK"),
    ("dractask-gui", "TASK-SELFTEST-OK"),
    ("draclog-gui", "LOG-SELFTEST-OK"),
    ("dracdisk-gui", "DISK-SELFTEST-OK"),
    ("dracupdate-gui", "UPDATE-SELFTEST-OK"),
    ("dracbackup-gui", "BACKUP-SELFTEST-OK"),
    ("drackey-gui", "KEYCHAIN-SELFTEST-OK"),
    ("dracnet-gui", "NET-SELFTEST-OK"),
    ("draccal-gui", "CAL-SELFTEST-OK"),
    ("draccontacts-gui", "CONTACTS-SELFTEST-OK"),
    ("dracclip-gui", "CLIP-SELFTEST-OK"),
    ("dracfont-gui", "FONT-SELFTEST-OK"),
    ("dracshot-gui", "SHOT-SELFTEST-OK"),
    ("dracmedia-gui", "MEDIA-SELFTEST-OK"),
    ("dracpdf-gui", "PDF-SELFTEST-OK"),
]

# (dracwm test mode, local frame path, guest frame name) — one live
# session test per milestone.
LIVE_TESTS = [
    ("calc", FRAME_CALC, "frame-m2a-calc-live.png"),
    ("image", FRAME_IMAGE, "frame-m3a-image-live.png"),
    ("task", FRAME_TASK, "frame-m4a-task-live.png"),
    ("update", FRAME_UPDATE, "frame-m5a-update-live.png"),
    ("cal", FRAME_CAL, "frame-m6a-cal-live.png"),
]

# The 26 sysroot-built GUI binaries the guest must carry (the m6 six
# + dracsettings-gui + dracnotifyd + the 18 Phase 13 apps).
GUEST_BINS = [
    "dracwm", "dracwm-test-client", "dracdesk", "dracfm-gui",
    "dracterm", "dracstore-gui", "dracsettings-gui", "dracnotifyd",
    "draccalc-gui", "dracedit-gui", "dracimage-gui", "dracarchive-gui",
    "dractask-gui", "draclog-gui", "dracdisk-gui", "dracupdate-gui",
    "dracbackup-gui", "drackey-gui", "dracnet-gui", "draccal-gui",
    "draccontacts-gui", "dracclip-gui", "dracfont-gui", "dracshot-gui",
    "dracmedia-gui", "dracpdf-gui",
]


class Check:
    def __init__(self):
        self.n_pass = 0
        self.n_fail = 0
        self.failures = []

    def record(self, name, ok, detail=""):
        if ok:
            self.n_pass += 1
            print(f"PASS {name}", flush=True)
        else:
            self.n_fail += 1
            self.failures.append(name)
            print(f"FAIL {name} {detail}", flush=True)

    def summary(self):
        print(f"SUMMARY {self.n_pass}/{self.n_pass + self.n_fail}", flush=True)
        return self.n_fail == 0


class Guest:
    """One QEMU run with the serial console on a unix socket."""

    def __init__(self, initrd, log_path, btrfs_img):
        self.initrd = initrd
        self.log_path = log_path
        self.btrfs_img = btrfs_img
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = open(log_path, "wb")

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            # KVM is REQUIRED, not an optimisation: without it QEMU
            # falls back to TCG and the guest CPU runs ~10-20x slower
            # than the host. -enable-kvm fails loudly when /dev/kvm is
            # unavailable instead of silently emulating.
            QEMU, "-enable-kvm", "-cpu", "host", "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
            # The btrfs test volume (package-guest-m7.sh step 7c):
            # virtio-blk, so it appears as /dev/vda in the guest
            # (virtio-blk + BTRFS_FS are =y in this kernel, proven
            # by the Phase 4 virtio-blk drive tests).
            "-drive", f"file={self.btrfs_img},format=raw,if=virtio",
        ]
        print("QEMU: " + " ".join(cmd), flush=True)
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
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
        end = time.time() + timeout
        while time.time() < end:
            try:
                data = self.sock.recv(65536)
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
            data = self.sock.recv(65536)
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


def login_as(guest, chk, user, password="dracos", shell_marker="SHELL_OK"):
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
    if not guest.expect("\r\n" + shell_marker + "\r\n", timeout=30):
        chk.record(f"shell for {user}", False, "no shell marker")
        return False
    chk.record(f"shell for {user}", True)
    return True


def run_rc(guest, chk, cmd, name, expect_pat=None, timeout=120):
    """Send one command, wait for its output marker, record RC=0 via
    the shell's own `$?` (the M4 driver rule: never trust the
    command's output alone — the exit code is the proof). The RC
    wait is scoped to the slice after `start`: a bare
    expect("RC=0") matches the PREVIOUS command's RC line (the M3
    stale-match bug)."""
    start = len(guest.buf)
    guest.send(cmd + "; echo RC=$?\n")
    rc = None
    end = time.time() + timeout
    while time.time() < end:
        m = re.search(rb"\r\nRC=(\d+)\r\n", guest.buf[start:])
        if m:
            rc = int(m.group(1))
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if rc != 0:
        chk.record(name, False, f"command exited RC={rc}")
        return False
    chk.record(name, True)
    if expect_pat is not None:
        out = guest.buf[start:]
        chk.record(f"{name} (output shows {expect_pat})",
                   re.search(expect_pat.encode(), out) is not None)
    return True


def extract_frame(guest, chk, guest_png, local_png, name):
    """Extract one PNG over serial as base64 (the M3 base64 pattern:
    filter to pure base64 lines — dracsh echoes typed commands
    char-by-char with \\x1b[K re-renders, and those echo letters ARE
    The base64 block is scoped to the slice after this call's BEGIN
    send: the serial buffer keeps every earlier extraction, and an
    unscoped search would return the FIRST block again (the M5 driver
    extracted once, so it never hit this)."""
    start = len(guest.buf)
    guest.send("echo PNG-B64-BEGIN\n")
    guest.send(f"base64 {guest_png}\n")
    guest.send("echo PNG-B64-END\n")
    # Wait for the NEW end marker: a plain expect() would match the
    # previous extraction's END already sitting in the buffer.
    end_deadline = time.time() + 120
    while time.time() < end_deadline:
        if b"PNG-B64-END" in guest.buf[start:]:
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if b"PNG-B64-END" not in guest.buf[start:]:
        chk.record(name, False, "PNG-B64-END never arrived")
        return
    m = re.search(rb"PNG-B64-BEGIN\r\n(.*?)PNG-B64-END",
                  guest.buf[start:], re.S)
    if not m:
        chk.record(name, False, "no base64 block in serial buffer")
        return
    lines = [ln for ln in m.group(1).split(b"\r\n")
             if re.fullmatch(rb"[A-Za-z0-9+/=]+", ln)]
    b64 = b"".join(lines)
    try:
        png = base64.b64decode(b64, validate=True)
        with open(local_png, "wb") as f:
            f.write(png)
        print(f"FRAME-PNG {local_png} {len(png)} B", flush=True)
        if len(png) == 0:
            chk.record(name, False,
                       "frame file was 0 B in guest (test never "
                       "rendered a frame)")
        else:
            chk.record(name, True)
    except Exception as e:  # noqa: BLE001 - report, don't crash
        chk.record(name, False,
                   f"decode failed: {e} "
                   f"({len(lines)} b64 lines, {len(b64)} chars)")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--btrfs", default=BTRFS_IMG)
    ap.add_argument("--logdir", default=os.path.expanduser(
        "~/dracos/build/phase13/p13m7-guest"))
    args = ap.parse_args()
    os.makedirs(args.logdir, exist_ok=True)
    log_path = os.path.join(args.logdir, "p13m7-guest.serial")
    for p in (KERNEL, args.initrd, args.btrfs):
        if not os.path.exists(p):
            print(f"FAIL missing file: {p}", flush=True)
            return 1
    print(f"kernel: {KERNEL}", flush=True)
    print(f"initrd: {args.initrd} ({os.path.getsize(args.initrd)} B)",
          flush=True)
    print(f"btrfs: {args.btrfs} ({os.path.getsize(args.btrfs)} B)",
          flush=True)
    # Host UTC clock, for the tzdata check: Asia/Karachi is UTC+5
    # year-round (no DST), so the guest local hour must be
    # (UTC hour + 5) % 24 and the offset must read +05:00.
    host_utc_hour = time.gmtime(time.time()).tm_hour
    print(f"host UTC hour at start: {host_utc_hour} "
          f"(guest local hour must be {(host_utc_hour + 5) % 24})",
          flush=True)

    chk = Check()
    guest = Guest(args.initrd, log_path, args.btrfs)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start", flush=True)
            return 1
        chk.record("QEMU started (serial socket up)", True)

        for pat, name in [
            (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
            (r"boot target=multi-user\.target", "boot target multi-user"),
            (r"dracOS 0\.\d+\.\d+", "issue banner on console"),
        ]:
            chk.record(name, guest.expect(pat, timeout=120))

        if not login_as(guest, chk, "root", password="dracos",
                        shell_marker="ROOT_OK"):
            return 1

        # Shell-proof existence check (run_rc, not expect on the
        # echo): the 26-binary `ls -l` echo is a 174 KB single line
        # and the M7 guest run 1 expect-based probe reported FAIL
        # even though the serial log proves all 26 rows printed.
        # Run 2 replaced it with one 730-char `test -x` chain —
        # and THAT timed out (RC=None) even though the serial log
        # proves RC=0 arrived: dracsh redraws the whole line per
        # keystroke, so the chain is a 350 KB echo storm. Four
        # short chains (~150 chars each) prove the same 26
        # binaries by exact name without the storm (4 checks,
        # guest total 87 -> 90).
        for i in range(0, len(GUEST_BINS), 7):
            part = GUEST_BINS[i:i + 7]
            run_rc(guest, chk,
                   " && ".join(f"test -x /usr/bin/{b}" for b in part),
                   "sysroot-built GUI binaries exist in guest "
                   f"({i // 7 + 1}/{(len(GUEST_BINS) + 6) // 7})",
                   timeout=60)
        # The staged .so closure lives in /lib64 (the M3 driver
        # exports the same path before running a staged binary).
        guest.send("export LD_LIBRARY_PATH=/lib64\n")
        # The Wayland socket lives in XDG_RUNTIME_DIR: Smithay's
        # ListeningSocketSource fails with RuntimeDirNotSet without
        # it (guest run 2). The guest login shell sets no runtime
        # dir — on the VPS host it comes from the systemd user
        # session (/run/user/1001) — so the driver provides one.
        # 0700: the runtime dir must be private to its owner.
        guest.send("mkdir -p /tmp/xdg-runtime && chmod 0700 "
                   "/tmp/xdg-runtime && "
                   "export XDG_RUNTIME_DIR=/tmp/xdg-runtime\n")
        guest.send("echo XDG=$XDG_RUNTIME_DIR\n")
        chk.record("XDG_RUNTIME_DIR set for the compositor",
                   guest.expect(r"XDG=/tmp/xdg-runtime", timeout=30))
        guest.send(f"mkdir -p {GUEST_WORK} && cd {GUEST_WORK} && pwd\n")
        chk.record("guest work dir ready",
                   guest.expect(GUEST_WORK.replace("/", r"\/"), timeout=30))

        # 6. tzdata (static part): zoneinfo + /etc/localtime.
        guest.send("ls -l /usr/share/zoneinfo/Asia/Karachi\n")
        chk.record("zoneinfo Asia/Karachi present in guest",
                   guest.expect(r"Asia/Karachi", timeout=30))
        guest.send("readlink /etc/localtime; echo RC=$?\n")
        chk.record("/etc/localtime -> Asia/Karachi",
                   guest.expect(r"/usr/share/zoneinfo/Asia/Karachi",
                                timeout=30))
        # 6. tzdata (clock part): guest local time must read +05:00
        # with the hour at UTC+5; the -u control must read +00:00.
        # drac-coreutils `date -Iseconds` prints the numeric offset
        # from local_gmtoff, which honours /etc/localtime via libc.
        start = len(guest.buf)
        guest.send("date -Iseconds; date -u -Iseconds\n")
        chk.record("guest local date reads +05:00 (Asia/Karachi)",
                   guest.expect(r"T\d{2}:\d{2}:\d{2}\+05:00", timeout=30))
        m = re.search(
            rb"(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})\+05:00",
            guest.buf[start:])
        if m:
            gh = int(m.group(4))
            exp = (host_utc_hour + 5) % 24
            # The minute may have rolled over between the host read
            # and the guest read; accept the expected hour or the
            # next one.
            chk.record("guest local hour is UTC+5 (or +1 min rollover)",
                       gh == exp or gh == (exp + 1) % 24,
                       f"guest hour={gh} expected={exp}")
        else:
            chk.record("guest local hour is UTC+5 (or +1 min rollover)",
                       False, "no +05:00 timestamp in buffer")
        chk.record("guest UTC date reads +00:00 (control)",
                   guest.expect(r"T\d{2}:\d{2}:\d{2}\+00:00", timeout=30))

        # 1. Compositor + test-client windows (headless Pixman).
        # Deadline inside the test is 90 s; the guest run gets 240 s.
        run_rc(guest, chk,
               "/usr/bin/dracwm --session-test",
               "dracwm --session-test RC=0",
               expect_pat=r"SESSION-TEST-OK", timeout=240)
        extract_frame(guest, chk,
                      f"{GUEST_WORK}/frame-m2-composited.png",
                      FRAME_SESSION, "session frame extracted from guest")

        # 2. Compositor + dracdesk --live shell (marker launch proof).
        # Deadline inside the test is 150 s; the guest run gets 300 s.
        run_rc(guest, chk,
               "/usr/bin/dracwm --desk-test",
               "dracwm --desk-test RC=0",
               expect_pat=r"SESSION-TEST-OK", timeout=300)
        run_rc(guest, chk,
               "ls /tmp/dracdesk-desk-test/marker-ran",
               "desk marker file exists (Marker app really launched)")
        extract_frame(guest, chk,
                      f"{GUEST_WORK}/frame-m1-desk-live.png",
                      FRAME_DESK, "desk frame extracted from guest")

        # 3. The 18 Phase 13 GUI selftests under the guest loader.
        for bin_name, marker in SELFTESTS:
            extra = ""
            if bin_name == "dracedit-gui":
                extra = " --fixture-dir /tmp/guest-m7/edit-fixture"
            run_rc(guest, chk,
                   f"/usr/bin/{bin_name} --selftest "
                   f"--out-dir /tmp/guest-m7/{bin_name}{extra}",
                   f"{bin_name} --selftest RC=0 in guest",
                   expect_pat=marker, timeout=120)

        # 4. Live session tests, one per milestone (M2 calc, M3
        #    image, M4 task, M5 update, M6 cal). Deadline inside
        #    each test is 120-150 s; the guest run gets 300 s each.
        for mode, frame_local, frame_name in LIVE_TESTS:
            run_rc(guest, chk,
                   f"/usr/bin/dracwm --{mode}-test",
                   f"dracwm --{mode}-test RC=0",
                   expect_pat=r"SESSION-TEST-OK", timeout=300)
            extract_frame(guest, chk,
                          f"{GUEST_WORK}/{frame_name}",
                          frame_local, f"{mode} frame extracted from guest")

        # 5. btrfs backup proof. The volume is /dev/vda (virtio-blk).
        run_rc(guest, chk,
               "/sbin/blkid /dev/vda",
               "btrfs volume present as /dev/vda",
               expect_pat=r'TYPE="btrfs"', timeout=60)
        # The backup test mode wipes its dir unless KEEP_DIR=1 (the
        # M7 session.rs change): export it before the mount so the
        # snapshots survive into the test.
        guest.send("export DRACWM_BACKUP_TEST_KEEP_DIR=1\n")
        run_rc(guest, chk,
               "mkdir -p /tmp/dracbackup-gui-backup-test && "
               "mount -t btrfs /dev/vda /tmp/dracbackup-gui-backup-test "
               "&& echo MOUNTED",
               "btrfs volume mounted at the backup test dir",
               expect_pat=r"MOUNTED", timeout=60)
        run_rc(guest, chk,
               "/usr/bin/dracdisk snapshot create "
               "/tmp/dracbackup-gui-backup-test "
               "/tmp/dracbackup-gui-backup-test/@2026-12-02a",
               "snapshot @2026-12-02a created (root snapshot)",
               expect_pat=r"snapshot .* created", timeout=60)
        run_rc(guest, chk,
               "/usr/bin/dracdisk snapshot create "
               "/tmp/dracbackup-gui-backup-test "
               "/tmp/dracbackup-gui-backup-test/@2026-12-02b",
               "snapshot @2026-12-02b created (root snapshot)",
               expect_pat=r"snapshot .* created", timeout=60)
        run_rc(guest, chk,
               "/usr/bin/dracdisk snapshot list "
               "/tmp/dracbackup-gui-backup-test",
               "dracdisk lists both snapshots on the btrfs volume",
               expect_pat=r"@2026-12-02b.*\(snapshot of", timeout=60)
        run_rc(guest, chk,
               "/usr/bin/dracwm --backup-test",
               "dracwm --backup-test RC=0 (keep-dir, real snapshots)",
               expect_pat=r"BACKUP-STATE snapshots=2 selected=1",
               timeout=300)
        extract_frame(guest, chk,
                      f"{GUEST_WORK}/frame-m5b-backup-live.png",
                      FRAME_BACKUP, "backup frame extracted from guest")

        guest.send("kill -TERM 1\n")
        ok_log = guest.expect(r"stopping dracdev\.service \(SIGTERM\)",
                              timeout=30)
        chk.record("PID 1 SIGTERM acted on (dracdev stopped)", ok_log)
        rc = guest.wait_exit(timeout=45)
        chk.record("clean poweroff (QEMU exit 0)", rc == 0,
                   f"qemu exit={rc}")
    finally:
        guest.stop()
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
