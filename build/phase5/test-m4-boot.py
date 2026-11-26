#!/usr/bin/env python3
"""dracOS Phase 5 M4 — QEMU integration test for networking.

Boots the p5m4 Core image (M4c base + sysroot dracinit with the
/dev/pts mount + sysroot dracnet + M3 network tools) in QEMU with
user-net (10.0.2.0/24: guest .15, gateway .2, DNS .3) and an SSH
hostfwd (host 2222 -> guest 22), and exercises the network stack
over the serial console plus the host side (ssh client, WireGuard).

Scenarios (each boots the image fresh):
  dhcp-dns     dracinit mounts /dev/pts (devpts); /dev/ptmx exists;
               `dracnet profile apply eth0` gets 10.0.2.15/24 via
               the QEMU DHCP server, default via 10.0.2.2, DNS
               10.0.2.3, lease seconds; addr/route/resolv.conf agree;
               `dracnet dns example.com 10.0.2.3` and bare `dracnet
               dns example.com` (resolv.conf default) resolve.
  wall         `dracnet wall show` renders the default-deny ruleset;
               `dracnet wall apply` installs it (`nft list ruleset`
               shows it); dropbear on :22; host SSH in works with the
               default wall (SSH allowed); `wall apply --tcp 80`
               (SSH not allowed) makes host SSH fail; outbound DNS
               still works; loopback SSH from the guest itself
               (dbclient to 127.0.0.1 with the test key) still works.
  ssh          dropbear on :22; host ssh as root (uid 0) and as drac
               (uid 1000) via the 2222 hostfwd, key auth, BatchMode.
  wireguard    host wgtest interface (10.99.0.1/24, sudo) + guest wg0
               (10.99.0.2/24) with keys generated on the host; peer
               handshake happens; a TCP banner read from the host
               sshd (10.99.0.1:22) crosses the tunnel — the original
               SNTP-over-tunnel check is impossible on this host: the
               VPS UFW rejects all non-SSH input on wgtest (host pcap
               2026-11-26: request arrives decrypted, host answers
               ICMP admin-prohibited), so the tunnel is proven with
               TCP/22 instead; host `wg show` confirms a handshake.
  sntp         host test NTP server (+3600 s, UDP 1123): `dracnet
               time query 10.0.2.2:1123` reports offset ~+3600 s;
               `dracnet time set` moves the guest clock ~+3600 s
               (guest `date -u +%s` vs host time).

The host test NTP server (build/phase5/ntp-test-server.py) and the
host WireGuard interface are started/stopped by the driver; the
server runs unprivileged (port 1123), the wg interface needs sudo.

Usage:
  test-m4-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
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

PHASE2 = os.path.expanduser("~/dracos/build/phase2/test-core-boot.py")
spec = importlib.util.spec_from_file_location("phase2_driver", PHASE2)
phase2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(phase2)
Guest = phase2.Guest
Check = phase2.Check
login_as = phase2.login_as
poweroff_via_sigterm = phase2.poweroff_via_sigterm
QEMU = phase2.QEMU
KERNEL = phase2.KERNEL
SOCK = phase2.SOCK

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p5m4-6.18.65-dracos.cpio.gz"
)
PHASE5_DIR = os.path.expanduser("~/dracos/build/phase5")
NTP_SERVER = os.path.join(PHASE5_DIR, "ntp-test-server.py")
SSH_KEY = os.path.join(PHASE5_DIR, "ssh-test-key")
HOST_SSH_PORT = 2222
NTP_PORT = 1123
NTP_OFFSET = 3600.0
WG_HOST_ADDR = "10.99.0.1"
WG_GUEST_ADDR = "10.99.0.2"
WG_LISTEN_PORT = 51899


class NetGuest(Guest):
    """Guest with QEMU user-net + SSH hostfwd (host 2222 -> guest 22)."""

    def start(self):
        if os.path.exists(SOCK):
            os.unlink(SOCK)
        cmd = [
            QEMU, "-m", "512",
            "-kernel", KERNEL,
            "-initrd", self.initrd,
            "-append", "console=ttyS0 panic=-1",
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


def wait_prompt(guest, timeout=10):
    """Wait until the shell is quiescent at a fresh prompt (see
    Phase 4 test-m6-boot.py: sending before dracsh re-enters read()
    drops the line)."""
    end = time.time() + timeout
    while time.time() < end:
        guest._drain()
        tail = guest.buf[-40:].decode(errors="replace")
        if tail.endswith("dracos# ") or tail.endswith("dracos$ "):
            return True
        time.sleep(0.2)
        guest._pump(0.2)
    return False


def send_marked(guest, text):
    """Wait for the prompt, send one command line, return the buffer
    mark before it was sent. Verifies the echo arrived (dracsh
    input-window race, Phase 3 debt) and resends once if not."""
    wait_prompt(guest)
    mark = len(guest.buf)
    guest.send(text)
    tail = text.rstrip("\n")[-25:]
    # dracsh echoes char-by-char and re-renders the line per keystroke,
    # so a ~100-char command needs well over 3 s for its echo to land;
    # the old 3 s window fired a duplicate resend on nearly every long
    # command (M5 run 3: the wpa_supplicant start ran twice, the second
    # instance failing 255 on the live control socket). 10 s still
    # resends promptly when the echo is genuinely lost to the
    # input-window race.
    end = time.time() + 10
    while time.time() < end:
        guest._drain()
        if tail.encode() in guest.buf[mark:]:
            return mark
        time.sleep(0.2)
        guest._pump(0.2)
    print("send_cmd: echo missing, resending once", flush=True)
    wait_prompt(guest)
    mark = len(guest.buf)
    guest.send(text)
    return mark


def send_cmd(guest, text):
    send_marked(guest, text)


def expect_fresh(guest, pattern, mark, timeout=30):
    """Wait until regex `pattern` appears AFTER `mark` (stale output
    from an earlier command must never match — Phase 4 M6 lesson)."""
    rx = re.compile(pattern.encode())
    end = time.time() + timeout
    while time.time() < end:
        if rx.search(guest.buf[mark:]):
            return True
        if guest.proc.poll() is not None and not guest._drain():
            return bool(rx.search(guest.buf[mark:]))
        guest._pump(0.2)
    return bool(rx.search(guest.buf[mark:]))


def run_rc(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for RC=0 in its own output."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=0\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


def run_rc_fail(guest, chk, cmd, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for a NON-zero RC."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=[1-9][0-9]*\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


def poweroff(guest, chk):
    wait_prompt(guest)
    poweroff_via_sigterm(guest, chk)


def boot_and_login_root(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "root", password="dracos",
                    shell_marker="ROOT_OK"):
        return False
    send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")
    return True


def apply_dhcp_profile(guest, chk):
    """`dracnet profile apply eth0` — the QEMU user-net DHCP lease."""
    mark = send_marked(guest, "dracnet profile apply eth0; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=0\r\n", mark, timeout=60)
    chk.record("profile apply eth0 RC=0", ok)
    if not ok:
        return False
    out = guest.buf[mark:].decode(errors="replace")
    chk.record("dhcp lease 10.0.2.15/24",
               "dhcp eth0 10.0.2.15/24" in out)
    chk.record("default via 10.0.2.2",
               "default via 10.0.2.2 dev eth0" in out)
    chk.record("dns 10.0.2.3", "dns: 10.0.2.3" in out)
    chk.record("lease seconds reported",
               re.search(r"lease \d+s", out) is not None)
    ok, mark = run_rc(guest, chk, "dracnet addr | grep 10.0.2.15/24",
                      "addr shows 10.0.2.15/24")
    run_rc(guest, chk, "dracnet route | grep 'default.*10.0.2.2'",
           "route shows default via 10.0.2.2")
    ok, mark = run_rc(guest, chk, "grep -q 'nameserver 10.0.2.3' /etc/resolv.conf",
                      "resolv.conf has nameserver 10.0.2.3")
    return True


def start_ntp_server():
    """Start the host test NTP server (+3600 s, UDP 1123)."""
    proc = subprocess.Popen(
        [sys.executable, NTP_SERVER, str(NTP_PORT), str(NTP_OFFSET)],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    time.sleep(0.5)
    if proc.poll() is not None:
        raise RuntimeError("ntp test server exited at once")
    print(f"ntp test server started (pid {proc.pid})", flush=True)
    return proc


def stop_proc(proc, name):
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
    print(f"{name} stopped", flush=True)


def ssh_from_host(user, remote_cmd, timeout=30):
    """One ssh to the guest via the 2222 hostfwd, key auth."""
    return subprocess.run(
        ["ssh", "-i", SSH_KEY, "-p", str(HOST_SSH_PORT),
         "-o", "StrictHostKeyChecking=no",
         "-o", "UserKnownHostsFile=/dev/null",
         "-o", "BatchMode=yes",
         "-o", "ConnectTimeout=8",
         f"{user}@127.0.0.1", remote_cmd],
        capture_output=True, text=True, timeout=timeout,
    )


def start_dropbear(guest, chk):
    """dropbear on :22 (host keys are in the image)."""
    ok, _ = run_rc(guest, chk, "dropbear -p 22", "dropbear starts")
    if not ok:
        return False
    mark = send_marked(guest, "ss -ltn | grep :22; echo RC=$?\n")
    ok = expect_fresh(guest, r":22.*LISTEN|RC=0\r\n", mark, timeout=30)
    # ss output format: LISTEN may be absent on this build; the RC
    # line is the reliable signal that the grep pipeline ran.
    chk.record("dropbear listening on :22",
               expect_fresh(guest, r"LISTEN", mark, timeout=10))
    return True


def scenario_dhcp_dns(guest, chk):
    # devpts must be mounted by dracinit (Phase 5 M4 prerequisite).
    ok, _ = run_rc(guest, chk, "grep -q devpts /proc/mounts",
                   "/dev/pts mounted (devpts)")
    run_rc(guest, chk, "test -c /dev/ptmx", "/dev/ptmx exists")
    apply_dhcp_profile(guest, chk)
    ok, mark = run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
                      "dns resolves example.com via 10.0.2.3")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("dns answer is an IPv4 address",
                   re.search(r"example\.com 1 \d+ \d+\.\d+\.\d+\.\d+", out) is not None)
    run_rc(guest, chk, "dracnet dns example.com",
           "dns resolves via resolv.conf default")


def scenario_wall(guest, chk):
    apply_dhcp_profile(guest, chk)
    ok, mark = run_rc(guest, chk, "dracnet wall show",
                      "dracnet wall show RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("wall renders table inet dracwall",
                   "table inet dracwall" in out)
        chk.record("wall default policy drop",
                   "policy drop" in out)
    run_rc(guest, chk, "dracnet wall apply", "dracnet wall apply RC=0")
    ok, mark = run_rc(guest, chk, "nft list ruleset",
                      "nft list ruleset RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("nft ruleset has dracwall table",
                   "table inet dracwall" in out)
    if not start_dropbear(guest, chk):
        return
    # Default wall allows SSH: host login works.
    r = ssh_from_host("root", "echo SSH_OK; id -u")
    chk.record("host SSH works with default wall",
               r.returncode == 0 and "SSH_OK" in r.stdout
               and r.stdout.strip().endswith("0"),
               f"rc={r.returncode} out={r.stdout.strip()!r} err={r.stderr.strip()[-120:]}")
    # Wall with only TCP 80 allowed: SSH must now fail.
    run_rc(guest, chk, "dracnet wall apply --tcp 80",
           "wall apply --tcp 80 RC=0")
    r = ssh_from_host("root", "echo SSH_OK")
    chk.record("host SSH blocked when 22 not allowed",
               r.returncode != 0,
               f"rc={r.returncode} out={r.stdout.strip()!r}")
    # Outbound still works (established/related + outbound allowed).
    run_rc(guest, chk, "dracnet dns example.com 10.0.2.3",
           "outbound DNS still works under wall")
    # Loopback still works: guest SSH to itself with the test key.
    # `lo` must be UP (dracinit brings it up at boot — Phase 5 M4:
    # with lo DOWN the connect SYNs time out with ETIMEDOUT).
    # iproute2 reports loopback as `state UNKNOWN` even when up, so
    # match the flags (`<LOOPBACK,UP,LOWER_UP>`), not the state word.
    run_rc(guest, chk, "ip link show lo | grep -q 'LOOPBACK,UP'",
           "lo is UP (dracinit bring-up)")
    # The key must be in DROPBEAR format: dbclient cannot parse the
    # OpenSSH PEM and dies with "String too long" (wall run 2).
    ok, mark = run_rc(
        guest, chk,
        "timeout 25 dbclient -y -i /root/.ssh/id_dropbear drac@127.0.0.1 'echo LOOPBACK_OK; id -u'",
        "loopback SSH from guest works", timeout=60)
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        chk.record("loopback SSH as drac (uid 1000)",
                   "LOOPBACK_OK" in out and "1000" in out)


def scenario_ssh(guest, chk):
    apply_dhcp_profile(guest, chk)
    if not start_dropbear(guest, chk):
        return
    r = ssh_from_host("root", "echo SSH_OK; id -u")
    chk.record("host SSH as root (uid 0)",
               r.returncode == 0 and "SSH_OK" in r.stdout
               and r.stdout.strip().endswith("0"),
               f"rc={r.returncode} out={r.stdout.strip()!r} err={r.stderr.strip()[-120:]}")
    r = ssh_from_host("drac", "echo SSH_OK; id -u")
    chk.record("host SSH as drac (uid 1000)",
               r.returncode == 0 and "SSH_OK" in r.stdout
               and r.stdout.strip().endswith("1000"),
               f"rc={r.returncode} out={r.stdout.strip()!r} err={r.stderr.strip()[-120:]}")


def wg_host_setup():
    """Create the host wgtest interface (10.99.0.1/24). Returns
    (host_pubkey, guest_privkey) or raises."""
    keys = {}
    for name in ("host", "guest"):
        priv = subprocess.run(["wg", "genkey"], capture_output=True,
                              text=True, check=True).stdout.strip()
        pub = subprocess.run(["wg", "pubkey"], input=priv,
                             capture_output=True, text=True,
                             check=True).stdout.strip()
        keys[name] = (priv, pub)
    subprocess.run(["sudo", "-n", "ip", "link", "del", "wgtest"],
                   capture_output=True)
    subprocess.run(["sudo", "-n", "ip", "link", "add", "wgtest",
                    "type", "wireguard"], check=True)
    subprocess.run(["sudo", "-n", "wg", "set", "wgtest", "private-key",
                    "/dev/stdin", "listen-port", str(WG_LISTEN_PORT)],
                   input=keys["host"][0], text=True, check=True)
    # The guest peer MUST be configured on the host: WireGuard
    # silently drops handshake initiations from unknown public keys.
    # Without this the guest sends its 148-byte initiation (visible
    # in `wg show wg0` transfer) and gets 0 B back, no handshake is
    # ever recorded, and no traffic crosses (wireguard run 1: SNTP
    # EAGAIN + empty latest-handshakes).
    subprocess.run(["sudo", "-n", "wg", "set", "wgtest", "peer",
                    keys["guest"][1], "allowed-ips",
                    f"{WG_GUEST_ADDR}/32"], check=True)
    subprocess.run(["sudo", "-n", "ip", "addr", "add",
                    f"{WG_HOST_ADDR}/24", "dev", "wgtest"], check=True)
    subprocess.run(["sudo", "-n", "ip", "link", "set", "wgtest", "up"],
                   check=True)
    print("host wgtest up (10.99.0.1/24)", flush=True)
    return keys["host"][1], keys["guest"][0]


def wg_host_teardown():
    subprocess.run(["sudo", "-n", "ip", "link", "del", "wgtest"],
                   capture_output=True)
    print("host wgtest removed", flush=True)


def scenario_wireguard(guest, chk):
    host_pub, guest_priv = wg_host_setup()
    try:
        apply_dhcp_profile(guest, chk)
        mark = send_marked(guest, f"echo '{guest_priv}' > /tmp/wg-guest.key\n")
        run_rc(guest, chk, "ip link add wg0 type wireguard",
               "guest wg0 link created")
        run_rc(guest, chk, "wg set wg0 private-key /tmp/wg-guest.key",
               "guest wg0 private key set")
        run_rc(guest, chk,
               f"wg set wg0 peer '{host_pub}' allowed-ips 10.99.0.0/24 "
               f"endpoint 10.0.2.2:{WG_LISTEN_PORT} persistent-keepalive 5",
               "guest wg0 peer set")
        run_rc(guest, chk, f"dracnet addr add wg0 {WG_GUEST_ADDR}/24",
               "guest wg0 address added")
        run_rc(guest, chk, "dracnet link set wg0 up", "guest wg0 up")
        ok, mark = run_rc(guest, chk, "wg show wg0", "wg show wg0 RC=0")
        if ok:
            out = guest.buf[mark:].decode(errors="replace")
            chk.record("wg0 shows the host peer",
                       host_pub in out)
        # Traffic through the tunnel: TCP to the host sshd over wgtest.
        # (Was SNTP: the host UFW rejects all non-SSH input on wgtest,
        # so `dracnet time query 10.99.0.1:1123` gets ICMP
        # admin-prohibited — proven by host pcap 2026-11-26, the
        # 48-byte request arrives decrypted on wgtest and the host
        # answers ICMP host unreachable. That is host policy, not a
        # dracOS fault: the guest route, handshake and encryption are
        # all correct. TCP/22 is already ACCEPTed by the same UFW, so
        # reading the sshd banner through the tunnel proves
        # bidirectional app traffic with no host firewall change.
        # The SNTP client itself is covered by the sntp scenario.)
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
    finally:
        wg_host_teardown()


def scenario_sntp(guest, chk):
    apply_dhcp_profile(guest, chk)
    ok, mark = run_rc(guest, chk,
                      f"dracnet time query 10.0.2.2:{NTP_PORT}",
                      "SNTP query to host test server RC=0")
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        m = re.search(r"offset: \+([0-9]+\.[0-9]+) s", out)
        off = float(m.group(1)) if m else None
        chk.record("SNTP offset ~+3600 s (server is +3600 s ahead)",
                   off is not None and 3500.0 < off < 3700.0,
                   f"offset={off}")
    run_rc(guest, chk, f"dracnet time set 10.0.2.2:{NTP_PORT}",
           "SNTP set moves the guest clock")
    mark = send_marked(guest, "date -u +%s; echo RC=$?\n")
    ok = expect_fresh(guest, r"\d+\r\nRC=0\r\n", mark, timeout=30)
    chk.record("guest date readable after set", ok)
    if ok:
        out = guest.buf[mark:].decode(errors="replace")
        m = re.findall(r"(\d+)\r\nRC=0", out)
        if m:
            guest_now = int(m[-1])
            host_now = int(time.time())
            chk.record("guest clock ~+3600 s vs host after set",
                       3500 < (guest_now - host_now) < 3700,
                       f"guest={guest_now} host={host_now} "
                       f"delta={guest_now - host_now}")


SCENARIOS = {
    "dhcp-dns": scenario_dhcp_dns,
    "wall": scenario_wall,
    "ssh": scenario_ssh,
    "wireguard": scenario_wireguard,
    "sntp": scenario_sntp,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="dhcp-dns",
                    choices=list(SCENARIOS))
    ap.add_argument("--logdir", default=None)
    args = ap.parse_args()

    logdir = args.logdir or os.path.join(PHASE5_DIR, "logs")
    os.makedirs(logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    log_path = os.path.join(logdir, f"m4-{args.scenario}-{stamp}.serial.log")
    print(f"serial log: {log_path}", flush=True)

    for p in (KERNEL, args.initrd, NTP_SERVER):
        if not os.path.exists(p):
            print(f"missing: {p}", flush=True)
            return 1
    if args.scenario in ("ssh", "wall") and not os.path.exists(SSH_KEY):
        print(f"missing ssh test key: {SSH_KEY} (run build-rootfs-m4.sh build)",
              flush=True)
        return 1

    chk = Check()
    ntp = None
    guest = NetGuest(args.initrd, log_path)
    try:
        if args.scenario in ("sntp", "wireguard"):
            ntp = start_ntp_server()
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared",
                  flush=True)
            return 1
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1
        SCENARIOS[args.scenario](guest, chk)
        poweroff(guest, chk)
    finally:
        stop_proc(ntp, "ntp test server")
        guest.stop()
    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
