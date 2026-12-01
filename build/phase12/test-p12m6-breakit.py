#!/usr/bin/env python3
"""dracOS Phase 12 M6 break-it driver — four adversarial cases.

1. kill-shell-mid-render: SIGKILL the dracdesk shell while the
   compositor is compositing it (desk-test mapped), then re-run the
   desk test to completion (the shell's death must not wedge the
   compositor, and a restart must work).
2. corrupt-desktop: dracdesk selftest against an apps dir with 1
   valid + 4 corrupt .desktop files (missing Name, missing Exec,
   empty, garbage) — must exit 0, report apps=1 skipped=4.
3. bad-repo-index: dracstore-gui --index on a truncated index, a
   wrong-schema index, and a bad-sha256 index — each must fail
   with an honest error (non-zero exit, "index load failed", no
   STORE-INDEX-OK, never a fake list); plus the lib tests proving
   a bad signature / tampered pool fails closed in dracpkg.
4. terminal-flood: 10,000 lines in one feed into dracterm's
   TermState (new lib test) — scrollback caps at 1000, oldest
   evicted, render still completes; plus the real PTY selftest
   still green afterwards.

Usage (on the VPS, from ~/dracos):
    python3 build/phase12/test-p12m6-breakit.py
Prints one CHECK line per assertion and a final SUMMARY n/n line.
Exit 0 only when every check passes.
"""
import os
import re
import shutil
import signal
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
DRACOS = os.path.join(HOME, "dracos")
WORK = "/tmp/p12m6-breakit"
ENV = dict(os.environ, PATH=HOME + "/.cargo/bin:" + os.environ.get("PATH", ""))

CHECKS = []


def check(name, ok, detail=""):
    CHECKS.append((name, ok))
    print(f"{'PASS' if ok else 'FAIL'} {name}" + (f" — {detail}" if detail else ""))


def run(cmd, timeout=180, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, **kw)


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


def pids_of(name):
    r = run(["pgrep", "-x", name], timeout=10)
    if r.returncode != 0:
        return []
    return [int(p) for p in r.stdout.split() if p.strip()]


def case_kill_shell_mid_render():
    print("=== case 1: kill shell mid-render ===")
    # No stale shell/compositor may be running, or the kill would
    # hit the wrong process.
    stale = pids_of("dracdesk") + pids_of("dracwm")
    check("kill: no stale dracdesk/dracwm before start", not stale,
          f"stale pids={stale}")
    if stale:
        return
    rt = os.path.join(WORK, "kill")
    shutil.rmtree(rt, ignore_errors=True)
    os.makedirs(rt)
    logpath = os.path.join(WORK, "kill-desk.log")
    env = dict(ENV, XDG_RUNTIME_DIR=rt)
    proc = subprocess.Popen(
        [os.path.join(DRACOS, "target/debug/dracwm"), "--desk-test"],
        stdout=open(logpath, "w"), stderr=subprocess.STDOUT, env=env,
    )
    ok = wait_for_log(logpath, "SESSION-TEST: desk layer surfaces mapped", 120)
    check("kill: shell mapped before kill", ok)
    if not ok:
        proc.kill()
        proc.wait()
        return
    shell_pids = pids_of("dracdesk")
    check("kill: dracdesk child present to kill", len(shell_pids) >= 1,
          f"pids={shell_pids}")
    if shell_pids:
        for pid in shell_pids:
            os.kill(pid, signal.SIGKILL)
        time.sleep(1)
        check("kill: SIGKILL landed (no dracdesk left)",
              not pids_of("dracdesk"))
    # The compositor must survive its client's death.
    alive = proc.poll() is None
    if alive:
        time.sleep(5)
        alive = proc.poll() is None
    check("kill: compositor still alive 5s after shell death", alive,
          f"dracwm rc={proc.poll()}")
    if alive:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    # Restart must work (fresh runtime dir, as a new boot would have).
    rt2 = os.path.join(WORK, "kill-restart")
    shutil.rmtree(rt2, ignore_errors=True)
    os.makedirs(rt2)
    env2 = dict(ENV, XDG_RUNTIME_DIR=rt2)
    r = run([os.path.join(DRACOS, "target/debug/dracwm"), "--desk-test"],
            timeout=240, env=env2)
    check("kill: restart desk-test SESSION-TEST-OK",
          r.returncode == 0 and "SESSION-TEST-OK" in r.stdout,
          f"rc={r.returncode}")


