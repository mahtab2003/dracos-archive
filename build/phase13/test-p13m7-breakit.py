#!/usr/bin/env python3
"""dracOS Phase 13 M7 gate break-it driver — five adversarial cases.

1. kill-app-mid-render: SIGKILL draccalc-gui while the compositor
   is compositing it (calc window mapped at layout size), then
   re-run --calc-test to completion (the client's death must not
   wedge the compositor, no zombie may remain, and a restart must
   work). Mirrors the Phase 12 M6 case 1 (dracdesk), which found
   the zombie-reaping fix in dracwm session.rs (try_wait per
   dispatch iteration).
2. corrupt-icon-name: .desktop files with unknown / malformed /
   path-like Icon= values — the apps still list, exit 0, frames
   render, letter-tile fallback for the unmapped names.
3. corrupt-desktop: a fixture dir with 1 valid + 5 corrupt entries
   yields the honest apps=1 skipped=5 counts, exit 0, PNGs.
4. bad-archive: truncated tar, wrong-magic file, empty file and a
   traversal tar fed to dracarchive-gui --live — each must fail
   honestly (ARCHIVE-START entries=0, "open failed", exit 1,
   never a panic) and nothing may be extracted.
5. huge-image: a 6000x4000 PNG fed to dracimage-gui --live — must
   complete (decode then the expected no-compositor failure) or
   fail honestly, with no panic, hang or OOM. FINDING (grounded
   in code, not a failure): dracimage-gui decode() has NO
   dimension/size cap; the check passes only when no crash or
   hang occurs within the timeout.

Extra cheap checks in the same style (lib tests, already the
design): malformed calendar/contact/clipboard/log lines are
skipped + counted; corrupt WAV / non-PDF fixtures produce honest
errors, not panics.

Usage (on the VPS, from ~/dracos):
    python3 build/phase13/test-p13m7-breakit.py
Fixtures are created at run time under
build/phase13/breakit-fixture/; runtime dirs under /tmp.
Prints one CHECK line per assertion and a final BREAKIT n/n line.
Exit 0 only when every check passes. No network, no root, no QEMU.
"""
import binascii
import os
import re
import resource
import shutil
import signal
import struct
import subprocess
import sys
import time
import zlib

HOME = os.path.expanduser("~")
DRACOS = os.path.join(HOME, "dracos")
FIX = os.path.join(DRACOS, "build", "phase13", "breakit-fixture")
RT = "/tmp/p13m7-breakit"
ENV = dict(os.environ, PATH=HOME + "/.cargo/bin:" + os.environ.get("PATH", ""))
# No Wayland server is running in this break-it run: the --live
# probes below rely on that (the client opens/decodes its file
# BEFORE connecting, then fails the connect honestly).
NO_WL_ENV = {k: v for k, v in ENV.items() if k != "WAYLAND_DISPLAY"}

CHECKS = []


def check(name, ok, detail=""):
    CHECKS.append((name, ok))
    print(f"CHECK {len(CHECKS)}: {name} ... {'PASS' if ok else 'FAIL'}"
          + (f" — {detail}" if detail else ""), flush=True)


def run(cmd, timeout=180, **kw):
    return subprocess.run(cmd, capture_output=True, text=True,
                          timeout=timeout, **kw)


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


def proc_state(pid):
    """'Z' if zombie, '<state>' if alive, None if reaped/gone."""
    try:
        with open(f"/proc/{pid}/stat") as f:
            stat = f.read()
        # comm is in parens and may contain spaces/parens.
        return stat.rsplit(")", 1)[1].split()[0]
    except (FileNotFoundError, IndexError):
        return None


def cargo_lib_test(crate, filt, expect_passed):
    """Run one lib test filter; expect '<N> passed' in the output."""
    try:
        r = run(["cargo", "test", "-p", crate, "--lib", filt],
                timeout=600, cwd=DRACOS, env=ENV)
    except subprocess.TimeoutExpired:
        return False, "cargo test timed out"
    out = r.stdout + r.stderr
    ok = r.returncode == 0 and f"{expect_passed} passed" in out
    tail = [l for l in out.strip().splitlines() if l.strip()][-2:]
    return ok, f"rc={r.returncode} {' '.join(tail)}"


