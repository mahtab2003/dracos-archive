#!/usr/bin/env python3
"""dracOS Phase 7 M6 — QEMU integration test for the Phase 7 Core rootfs.

Boots the p7m6 Core image (p6m6 base + current sysroot Phase 7
binaries + all units + shipped configs + wheel group + real `drac`
password) in QEMU and exercises the whole Phase 7 stack end to end
over the serial console:

  main       boot (5 services incl. dracdod — the core.target Wants
             fix), root login, dracdod running, `useradd alice` +
             `passwd` via the tty prompts, multi-user login as drac
             (real password via pam_unix; one wrong password
             rejected first), `dracdo` grant as wheel/drac
             (password prompt, runs as uid 0) + deny as non-wheel
             alice (no prompt, RC=1), `dracpol check` (reboot/drac
             = auth, reboot/alice = deny, unknown action = deny),
             `drackey` init/unlock/set/get/lock as drac + vault
             unlock at login (re-login, `get` works with no
             password — pam_drackey fed the login password),
             `draclog audit verify` (chain OK) + show contains
             dracdo.grant, `dracbox` (exit codes, PID 1, hostname,
             --ro-root positive + write refusal, seccomp mount
             dies 159), full 1 MiB tmpfs (ENOSPC, shell survives),
             killed dracdev + dracdod (restart policy), clean
             poweroff.
  powercut   virtio-blk drive (ext4, made on the host): a 200-user
             `useradd` loop against DRAC_ACCOUNT_ROOT on the drive
             is SIGKILLed mid-loop (QEMU killed, no guest
             poweroff); boot2 remounts and proves the account DB
             survived atomically (every passwd line has 7 fields,
             a strict prefix of the users exists, `passwd -S` +
             a fresh `useradd` still work).
  bad-passwd the variant initramfs (passwd truncated mid-line):
             draclogin reports "account database error", getty
             re-prompts, PID 1 stays alive.

Test passwords are the documented fixtures: root `dracos`, drac
`dracos42` (8 chars — set at rootfs build time; drackey enforces
minimum length 8 and the vault password is the login password),
alice `alicepass` (9 chars — passes the minlen=8 policy), vault
password = login password `dracos42` (pam_drackey unlocks with the
login password).

Usage:
  test-p7-boot.py [--initrd PATH] [--scenario all|main|powercut|bad-passwd] [--logdir DIR]
Exit 0 iff every check passes. The full serial logs are saved under --logdir.
"""
import argparse
import importlib.util
import os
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
    "~/dracos/images/x86_64/initramfs-p7m6-6.18.65-dracos.cpio.gz"
)
INITRD_BADPASSWD = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-p7m6-bad-passwd-6.18.65-dracos.cpio.gz"
)
PHASE7_DIR = os.path.expanduser("~/dracos/build/phase7")
DRIVE = os.path.join(PHASE7_DIR, "p7-test-drive.img")

ROOT_PASS = "dracos"
DRAC_PASS = "dracos42"
ALICE_PASS = "alicepass"


def run_rc_expect(guest, chk, cmd, want, name, timeout=60):
    """Send `cmd; echo RC=$?` and check for exactly RC=<want>."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, rf"RC={want}\r\n", mark, timeout=timeout)
    chk.record(name, ok)
    return ok, mark


def run_rc_expect_decision(guest, chk, cmd, want, word, name, timeout=60):
    """Like run_rc_expect, but also requires `word` (the decision
    printed on stdout) in the fresh output. An RC alone is not
    enough: a failed policy load also exits 1, so the two deny
    checks passed vacuously in boot run 2 while the config was
    unreadable (0660 in the image)."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok_word = expect_fresh(guest, word, mark, timeout=timeout)
    ok_rc = expect_fresh(guest, rf"RC={want}\r\n", mark, timeout=timeout)
    chk.record(name, bool(ok_word and ok_rc))
    return bool(ok_word and ok_rc), mark


def expect_no(guest, text, mark, wait=3):
    """True iff `text` does NOT appear in output after `mark` within `wait` s."""
    end = time.time() + wait
    while time.time() < end:
        guest._drain()
        if text.encode() in guest.buf[mark:]:
            return False
        time.sleep(0.2)
    return True


