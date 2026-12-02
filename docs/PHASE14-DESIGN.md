# Phase 14 — GUI Installer + Live Desktop Media: Design

Date: 2026-12-02 · Plan §10 Phase 14: "GUI installer + live Desktop
media: edition picker, GUI install path = TUI engine". Phase 13 DONE
(gate 9/9, commit f87298c). All build/test on the VPN VPS
129.151.46.67 only.

## 0. What already exists (do not rebuild)

- Installer engine (Phase 9): `dracinstall` — `run_install(plan,
  engine, log, tx)` (`crates/dracinstall/src/engine.rs:57`) runs
  apply_layout → install_system → install_bootloader in one call,
  emitting `ProgressEvent::{Started, Finished, Detail, Done,
  Failed}` over the caller's channel; exactly one terminal event
  per run. The TUI (`tui.rs`, 1,760 lines) is one front-end on it;
  the GUI is the second. The engine is front-end agnostic by
  construction ("what a front-end (the TUI, later the GUI) runs in
  a worker thread").
- Plan model (`plan.rs`): `InstallPlan`, `Filesystem`
  (ext4/btrfs/xfs), `LayoutKind`, `guided()` plan,
  `validate()`/`validate_layout()`, `validate_hostname/timezone/
  locale`, `plan_json.rs` (`"core"`/`"tui"` parse; passphrase
  NEVER in the file — `--passphrase-file` only). `Edition` is
  Core/Tui only — **no Desktop edition exists yet**; this phase
  adds it (M1).
- Probe model (`probe.rs`): `list_disks(sys_root)` +
  `probe_disk(sys_root, dev_root, name)` — read-only disk/size/
  table data for the GUI disk step. A blank disk (no table) is a
  valid target, not an error.
- Live media pipeline (Phase 9 M5/M6, extended by Phase 14 M3):
  `build/phase9/build-live-media.sh` + `m6-build-run24.sh` —
  live initramfs + signed on-media repo (`drac-core` + `drac-tui`
  groups) + GRUB 2.14 trees on the ISO, not in the initramfs.
  Run-24 ISO: 258 MiB, 22 packages, md5 `6cef41cf…`. The live
  target boots the graphical session (M3): `dracwm
  --live-desktop` with the installer on the desktop; the TUI
  installer is reachable from the tty2 rescue shell via
  `dracinstall tui`. (An earlier draft of this doc said the live
  target boots the TUI installer on tty1 — that was never true
  of the script: M6 never changed the unit, so run-24 boots a
  root shell on tty1; M3 removes that shell entirely.)
- GUI platform (Phases 11–13): `dracwm` Smithay compositor,
  `dracgreeter`/`draclock`, `dractheme`, `dracdesk` shell, 18 GUI
  apps each with offscreen render + `--selftest` + live xdg-shell
  client + `dracwm --<app>-test` mode. `dracupdate-gui` is the
  template crate for this phase's app (lib 925 lines, live 613,
  main 288; `Frame` + `load_font` + `render` + `render_sized`).
- Package groups are repo data, not code (`dracpkg/src/
  groups.rs`): `groups.toml` maps `drac-core` / `drac-tui` /
  `drac-gui` / `drac-server` to package lists, signed next to the
  index. The `drac-gui` group name already exists in the group
  parser and its tests.

## 1. Decisions (locked for this phase)

