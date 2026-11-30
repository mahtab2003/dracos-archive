#!/usr/bin/env python3
"""dracOS Phase 10 M3 — diagnostic boot: why does dracbox die in the armv7 guest?

Boot run 3 (2026-11-30 04:41Z): 53/55 — the ONLY failures are the two
dracbox in-guest checks, and the child prints NOTHING at all (no
DRACBOX_OK, no dracbox error line), while the audit record lands.
The boot test never prints dracbox's exit code, so this diag boots
the same image and prints it for a ladder of commands:

  /bin/busybox true        static binary: if THIS dies, the kill is
                           at exec/filter level, not the loader or
                           the Rust runtime.
  /bin/busybox echo HI     static binary producing output.
  drac-coreutils echo HI   dynamic Rust binary producing output.
  dracsh -c 'echo ...'     the exact boot-test command.
  --net=none --ro-root -- dracsh -c 'echo $$'   the PID-1 check.

RC meanings (crates/dracbox/src/main.rs): 0 ok; 1 setup failure;
2 usage; 127 exec failure; 128+31=159 SIGSYS (seccomp kill);
128+11=139 SIGSEGV. Also dumps the dracbox.run audit records
(result field: ok / fail / error).

Usage: diag-p10m3-dracbox.py [--initrd PATH]
Exit 0 iff every probe printed its RC (the RC values themselves are
the diagnosis, not a pass/fail).
"""
import importlib.util
import os
import re
import sys
import time

P10 = os.path.expanduser("~/dracos/build/phase10")
M4 = os.path.expanduser("~/dracos/build/phase5/test-m4-boot.py")
spec = importlib.util.spec_from_file_location("m4_driver", M4)
m4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m4)

T10 = os.path.join(P10, "test-p10m3-boot.py")
spec10 = importlib.util.spec_from_file_location("p10m3_boot", T10)
p10 = importlib.util.module_from_spec(spec10)
spec10.loader.exec_module(p10)

Aarch64Guest = p10.Aarch64Guest
Check = m4.phase2.Check
send_marked = m4.send_marked
expect_fresh = m4.expect_fresh
boot_and_login_root = m4.boot_and_login_root
poweroff = m4.poweroff

INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/armv7/initramfs-p10m3-6.18.65-dracos.cpio.gz"
)

PROBES = [
    ("busybox-static-true", "dracbox -- /bin/busybox true"),
    ("busybox-static-echo", "dracbox -- /bin/busybox echo DIAG_HI"),
    ("coreutils-echo", "dracbox -- drac-coreutils echo DIAG_HI"),
    ("dracsh-echo", "dracbox -- dracsh -c 'echo DRACBOX_OK'"),
    ("net-ro-root-pid1",
     "dracbox --net=none --ro-root -- dracsh -c 'echo $$'"),
]


def probe_rc(guest, cmd, timeout=30):
    """Run `cmd; echo RC=$?` and return the RC string (or None)."""
    mark = send_marked(guest, f"{cmd}; echo RC=$?\n")
    ok = expect_fresh(guest, r"RC=[0-9]+\r\n", mark, timeout=timeout)
    tail = guest.buf[mark:].decode(errors="replace")
    m = re.search(r"RC=([0-9]+)", tail)
    return (m.group(1) if m else None), tail


def main():
    initrd = sys.argv[2] if len(sys.argv) > 2 and sys.argv[1] == "--initrd" \
        else INITRD_DEFAULT
    log_path = os.path.join(P10, "p10m3-boot-logs", "p10m3-boot-diag.serial")
    os.makedirs(os.path.dirname(log_path), exist_ok=True)
    chk = Check()
    guest = Aarch64Guest(initrd, log_path)
    if not guest.start():
        print("FAIL — QEMU did not start / serial socket never appeared",
              flush=True)
        return 1
    try:
        if not boot_and_login_root(guest, chk):
            print("FAIL — boot/login failed", flush=True)
            return 1
        for label, cmd in PROBES:
            rc, tail = probe_rc(guest, cmd)
            print(f"DIAG {label}: RC={rc}", flush=True)
            # The serial log is char-echo noise; pull out only the
            # tokens that prove the child ran: its output, an error
            # line, or a bare PID-1 line.
            for tok in ("DIAG_HI", "DRACBOX_OK"):
                if tok in tail:
                    print(f"  | output contains {tok}", flush=True)
            for m in re.finditer(r"dracbox: [^\r\n]*", tail):
                print(f"  | {m.group(0)}", flush=True)
            if re.search(r"(?m)^1\r?$", tail):
                print("  | output contains bare '1' (PID 1)", flush=True)
        mark = send_marked(guest, "grep dracbox.run /var/log/dracaudit.log\n")
        time.sleep(2)
        guest._drain()
        tail = guest.buf[mark:].decode(errors="replace")
        print("DIAG audit records:", flush=True)
        for ln in tail.splitlines():
            if "dracbox.run" in ln and "grep dracbox.run" not in ln:
                print(f"  | {ln.strip()}", flush=True)
        print("DIAG done", flush=True)
        return 0
    finally:
        try:
            poweroff(guest, chk)
        except Exception as e:  # noqa: BLE001 — best-effort shutdown
            print(f"DIAG poweroff failed: {e}", flush=True)
        chk.summary()


if __name__ == "__main__":
    sys.exit(main())