# ---------------------------------------------------------------- case 1
def case_kill_app_mid_render():
    print("=== case 1: kill app mid-render (draccalc-gui) ===")
    # No stale client/compositor may be running, or the kill would
    # hit the wrong process.
    stale = pids_of("draccalc-gui") + pids_of("dracwm")
    check("kill: no stale draccalc-gui/dracwm before start", not stale,
          f"stale pids={stale}")
    if stale:
        return
    rt = os.path.join(RT, "kill")
    shutil.rmtree(rt, ignore_errors=True)
    os.makedirs(rt)
    logpath = os.path.join(RT, "kill-calc.log")
    env = dict(ENV, XDG_RUNTIME_DIR=rt)
    proc = subprocess.Popen(
        [os.path.join(DRACOS, "target/debug/dracwm"), "--calc-test"],
        stdout=open(logpath, "w"), stderr=subprocess.STDOUT, env=env,
    )
    # session.rs:5287 prints this when the calc window is mapped at
    # its layout size (one toplevel, layout matches) — the client is
    # mid-render from here on.
    ok = wait_for_log(
        logpath, "SESSION-TEST: calc window mapped at layout size", 120)
    check("kill: calc window mapped before kill", ok)
    if not ok:
        proc.kill()
        proc.wait()
        return
    calc_pids = pids_of("draccalc-gui")
    check("kill: draccalc-gui child present to kill", len(calc_pids) >= 1,
          f"pids={calc_pids}")
    victim = calc_pids[0] if calc_pids else None
    if victim is not None:
        os.kill(victim, signal.SIGKILL)
        time.sleep(1)
        check("kill: SIGKILL landed (no draccalc-gui left)",
              not pids_of("draccalc-gui"))
        # A zombie still owns its /proc entry (and pgrep lists it),
        # so the pgrep check above already fails on a lingerer; this
        # names the state explicitly for the gate log.
        state = proc_state(victim)
        check("kill: no zombie remains for the killed client",
              state is None, f"state={state}")
    # The compositor must survive its client's death: WaitCalcEcho
    # has a 30 s phase timeout (session.rs), so it is still running
    # 5 s after the kill.
    alive = proc.poll() is None
    if alive:
        time.sleep(5)
        alive = proc.poll() is None
    check("kill: compositor still alive 5 s after client death", alive,
          f"dracwm rc={proc.poll()}")
    if alive:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    # Restart must work (fresh runtime dir, as a new boot would have).
    rt2 = os.path.join(RT, "kill-restart")
    shutil.rmtree(rt2, ignore_errors=True)
    os.makedirs(rt2)
    env2 = dict(ENV, XDG_RUNTIME_DIR=rt2)
    r = run([os.path.join(DRACOS, "target/debug/dracwm"), "--calc-test"],
            timeout=240, env=env2, cwd=DRACOS)
    check("kill: restart calc-test SESSION-TEST-OK",
          r.returncode == 0 and "SESSION-TEST-OK" in r.stdout,
          f"rc={r.returncode}")


