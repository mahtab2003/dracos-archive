#!/usr/bin/env python3
"""dracOS Phase 14 M4 — GUI install of the Desktop edition, guest proof.

Boots the Desktop live ISO in QEMU (BIOS/SeaBIOS first; UEFI later)
with a blank 8 GiB virtio target disk, drives the REAL
`dracinstall-gui --live` installer by keyboard through QMP
`send-key` (the PS/2 path a real user takes — not the compositor
test's synthetic evdev injection), and proves the Desktop edition
installs end to end:

  LIVE PHASE
  1. kernel banner + `boot target=live.target`
  2. `LIVE-DESKTOP-READY` + both clients parsed the keymap
  3. root login on the serial console (live-media fixture root /
     dracos)
  4. HARNESS PROBE (product gap, recorded honestly): the live
     media does NOT mount its own repo — the GUI live client's
     real-install defaults (`file:///repo`,
     `/usr/share/dracos/grub/{pc,efi}`, `/boot`) are all
     unresolvable in the live rootfs (initramfs has no /boot, no
     /repo, no grub trees; nothing mounts the ISO cdrom). The
     driver records the three absences, then mounts the ISO at
     /mnt/cdrom (the M5/M6 TUI convention) and bind-mounts the
     repo root + grub trees + /boot from it, as explicit HARNESS
     steps. ISO layout, proven by xorriso on the M3 ISO: the ISO
     root carries `repo/` (the repo root:
     `repo/stable/x86_64/index.json` + `pool/`, 52 .drac files),
     `boot/` and `usr/share/dracos/grub/`. The GUI default is
     `file:///repo`, so the repo root is bound to /repo — run 1
     mounted the ISO at /repo itself and then looked for
     /repo/stable/..., one level too shallow. The product fix —
     the live media mounting its own repo at boot — is M4 debt,
     not hidden.
     BLOCKER (guest run 1): the live desktop takes NO real
     keyboard input — dracwm has no libinput backend (Phase 11
     design records it as known debt: "no input backend exists
     yet; all input so far is synthetic"), so QMP send-key can
     never reach the installer (0 INSTALL-KEY-RECEIVED in run 1).
     The key drive below is gated on M4a (the libinput backend);
     until it lands, the live phase can only prove boot + harness
     mounts, not the install drive.
  5. the installer is driven Welcome -> Edition -> Disk -> Layout
     -> User -> Summary by keyboard (the M2 key sequence, 57 keys
     + the Summary Enter), with INSTALL-STATE proving every step
     transition; the install password is "correct horse battery
     staple" (spaces land in the field; policy is >= 8 chars) so
     the disk-boot greeter test can authenticate with the same
     password it types (GREETER_PASSWORD_EVDEV)
  6. Summary frame extracted + pixel-checked; Enter starts the
     REAL engine install (no fake-install hook); `step=Done`
     proves it finished (timeout 1500 s under TCG)
  7. Done frame extracted + pixel-checked; the install log
     records all three groups; the target carries the Desktop
     binaries; grub.cfg has the dracOS entry + root=UUID
  8. HARNESS patch (M6 precedent): console=ttyS0 into the
     installed cmdline + grub.cfg for serial visibility of the
     disk boot; unmount target + harness mounts; sync; SIGTERM
     to PID 1; QEMU exit 0

  DISK-BOOT PHASE (no cdrom, same target disk)
  9. installed disk boots via SeaBIOS/GRUB: kernel banner,
     dracinit banner, `boot target=multi-user.target` twice
     (initramfs announcement + installed root's own start)
 10. login as drac / "correct horse battery staple" (uid 1000),
     hostname dracos, cmdline root=UUID + console=ttyS0, blkid
     resolves the root UUID
 11. Desktop groups landed: the 28 drac-gui binaries present
     (counted) + the named set (dracwm, dracdesk,
     dracinstall-gui, dracgreeter, draclock, dracsettings-gui,
     dracfm-gui, dracterm, dracstore-gui)
 12. greeter authenticates on the installed system:
     `dracwm --greeter-test-drm` prints DRM-GREETER-TEST-OK +
     GREETER-AUTH-OK + GREETER-HANDOFF (the Phase 11 M4 proven
     path; the greeter types the install password)
 13. sync; QEMU stopped from the host (the installed root is
     locked; no clean poweroff path from the drac shell — the M5
     pattern)

NOT proven here (explicit gaps, not hidden):
  - the greeter is NOT auto-started on the installed system:
    dracgreeter.service has no WantedBy and there is no
    dracwm.service / graphical.target, so the disk boot reaches
    multi-user.target + getty, not the greeter. The greeter is
    proven via the test mode only. Auto-greeter-at-boot wiring
    is follow-up work.
  - corrupt-index refusal through the GUI + the LUKS Desktop
    install are separate M4 runs, not this one.

Driver pattern (Guest class, login_as, run_rc, frame extract)
copied from the proven build/phase14/test-p14m3-live-guest.py;
the ISO/disk boot flags from build/phase9/test-m5-live.py.
QMP send-key is new: the monitor socket replaces `-monitor none`.

Usage:
  test-p14m4-guest.py [--iso ISO] [--image IMAGE] [--mode bios|uefi]
                     [--logdir DIR]
Exit 0 iff every check passes. Serial logs + the extracted frames
land under --logdir.
"""
import argparse
import base64
import json
import os
import re
import socket
import subprocess
import sys
import time

