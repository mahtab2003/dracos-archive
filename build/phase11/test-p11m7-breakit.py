#!/usr/bin/env python3
"""dracOS Phase 11 M7 break-it driver — four adversarial cases.

1. kill-mid-frame: SIGKILL the compositor after frame 1 validates, then
   re-run the session test to completion (restart must work).
2. corrupt-theme: settings selftest against a themes dir with 1 valid +
   4 corrupt files (truncated TOML, unknown key, bad colour, empty) —
   must exit 0, report skipped=4, render all 8 pages.
3. bad-client: raw Unix-socket probes against the session test's
   Wayland socket (garbage bytes, immediate close, zeroed header) —
   the compositor must survive and the session test must still pass.
4. auth-flood: 50 wrong greeter passwords in one session state, then
   the correct one (new dracgreeter lib test) — must neither bypass
   nor wedge auth.

Usage (on the VPS, from ~/dracos):
    python3 build/phase11/test-p11m7-breakit.py
Prints one CHECK line per assertion and a final SUMMARY n/n line.
Exit 0 only when every check passes.
"""
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
DRACOS = os.path.join(HOME, "dracos")
WORK = "/tmp/p11m7-breakit"
ENV = dict(os.environ, PATH=HOME + "/.cargo/bin:" + os.environ.get("PATH", ""))

CHECKS = []


def check(name, ok, detail=""):
    CHECKS.append((name, ok))
    print(f"{'PASS' if ok else 'FAIL'} {name}" + (f" — {detail}" if detail else ""))


def run(cmd, timeout=180, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, **kw)


def wait_for(path, timeout, pred=None):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if pred is not None and pred():
            return True
        if path and os.path.exists(path):
            return True
        time.sleep(0.5)
    return False


