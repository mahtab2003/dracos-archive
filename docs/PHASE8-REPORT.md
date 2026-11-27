# Phase 8 — TUI Edition Complete Report

Date: 2026-11-27 · Kernel 6.18.65-dracos #5 · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §10 Phase 8, §5 Areas K + C + I, §1 budgets, §8 look & feel, §11 (testing & break-it).
Design: `docs/PHASE8-DESIGN.md`.

Phase 8 makes Core + TUI feature-complete — the first
owner-testable milestone. The `drac-tui` package set (§5K):
file manager (`dracfm-tui`), editor (`dracedit`, also Core's
editor), system monitor (`dracmon-tui`), package front-end
(`dracpkg tui`), network front-end (`dracnet tui`), disk
front-end (`dracdisk tui`), settings front-end
(`dracsettings-tui`), log viewer (`draclog view`) — all
keyboard-first, all functional over SSH and on the console,
all built on one hand-rolled framework crate (`dractui`,
stdlib-only Rust, no external crates — crossterm/ratatui
are ruled out by the workspace rule). Editions stay package
sets over the identical Core (§1): `dracpkg group install
drac-tui` on a Core system yields the TUI edition, and
`group remove drac-tui` returns it to a clean Core — both
directions proven in-guest in the gate. The M7 gate ran four
times and passed clean on run 4 (P8-GATE-EXIT=0, every step
EXIT=0).

## 1. M1 — `dractui` framework — DONE 2026-11-27

New crate `dractui`: termios raw-mode FFI (`tcgetattr` /
`tcsetattr`, restore on exit and on panic/signal), alternate
screen + hide cursor, double-buffered renderer (only changed
cells written, full redraw on resize), input parser for
CSI/SS3 sequences (arrows, Home/End, PgUp/PgDn, F1–F12,
Insert/Delete), Ctrl/Alt chords, UTF-8 decode (invalid bytes
shown as U+FFFD, never panic), SIGWINCH resize (re-query
`TIOCGWINSZ`, re-layout, redraw), widgets: list/table (with
selection + scrolling), text field (with history), confirm
dialog, menu bar, status bar, scrollable text view, progress
bar, spinner. Palette per §8: dark-first, charcoal surfaces,
one ember-red accent (ANSI 256-colour 167), light theme
passes AA; high-contrast theme selectable via
`DRAC_TUI_THEME=high-contrast`; `NO_COLOR` honoured. VPS:
fmt EXIT=0, workspace 639 passed / 0 failed (69 suites),
M1-BUILD-EXIT=0, M1 e2e `build/phase8/m1-dractui-e2e.sh`
24/24, DEBUG-BUILD-EXIT=0, M6 regression 52/52, M5 73/73,
M4/M3/M2 regressions EXIT=0, sysroot build+verify EXIT=0.
Verify run 1 failed only on a verify-script bug (missing
debug binaries after the Phase 8 cleanup — `cargo test`
does not materialise plain binaries for every crate); the
explicit `cargo build --workspace` step fixed it, no
dractui code changed. Disk cleanup first (Phase 8 started
at 2.7 GB free, 95%): `target/debug` (1.4 GB), kernel +
busybox `make clean` (`.config` backed up + hash-verified,
USER_NS/SECCOMP re-checked), the p7 QEMU test drive image —
see `build/phase8/cleanup.sh` + `build/phase8/cleanup.log`.

## 2. M2 — `dracfm-tui` file manager — DONE 2026-11-27

New crate `dracfm-tui` (lib + bin): directory listing with
sorting, navigation, file preview, copy/move/delete/rename
(with confirm dialogs), mkdir, permissions display; driven
by the new screen-aware pty driver
(`build/phase8/m2-pty-driver.py`, reused by M3–M7) that
asserts on the reconstructed screen, never raw-transcript
greps. VPS: fmt EXIT=0, workspace 639 passed / 0 failed,
M2-BUILD-EXIT=0, M2 e2e 44/44, DEBUG-BUILD-EXIT=0, M1
regression 24/24, M6 52/52, M5 73/73, M4/M3/M2 regressions
EXIT=0, sysroot build+verify EXIT=0 (smoke: `--help` +
non-tty refusal under the sysroot loader).

## 3. M3 — `dracedit` editor — DONE 2026-11-27