def scenario_main(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"starting 5 service\(s\)", "5 services started (dracdev+zram+dracdod+2 gettys)"),
        (r"all services started — supervising", "supervision loop entered"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))

    # --- root login; dracdod must be running (the core.target fix) ---
    if not boot_and_login_root(guest, chk):
        return
    run_rc(guest, chk, "ps | grep -q /sbin/dracdod",
           "dracdod running at boot (core.target Wants fix)")
    run_rc(guest, chk, "ps | grep -q /sbin/dracdev", "dracdev running")

    # --- second user via the Phase 7 account applets ------------------
    run_rc(guest, chk, "useradd -m alice", "useradd alice")
    # passwd reads from /dev/tty: answer the two prompts on the console.
    mark = send_marked(guest, "passwd alice; echo RC=$?\n")
    ok1 = expect_fresh(guest, r"New password: ", mark, timeout=30)
    chk.record("passwd prompts for new password", ok1)
    if ok1:
        guest.send(ALICE_PASS + "\n")
        ok2 = expect_fresh(guest, r"Retype new password: ", mark, timeout=30)
        chk.record("passwd prompts to retype", ok2)
        if ok2:
            guest.send(ALICE_PASS + "\n")
    chk.record("passwd alice RC=0",
               expect_fresh(guest, r"RC=0\r\n", mark, timeout=30))
    run_rc(guest, chk, "id alice", "id alice resolves")
    mark = send_marked(guest, "id alice\n")
    chk.record("alice uid=1001",
               expect_fresh(guest, r"uid=1001\(alice\)", mark, timeout=30))

    # --- multi-user login as drac (real password, pam_unix) -----------
    guest.send("exit\n")
    # One wrong password first: rejected, re-prompted, then correct.
    chk.record("getty prompt for drac", guest.expect(r"dracos login: ", timeout=120))
    guest.send("drac\n")
    chk.record("password prompt for drac", guest.expect(r"Password: ", timeout=30))
    guest.send("wrongpass\n")
    chk.record("wrong drac password rejected",
               guest.expect(r"Login incorrect", timeout=30))
    chk.record("re-prompt after wrong password",
               guest.expect(r"Password: ", timeout=30))
    guest.send(DRAC_PASS + "\n")
    guest.send("echo DRAC_OK\n")
    chk.record("drac login with correct password",
               guest.expect("\r\nDRAC_OK\r\n", timeout=30))
    run_rc(guest, chk, "id", "id as drac")
    mark = send_marked(guest, "id\n")
    chk.record("drac uid=1000",
               expect_fresh(guest, r"uid=1000\(drac\)", mark, timeout=30))
    chk.record("drac is in wheel (60000)",
               expect_fresh(guest, r"60000\(wheel\)", mark, timeout=30))

    # --- dracdo grant (wheel, auth) -----------------------------------
    mark = send_marked(guest, "dracdo -u root /bin/sh -c 'id -u'; echo RC=$?\n")
    chk.record("dracdo prompts for password",
               expect_fresh(guest, r"Password: ", mark, timeout=30))
    guest.send(DRAC_PASS + "\n")
    chk.record("dracdo runs as uid 0",
               expect_fresh(guest, r"\r\n0\r\n", mark, timeout=30))
    chk.record("dracdo grant RC=0",
               expect_fresh(guest, r"RC=0\r\n", mark, timeout=30))

    # --- dracdo deny (non-wheel alice): no prompt, RC=1 --------------
    guest.send("exit\n")
    if not login_as(guest, chk, "alice", password=ALICE_PASS, shell_marker="ALICE_OK"):
        return
    mark = send_marked(guest, "dracdo -u root /bin/echo NOPE; echo RC=$?\n")
    chk.record("dracdo deny asks no password",
               expect_no(guest, "Password: ", mark, wait=3))
    chk.record("dracdo deny RC=1",
               expect_fresh(guest, r"RC=1\r\n", mark, timeout=30))
    guest.send("exit\n")

    # --- back as drac: dracpol decisions -------------------------------
    if not login_as(guest, chk, "drac", password=DRAC_PASS, shell_marker="DRAC_OK"):
        return
    # The decision word is asserted as well as the RC: a failed
    # policy load also exits 1, so RC-only deny checks passed
    # vacuously in boot run 2 (config was 0660 in the image).
    run_rc_expect_decision(guest, chk, "dracpol check reboot drac", 2,
                           "auth-required",
                           "dracpol check reboot drac = auth (RC=2)")
    run_rc_expect_decision(guest, chk, "dracpol check reboot alice", 1,
                           "deny",
                           "dracpol check reboot alice = deny (RC=1)")
    run_rc_expect_decision(guest, chk, "dracpol check nosuchaction drac", 1,
                           "deny",
                           "dracpol check unknown action = deny (RC=1)")

    # --- drackey: vault + unlock at login ------------------------------
    # Vault password == login password, so pam_drackey can unlock it
    # at the next login with the login password.
    run_rc(guest, chk, f"printf '{DRAC_PASS}\\n{DRAC_PASS}\\n' | drackey init",
           "drackey init (piped password)")
    run_rc(guest, chk, f"printf '{DRAC_PASS}\\n' | drackey unlock",
           "drackey unlock (piped password)")
    run_rc(guest, chk, "test -f /run/user/1000/drackey.key",
           "session key file exists after unlock")
    # `drackey set` takes NAME only and reads the value from stdin
    # (passing the value as a second argument is a usage error).
    run_rc(guest, chk, "printf 'myvalue\\n' | drackey set mykey",
           "drackey set mykey")
    mark = send_marked(guest, "drackey get mykey\n")
    chk.record("drackey get returns myvalue",
               expect_fresh(guest, r"myvalue", mark, timeout=30))
    run_rc(guest, chk, "drackey lock", "drackey lock")
    run_rc(guest, chk, "test ! -f /run/user/1000/drackey.key",
           "session key file removed by lock")
    guest.send("exit\n")
    # Re-login: pam_drackey (login session, optional) unlocks the
    # vault with the login password — no password typed for get.
    if not login_as(guest, chk, "drac", password=DRAC_PASS, shell_marker="DRAC_OK"):
        return
    run_rc(guest, chk, "test -f /run/user/1000/drackey.key",
           "vault unlocked at login (session key exists)")
    mark = send_marked(guest, "drackey get mykey\n")
    chk.record("drackey get after login needs no password",
               expect_fresh(guest, r"myvalue", mark, timeout=30))
    guest.send("exit\n")

    # --- root shell for the rest: dracbox, disk, kills, audit ---------
    if not login_as(guest, chk, "root", password=ROOT_PASS, shell_marker="ROOT_OK"):
        return
    send_cmd(guest, "export PATH=$PATH:/sbin:/usr/sbin\n")

    # --- dracbox --------------------------------------------------------
    run_rc(guest, chk, "dracbox -- /bin/true", "dracbox true RC=0")
    run_rc_fail(guest, chk, "dracbox -- /bin/false", "dracbox false RC=1")
    mark = send_marked(guest, "dracbox -- /bin/sh -c 'echo PID=$$'\n")
    chk.record("dracbox init sees PID 1",
               expect_fresh(guest, r"PID=1", mark, timeout=30))
    mark = send_marked(guest, "dracbox -- hostname\n")
    chk.record("dracbox hostname is dracbox",
               expect_fresh(guest, r"dracbox", mark, timeout=30))
    run_rc(guest, chk, "dracbox --ro-root -- /bin/true",
           "dracbox --ro-root positive (command runs)")
    mark = send_marked(guest, "dracbox --ro-root -- /bin/sh -c 'echo x > /etc/passwd'; echo RC=$?\n")
    chk.record("dracbox --ro-root write refused (Read-only file system)",
               expect_fresh(guest, r"Read-only file system", mark, timeout=30))
    # The guest shell is dracsh, not dash: a redirection failure
    # exits 1 under dracsh (dash exits 2 — the M6 host e2e's number).
    chk.record("dracbox --ro-root write refusal RC=1 (dracsh)",
               expect_fresh(guest, r"RC=1\r\n", mark, timeout=30))
    run_rc_expect(guest, chk, "dracbox -- /bin/sh -c 'mount -t proc proc /tmp 2>/dev/null'", 159,
                  "dracbox seccomp: mount dies SIGSYS (RC=159)")

    # --- full disk (bounded tmpfs) --------------------------------------
    run_rc(guest, chk, "mkdir -p /mnt/small && mount -t tmpfs -o size=1M tmpfs /mnt/small",
           "mount 1M tmpfs at /mnt/small")
    mark = send_marked(guest, "dd if=/dev/zero of=/mnt/small/fill bs=1K count=2048 2>&1; echo RC=$?\n")
    chk.record("full tmpfs reports ENOSPC",
               expect_fresh(guest, r"No space left on device", mark, timeout=30))
    chk.record("full tmpfs dd RC!=0",
               expect_fresh(guest, r"RC=[1-9][0-9]*\r\n", mark, timeout=30))
    run_rc(guest, chk, "umount /mnt/small; echo DISK_OK", "shell survives full disk")

    # --- killed PID 1 children restart -----------------------------------
    guest.send("killall -9 dracdev\n")
    time.sleep(4)  # RestartSec=2 + reap time
    guest.send("draclog --unit dracinit --level WARN\n")
    chk.record("dracinit logged the dracdev restart",
               guest.expect(r"restarting in 2 s", timeout=30))
    run_rc(guest, chk, "ps | grep -q /sbin/dracdev", "dracdev back after kill")
    guest.send("killall -9 dracdod\n")
    time.sleep(4)
    guest.send("draclog --unit dracinit --level WARN\n")
    chk.record("dracinit logged the dracdod restart",
               guest.expect(r"restarting in 2 s", timeout=30))
    run_rc(guest, chk, "ps | grep -q /sbin/dracdod", "dracdod back after kill")

    # --- audit (root reads the 0600 chain) — runs LAST ------------------
    # NOTE (design, M5): the audit log is 0600 root-only, and auditing
    # is best-effort everywhere — so the dracpol/drackey decisions
    # above, made by non-root processes, are silently NOT recorded
    # (their appends fail EACCES). What the chain does record is
    # every event from a root process: logins (draclogin), dracdo
    # grants (dracdod), dracbox runs (root shell here). Verifying
    # last proves the dropped non-root appends and the killed
    # daemons never corrupted the chain.
    run_rc(guest, chk, "draclog audit verify", "draclog audit verify RC=0")
    mark = send_marked(guest, "draclog audit verify\n")
    chk.record("audit chain OK reported",
               expect_fresh(guest, r"audit chain OK", mark, timeout=30))
    run_rc(guest, chk, "draclog audit show | grep -q dracdo.grant",
           "audit show contains dracdo.grant")
    run_rc(guest, chk, "draclog audit show | grep -q login.ok",
           "audit show contains login.ok")
    run_rc(guest, chk, "draclog audit show | grep -q dracbox.run",
           "audit show contains dracbox.run")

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
    # The loop runs in the background; the driver SIGKILLs QEMU ~2 s
    # later, mid-loop (200 users cannot finish in 2 s under TCG).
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
    # A freshly added user is LOCKED (shadow `!`), not passwordless:
    # `passwd -S` reports L. (NP is what `passwd -d` produces.)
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
        "~/dracos/build/phase7/logs"))
    args = ap.parse_args()

    for p in (KERNEL, args.initrd):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    print(f"=== test-p7-boot started {stamp} UTC ===", flush=True)
    print(f"initrd: {args.initrd}", flush=True)

    ok = True
    if args.scenario in ("all", "main"):
        ok &= run_one("main", args.initrd,
                      os.path.join(args.logdir, stamp))
    if args.scenario in ("all", "powercut"):
        # Fresh blank drive: no stale filesystem may survive, or
        # boot2 would find the previous scenario's ext4 superblock
        # (Phase 6 M7 gate lesson).
        make_drive(DRIVE, 64, zero=True)
        r = subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "dracos-p7-test", DRIVE],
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
    print(f"P7-BOOT-EXIT={0 if ok else 1}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
