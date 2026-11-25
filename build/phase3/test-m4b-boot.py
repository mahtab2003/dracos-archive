#!/usr/bin/env python3
"""dracOS Phase 3 M4b — QEMU integration + parity test driver.

Boots the M4b Core image (kernel + initramfs-m4b: dracsh as login shell,
drac-coreutils applets, sysroot glibc 2.44) in QEMU with the serial
console on a unix socket, drives the guest over that socket, and checks
the integrated stack end to end.

Scenarios:
  main    dracinit boot, 3 services, `drac` login into dracsh ($0, /bin/sh
          and /bin/cat symlinks, applet count, busybox retained, ps), then
          clean poweroff as root
  parity  same boot, then run /root/parity-m4b.sh in the guest and diff its
          output against the same script run under busybox sh + busybox
          applets on the host (fresh /tmp/parity both sides); whitespace
          is normalised per line (busybox vs GNU column padding differs —
          see docs/PHASE3-DESIGN.md M3a) before diffing

Usage:
  test-m4b-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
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
poweroff_as_root = phase2.poweroff_as_root

KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m4b-6.18.65-dracos.cpio.gz"
)
PARITY_SCRIPT = os.path.expanduser("~/dracos/build/phase3/parity-m4b.sh")
BUSYBOX_BIN = os.path.expanduser("~/dracos/rootfs/x86_64/bin/busybox")
HOST_PARITY_DIR = "/tmp/parity"


def normalise(text):
    """Collapse runs of spaces per line, strip leading/trailing space.

    Kernel console lines (`[  17.299346] random: crng init done`) are
    dropped: the serial console carries printk output, and the first
    /dev/urandom read (mktemp) can trigger one mid-corpus, at a
    timing-dependent place. They are console noise, not shell output.
    """
    out = []
    for line in text.splitlines():
        if re.match(r"^\[\s*\d+\.\d+\]", line):
            continue
        line = re.sub(r" +", " ", line).strip()
        out.append(line)
    return [l for l in out if l != ""]


def extract_parity(buf):
    """Text between PARITY-BEGIN and PARITY-END in a serial buffer."""
    text = buf.decode(errors="replace").replace("\r", "")
    m = re.search(r"PARITY-BEGIN\n(.*?)PARITY-END", text, re.S)
    if not m:
        return None
    return m.group(1)


def expected_output():
    """Run the parity script under busybox sh on the host, fresh dir."""
    subprocess.run(["rm", "-rf", HOST_PARITY_DIR], check=True)
    os.makedirs(HOST_PARITY_DIR, exist_ok=True)
    env = dict(os.environ)
    env["PATH"] = os.path.expanduser("~/dracos/rootfs/x86_64/bin") + \
        ":/usr/bin:/bin"
    p = subprocess.run(
        [BUSYBOX_BIN, "sh", PARITY_SCRIPT],
        cwd=HOST_PARITY_DIR, env=env,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        timeout=120,
    )
    if p.returncode != 0:
        print(f"host parity run exit={p.returncode}:\n{p.stdout[:2000]}",
              file=sys.stderr)
        return None
    return extract_parity(p.stdout.encode())


def scenario_main(guest, chk):
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"boot target=multi-user\.target", "boot target multi-user"),
        (r"starting 3 service\(s\)", "3 services started"),
        (r"all services started — supervising", "supervision loop entered"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    guest.send("echo $0\n")
    chk.record("login shell is dracsh ($0)",
               guest.expect(r"dracsh", timeout=30))
    guest.send("readlink /bin/sh\n")
    chk.record("/bin/sh -> /bin/dracsh",
               guest.expect(r"/bin/dracsh", timeout=30))
    guest.send("readlink /bin/cat\n")
    chk.record("/bin/cat -> drac-coreutils",
               guest.expect(r"/usr/bin/drac-coreutils", timeout=30))
    guest.send("readlink /bin/ls\n")
    chk.record("/bin/ls -> drac-coreutils",
               guest.expect(r"/usr/bin/drac-coreutils", timeout=30))
    guest.send("drac-coreutils --list | wc -l\n")
    chk.record("42 applets in drac-coreutils",
               guest.expect(r"\r\n42\r\n", timeout=30))
    guest.send("ls -l /bin/busybox\n")
    chk.record("busybox retained for unimplemented applets",
               guest.expect(r"busybox", timeout=30))
    guest.send("ls -l /lib64/ld-linux-x86-64.so.2\n")
    chk.record("sysroot loader present in image",
               guest.expect(r"ld-linux-x86-64\.so\.2", timeout=30))
    guest.send("ps | grep dracdev\n")
    chk.record("dracdev running (ps)",
               guest.expect(r"/sbin/dracdev", timeout=30))
    guest.send("id\n")
    chk.record("login uid=1000(drac)",
               guest.expect(r"uid=1000\(drac\)", timeout=30))
    poweroff_as_root(guest, chk)


def scenario_parity(guest, chk):
    expected = expected_output()
    chk.record("host expected output generated",
               expected is not None)
    if expected is None:
        return
    exp_lines = normalise(expected)
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    guest.send("dracsh /root/parity-m4b.sh\n")
    ok = guest.expect(r"PARITY-END", timeout=90)
    chk.record("parity script ran to PARITY-END", ok)
    if not ok:
        return
    time.sleep(1)
    guest._drain()
    got = extract_parity(guest.buf)
    chk.record("parity output captured in serial log", got is not None)
    if got is None:
        return
    got_lines = normalise(got)
    # Split into CASE groups for per-case reporting.
    def cases(lines):
        out, cur = {}, None
        for l in lines:
            if l.startswith("CASE "):
                cur = l[5:]
                out[cur] = []
            elif cur is not None:
                out[cur].append(l)
        return out
    exp_cases, got_cases = cases(exp_lines), cases(got_lines)
    all_names = sorted(set(exp_cases) | set(got_cases))
    chk.record(f"same CASE set ({len(all_names)} cases)",
               set(exp_cases) == set(got_cases),
               f"only-expected={sorted(set(exp_cases) - set(got_cases))} "
               f"only-guest={sorted(set(got_cases) - set(exp_cases))}")
    nfail = 0
    for name in all_names:
        e, g = exp_cases.get(name), got_cases.get(name)
        if e is None or g is None:
            chk.record(f"parity {name}", False, "missing on one side")
            nfail += 1
        elif e == g:
            chk.record(f"parity {name}", True)
        else:
            nfail += 1
            detail = f"expected={e} guest={g}"
            chk.record(f"parity {name}", False, detail[:300])
    chk.record("parity: no case mismatches", nfail == 0,
               f"{nfail} case(s) differ")
    poweroff_as_root(guest, chk)


SCENARIOS = {
    "main": scenario_main,
    "parity": scenario_parity,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="main", choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser("~/dracos/build/phase3/logs"))
    args = ap.parse_args()

    for p in (KERNEL, args.initrd, PARITY_SCRIPT):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    log_path = os.path.join(args.logdir, f"m4b-{args.scenario}-{stamp}.serial.log")

    print(f"=== scenario {args.scenario} started {stamp} UTC ===", flush=True)
    print(f"initrd: {args.initrd}", flush=True)
    print(f"serial log: {log_path}", flush=True)
    guest = Guest(args.initrd, log_path)
    chk = Check()
    try:
        if not guest.start():
            print("FAIL — QEMU did not start / serial socket never appeared", flush=True)
            return 1
        SCENARIOS[args.scenario](guest, chk)
    finally:
        guest.stop()
    ok = chk.summary()
    print(f"RESULT: {'PASS' if ok else 'FAIL'} — scenario {args.scenario}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