def case_corrupt_desktop():
    print("=== case 2: corrupt .desktop files ===")
    adir = os.path.join(WORK, "apps")
    shutil.rmtree(adir, ignore_errors=True)
    os.makedirs(adir)
    files = {
        "files.desktop": "[Desktop Entry]\nName=Files\nExec=dracfm-gui\nIcon=f\n",
        "no-name.desktop": "[Desktop Entry]\nExec=dracfm-gui\n",
        "no-exec.desktop": "[Desktop Entry]\nName=NoExec\n",
        "empty.desktop": "",
        "garbage.desktop": "this is not a desktop file\njust some words\n",
    }
    for name, text in files.items():
        with open(os.path.join(adir, name), "w") as f:
            f.write(text)
    outdir = os.path.join(WORK, "apps-out")
    shutil.rmtree(outdir, ignore_errors=True)
    r = run([os.path.join(DRACOS, "target/debug/dracdesk"),
             "--selftest", "--apps-dir", adir, "--out-dir", outdir,
             "--expect-apps", "1", "--expect-skipped", "4"],
            timeout=120)
    m = re.search(r"DESK-SELFTEST: apps=(\d+) skipped=(\d+)", r.stdout)
    ok_counts = bool(m) and m.group(1) == "1" and m.group(2) == "4"
    check("corrupt-desktop: 1 valid + 4 skipped reported", ok_counts,
          m.group(0) if m else r.stdout.strip().splitlines()[-3:])
    check("corrupt-desktop: exit 0 + DESK-SELFTEST-OK",
          r.returncode == 0 and "DESK-SELFTEST-OK" in r.stdout,
          f"rc={r.returncode}")
    pngs = [f for f in os.listdir(outdir) if f.endswith(".png")] if os.path.isdir(outdir) else []
    check("corrupt-desktop: frames rendered", len(pngs) >= 3,
          f"{len(pngs)} PNGs")


def bad_index_case(name, text):
    idir = os.path.join(WORK, "bad-index")
    os.makedirs(idir, exist_ok=True)
    path = os.path.join(idir, name + ".json")
    with open(path, "w") as f:
        f.write(text)
    outdir = os.path.join(WORK, "bad-index-out-" + name)
    shutil.rmtree(outdir, ignore_errors=True)
    r = run([os.path.join(DRACOS, "target/debug/dracstore-gui"),
             "--index", path, "--out-dir", outdir],
            timeout=120)
    out = r.stdout + r.stderr
    ok = (r.returncode != 0 and "index load failed" in out
          and "STORE-INDEX-OK" not in out)
    check(f"bad-index: {name} fails honestly", ok,
          f"rc={r.returncode} tail={out.strip().splitlines()[-1:]}")


def case_bad_repo_index():
    print("=== case 3: bad repo index ===")
    bad_index_case("truncated",
                   '{"repo": "dracos", "channel": "stable", "arch": "x86_64", "packages": [{"name": "x"')
    bad_index_case("wrong-schema", '{"repo": "other"}')
    bad_index_case("bad-sha256",
                   '{\n  "repo": "dracos",\n  "channel": "stable",\n  "arch": "x86_64",\n'
                   '  "generated": "2026-12-01",\n  "packages": [\n'
                   '    {"name": "aaa", "version": "0.1.0", "arch": "x86_64", '
                   '"file": "pool/aaa_0.1.0_x86_64.drac", '
                   '"sha256": "' + "z" * 64 + '", "size": 475}\n  ]\n}\n')
    r = run(["cargo", "test", "-p", "dracstore-gui", "--lib",
             "bad_index_is_an_error_not_a_partial_list"],
            timeout=300, cwd=DRACOS, env=ENV)
    check("bad-index: lib bad-index test passes",
          r.returncode == 0 and "1 passed" in r.stdout,
          (r.stdout + r.stderr).strip().splitlines()[-2:])
    r = run(["cargo", "test", "-p", "dracpkg", "--lib",
             "client_update_rejects_bad_signature_and_keeps_cache"],
            timeout=300, cwd=DRACOS, env=ENV)
    check("bad-index: bad signature fails closed (dracpkg lib)",
          r.returncode == 0 and "1 passed" in r.stdout,
          (r.stdout + r.stderr).strip().splitlines()[-2:])
    r = run(["cargo", "test", "-p", "dracpkg", "--lib",
             "client_download_rejects_tampered_pool"],
            timeout=300, cwd=DRACOS, env=ENV)
    check("bad-index: tampered pool rejected (dracpkg lib)",
          r.returncode == 0 and "1 passed" in r.stdout,
          (r.stdout + r.stderr).strip().splitlines()[-2:])


def case_terminal_flood():
    print("=== case 4: terminal flood ===")
    r = run(["cargo", "test", "-p", "dracterm", "--lib",
             "flood_ten_thousand_lines_in_one_chunk_caps_scrollback"],
            timeout=300, cwd=DRACOS, env=ENV)
    check("flood: 10,000 lines cap at 1000, render completes",
          r.returncode == 0 and "1 passed" in r.stdout,
          (r.stdout + r.stderr).strip().splitlines()[-2:])
    outdir = os.path.join(WORK, "flood-term-out")
    shutil.rmtree(outdir, ignore_errors=True)
    r = run([os.path.join(DRACOS, "target/debug/dracterm"),
             "--selftest", "--out-dir", outdir],
            timeout=120)
    check("flood: real PTY selftest still green after flood test",
          r.returncode == 0 and "TERM-SELFTEST-OK" in r.stdout,
          f"rc={r.returncode}")


def main():
    for exe in ["target/debug/dracwm", "target/debug/dracdesk",
                "target/debug/dracstore-gui", "target/debug/dracterm"]:
        if not os.path.isfile(os.path.join(DRACOS, exe)):
            print(f"missing binary: {exe} — build the workspace first")
            return 1
    os.makedirs(WORK, exist_ok=True)
    case_kill_shell_mid_render()
    case_corrupt_desktop()
    case_bad_repo_index()
    case_terminal_flood()
    passed = sum(1 for _, ok in CHECKS if ok)
    print(f"SUMMARY {passed}/{len(CHECKS)}")
    return 0 if passed == len(CHECKS) else 1


if __name__ == "__main__":
    sys.exit(main())