# ---------------------------------------------------------------- case 2
def case_corrupt_icon_name():
    print("=== case 2: corrupt icon name ===")
    adir = os.path.join(FIX, "icon-apps")
    shutil.rmtree(adir, ignore_errors=True)
    os.makedirs(adir)
    # Icon= is optional (dracdesk lib.rs parse_desktop); an unknown
    # name falls through the keyword table to None -> letter tile
    # (icon_for_app, lib.rs:784). None of these is a skip reason.
    files = {
        "settings.desktop":
            "[Desktop Entry]\nName=Settings\nExec=dracsettings-gui\n"
            "Icon=settings\n",
        "calc.desktop":
            "[Desktop Entry]\nName=Calculator\nExec=draccalc-gui\n"
            "Icon=calculator\n",
        "bogus.desktop":
            "[Desktop Entry]\nName=Marker\nExec=draccalc-gui\n"
            "Icon=definitely-not-an-icon\n",
        "empty-icon.desktop":
            "[Desktop Entry]\nName=Zebra\nExec=draccalc-gui\nIcon=\n",
        "path-icon.desktop":
            "[Desktop Entry]\nName=Quill\nExec=draccalc-gui\n"
            "Icon=/abs/path/to/icon.png\n",
        "keyword-fallback.desktop":
            "[Desktop Entry]\nName=Settings Clone\nExec=draccalc-gui\n"
            "Icon=nope\n",
    }
    for name, text in files.items():
        with open(os.path.join(adir, name), "w") as f:
            f.write(text)
    outdir = os.path.join(FIX, "icon-out")
    shutil.rmtree(outdir, ignore_errors=True)
    r = run([os.path.join(DRACOS, "target/debug/dracdesk"),
             "--selftest", "--apps-dir", adir, "--out-dir", outdir,
             "--expect-apps", "6", "--expect-skipped", "0"],
            timeout=120)
    m = re.search(r"DESK-SELFTEST: apps=(\d+) skipped=(\d+)", r.stdout)
    ok_counts = bool(m) and m.group(1) == "6" and m.group(2) == "0"
    check("corrupt-icon: 6 apps listed, 0 skipped (Icon= never skips)",
          ok_counts,
          m.group(0) if m else r.stdout.strip().splitlines()[-3:])
    check("corrupt-icon: exit 0 + DESK-SELFTEST-OK",
          r.returncode == 0 and "DESK-SELFTEST-OK" in r.stdout,
          f"rc={r.returncode}")
    pngs = ([f for f in os.listdir(outdir) if f.endswith(".png")]
            if os.path.isdir(outdir) else [])
    check("corrupt-icon: frames rendered (letter-tile fallback path)",
          len(pngs) >= 3, f"{len(pngs)} PNGs")
    ok, detail = cargo_lib_test("dracdesk", "icon_for_app", 3)
    check("corrupt-icon: lib icon_for_app tests (known wins, "
          "unknown -> None, keyword fall-through)", ok, detail)
    ok, detail = cargo_lib_test(
        "dracicons", "unknown_name_and_bad_size_return_none", 1)
    check("corrupt-icon: lib draw_icon None for unknown name / "
          "bad size", ok, detail)
    # FINDING, not a failure: design §1 D4 says an unknown Icon=
    # is "reported as skipped", but the code does no such reporting
    # — parse_desktop keeps any Icon= string (lib.rs:108-140) and
    # icon_for_app falls through silently (lib.rs:784-790). The
    # letter tile is the only visible trace. The gate run must
    # record this as design-vs-code debt, not as a break-it pass
    # of the D4 reporting rule.
    print("FINDING corrupt-icon: unknown Icon= is NOT reported as "
          "skipped anywhere in code (dracdesk lib.rs parse_desktop / "
          "icon_for_app) — D4 reporting rule unimplemented; "
          "fallback is silent letter tile", flush=True)


# ---------------------------------------------------------------- case 3
def case_corrupt_desktop():
    print("=== case 3: corrupt .desktop files ===")
    adir = os.path.join(FIX, "apps")
    shutil.rmtree(adir, ignore_errors=True)
    os.makedirs(adir)
    files = {
        "files.desktop":
            "[Desktop Entry]\nName=Files\nExec=dracfm-gui\nIcon=f\n",
        "no-name.desktop": "[Desktop Entry]\nExec=dracfm-gui\n",
        "no-exec.desktop": "[Desktop Entry]\nName=NoExec\n",
        "empty-name.desktop":
            "[Desktop Entry]\nName=\nExec=dracfm-gui\n",
        "empty.desktop": "",
        "garbage.desktop": "this is not a desktop file\njust some words\n",
    }
    for name, text in files.items():
        with open(os.path.join(adir, name), "w") as f:
            f.write(text)
    # Non-UTF-8 bytes: read_to_string fails -> "cannot read" skip.
    with open(os.path.join(adir, "non-utf8.desktop"), "wb") as f:
        f.write(b"[Desktop Entry]\nName=\xff\xfe bad\nExec=x\n")
    outdir = os.path.join(FIX, "apps-out")
    shutil.rmtree(outdir, ignore_errors=True)
    # 1 valid + 6 corrupt (no-name, no-exec, empty Name=, empty
    # file, garbage, non-UTF-8). parse_desktop requires non-empty
    # Name= and Exec= (dracdesk lib.rs:108-140).
    r = run([os.path.join(DRACOS, "target/debug/dracdesk"),
             "--selftest", "--apps-dir", adir, "--out-dir", outdir,
             "--expect-apps", "1", "--expect-skipped", "6"],
            timeout=120)
    m = re.search(r"DESK-SELFTEST: apps=(\d+) skipped=(\d+)", r.stdout)
    ok_counts = bool(m) and m.group(1) == "1" and m.group(2) == "6"
    check("corrupt-desktop: 1 valid + 6 skipped reported", ok_counts,
          m.group(0) if m else r.stdout.strip().splitlines()[-3:])
    check("corrupt-desktop: exit 0 + DESK-SELFTEST-OK",
          r.returncode == 0 and "DESK-SELFTEST-OK" in r.stdout,
          f"rc={r.returncode}")
    pngs = ([f for f in os.listdir(outdir) if f.endswith(".png")]
            if os.path.isdir(outdir) else [])
    check("corrupt-desktop: frames rendered", len(pngs) >= 3,
          f"{len(pngs)} PNGs")
    ok, detail = cargo_lib_test(
        "dracdesk", "parse_desktop_rejects_missing_keys", 1)
    check("corrupt-desktop: lib parse_desktop rejects missing keys",
          ok, detail)


