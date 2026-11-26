#!/usr/bin/env python3
"""dracOS Phase 5 M5 — QEMU integration test for Wi-Fi.

Boots the p5m4 Core image (which already ships the M3 wpa_supplicant
2.12 + the sysroot dracnet with the wifi CLI) on the NEW hwsim kernel
(bzImage-6.18.65-dracos with CONFIG_MAC80211_HWSIM=y) with two virtual
radios (`mac80211_hwsim.radios=2`), and exercises the real
wpa_supplicant + dracnet wifi path against the daemon's control
interface:

  wifi         hwsim radios appear as wlan0/wlan1; `dracnet wifi status`
               fails before the daemon (no control socket — expected);
               write a wifi profile, `dracnet profile show` reports the
               SSID with the PSK masked; `dracnet wifi genconf` renders
               a wpa_supplicant.conf whose PSK is 64-hex and whose
               passphrase never appears; the REAL wpa_supplicant starts
               on wlan0 with that config (control socket appears);
               `dracnet wifi status` reads the daemon (wpa_state line);
               `dracnet wifi list` shows network 0 `drac-test`;
               `dracnet wifi scan` + `scan-results` complete (no AP in
               range — empty results are correct here); `wpa_cli status`
               / `list_networks` agree; `dracnet wifi disconnect` +
               `connect` re-enable network 0 against the live daemon.

No association happens: with no AP in the simulated medium the
supplicant stays DISCONNECTED/SCANNING, which is the honest result —
the control-interface path, config generation and PSK handling are
what this scenario proves. A real-radio association test is
owner-side debt (plan §12.5).

Usage:
  test-m5-boot.py [--initrd PATH] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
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
poweroff_via_sigterm = m4.phase2.poweroff_via_sigterm
QEMU = m4.phase2.QEMU
KERNEL = m4.phase2.KERNEL
SOCK = m4.phase2.SOCK
HOST_SSH_PORT = m4.HOST_SSH_PORT

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p5m4-6.18.65-dracos.cpio.gz"
)
PHASE5_DIR = os.path.expanduser("~/dracos/build/phase5")

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

PROFILE_NAME = "wifi-test"
SSID = "drac-test"
# Test-only PSK (12 chars, meets the 8-63 profile rule). It lives only
# in this driver + the guest's /etc/dracnet profile for the run; the
# generated wpa_supplicant.conf must contain only its 64-hex PBKDF2
# derivative, never this string.
PSK = "dracos-test-psk"


class WifiGuest(Guest):
    """Guest with QEMU user-net + hwsim virtual radios (2)."""

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append",
            "console=ttyS0 panic=-1 mac80211_hwsim.radios=2",
            "-display", "none",
            "-serial", f"unix:{SOCK},server,nowait",
            "-monitor", "none",
            "-netdev", f"user,id=net0,hostfwd=tcp::{HOST_SSH_PORT}-:22",
            "-device", "virtio-net-pci,netdev=net0",
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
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


def scenario_wifi(guest, chk):
    # 1. The two hwsim radios exist as wireless interfaces.
    run_rc(guest, chk, "ip link show wlan0", "wlan0 exists (hwsim radio 0)")
    run_rc(guest, chk, "ip link show wlan1", "wlan1 exists (hwsim radio 1)")
    run_rc(guest, chk, "test -d /sys/class/net/wlan0/wireless",
           "wlan0 is a wireless interface (sysfs wireless dir)")
    # 2. No daemon yet: status must fail (no control socket), not hang.
    run_rc_fail(guest, chk, "dracnet wifi status wlan0",
                "wifi status fails with no daemon (expected)")
    # 3. Write the wifi profile (single printf line — no heredoc over
    # the serial console, Phase 3 input-window race) and show it.
    prof = (
        f"printf 'interface = wlan0\\nmode = dhcp\\n"
        f"wifi-ssid = {SSID}\\n"
        f"wifi-psk = {PSK}\\n' > /etc/dracnet/{PROFILE_NAME}.conf"
    )
    run_rc(guest, chk, prof, "wifi profile written")
    ok, mark = run_rc(guest, chk, f"dracnet profile show {PROFILE_NAME}",
                      "profile show RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("profile show reports the SSID",
                   f"wifi-ssid: {SSID}" in out)
        chk.record("profile show masks the PSK",
                   "wifi-psk: (set)" in out and PSK not in out)
    # 4. genconf renders the daemon config: PSK as 64-hex, passphrase
    # never in the file.
    ok, mark = run_rc(
        guest, chk,
        f"dracnet wifi genconf {PROFILE_NAME} > /etc/wpa_supplicant.conf",
        "genconf RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("genconf output has no stray stdout",
                   "psk=" not in out)
    # NOTE: these use run_rc, not run_expect — grep -q prints nothing,
    # so RC=0 IS the assertion (matching the echoed command line would
    # make an output-pattern check vacuous).
    run_rc(guest, chk, "grep -q 'ctrl_interface=/var/run/wpa_supplicant' "
           "/etc/wpa_supplicant.conf",
           "generated conf has the ctrl_interface")
    run_rc(guest, chk,
           "grep -E -q 'psk=[0-9a-f]{64}' /etc/wpa_supplicant.conf",
           "generated conf PSK is 64-hex")
    run_rc(guest, chk,
           f"! grep -q '{PSK}' /etc/wpa_supplicant.conf",
           "passphrase never appears in the generated conf")
    run_rc(guest, chk,
           f"grep -q 'ssid=\"{SSID}\"' /etc/wpa_supplicant.conf",
           "generated conf has the SSID")
    # 5. Start the REAL wpa_supplicant on wlan0 with that config.
    # Checked once, by outcome: either this invocation exits 0, or a
    # live control socket proves the daemon is up. The second case is
    # the driver-resend race (send_marked resends after a slow echo,
    # Phase 3 dracsh input-window debt): the duplicate instance exits
    # 255 with "ctrl_iface exists and seems to be in use" while the
    # first instance owns the socket — a live daemon, not a failed
    # start. A stale socket cannot occur on a fresh boot, and the
    # status/list/scan checks below verify the daemon is functional.
    mark = send_marked(
        guest,
        "wpa_supplicant -B -i wlan0 -D nl80211 "
        "-c /etc/wpa_supplicant.conf -f /tmp/wpa.log; echo RC=$?\n")
    started = expect_fresh(guest, r"RC=0\r\n", mark, timeout=60)
    if not started:
        ok2, _ = run_rc(guest, chk,
                         "test -S /var/run/wpa_supplicant/wlan0",
                         "daemon control socket exists after start")
        started = ok2
    chk.record("real wpa_supplicant starts on wlan0", started)
    if not started:
        mark = send_marked(guest, "cat /tmp/wpa.log; echo RC=$?\n")
        expect_fresh(guest, r"RC=0\r\n", mark, timeout=30)
        return
    run_rc(guest, chk, "sleep 2; test -S /var/run/wpa_supplicant/wlan0",
           "daemon control socket appears", timeout=30)
    # 6. dracnet talks to the live daemon via WpaCtrl.
    ok, mark = run_rc(guest, chk, "dracnet wifi status wlan0",
                      "dracnet wifi status RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("status reports a wpa_state",
                   re.search(r"wpa_state=\w+", out) is not None)
        chk.record("status names this interface",
                   "interface=wlan0" in out)
    ok, mark = run_rc(guest, chk, "dracnet wifi list wlan0",
                      "dracnet wifi list RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("list shows network 0 drac-test",
                   re.search(r"^\s*0\s+drac-test", out, re.M) is not None)
    # 7. Scan against the real daemon (no AP in range: empty results
    # are the correct outcome; the scan itself must complete).
    run_rc(guest, chk, "dracnet wifi scan wlan0",
           "dracnet wifi scan RC=0", timeout=60)
    run_rc(guest, chk, "sleep 3; dracnet wifi scan-results wlan0",
           "dracnet wifi scan-results RC=0 (empty: no AP)", timeout=60)
    # 8. Cross-check with the real wpa_cli.
    ok, mark = run_rc(guest, chk, "wpa_cli -i wlan0 status",
                      "wpa_cli status RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("wpa_cli status agrees (wpa_state present)",
                   re.search(r"wpa_state=\w+", out) is not None)
    ok, mark = run_rc(guest, chk, "wpa_cli -i wlan0 list_networks",
                      "wpa_cli list_networks RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("wpa_cli list_networks shows drac-test",
                   SSID in out)
    # 9. disconnect + connect cycle against the live daemon.
    run_rc(guest, chk, "dracnet wifi disconnect wlan0",
           "dracnet wifi disconnect RC=0")
    ok, mark = run_rc(
        guest, chk,
        f"dracnet wifi connect wlan0 {PROFILE_NAME}",
        "dracnet wifi connect RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("connect re-enables network 0 drac-test",
                   f"network 0 '{SSID}' enabled on wlan0" in out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE5_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    log_path = os.path.join(logdir, f"m5-wifi-{stamp}.serial.log")
    print(f"serial log: {log_path}", flush=True)

    for p in (KERNEL, args.initrd):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1

    chk = Check()
    guest = WifiGuest(args.initrd, log_path)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            return 1
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1
        scenario_wifi(guest, chk)
        poweroff(guest, chk)
    finally:
        guest.stop()
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