| # | Decision | Why |
|---|----------|-----|
| D1 | The GUI installer drives the **same** `dracinstall::run_install` engine as the TUI, in a worker thread, over the `ProgressSender` channel. No install logic is duplicated in the GUI crate. | Plan §10: "GUI install path = TUI engine". A second engine would drift; the Phase 9 matrix (powercut / corrupt-index / full-disk / LUKS / dual-boot / btrfs, 462 checks) proves the one engine. |
| D2 | `Edition::Desktop` is added to `dracinstall::plan`: `group()` becomes `extra_groups() -> &[&'static str]` — Core `[]`, Tui `["drac-tui"]`, Desktop `["drac-tui", "drac-gui"]`. `install.rs::planned_groups` extends with it (Core always first). | The single-group API cannot express Desktop (Core + TUI + GUI: the §9 parity set includes the TUI tools). The group list is the edition definition; the repo's `groups.toml` stays authoritative for membership. |
| D3 | `MIN_ROOT_MIB_DESKTOP = 2048` (TUI is 1536). | GUI stack over TUI ≈ +500 MiB: compositor + 18 apps + fonts + xkb (4.1 MB) + zoneinfo (5.7 MB) + GUI .so closure. The number is validated by the M4 guest install (disk sizing), not asserted. |
| D4 | Offscreen render first for `dracinstall-gui` (Phase 13 D1): fontdue + DejaVu Sans, owned CPU buffer, PNG frames, `--selftest`. The live xdg-shell client is M2, not M1. | The screenshot gate needs a verifiable image before any live Wayland work; the pattern is proven eighteen times over. |
| D5 | The GUI collects the LUKS passphrase in a masked field and hands it to the engine exactly the way the TUI/CLI do: a 0600 temp key file, zeroed + deleted on drop, never in plan JSON, never on a command line, never in a `ProgressEvent::Detail` line. | Phase 9 §9 security review. A GUI that leaks the passphrase into a log line or a plan file is a security defect, not a feature. |
| D6 | Privilege: the installer runs **as root on the live media**, exactly like the TUI does. No `dracdo` call, no setuid, no password prompt inside the installer. The engine's own plan validation + refusals (full disk, corrupt repo, firmware mismatch, LUKS without initrd) are the safety net. | Phase 7 settled this: no setuid anywhere. The live session is already root; inventing a privilege hop for the installer would add attack surface for nothing. |
| D7 | The TUI is **unchanged** this phase (still Core/Tui choice). The GUI offers all three editions. The TUI stays on the live media as the fallback on tty2. | Minimal scope: the TUI is proven by the Phase 9 gate; touching its edition list re-opens its verify matrix for no user benefit. |
| D8 | The live Desktop media boots to the **graphical session**: dracinit graphical target → `dracwm` → `dracdesk` with the installer on the desktop (launcher entry + autostart on first boot of the live session). The TUI installer remains available on tty2. | A live Desktop ISO that boots to a text installer is not a Desktop live medium. The autostart is live-media-only; an installed system boots to the greeter (Phase 11 M5), never straight into the installer. |
| D9 | Install progress is the engine's own events, rendered as a phase bar + scrolling detail log. The detail log shows the last N lines only and never shows a passphrase (D5). A failed install shows the engine's `Failed` reason verbatim (honest refusal, Phase 9 style) and offers "Back to Summary" — re-running the same plan is the recovery (M7 power-cut scenario). | The front-end must not invent progress. The engine emits the truth; the GUI renders it. |
| D10 | Alongside/Manual layouts stay CLI-only in this phase (Phase 9 debt, carried). The GUI offers Guided erase + the same refusals the engine already emits for anything else. Timezone/locale/keyboard collection is M2 scope if the engine's validators allow it without a TUI change; otherwise it stays Phase 9 debt. | The GUI must not ship a layout picker whose engine path is unproven. Guided erase is the proven path (M6/M7). |

## 2. Milestones

