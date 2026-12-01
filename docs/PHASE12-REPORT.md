# Phase 12 — Desktop Shell Report

Date: 2026-12-01 · Kernel 6.18.65-dracos · QEMU 6.2.0 (distro, KVM) · VPS 129.151.46.67
Plan refs: §11 Phase 12, §2 hard rules, §5 Areas (GUI).
Design: `docs/PHASE12-DESIGN.md` (§3–§3k).

Phase 12 proves the dracOS desktop shell end to end: a layer-shell
shell (`dracdesk` — top panel + launcher + notification centre +
quick settings), a live xdg-shell file manager (`dracfm-gui`), a
live xdg-shell terminal (`dracterm` — the real `dracsh` over a PTY)
and a live xdg-shell software centre (`dracstore-gui` — the real
`dracpkg` repo index + installed records) — all running as Wayland
clients under the Phase 11 `dracwm` compositor, all building against
the dracOS sysroot glibc 2.44, all rendering verified from real PNG
frames (pixel-checked + visually inspected), and the sysroot-built
compositor + shell proven inside a QEMU guest. The M6 gate passed
8/8 items (see §6).

Delivered artefacts (all on the VPS under `~/dracos/`, source in the
local repo `~/workspace/dracos`; gate commit recorded in STATUS.md):

