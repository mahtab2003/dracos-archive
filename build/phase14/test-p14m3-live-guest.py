#!/usr/bin/env python3
"""dracOS Phase 14 M3 step 2 — live Desktop ISO guest proof.

Boots the Desktop live ISO in QEMU (BIOS/SeaBIOS or UEFI/OVMF)
with a virtio-gpu device, and proves the graphical live session
comes up on the real dracOS userland:

  1. kernel banner + `boot target=live.target`
  2. `LIVE-DESKTOP-READY` on the serial console (the compositor
     printed it once both clients mapped and the first frame
     flipped to scanout) + `LIVE-DESKTOP-RUNTIME-DIR /run/dracwm`
     (the M3 step 2 runtime-dir fix ran)
  3. root login on the serial console (live-media fixture root /
     dracos); the live marker names the graphical session
  4. the live rootfs carries the GUI stack + live units, and
     installer-tty1.service is NOT in the live rootfs
  5. /frame-live-desktop.png exists at the compositor's cwd (/)
     and extracts over serial as base64; the frame is pixel-checked
     with PIL (size = the DRM mode, ember bar, desk panel surface,
     installer window bar + content — all measured, not asserted
     blind)
  6. signal shutdown: SIGTERM to the dracwm PID (from `dracinit ctl
     STATUS`) prints LIVE-DESKTOP-OK (clean exit 0), the service is
     stopped so it cannot respawn, `ps` shows no dracwm/dracdesk/
     dracinstall-gui processes left (children reaped, no zombies),
     then SIGTERM to PID 1 powers the guest off cleanly (QEMU
     exit 0)

Driver pattern (Guest class, login_as, run_rc, poweroff) copied
from the proven build/phase13/test-p13m7-guest.py; the ISO boot
(BIOS/UEFI, -cdrom, -boot order=d, OVMF pflash) from
build/phase9/test-m5-live.py. The QEMU flags are m5's exact set
(no -enable-kvm — the m5 live boot is the proven ISO path) plus
`-device virtio-gpu-pci` (the p11m3s3 DRM path: the compositor
needs a real DRM node, /dev/dri/card0).

Known geometry (grounded, not assumed): QEMU virtio-gpu's first
mode on this host is 1024x768 (BIOS guest run 1); Phase 11 M3's
1280x800 was that run's mode list, not a requirement. The driver
reads the real mode from the `DRM-OUTPUT ... mode=WxH` serial
line, requires a sane desktop size (>= 800x600), and
pixel-checks the frame at that size.

The frame refreshes every 30 s while the session runs, so the
extraction copies it to /tmp first and retries once past a
refresh if the first copy decodes corrupt.

Usage:
  test-p14m3-live-guest.py [--iso ISO] [--mode bios|uefi] [--logdir DIR]
Exit 0 iff every check passes. Serial logs + the extracted frame
land under --logdir.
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
ISO_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/dracos-live-0.1.0-x86_64.iso")
OVMF_CODE = "/usr/share/OVMF/OVMF_CODE.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS.fd"
SOCK = "/tmp/dracos-p14m3-live-serial.sock"
FRAME_DIR_DEFAULT = os.path.expanduser("~/dracos/build/phase14")

# Colours, from crates/dracwm/src/lib.rs + crates/dractheme/src/lib.rs:
# COLOR_EMBER (0xe2,0x48,0x2e), COLOR_BACKGROUND (0x1a,0x1a,0x1a),
# desk panel surface 0xFF242424. All RGBA.
EMBER = (226, 72, 46, 255)
BACKGROUND = (26, 26, 26, 255)
PANEL_SURFACE = (36, 36, 36, 255)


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

    def __init__(self, iso, mode, log_path, vars_copy=None):
        self.iso = iso
        self.mode = mode
        self.log_path = log_path
        self.vars_copy = vars_copy
        self.proc = None
        self.sock = None
        self.buf = b""
        self.logf = open(log_path, "wb")

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-cdrom", self.iso,
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-net", "none",
            "-device", "virtio-gpu-pci",
            "-boot", "order=d",
        ]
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
    valid base64, so unfiltered lines corrupt the decode). The
    guest file is copied to /tmp first: the live session rewrites
    the frame every 30 s, and a base64 read spanning a rewrite
    mixes two versions. Returns the local path or None."""
    # The copy itself can still straddle a rewrite (rare: the
    # rewrite is one quick write every 30 s); the caller retries
    # once past a refresh when the PNG does not decode.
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
    the VPS). All measurements are printed; thresholds are the
    compositor's own (ember bar + non-blank) plus the desk panel
    surface and the installer window's own ember bar below it."""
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
    # Desk panel: rows 8..48 (BAR_H 8 + PANEL_H 40), full width,
    # solid surface colour with text/pills on it.
    panel_total = w * 40
    panel_surface = sum(
        1 for y in range(8, 48) for x in range(w)
        if px[x, y] == PANEL_SURFACE)
    panel_frac = panel_surface / panel_total
    print(f"FRAME panel surface pixels: {panel_surface}/{panel_total} "
          f"({panel_frac:.2f})", flush=True)
    chk.record("desk panel surface present (rows 8..48)",
               panel_frac > 0.2, f"fraction={panel_frac:.2f}")
    # Installer window: its own ember bar sits below the panel, so
    # the work area must carry ember pixels beyond the compositor's
    # top bar; and the window body must carry real content.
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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--iso", default=ISO_DEFAULT)
    ap.add_argument("--mode", default="bios", choices=["bios", "uefi"])
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()
    logdir = args.logdir or os.path.join(
        FRAME_DIR_DEFAULT, f"p14m3-guest-{args.mode}")
    os.makedirs(logdir, exist_ok=True)
    log_path = os.path.join(logdir, f"p14m3-guest-{args.mode}.serial")
    frame_local = os.path.join(logdir, f"frame-p14m3-live-{args.mode}.png")
    vars_copy = None
    if args.mode == "uefi":
        if not os.path.isfile(OVMF_CODE) or not os.path.isfile(OVMF_VARS):
            print("FAIL: OVMF firmware missing under /usr/share/OVMF/",
                  flush=True)
            return 1
        vars_copy = os.path.join(logdir, "OVMF_VARS.fd")
        with open(OVMF_VARS, "rb") as src, open(vars_copy, "wb") as dst:
            dst.write(src.read())
    for p in (args.iso,):
        if not os.path.exists(p):
            print(f"FAIL missing file: {p}", flush=True)
            return 1
    print(f"iso: {args.iso} ({os.path.getsize(args.iso)} B)", flush=True)
    print(f"mode: {args.mode}", flush=True)

    chk = Check()
    guest = Guest(args.iso, args.mode, log_path, vars_copy)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start", flush=True)
            return 1
        chk.record("QEMU started (serial socket up)", True)

        for pat, name in [
            (r"Linux version 6\.18\.65-dracos", "kernel banner (GRUB loaded the kernel)"),
            (r"boot target=live\.target", "boot target live.target"),
        ]:
            chk.record(name, guest.expect(pat, timeout=180))
        # The DRM mode the compositor picked (the connector's first
        # mode — 1024x768 on this QEMU virtio-gpu; Phase 11 M3's
        # 1280x800 was that run's mode list, not a requirement).
        # Accept whatever mode the compositor reports, as long as it
        # is a sane desktop size; the frame is pixel-checked at
        # that size below.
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
            width, height = 1280, 800
        # First boot + GUI stack is slower than the text live
        # media: generous timeout for READY.
        chk.record("LIVE-DESKTOP-READY on serial",
                   guest.expect(r"LIVE-DESKTOP-READY", timeout=600))
        chk.record("LIVE-DESKTOP-RUNTIME-DIR /run/dracwm (fix ran)",
                   guest.expect(r"LIVE-DESKTOP-RUNTIME-DIR /run/dracwm",
                                timeout=30))
        # Both live clients parsed the compositor's keymap (guest
        # run 1: the installer read a duplicated prefix and failed
        # to parse, which would have left it ignoring every key).
        # Checked after READY — both lines are in the buffer by then.
        chk.record("installer parsed the keymap (INSTALL-KEYMAP-OK)",
                   guest.expect(r"INSTALL-KEYMAP-OK", timeout=5))
        chk.record("desk shell parsed the keymap (DESK-KEYMAP-OK)",
                   guest.expect(r"DESK-KEYMAP-OK", timeout=5))
        if guest.expect(r"LIVE-DESKTOP-FAIL", timeout=5):
            chk.record("no LIVE-DESKTOP-FAIL", False,
                       "compositor failed (see serial log)")
            return 1

        if not login_as(guest, chk, "root", password="dracos",
                        shell_marker="P14M3-LIVE-OK"):
            return 1
        guest.send("export PATH=/usr/bin:/bin:/sbin:/usr/sbin\n")

        run_rc(guest, chk, "grep -q 'graphical live session' /etc/dracos-live",
               "live marker names the graphical session")
        run_rc(guest, chk,
               "test -x /usr/bin/dracwm && test -x /usr/bin/dracdesk && test -x /usr/bin/dracinstall-gui",
               "GUI binaries exist in the live rootfs")
        run_rc(guest, chk,
               "test -f /etc/dracinit/services/live-desktop.service && grep -q 'dracwm --live-desktop' /etc/dracinit/services/live-desktop.service",
               "live-desktop.service staged with the compositor ExecStart")
        run_rc(guest, chk,
               "test ! -e /etc/dracinit/services/installer-tty1.service",
               "installer-tty1.service is NOT in the live rootfs")
        run_rc(guest, chk,
               "grep -q 'live-desktop.service' /etc/dracinit/services/live.target",
               "live.target wants live-desktop.service")
        run_rc(guest, chk,
               "test -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf && test -d /usr/share/X11/xkb && test -f /usr/share/zoneinfo/Asia/Karachi && test -f /usr/share/dracos/applications/dracinstall-gui.desktop",
               "fonts + xkb + zoneinfo + installer .desktop present")
        run_rc(guest, chk, "ls -l /frame-live-desktop.png",
               "live frame exists at the compositor cwd (/)")

        got = extract_frame(guest, chk, "/frame-live-desktop.png",
                            frame_local, "live frame extracted from guest")
        if got is None:
            # The 30 s refresh may have straddled the copy: wait
            # past one refresh and extract once more.
            print("FRAME-RETRY waiting 35 s past a refresh", flush=True)
            time.sleep(35)
            got = extract_frame(guest, chk, "/frame-live-desktop.png",
                                frame_local,
                                "live frame extracted from guest (retry)")
        if got is not None:
            pixel_check_frame(chk, got, width, height)

        # Signal shutdown: SIGTERM the compositor by PID (from
        # dracinit ctl STATUS), expect its clean-exit print, stop
        # the service so Restart=always cannot respawn it, then
        # prove no compositor/client process is left.
        start = len(guest.buf)
        guest.send("dracinit ctl status live-desktop.service\n")
        m = None
        end = time.time() + 30
        while time.time() < end:
            m = re.search(rb"live-desktop\.service running pid (\d+)",
                          guest.buf[start:])
            if m:
                break
            if guest.proc.poll() is not None and not guest._drain():
                break
            guest._pump(0.2)
        if m:
            pid = m.group(1).decode()
            chk.record("live-desktop.service running (ctl STATUS)",
                       True, f"pid={pid}")
            guest.send(f"kill -TERM {pid}\n")
            chk.record("SIGTERM to dracwm prints LIVE-DESKTOP-OK (exit 0)",
                       guest.expect(r"LIVE-DESKTOP-OK", timeout=60))
        else:
            chk.record("live-desktop.service running (ctl STATUS)",
                       False, "no running pid in STATUS output")
        run_rc(guest, chk, "dracinit ctl stop live-desktop.service",
               "live-desktop.service stopped (no respawn)",
               expect_pat=r"stopped", timeout=60)
        run_rc(guest, chk,
               "ps -o pid,stat,args | grep -E 'dracwm|dracdesk|dracinstall-gui' | grep -v grep; test $? -eq 1",
               "no dracwm/dracdesk/dracinstall-gui processes left",
               timeout=60)
        run_rc(guest, chk,
               "ps -o pid,stat,args | grep -E '^[0-9]+ +Z' | grep -v grep; test $? -eq 1",
               "no zombie processes left",
               timeout=60)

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