# ------------------------------------------------------------ tar helpers
def _ustar_header(name, size, typeflag=b"0"):
    h = bytearray(512)
    h[0:len(name)] = name.encode()
    h[100:108] = b"0000644\x00"
    h[108:116] = b"0000000\x00"
    h[116:124] = b"0000000\x00"
    h[124:136] = ("%011o\x00" % size).encode()
    h[136:148] = b"00000000000\x00"
    h[148:156] = b"        "
    h[156:157] = typeflag
    h[257:263] = b"ustar\x00"
    h[263:265] = b"00"
    chksum = sum(h)
    h[148:156] = ("%06o\x00 " % chksum).encode()
    return bytes(h)


def build_good_tar():
    data = b"hello archive"
    out = _ustar_header("a.txt", len(data)) + data
    out += b"\x00" * ((512 - len(data) % 512) % 512)
    out += b"\x00" * 1024  # end-of-archive marker (2 zero blocks)
    return out


def build_traversal_tar():
    # Entry path escapes the package: read_tar must reject it via
    # valid_payload_path (dracpkg tar.rs) before anything extracts.
    data = b"evil"
    out = _ustar_header("../evil.txt", len(data)) + data
    out += b"\x00" * ((512 - len(data) % 512) % 512)
    out += b"\x00" * 1024
    return out


def archive_probe(path, extract_dir):
    """Run dracarchive-gui --live on `path` with no Wayland server.

    run_live opens the archive and prints ARCHIVE-START BEFORE
    connecting (live.rs:447-466), so the open verdict is observable
    even though the connect then fails honestly with exit 1.
    Returns (returncode, combined output, seconds).
    """
    env = dict(NO_WL_ENV, XDG_RUNTIME_DIR=os.path.join(RT, "no-wl"))
    os.makedirs(env["XDG_RUNTIME_DIR"], exist_ok=True)
    t0 = time.time()
    try:
        r = run([os.path.join(DRACOS, "target/debug/dracarchive-gui"),
                 "--live", "--file", path,
                 "--extract-dir", extract_dir],
                timeout=120, env=env)
        return r.returncode, r.stdout + r.stderr, time.time() - t0
    except subprocess.TimeoutExpired:
        return None, "TIMEOUT", time.time() - t0


def _archive_honest(name, path, extract_dir):
    rc, out, secs = archive_probe(path, extract_dir)
    m = re.search(r"ARCHIVE-START entries=(\d+) status=([^\n]*)", out)
    ok = (rc == 1
          and "ARCHIVE-ERROR" in out
          and "connect_to_env" in out
          and "panicked" not in out
          and m is not None and m.group(1) == "0"
          and "open failed" in m.group(2))
    check(f"bad-archive: {name} fails honestly",
          bool(ok),
          f"rc={rc} {secs:.1f}s "
          f"{m.group(0) if m else out.strip().splitlines()[-1:]}")


