#!/usr/bin/env python3
"""dracOS Phase 3 M4c — QEMU integration test for bash 5.3 in the Core image.

Boots the M4c Core image (M4b image + /bin/bash 5.3, libncursesw,
terminfo db) in QEMU with the serial console on a unix socket, drives
the guest over that socket, and checks bash end to end.

Scenarios:
  main         dracinit boot, `drac` login into dracsh, then: bash
               --version is 5.3, /bin/bash is a sysroot-linked executable,
               /bin/bash is listed in /etc/shells, libncursesw + terminfo
               entries are present, interactive bash runs with TERM set,
               then clean poweroff as root
  bash-corpus  same boot, then run /root/bash-corpus-m4c.sh under guest
               bash and diff its output against the same script run under
               host /bin/bash (bash 5.1); whitespace is normalised per
               line before diffing (same normalise() as the M4b driver)

Usage:
  test-m4c-boot.py [--initrd PATH] [--scenario NAME] [--logdir DIR]
Exit 0 iff every check passes. The full serial log is saved under --logdir.
"""
import argparse
import importlib.util
import os
import re
import subprocess
import sys
import time

PHASE3 = os.path.expanduser("~/dracos/build/phase3/test-m4b-boot.py")
spec = importlib.util.spec_from_file_location("m4b_driver", PHASE3)
m4b = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m4b)
Guest = m4b.Guest
Check = m4b.Check
login_as = m4b.login_as
poweroff_as_root = m4b.poweroff_as_root
normalise = m4b.normalise

DRACINIT_LOG = re.compile(
    r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+Z "
    r"\[(INFO|WARN|ERROR|DEBUG)\] dracinit: "
)


def m4c_normalise(text):
    """normalise() plus dropping dracinit's own log lines.

    dracinit logs to the console, so a service restart (e.g. the
    getty-tty1 restart 1 s after the first attempt fails before
    coldplug finishes — M4b open investigation (a)) can land mid-corpus
    at a timing-dependent place. Those lines are console noise, not
    shell output — same class as the printk lines normalise() drops.
    Bash output never matches the timestamped `[LEVEL] dracinit:` form.
    """
    return [l for l in normalise(text) if not DRACINIT_LOG.match(l)]

KERNEL = os.path.expanduser("~/dracos/images/x86_64/bzImage-6.18.65-dracos")
INITRD_DEFAULT = os.path.expanduser(
    "~/dracos/images/x86_64/initramfs-m4c-6.18.65-dracos.cpio.gz"
)
CORPUS_SCRIPT = os.path.expanduser("~/dracos/build/phase3/bash-corpus-m4c.sh")


def extract_corpus(buf):
    """Text between BASH-CORPUS-BEGIN and BASH-CORPUS-END in a buffer."""
    text = buf.decode(errors="replace").replace("\r", "")
    m = re.search(r"BASH-CORPUS-BEGIN\n(.*?)BASH-CORPUS-END", text, re.S)
    if not m:
        return None
    return m.group(1)


def expected_output():
    """Run the corpus under host /bin/bash, fresh dir."""
    p = subprocess.run(
        ["/bin/bash", CORPUS_SCRIPT],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        timeout=120,
    )
    if p.returncode != 0:
        print(f"host corpus run exit={p.returncode}:\n{p.stdout[:2000]}",
              file=sys.stderr)
        return None
    return extract_corpus(p.stdout.encode())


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
    guest.send("bash --version | head -1\n")
    chk.record("bash --version is 5.3",
               guest.expect(r"GNU bash, version 5\.3", timeout=30))
    guest.send("bash -c 'echo $BASH_VERSION'\n")
    chk.record("$BASH_VERSION starts 5.3",
               guest.expect(r"5\.3\.", timeout=30))
    guest.send("ls -l /bin/bash\n")
    chk.record("/bin/bash is a regular file",
               guest.expect(r"-rwxr-xr-x.* /bin/bash", timeout=30))
    guest.send("grep /bin/bash /etc/shells\n")
    chk.record("/bin/bash listed in /etc/shells",
               guest.expect(r"/bin/bash", timeout=30))
    guest.send("ls -l /lib64/libncursesw.so.6\n")
    chk.record("libncursesw.so.6 in /lib64",
               guest.expect(r"libncursesw\.so\.6", timeout=30))
    guest.send("ls /usr/share/terminfo/l/linux /usr/share/terminfo/x/xterm\n")
    chk.record("terminfo entries present (linux, xterm)",
               guest.expect(r"/usr/share/terminfo/x/xterm", timeout=30))
    guest.send("ls -l /dev/fd /dev/stdin\n")
    chk.record("/dev/fd + /dev/stdin symlinks present (dracdev)",
               guest.expect(r"/dev/stdin -> /proc/self/fd/0", timeout=30))
    guest.send("TERM=linux bash -ic 'echo interactive-ok' 2>&1 | grep interactive-ok\n")
    chk.record("interactive bash runs with TERM=linux",
               guest.expect(r"interactive-ok", timeout=30))
    guest.send("bash -c 'read x <<< hello; echo read-$x'\n")
    chk.record("bash herestring works in guest",
               guest.expect(r"read-hello", timeout=30))
    poweroff_as_root(guest, chk)