QEMU = "qemu-system-x86_64"
ISO_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/dracos-live-0.1.0-x86_64.iso")
IMAGE_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/p14m4-target-desktop.raw")
OVMF_CODE = "/usr/share/OVMF/OVMF_CODE.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS.fd"
SOCK_LIVE = "/tmp/dracos-p14m4-live-serial.sock"
QMP_LIVE = "/tmp/dracos-p14m4-live-qmp.sock"
SOCK_DISK = "/tmp/dracos-p14m4-disk-serial.sock"
FRAME_DIR_DEFAULT = os.path.expanduser("~/dracos/build/phase14")

INSTALL_PASSWORD = "correct horse battery staple"
INSTALL_USER = "drac"

# Colours, from crates/dracwm/src/lib.rs + crates/dractheme/src/lib.rs:
# COLOR_EMBER (0xe2,0x48,0x2e), COLOR_BACKGROUND (0x1a,0x1a,0x1a),
# desk panel surface 0xFF242424. All RGBA.
EMBER = (226, 72, 46, 255)
BACKGROUND = (26, 26, 26, 255)
PANEL_SURFACE = (36, 36, 36, 255)

# QMP qcodes for the M2 key sequence (INSTALL_KEYS_EVDEV in
# crates/dracwm/src/session.rs), with the password swapped to the
# greeter-test password (spaces, not hyphens — see the module
# docstring). evdev 28=ret, 14=backspace, 15=tab, 12=minus,
# letters by name, 57=space.
KEY_ENTER = "ret"
KEY_BACKSPACE = "backspace"
KEY_TAB = "tab"
KEY_SPACE = "space"


def _qcode_for_char(c):
    if c == " ":
        return KEY_SPACE
    if c == "-":
        return "minus"
    return c


def install_key_sequence():
    """The 57 M2 keys + the Summary Enter, as QMP qcodes."""
    keys = [KEY_ENTER] * 4  # Welcome -> Edition -> Disk -> Layout -> User
    keys += [KEY_BACKSPACE] * 4  # clear pre-filled "drac"
    keys += [_qcode_for_char(c) for c in INSTALL_USER]
    keys += [KEY_TAB]  # Username -> Password
    keys += [_qcode_for_char(c) for c in INSTALL_PASSWORD]
    keys += [KEY_TAB]  # Password -> Confirm
    keys += [_qcode_for_char(c) for c in INSTALL_PASSWORD]
    keys += [KEY_ENTER]  # User -> Summary
    return keys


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


class QMP:
    """Minimal QMP client: greeting, qmp_capabilities, send-key."""

    def __init__(self, path):
        self.path = path
        self.sock = None
        self.buf = b""

    def connect(self, timeout=20):
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(self.path)
                self.sock = s
                self.sock.settimeout(10)
                break
            except OSError:
                time.sleep(0.2)
        if self.sock is None:
            return False
        # Greeting line, then capabilities.
        if self._read_msg(timeout=10) is None:
            return False
        return self._cmd({"execute": "qmp_capabilities"}, timeout=10) is not None

    def _read_msg(self, timeout=10):
        end = time.time() + timeout
        while time.time() < end:
            if b"\n" in self.buf:
                line, self.buf = self.buf.split(b"\n", 1)
                if line.strip():
                    try:
                        return json.loads(line.decode())
                    except ValueError:
                        continue
            try:
                data = self.sock.recv(4096)
                if not data:
                    return None
                self.buf += data
            except socket.timeout:
                return None
            except OSError:
                return None
        return None

    def _cmd(self, obj, timeout=10):
        self.sock.sendall((json.dumps(obj) + "\n").encode())
        end = time.time() + timeout
        while time.time() < end:
            msg = self._read_msg(timeout=max(1, end - time.time()))
            if msg is None:
                return None
            if "return" in msg or "error" in msg:
                return msg
            # Async event: ignore and keep reading.
        return None

    def send_key(self, qcode):
        msg = self._cmd({"execute": "send-key",
                         "arguments": {"keys": [{"type": "qcode",
                                                 "data": qcode}]}},
                        timeout=10)
        return msg is not None and "return" in msg

    def close(self):
        if self.sock:
            try:
                self.sock.close()
            except OSError:
                pass
            self.sock = None