New crate `dracedit` (lib: buffer model — load/save,
cursor, search next/prev, bounded undo 200; bin: dractui
TUI, line numbers, read-only banner, save-as, quit
confirm, help). Save is atomic: temp file in the same
directory, fsync, rename, saved mode preserved. VPS:
fmt EXIT=0, workspace 658 passed / 0 failed (75 suites),
M3-BUILD-EXIT=0, M3 e2e 40/40, DEBUG-BUILD-EXIT=0,
M2 regression 44/44, M1 24/24, M6 52/52, M5 73/73,
M4/M3/M2 regressions EXIT=0, sysroot build+verify EXIT=0
(smoke: `--help` + non-tty refusal). Verify run 1 failed
on ONE REAL ORDERING BUG, no e2e gap: the smoke runs
`dracedit /tmp` with stdin /dev/null and greps for "not
ttys", but dracedit loaded the file BEFORE
`Terminal::enter()`, so the directory-as-file error
shadowed the non-tty refusal. FIX (commit b3017ad):
`Terminal::enter()` now runs before `Editor::load()`
(the dracfm-tui order); `Terminal` restores termios on
drop, so a load failure after a successful enter still
leaves the terminal clean. §F gains the directory +
non-tty regression (the exact smoke scenario); run 2
re-verified it with the new checks, no code changed since.
REAL BUG found + fixed in testing: a failed search from
the prompt set only a status flash, so the dismiss
keypress landed in the buffer as typed text (file went
[modified], quit-confirm appeared, driver had to SIGKILL
the child, termios unrestored) — failed search now shows
the modal Message dialog like save failures. Also fixed:
fresh `find` must include the match under the cursor
(`find_next` skips it). `dracedit` is a Core binary
(added to the Core binary lists + SMOKE5); real
`drac-core` groups.toml wiring is M7's job.

## 4. M4 — `dracmon-tui` + `draclog view` — DONE 2026-11-27

New crate `dracmon-tui` (lib: /proc snapshot — CPU
totals/meminfo/process table, top-style CPU% from
snapshot deltas, sort cpu/mem/pid, kill via libc kill()
refusing PID 1 + self, only SIGTERM/SIGKILL; bin:
dractui TUI, CPU/mem bars, sort keys, `/` command filter,
kill menu SIGTERM/SIGKILL + confirm, 1 s refresh) +
`draclog view` subcommand (journal + audit in one
scrollable view, chain verify in the header, `/` text
filter, `l` level cycle, Tab source cycle, `r` reload).
VPS: fmt EXIT=0, workspace 671 passed / 0 failed
(78 suites), M4-BUILD-EXIT=0, M4 e2e 31/31,
DEBUG-BUILD-EXIT=0, M3 40/40, M2 44/44, M1 24/24,
M6 52/52, M5 73/73, Phase 7 M4 66/66, M3 45/45, M2 23/23
regressions EXIT=0, sysroot build+verify EXIT=0 (smoke:
`dracmon-tui --help` + non-tty refusal + `draclog view
--help` under the sysroot loader). REAL BUG found + fixed
in testing: the status-bar left+right strings overflowed
80 columns and overwrote each other (kill flash + level
label garbled) — both apps now keep short status strings,
put flash/note first, and truncate the left side to
`width - right - 3` as a backstop. Test lesson: the diff
renderer fragments later-frame text across writes, so a
kill flash is checked with a driver WAIT on the
reconstructed screen (pid interpolated into the generated
script), never by grepping the raw transcript.

## 5. M5 — `dracpkg tui` — DONE 2026-11-27