| Artefact | Size (B) | md5 (prefix) / notes |
|---|---|---|
| `target-sysroot/release/dracwm` | 4,753,592 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracwm-test-client` | 1,158,360 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracdesk` | 1,598,544 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracfm-gui` | 1,575,920 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracterm` | 1,543,064 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracstore-gui` | 1,712,160 | sysroot-linked, GLIBC max 2.34 |
| `images/x86_64/initramfs-p12m6-6.18.65-dracos.cpio.gz` (M6 guest image) | 43,958,684 | `a5903061…` |

## 1. M1 — `dracdesk` shell skeleton — DONE 2026-12-01

Top panel (launcher button, 4 workspace pills, UTC clock, tray,
quick settings) + launcher window (search field, app grid from real
`.desktop` files, letter-tile icons, search filter), offscreen
render, `DESK-SELFTEST-OK` (5 apps + 2 skipped). Lib tests 13/13.
Frames pixel-verified + visually inspected. Commit 9c0f737.

## 2. M2 — Notifications + quick settings — DONE 2026-12-01

Notification centre (add/dismiss/list, rendered panel) + quick
settings panel (read-only state display; toggling NOT implemented)
as side panels under the compositor: `dracwm --desk-test`
**SESSION-TEST-OK** — panel + filtered launcher, F2 opens the
notification centre (composited frame validated), Escape closes
it, F3 opens quick settings (validated), Escape closes it, the
launcher frame is validated again (focus restoration), Enter
launches the Marker app, proven by the marker file the launched
app writes. Lib tests included in the 39/39 `dracdesk` total
(lib + bin). Debt: notification centre has no producer yet
(fixtures only — a daemon/protocol is Phase 13 work); QS toggling
is read-only; side panel geometry is fixed (880,56,384x400) and
overflows at 1024x768 guest width; the panel clock never repaints
live (no timer); pointer input to the shell is unimplemented
(keyboard only).

## 3. M3 — `dracfm-gui` file manager — DONE 2026-12-01

Real listing via `dracfm-tui` (dirs first, hidden toggle, sort
cycle), navigation (enter dir / symlink-to-dir, parent, selection
clamp), honestly-labelled Copy/Move/Delete/New Folder stubs,
offscreen render + `FM-SELFTEST-OK`. Lib tests 18/18 + bin 4/4
(22/22). Live xdg-shell client: `dracwm --fm-test`
**SESSION-TEST-OK** (Down/Up/Enter into docs, BackSpace to root,
Escape closes). Guest listing check **19/19** (/etc 12==12,
/usr/bin 199==199 vs `ls`). Frames pixel-verified + visually
inspected. Debt: Copy/Move/Delete/New Folder are stubs (the
dracfm-tui copy/move/delete model exists; wiring it to the GUI is
later work); symlink type labels truncate long targets; kind
letters are the icon stand-in until Phase 13's icon theme; under
the compositor the file-manager window draws its own 8 px ember
bar directly below the compositor's 8 px bar (16 px double bar,
cosmetic).

## 4. M4 — `dracterm` terminal — DONE 2026-12-01

The shell is REAL: `spawn_pty` (libc `openpty` 80x22 + fork;
child setsid + TIOCSCTTY + dup2 + execvp) runs the real `dracsh`,
and `TermState` parses the PTY stream into an 80x22 screen grid +
scrollback (cap 1000): CR/LF/BS/TAB, CSI K/J/H/f/A/B/C/D/G/d, SGR
parsed-and-ignored, UTF-8 split across reads held in a pending
buffer. Render: ember bar, "Terminal" title, meta line, the screen
in 20 px DejaVu Sans Mono, ember cursor block, fixed footer. Lib
tests 19/19 + bin 7/7 (26/26; the M6 flood test makes it 20/20
lib, 27/27 total — see §6.1). Live xdg-shell client:
`dracwm --term-test` **SESSION-TEST-OK** (`echo hello-termtest`
round-trip proven by the TERM-LINE marker, `exit` closes the
window with the shell). One real bug found and fixed in the step:
`print_new_lines` used a length-based end that never advanced
past the first burst, so nothing after it ever printed — a line
is now complete once the cursor has moved past it. Frames
pixel-verified + visually inspected. Debt: SGR colours are parsed
and ignored (monochrome render); no scrollback key yet
(Shift+PageUp needs modifier tracking); Escape closes the window
rather than reaching the shell; Ctrl+C / Ctrl+D do not work yet
(no modifier tracking).

## 5. M5 — `dracstore-gui` software centre — DONE 2026-12-01

The list is REAL: packages come from a `dracpkg` repo index via
the real `parse_index`, installed state from the real
`list_installed` records. Two index paths, labelled honestly on
screen: `load_verified` reads the signature-verified cache
(bad signature / wrong channel-arch / over-cap fails closed);
`load_index_file` parses a bare file only ("parse only, not
signature-verified"). `status_of`: NotInstalled / Installed /
UpdateAvailable. Search (case-insensitive substring) +
installed-only toggle (F2 — `i` is a search character) +
selection clamp. Render: ember bar, "Software Centre" title,
repo line, search field, Install / Remove / Update stub toolbar,
Name / Version / Size / Status columns, letter tiles, fixed
footer. Lib tests 20/20 + bin 5/5 (25/25). Live xdg-shell client:
`dracwm --store-test` **SESSION-TEST-OK** (query "desk" narrows
to `dracdesk`, first Escape clears the query, second closes).
Guest proof **20/20**: real `dracpkg install` of hello-drac
0.1.0 in the QEMU guest (signature verified, no network), then
the store reads it as "1 packages, 1 installed". Frames
pixel-verified + visually inspected. Debt: Install / Remove /
Update are STILL stubs — no write path exists (the GUI install
via dracdo/polkit is later work); the index carries no
description; the store never fetches (`dracpkg update` owns the
network — a stale cache shows stale versions); `load_verified`
has no test against a real signed cache; the 16 px double ember
bar (same M3 class).

## 6. M6 — Gate — DONE 2026-12-01

Gate 8/8 (all logs `build/phase12/p12m6-*` on the VPS):

| # | Item | Result |
|---|---|---|
| 1 | `cargo fmt --check` | **EXIT=0** (`P12M6-FMT6-EXIT=0`, log `p12m6-fmt6.log`, 18 B with the marker — this closes the parent-check note: the earlier fmt logs were 0 bytes with no recorded exit code, so the fmt-0 claim rested on a pulled-back md5 alone. The re-run keeps its output and its exit code.) |
| 2 | Workspace host suite | **EXIT=0 — 1078 passed / 0 failed** (116 `test result: ok` lines, 0 FAILED lines; `p12m6-suite.log`). Up from 965 in M7 (the four Phase 12 crates added the tests). The pre-existing drac-coreutils host-test failure (`chmod_octal_symbolic_reference`) passes in this run. |
| 3 | Sysroot build (x86_64) | **EXIT=0** (`P12M6-SYSROOT-BUILD3-EXIT=0`, screen `dracos-p12m6-sysroot3`). All 26 shipped binaries incl. the four new GUI ones (see artefact table; `dracbuild` is build-only, not shipped — the "27 binaries" wording in the design doc is corrected here). The build was re-run twice after the first green build: build2 after the two break-it fixes (session.rs `try_wait`, dracdesk `--expect-apps`), build3 after the dracterm root-prompt fix (§6.3) — the gate binaries are the final source, not the pre-fix ones. |
| 4 | Sysroot verify | **EXIT=0** (`P12M6-SYSROOT-VERIFY3-EXIT=0`). Linkage + GLIBC max ≤ 2.39 for all 26 binaries; host-loader refusal + sysroot-loader smokes incl. the four Phase 12 GUI selftests (`DESK-SELFTEST-OK`, `FM-SELFTEST-OK`, `TERM-SELFTEST-OK` with the sysroot dracsh, `STORE-SELFTEST-OK`). |
| 5 | Break-it | **17/17, EXIT=0** (`P12M6-BREAKIT2-EXIT=0`, screen `dracos-p12m6-breakit2`, `test-p12m6-breakit.py`): kill shell mid-render (SIGKILL `dracdesk` + restart to SESSION-TEST-OK), corrupt `.desktop` (1 valid + 4 corrupt → apps=1 skipped=4, exit 0, 5 PNGs), bad repo index (truncated / wrong-schema / bad-sha256 → honest non-zero error; bad-signature + tampered-pool lib tests), terminal flood (10,000 lines → scrollback caps at 1000, PTY selftest still green). Run 1 was 14/17 and found two real issues — see §6.1. |
| 6 | QEMU guest compositor + shell run + PNG | **27/27, EXIT=0** (`P12M6-GUEST3-EXIT=0`, screen `dracos-p12m6-guest3`, KVM, 512 MB, plain serial, no virtio-gpu — headless Pixman): boot, root login, sysroot-built GUI binaries present, `dracwm --session-test` SESSION-TEST-OK, `dracwm --desk-test` SESSION-TEST-OK + marker file exists, all four GUI selftests green in the guest, frames extracted (session 19,599 B, desk 29,459 B), clean poweroff, QEMU exit 0. Runs 1–2 found three real issues — see §6.2–§6.3. Frames `build/phase12/frame-m6-guest-session.png` md5 `a4343efe…` (1280x720, 3 colours: ember 393,920 px = bar 10,240 + e2482e window 383,680, blue 383,680, green 144,000 — two tiled windows 640x712 each, float 480x300 straddling the centre seam; visually inspected: ember bar, blue/ember tiles, green float centred on the seam) and `build/phase12/frame-m6-guest-desk.png` md5 `84cdb773…` (1280x720, 268 colours, ember 10,584 px; visually inspected: panel with "dracOS", workspace pills 1–4, clock 19:03, NET/VOL/QS tray, launcher with query "mark", single filtered "Marker" tile, "1 app" footer). |
| 7 | Security review | See §7. No blocking finding. One cleanup done: SSH credentials removed from the p8 staging (§7). |
| 8 | Report + commit | This report; commit — see §8. |

### 6.1 Break-it run 1 — 14/17, two real issues

(a) A killed shell lingered as a zombie: `run_session` only
`wait()`ed its children when the session ended, so a SIGKILLed
`dracdesk` stayed `<defunct>` under `dracwm` for the rest of the
session (proven by `ps`: `Z dracdesk <defunct>`, still there +3 s).
Fix: `child.try_wait()` (+ the lock child) on every
dispatch-loop iteration in `crates/dracwm/src/session.rs` —
`try_wait` reaps and caches the status, so the final `wait()`
stays safe. This is the production loop too (`drm.rs` calls
`run_session`), not a test-only path.

(b) The dracdesk selftest hard-coded the M1 fixture counts (5
apps + 2 skipped), so the corrupt fixture's honest `apps=1
skipped=4` line failed its own assertion and rendered no frames
— a harness bug, not a product bug. Fix: `dracdesk --selftest`
gains `--expect-apps N` / `--expect-skipped N` (defaults 5/2);
the launcher frame validates against the actual app count, and
the "set" filter frame runs only when the fixture has exactly
one "set" match, otherwise it is skipped with a note; the driver
passes `--expect-apps 1 --expect-skipped 4` for the corrupt
fixture. The other three run-1 failures were the same two causes.
Run 2: 17/17.

### 6.2 Guest run 1 — 17/23, the host-cache false pass

`dracwm --session-test` / `--desk-test` failed RC=127:
`libzstd.so.1: cannot open shared object file` — a transitive
dep of libsystemd (with libgcrypt.so.20 and libgpg-error.so.0)
that the packager's loader `--list` check had resolved from the
HOST /etc/ld.so.cache, so the check passed while the guest had
no such lib. Fix: `package-guest-m6.sh` step 5b now completes
the closure from the loader's resolved paths — every lib
resolving outside the staging is copied in (from the sysroot
copy first when one exists — libzstd 1.5.7, libgcrypt,
libgpg-error are all from-source in sysroot/usr/lib64 — else the
host copy), and the re-run `--list` fails unless every lib
resolves from the staging except the guest-provided set from the
sysroot lib64. The lesson: a loader `--list` check is only
honest when no resolved path lies outside the tree being
packaged. The other three selftests passed on run 1 (desk / fm /
store), as did boot, login, binaries-present, and clean poweroff.

### 6.3 Guest run 2 — 19/24, two more real issues

(a) `dracterm --selftest` failed RC=1 in the guest:
`SELFTEST-FAIL: no dracos$ prompt within 10 s` — dracsh prints
`dracos# ` for root and `dracos$ ` otherwise, and the guest
selftest runs as root. Fix: `dracterm --selftest` gains
`wait_for_any` and accepts `dracos$` or `dracos#` as the prompt
needle. Host re-test green (lib 20/20 + bin 7/7,
`TERM-SELFTEST-OK`, `P12M6-SELFTEST3-EXIT=0`); the sysroot
build + verify were re-run after the fix (build3 / verify3)
so the gate binaries are the final source.