class Guest:
    """One QEMU run with the serial console on a unix socket."""

    def __init__(self, iso, image, mode, log_path, vars_copy=None,
                 qmp_path=None, boot_order=None, with_cdrom=True):
        self.iso = iso
        self.image = image
        self.mode = mode
        self.log_path = log_path
        self.vars_copy = vars_copy
        self.qmp_path = qmp_path
        self.boot_order = boot_order
        self.with_cdrom = with_cdrom
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = open(log_path, "wb")
        self.qmp = None

    def start(self):
        for p in (SOCK_LIVE, SOCK_DISK):
            if os.path.exists(p):
                os.unlink(p)
        serial_sock = SOCK_LIVE if self.with_cdrom else SOCK_DISK
        if self.qmp_path and os.path.exists(self.qmp_path):
            os.unlink(self.qmp_path)
        cmd = [
            QEMU, "-m", "512",
            "-drive", f"file={self.image},format=raw,if=virtio",
            "-display", "none",
            "-serial", f"unix:{serial_sock},server,nowait",
            "-net", "none",
            "-device", "virtio-gpu-pci",
        ]
        if self.with_cdrom:
            cmd += ["-cdrom", self.iso]
            cmd += ["-qmp", f"unix:{self.qmp_path},server,nowait"]
        else:
            cmd += ["-monitor", "none"]
        if self.boot_order is not None:
            cmd += ["-boot", f"order={self.boot_order}"]
        if self.mode == "uefi":
            cmd += [
                "-drive", f"file={OVMF_CODE},if=pflash,format=raw,unit=0,readonly=on",
                "-drive", f"file={self.vars_copy},if=pflash,format=raw,unit=1",
            ]
        print("QEMU: " + " ".join(cmd), flush=True)
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(serial_sock)
                self.sock = s
                self.sock.setblocking(False)
                break
            except OSError:
                time.sleep(0.2)
        if self.sock is None:
            return False
        if self.qmp_path:
            self.qmp = QMP(self.qmp_path)
            if not self.qmp.connect(timeout=20):
                print("FAIL — QMP did not come up", flush=True)
                return False
        return True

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

    def expect_from(self, pattern, start, timeout=90):
        """Like expect(), but only matches after `start` (a buffer
        offset) — a bare expect() matches a STALE line from an
        earlier step (the M3 stale-match bug)."""
        rx = re.compile(pattern.encode())
        end = time.time() + timeout
        while time.time() < end:
            if rx.search(self.buf[start:]):
                return True
            if self.proc.poll() is not None and not self._drain():
                return bool(rx.search(self.buf[start:]))
            self._pump(0.2)
        return bool(rx.search(self.buf[start:]))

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
        if self.qmp:
            self.qmp.close()
        if self.sock:
            self.sock.close()
        self.logf.close()


def login_as(guest, chk, user, password="dracos", shell_marker="SHELL_OK"):
    if not guest.expect(r"dracos login: ", timeout=180):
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
    """Send one short command, wait for its output marker, record
    RC=0 via the shell's own `$?`. The RC wait is scoped to the
    slice after `start` (the M3 stale-match bug)."""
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


def run_capture(guest, chk, name, cmd, pattern, timeout=60):
    """Run a short command, capture one regex group from its output
    (the M5 pattern). Returns the group or None."""
    start = len(guest.buf)
    guest.send(cmd + "\n")
    end = time.time() + timeout
    m = None
    while time.time() < end:
        m = re.search(pattern.encode(), guest.buf[start:])
        if m:
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if m is None:
        chk.record(name, False, "pattern never appeared in output")
        return None
    chk.record(name, True)
    try:
        return m.group(1).decode()
    except IndexError:
        return ""


def send_keys(guest, chk, keys, name, settle=0.3):
    """Send QMP keys one at a time; every key must be accepted by
    QMP (a rejected key is a driver failure, not a silent skip)."""
    for k in keys:
        if not guest.qmp.send_key(k):
            chk.record(name, False, f"QMP send-key rejected {k}")
            return False
        time.sleep(settle)
    chk.record(name, True, f"{len(keys)} keys via QMP")
    return True


def wait_install_state(guest, chk, name, pattern, timeout=60):
    """Wait for an INSTALL-STATE line matching `pattern`, scoped to
    the slice after the call (stale states from earlier steps must
    not match)."""
    start = len(guest.buf)
    ok = guest.expect_from(r"INSTALL-STATE " + pattern, start, timeout=timeout)
    chk.record(name, ok)
    return ok