def wait_for_log(logpath, needle, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with open(logpath, errors="replace") as f:
                if needle in f.read():
                    return True
        except FileNotFoundError:
            pass
        time.sleep(0.5)
    return False


def case_kill_mid_frame():
    print("=== case 1: kill compositor mid-frame ===")
    rt = os.path.join(WORK, "kill")
    shutil.rmtree(rt, ignore_errors=True)
    os.makedirs(rt)
    logpath = os.path.join(WORK, "kill-session.log")
    env = dict(ENV, XDG_RUNTIME_DIR=rt)
    proc = subprocess.Popen(
        [os.path.join(DRACOS, "target/debug/dracwm"), "--session-test"],
        stdout=open(logpath, "w"), stderr=subprocess.STDOUT, env=env,
    )
    ok = wait_for_log(logpath, "frame 1 validated", 90)
    check("kill: frame 1 validated before kill", ok)
    if not ok:
        proc.kill()
        proc.wait()
        return
    proc.send_signal(signal.SIGKILL)
    proc.wait(timeout=10)
    check("kill: SIGKILL landed (rc -9)", proc.returncode == -signal.SIGKILL,
          f"rc={proc.returncode}")
    time.sleep(1)
    left = run(["pgrep", "-x", "dracwm"], timeout=10)
    check("kill: no dracwm process left", left.returncode != 0)
    # Restart must work (fresh runtime dir, as a new boot would have).
    rt2 = os.path.join(WORK, "kill-restart")
    shutil.rmtree(rt2, ignore_errors=True)
    os.makedirs(rt2)
    env2 = dict(ENV, XDG_RUNTIME_DIR=rt2)
    r = run([os.path.join(DRACOS, "target/debug/dracwm"), "--session-test"],
            timeout=180, env=env2)
    check("kill: restart SESSION-TEST-OK",
          r.returncode == 0 and "SESSION-TEST-OK" in r.stdout,
          f"rc={r.returncode}")


def case_corrupt_theme():
    print("=== case 2: corrupt theme files ===")
    tdir = os.path.join(WORK, "themes")
    shutil.rmtree(tdir, ignore_errors=True)
    os.makedirs(tdir)
    shutil.copy(os.path.join(DRACOS, "etc/themes/dracos-dark.toml"),
                os.path.join(tdir, "dracos-dark.toml"))
    corrupt = {
        "bad-truncated.toml": 'name = "truncated"\n[palette]\nbackground = "#1a1a',
        "bad-unknown-key.toml": 'name = "typo"\nmode = "dark"\n[palette]\nbackgroud = "#1a1a1a"\n',
        "bad-colour.toml": 'name = "badcolour"\nmode = "dark"\n[palette]\nbackground = "not-a-colour"\n',
        "bad-empty.toml": "",
    }
    for name, text in corrupt.items():
        with open(os.path.join(tdir, name), "w") as f:
            f.write(text)
    outdir = os.path.join(WORK, "themes-out")
    shutil.rmtree(outdir, ignore_errors=True)
    r = run([os.path.join(DRACOS, "target/debug/dracsettings-gui"),
             "--selftest", "--themes-dir", tdir, "--out-dir", outdir],
            timeout=120)
    m = re.search(r"SETTINGS-SELFTEST: themes=(\d+) skipped=(\d+)", r.stdout)
    ok_counts = bool(m) and m.group(1) == "1" and m.group(2) == "4"
    check("corrupt-theme: 1 valid + 4 skipped reported", ok_counts,
          m.group(0) if m else r.stdout.strip().splitlines()[-1:])
    check("corrupt-theme: exit 0 + SETTINGS-SELFTEST-OK",
          r.returncode == 0 and "SETTINGS-SELFTEST-OK" in r.stdout,
          f"rc={r.returncode}")
    pngs = [f for f in os.listdir(outdir) if f.endswith(".png")] if os.path.isdir(outdir) else []
    check("corrupt-theme: all 8 pages rendered", len(pngs) == 8,
          f"{len(pngs)} PNGs")


def raw_probe(sockpath, payload, label):
    try:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(5)
        s.connect(sockpath)
        if payload:
            s.sendall(payload)
        s.close()
        return True
    except OSError as e:
        print(f"  probe {label} connect/send failed: {e}")
        return False


def case_bad_client():
    print("=== case 3: bad Wayland client ===")
    rt = os.path.join(WORK, "badclient")
    shutil.rmtree(rt, ignore_errors=True)
    os.makedirs(rt)
    logpath = os.path.join(WORK, "badclient-session.log")
    env = dict(ENV, XDG_RUNTIME_DIR=rt)
    proc = subprocess.Popen(
        [os.path.join(DRACOS, "target/debug/dracwm"), "--session-test"],
        stdout=open(logpath, "w"), stderr=subprocess.STDOUT, env=env,
    )
    sockpath = os.path.join(rt, "dracwm-0")
    ok = wait_for(sockpath, 30)
    check("bad-client: socket appeared", ok)
    if ok:
        time.sleep(2)  # let the session test get its own client going
        p1 = raw_probe(sockpath, b"\xde\xad\xbe\xef" * 64, "garbage-256B")
        check("bad-client: garbage connect+send", p1)
        p2 = raw_probe(sockpath, b"", "immediate-close")
        check("bad-client: immediate close", p2)
        p3 = raw_probe(sockpath, b"\x00" * 64, "zeroed-header")
        check("bad-client: zeroed header", p3)
        time.sleep(1)
        # The session test can finish normally between the last probe
        # and this poll — a clean exit (rc 0 + SESSION-TEST-OK, which
        # is only printed on clean completion) is a pass, not a kill:
        # the probes did not break it. Only a crash / dirty exit fails.
        alive = proc.poll() is None
        if alive:
            check("bad-client: compositor still alive after probes", True)
        else:
            with open(logpath, errors="replace") as f:
                done_ok = "SESSION-TEST-OK" in f.read()
            check("bad-client: compositor still alive after probes",
                  proc.returncode == 0 and done_ok,
                  f"rc={proc.returncode} finished-cleanly={done_ok}")
    try:
        rc = proc.wait(timeout=180)
    except subprocess.TimeoutExpired:
        proc.kill()
        rc = proc.wait()
        check("bad-client: session test finished in time", False, "timeout")
        return
    with open(logpath, errors="replace") as f:
        out = f.read()
    check("bad-client: session test SESSION-TEST-OK",
          rc == 0 and "SESSION-TEST-OK" in out, f"rc={rc}")


def case_auth_flood():
    print("=== case 4: greeter auth flood ===")
    r = run(["cargo", "test", "-p", "dracgreeter", "--lib",
             "auth_flood_neither_bypasses_nor_wedges"],
            timeout=300, cwd=DRACOS, env=ENV)
    tail = (r.stdout + r.stderr).strip().splitlines()[-3:]
    check("auth-flood: 50 wrong + 1 correct, no bypass/wedge",
          r.returncode == 0 and "1 passed" in r.stdout, "; ".join(tail))


def main():
    for exe in ["target/debug/dracwm", "target/debug/dracsettings-gui"]:
        if not os.path.isfile(os.path.join(DRACOS, exe)):
            print(f"missing binary: {exe} — build the workspace first")
            return 1
    os.makedirs(WORK, exist_ok=True)
    case_kill_mid_frame()
    case_corrupt_theme()
    case_bad_client()
    case_auth_flood()
    passed = sum(1 for _, ok in CHECKS if ok)
    print(f"SUMMARY {passed}/{len(CHECKS)}")
    return 0 if passed == len(CHECKS) else 1


if __name__ == "__main__":
    sys.exit(main())
