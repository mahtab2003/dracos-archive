# Phase 8 — TUI Edition Complete — Design

Date: 2026-11-27 · Plan refs: §10 Phase 8, §5 Areas K + C + I, §1 budgets, §8 look & feel, §11.
Phase 7 DONE (users & security base, gate run 5 EXIT=0, commit 93371ba).

This phase makes Core + TUI feature-complete — the first owner-testable
milestone. The `drac-tui` package set (§5K): file manager (`dracfm-tui`),
editor (`dracedit`, also Core's editor), system monitor, package
front-end, network front-end, settings front-end, log viewer, disk tool
front-end — all keyboard-first, all functional over SSH and on the
console. Editions stay package sets over the identical Core (§1):
`dracpkg group install drac-tui` on a Core system yields the TUI edition,
and `group remove drac-tui` returns it to a clean Core.

## State carried in

- Phase 7 DONE: dracaccount/dracpam/dracdo/drackey/dracpol/dracbox,
  audit log, gate run 5 green (workspace 618/0, e2e 307/307, QEMU
  105/105). Security review + docs/PHASE7-REPORT.md done.
- `dracpkg` groups work (Phase 6 M6 step 3): `group install/remove/
  list` over a signed `groups.toml`; test repos carry
  `drac-tui = [draclog, hello-drac]`. The real group members are still
  to be defined — M7 does that with real packages.
- `dracnet`, `dracdisk`, `draclog` exist as libraries + CLIs; `dracpkg`
  has a full CLI + `build` (makes real `.drac` packages).
- QEMU serial-driver pattern exists (`build/phase7/test-p7-boot.py`:
  pexpect over the serial console, marked commands, scenario matrix).
  TUI apps are driven the same way in-guest: keystrokes in, screen
  text out.
- Disk was CRITICAL at run start (2.7 GB free, 95%): this run cleaned
  dracOS's own artefacts first — `target/debug` (1.4 GB), kernel +
  busybox `make clean` (`.config` backed up + hash-verified, USER_NS/
  SECCOMP re-checked), the p7 QEMU test drive image (driver recreates
  it). Kept: live bzImage + p5m1/p5wifi spares, all initramfs images,
  rootfs-p5m6/p6m6/p7m6 staging (p6m6 is the p7m6 build's base),
  sysroot, toolchain, `target/release`. See `build/phase8/cleanup.sh`
  + `build/phase8/cleanup.log`.
- Workspace rule (all phases): stdlib-only Rust, no external crates.
  That rules out crossterm/ratatui: the TUI is hand-rolled ANSI +
  termios FFI, the same way dracpkg hand-rolled Ed25519 and drackey
  hand-rolled ChaCha20-Poly1305.

## Design decisions (recorded, owner can veto)

1. **`dractui` framework crate (M1).** One crate, no external deps:
   termios raw-mode FFI (`tcgetattr`/`tcsetattr`, restore on exit and
   on panic/signal — a TUI that dies leaving the terminal in raw mode
   is a bug, tested explicitly); alternate screen + hide cursor;
   double-buffered renderer (only changed cells are written, with a
   full redraw on resize); input parser for CSI/SS3 sequences
   (arrows, Home/End, PgUp/PgDn, F1–F12, Insert/Delete), Ctrl/Alt
   chords, UTF-8 decode (invalid bytes are shown as U+FFFD, never
   panic); SIGWINCH resize (re-query `TIOCGWINSZ`, re-layout,
   redraw); widgets: list/table (with selection + scrolling),
   text field (with history), confirm dialog, menu bar, status bar,
   scrollable text view, progress bar, spinner. Palette per §8:
   dark-first, charcoal surfaces, one ember-red accent
   (`#E2483D`-class as ANSI 256-colour 167), light theme passes AA;
   high-contrast theme (§5W) selectable via `DRAC_TUI_THEME=
   high-contrast`. `NO_COLOR` is honoured (plain output, no escapes).
   TERM allowlist: `xterm`, `xterm-256color`, `screen`, `screen-256color`,
   `tmux`, `tmux-256color`, `linux`, `vt100` (16-colour fallback);
   anything else refuses with a clear message naming TERM — garbage
   output on an unknown terminal is worse than a refusal.
2. **No mouse in v1 (M1).** Plan §5K says keyboard-first; mouse
   reporting is NOT implemented. Recorded as debt for Phase 12+,
   not a gate item. Every action has a key binding; every binding
   is shown on screen (status bar / help overlay, `?` everywhere).
3. **Front-ends ride in their existing CLIs (M5/M6).** Where a CLI
   already exists, the TUI is a subcommand, not a new binary:
   `dracpkg tui`, `dracnet tui`, `dracdisk tui`, `draclog view`.
   New binaries only where no CLI exists: `dracfm-tui` (file
   manager), `dracedit` (editor), `dracmon-tui` (monitor),
   `dracsettings-tui` (settings). Each binary also keeps a `--help`
   and a non-TTY refusal (running a TUI with stdin not a tty exits
   1 with a clear message — scripts must not get escape soup).
4. **Privilege model: refuse cleanly, do not escalate in v1 (M5/M6).**
   Privileged operations (install/remove packages, format/mount a
   disk, change hostname/users/services) require root and say so
   plainly as non-root, naming the command to run instead
   (`dracdo ...` where a policy rule exists, else `su`/`sudo`-class
   wording). dracdo escalation from inside a TUI is debt for a
   later phase — the front-ends must never silently run a privileged
   op, and must never embed a password prompt of their own.
5. **`dracedit` ships in Core too (M3).** §5K calls it "also Core's
   editor": the binary goes into the Core sysroot list and the
   `drac-core` group, so a Core system has a real editor without
   the TUI set. All other TUI binaries are `drac-tui` members only.
6. **File manager semantics (M2).** `dracfm-tui` is a two-pane
   list (directory + preview/status), not a Miller-columns clone:
   navigate, open text files in `dracedit` (fork+exec, restore the
   screen on return), copy/move/delete/rename/mkdir, toggle hidden
   files, sort by name/size/time, show permissions/owner/size, disk
   usage of the current directory. Delete asks for confirmation
   (typed `yes` for non-empty directories — a single keypress must
   never wipe a tree). Symlink loops are detected (visited-inode
   set) and reported, never followed into infinite recursion.
7. **Editor semantics (M3).** `dracedit`: open/save/save-as, cursor
   + scrolling, search (with next/previous), line numbers, undo
   (Ctrl+Z, bounded history), read-only mode for files not writable
   (banner, save refuses). No syntax highlighting in v1 (debt,
   Phase 13) — plain editing done well beats half-highlighting.
   Save is atomic (write temp in the same directory, fsync, rename
   — the dracpkg `write_atomic` pattern) and preserves the file's
   mode; saving a file that changed on disk since open refuses
   (mtime check) instead of silently overwriting.
8. **Monitor + log viewer (M4).** `dracmon-tui` reads `/proc` only:
   CPU %, mem/swap, per-process (pid, user, %cpu, %mem, RSS, cmd),
   sort by cpu/mem/pid, kill with a signal menu (SIGTERM/SIGKILL,
   confirm), refresh 1 s. `draclog view`: journal (draclog files)
   + audit log (`/var/log/dracaudit.log`) in one scrollable view,
   filter by level/event, hash-chain verify shown in the header
   (a broken chain is shown in red, never hidden).
9. **Package front-end (M5).** `dracpkg tui` wraps the `dracpkg`
   library (never re-implements solving): installed list, repo
   search, install/remove with a progress bar, group list +
   install/remove (the `drac-tui` group is exercised here first).
   All output is the library's real result; a failed install shows
   the library's error, not a generic message.
10. **Network + disk front-ends (M6).** `dracnet tui` wraps the
    `dracnet` library: interface list + status, profiles,
    DHCP/DNS state, firewall status + toggle (default-deny stays
    the default; turning it off asks for confirmation), offline
    mode. `dracdisk tui` wraps the `dracdisk` library: device +
    partition list, mount/unmount, format (confirm + type the
    device name — formatting the wrong disk must be hard to do
    by accident), quotas + zram status, snapshot list. Neither
    front-end shells out to the CLI: both call the library, so a
    library bug shows in both faces and is fixed once.
11. **Settings front-end (M7).** `dracsettings-tui`: hostname,
    timezone, users/groups (via dracaccount — add/remove user,
    change password through the dracpam `passwd` service, never
    by writing shadow directly), services (dracinit units:
    start/stop/enable — enable edits the unit's WantedBy, the
    same mechanism dracinit already honours), keychain status
    (drackey vault present/locked — unlock is `drackey`'s job,
    the settings screen only reports). Every change writes
    through the owning library and is audited (draclog audit
    facility, M5 of Phase 7).

    M7 NOTE (2026-11-27): start/stop is NOT in the first
    `dracsettings-tui` build. dracinit (PID 1) has no runtime
    control channel — it only supervises children it started at
    boot and handles shutdown signals — so no userspace program
    can start or stop a supervised service without PID 1
    cooperation. The Services view therefore reports running
    state (read from /proc, matched on ExecStart) and enable
    state, and does enable/disable only. Runtime start/stop
    needs a dracinit control socket (root-only, e.g.
    /run/dracinit.sock, start/stop commands) as the next M7
    step, QEMU-verified with the gate; the TUI's status bar says
    so until it lands.

    M7 CONTROL CHANNEL, LANDED 2026-11-27: `dracinit::control`
    — `/run/dracinit.sock`, 0600 root-only, `SO_PEERCRED` uid 0
    on every connection; one line in, one line out (`START` /
    `STOP` / `RESTART` / `STATUS [unit]` → `OK …` / `ERR …`).
    PID 1 drains the non-blocking listener from its supervision
    loop (≤ 8 connections per iteration, 1 s read timeout per
    connection); a STOP sets a `stopping` flag so `reap` does
    not re-apply the restart policy. `dracinit ctl` is the CLI
    client (handled before the PID 1 check). The settings TUI
    binds `s` / `x` in the Services view to `service_start` /
    `service_stop` (audited) and flashes PID 1's reply. Only
    units in the boot closure are known to the channel (debt:
    load all units into the table). QEMU verification of the
    server side rides with the Phase 8 gate.
12. **The `drac-tui` group is real packages (M7).** The group lists
    the real member package names; the gate builds real `.drac`
    packages for the TUI binaries with `dracpkg build`, publishes
    them to a signed test repo, and `group install drac-tui` in
    the QEMU guest installs them — then `group remove drac-tui`
    returns the guest to Core. The old test-only group
    (`[draclog, hello-drac]`) is replaced by the real one in the
    test repos.
13. **QEMU is the arbiter for TUI behaviour (M7).** Host e2e drives
    the framework + apps under a pty (the M2 `m2-pty-driver.py`
    pattern); the gate drives them in the guest over the serial
    console: open each app, navigate, quit cleanly, verify the
    terminal is restored (a `dracsh` prompt that accepts input
    afterwards proves the raw-mode restore). A TUI that only
    passes on the host is not done.
14. **Budgets measured, not asserted (M7).** §1: TUI idle ≤ 110 MB
    RAM, image ≤ 1.1 GB. The gate measures guest idle RSS with
    the TUI set installed and the initramfs size, and records
    both in the report. A miss is debt with a number, not a
    silent pass.

## Milestones

- **M1 — `dractui` framework.** Crate + termios/ANSI/input/
  widgets/palette/themes; unit + fuzz tests (input parser,
  renderer diff, widget geometry); host pty e2e (open/quit,
  resize, raw-mode restore, unknown TERM, NO_COLOR).
- **M2 — File manager.** `dracfm-tui` binary; host e2e (navigate,
  copy/move/delete/rename/mkdir, symlink loop, confirm gates);
  sysroot smoke.
- **M3 — Editor.** `dracedit` binary; host e2e (open/save/save-as,
  search, undo, read-only, changed-on-disk refusal, atomic save);
  Core sysroot list + `drac-core` group.
- **M4 — Monitor + log viewer.** `dracmon-tui` + `draclog view`;
  host e2e (/proc parsing, sort, kill confirm, audit-chain
  display, filter).
- **M5 — Package front-end.** `dracpkg tui` subcommand; host e2e
  against the signed test repos (install/remove/group list);
  sysroot smoke.
- **M6 — Network + disk front-ends.** `dracnet tui` + `dracdisk
  tui` subcommands; host e2e (library-driven, confirm gates,
  non-root refusal); sysroot smoke.
- **M7 — Settings front-end + `drac-tui` group + gate.**
  `dracsettings-tui`; real group + real `.drac` packages;
  new TUI rootfs + QEMU scenarios (each app open/navigate/quit
  in-guest, group install/remove round-trip, full disk, corrupt
  config, killed children, power cut); budgets measured; security
  review + docs/PHASE8-REPORT.md + commit.