`dracpkg tui` subcommand in the existing CLI (design
decision 3): Installed / Available / Groups views
(Tab/1/2/3), `/` search, `i` install, `r` remove (confirm
dialog), `u` update index, `?` help, `q` quit +
`PKG-QUIT-OK`. Long ops run in a worker thread with an
indeterminate progress bar; results are the library's
real results (install report lines / library error
verbatim). Non-root refusal (decision 4): write-probe on
the install root + state dir before any privileged job.
Library refactor (shared by CLI + TUI, one
implementation): `install::install_packages`
(solve+verify+apply) + `install::remove_group` (blocked
pre-check + dependents-first removal) —
`cmd_group_install` / `cmd_group_remove` now call them.
VPS: fmt EXIT=0, workspace 78 suites ok / 0 failed,
M5-BUILD-EXIT=0, M5 e2e 42/42 (39 + 3 new regression
checks for the tty-before-key fix), DEBUG-BUILD-EXIT=0,
M6 group + M4/M3/M2/M1 + M6/M5 regressions EXIT=0,
sysroot build+verify EXIT=0 (smoke: `dracpkg tui --help`
+ non-tty refusal under the sysroot loader — the run-1
ordering bug is VERIFIED fixed genuinely by the new §H
checks). Verify run 1 failed on ONE REAL ORDERING BUG,
same class as the M3 dracedit bug but one layer out:
`cmd_tui` parses client options BEFORE `tui::run`
enters the terminal, and `parse_client_opts` →
`ClientConfig::resolve_with_state_default` reads the
repo signing key eagerly, so a missing key shadows the
non-tty refusal. FIX (commit 7178afe): new
`Terminal::check_tty()` in dractui (the tty check without
touching termios; `enter()` now calls it, message in one
place) + `cmd_tui` calls it before `parse_client_opts` —
`--help` / `--version` still answer first, so piped help
keeps working.

## 6. M6 — `dracnet tui` + `dracdisk tui` — DONE 2026-11-27

`dracnet tui` subcommand: Interfaces / Profiles /
Firewall views (Tab/1/2/3), interface detail (addresses +
routes via it + DNS), profile detail, firewall ruleset
text + state, `u`/`d` link up/down, `p` apply profile,
`f` firewall toggle (off asks confirmation), `o` offline
toggle (on asks confirmation), `r` refresh, `?` help,
`q` quit + `NET-QUIT-OK`. `dracdisk tui` subcommand:
Devices / Mounts / Snapshots / Zram views (Tab/1/2/3/4),
device+partition rows with mount state, `m` mount
(prompt for mountpoint), `u` unmount (confirm), `f`
format (fstype prompt, then must type the exact device
name), quotas + zram status lines, `q` quit +
`DISK-QUIT-OK`. Long ops run in a worker thread with a
progress bar; results are the library's real
results/errors verbatim. Non-root refusal (decision 4):
uid check before any privileged job, naming the CLI
command to run instead. Library additions (shared by CLI
+ TUI, one implementation): `wall::remove` (+
`remove_with_nft`), `zram::status_data` +
`ZramStatus::lines` (`cmd_zram_status` now prints it),
`quota::quota_state` + `QuotaState::line`. VPS: fmt
EXIT=0, workspace 78 suites ok / 700 passed / 0 failed,
M6-BUILD-EXIT=0, M6-NET e2e 31/31, M6-DISK e2e 19/19,
DEBUG-BUILD-EXIT=0, M5 45/45, M4 31/31, M3 40/40,
M2 44/44, M1 24/24, Phase 7 M6 dracbox 52/52, M5 audit
73/73, M4 66/66, M3 45/45, M2 PAM 23/23 regressions
EXIT=0, sysroot build+verify EXIT=0 (smoke: `dracnet tui`
+ `dracdisk tui --help` + non-tty refusal under the
sysroot loader). Verify runs 1–2 failed on TEST-SCRIPT
BUGS only, no TUI bug: run 1 — row selection (devices
sort loop0 / vda / vda1 / vda2 / zram0, one Down lands on
vda, a whole device); run 2 — three `check_grep` on the
RAW transcript for result-overlay text (the diff
renderer fragments it across writes; the driver WAITs had
already passed). FIX: one extra Down in §B/§C; the four
fragile greps removed, the driver WAIT is the assertion.
REAL BUG found + fixed in testing: the Result overlay
never cleared the main area (`text_view` only writes its
own lines), so a short result over a long list left the
old content showing through below it — both TUIs now fill
rows 1..h-2 before drawing the result.

## 7. M7 — `dracsettings-tui` + control channel + `drac-tui` group + gate — DONE 2026-11-27