| M | Deliverable | Gate evidence |
|---|-------------|---------------|
| M1 | Design (this doc) + `Edition::Desktop` in the engine (`plan.rs`, `plan_json.rs`, `install.rs`) + `dracinstall-gui` skeleton: steps Welcome → Edition → Disk → Layout → Summary → Installing → Done/Failed, edition picker (all three editions, min sizes), disk list from the real `probe` model, plan summary from a real `InstallPlan` + `validate()`, offscreen render + `--selftest`, lib tests | lib tests, PNG frames (each step, pixel-verified + visually inspected), selftest log, engine regression (Phase 9 M1–M4 verify subsets re-run where the edition change touches them) |
| M2 | Live xdg-shell client (`dracinstall-gui --live`) + `dracwm --install-test` SESSION-TEST-OK (drive Edition → Disk → Summary by keyboard, prove the Installing step renders engine progress from a scripted fake channel — no disk writes in the compositor test) + timezone/locale/keyboard fields if D10 allows | lib + live tests, live frames, session-test log |
| M3 | Live Desktop media: `build-live-media.sh` extended (GUI stack in the live rootfs: dracwm, dracdesk, dracinstall-gui, fonts, xkb, zoneinfo, GUI .so closure; `drac-gui` group in the on-media signed repo; graphical live target) — ISO boots in QEMU (BIOS + UEFI) to the desktop with the installer open | BIOS/UEFI boot checks, desktop + installer frames, ISO size + md5 |
| M4 | Guest proof: GUI install of the Desktop edition end-to-end in QEMU (erase install, ext4, disk boot to greeter → desktop, installed GUI apps present) + corrupt-index refusal through the GUI + LUKS Desktop install | guest run checks, disk-boot proof, frames |
| M4a | **Real input backend in dracwm (gates the M4 key drive):** libinput + udev device discovery over the libseat session, keyboard + pointer events fed into the compositor seat (evdev codes → the existing `send_key_state` / pointer paths), xkb keymap loaded from the system xkb tree, idle feed touches `/run/dracwm/last-input` on every delivered input; the synthetic-injection path stays for the session tests. Without it the live desktop accepts no real keyboard/pointer input at all (guest run 1: 0 INSTALL-KEY-RECEIVED). | host build + fmt + lib tests; guest proof: QMP send-key drives the live installer Welcome → Edition (INSTALL-KEY-RECEIVED ≥ 1, INSTALL-STATE step=Edition); greeter password typed on the real keyboard in the disk-boot phase |
| M5 | Gate: fmt, workspace host suite, sysroot build + verify (GUI installer in the sysroot set), headless compositor + installer run in the QEMU guest + PNG, break-it (kill installer mid-install + re-run same plan, corrupt index, full disk, bad passphrase file, killed compositor mid-install), security review, PHASE14-REPORT.md + commit | gate log, report, commit |