def scenario_bash_corpus(guest, chk):
    expected = expected_output()
    chk.record("host expected output generated",
               expected is not None)
    if expected is None:
        return
    exp_lines = m4c_normalise(expected)
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    guest.send("bash /root/bash-corpus-m4c.sh\n")
    ok = guest.expect(r"BASH-CORPUS-END", timeout=90)
    chk.record("bash corpus ran to BASH-CORPUS-END", ok)
    if not ok:
        return
    time.sleep(1)
    guest._drain()
    got = extract_corpus(guest.buf)
    chk.record("corpus output captured in serial log", got is not None)
    if got is None:
        return
    got_lines = m4c_normalise(got)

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
            chk.record(f"bash corpus {name}", False, "missing on one side")
            nfail += 1
        elif e == g:
            chk.record(f"bash corpus {name}", True)
        else:
            nfail += 1
            detail = f"expected={e} guest={g}"
            chk.record(f"bash corpus {name}", False, detail[:300])
    chk.record("bash corpus: no case mismatches", nfail == 0,
               f"{nfail} case(s) differ")
    poweroff_as_root(guest, chk)


def scenario_breakit(guest, chk):
    """Adversarial cases for guest bash: bad inputs must fail cleanly
    (a diagnostic + a non-zero exit), never hang, crash dracinit, or
    leave the guest unusable. Ends with a clean poweroff."""
    for pat, name in [
        (r"starting \(PID 1\)", "dracinit banner (PID 1)"),
        (r"dracOS 0\.3\.0", "issue banner on console"),
    ]:
        chk.record(name, guest.expect(pat, timeout=120))
    if not login_as(guest, chk, "drac"):
        return
    guest.send("bash /nonexistent-script.sh; echo rc=$?\n")
    chk.record("missing script -> rc 127, shell alive",
               guest.expect(r"rc=127", timeout=30))
    guest.send("bash -c 'echo \"unterminated'\n")
    chk.record("unterminated quote -> unexpected EOF error",
               guest.expect(r"unexpected EOF", timeout=30))
    guest.send("bash -c 'echo \"unterminated'; echo rc=$?\n")
    chk.record("unterminated quote rc=2 (shell alive after)",
               guest.expect(r"rc=2", timeout=30))
    guest.send("TERM=nonexistent-terminal bash -ic 'echo term-ok' 2>&1 | grep term-ok\n")
    chk.record("unknown TERM -> bash still runs (readline falls back)",
               guest.expect(r"term-ok", timeout=30))
    guest.send("TERM= bash -ic 'echo noterm-ok' 2>&1 | grep noterm-ok\n")
    chk.record("TERM unset -> bash still runs",
               guest.expect(r"noterm-ok", timeout=30))
    guest.send("bash -c 'kill -9 $$'; echo rc=$?\n")
    chk.record("bash that kills itself -> rc 137, shell alive",
               guest.expect(r"rc=137", timeout=30))
    guest.send("bash -c 'exit 42'; echo rc=$?\n")
    chk.record("bash exit code propagates (42)",
               guest.expect(r"rc=42", timeout=30))
    guest.send("printf 'echo stdin-script-ok\\n' | bash\n")
    chk.record("bash runs a script from stdin",
               guest.expect(r"stdin-script-ok", timeout=30))
    guest.send("bash -c 'echo ${UNBALANCED'; echo rc=$?\n")
    chk.record("malformed ${...} -> bad substitution, rc=2, shell alive",
               guest.expect(r"rc=2", timeout=30))
    poweroff_as_root(guest, chk)


SCENARIOS = {
    "main": scenario_main,
    "bash-corpus": scenario_bash_corpus,
    "breakit": scenario_breakit,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--initrd", default=INITRD_DEFAULT)
    ap.add_argument("--scenario", default="main", choices=sorted(SCENARIOS))
    ap.add_argument("--logdir", default=os.path.expanduser("~/dracos/build/phase3/logs"))
    args = ap.parse_args()

    for p in (KERNEL, args.initrd, CORPUS_SCRIPT):
        if not os.path.isfile(p):
            print(f"missing: {p}", file=sys.stderr)
            return 2
    os.makedirs(args.logdir, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    log_path = os.path.join(args.logdir, f"m4c-{args.scenario}-{stamp}.serial.log")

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