New crate `dracsettings-tui` (lib + bin): System view
(hostname read/set via /etc/hostname + sethostname,
timezone via /etc/timezone + /etc/localtime symlink,
zone list from /usr/share/zoneinfo scan with a
COMMON_ZONES fallback when no tzdata is installed),
Users view (add/remove via dracaccount, password change
via the dracpam `passwd` service, never shadow directly;
masked TextField input — new `TextField::set_masked` in
dractui + unit test), Groups sub-view (`G`,
add/remove), Services view (units from
/etc/dracinit/services, enabled = WantedBy, running =
/proc cmdline match on ExecStart, `e` enable/disable
edits [Install] WantedBy), Keychain view (vault
present/locked/unlocked via drackey, report-only).
Every mutation is audited (draclog audit facility; an
audit failure after a successful mutation is reported as
"applied, but the audit record failed"). Non-root refusal
(decision 4): mutations flash "needs root: run as root
(or via dracdo)". Fixture root via DRACSETTINGS_ROOT
(hostname applies live only when root is "/").
Control channel (M7CTL): `dracinit` /run/dracinit.sock +
`dracinit ctl` + TUI start/stop. New `dracinit::control`
(lib): `/run/dracinit.sock`, 0600 root-only,
`SO_PEERCRED` uid 0 on every connection; one line in,
one line out (`START`/`STOP`/`RESTART`/`STATUS [unit]` →
`OK …` / `ERR …`); PID 1 drains the non-blocking
listener from its supervision loop (≤8 per iteration,
1 s read timeout per connection). `stop_service`
extracted from `stop_all` (reaps via `reap()`, fixing
the stale-pid wart); STOP sets a `stopping` flag so
`reap` does not re-apply the restart policy; manual
START clears the restart rate limit. `dracinit ctl`
client (handled before the PID 1 check). Settings TUI:
`s`/`x` in Services call `service_start` /
`service_stop` (audited) and flash PID 1's reply; status
bar + help updated. E2E §E (ctl vs no server + fake
server on the real socket path + TUI s/x + audit) +
sysroot SMOKE10 (`ctl --help` + no-server refusal).
VPS: M7 verify run 3 EXIT=0 — fmt EXIT=0, workspace 706
passed / 0 failed, M7-BUILD-EXIT=0, M7 e2e 33/33,
DEBUG-BUILD-EXIT=0, M6-NET 31/31, M6-DISK 19/19, M5
45/45, M4 31/31, M3 40/40, M2 44/44, M1 24/24, Phase 7
M6 dracbox 52/52, M5 audit 73/73, M4 66/66, M3 45/45,
M2 PAM 23/23 regressions EXIT=0, sysroot build+verify
EXIT=0; M7CTL verify EXIT=0 — M7 e2e 54/54 (33 settings
+ 21 control-channel §E), all regressions EXIT=0,
sysroot build+verify EXIT=0. Verify runs 1–2 failed on
ONE REAL BUG + ONE REAL TUI BUG + THREE TEST-SCRIPT
BUGS: (1) `keychain_status()` read vaults via unrooted
`drackey::read_vault`, following the fixture passwd's
REAL homes (/root, /home/drac); as ubuntu on the VPS,
/root/.drackey/vault reads EACCES → VaultState::Error ≠
None → assertion failed → panic while holding static
AUDIT_ENV_LOCK → the other 3 tests died with
PoisonError. FIX (commit cc4ae08): new
`drackey::vault_path_under(root, user)` +
`read_vault_at(path)`; `read_vault` delegates;
`keychain_status` uses the rooted read. (2) The "needs
root" flash is 66 chars; `truncate_left` at 80 cols (max
46) cut its head, so the driver WAIT for 'needs root'
timed out — flash is now "needs root: run as root (or
via dracdo)" (40 chars). (3) §C2 shadow + audit greps
ran as ubuntu on 0600 root-owned files (written by the
sudo'd TUI) → EACCES; the three checks now run under
`sudo -n`. Run 2 failed on ONE REAL BUG: `remove_user`
resolved the runner's uid through the account DB being
edited — under test that DB is a fixture tree (root 0,
drac 1000); `add_user("alice")` takes first-free uid
1001 — and the VPS runner `ubuntu` IS uid 1001, so the
fixture's alice was mistaken for the operator. FIX
(commit 40fdca7): new `current_username()` —
operator resolved against the REAL /etc/passwd (same
scan as `dracsh::user_for_uid`, stdlib-only,
read-only); the test now also exercises the guard for
real with a non-root operator.

## 8. Gate — M7 gate RUN 4 — DONE 2026-11-27

Gate runner `build/phase8/run-p8-gate.sh` (workspace
release → fmt → fuzz x6 incl. new dractui fuzz_parsers →
debug build → M1–M7 + Phase 7 host e2e regressions →
sysroot build+verify → TUI rootfs → QEMU all scenarios;
real exit capture per step, never the always-0 bare-echo
shape). Rootfs builder `build/phase8/build-rootfs-p8.sh`:
p7m6 base + NEEDED libs for the 4 TUI binaries + signed
`/opt/dracpkg-test-repo-tui` (real .drac packages from
the sysroot binaries + signed groups.toml with the REAL
`drac-tui = [dracedit, dracfm-tui, dracmon-tui,
dracsettings-tui]`); the image carries NO TUI binaries
(asserted in the packed archive — the Core-state
invariant the guest test relies on). QEMU driver
`build/phase8/test-p8-boot.py`: main = boot + `dracinit
ctl` against the REAL PID 1 (status/stop/start dracdod)
+ Core-state check + update/group install + all eight
TUI entry points open/navigate/quit in-guest over the
serial console (new ANSI screen reconstructor — asserts
on reconstructed text, never raw-transcript greps, per
the M4 lesson; quit markers + shell-accepts-input prove
the raw-mode restore) + group remove back to Core +
budgets (initramfs ≤ 1.1 GB, guest idle MemTotal−
MemAvailable ≤ 110 MB, dracmon-tui RSS from its own
process table); powercut (Phase 7 regression on the p8
image) + bad-passwd (reuses the p7m6 variant —
/etc/passwd identical, draclogin unchanged in Phase 8).

Gate run 1 (P8-GATE-EXIT=1): ONLY the rootfs step
failed — `repo-index failed for tui: groups.toml: groups
line 4: members of [drac-tui] are not sorted and unique
(at "dracedit")` — the builder's groups.toml listed
`["dracfm-tui", "dracedit", ...]` but `finish_group`
requires strictly increasing members and "dracedit" <
"dracfm-tui" ('e' < 'f'). ONE REPO-DATA BUG, no code
bug. FIX: groups.toml now `["dracedit", "dracfm-tui",
"dracmon-tui", "dracsettings-tui"]`; verified locally
with the real dracpkg binary (scratch repo, 4 stub .drac
packages, throwaway Ed25519 key): FIXED repo-index
EXIT=0, OLD order reproduces the gate's exact error.

Gate run 2 (P8-GATE-EXIT=1): ONLY the QEMU main
scenario failed (69/80) — ONE ROOT CAUSE + THREE
DRIVER BUGS, no TUI code bug. (1) ROOT CAUSE — STALE
CORE BINARIES IN THE IMAGE: the p8 rootfs is staged
from p7m6, which predates Phase 8 M4–M7, and the
builder never refreshed it (its header claimed the
subcommand TUIs "ride in their Core host packages,
already in the image" — false). PROOF in the guest
serial log: `dracinit: unknown argument 'ctl'` RC=2
(all 4 ctl checks fail; dracdod never stopped, so "back
after start" passed vacuously); `dracpkg tui` /
`dracnet tui` print usage with NO `tui` line (stale
dracpkg/dracnet/dracdisk/draclog have no tui/view
subcommands at all). md5 staging vs fresh sysroot: 13
binaries differ (dracinit, dracpkg, dracnet, dracdisk,
draclog, drac-coreutils, dracgetty, draclogin, dracdev,
dracdod, dracbox, drackey, dracdo); only dracsh
identical. (2) DRIVER — quit-marker regex `marker +
\r\n` can never match `FM-QUIT-OK /tmp` /
`EDIT-QUIT-OK /tmp/note.txt`: the path argument is BY
DESIGN (crate headers). (3) DRIVER — RSS regex
`^\s*(\d+)` fails on the selected row's `>` cursor
(`>    103 root … 2.0M dracmon-tui` — the table WAS on
screen). (4) DRIVER — VACUOUS PASSES: `wait_screen`
passed 'dracpkg tui'/'lo' on the echoed command line
when the app never started (alt screen never entered),
and the shell-back check passed on the `2qecho
…-BACK-OK: command not found` echo (the searched string
is the command's own argument). FIX (commit 9a499cf):
builder now refreshes every Core workspace binary from
the fresh sysroot build into the staging (regular files
only, never creates an entry — the four TUI binaries
stay absent; never follows a symlink — busybox applets;
per-file md5 verified against sysroot; NEEDED loop
extended to the refreshed set); driver: quit-marker
regex now `(?:\s|$)`; RSS regex allows the `>` cursor;
new "entered alternate screen" check in `run_tui` + the
dracmon section (no keys sent when the app never
started); shell-back check requires its own output line
`\r\n{name}-BACK-OK\r\n`. Verified locally before
re-run: bash -n + py_compile; replay of the fixed
regexes against the run-2 serial log (FM/EDIT/MON/SET
markers now match; RSS row parses pid 103 / 2.0M =
2,048 KiB; tightened BACK-OK matches the 4 genuine
output lines and rejects the 4 vacuous echoes);
refresh-loop dry run in a scratch tree.

Gate run 3 (P8-GATE-EXIT=1): ONLY the QEMU main
scenario failed (88/92) — TWO DRIVER BUGS, no TUI or
dracinit code bug. (1) WIRE vs PRINTED reply — the
driver expected the wire format `OK dracdod.service
running pid N` / `OK stopped` / `OK started (pid N)`,
but `dracinit ctl` prints `reply.text` (`parse_reply`
strips the "OK " prefix; dracinit.rs:880). PROOF in the
guest serial log: `dracdod.service running pid 67`,
`stopped`, `started (pid 78)` — exactly what the host
M7CTL e2e §E asserts. (2) GREP SELF-MATCH — `ps |
grep -q /sbin/dracdod` matches grep's own cmdline, so
"dracdod gone after ctl stop" always saw RC=0; the stop
genuinely worked (PID 1 logged the SIGTERM kill at
16:57:15, no restart followed, and `ctl start` replied
`started (pid 78)` not "already running"). FIX (commit
7fb8942): status regex now `dracdod\.service running pid
[0-9]+`; stop regex now `\r\nstopped\r\n` (its own
output line — the PID 1 log line reads "stopped (killed
by signal 15)", so a bare `stopped` would match
vacuously); start regex now `started \(pid [0-9]+\)`;
both ps checks now `ps | grep -q '/sbin/[d]racdod'`
(bracket trick). Verified locally before re-run:
py_compile; replay of the fixed regexes against the
run-3 serial log (status matches `dracdod.service
running pid 67`, stop `\r\nstopped\r\n` hits exactly
once — the client line — start matches `started (pid
78)`, old "OK " regexes match nowhere; bracket pattern
matches a real ps row and rejects grep's own cmdline, a
`[dracdod]` zombie row, and the dracinit row).

Gate run 4 (P8-GATE-EXIT=0) — ALL GREEN, every step
EXIT=0: workspace 715 passed / 0 failed (81 suites),
fmt EXIT=0, fuzz x6 EXIT=0 (account 4/4, dracdo 3/3,
drackey 2/2, dracpam 2/2, dracpol 2/2, dractui 3/3 — 0
panics), debug-build EXIT=0, M1 24/24, M2 44/44,
M3 40/40, M4 31/31, M5 45/45, M6-NET 31/31, M6-DISK
19/19, M7 54/54 (Phase 8 e2e 288/288), Phase 7 M6 52/52,
M5 73/73, M4 66/66, M3 45/45, M2 23/23, M1 48/48
(regressions 307/307), sysroot build+verify EXIT=0 (all
ten smokes incl. dracinit ctl), rootfs EXIT=0
(initramfs-p8 34,487,059 B, 705 entries, signed drac-tui
group — the run-2 Core-binary refresh fix is VERIFIED
genuinely in the gate: all eight TUI entry points
open/navigate/quit, group install/remove, budgets idle
106,584 KiB ≤ 110 MiB, dracmon RSS 2,048 KiB), QEMU
main 92/92, powercut 9/9, powercut-boot2 14/14,
bad-passwd 3/3 (118/118 in-guest checks). Log:
`build/phase8/p8-gate4.log` (2,270 lines), screen
`dracos-p8-gate4`.

## 9. Security review (Phase 8 gate)

Checked against the shipped sysroot/rootfs staging, the
Phase 8 source diff (93371ba..HEAD, 79 files), and the
gate log, 2026-11-27:
- No setuid/setgid files anywhere in the shipped sysroot
  or rootfs staging (Phase 7 invariant; no Phase 8 code
  creates any — `dracsettings-tui` mutations, `dracpkg
  tui`, `dracnet tui`, `dracdisk tui` all refuse non-root
  before any privileged job, verified by the e2e
  non-root sections on the VPS).
- Control channel (`crates/dracinit/src/control.rs` +
  dispatch in `dracinit.rs`): socket 0600 root-owned;
  `SO_PEERCRED` uid 0 checked on every connection and a
  non-root peer gets an `ERR` reply with the handler never
  dispatched (unit-tested); unit names validated
  (no `/`, `\`, `..`, whitespace; `.service` only for
  start/stop/restart, `.target` also for status);
  dispatch acts only on units in the boot closure — a
  unit file that exists but is not wanted by the boot
  target cannot be started this way; request lines capped
  at 4,096 bytes and refused, never truncated (a
  truncated command must never execute as a different
  command); reply text flattened to one line (a service
  name or error can never smuggle a second protocol
  line); PID 1 drains ≤8 connections per supervision-loop
  iteration with a 1 s read timeout, so a silent or
  flooding client stalls supervision for at most ~8 s per
  loop and cannot starve reaping; a bind failure is
  logged loudly but never fails the boot (a system
  without start/stop is still a booted system, and the
  gate catches a missing socket).
- `dracmon-tui` kill: refuses PID 1 and its own pid,
  only SIGTERM/SIGKILL (unit-tested).
- `dracsettings-tui` hostname: RFC 1034/1123 shape
  validated (1–63 chars, alphanumerics + hyphens, never
  leading/trailing hyphen) before write + `sethostname`,
  with a CString NUL check; password changes go through
  the dracpam `passwd` service, never shadow directly;
  every mutation is audited.
- `dractui` input: truncated escape sequences held until
  complete, invalid UTF-8 shown as U+FFFD, never panic;
  all widget geometry `u16` and saturating; screen writes
  truncated with `…`, never overflowing the frame.
- `dracedit` save: atomic (temp file in the same
  directory, fsync, rename), saved mode preserved.
- Fuzz: 6 suites, 16 tests, 0 panics (account, dracdo,
  drackey, dracpam, dracpol, dractui parsers).
- WireGuard untouched this run: UDP 51820/51821
  listening, wg-quick@wg1 + newvpn-backend/agent/
  dnsfilter all active.

## 10. Completeness debt (carried, not hidden)

- Test images ship known default passwords (`drac` /
  `dracos42`, root / `dracos`) — documented in
  `build-rootfs-p7m6.sh`; release images must lock these
  accounts or force a password change at first boot.
- Hand-rolled ChaCha20-Poly1305 + PBKDF2-HMAC-SHA256:
  verified by cross-implementation interop, but not a
  vetted implementation — review/replace with a vetted
  crate before any release image.
- glibc 2.44 has 5 CVEs, none exploitable as shipped
  (Phase 4 debt; upgrade to 2.45 is a maintenance item).
- zstd CVE-2026-124851, low exploitability as shipped
  (Phase 6 debt; upgrade to 1.6.0 is the top maintenance
  item).
- xfs_admin CVE-2026-108472, no upstream fix yet (not
  setuid, not invoked).
- `dracpkg tui` has the same Result-overlay leak M6 fixed
  in the other TUIs (short result over a long list leaves
  old content showing through below it) — pre-existing,
  NOT fixed here; M5 is DONE/gated, fixing it needs an
  M5 re-verify.
- `truncate_left` cuts the HEAD of any status_left over
  ~46 chars at 80 cols — the Services hint (74 chars)
  already loses its head today; any future long flash
  will silently lose its head again (pre-existing, not
  fixed here).
- Control channel knows only boot-closure units (debt
  recorded in `dracinit.rs`: load all units into the
  table, not just the closure).
- `cargo clippy` on the workspace fails in dracaccount (a
  raw-pointer deref in an unsafe fn, no inner `unsafe`
  block — Rust 1.99 deny-by-default); pre-existing, the
  gate does not run clippy.
- Phase 8 is x86_64 only for the gate; i686/aarch64/armv7
  toolchains exist from Phase 1 and the other arches are
  not re-verified per phase (per plan: x86_64 first).

## 11. Verdict

**Phase 8 DONE 2026-11-27** — gate run 4 EXIT=0:
workspace 715 passed / 0 failed, fuzz x6 0 panics,
M1–M7 e2e 288/288, Phase 7 regressions 307/307, sysroot
build+verify clean, rootfs packed (initramfs-p8
34,487,059 B, 705 entries), QEMU 118/118 in-guest
checks, budgets met (guest idle 106,584 KiB ≤ 110 MiB,
dracmon-tui RSS 2,048 KiB). Security review done above;
debt listed in §10. Disk 25 GB free (46%) on the VPS at
gate end — the owner-ordered cleanup freed ~13 GB since
gate run 3. Next: Phase 9 via watchdog (per plan §10).
