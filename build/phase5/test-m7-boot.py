#!/usr/bin/env python3
"""dracOS Phase 5 M7 — gate driver: break-it + power-cut mid-lease.

Boots the p5m6 Core image in QEMU (user-net 10.0.2.0/24, SSH
hostfwd 2222 -> 22) and runs the adversarial scenarios the
per-milestone drivers did not cover:

  breakit        single boot:
    §1 malformed CLI input — bad profile names (including a
       path-traversal name, the M7 traversal fix), bad CIDRs,
       bad ports, https portal URLs, unresolvable hosts, wrong
       argument counts. Every case must fail CLEANLY (non-zero
       exit, error message, no panic, no hang).
    §2 corrupt profiles — ten corrupt /etc/dracnet/eth0.conf
       variants (garbage, no '=', duplicate key, unknown mode,
       bad CIDR, 4 DNS servers, bad interface name, MTU 10,
       short PSK, 33-char SSID) and five corrupt VPN profiles
       (short key, bad base64 char, endpoint without port,
       empty allowed-ips, duplicate key). Each apply/show must
       fail cleanly AND the live DHCP lease must survive the
       failure (parse happens before teardown — a corrupt file
       must never nuke the working network). The good profiles
       are restored afterwards and apply cleanly.
    §3 killed dracnet — a slow portal probe is killed with
       SIGKILL mid-flight (fake server sleeps 20 s before
       answering); a DHCP re-apply loop is killed mid-apply.
       After each kill the interface must hold zero or one
       copy of the lease (never two), and a fresh apply must
       restore exactly one.
    §4 firewall bypass — the default ruleset is inspected
       (input policy drop, exactly one UDP accept line and it
       is the DHCP-reply rule, SSH rate-limited); an attacker
       rule inserted with `nft add rule` must be GONE after a
       `dracnet wall apply` (the M4b flush fix); bad `--tcp`
       values are refused.
    §5 panic sweep — neither serial log may contain a Rust
       panic ("panicked").
  powercut       two boots: boot1 acquires the DHCP lease, then
                 churns `dracnet profile apply eth0` in a loop
                 while the driver SIGKILLs QEMU (power cut, no
                 clean shutdown) — the cut lands mid-lease /
                 mid-apply. Boot2 must re-acquire the lease
                 cleanly: exactly one 10.0.2.15/24, default route,
                 DNS works, resolv.conf correct, offline status
                 says no, clean poweroff. (dracnet keeps no lease
                 file — the lease lives in kernel state only — so
                 the recovery proof is the clean re-acquire.)

Usage:
  test-m7-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes. The full serial logs are saved under --logdir.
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

send_marked = m4.send_marked
send_cmd = m4.send_cmd
expect_fresh = m4.expect_fresh
run_rc = m4.run_rc
run_rc_fail = m4.run_rc_fail
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff
apply_dhcp_profile = m4.apply_dhcp_profile
stop_proc = m4.stop_proc

NetGuest = m4.NetGuest

ETH0_DHCP = (
    "interface = eth0\\nmode = dhcp\\ndns = 10.0.2.3\\n"
)
# 44-char base64 of 32 zero bytes: syntactically valid WireGuard key.
KEY44 = "A" * 43 + "="
# A DIFFERENT valid key for the peer: the fixture must NOT reuse
# KEY44 for peer-public-key — `vpn show` legitimately prints the
# peer public key (labelled `peer`, see vpn.rs `describe()`), so
# aliasing the two keys made "never prints the private key" fail
# whenever the peer line survived the echo filter (M7 gate run 3).
PEER44 = "B" * 43 + "="
VPN_GOOD = (
    "interface = wg0\\n"
    f"private-key = {KEY44}\\n"
    "address = 10.99.0.2/24\\n"
    f"peer-public-key = {PEER44}\\n"
    "endpoint = 10.0.2.2:51899\\n"
    "allowed-ips = 10.99.0.0/24\\n"
    "persistent-keepalive = 25\\n"
)


def write_profile(guest, chk, path, content, name):
    """Write a profile file with one printf (no heredoc over the
    serial console — Phase 3 input-window race)."""
    cmd = f"printf '{content}' > {path}"
    run_rc(guest, chk, cmd, f"write {name} profile")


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


def scenario_malformed_cli(guest, chk):
    cases = [
        ("dracnet profile apply", "profile apply with no name"),
        ("dracnet profile apply 'eth0;id'", "profile apply with ';' in the name"),
        ("dracnet profile apply ../../../etc/dracnet/eth0",
         "profile apply with a traversal name"),
        ("dracnet profile show ../../../etc/dracnet/eth0",
         "profile show with a traversal name"),
        ("dracnet profile show nosuchprofile", "profile show of a missing profile"),
        ("dracnet dns", "dns with no name"),
        ("dracnet dns 'bad_name!'", "dns with an invalid name"),
        ("dracnet portal https://example.com/", "portal refuses https"),
        ("dracnet portal http://", "portal with no host"),
        ("dracnet portal http://10.0.2.2:1/", "portal to a dead port"),
        ("dracnet time query notahost.invalid:123",
         "time query to an unresolvable host"),
        ("dracnet wifi connect", "wifi connect with no args"),
        ("dracnet link set eth0 sideways", "link set with a bad state"),
        ("dracnet addr add eth0 999.1.1.1/24", "addr add with a bad IP"),
        ("dracnet route add 999.999.0.0/24", "route add with a bad CIDR"),
        ("dracnet wall show --tcp 99999", "wall show with a port > 65535"),
        ("dracnet wall show --tcp abc", "wall show with a non-numeric port"),
        ("dracnet offline maybe", "offline with a bad argument"),
        ("dracnet vpn show ../../../etc/dracnet/vpn/test",
         "vpn show with a traversal name"),
        ("dracnet vpn genconf ../../../etc/dracnet/vpn/test",
         "vpn genconf with a traversal name"),
    ]
    for cmd, label in cases:
        run_rc_fail(guest, chk, cmd, f"malformed: {label} RC!=0")


CORRUPT_PROFILES = [
    ("garbage text", "this is not a profile at all\\njust words\\n"),
    ("no '='", "interface eth0\\nmode dhcp\\n"),
    ("duplicate key",
     "interface = eth0\\ninterface = eth0\\nmode = dhcp\\n"),
    ("unknown mode", "interface = eth0\\nmode = banana\\n"),
    ("bad CIDR",
     "interface = eth0\\nmode = static\\naddress = 999.1.1.1/24\\n"),
    ("four DNS servers",
     "interface = eth0\\nmode = dhcp\\n"
     "dns = 1.1.1.1, 8.8.8.8, 9.9.9.9, 10.0.2.3\\n"),
    ("bad interface name", "interface = ../etc/passwd\\nmode = dhcp\\n"),
    ("MTU 10", "interface = eth0\\nmode = dhcp\\nmtu = 10\\n"),
    ("short PSK",
     "interface = eth0\\nmode = dhcp\\nwifi-ssid = home\\nwifi-psk = short\\n"),
    ("33-char SSID",
     "interface = eth0\\nmode = dhcp\\nwifi-ssid = " + "s" * 33 + "\\n"),
]

CORRUPT_VPN = [
    ("short key",
     "interface = wg0\\nprivate-key = " + "A" * 43 + "\\n"
     "address = 10.99.0.2/24\\npeer-public-key = " + KEY44 + "\\n"
     "endpoint = 10.0.2.2:51899\\nallowed-ips = 10.99.0.0/24\\n"),
    ("bad base64 char",
     "interface = wg0\\nprivate-key = " + "A" * 10 + "!" + "A" * 33 + "\\n"
     "address = 10.99.0.2/24\\npeer-public-key = " + KEY44 + "\\n"
     "endpoint = 10.0.2.2:51899\\nallowed-ips = 10.99.0.0/24\\n"),
    ("endpoint without port",
     "interface = wg0\\nprivate-key = " + KEY44 + "\\n"
     "address = 10.99.0.2/24\\npeer-public-key = " + KEY44 + "\\n"
     "endpoint = 10.0.2.2\\nallowed-ips = 10.99.0.0/24\\n"),
    ("empty allowed-ips",
     "interface = wg0\\nprivate-key = " + KEY44 + "\\n"
     "address = 10.99.0.2/24\\npeer-public-key = " + KEY44 + "\\n"
     "endpoint = 10.0.2.2:51899\\nallowed-ips = \\n"),
    ("duplicate key",
     "interface = wg0\\nprivate-key = " + KEY44 + "\\nprivate-key = " + KEY44 + "\\n"
     "address = 10.99.0.2/24\\npeer-public-key = " + KEY44 + "\\n"
     "endpoint = 10.0.2.2:51899\\nallowed-ips = 10.99.0.0/24\\n"),
]


def scenario_corrupt_profiles(guest, chk):
    # A good lease first: every corrupt apply must fail WITHOUT
    # tearing it down (parse runs before teardown).
    apply_dhcp_profile(guest, chk)
    for label, content in CORRUPT_PROFILES:
        write_profile(guest, chk, "/etc/dracnet/eth0.conf", content,
                      f"corrupt ({label})")
        run_rc_fail(guest, chk, "dracnet profile apply eth0",
                    f"corrupt profile ({label}) apply RC!=0")
        run_rc(guest, chk, "dracnet addr | grep 10.0.2.15/24",
               f"lease survives corrupt profile ({label})")
    # Restore the good profile and prove the system recovers.
    write_profile(guest, chk, "/etc/dracnet/eth0.conf", ETH0_DHCP,
                  "restored dhcp eth0")
    apply_dhcp_profile(guest, chk)

    # Corrupt VPN profiles: show must fail; a good one must show
    # the interface and never the private key.
    for label, content in CORRUPT_VPN:
        write_profile(guest, chk, "/etc/dracnet/vpn/bad.conf", content,
                      f"corrupt vpn ({label})")
        run_rc_fail(guest, chk, "dracnet vpn show bad",
                    f"corrupt vpn ({label}) show RC!=0")
        run_rc_fail(guest, chk, "dracnet vpn up bad",
                    f"corrupt vpn ({label}) up RC!=0")
    write_profile(guest, chk, "/etc/dracnet/vpn/good.conf", VPN_GOOD,
                  "good vpn")
    ok, mark = run_rc(guest, chk, "dracnet vpn show good",
                      "good vpn show RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("good vpn show prints interface wg0", "wg0" in out)
        real = "\n".join(l for l in out.split("\n") if "\x1b[K" not in l)
        chk.record("good vpn show never prints the private key",
                   KEY44 not in real)
        # The peer public key IS shown (labelled `peer`); asserting
        # it appears proves the check above is distinguishing the
        # two keys rather than the output being empty.
        chk.record("good vpn show prints the peer public key",
                   PEER44 in real)


def scenario_killed_dracnet(guest, chk):
    # (a) Kill a portal probe mid-flight: the fake server sleeps
    # 20 s before answering, the driver kills dracnet at ~2 s.
    port = 18080 + (os.getpid() % 150)
    proc = subprocess.Popen(
        [sys.executable, PORTAL_SERVER, str(port), "slow"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    time.sleep(0.5)
    if proc.poll() is not None:
        chk.record("slow portal server starts", False, "exited at once")
        return
    try:
        cmd = (
            "bash -c 'dracnet portal http://10.0.2.2:" + str(port) + "/ "
            ">/tmp/slow.out 2>&1 & echo $! > /tmp/ppid; sleep 2; "
            "kill -9 $(cat /tmp/ppid) 2>/dev/null; sleep 1; "
            "test ! -s /tmp/slow.out; echo KILL_OK=$?'"
        )
        ok, mark = run_rc(guest, chk, cmd, "kill -9 of a slow portal probe")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("killed probe produced no output",
                       "KILL_OK=0" in out)
    finally:
        proc.kill()
        proc.wait()
    # The network still works after the kill.
    run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
           "DNS works after killing dracnet")
    # (b) Kill a DHCP re-apply loop mid-apply: the lease must end
    # up zero or one times, never duplicated, and a fresh apply
    # must restore exactly one.
    # NOTE (M7 gate run 2): `pkill -9 -f "profile apply eth0"` must NOT
    # be used here — pkill -f matches the FULL command line, and the
    # outer `bash -c` argv contains the script text itself (both the
    # literal `profile apply eth0` and the for-loop body), so pkill
    # SIGKILLed its own shell: the serial log shows RC=137 and
    # CHURN_KILLED never printed. `-x dracnet` matches only the
    # process NAME, so it kills the in-flight apply child without
    # matching the bash running this compound command.
    cmd = (
        "bash -c 'for i in 1 2 3 4 5 6 7 8; do "
        "dracnet profile apply eth0 >/dev/null 2>&1; sleep 0.2; done "
        "& echo $! > /tmp/churn.pid; sleep 1; "
        "kill -9 $(cat /tmp/churn.pid) 2>/dev/null; "
        "pkill -9 -x dracnet 2>/dev/null; sleep 1; "
        "echo CHURN_KILLED'"
    )
    run_rc(guest, chk, cmd, "kill -9 of a DHCP re-apply loop")
    run_rc(guest, chk,
           "bash -c 'test $(dracnet addr | grep -c \"10.0.2.15/24\") -le 1'",
           "lease at most once after the kill (never duplicated)")
    apply_dhcp_profile(guest, chk)
    run_rc(guest, chk,
           "bash -c 'test $(dracnet addr | grep -c \"10.0.2.15/24\") -eq 1'",
           "lease exactly once after a fresh apply")


def scenario_firewall_bypass(guest, chk):
    run_rc(guest, chk, "dracnet wall apply", "dracnet wall apply RC=0")
    run_rc(guest, chk,
           "nft list ruleset | grep -q 'table inet dracwall'",
           "ruleset has the dracwall table")
    run_rc(guest, chk,
           "nft list ruleset | grep -q 'policy drop'",
           "input chain policy is drop")
    run_rc(guest, chk,
           "nft list ruleset | grep -q 'udp sport 67 udp dport 68 accept'",
           "DHCP-reply rule present (narrow: sport 67 -> dport 68)")
    run_rc(guest, chk,
           "bash -c 'test $(nft list ruleset | grep -c \"udp .* accept\") -eq 1'",
           "exactly one UDP accept line (the DHCP rule, nothing broad)")
    # NOTE (M7 gate run 1): nft lists a limit rule with its implicit
    # burst — `limit rate 5/minute burst 5 packets accept` — so the
    # rendered string `... 5/minute accept` never appears verbatim
    # in `nft list` output. Match up to the rate, not the verdict.
    run_rc(guest, chk,
           "nft list ruleset | grep -q "
           "'tcp dport 22 ct state new limit rate 5/minute'",
           "SSH is rate-limited to 5/minute")
    # An attacker rule inserted directly must not survive a re-apply
    # (the M4b flush fix): apply restores the closed ruleset.
    run_rc(guest, chk,
           "nft add rule inet dracwall input tcp dport 31337 accept",
           "attacker inserts a dport 31337 hole")
    run_rc(guest, chk,
           "nft list ruleset | grep -q 31337",
           "hole is present before re-apply")
    run_rc(guest, chk, "dracnet wall apply",
           "dracnet wall apply again RC=0")
    run_rc(guest, chk,
           "! nft list ruleset | grep -q 31337",
           "re-apply flushes the attacker hole")
    # A widened config still keeps the DHCP rule and the SSH limit.
    # NOTE (M7 gate run 1): `--tcp` REPLACES the allow list (M4:
    # `wall apply --tcp 80` must block SSH), so 22 has to be named
    # explicitly to keep SSH — `--tcp 80` alone drops it by design.
    ok, mark = run_rc(guest, chk, "dracnet wall show --tcp 22,80",
                      "wall show --tcp 22,80 RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("widened ruleset still has the DHCP rule",
                   "udp sport 67 udp dport 68 accept" in out)
        chk.record("widened ruleset still rate-limits SSH",
                   "tcp dport 22 ct state new limit rate 5/minute accept" in out)
        chk.record("widened ruleset opens TCP 80",
                   "tcp dport { 80 } accept" in out)
    run_rc(guest, chk, "dracnet wall apply",
           "restore the default wall RC=0")


def scenario_breakit(guest, chk, log_path):
    scenario_malformed_cli(guest, chk)
    scenario_corrupt_profiles(guest, chk)
    scenario_killed_dracnet(guest, chk)
    scenario_firewall_bypass(guest, chk)
    poweroff(guest, chk)
    # Panic sweep runs in main(), after stop() closes the log.


def scenario_powercut_boot1(guest, chk):
    apply_dhcp_profile(guest, chk)
    # Churn re-applies in the background; the driver SIGKILLs QEMU
    # ~1.5 s in, so the cut lands mid-lease / mid-apply.
    send_cmd(guest,
             "bash -c 'while true; do dracnet profile apply eth0 "
             ">/dev/null 2>&1; sleep 0.2; done' >/dev/null 2>&1 &\n")
    time.sleep(1.5)
    guest.proc.kill()  # power cut: SIGKILL, no clean shutdown
    rc = guest.wait_exit(timeout=10)
    chk.record("QEMU killed by SIGKILL (power cut)", rc == -9,
               f"exit={rc}")


def scenario_powercut_boot2(guest, chk, log_path):
    apply_dhcp_profile(guest, chk)
    run_rc(guest, chk,
           "bash -c 'test $(dracnet addr | grep -c \"10.0.2.15/24\") -eq 1'",
           "lease exactly once after the power cut")
    run_rc(guest, chk, "dracnet route | grep 'default.*10.0.2.2'",
           "default route back after the power cut")
    run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
           "DNS works after the power cut")
    run_rc(guest, chk, "grep -q 'nameserver 10.0.2.3' /etc/resolv.conf",
           "resolv.conf regenerated after the power cut")
    ok, mark = run_rc(guest, chk, "dracnet offline status",
                      "offline status RC=0 after the power cut")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("offline status says offline no after the cut",
                   "offline: no" in out)
    poweroff(guest, chk)
    # Panic sweep runs in main(), after stop() closes the log.


def run_one(initrd, logdir, stamp, tag, scenario_fn, guest_cls, kill=False):
    """Boot one guest, run scenario_fn, return (Check, log_path)."""
    log_path = os.path.join(logdir, f"m7-{tag}-{stamp}.serial.log")
    print(f"serial log: {log_path}", flush=True)
    chk = Check()
    guest = guest_cls(initrd, log_path)
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            return chk, log_path
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return chk, log_path
        if kill:
            scenario_fn(guest, chk)
        else:
            scenario_fn(guest, chk, log_path)
    finally:
        guest.stop()
    return chk, log_path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="breakit",
                    choices=["breakit", "powercut"])
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE5_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")

    for p in (KERNEL, args.initrd, PORTAL_SERVER):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1

    if args.scenario == "breakit":
        chk, log_path = run_one(
            args.initrd, logdir, stamp, "breakit",
            scenario_breakit, NetGuest)
        # The panic sweep runs after stop(), against the closed log.
        check_no_panic(log_path, chk, "no Rust panic in the breakit log")
        ok = chk.summary()
    else:
        chk1, log1 = run_one(
            args.initrd, logdir, stamp, "powercut-boot1",
            scenario_powercut_boot1, NetGuest, kill=True)
        check_no_panic(log1, chk1, "no Rust panic in the powercut boot1 log")
        ok1 = chk1.summary()
        chk2, log2 = run_one(
            args.initrd, logdir, stamp, "powercut-boot2",
            scenario_powercut_boot2, NetGuest)
        check_no_panic(log2, chk2, "no Rust panic in the powercut boot2 log")
        ok2 = chk2.summary()
        ok = ok1 and ok2

    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}",
          flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