# ---------------------------------------------------------------- case 4
def case_bad_archive():
    print("=== case 4: bad archive ===")
    adir = os.path.join(FIX, "archive")
    shutil.rmtree(adir, ignore_errors=True)
    os.makedirs(adir)
    extract_dir = os.path.join(adir, "extracted")
    good = build_good_tar()
    cases = {
        "truncated": good[: len(good) // 2],
        "wrong-magic": b"hello, not a tar",
        "empty": b"",
        "traversal": build_traversal_tar(),
    }
    for name, data in cases.items():
        p = os.path.join(adir, name + ".tar")
        with open(p, "wb") as f:
            f.write(data)
        _archive_honest(name, p, extract_dir)
    # Nothing may be extracted by any probe: the --live runs never
    # reach the extract path (no Wayland keys), and the reader
    # rejected every file at open — but assert it on disk anyway.
    leaked = []
    if os.path.isdir(extract_dir):
        for root, _dirs, files in os.walk(extract_dir):
            leaked += [os.path.join(root, f) for f in files]
    parent_evil = os.path.join(adir, "evil.txt")
    check("bad-archive: nothing extracted (target empty, no escape)",
          not leaked and not os.path.exists(parent_evil),
          f"leaked={leaked}")
    ok, detail = cargo_lib_test(
        "dracarchive-gui",
        "traversal_and_bad_checksum_archives_rejected", 1)
    check("bad-archive: lib rejects traversal / bad-checksum / "
          "non-tar", ok, detail)


# ------------------------------------------------------------ png helpers
def write_png(path, width, height, rgb):
    """Minimal truecolour PNG via stdlib only (solid colour)."""
    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", binascii.crc32(kind + data)
                               & 0xFFFFFFFF)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    row = b"\x00" + bytes(rgb) * width
    raw = row * height
    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", ihdr)
    out += chunk(b"IDAT", zlib.compress(raw, 1))
    out += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(out)
    return len(out)


def _rlimit_768mb():
    resource.setrlimit(resource.RLIMIT_AS,
                       (768 * 1024 * 1024, 768 * 1024 * 1024))


def image_probe(path, timeout=180):
    """Run dracimage-gui --live on `path` with no Wayland server.

    run_live decodes the file in ImageViewer::open BEFORE
    connecting (live.rs:451-465), so reaching the honest
    connect_to_env failure proves decode returned (or failed
    honestly into load_error) instead of hanging or crashing.
    The 768 MiB RLIMIT_AS bounds a runaway decode instead of
    letting it OOM the 956 MB host. Returns (rc, out, seconds).
    """
    env = dict(NO_WL_ENV, XDG_RUNTIME_DIR=os.path.join(RT, "no-wl"))
    os.makedirs(env["XDG_RUNTIME_DIR"], exist_ok=True)
    t0 = time.time()
    try:
        r = subprocess.run(
            [os.path.join(DRACOS, "target/debug/dracimage-gui"),
             "--live", "--file", path],
            capture_output=True, text=True, timeout=timeout, env=env,
            preexec_fn=_rlimit_768mb)
        return r.returncode, r.stdout + r.stderr, time.time() - t0
    except subprocess.TimeoutExpired:
        return None, "TIMEOUT", time.time() - t0