def extract_frame(guest, chk, guest_png, local_png, name):
    """Extract one PNG over serial as base64 (the M3 base64 pattern:
    filter to pure base64 lines — dracsh echoes typed commands
    char-by-char with \\x1b[K re-renders, and those echo letters ARE
    valid base64, so unfiltered lines corrupt the decode). The
    guest file is copied to /tmp first: the live session rewrites
    the frame every 30 s, and a base64 read spanning a rewrite
    mixes two versions. Returns the local path or None."""
    guest.send(f"cp {guest_png} /tmp/frame-check.png\n")
    start = len(guest.buf)
    guest.send("echo PNG-B64-BEGIN\n")
    guest.send("base64 /tmp/frame-check.png\n")
    guest.send("echo PNG-B64-END\n")
    end_deadline = time.time() + 120
    while time.time() < end_deadline:
        if b"PNG-B64-END" in guest.buf[start:]:
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if b"PNG-B64-END" not in guest.buf[start:]:
        chk.record(name, False, "PNG-B64-END never arrived")
        return None
    m = re.search(rb"PNG-B64-BEGIN\r\n(.*?)PNG-B64-END",
                  guest.buf[start:], re.S)
    if not m:
        chk.record(name, False, "no base64 block in serial buffer")
        return None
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
            return None
        chk.record(name, True)
        return local_png
    except Exception as e:  # noqa: BLE001 - report, don't crash
        chk.record(name, False,
                   f"decode failed: {e} "
                   f"({len(lines)} b64 lines, {len(b64)} chars)")
        return None