**M4a — real input backend (opened 2026-12-02 by M4 guest run 1).**
Phase 11 recorded as known debt that "no input backend exists yet;
all input so far is synthetic" and that the full dracinit-driven
login "needs a libinput keyboard backend in dracwm". M4 guest run 1
proved the consequence on the live media: the compositor never
opens any `/dev/input` device (no `libinput` dependency, no udev
discovery, no calloop input source — the only input path is the
test tick's `send_synthetic_input`), so the QMP `send-key` Enter
never reached the installer (0 `INSTALL-KEY-RECEIVED` on the
serial; the installer sat at Welcome with focus entered). The M4
key drive is therefore impossible until this milestone lands; no
ISO rebuild for M4 is useful before it. Scope: smithay
`backend_libinput` feature + the `input` crate, `LibinputInputBackend`
over udev with the existing libseat session (`LibSeatSession` as
the `Session`), keyboard + pointer events into the seat (reuse the
`send_key_state` evdev→xkb path and the pointer focus path the
synthetic drive uses), xkb keymap from the system tree (xkbcommon
0.8 is already a workspace dependency via the GUI clients), and
the idle feed (`/run/dracwm/last-input`) touched on real input as
well as synthetic. The synthetic path stays: every session test
keeps driving through it, and the new backend must not change any
session-test outcome. The sysroot + live-media builds gain the
libinput/udev `.so` closure (the host `libinput-dev`/`libudev-dev`
packages are already installed per the Phase 11 list). Gate: host
build + fmt + lib tests, then the M4 guest run re-drive (keys echo,
`step=Edition` reached) — the guest is the proof; a host run can
only prove honest failure without input devices.

**M4a — as built (2026-12-02).** New module
`crates/dracwm/src/input_backend.rs`: `create_libinput_backend`
(seat from `session.seat()` — `seat0` on the live media and the
VPS host) + `create_libinput_backend_on_seat` (explicit seat, so
the failure path is unit-testable) + pure mapping helpers
(`libinput_key_to_evdev`, `clamp_pointer`,
`accumulate_pointer`). Deps: smithay `backend_libinput` feature
+ direct `input` 0.9.0 (`default-features = false`, features
`libinput_1_19` + `udev`; cargo resolved 0.9.1, `input-sys`
1.19.0 — STEP 0 probe passed first: scratch crate `cargo fetch`
EXIT=0, then a probe binary proved `Libinput::new_with_udev` +
`udev_assign_seat("seat0")` + dispatch work against the real
seat). Session reuse: `open_drm_device` now returns the libseat
session + notifier instead of forgetting them; `DrmBackend`
owns the notifier for the run and `libseat_session()` mints a
handle from it (`LibSeatSessionNotifier::session()`) — one seat
connection, no second session, no hand-written
open/close-restricted FFI (`LibinputSessionInterface` is
smithay's). The backend is created + inserted into the calloop
loop ONLY in `run_session` for `TestMode::LiveDesktop`; if the
DRM device was opened directly (no seat) or the seat cannot be
assigned, the run fails there with a one-line error that
`main.rs` prints as `LIVE-DESKTOP-FAIL` (exit 1). Keys reuse
`send_key_state` (evdev = xkb keycode − 8); pointer position is
stored in `DracWm` (starts at output centre, relative motion
accumulates, absolute motion sets via `x_transformed` /
`y_transformed`, both clamped to the output); buttons go to the
seat's pointer at the stored position; while the lock grab is
active, motion routes to the lock surface (mirrors
`send_input_to_lock`). xkb: the default config is KEPT —
`add_keyboard(Default::default(), 200, 200)` — and a unit test
proves what it resolves to: compiled from the system xkb tree
(env overrides cleared in-test) it is exactly one layout, the
"us" layout — its descriptive name is "English (US)" and a fresh
state maps KEY_A to 'a'. No `resume()` call: a fresh udev context is active once
the seat is assigned (the `input` crate's own doc example calls
none; the probe confirmed `resume()` on an active context
returns Ok but it is not needed). **Host proof:** build + fmt +
lib tests (see STATUS.md for the numbers); the host run proves
honest behaviour only — the VPS host yields ZERO libinput events
(probe: 3 s of dispatch, `ADDED=0 OTHER=0`): logind denies the
device opens over SSH (EPERM, the Phase 11 finding) and
`/dev/input/event*` is `660 root:input`. A namespace probe with
`/run/dbus` hidden (system bus is the only logind path — `ss`
shows all dbus connections on
`/run/dbus/system_bus_socket`) still opens the session
(`SEAT=seat0`), so session creation needs no daemon; in the
guest, where the compositor runs as root, the opens succeed by
raw permission. **Guest proof still pending:** M4 guest run 2
(QMP send-key → `INSTALL-KEY-RECEIVED` ≥ 1, `step=Edition`;
greeter password typed on the real keyboard in the disk-boot
phase). **Closure:** none needed in the build scripts — the
live-media staging computes the `.so` closure from each binary's
NEEDED entries (`copy_needed_of`/`copy_lib`), so `libinput.so` /
`libudev.so` are picked up automatically; the GUI load-check
asserts they resolve, verified at the ISO rebuild. **Debt
(M4a):** touch, gesture, scroll-axis and switch events are not
mapped yet (ignored); the libseat notifier is never inserted
into the event loop, so VT-switch pause/resume events are not
handled (live media runs on one VT).

**M3 live-desktop mode (`dracwm --live-desktop`, step 1).** The
persistent compositor mode the live media boots into: it builds the
DRM backend with the existing `build_drm_backend()` (QEMU virtio-gpu
path), spawns `dracdesk --live --apps-dir
/usr/share/dracos/applications` (layer shell) and `dracinstall-gui
--live` (xdg toplevel, real engine path — no fake-install hook) as
Wayland clients with `WAYLAND_DISPLAY=dracwm-0`, prints
`LIVE-DESKTOP-READY` once both clients are mapped and the first
frame has flipped to scanout, writes `frame-live-desktop.png` at
READY and refreshes it every 30 s while the session runs, then runs
the event loop until SIGTERM/SIGINT. The tiled installer window
sits in the live work area below the desk panel (y=48, not the
plain y=8 work area — the panel is a layer surface over rows
8..48 and hid the installer's ember bar + header title in guest
run 2), and the compositor's own frame validation asserts the
installer's bar at y=52. On a signal it reaps both
children and exits 0; if the desk shell dies the run fails instead
(the installer closing is not fatal — its window just unmaps). `ctl
stop` on the service cancels a pending restart (a stop after a
SIGTERM-to-pid exit must not respawn the compositor — guest run
2). With
no DRM device the mode fails honestly: non-zero exit with one clear
`LIVE-DESKTOP-FAIL` line and no session started. `dracinit` starts
it on the live media via `etc/dracinit/services/live-desktop.service`
(`ExecStart=/usr/bin/dracwm --live-desktop`, `Restart=always`);
wiring it into `live.target` and the GUI stack in the live rootfs is
the build-script step (M3 step 2).

**M3 step 2 — as built.** `build-live-media.sh` (extended, not
rewritten) stages into the live rootfs: `dracwm` + `dracdesk` +
`dracinstall-gui` from the sysroot release build (md5-verified);
their transitive `.so` closure flattened into `/lib64` (sysroot
dirs first, the sysroot GUI closure dir included, host multiarch
only as fallback); DejaVu Sans + Sans Mono; the whole xkb tree;
the whole zoneinfo tree + `/etc/localtime` → Asia/Karachi;
`dracinstall-gui.desktop` into `/usr/share/dracos/applications`;
`live-desktop.service` staged md5-verified from the repo unit
file. The other 18 GUI apps are NOT in the live rootfs — they
install via the `drac-gui` group. The on-media repo gains
`[drac-gui]`: the 28 GUI binaries as their own `.drac` each (the
3 live binaries + greeter/lock/settings/fm/term/store/notifyd +
the 18 Phase 13 apps; `dracwm-test-client` is not packaged),
`drac-gui-libs` (the transitive `.so` closure of all 28,
computed from the binaries, never hard-coded), and
`drac-gui-data` (fonts + xkb + zoneinfo + the `.desktop` files
that exist — currently only `dracinstall-gui.desktop`).
`live.target` is `Wants=core.target live-desktop.service
rescue-tty2.service getty-console.service`; `installer-tty1.service`
is NOT staged (the compositor owns the console/VT) and its
absence from the packed initramfs is asserted. The staging is run
through `build/phase10/normalize-rootfs.sh` before packing, and
the packed initramfs is asserted root-owned with `/etc/shadow`
0600. **Runtime-dir fix found by this step:** `ListeningSocket::bind`
(wayland-server) refuses with `RuntimeDirNotSet` when
`XDG_RUNTIME_DIR` is unset, and dracinit sets none for
`live-desktop.service` — so `dracwm --live-desktop` now defaults
it to `/run/dracwm` (created 0700) when the operator set no
absolute value (`crates/dracwm/src/drm.rs`,
`ensure_live_runtime_dir`, unit-tested). **Known gaps (M4
debt):** per-app `.desktop` files do not exist yet, so the
installed desktop's launcher shows only the installer;
`/etc/localtime` is a live-media symlink only — the installed
system stays UTC until the installer collects a timezone
(Phase 9 debt); the live frame is at the DRM mode size
(1024x768 on this QEMU virtio-gpu in the BIOS guest run, not
1280x720 — the compositor takes the connector's first mode).

## 3. M1 recipe (this run)

1. **Design:** this doc, `docs/PHASE14-DESIGN.md`.
2. **Engine change** (`crates/dracinstall`):
   - `plan.rs`: `MIN_ROOT_MIB_DESKTOP: u64 = 2048`; `Edition::Desktop`
     variant; replace `group()` with `extra_groups() -> &[&'static
     str]` (Core `[]`, Tui `["drac-tui"]`, Desktop `["drac-tui",
     "drac-gui"]`); `min_root_mib()` gains the Desktop arm.
     `group()` has exactly one caller (`install.rs:247`) — no
     other call sites.
   - `install.rs`: `planned_groups` extends with
     `plan.edition.extra_groups()`; fix the two doc comments
     (§243–244, §253–255) that say "then `drac-tui` for the TUI
     edition" to name the edition group list. Existing tests at
     :1109/:1175 (Tui → `[core, tui]`) stay green unchanged.
   - `plan_json.rs`: parse `"desktop"` → `Edition::Desktop`;
     add a parse test. TUI (`tui.rs` `EditionChoice`) untouched
     (D7).
   - New tests: Desktop `planned_groups` == `[drac-core,
     drac-tui, drac-gui]`; Desktop `min_root_mib()` == 2048;
     `validate()` rejects a Desktop plan whose root is < 2048
     MiB (if `validate_layout` enforces the minimum — check,
     don't assume); `"desktop"` round-trips through plan JSON.
   - Regression: `cargo test -p dracinstall` full crate green
     on the VPS (host), `cargo fmt` clean.
3. **Crate:** `crates/dracinstall-gui`, added to workspace
   members (`Cargo.toml` members list, alphabetical where the
   list allows — it ends `…dracpdf-gui`; append after it).
   Deps (mirror `dracupdate-gui`): `dracinstall`, `dracpkg`,
   `dractheme`, `fontdue`, `image` (PNG out in the bin only, as
   in the template). NO new deps beyond what the template
   already uses; no network, no setuid.
4. **Model (`lib.rs`, template = `dracupdate-gui/src/lib.rs`):**
   - Steps: `Welcome → Edition → Disk → Layout → Summary →
     Installing → Done | Failed`. `InstallerKey` enum
     (Up/Down/Left/Right/Enter/Back/Tab/char input for the
     hostname/passphrase fields — keep the key set minimal and
     unit-testable, no Wayland).
   - `EditionChoice` in the GUI lists all three editions with
     their description + `min_root_mib()`; default Desktop.
   - Disk step: `load_disks(sys_root, dev_root)` wraps
     `dracinstall::probe::list_disks` + `probe_disk`; the
     selftest seeds it from a fixture sysfs tree (no real disks
     touched). Each row: name, size (human), table kind or
     "blank", partition count.
   - Layout step: filesystem choice (ext4/btrfs/xfs, ext4
     default — the TUI's `FilesystemChoice`), erase/guided only
     (D10); hostname field (validated by
     `validate_hostname`); LUKS toggle + masked passphrase
     field (D5 — the lib stores the passphrase only as a
     `Zeroizing` guard: a `Vec<u8>` zeroed on drop; never
     logged, never rendered).
   - Summary step: `build_plan()` assembles a real
     `InstallPlan` (`InstallPlan::guided` + edition + fs +
     hostname + LUKS) and runs `validate()`; validation errors
     render on the summary frame and block Install.
   - Installing step: `InstallRunner` spawns `run_install` in
     a worker thread with a `std::sync::mpsc` channel and maps
     `ProgressEvent` → `(phase, detail_log, done|failed)`;
     the lib exposes `feed_event(&mut self, ev)` so tests drive
     the state machine with a scripted event stream — no disk
     writes in any lib test. The bin's `--selftest` never starts
     a real install.
   - Render: `Frame` + `load_font` + `render` + `render_sized`
     copied in shape from the template (WIDTH 1280, HEIGHT 720,
     BAR_H 8, ember bar, title, step indicator "Step N of 6",
     footer with key hints). Every step renders a distinct
     frame; the Installing frame shows phase + progress bar +
     last detail lines.
5. **Bin (`main.rs`, template = `dracupdate-gui/src/main.rs`):**
   `--selftest` builds a fixture (temp sysfs tree with one
   4 GiB blank disk + one seeded disk, so the disk list shows
   both; a fixture `InstallPlan` for the summary), walks every
   step by key, renders + writes PNGs
   (`build/phase14/frame-m1-<step>.png`), pixel-validates
   (ember bar present, step title present, selection tick on
   the chosen edition/disk, summary lines present, validation
   error shown for a deliberately short root), prints
   `INSTALL-SELFTEST-OK`, exit 0. `--help` prints usage.
   `--live` is M2 — the bin refuses it with a clear message
   until then (not a silent fall-through).
6. **Tests (`lib.rs`, ≥ 18):** edition list = 3 with Desktop
   default + min sizes 1024/1536/2048; step machine forward/back
   incl. back from Summary to Layout; disk list parses the
   fixture (blank vs seeded); `build_plan` + `validate()` green
   for the fixture and red for a too-small root / bad hostname;
   filesystem choice cycles ext4→btrfs→xfs; `feed_event` maps
   Started→phase, Detail→log line (cap N), Done→Done,
   Failed→Failed with the reason verbatim; passphrase buffer is
   zeroed on drop (assert the bytes are zero after drop — via a
   test-only accessor, not by logging it); render smoke per step
   (frame non-blank, ember bar pixels present).
7. **Build:** `cargo build -p dracinstall -p dracinstall-gui`
   on the VPS in a named screen session
   (`dracos-p14m1-build`); `-j2` max. Do not block a watchdog
   run on a long build; check next run. Explicit `cargo build`
   before executing any bin (AGENTS.md lesson: `cargo test`
   does not rebuild bin targets).
8. **Selftest + frames:** `dracinstall-gui --selftest` on the
   VPS; PNGs pulled back md5-verified, pixel-checked +
   visually inspected.
9. **Regression:** `cargo test -p dracinstall` (full crate) +
   `cargo test -p dracinstall-gui` green; `cargo fmt --check`
   clean over the workspace (or at least the two touched
   crates — record which). No wider regression is owed in M1:
   `dracinstall-gui` has no dependents and the engine change
   touches only `planned_groups` + `plan_json` + `plan`.
10. **STATUS.md + commit:** prepend the M1 entry (real numbers,
    commit hash); local commit, no remote, no push. Sync the
    tree to the VPS at the end of the run's work (never
    `rsync --delete` local→VPS; explicit destination paths —
    the AGENTS.md rsync lesson).

## 4. M2 recipe (next run — sketch, not this run)

Live client `crates/dracinstall-gui/src/live.rs` from the
`dracupdate-gui/src/live.rs` template (Wayland connection,
toplevel, keyboard → `InstallerKey`, frame callback renders
the lib `Frame` into the shm buffer); `dracwm --install-test`
in `crates/dracwm/src/session.rs` mirroring `--update-test`
(TestMode/TestPhase/key consts/spawn arms/phase handlers/
validators/`run_install_test`); drive Edition → Disk →
Summary by synthetic keys; the Installing step is proven
against a scripted fake progress channel (a real install
inside the compositor test would partition the host disk —
never). Timezone/locale/keyboard fields land here only if
they can be validated by the existing engine validators
without a TUI change (D10).

## 5. Debt this phase inherits (carried, not re-litigated)

Phase 9: Alongside/Manual TUI-less (D10 keeps it); timezone/
locale/keyboard not collected by the TUI; installed root
read-only; LUKS fs-UUID cache stale; shared-ESP detector
reports one OS per ESP. Phase 10: glibc 2.44 5 CVEs; armv7
image ships without the C userland; i386 `_llseek` latent gap;
x86_64 live ISO carries the rootfs ownership defect (normalize
fix needed in the live-media pipeline — M3 re-packages from
the cleaned staging, so the Desktop ISO is clean by
construction; the old TUI ISO is not re-cut in this phase).
Phase 11 M7 gate debt. Phase 12: store Install/Remove/Update
stubs (the GUI install via dracdo/polkit is later work — the
installer is NOT that path: it runs as root on live media, D6).
Phase 13 M1–M6 debt as recorded in STATUS.md (incl. the two
M7 break-it FINDINGs: D4 unimplemented, no image size cap).

## 6. Ubuntu counterpart (D8 of Phase 13, recorded now)

`dracinstall-gui` ↔ Ubuntu Installer (Subiquity/Ubiquity
successor): edition picker ≈ Ubuntu's flavour choice at
download time (ours is in-installer); disk/layout/summary
steps ≈ the same flow; our honest-refusal + re-run-same-plan
recovery is the differentiator to parity-sheet in Phase 16.
Deliberate omissions for this phase: Alongside/Manual in the
GUI (D10), timezone/locale/keyboard in the GUI unless M2
allows it, no OEM mode, no third-party driver/repo toggles.