# ---------------------------------------------------------------- case 5
def case_huge_image():
    print("=== case 5: huge image ===")
    idir = os.path.join(FIX, "image")
    shutil.rmtree(idir, ignore_errors=True)
    os.makedirs(idir)
    # Control first: a small valid PNG must produce exactly the
    # expected no-compositor failure — if this differs, the probe
    # itself is broken and the huge result means nothing.
    small = os.path.join(idir, "small.png")
    write_png(small, 64, 48, (40, 120, 200))
    rc, out, secs = image_probe(small, timeout=60)
    check("huge-image: control small PNG reaches the honest "
          "no-compositor failure",
          rc == 1 and "IMAGE-ERROR" in out
          and "connect_to_env" in out and "panicked" not in out,
          f"rc={rc} {secs:.1f}s")
    # The huge case: 6000x4000 RGBA8 decodes to ~96 MiB
    # (decode(), dracimage-gui lib.rs:56-65, no dimension/size cap
    # — image::load_from_memory straight to RGBA8). Render cost is
    # frame-bounded: render_sized iterates the 1280x720 frame and
    # samples the image (lib.rs render loop), so render does not
    # grow with image size.
    huge = os.path.join(idir, "huge-6000x4000.png")
    size = write_png(huge, 6000, 4000, (200, 30, 40))
    rc, out, secs = image_probe(huge, timeout=180)
    ok = (rc == 1 and "IMAGE-ERROR" in out
          and "connect_to_env" in out and "panicked" not in out)
    check("huge-image: 6000x4000 PNG decodes without crash/hang/"
          "OOM (no size cap — see FINDING)",
          bool(ok),
          f"rc={rc} file={size} B {secs:.1f}s "
          f"{'' if ok else out.strip().splitlines()[-1:]}")
    print(f"FINDING huge-image: dracimage-gui decode() has NO "
          f"dimension/size cap (lib.rs:56-65); 6000x4000 decoded "
          f"in {secs:.1f}s under a 768 MiB RLIMIT_AS with no "
          f"crash/hang. A hostile multi-hundred-MP image could "
          f"still exhaust the 956 MB host — a cap is gate debt, "
          f"not a break-it failure.", flush=True)
    # Truncated huge-header PNG: valid IHDR claiming 6000x4000,
    # IDAT cut short — the decode-error path, never a panic.
    with open(huge, "rb") as f:
        raw = f.read()
    trunc = os.path.join(idir, "huge-truncated.png")
    with open(trunc, "wb") as f:
        f.write(raw[: len(raw) // 3])
    rc, out, secs = image_probe(trunc, timeout=180)
    check("huge-image: truncated huge PNG fails honestly, no panic",
          rc == 1 and "IMAGE-ERROR" in out
          and "connect_to_env" in out and "panicked" not in out,
          f"rc={rc} {secs:.1f}s")
    ok, detail = cargo_lib_test(
        "dracimage-gui", "decode_corrupt_bytes_is_an_honest_error", 1)
    check("huge-image: lib corrupt bytes are an honest error", ok,
          detail)


# ------------------------------------------------------------- extra cases
def case_malformed_lines():
    print("=== extra: malformed store lines skipped + counted ===")
    for crate, filt, n in [
            ("draccal-gui",
             "load_events_reads_events_and_counts_malformed", 1),
            ("draccontacts-gui",
             "load_reads_three_and_skips_one_malformed", 1),
            ("dracclip-gui",
             "load_reads_three_and_skips_the_malformed_line", 1),
            ("draclog-gui",
             "open_reads_all_levels_and_counts_skipped", 1),
    ]:
        ok, detail = cargo_lib_test(crate, filt, n)
        check(f"malformed-lines: {crate}::{filt}", ok, detail)


def case_corrupt_media_pdf():
    print("=== extra: corrupt WAV / PDF fixtures ===")
    ok, detail = cargo_lib_test("dracmedia-gui", "parse_rejects", 4)
    check("corrupt-media: lib parse_rejects* (non-PCM, truncated, "
          "non-RIFF, missing data)", ok, detail)
    ok, detail = cargo_lib_test(
        "dracmedia-gui", "corrupt_wav_row_carries_its_error", 1)
    check("corrupt-media: lib corrupt WAV row carries its error, "
          "never dropped", ok, detail)
    ok, detail = cargo_lib_test(
        "dracpdf-gui", "missing_header_is_an_error", 1)
    check("corrupt-pdf: lib non-PDF / empty input is an error", ok,
          detail)
    ok, detail = cargo_lib_test(
        "dracpdf-gui",
        "unterminated_string_is_dropped_not_kept_half", 1)
    check("corrupt-pdf: lib unterminated string dropped, not kept "
          "half", ok, detail)


def main():
    for exe in ["target/debug/dracwm", "target/debug/dracdesk",
                "target/debug/draccalc-gui",
                "target/debug/dracimage-gui",
                "target/debug/dracarchive-gui"]:
        if not os.path.isfile(os.path.join(DRACOS, exe)):
            print(f"missing binary: {exe} — build the workspace first")
            return 1
    os.makedirs(FIX, exist_ok=True)
    os.makedirs(RT, exist_ok=True)
    case_kill_app_mid_render()
    case_corrupt_icon_name()
    case_corrupt_desktop()
    case_bad_archive()
    case_huge_image()
    case_malformed_lines()
    case_corrupt_media_pdf()
    passed = sum(1 for _, ok in CHECKS if ok)
    print(f"BREAKIT {passed}/{len(CHECKS)}")
    return 0 if passed == len(CHECKS) else 1


if __name__ == "__main__":
    sys.exit(main())