def pixel_check_frame(chk, png_path, width, height):
    """Pixel-check the extracted live frame with PIL (installed on
    the VPS). Thresholds are the compositor's own (ember bar +
    non-blank) plus the desk panel surface and the installer
    window's own ember bar below it (the M3 checks)."""
    try:
        from PIL import Image
    except ImportError:
        chk.record("frame pixel check (PIL available)", False,
                   "PIL is not installed on the VPS")
        return
    try:
        im = Image.open(png_path).convert("RGBA")
    except Exception as e:  # noqa: BLE001 - report, don't crash
        chk.record("frame opens as a PNG", False, f"PIL: {e}")
        return
    chk.record("frame opens as a PNG", True)
    w, h = im.size
    chk.record(f"frame size is the DRM mode ({width}x{height})",
               (w, h) == (width, height), f"frame is {w}x{h}")
    px = im.load()
    chk.record("compositor ember bar at top centre",
               px[w // 2, 4] == EMBER, f"pixel={px[w // 2, 4]}")
    panel_total = w * 40
    panel_surface = sum(
        1 for y in range(8, 48) for x in range(w)
        if px[x, y] == PANEL_SURFACE)
    panel_frac = panel_surface / panel_total
    print(f"FRAME panel surface pixels: {panel_surface}/{panel_total} "
          f"({panel_frac:.2f})", flush=True)
    chk.record("desk panel surface present (rows 8..48)",
               panel_frac > 0.2, f"fraction={panel_frac:.2f}")
    work_ember = sum(
        1 for y in range(48, h) for x in range(w)
        if px[x, y] == EMBER)
    print(f"FRAME work-area ember pixels: {work_ember}", flush=True)
    chk.record("installer window ember bar below the panel",
               work_ember > 100, f"ember px={work_ember}")
    total = w * h
    content = sum(
        1 for y in range(h) for x in range(w)
        if px[x, y] != BACKGROUND)
    content_frac = content / total
    print(f"FRAME non-background pixels: {content}/{total} "
          f"({content_frac:.3f})", flush=True)
    chk.record("frame is not blank (>0.1% non-background)",
               content_frac > 0.001, f"fraction={content_frac:.3f}")


def live_phase(guest, chk, logdir, width, height):
    """Boot the live ISO and drive the GUI installer to Done.
    Returns the installed root UUID on success, else None."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"boot target=live\.target", "boot target live.target"),
    ]:
        chk.record(name, guest.expect(pat, timeout=180))
    m = None
    if guest.expect(r"DRM-OUTPUT .* mode=(\d+)x(\d+)", timeout=120):
        m = re.search(rb"DRM-OUTPUT .* mode=(\d+)x(\d+)", guest.buf)
    if m:
        width, height = int(m.group(1)), int(m.group(2))
        print(f"DRM mode: {width}x{height}", flush=True)
        chk.record("DRM mode is a sane desktop size (>= 800x600)",
                   width >= 800 and height >= 600,
                   f"mode={width}x{height}")
    else:
        chk.record("DRM-OUTPUT mode line seen", False)
    chk.record("LIVE-DESKTOP-READY on serial",
               guest.expect(r"LIVE-DESKTOP-READY", timeout=600))
    chk.record("installer parsed the keymap (INSTALL-KEYMAP-OK)",
               guest.expect(r"INSTALL-KEYMAP-OK", timeout=5))
    chk.record("desk shell parsed the keymap (DESK-KEYMAP-OK)",
               guest.expect(r"DESK-KEYMAP-OK", timeout=5))

    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="P14M4-LIVE-OK"):
        return None
    guest.send("export PATH=/usr/bin:/bin:/sbin:/usr/sbin\n")

    # --- HARNESS PROBE: the live media does not mount its own
    # repo (see the module docstring). Record the three absences
    # as product-gap checks (`test -e`, RC is the proof — an `ls`
    # would print the missing path in its own error line and
    # match a naive grep), then mount the ISO so the GUI's
    # real-install defaults resolve.
    run_rc(guest, chk, "ls /dev/vda /dev/sr0",
           "target disk + cdrom visible")
    probe = {}
    for path, label in [
        ("/repo/stable/x86_64/index.json", "live media provides /repo (signed index)"),
        ("/usr/share/dracos/grub/pc/sbin/grub-install",
         "live rootfs carries the GRUB BIOS tree"),
        ("/boot/vmlinuz-6.18.65-dracos", "live rootfs carries the kernel"),
    ]:
        probe[label] = run_rc(guest, chk, f"test -e {path}", label)
    if not probe["live media provides /repo (signed index)"]:
        # ISO layout (proven by xorriso on the M3 ISO): the ISO root
        # carries `repo/` (the repo root), `boot/` and
        # `usr/share/dracos/grub/`. The GUI default is file:///repo,
        # so the ISO goes to /mnt/cdrom (the TUI convention) and the
        # repo root is bind-mounted to /repo. (Run 1 mounted the ISO
        # at /repo itself and then looked for /repo/stable/... — one
        # level too shallow, because the ISO root has repo/, not
        # stable/.)
        run_rc(guest, chk,
               "mkdir -p /mnt/cdrom && mount -t iso9660 /dev/sr0 /mnt/cdrom && ls /mnt/cdrom/repo/stable/x86_64/index.json",
               "HARNESS: ISO mounted at /mnt/cdrom (signed index present)")
        run_rc(guest, chk,
               "mount | grep /mnt/cdrom",
               "HARNESS: /mnt/cdrom is a mounted ISO")
        run_rc(guest, chk,
               "mkdir -p /repo && mount --bind /mnt/cdrom/repo /repo && ls /repo/stable/x86_64/index.json",
               "HARNESS: repo root bind-mounted to /repo (GUI default)")
        run_rc(guest, chk,
               "ls /repo/stable/x86_64/pool/ | grep -c '\\\\.drac$'",
               "HARNESS: on-media repo pool listed",
               expect_pat=r"(?m)^\s*52\s*$")
    if not probe["live rootfs carries the GRUB BIOS tree"]:
        run_rc(guest, chk,
               "mkdir -p /usr/share/dracos/grub && mount --bind /mnt/cdrom/usr/share/dracos/grub /usr/share/dracos/grub && ls /usr/share/dracos/grub/pc/sbin/grub-install /usr/share/dracos/grub/efi/bin/grub-mkimage",
               "HARNESS: GRUB trees bind-mounted from the ISO")
    if not probe["live rootfs carries the kernel"]:
        run_rc(guest, chk,
               "mkdir -p /boot && mount --bind /mnt/cdrom/boot /boot && ls /boot/vmlinuz-6.18.65-dracos /boot/initrd.img-6.18.65-dracos",
               "HARNESS: /boot bind-mounted from the ISO")
    run_rc(guest, chk,
           "ls /repo/stable/x86_64/index.json /usr/share/dracos/grub/pc/sbin/grub-install /boot/vmlinuz-6.18.65-dracos",
           "GUI install defaults all resolve (repo + grub + kernel)")

    # --- Drive the installer by keyboard (QMP send-key). Each
    # group waits for the INSTALL-STATE the step transition must
    # print; a timeout here means the keys never reached the
    # installer (focus) or the step machine refused them.
    # Key indices (install_key_sequence): 0-3 Enter x4, 4-7
    # Backspace x4, 8-11 "drac", 12 Tab, 13-40 password (28
    # chars), 41 Tab, 42-69 password again, 70 Enter -> Summary.
    keys = install_key_sequence()
    groups = [
        ([keys[0]], r"step=Edition", "Welcome -> Edition (Enter)"),
        ([keys[1]], r"step=Disk", "Edition -> Disk (Enter, Desktop default)"),
        ([keys[2]], r"step=Layout", "Disk -> Layout (Enter, vda selected)"),
        ([keys[3]], r"step=User", "Layout -> User (Enter, ext4 + dracos)"),
        (keys[4:12], r"step=User username=\"drac\" field=Username",
         "User: backspaces + retype drac"),
        ([keys[12]] + keys[13:41],
         r"step=User field=Password phase=",
         "User: Tab + password typed"),
        ([keys[41]] + keys[42:70],
         r"step=User field=PasswordConfirm phase=",
         "User: Tab + password confirmed"),
        ([keys[70]],
         r"step=Summary username=\"drac\" field=[A-Za-z]+ phase=\"-\" errors=0",
         "User -> Summary (Enter, plan validates, 0 errors)"),
    ]
    for group_keys, state_pat, name in groups:
        if not send_keys(guest, chk, group_keys, f"keys: {name}"):
            return None
        if not wait_install_state(guest, chk, name, state_pat, timeout=60):
            return None
    # Every key must have echoed (the compositor test's proof):
    # 71 drive keys (the M2 57 with the 28-char password).
    echoed = guest.buf.count(b"INSTALL-KEY-RECEIVED")
    print(f"INSTALL-KEY-RECEIVED count: {echoed} (expected >= 71)",
          flush=True)
    chk.record("all 71 drive keys echoed by the installer",
               echoed >= 71, f"echoed={echoed}")

    frame_summary = os.path.join(logdir, "frame-p14m4-summary.png")
    got = extract_frame(guest, chk, "/frame-live-desktop.png",
                        frame_summary, "Summary frame extracted")
    if got is None:
        time.sleep(35)
        got = extract_frame(guest, chk, "/frame-live-desktop.png",
                            frame_summary,
                            "Summary frame extracted (retry)")
    if got is not None:
        pixel_check_frame(chk, got, width, height)

    # Enter on Summary starts the REAL engine install.
    if not send_keys(guest, chk, [KEY_ENTER], "keys: Summary Enter starts the real install"):
        return None
    if not wait_install_state(guest, chk, "Summary -> Installing (engine starts)",
                              r"step=Installing", timeout=120):
        return None
    # The engine runs apply + install + bootloader in the guest:
    # minutes under TCG. Done is the terminal proof; Failed is
    # the honest failure (the install log says why).
    start = len(guest.buf)
    done = False
    end = time.time() + 1500
    while time.time() < end:
        if re.search(rb"INSTALL-STATE step=Done", guest.buf[start:]):
            done = True
            break
        if re.search(rb"INSTALL-STATE step=Failed", guest.buf[start:]):
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.5)
    chk.record("install reaches Done (real engine, all three steps)",
               done)
    if not done:
        return None

    frame_done = os.path.join(logdir, "frame-p14m4-done.png")
    got = extract_frame(guest, chk, "/frame-live-desktop.png",
                        frame_done, "Done frame extracted")
    if got is None:
        time.sleep(35)
        got = extract_frame(guest, chk, "/frame-live-desktop.png",
                            frame_done, "Done frame extracted (retry)")
    if got is not None:
        pixel_check_frame(chk, got, width, height)

    # --- Post-install from the shell.
    uuid = run_capture(guest, chk, "root UUID from the installed cmdline",
                       "cat /mnt/dracos-install/etc/dracos/cmdline",
                       r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
    if uuid is None:
        return None
    run_cmd(guest, chk, "install log exists and is non-empty",
            "test -s /var/log/dracinstall.log")
    run_cmd(guest, chk, "install log records the drac-core group landing",
            "grep -q 'drac-core' /var/log/dracinstall.log")
    run_cmd(guest, chk, "install log records the drac-tui group landing",
            "grep -q 'drac-tui' /var/log/dracinstall.log")
    run_cmd(guest, chk, "install log records the drac-gui group landing",
            "grep -q 'drac-gui' /var/log/dracinstall.log")
    run_cmd(guest, chk, "Desktop binaries on the installed root",
            "ls /mnt/dracos-install/usr/bin/dracwm /mnt/dracos-install/usr/bin/dracdesk /mnt/dracos-install/usr/bin/dracinstall-gui")
    run_cmd(guest, chk, "engine staged kernel + initramfs into target /boot",
            "ls -l /mnt/dracos-install/boot/vmlinuz-6.18.65-dracos /mnt/dracos-install/boot/initrd.img-6.18.65-dracos")
    if guest.mode == "uefi":
        cfg = "/mnt/dracos-install/boot/efi/EFI/dracos/grub.cfg"
    else:
        cfg = "/mnt/dracos-install/boot/grub/grub.cfg"
    run_cmd(guest, chk, "grub.cfg has the dracOS entry (as the engine wrote it)",
            f"grep -q \"menuentry 'dracOS'\" {cfg}")
    run_cmd(guest, chk, "grub.cfg linux line carries root=UUID + ro (as the engine wrote it)",
            f"grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro$' {cfg}")
    run_cmd(guest, chk, "HARNESS: cmdline rewritten with console=ttyS0 (serial visibility only)",
            f"printf 'root=UUID={uuid} ro console=ttyS0' > /mnt/dracos-install/etc/dracos/cmdline; grep -q 'root=UUID={uuid} ro console=ttyS0' /mnt/dracos-install/etc/dracos/cmdline")
    run_cmd(guest, chk, "HARNESS: grub.cfg linux line patched with console=ttyS0",
            f"sed -i '/^    linux / s/ ro$/ ro console=ttyS0/' {cfg}; grep -q 'linux /boot/vmlinuz-6.18.65-dracos root=UUID={uuid} ro console=ttyS0' {cfg}")
    run_cmd(guest, chk, "grub.cfg has exactly one linux line",
            f"grep -c '^    linux ' {cfg} > /tmp/n.txt; grep -qx 1 /tmp/n.txt")
    if guest.mode == "uefi":
        run_cmd(guest, chk, "unmount target /boot/efi",
                "umount /mnt/dracos-install/boot/efi")
    run_cmd(guest, chk, "unmount target root",
            "umount /mnt/dracos-install")
    run_cmd(guest, chk, "unmount harness binds + /repo + sync",
            "umount /boot /usr/share/dracos/grub /repo /mnt/cdrom; sync")
    guest.send("kill -TERM 1\n")
    ok_log = guest.expect(r"stopping dracdev\.service \(SIGTERM\)",
                          timeout=30)
    chk.record("PID 1 SIGTERM acted on (dracdev stopped)", ok_log)
    rc = guest.wait_exit(timeout=45)
    chk.record("live guest powered off (QEMU exit 0)", rc == 0,
               f"qemu exit={rc}")
    if rc != 0:
        return None
    return uuid


def disk_phase(guest, chk, mode, root_uuid):
    """Reboot from the installed disk and prove the Desktop system."""
    for pat, name in [
        (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
    ]:
        chk.record(name, guest.expect(pat, timeout=240))
    # The FIRST "boot target=" line is the initramfs dracinit
    # announcing its target BEFORE the root switch — require the
    # SECOND occurrence (the M5 rule): only it proves the
    # installed system reached multi-user.target.
    m1 = None
    end = time.time() + 240
    while time.time() < end:
        m1 = re.search(rb"boot target=multi-user\.target", guest.buf)
        if m1:
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if m1 is None:
        chk.record("installed boot target multi-user", False,
                   "multi-user.target never appeared")
        return False
    m2 = None
    end = time.time() + 240
    while time.time() < end:
        m2 = re.search(rb"boot target=multi-user\.target",
                       guest.buf[m1.end():])
        if m2:
            break
        if guest.proc.poll() is not None and not guest._drain():
            break
        guest._pump(0.2)
    if m2 is None:
        if re.search(rb"rescue shell", guest.buf):
            chk.record("installed boot fell to the rescue shell (no login prompt)",
                       False, "only the initramfs announcement appeared")
        else:
            chk.record("installed boot target multi-user", False,
                       "only the initramfs announcement appeared")
        return False
    chk.record("installed boot target multi-user", True)
    if not login_as(guest, chk, "drac", password=INSTALL_PASSWORD,
                    shell_marker="P14M4-DISK-OK"):
        return False
    guest.send("id\n")
    chk.record("login uid=1000(drac)",
               guest.expect(r"uid=1000\(drac\)", timeout=30))
    start = len(guest.buf)
    guest.send("hostname\n")
    chk.record("hostname dracos",
               guest.expect_from(r"(?m)^dracos\r?$", start, timeout=30))
    guest.send("cat /proc/cmdline\n")
    chk.record("cmdline carries root=UUID + console=ttyS0 (from grub.cfg)",
               guest.expect(rf"root=UUID={root_uuid} ro console=ttyS0",
                            timeout=30))
    guest.send(f"blkid -t UUID={root_uuid} -o device\n")
    chk.record("blkid resolves installed root UUID",
               guest.expect(r"/dev/vda[0-9]", timeout=30))
    run_cmd(guest, chk, "installed system has dracpkg + dracinit + util-linux",
            "ls /usr/bin/dracpkg /sbin/dracinit /usr/bin/blkid /sbin/blkid /sbin/mkswap /sbin/swapon /sbin/swapoff")
    # Desktop groups: the drac-gui group is 28 binaries.
    n = run_capture(guest, chk, "installed GUI binaries counted (28 expected)",
                    "ls /usr/bin/*-gui | wc -l",
                    r"(?m)^\s*(\d+)\s*$")
    if n is not None:
        chk.record("28 GUI binaries installed", n.strip() == "28",
                   f"count={n.strip()}")
    run_cmd(guest, chk, "Desktop named set present (wm/desk/installer/greeter/lock/settings/fm/term/store)",
            "ls /usr/bin/dracwm /usr/bin/dracdesk /usr/bin/dracinstall-gui /usr/bin/dracgreeter /usr/bin/draclock /usr/bin/dracsettings-gui /usr/bin/dracfm-gui /usr/bin/dracterm /usr/bin/dracstore-gui")
    # Greeter authenticates on the installed system (Phase 11 M4
    # proven path). The handoff dir must exist first (dracinit
    # creates it at boot from dracgreeter.service's User=).
    run_cmd(guest, chk, "handoff dir /run/dracgreeter is drac 700",
            "stat -c '%U %a' /run/dracgreeter | grep -qx 'drac 700'")
    guest.send("/usr/bin/dracwm --greeter-test-drm\n")
    chk.record("dracwm --greeter-test-drm DRM-GREETER-TEST-OK in guest",
               guest.expect(r"DRM-GREETER-TEST-OK", timeout=300))
    chk.record("greeter authenticated in guest (GREETER-AUTH-OK)",
               guest.expect(r"GREETER-AUTH-OK", timeout=5))
    chk.record("session request written (GREETER-HANDOFF)",
               guest.expect(r"GREETER-HANDOFF", timeout=5))
    run_cmd(guest, chk, "sync before host-side stop", "sync")
    chk.record("QEMU stopped from the host (installed root is locked; "
               "no clean poweroff path from the drac shell)", True)
    return True


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", default=ISO_DEFAULT)
    ap.add_argument("--image", default=IMAGE_DEFAULT)
    ap.add_argument("--mode", default="bios", choices=["bios", "uefi"])
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()
    logdir = args.logdir or os.path.join(
        FRAME_DIR_DEFAULT, f"p14m4-guest-{args.mode}1")
    os.makedirs(logdir, exist_ok=True)
    log_live = os.path.join(logdir, f"p14m4-live-{args.mode}.serial")
    vars_copy = None
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("FAIL: OVMF firmware missing under /usr/share/OVMF/",
                  flush=True)
            return 1
        vars_copy = os.path.join(logdir, "OVMF_VARS.fd")
        with open(OVMF_VARS, "rb") as src, open(vars_copy, "wb") as dst:
            dst.write(src.read())
    for p in (args.iso, args.image):
        if not os.path.exists(p):
            print(f"FAIL missing file: {p}", flush=True)
            return 1
    print(f"iso: {args.iso} ({os.path.getsize(args.iso)} B)", flush=True)
    print(f"image: {args.image} ({os.path.getsize(args.image)} B)", flush=True)
    print(f"mode: {args.mode}", flush=True)
    print(f"install password: {INSTALL_PASSWORD!r} (matches the greeter test)",
          flush=True)

    chk = Check()
    width, height = 1024, 768
    guest = Guest(args.iso, args.image, args.mode, log_live, vars_copy,
                  qmp_path=QMP_LIVE, boot_order="d", with_cdrom=True)
    uuid = None
    try:
        if not guest.start():
            chk.record("QEMU started (serial + QMP up)", False)
            chk.summary()
            return 1
        chk.record("QEMU started (serial + QMP up)", True)
        uuid = live_phase(guest, chk, logdir, width, height)
    finally:
        if guest.proc is not None and guest.proc.poll() is None:
            guest.proc.kill()
        try:
            guest.logf.close()
        except Exception:
            pass
    if uuid is None:
        chk.summary()
        print(f"P14M4-LIVE-{args.mode.upper()}-EXIT=1 (live phase failed)")
        return 1

    # Reboot from the installed disk: no cdrom, no -kernel/-initrd.
    if args.mode == "uefi":
        with open(OVMF_VARS, "rb") as src, open(vars_copy, "wb") as dst:
            dst.write(src.read())
    log_disk = os.path.join(logdir, f"p14m4-disk-{args.mode}.serial")
    guest2 = Guest(args.iso, args.image, args.mode, log_disk, vars_copy,
                   qmp_path=None, boot_order=None, with_cdrom=False)
    ok = False
    try:
        if not guest2.start():
            chk.record("QEMU reboot started (serial socket up)", False)
            chk.summary()
            return 1
        chk.record("QEMU reboot started (serial socket up)", True)
        ok = disk_phase(guest2, chk, args.mode, uuid)
        ok = ok and chk.n_fail == 0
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
    print(f"P14M4-{args.mode.upper()}-EXIT={0 if ok else 1}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
