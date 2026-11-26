#!/usr/bin/env python3
"""dracOS Phase 5 M6 — QEMU integration test for VPN + profiles +
captive-portal detection + offline mode.

Boots the p5m6 Core image (M4c base + sysroot dracnet with the M6b
offline/profile-switching code + M3 network tools) in QEMU with
user-net (10.0.2.0/24: guest .15, gateway .2, DNS .3) and an SSH
hostfwd (host 2222 -> guest 22), and exercises the M6 surface over
the serial console plus the host side (fake portal servers, wgtest):

  dhcp       `dracnet profile apply eth0` gets 10.0.2.15/24 via the
             QEMU DHCP server; `dracnet dns example.com` resolves.
  switch     overwrite /etc/dracnet/eth0.conf with a static profile
             and re-apply: the DHCP address must be GONE and the
             static address present (teardown-first apply, M6b);
             restore the DHCP profile and re-apply: 10.0.2.15 back.
  portal     `dracnet portal` against host fake-portal-server
             instances (guest reaches the host at 10.0.2.2, the
             same slirp path the M4 SNTP test proved): 204 -> online
             exit 0; 302 redirect -> portal exit 1; 200 without the
             expected marker -> portal exit 1; 200 with marker ->
             online exit 0; dead port -> offline exit 1.
  vpn        host wgtest interface (10.99.0.1/24, sudo) + guest
             /etc/dracnet/vpn/test.conf written at runtime with
             per-run keys; `dracnet vpn show` prints the interface
             and never the private key; `dracnet vpn up test`
             brings wg0 up with 10.99.0.2/24 + route; a TCP banner
             read from the host sshd (10.99.0.1:22) crosses the
             tunnel; host `wg show` confirms a handshake; `dracnet
             vpn status` shows wg0. wg0 is LEFT UP for the offline
             scenario.
  offline    `dracnet wall apply` (default ruleset); `dracnet
             offline on` deletes wg0 and takes eth0 down while the
             nft ruleset stays installed (`offline status` says
             offline yes + firewall up; a portal probe now reports
             offline); `dracnet offline off` re-applies the DHCP
             profile (10.0.2.15 back, DNS works) while wg0 stays
             down (VPN returns only on explicit `vpn up`); `vpn up`
             again brings wg0 back; `vpn down wg0` deletes it.

Usage:
  test-m6-boot.py [--initrd PATH] [--logdir DIR]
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
    "~/dracos/images/x86_64/initramfs-p5m6-6.18.65-dracos.cpio.gz"
)
PHASE5_DIR = os.path.expanduser("~/dracos/build/phase5")
PORTAL_SERVER = os.path.join(PHASE5_DIR, "fake-portal-server.py")
WG_HOST_ADDR = m4.WG_HOST_ADDR
WG_GUEST_ADDR = m4.WG_GUEST_ADDR
WG_LISTEN_PORT = m4.WG_LISTEN_PORT

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff
apply_dhcp_profile = m4.apply_dhcp_profile
wg_host_setup = m4.wg_host_setup
wg_host_teardown = m4.wg_host_teardown
stop_proc = m4.stop_proc

NetGuest = m4.NetGuest

ETH0_DHCP = (
    "interface = eth0\\nmode = dhcp\\ndns = 10.0.2.3\\n"
)
ETH0_STATIC = (
    "interface = eth0\\nmode = static\\n"
    "address = 10.0.2.99/24\\ngateway = 10.0.2.2\\ndns = 10.0.2.3\\n"
)


def write_profile(guest, chk, path, content, name):
    """Write a profile file with one printf (no heredoc over the
    serial console — Phase 3 input-window race)."""
    cmd = f"printf '{content}' > {path}"
    run_rc(guest, chk, cmd, f"write {name} profile")


def scenario_dhcp(guest, chk):
    apply_dhcp_profile(guest, chk)
    run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
           "dns resolves example.com via 10.0.2.3")


def scenario_switch(guest, chk):
    # Static over DHCP: teardown-first apply must drop the lease.
    write_profile(guest, chk, "/etc/dracnet/eth0.conf", ETH0_STATIC,
                  "static eth0")
    ok, mark = run_rc(guest, chk, "dracnet profile apply eth0",
                      "profile apply eth0 (static) RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("static apply reports 10.0.2.99/24",
                   "10.0.2.99/24" in out)
    run_rc(guest, chk, "dracnet addr | grep 10.0.2.99/24",
           "addr shows 10.0.2.99/24 after static apply")
    run_rc(guest, chk, "! dracnet addr | grep -q 10.0.2.15/24",
           "DHCP address gone after static apply (teardown-first)")
    run_rc(guest, chk, "dracnet route | grep 'default.*10.0.2.2'",
           "route still default via 10.0.2.2 after static apply")
    # Back to DHCP: the static address must go, the lease returns.
    write_profile(guest, chk, "/etc/dracnet/eth0.conf", ETH0_DHCP,
                  "dhcp eth0")
    apply_dhcp_profile(guest, chk)
    run_rc(guest, chk, "! dracnet addr | grep -q 10.0.2.99/24",
           "static address gone after DHCP re-apply")


def portal_case(guest, chk, mode, extra, want_rc, want_verdict, label):
    """One fake-portal-server instance on the host (127.0.0.1), probed
    by the guest at 10.0.2.2 (slirp host alias — the M4 SNTP path)."""
    port = 18080 + (os.getpid() % 150)
    proc = subprocess.Popen(
        [sys.executable, PORTAL_SERVER, str(port), mode],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    time.sleep(0.5)
    if proc.poll() is not None:
        chk.record(label, False, "portal server exited at once")
        return
    try:
        url = f"http://10.0.2.2:{port}/"
        cmd = f"dracnet portal {url} {extra}".rstrip()
        if want_rc == 0:
            ok, mark = run_rc(guest, chk, cmd, f"{label} RC=0")
        else:
            ok, mark = run_rc_fail(guest, chk, cmd, f"{label} RC!=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record(f"{label} verdict {want_verdict}",
                       f"verdict: {want_verdict}" in out)
    finally:
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def scenario_portal(guest, chk):
    portal_case(guest, chk, "204", "", 0, "online", "portal 204 -> online")
    portal_case(guest, chk, "redirect", "", 1, "portal",
                "portal 302 redirect -> portal")
    portal_case(guest, chk, "login200", "--expect Success", 1, "portal",
                "portal 200 without marker -> portal")
    portal_case(guest, chk, "ok200", "--expect Success", 0, "online",
                "portal 200 with marker -> online")
    # Dead port: no server listening — the probe must fail offline.
    port = 19000 + (os.getpid() % 500)
    ok, mark = run_rc_fail(
        guest, chk, f"dracnet portal http://10.0.2.2:{port}/",
        "portal dead port RC!=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("portal dead port verdict offline",
                   "verdict: offline" in out)


def scenario_vpn(guest, chk):
    host_pub, guest_priv = wg_host_setup()
    try:
        # The VPN profile is written at runtime: keys are per-run.
        # Base64 chars (+/=) are safe inside single quotes.
        prof = (
            "interface = wg0\\n"
            f"private-key = {guest_priv}\\n"
            "address = 10.99.0.2/24\\n"
            f"peer-public-key = {host_pub}\\n"
            f"endpoint = 10.0.2.2:{WG_LISTEN_PORT}\\n"
            "allowed-ips = 10.99.0.0/24\\n"
            "persistent-keepalive = 25\\n"
        )
        write_profile(guest, chk, "/etc/dracnet/vpn/test.conf", prof,
                      "vpn test")
        ok, mark = run_rc(guest, chk, "dracnet vpn show test",
                          "vpn show test RC=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("vpn show prints interface wg0",
                       "wg0" in out)
            # The key-absence check must run on REAL output only:
            # dracsh re-renders the input line per keystroke, so the
            # profile-write printf echo (which contains the key)
            # keeps streaming in AFTER this command's mark when the
            # line is long — raw buf[mark:] then "contains" the key
            # even though `vpn show` never printed it (M6 run 1
            # false positive: 430 key occurrences, all in printf
            # echo re-renders, none in the show output). Echo
            # re-renders all carry ESC[K; real output lines don't.
            real = "\n".join(
                l for l in out.split("\n") if "\x1b[K" not in l)
            chk.record("vpn show never prints the private key",
                       guest_priv not in real)
        ok, mark = run_rc(guest, chk, "dracnet vpn up test",
                          "vpn up test RC=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("vpn up reports wg0 up",
                       "vpn: wg0 up" in out)
        run_rc(guest, chk, "ip link show wg0 | grep -q 'wg0.*UP'",
               "wg0 link is UP")
        run_rc(guest, chk, "dracnet addr | grep 10.99.0.2/24",
               "wg0 has 10.99.0.2/24")
        run_rc(guest, chk, "dracnet route | grep 10.99.0.0/24",
               "route 10.99.0.0/24 via wg0")
        ok, mark = run_rc(guest, chk, "wg show wg0", "wg show wg0 RC=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("wg show wg0 sees the host peer",
                       host_pub in out)
        # Traffic through the tunnel: TCP to the host sshd over wgtest
        # (same proof as M4 — the host UFW rejects non-SSH input on
        # wgtest, so TCP/22 is the tunnel-traffic check).
        probe = ("bash -c 'exec 3<>/dev/tcp/10.99.0.1/22; "
                 "IFS= read -r -t 5 banner <&3; echo BANNER=$banner; "
                 "exec 3>&-'")
        ok, mark = run_rc(guest, chk, probe,
                          "TCP banner crosses the WireGuard tunnel")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("tunnel banner is the host sshd",
                       "BANNER=SSH-2.0" in out)
        r = subprocess.run(
            ["sudo", "-n", "wg", "show", "wgtest", "latest-handshakes"],
            capture_output=True, text=True, timeout=15)
        hands = re.findall(r"\d+", r.stdout)
        chk.record("host wgtest saw a handshake",
                   r.returncode == 0 and any(int(h) > 0 for h in hands),
                   f"rc={r.returncode} out={r.stdout.strip()!r}")
        ok, mark = run_rc(guest, chk, "dracnet vpn status wg0",
                          "vpn status wg0 RC=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("vpn status shows interface wg0",
                       "interface: wg0" in out)
    finally:
        wg_host_teardown()


def scenario_offline(guest, chk):
    # Firewall first: offline must NOT drop it.
    ok, mark = run_rc(guest, chk, "dracnet wall apply",
                      "dracnet wall apply RC=0")
    ok, mark = run_rc(guest, chk, "nft list ruleset",
                      "nft list ruleset RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("nft ruleset has dracwall table",
                   "table inet dracwall" in out)
    # wg0 is still up from the VPN scenario: offline must delete it.
    ok, mark = run_rc(guest, chk, "dracnet offline on",
                      "offline on RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("offline on deletes the wg0 tunnel",
                   "vpn wg0 down (interface deleted)" in out)
        chk.record("offline on reports all interfaces down",
                   "offline: all interfaces down" in out)
        chk.record("offline on keeps the firewall up",
                   "firewall: up (dracwall rules present)" in out)
    run_rc_fail(guest, chk, "ip link show wg0",
                "wg0 gone after offline on")
    run_rc(guest, chk, "ip link show eth0 | grep -q 'state DOWN'",
           "eth0 DOWN after offline on")
    ok, mark = run_rc(guest, chk, "dracnet offline status",
                      "offline status RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("offline status says offline yes",
                   "offline: yes" in out)
        chk.record("offline status keeps firewall up",
                   "firewall: up (dracwall rules present)" in out)
    ok, mark = run_rc(guest, chk, "nft list ruleset",
                      "nft list ruleset still RC=0 while offline")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("dracwall table still installed while offline",
                   "table inet dracwall" in out)
    # No network at all: a portal probe must now fail offline.
    port = 18080 + (os.getpid() % 150)
    proc = subprocess.Popen(
        [sys.executable, PORTAL_SERVER, str(port), "204"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    time.sleep(0.5)
    try:
        ok, mark = run_rc_fail(
            guest, chk, f"dracnet portal http://10.0.2.2:{port}/",
            "portal probe while offline RC!=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("portal probe while offline verdict offline",
                       "verdict: offline" in out)
    finally:
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    # Restore: DHCP comes back, the VPN tunnel does NOT.
    ok, mark = run_rc(guest, chk, "dracnet offline off",
                      "offline off RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("offline off reports network restored",
                   "offline: off" in out)
        chk.record("offline off says VPN stays down until vpn up",
                   "VPN tunnels stay down until vpn up" in out)
    run_rc(guest, chk, "dracnet addr | grep 10.0.2.15/24",
           "DHCP address back after offline off")
    run_rc_fail(guest, chk, "ip link show wg0",
                "wg0 still down after offline off (VPN stays down)")
    ok, mark = run_rc(guest, chk, "dracnet offline status",
                      "offline status after off RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("offline status says offline no after off",
                   "offline: no" in out)
    run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
           "DNS works again after offline off")
    # The tunnel returns only on an explicit vpn up.
    run_rc(guest, chk, "dracnet vpn up test",
           "vpn up test after offline off RC=0")
    run_rc(guest, chk, "ip link show wg0 | grep -q 'wg0.*UP'",
           "wg0 UP again after explicit vpn up")
    run_rc(guest, chk, "dracnet vpn down wg0",
           "vpn down wg0 RC=0")
    run_rc_fail(guest, chk, "ip link show wg0",
                "wg0 gone after vpn down")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE5_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    log_path = os.path.join(logdir, f"m6-{stamp}.serial.log")
    print(f"serial log: {log_path}", flush=True)

    for p in (KERNEL, args.initrd, PORTAL_SERVER):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1

    chk = Check()
    guest = NetGuest(args.initrd, log_path)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            return 1
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1
        scenario_dhcp(guest, chk)
        scenario_switch(guest, chk)
        scenario_portal(guest, chk)
        scenario_vpn(guest, chk)
        scenario_offline(guest, chk)
        poweroff(guest, chk)
    finally:
        guest.stop()
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