(b) `--session-test` / `--desk-test` failed RC=1 with
`SESSION-TEST-FAIL: ListeningSocketSource: RuntimeDirNotSet` —
Smithay needs `XDG_RUNTIME_DIR` for the Wayland socket, and the
guest login shell sets none (on the VPS host it comes from the
systemd user session, /run/user/1001). Fix (harness, not
product): the driver creates /tmp/xdg-runtime (0700) and exports
`XDG_RUNTIME_DIR` before running the compositor. The M7 DRM
guest never hit this because dracinit sets the runtime dir for
the graphical session; the headless guest driver must do it
itself. Run 3: 27/27.

## 7. Cybersecurity review

Host-side + guest-image scans, all read-only (the review never
modifies the tree, except the §7 cleanup below, which removes
credentials from the project's own staging):

- **Sysroot tree:** 0 setuid/setgid FILES, 0 world-writable
  FILES. (253 setgid DIRECTORIES — the known staging-tree
  pattern, umask 002 + setgid parent; delivered images are
  protected by the Phase 10 normalize step.)
- **Phase 12 crates:** no secrets. No network use — no
  `std::net` / `TcpStream` / `UdpSocket` / reqwest / curl in any
  of the four crates (the store never fetches; `dracpkg update`
  owns the network). No telemetry, no licensing, no activation
  in anything built.
- **Guest image** (`initramfs-p12m6`, 1,054 entries, extracted
  read-only and deleted after): 0 setuid/setgid files, 0
  world-writable files. 105 setgid dirs; /bin /etc /usr /sbin
  /lib /lib64 are ubuntu:ubuntu 2775 and /etc/shadow is 0600
  owned by uid 1000 — the KNOWN p8-staging ownership defect
  (pre-normalize staging; the guest runs as root in a throwaway
  QEMU VM and the image is never a deliverable). In the guest uid
  1000 IS drac, so drac could read /etc/shadow in this test image
  — recorded honestly; the fix path (re-package from normalized
  staging) is §8 debt, not a gate blocker.
- **SSH credentials in the image — found, identified, cleaned:**
  the scan found two things. (1) `/home/drac/.ssh/authorized_keys`
  (1 line) holds the `dracos-m4-test` TEST public key (SHA256:
  `ol8t+EtD27e6alg5/uJH9EV0MLEr091yHmar+4Rz9RM`) — the same test
  key M7 identified; its PRIVATE half no longer exists anywhere
  in the VPS workspace (M7 removed `/root/.ssh/id_ed25519` from
  the staging and no other copy remains), so the line grants
  nothing. (2) `/etc/dropbear/` holds private host keys
  (`dropbear_rsa_host_key`, `dropbear_ed25519_host_key`) whose
  public halves fingerprint as `2/dTclpR91OIF7IrhXYwJnIgQaz0dOhEiHoA9AqVgBM`
  (RSA) and `CGjnBTYR2APESw93oi83EwXyYXxW+k9Ryrs3srFXlCk`
  (ED25519), both commented `root@instance-20260517-1406` — these
  are the OCI instance's OWN original host keys, baked into the
  p8 rootfs when it was built on this VPS. Identified WITHOUT
  exposing private material (public halves fingerprinted only).
  Both were removed from the p8 staging (our own artefact; the
  M7 cleanup decision — "future guest packagings carry no SSH
  credentials"), verified: `/etc/dropbear/` empty,
  `/home/drac/.ssh/` empty, no `id_*` / `*_host_key` files left
  in `rootfs-p8/x86_64`. The M6 image in the artefact table
  (md5 `a5903061…`) was packaged BEFORE this cleanup and still
  carries them — recorded honestly; the image is a throwaway test
  artefact that never leaves the VPS. The test guest uses serial
  only (`-net none`); no SSH runs in it.
- **Wayland socket:** no socket left behind on the host after the
  tests (no `wayland-*` in /run/user/1001 or /tmp); the guest's
  socket lived in the per-run /tmp/xdg-runtime inside the VM and
  died with it.

## 8. Completeness debt (open, carried to Phase 13)

From Phase 10 + earlier (unchanged): glibc 2.44 5 CVEs
(upgrade to 2.45 is maintenance debt); Phase 9 debt; armv7
image ships without the C userland; i386 `_llseek` latent gap;
x86_64 live ISO carries the rootfs ownership defect (normalize
fix needed in the live-media pipeline); real-Pi hardware boot
test is an owner checklist item (plan §12.5).

Phase 11 debt (carried): greeter/lock hardcode their palette
constants (migration to dractheme is future work); `dracaccount`
read path needs the write lock, so non-root callers can't list
users; from-source GUI-lib sysroot build + cross-arch GUI sysroot
build (attempted in design only, recorded honestly, not claimed);
guest packaging copies the .so closure into the guest (the guest
rootfs has no GUI libs installed) — M6 closes part of this: the
closure now completes from the sysroot tree (libzstd/libgcrypt/
libgpg-error from sysroot/usr/lib64), but the 18 base libs are
still host copies; lock repaints the full frame per keystroke;
pointer events to the lock surface have nowhere to go;
`--exit-after 0` is code-reviewed only; the idle feed is
synthetic-only; full dracinit-driven graphical login not yet
proven; `draclock`/`dracgreeter` password buffers use `clear()`
only, no zeroize; rsync pull-backs report code 23 on file attrs
(cosmetic, md5-verified).

Phase 12 debt (new / carried):

- Install / Remove / Update in the software centre are stubs —
  no write path exists; the GUI install via dracdo/polkit is
  later work, not this phase.
- fm Copy / Move / Delete / New Folder are stubs — no write path
  exists (the dracfm-tui copy/move/delete model exists; wiring
  it to the GUI is later work).
- Terminal: SGR colours parsed-and-ignored (monochrome); no
  scrollback key; Escape closes the window; Ctrl+C / Ctrl+D
  unimplemented (all need modifier tracking, later work).
- Store: no descriptions in the index; never fetches (stale
  cache shows stale versions); `load_verified` has no test
  against a real signed cache.
- Shell: no icon theme yet (letter tiles; Phase 13 owns it);
  clock UTC only; app grid sorts by file name, not display name;
  no real `/usr/share/dracos/applications` installed anywhere
  yet; launcher is a fullscreen layer surface, not a floating
  centred window; panel clock never repaints live (no timer);
  reopening the launcher after Escape/launch needs a compositor
  keybinding or `dracinit ctl` trigger that does not exist yet;
  pointer input to the shell is unimplemented (keyboard only);
  `DESK_PANEL_HEIGHT` (48) duplicated between dracdesk and
  dracwm; notification centre has no producer yet (fixtures
  only); QS toggling NOT implemented (read-only state display);
  Bluetooth is a stub by design (no backend); side panel geometry
  fixed (880,56,384x400), overflows at 1024x768 guest width; QS
  clock in the fixture frame reads 12:00 while the notifications
  frame reads the live clock (cosmetic); opening a side panel
  hides the launcher (fullscreen opaque side surface).
- The 16 px double ember bar under the compositor (client bar +
  compositor bar) on fm/store windows — cosmetic.
- The M6 guest image (md5 `a5903061…`) predates the §7 SSH
  cleanup and the normalize fix — the next guest packaging from
  the cleaned staging is clean by construction.
- The dracterm selftest's prompt needle accepts `dracos$` or
  `dracos#` (uid-dependent); no unit test pins `wait_for_any`
  — the guest run 3 (as root) is its proof.

## 9. What Phase 12 proves

The desktop shell is real and proven as far as QEMU allows: the
shell, file manager, terminal and software centre build, render,
take keyboard input, launch apps, read real repo data and run in
the guest on the sysroot-built stack. The compositor survives a
killed shell (reaped, restarted), corrupt desktop files, bad repo
indexes and a 10,000-line terminal flood. What it does NOT yet
prove: installing/removing packages from the GUI (stubs), a full
dracinit-driven graphical login in the guest (needs a libinput
keyboard backend in dracwm — no input backend exists yet, all
input so far is synthetic — plus dracwm's persistent `--session`
mode and the `dracwm.service` unit), real hardware (no GPU
anywhere we own), or the live layer-shell settings client
(applying changes is later work).

## 10. Next

Phase 13 via watchdog (per plan §11): icon theme, notification
daemon/protocol, GUI install via dracdo/polkit, fm write path,
terminal colours + modifier keys, and the libinput backend +
dracinit-driven graphical login that Phase 12 still does not
prove.
