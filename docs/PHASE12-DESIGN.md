# Phase 12 — Desktop Complete: Design

Date: 2026-12-01 · Plan §10 Phase 12: "Desktop complete: `dracdesk` shell
(panel/launcher/notifications/quick settings), file manager, terminal,
software centre". First GUI milestone: end of Phase 12.
Phase 11 DONE (gate 8/8, commit 679b481). All build/test on the VPN VPS
129.151.46.67 only.

## 0. What already exists (do not rebuild)

- GUI platform (Phase 11): `dracwm` Smithay 0.7.0 compositor (headless
  Pixman + DRM/KMS via libseat, xdg-shell + layer-shell, synthetic
  input, session test), `dracgreeter` + `draclock` layer-shell clients
  (dracpam auth, session handoff via dracinit), `dractheme` (TOML
  themes, dark/light, AA validation), `dracsettings-gui` skeleton
  (sidebar + 8 pages, offscreen render, real Display/Network/Users).
- Core+TUI system boots on x86_64, i686, aarch64, armv7 + Pi images
  (Phase 10): kernel 6.18.65-dracos, dracinit, dracsh, drac-coreutils,
  dracnet, dracpkg, dracdo, drackey, dracpol, dracbox, dracpam, dracinstall.
- TUI file manager `dracfm-tui` exists (Phase 8); the GUI file manager
  is a new crate, not a port. TUI settings front-end exists; the GUI
  settings app is Phase 11's skeleton.
- No desktop shell, no GUI file manager, no GUI terminal, no software
  centre, no notification centre, no icon theme. This phase is the
  shell + the four §9 system apps' first GUI forms.

## 1. Decisions (locked for this phase)

| # | Decision | Why |
|---|----------|-----|
| D1 | Offscreen render first for every new GUI app (the Phase 11 greeter/lock/settings pattern): fontdue + DejaVu Sans from a path, owned CPU buffer, PNG frames, `--selftest` | The screenshot gate (§8) needs a verifiable image before any live Wayland work; the pattern is proven three times over. Live layer-shell/xdg-shell clients are the step-2 of each milestone, not step-1. |
| D2 | `dracdesk` is the shell crate: top panel + launcher + (M2) notification centre + quick settings. It is a Wayland client (layer-shell, like greeter/lock), NOT a compositor plugin | Same reason as D5 in Phase 11: testable, screenshottable, replaceable without touching dracwm. The compositor only owns window placement + input. |
| D3 | App list comes from `.desktop` files in `/usr/share/dracos/applications` (freedesktop `Name=`/`Exec=`/`Icon=` subset, parsed by hand, no new dep) | The launcher must list real apps, not a hardcoded array. Invalid files are listed as skipped, never silently dropped (the dractheme rule). A missing directory yields an empty list + a shown error, never a crash. |
| D4 | Icons in this phase are letter tiles (first letter of the app name in a rounded square) | No icon theme exists yet (Phase 13 owns the icon theme). A drawn glyph is honest; a fake icon file would be placeholder art, which §8 forbids in release — and this is not release, it is a skeleton with the gap recorded as debt. |
| D5 | Clock is UTC `HH:MM` from `SystemTime` via a hand-rolled civil-time conversion (no chrono dep) | No timezone database exists in the guest yet (Phase 9 debt: timezone not collected by the installer). UTC is labelled as UTC in the code; local-time support is Phase 13+ debt. |
| D6 | Terminal (`dracterm`) spawns the real `dracsh` over a PTY (libc `forkpty`-equivalent via `openpty` + fork/exec, no new dep beyond libc) and renders its scrollback offscreen | A terminal that does not run a real shell is a stub, not a terminal. The PTY path is the same mechanism dracinit's getty uses. |
| D7 | Software centre (`dracstore-gui`) lists packages from the real `dracpkg` repo index (signed index, read-only in M5 step 1) and installs through `dracpkg` itself | The centre must never invent packages or bypass the signed-repo verification. Install/remove in the guest is the M5 step-2 proof. |
| D8 | Notification centre is in-memory only in this phase (add/dismiss/list API, persisted nowhere) | No notification daemon protocol exists yet; persistence is Phase 13 work. An in-memory list with a real API is the honest skeleton. |
| D9 | Screenshot gate continues: every visual milestone produces PNG frames rendered offscreen, inspected against §8, and kept in `build/phase12/` | QEMU has no display; the PNG dump is the screenshot. A milestone with no PNG is not done. |

## 2. Milestones

| M | Deliverable | Gate evidence |
|---|-------------|---------------|
| M1 | `dracdesk` shell skeleton: top panel (launcher button, 4 workspaces, clock, tray, quick-settings button) + launcher window (search field, app grid from `.desktop` files, letter-tile icons, search filter); offscreen render + `--selftest` + PNG frames | `cargo build` + `cargo test` on VPS, desktop + launcher PNGs, selftest log |
| M2 | Notifications + quick settings: notification centre (add/dismiss/list, rendered panel) + quick-settings panel (Wi-Fi/Bluetooth/brightness toggles — read-only state where a backend exists, honestly-labelled stubs elsewhere) | lib tests, notification + quick-settings PNGs |
| M3 | `dracfm-gui` file manager: offscreen render, real directory listing + navigation (parent, enter dir), file rows (name/size/type), honestly-labelled stubs for copy/move/delete | lib tests, file-manager PNGs, guest listing check |
| M4 | `dracterm` terminal: PTY spawn of `dracsh`, scrollback render offscreen, typed input echoed by the real shell, `--selftest` proves `echo` round-trip | lib tests, terminal PNG, PTY round-trip log |
| M5 | `dracstore-gui` software centre: package list from the real dracpkg repo index (read-only step 1), search, install/remove via dracpkg (step 2, guest proof) | lib tests, store PNGs, guest install log |
| M6 | Gate: fmt, workspace host suite, sysroot build (x86_64; cross-arch attempted, result recorded honestly), headless compositor + shell run inside QEMU guest + PNG, break-it (kill shell mid-render, corrupt .desktop file, bad repo index, terminal flood), security review, PHASE12-REPORT.md + commit | gate log, report, commit |

## 3. M1 recipe (this run starts it)

1. **Crate:** `crates/dracdesk`, added to workspace members; deps
   `dractheme`, `fontdue = "0.9"`, `image` (png only). No smithay yet
   (offscreen first, D1); the live layer-shell client is M1 step 2.
2. **State:** `DeskState { theme, workspaces: [Workspace; 4],
   active_workspace, launcher_open, search_query, apps: AppList,
   clock_utc: String }`. `AppEntry { name, exec, icon: Option<String>,
   source: PathBuf }`; `AppList { dir, dir_error, apps, skipped:
   Vec<(String, String)> }`.
3. **`.desktop` parse:** read `*.desktop` in `dir`, sorted; a file
   needs `Name=` and `Exec=` (both non-empty) to be an app; `Icon=`
   optional; anything else skipped with the reason. No `[Desktop
   Entry]` section requirement — the parser is a line scan, and a
   file with neither key is skipped, not an error.
4. **Render (1280x720):** desktop frame — background (theme bg),
   ember 8 px bar at top (same as greeter/lock), panel 40 px below
   the bar (surface colour): launcher button ("dracOS" + ember dot),
   workspace pills 1–4 (active = selected colour + ember underline),
   clock centred (UTC HH:MM), tray right (network + volume glyphs as
   text: "NET", "VOL" — letter tiles again, D4), quick-settings
   button ("QS"). Launcher frame — same panel + a centred launcher
   window (surface, 640x440): search field (field colour, query text
   or "Search apps..." placeholder), app grid 4 columns of letter
   tiles + names, filtered by `search_query` (case-insensitive
   substring on name); a footer line with the app count, or "(no
   apps found)" when the filter matches nothing.
5. **Clock:** `clock_utc_now()` — `SystemTime::now()` →
   seconds-since-epoch → civil date/time (days → y/m/d via the
   Howard Hinnant algorithm, seconds → h/m); returns `"HH:MM"`.
   Unit-tested against known epochs (0 → 00:00, 43200 → 12:00,
   86399 → 23:59, 1700000000 → 22:13).
6. **Selftest:** `dracdesk --selftest [--apps-dir PATH] [--font
   PATH] [--out-dir PATH]` renders desktop + launcher frames (the
   launcher frame with the fixture query empty, plus one with
   `search_query = "set"` to prove the filter), pixel-validates
   (ember bar, panel surface, workspace active pill, clock text,
   launcher search field, ≥1 app tile, filtered frame shows only
   matching apps), writes PNGs to `build/phase12/`, prints
   `DESK-SELFTEST-OK`, exits 0.
7. **Build:** `cargo build -p dracdesk` on the VPS in a named screen
   session (`dracos-p12m1-build`); deps are already in the lock
   (fontdue/image/dractheme), so the build should be fast. Do not
   block a watchdog run on a long build; check next run.
8. **Tests:** lib tests ≥ 12 — workspace switch + out-of-range
   rejection, search filter (match / no-match / case-insensitive),
   `.desktop` parse (valid, missing Exec, missing Name, Icon
   optional, skipped recorded), clock known epochs, frame pixel
   checks (bar, panel, active pill, tile, field), render at guest
   size 1024x768 completes.

## 3b. M1 step 2 recipe — live layer-shell client (this run)

Step 1 proved the shell offscreen. Step 2 makes it a real client
under dracwm and proves it end to end, following the greeter/lock
pattern (Phase 11 M4/M5) — plus one compositor change the greeter
never needed: **dracwm must hold more than one layer surface**.

1. **dracdesk lib additions** (unit-testable, no Wayland):
   `DeskKey` (Char/Backspace/Escape/Return/Workspace) +
   `DeskState::apply_key` (typing edits the query only while the
   launcher is open; Escape closes + clears; Return returns the
   first filtered app via `launch_selected`; digits switch
   workspace only while closed); `split_exec` (whitespace split,
   freedesktop field codes dropped — no quoting, no shell);
   `launch_app` (fork + exec, stdio to /dev/null, a reaper thread
   so no zombie is left behind the shell); `render_panel_sized`
   (bar + panel only — the desktop render would draw the wordmark
   over a 48 px panel surface).
2. **`dracdesk --live`** (`crates/dracdesk/src/live.rs`, modelled on
   the greeter's `live.rs`): TWO Top-layer surfaces — the panel
   (`dracdesk-panel`, Top|Left|Right, exclusive zone 48, keyboard
   None) and the launcher (`dracdesk-launcher`, all four anchors,
   exclusive zone 0, keyboard Exclusive). The launcher surface is
   fullscreen and reuses the offscreen launcher render verbatim
   (the window geometry lives in the render, not the surface) —
   a centred 640x440 surface with transparency is future work, not
   this step. The panel requests its height explicitly,
   `set_size(0, 48)`: smithay protocol-errors a 0 height without
   top+bottom anchors at the first commit (proven by the first
   desk-test run). `--exit-after N` bounds the run (timeout exits
   0). Starts with the launcher open (no compositor keybinding to
   open it yet — debt). Escape / a successful launch closes the
   launcher surface and the client keeps running on the panel.
   A failed spawn prints `DESK-LAUNCH-FAIL` and stays open.
3. **dracwm multi-surface support** (`crates/dracwm/src/session.rs`):
   `layer_surface: Option` → `layer_surfaces: Vec` +
   `layer_mapped: Vec<WlSurface>` + `lock_surface: Option<WlSurface>`
   (the grab proof needs the lock surface specifically).
   `new_layer_surface` suggests the size by namespace (panel →
   width x 48, everything else fullscreen); `handle_layer_commit`
   tracks mapped per surface; `collect_elements` renders
   non-background layers newest-first, then windows, then
   Background layers last (greeter still under the windows, lock
   still topmost); `layer_destroyed` clears keyboard focus when
   the destroyed surface held it (the launcher on Escape/launch).
   `layer_of_surface` reads the layer from the cached state.
4. **`dracwm --desk-test`** (`TestMode::Desk`): builds a scratch
   apps dir (`/tmp/dracdesk-desk-test`) with two apps — Marker
   (Exec = a script that touches `marker-ran`) and Settings
   (which the query must filter out) — then types "mark" (evdev
   50/30/19/37), waits for all 4 `DESK-KEY-RECEIVED` echoes,
   settles 3 s, validates the composited frame
   (`validate_desk_frame`: bar, panel surface, search field,
   query text, Marker tile present, second tile slot bare), sends
   Enter, and succeeds only when `DESK-LAUNCH name=Marker`
   appears AND the marker file exists — the launch is real only
   when the app ran. Frame: `build/phase12/frame-m1-desk-live.png`.
5. **Gate evidence for this step:** `cargo build` + `cargo test -p
   dracdesk -p dracwm` + `cargo fmt --check` all green on the VPS,
   `dracwm --desk-test` `SESSION-TEST-OK`, the composited frame
   pixel-verified + visually inspected, and the greeter/session/lock
   regression tests re-run green (they share the refactored layer
   code).

## 3c. M2 recipe — notifications + quick settings (this run)

Step 1 only (offscreen, D1): the live layer-shell step is later
work, like M1's step 2. The shell gains the state + renders; the
live client does not open these panels yet (debt).

1. **Notification centre** (`crates/dracdesk/src/lib.rs`):
   `Notification { id, app, title, body, received_at }` +
   `NotificationCentre` (in-memory, D8): `add`/`add_at` (id
   assigned, oldest evicted past `NOTIF_CAP` = 20), `dismiss(id)`
   (false for unknown ids, never an error), `clear`, `count`,
   `list_newest` (newest first). `age_text` ("just now" / "Nm ago"
   / "Nh ago" / "Nd ago"; future timestamps read "just now").
   `DeskState` gains `notifications`, `notif_open`.
2. **Quick settings:** `QsState` (On/Off/Unavailable(reason)) +
   `QuickSettings { wifi, bluetooth, brightness: Option<u8> }`.
   Wi-Fi is probed from `/sys/class/net` (first iface with a
   `wireless` subdir; `operstate` up → On, else Off; none →
   Unavailable "No Wi-Fi device"). Brightness is probed from
   `/sys/class/backlight` (first device with `brightness` +
   `max_brightness` → 0–100; none → `None`). Bluetooth has no
   backend in dracOS yet → always Unavailable "No Bluetooth backend
   yet", honestly labelled. Probes take a root path so tests can
   fabricate sysfs. `DeskState` gains `qs`, `qs_open`.
   Toggling is NOT implemented in this step: the panel shows
   read-only state (design §2: read-only where a backend exists,
   stubs elsewhere) — applying changes is later work.
3. **Render:** one shared side panel (x 880, y 56, 384x400, below
   the top panel): notification rows (app + age, title, body,
   truncated to fit; header "Notifications (N)"; footer "Clear
   all" / "Showing N of M") and quick-settings rows (Wi-Fi /
   Bluetooth state pills — accent = On, selected = Off, field =
   Unavailable — with the reason text; brightness slider bar +
   percent, or "No backlight device"). `render_notifications` /
   `render_quick_settings` helpers; `render_desktop_sized` draws
   whichever panel is open (QS above notifications when both are).
4. **Selftest:** extends the M1 selftest — notifications frame (3
   fixture notifications), empty-centre frame, quick-settings
   frame (fixture: Wi-Fi On, Bluetooth unavailable, brightness
   80%), each pixel-validated + written to `build/phase12/` as
   `frame-m2-*.png`. `DESK-SELFTEST-OK` still the final line.
5. **Gate evidence for this step:** `cargo build` + `cargo test -p
   dracdesk` (20 old + 13 new) + `cargo fmt --check` green on the
   VPS, selftest `DESK-SELFTEST-OK`, the three M2 frames
   pixel-verified + visually inspected, regression (dracwm 14/14,
   greeter, lock, settings-gui, dractheme) green — the shared
   render path (`render_desktop_sized`) is touched by the panel
   hook, so the M1 frames are re-validated by the same selftest
   run.

## 3d. M2 step 2 recipe — live layer-shell side panels (this run)

Step 1 proved the panels offscreen. Step 2 makes them real
layer-shell surfaces under dracwm and proves both panels end to
end, following the M1 step-2 pattern — plus one compositor
change the greeter never needed: **keyboard focus must return
to the launcher when a side panel closes**.

1. **dracdesk lib additions** (unit-testable, no Wayland):
   `DeskKey::Notifications` / `DeskKey::QuickSettings` (F2/F3 in
   the live client) + `apply_key` rules: F2 toggles the
   notification centre, F3 toggles quick settings, opening one
   closes the other; while a side panel is open only Escape /
   F2 / F3 act — typing and Return are dropped, never queued
   (the launcher is behind the panel); Escape closes the side
   panel first, the launcher second. `DeskState::seed_fixtures`
   fills the centre + QS from the fixtures (the `--live
   --fixture` test path — the real system has no notification
   producer yet). `render_launcher_sized` suppresses side
   panels: the launcher surface never paints a partial panel
   under its window (the panel owns its own surface).
2. **`dracdesk --live`** (`crates/dracdesk/src/live.rs`): a third
   `LayerClient`, the side surface (`dracdesk-side`, Top layer,
   all four anchors, exclusive zone 0, Exclusive keyboard —
   created on demand when a panel opens, destroyed when it
   closes). It renders `render_desktop_sized` at its Configure
   size (desktop + whichever panel is open; the launcher window
   is never drawn there). F2/F3/Escape drive it through
   `apply_key`; `DESK-SIDE-OPEN notifications|quicksettings` /
   `DESK-SIDE-CLOSED` mark the transitions for the test.
   `--fixture` seeds the fixtures so the test's panels show
   real rows, not the empty state.
3. **dracwm focus restoration** (`crates/dracwm/src/session.rs`,
   `layer_destroyed`): when a destroyed surface held keyboard
   focus, the compositor refocuses the newest remaining mapped
   Exclusive layer surface (the launcher when a side panel
   closes) instead of leaving the seat focusless. The lock path
   is untouched (its destroy still refocuses a session window).
4. **`dracwm --desk-test`** (extended): after the launcher frame
   validates, F2 opens notifications (3 mapped surfaces), the
   composited frame is validated (ember bar, panel, side-panel
   surface, header text, first notification title) and saved
   as `frame-m2-side-notif.png`; Escape closes it (2 mapped);
   F3 opens quick settings, validated (header, Wi-Fi On pill
   accent, Bluetooth Unavailable pill field, brightness fill +
   track) as `frame-m2-side-qs.png`; Escape closes it; the
   launcher frame is validated again (the focus restoration
   proof — Enter must reach the launcher) and saved as
   `frame-m2-side-after.png`; Enter launches Marker, proven by
   the marker file. Timeouts bumped (client 120 s, deadline
   150 s) for the two extra round trips.
5. **Gate evidence for this step:** `cargo build` + `cargo test
   -p dracdesk -p dracwm` + `cargo fmt --check` green on the
   VPS, `dracwm --desk-test` `SESSION-TEST-OK`, the two side
   frames + the after frame pixel-verified + visually
   inspected, regression (session/greeter/lock tests +
   settings-gui + dractheme) green — the refactored focus
   path is shared with the lock test.

## 3e. M3 recipe — `dracfm-gui` file manager, step 1 offscreen (this run)

Step 1 only (offscreen, D1): the live xdg-shell client is later
work, like M1's step 2. The listing + navigation are real; the
write operations are honestly-labelled stubs.

1. **Crate:** `crates/dracfm-gui`, added to workspace members;
   deps `dractheme`, `dracfm-tui` (the listing model — names,
   sizes, kinds, symlink targets, dirs-first name sort — is
   reused, not re-implemented), `fontdue = "0.9"`, `image` (png
   only). No smithay yet (offscreen first, D1).
2. **State:** `FmState { theme, path, entries, skipped,
   dir_error, selected, show_hidden, sort, status }`.
   `load` via `dracfm_tui::list_dir`; a missing/unreadable
   directory sets `dir_error` (shown on screen, never a
   crash); unreadable entries are counted in `skipped`.
   `enter_selected` enters real dirs and symlinks-to-dirs,
   stays put (with a status message) on files and broken
   symlinks; `go_parent` stays at the filesystem root;
   `move_selection` clamps; `FmKey` (Up/Down/Enter/Parent/
   ToggleHidden/SortCycle) + `apply_key` keep the state
   machine unit-testable without Wayland.
3. **Render (1280x720):** ember 8 px bar, "Files" title, current
   path (truncated from the start — the tail is the useful
   part), toolbar Copy / Move / Delete / New Folder (field
   colour, muted text — visibly not primary actions), column
   headers Name / Size / Type, rows (kind letter tile in
   accent, name, size hint, type label; selected row = selected
   fill + ember tick; max 16 rows, then "+ N more"), empty
   directory and load-error states as honest lines, status
   message + footer at fixed y (the settings Users-page
   lesson: a long list must never push the footer off the
   frame). The footer carries the count, the sort key, and
   the stub note: "Copy / Move / Delete / New Folder are not
   implemented yet".
4. **Selftest:** `dracfm-gui --selftest` builds a fixture tree
   under `build/phase12/fm-fixture/` (docs/ + src/ + empty/,
   files of known sizes, a symlink to a directory, a broken
   symlink, a hidden file) and renders three frames — root
   (7 visible entries), subdir (enter docs, 2 entries), empty
   — each pixel-validated + written to `build/phase12/` as
   `frame-m3-*.png`. `FM-SELFTEST-OK` is the final line.
   `--dir PATH` renders one real directory instead (the
   guest-listing-check path for step 2).
5. **Gate evidence for this step:** `cargo build` + `cargo test
   -p dracfm-gui` (18 lib tests) + `cargo fmt --check` green
   on the VPS, selftest `FM-SELFTEST-OK`, the three M3 frames
   pixel-verified + visually inspected, regression (dracwm,
   greeter, lock, settings-gui, dractheme, dracdesk) green —
   only the workspace manifest is shared. The guest listing
   check (real directory inside the QEMU guest) is M3 step 2,
   not this step.

## 3f. M3 step 2 recipe — live xdg-shell client + guest listing check (this run)

Step 1 proved the file manager offscreen. Step 2 makes it a real
window under dracwm and proves it end to end, following the
test-client pattern (Phase 11 M2) for the protocol and the desk-test
pattern (M1 step 2) for the test state machine. The file manager is
an **xdg-shell toplevel**, not a layer-shell surface: it is a normal
application window the compositor tiles (a single window fills the
work area below the compositor's 8 px ember bar — `tile_layout`
proves it), and it takes keyboard focus on map like every other
toplevel (`handle_toplevel_commit` sets focus when not locked).

1. **`dracfm-gui --live`** (`crates/dracfm-gui/src/live.rs`,
   modelled on `dracwm-test-client` + the greeter's `live.rs`):
   one `xdg_toplevel` window (`app_id "dracfm-gui"`, title
   "Files"), no fixed size (so it tiles). The client renders
   `render_sized(state, font, w, h)` into a fresh wl_shm buffer
   per paint (the greeter lesson: reusing one path made the
   compositor render a stale buffer) and repaints on every
   configure and every navigation key. A 0-size first configure
   paints the lib default 1280x720 so the window maps (the
   test-client rule); the compositor's sized configure follows
   and repaints at the layout size. Keyboard drives
   `FmState::apply_key` (Up/Down/Enter/BackSpace = parent,
   `h` = hidden toggle, `s` = sort cycle, Escape closes the
   window). Markers for the test: `FM-READY` (first paint),
   `FM-KEY-RECEIVED key=<evdev> sym=<hex>` per key,
   `FM-PATH <path> entries=<n>` after every navigation key
   (the path proof — the compositor test reads it, it never
   trusts the frame alone for the path), `FM-CLOSED` on
   Escape / toplevel close, `FM-EXIT` on exit.
   `--dir PATH` sets the starting directory (default: the
   current directory); `--exit-after N` bounds the run.
2. **`dracwm --fm-test`** (`TestMode::Fm`, following the
   desk-test): builds a scratch fixture dir
   (`/tmp/dracfm-gui-fm-test`, same tree as the step-1 selftest:
   docs/ + src/ + empty/, files of known sizes, a symlink to a
   directory, a broken symlink, a hidden file) and spawns
   `dracfm-gui --live --dir <fixture>`. Phases: `WaitFmMap`
   (1 window mapped AND `layout_matches` — the window must sit
   at its layout rectangle with a matching buffer, not merely
   exist); `FmKeys` (Down, Up, Enter — one per tick: selection
   moves to `empty`, back to `docs`, Enter enters `docs`);
   `WaitFmEcho` (3 `FM-KEY-RECEIVED` + an `FM-PATH` ending in
   `/docs`); `WaitFmSettle` (3 s, the paint-lag rule);
   `RenderFmDocsFrame` (composited frame validated +
   `frame-m3-fm-live-docs.png`); `SendFmParent` (BackSpace);
   `WaitFmParentEcho` (`FM-PATH` back at the fixture root);
   `WaitFmSettle2`; `RenderFmRootFrame` (validated +
   `frame-m3-fm-live.png`); `SendFmEscape`; `WaitFmClosed`
   (`FM-CLOSED`, then Done). `validate_fm_frame` checks the
   compositor bar (640,4) + the window's own bar (640,12) +
   title band + path band + first toolbar button (field
   colour) + column-header band + the selected-row ember tick
   (14,192) + first-row name text + footer band — geometry
   mirrors the offscreen render, shifted +8 px by the
   compositor bar; the path itself is proven by the `FM-PATH`
   lines, not by pixels.
3. **Guest listing check:** `build/phase12/package-guest-fm.sh`
   (modelled on `package-guest-lock.sh`, minimal: p8 rootfs
   staging copy + the debug `dracfm-gui` binary stripped +
   DejaVuSans.ttf — no compositor, no xkb data, the selftest
   needs neither) and `build/phase12/test-p12m3-guest.py`
   (modelled on `test-p11m5s3-guest.py`, no virtio-gpu: plain
   serial boot, root login, run `dracfm-gui --selftest --dir
   /etc` and `--dir /usr/bin`, check `FM-SELFTEST-OK` and that
   the entry counts equal `ls <dir> | wc -l` (the default
   listing hides dotfiles, exactly like `ls`), extract the
   `/etc` frame as base64 for local pixel inspection, clean
   poweroff, QEMU exit 0). The guest binary is the host-built
   debug binary (the M5/M7 test-image pattern — same code,
   host glibc 2.35, runs on the guest glibc 2.44); the
   from-source sysroot build of the new code is M6-gate work.
4. **Gate evidence for this step:** `cargo build` + `cargo
   test -p dracfm-gui -p dracwm` + `cargo fmt --check` green
   on the VPS, `dracwm --fm-test` `SESSION-TEST-OK`, the two
   live frames + the guest `/etc` frame pixel-verified +
   visually inspected, guest check green (both directories,
   counts match `ls`), regression (dracwm, greeter, lock,
   settings-gui, dractheme, dracdesk) green — the layer-code
   refactor is nil here (no compositor change except the test
   mode), but the regression still runs because the fm client
   shares the toplevel focus path with the session test.

## 3h. M4 recipe — `dracterm` terminal, step 2 live client

Step 2 (this run): the live xdg-shell client + the
`dracwm --term-test`, following the M3 step-2 pattern
exactly — same toplevel shape, same test-client rule
(0-size first configure paints the lib default, the sized
layout configure repaints), same phase machine shape
(map -> type -> wait echo -> settle -> render frame ->
close), same regression set plus the fm test (the shared
toplevel focus path).

1. **Live client** (`crates/dracterm/src/live.rs`,
   `dracterm --live [--shell PATH] [--font PATH]
   [--exit-after N]`): one `xdg_toplevel` window
   (`app_id "dracterm"`, title "Terminal"), no fixed size
   (the compositor tiles it). The client spawns the real
   `dracsh` on a PTY at startup (scratch HOME, `TERM=xterm`;
   a shell that dies at once is an honest error, never a
   window with no shell behind it) and polls the PTY master
   every loop iteration (`drain` 10 ms, feed, repaint when
   there was output) alongside the Wayland socket (50 ms
   timed wait, the greeter/fm pattern). `TermState` parses
   the PTY stream; `render_sized` paints into a fresh shm
   buffer per paint. Markers: `TERM-READY` (first paint),
   `TERM-KEY-RECEIVED` per key, `TERM-LINE <line>` for each
   newly completed non-empty output line (the marker proof —
   the test reads it, never the frame alone),
   `TERM-CHILD-EXIT` when the shell exits (the window closes
   with it, like a real terminal), `TERM-CLOSED`,
   `TERM-EXIT`.
2. **Key mapping** (`key_to_action`, pure, unit-tested):
   Return/KP-Enter -> CR, BackSpace -> DEL (dracsh accepts
   0x7f and 0x08; DEL is what a terminal sends), Tab -> TAB,
   arrows -> CSI A/B/C/D, printable keys -> their utf8 text,
   Escape -> Close (the client's close key, never sent to
   the shell — dracsh's line editor has no use for a bare
   Escape), anything else -> Ignore. No modifier tracking
   yet (debt): Ctrl+C / Ctrl+D do not work — the test types
   plain text and `exit` instead.
3. **`dracwm --term-test`** (`TestMode::Term`):
   WaitTermMap (1 window + `layout_matches`) -> TypeEcho
   (`echo hello-termtest` + Return, one evdev key per tick;
   lowercase only — the test sends single keys with no
   modifiers, so no Shift+letter is possible) -> WaitTermEcho
   (all keys echoed + a TERM-LINE containing the marker) ->
   WaitTermSettle (3 s, the paint-lag rule) ->
   RenderTermFrame (validate: both ember bars, title, meta,
   text on rows 0-2, a cursor block somewhere on rows 0-2,
   footer — every band the offscreen band shifted +8 by the
   compositor's bar) -> TypeExit (`exit` + Return) ->
   WaitTermExit (TERM-CHILD-EXIT) -> Done.
4. **Gate evidence for this step:** `cargo build` +
   `cargo test -p dracterm` (18 lib + 7 new key-map tests)
   + `cargo fmt --check` green on the VPS, selftest
   `TERM-SELFTEST-OK` re-run, `--term-test`
   `SESSION-TEST-OK` + the composited frame
   (`frame-m4-term-live.png`) pixel-verified + visually
   inspected, regression (dracwm, greeter, lock,
   settings-gui, dractheme, dracdesk, dracfm-gui lib +
   `--session-test`, `--greeter-test`, `--lock-test`,
   `--desk-test`, `--fm-test` all `SESSION-TEST-OK`) green.
   Debt: SGR colours ignored (the render is monochrome
   text); no scrollback keys yet (Shift+PageUp is still
   later work — it needs the modifier tracking this step
   did not add); the shell path in the meta/footer lines is
   the host debug path on the VPS, not the guest
   `/bin/dracsh`; Escape closes the window rather than
   reaching the shell; the guest check uses the host-built
   debug binary (M5/M7 test-image pattern), the from-source
   sysroot build of the new code is M6-gate work.

## 3i. M5 recipe — `dracstore-gui` software centre, step 1 offscreen (this run)

Step 1 only (offscreen, D1): the live xdg-shell client + install
via dracpkg are later work, like M1's step 2. The list is REAL —
it comes from a dracpkg repo index, never an invented catalogue —
and the installed state is REAL — it comes from dracpkg's
installed records, never a fixture list. Install / Remove /
Update are honestly-labelled stubs in this step: the toolbar
shows them, the footer says they are not implemented yet, and
there is no write path anywhere in this crate.

1. **Crate:** `crates/dracstore-gui`, added to workspace members;
   deps `dractheme`, `dracpkg`, `fontdue = "0.9"`, `image` (png
   only). No smithay yet (offscreen first, D1).
2. **Index loading — two paths, labelled honestly:**
   `load_verified(config: &ClientConfig)` uses
   `RepoClient::load_cached`, which re-verifies the Ed25519
   signature over the cached `index.json` bytes and fails closed
   on a bad signature, a wrong channel/arch, or an over-cap
   index (the dracpkg client rule — the store never bypasses
   it). `load_index_file(path)` parses a file with
   `dracpkg::repo::parse_index` only — no signature exists for
   a bare file — and the state records it as unverified. A
   missing, corrupt, or tampered index sets `index_error`
   (shown as an error line, never a crash) and leaves the list
   empty; a bad index never yields a partial list. The frame
   shows the source: `stable/x86_64 — signature verified` or
   `file <path> — parse only, not signature-verified`.
3. **Installed state:** `InstallRoot::resolve_with_root`
   + `dracpkg::install::list_installed` reads the real
   installed records. A corrupt record is a hard error (the
   dracpkg rule), surfaced as `installed_error`, never silently
   treated as "not installed". A missing installed dir means
   nothing is installed — an empty list, not an error.
4. **State:** `StoreState { theme, index, index_error,
   index_label, installed, installed_error, selected,
   search_query, show_installed_only }`. `status_of(pkg)`:
   NotInstalled / Installed(version) / UpdateAvailable
   (installed version, index version — `Version` is `Ord`).
   `filtered()`: case-insensitive substring on the name, plus
   the installed-only toggle. `StoreKey` (Up/Down/Char/
   Backspace/ToggleInstalled/Escape) + `apply_key` keep the
   state machine unit-testable without Wayland; selection
   clamps; typing edits the query (Escape clears it first,
   then closes — the desk rule, not this step's live client).
5. **Render (1280x720):** ember 8 px bar, "Software Centre"
   title, repo line (channel/arch + verified label), search
   field (field colour, query text or "Search packages..."
   placeholder), toolbar Install / Remove / Update (field
   colour, muted text — visibly not primary actions), column
   headers Name / Version / Size / Status, rows (letter tile
   in accent, name, version, human size, status text:
   "Installed 0.1.0" accent, "Update 0.1.0 → 0.2.0" accent,
   uninstalled muted "—"; selected row = selected fill +
   ember tick; max 12 rows, then "+ N more"), empty / error
   states as honest lines, status + footer at fixed y (the
   settings Users-page lesson). The footer carries the count,
   the installed count, and the stub note: "Install / Remove /
   Update are not implemented yet".
6. **Selftest:** `dracstore-gui --selftest` writes a fixture
   index (5 packages, real schema, parsed by the real
   `parse_index` — versions chosen to exercise all three
   statuses) + a fixture installed root (2 records written by
   dracpkg's own `render_db`: one at the index version, one
   older) and renders three frames — all (5 packages),
   search "desk" (1 match — every fixture name contains
   "drac", so "drac" would match all 5), installed-only (2 packages) —
   each pixel-validated + written to `build/phase12/` as
   `frame-m5-*.png`. `STORE-SELFTEST-OK` is the final line.
   `--index PATH [--installed-root PATH]` renders one real
   index instead (the step-1 proof against the repo's own
   `repo/stable/x86_64/index.json`).
7. **Gate evidence for this step:** `cargo build` + `cargo
   test -p dracstore-gui` (18 lib tests) + `cargo fmt --check`
   green on the VPS, selftest `STORE-SELFTEST-OK`, the three
   M5 frames pixel-verified + visually inspected, the real
   repo index loaded + rendered (1 package, hello-drac
   0.1.0), regression (dracwm, greeter, lock, settings-gui,
   dractheme, dracdesk, dracfm-gui, dracterm) green — only
   the workspace manifest is shared. The live xdg-shell
   client + install/remove via dracpkg (guest proof) are M5
   step 2, not this step. Debt: the index carries no
   description (the schema has name/version/arch/file/sha256/
   size only — descriptions would need a manifest read per
   package, later work); no icon theme yet (letter tiles,
   Phase 13 owns it); the store never fetches — `dracpkg
   update` owns the network, the store reads the cache.

## 3j. M5 step 2 recipe — live xdg-shell client + install via dracpkg, guest proof (this run)

Step 2 (live, D1): the store as a real xdg-shell toplevel client
under `dracwm`, plus the guest proof that the store reads real
installed state written by a real `dracpkg install`. Install /
Remove / Update stay honestly-labelled stubs in this step: the
toolbar shows them, the footer says they are not implemented yet,
and there is no write path anywhere in this crate — the install in
the guest proof is done BY `dracpkg`, and the store only READS the
record it wrote. (A GUI Install button that performs a privileged
install needs a dracdo/polkit path; that is later work, not this
step.)

1. **Live client** (`crates/dracstore-gui/src/live.rs`, the
   dracfm-gui live pattern): one `xdg_toplevel` window (`app_id
   "dracstore-gui"`, title "Software Centre"), no fixed size — so
   the compositor tiles it and it takes keyboard focus on map like
   every other toplevel. Renders `render_sized` into a fresh wl_shm
   buffer per paint; a 0-size first configure paints the lib
   default 1280x720 so the window maps (the test-client rule), the
   sized layout configure repaints at 1280x712. Keyboard drives
   `StoreState::apply_key` via pure unit-tested `key_to_store_key`:
   Up/Down move the selection, printable characters type into the
   search field, BackSpace edits it, F2 toggles the installed-only
   filter, Escape clears the query first, then closes (the desk
   rule). F2 — not `i` — is the toggle: `i` is a search character,
   and a query like "firefox" must be typeable in full (the fm
   client's `h` / `s` toggles have no text field to collide with;
   this one does). Markers `STORE-READY` / `STORE-KEY-RECEIVED` /
   `STORE-ROW <name> <status> <n> query=<q>` after every handled
   key (the row proof — the test reads it, never trusts the frame
   alone for the selection) / `STORE-CLOSED` / `STORE-EXIT`.
   `--index PATH` loads a bare index file; without it the client
   reads the signature-verified cache via `ClientConfig::resolve`
   + `load_verified` (a missing cache is an honest error line).
   `--installed-root PATH` loads the installed records under that
   root (default `/`, the live system).
2. **Compositor test** (`dracwm --store-test`, new `TestMode::Store`):
   the fixture index + installed root are built with dracpkg's own
   `render_index` + `render_db` (byte-real repo data — the same 5
   packages / 2 records as the step-1 selftest fixture, so the
   compositor test needs the `dracpkg` dep on `dracwm`). Phases
   WaitStoreMap (1 window AND `layout_matches`) → TypeStoreQuery
   (the query "desk", one evdev key per tick — every fixture name
   contains "drac", so "drac" would match all 5) → WaitStoreEcho
   (4 echoes + a STORE-ROW naming `dracdesk`) → settle →
   RenderStoreFrame → SendStoreEscape (first Escape clears the
   query — the desk rule — so WaitStoreQueryClear waits for the
   cleared STORE-ROW, then a second Escape closes) →
   WaitStoreClosed (`STORE-CLOSED`). `validate_store_frame` checks both ember bars
   + title/repo bands + the search field (bare field colour sampled
   at x=430, past the "desk" query text) + first-row name +
   selected-row tick + first-row status + footer (geometry =
   offscreen render +8 px).
3. **Guest proof** (`build/phase12/package-guest-store.sh` +
   `test-p12m5-guest.py`, the M3 guest pattern): the p8-rootfs
   test initramfs gains the stripped `dracstore-gui` + libxkbcommon
   closure + DejaVu + the repo's OWN `index.json` and
   `hello-drac_0.1.0_x86_64.drac` under `/opt/dracstore-test/`
   (no signing work in the packager — both are the repo's own
   artefacts; the base staging already carries the repo pubkey at
   `/usr/share/dracpkg/`, so a local install verifies with no
   network). The driver boots, logs in as root, runs `dracpkg
   install <file> --root /tmp/store-root` (expects "installed
   hello-drac 0.1.0"), `dracpkg list` (hello-drac 0.1.0 x86_64),
   `dracpkg verify-installed` (clean), then `dracstore-gui --index
   <repo index> --installed-root /tmp/store-root` and expects
   `STORE-INDEX-OK 1 packages, 1 installed` — the store's own
   count line, from the real record the install just wrote. The
   rendered frame is extracted over serial as base64 (the M3
   pattern) for local pixel + visual inspection.
4. **Gate evidence for this step:** `cargo build` + `cargo test -p
   dracstore-gui` (25 tests: 20 lib + 5 key-map) + `cargo test -p
   dracwm` + `cargo fmt --check` green on the VPS, store-test
   `SESSION-TEST-OK`, the live store frame pixel-verified +
   visually inspected, the guest proof green (install + list +
   verify + store count + frame), regression (dracwm, greeter,
   lock, settings-gui, dractheme, dracdesk, dracfm-gui, dracterm)
   green — only the workspace manifest is shared. Debt: Install /
   Remove / Update are still stubs — no write path exists; the GUI
   Install path (privileged install via dracdo/polkit) is later
   work; the guest check used the host-built debug binary (M5/M7
   test-image pattern), the from-source sysroot build of the new
   code is M6-gate work; the index carries no description; the
   store never fetches — `dracpkg update` owns the network.

## 3g. M4 recipe — `dracterm` terminal, step 1 offscreen (this run)

Step 1 only (offscreen, D1): the live xdg-shell client is later
work, like M1's step 2. The terminal spawns the REAL `dracsh`
over a PTY — a terminal that does not run a real shell is a
stub, not a terminal (D6).

1. **Crate:** `crates/dracterm`, added to workspace members;
   deps `dractheme`, `fontdue = "0.9"`, `image` (png only),
   `libc = "0.2"` (openpty/fork/exec/poll). No smithay yet
   (offscreen first, D1). The font is DejaVu **Sans Mono**
   (`/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf`) — a
   terminal needs real monospace columns, and the proportional
   Sans the other apps use would drift the cursor off its cell.
2. **PTY** (`crates/dracterm/src/lib.rs`, `spawn_pty` + `Pty`):
   `libc::openpty` (80x22 via `TIOCSWINSZ`) + fork; the child
   does `setsid`, `TIOCSCTTY`, dup2s the slave onto 0/1/2 and
   `execvp`s the shell; the parent closes the slave and reads
   the master non-blocking (`poll` + `read`, EIO = child gone).
   `try_wait` (`waitpid` `WNOHANG`) and `kill` (SIGKILL +
   reap) bound the child's life. The child gets a scratch
   `HOME` (so `dracsh` writes its history file there, never
   into the real home) and `TERM=xterm`. A missing program is
   an honest error string, never a panic.
3. **Screen model** (`TermState`, 80x22 grid + scrollback):
   `feed_bytes` decodes UTF-8 across read chunks (a split
   multi-byte char is held in a pending buffer, never
   replaced with U+FFFD mid-char) and runs a small VT state
   machine — CR, LF, BS, TAB (to the next multiple of 8),
   printable chars with wrap at `cols`, CSI `K` (erase in
   line), `J` (erase in display), `H`/`f` (cursor position),
   `A`/`B`/`C`/`D` (cursor moves), `G`/`d`, `m` (SGR, ignored
   — no colour support yet, debt), unknown CSI ignored. The
   dracsh line editor's redraw pattern (`\r` + `\x1b[K` +
   prompt + line) is the case the parser must get right: it
   rewrites the current row in place, never appends a new
   one. Scrolled-off rows move to `scrollback`, capped at
   1000 lines (oldest evicted). `all_lines` is scrollback +
   screen rows, trailing spaces trimmed; `contains` searches
   it (the selftest's marker proof).
4. **Render (1280x720):** ember 8 px bar, "Terminal" title,
   a meta line (`<shell> · 80x22 · N lines`), the screen's
   last `MAX_LINES` rows in 20 px mono (line height 26 — the
   screen is 22 rows, so the whole screen always fits), a
   filled cursor block at the cursor cell
   (accent; positioned by the mono advance so it sits on its
   character), and a fixed footer (the shell path + the
   scrollback count). Long lines wrap at `cols` in the
   parser, so the render never truncates mid-line.
5. **Selftest:** `dracterm --selftest [--shell PATH]
   [--font PATH] [--out-dir PATH]` spawns the real `dracsh`
   (default `target/debug/dracsh` when it exists, else
   `dracsh` on PATH), waits for the `dracos$ ` prompt, sends
   `echo HELLO-DRACTERM`, waits for `HELLO-DRACTERM` in the
   scrollback (the echo round-trip proof — typed input echoed
   by the real shell, output printed by the real shell),   sends `exit`, waits for the child to exit, renders the
   live frame (`frame-m4-term.png`, pixel-validated: bar,
   title, meta, marker row, cursor block, footer), then
   renders a seeded frame (`frame-m4-term-seeded.png`: a
   100-char line proving wrap, a tab, a CSI redraw, 30 lines
   proving scroll) and prints `TERM-SELFTEST-OK`.
6. **Gate evidence for this step:** `cargo build` + `cargo
   test -p dracterm` (18 lib tests, incl. a PTY round-trip
   against `/bin/cat` so the lib tests never depend on
   `dracsh` being built) + `cargo fmt --check` green on the
   VPS, selftest `TERM-SELFTEST-OK`, the two M4 frames
   pixel-verified + visually inspected, regression (dracwm,
   greeter, lock, settings-gui, dractheme, dracdesk,
   dracfm-gui) green — only the workspace manifest is shared.
   The live xdg-shell client + the `dracwm --term-test` are
   M4 step 2, not this step. Debt: SGR colours ignored (the
   render is monochrome text); no scrollback keys yet
   (Shift+PageUp needs modifier tracking, which step 2 does
   not add — later work); the shell path in the
   footer is the host debug path on the VPS, not the guest
   `/bin/dracsh`.

## 3k. M6 recipe — gate (this run)

The Phase 12 gate, following the Phase 11 M7 pattern
(`docs/PHASE11-REPORT.md` §7). Eight items; the phase is DONE only
when all eight are green, then `PHASE12-REPORT.md` + commit.

1. **`cargo fmt --check`** — EXIT=0 on the VPS; format on the VPS
   and pull the formatted files back md5-verified if it is not.
2. **Workspace host suite** — `cargo test --workspace --no-fail-fast
   -j2` in screen `dracos-p12m6-suite`, log
   `build/phase12/p12m6-suite.log`, exit marker
   `P12M6-SUITE-SCREEN-EXIT`. Count `test result: ok` lines and
   total passed; 0 failed. (M7 was 965; Phase 12 adds the four new
   crates' tests.)
3. **Sysroot build (x86_64)** — `build/phase3/build-sysroot.sh
   build` in screen. Two script changes first (committed with the
   gate): the build/verify binary lists gain `dracdesk dracfm-gui
   dracterm dracstore-gui`, and `step_verify` gains the Phase 12 GUI
   selftest smokes under the sysroot loader (`--selftest` with
   `--out-dir` in a temp dir so the milestone frames are untouched;
   dracterm gets `--shell` = the sysroot dracsh, so the PTY
   round-trip is sysroot-end-to-end). Before the build, re-run
   `build/phase11/install-gui-libs-sysroot.sh` with the binary list
   extended to all eight GUI binaries (idempotent — it only copies
   what the new crates add; the new crates are pure Rust + libc
   except dracstore-gui, which needs libxkbcommon from the closure).
   Cross-arch GUI sysroot build: attempted in design only in M7 and
   recorded honestly as future work — the same rule applies here:
   attempt it only if the x86_64 build is green and time allows,
   and record the result honestly, never claim it.
4. **Sysroot verify** — `build/phase3/build-sysroot.sh verify` in
   screen. Linkage + GLIBC max ≤ 2.44 for all 27 binaries incl. the
   four new ones; host-loader refusal + sysroot-loader smokes incl.
   the four new GUI selftests (markers `DESK-SELFTEST-OK`,
   `FM-SELFTEST-OK`, `TERM-SELFTEST-OK`, `STORE-SELFTEST-OK`).
5. **Break-it** — new `build/phase12/test-p12m6-breakit.py`,
   modelled on `build/phase11/test-p11m7-breakit.py`:
   (a) kill the shell mid-render — SIGKILL `dracdesk` while the
   compositor is compositing, then restart and re-run
   `--desk-test` to SESSION-TEST-OK (the shell must not wedge
   the compositor);
   (b) corrupt `.desktop` file — a directory with 1 valid + N
   corrupt `.desktop` files (missing Name, missing Exec, empty
   file, garbage) → the launcher lists 1 app, N skipped, exit 0;
   (c) bad repo index — `dracstore-gui --index` on a truncated
   index, a wrong-schema index, and a bad-sha256 index → honest
   error, exit non-zero, never a crash and never a fake package
   list; the signature-verified cache path with a bad signature
   fails closed;
   (d) terminal flood — 10,000 lines into `dracterm`'s PTY at
   once → scrollback caps at 1000, no unbounded memory growth,
   the window still renders and closes cleanly.
   Each case is a lib test where the behaviour is unit-testable
   (the flood cap, the corrupt-desktop skip, the bad-index error)
   plus the driver-level proof where only a live run proves it
   (the kill-mid-render restart).

   Break-it run 1 was 14/17 and found two real issues, both fixed
   before the re-run:
   (a) a killed shell lingered as a zombie — `run_session` only
   `wait()`ed its children when the session ended, so a SIGKILLed
   `dracdesk` stayed `<defunct>` under `dracwm` for the rest of
   the session. Fix: `child.try_wait()` (+ the lock child) on
   every dispatch-loop iteration — `try_wait` reaps and caches
   the status, so the final `wait()` stays safe. This is the
   production loop too (`drm.rs` calls `run_session`), not a
   test-only path.
   (b) the selftest hard-coded the M1 fixture counts (5 apps + 2
   skipped), so the corrupt fixture's honest `apps=1 skipped=4`
   line failed its own assertion and rendered no frames. Fix:
   `dracdesk --selftest` gains `--expect-apps N` /
   `--expect-skipped N` (defaults 5/2); the launcher frame
   validates against the actual app count, and the "set" filter
   frame runs only when the fixture has exactly one "set" match,
   otherwise it is skipped with a note. The driver passes
   `--expect-apps 1 --expect-skipped 4` for the corrupt fixture.
   The other three run-1 failures were the same two causes
   (the corrupt case's exit-0 + frames checks follow from (b)).
6. **QEMU guest compositor + shell run + PNG** — headless
   compositor + shell inside the guest: package a guest image
   (p8 staging + the sysroot-built GUI binaries + the GUI .so
   closure + DejaVu, following `build/phase12/package-guest-fm.sh`
   / `package-guest-store.sh`), boot under KVM 512 MB with serial,
   run `dracwm --session-test` (headless Pixman) plus the shell
   under it, extract the composited frame, pixel-verify + visually
   inspect. The guest proves the sysroot-built GUI stack runs on
   the real dracOS userland, not just the host debug binaries.
   Guest run 1 was 17/23 (screen `dracos-p12m6-guest`,
   `P12M6-GUEST-EXIT=1`) and found two real issues, both fixed
   before the re-run:
   (a) `dracwm --session-test` / `--desk-test` failed RC=127:
   `libzstd.so.1: cannot open shared object file` — a transitive
   dep of libsystemd (with libgcrypt.so.20 and libgpg-error.so.0)
   that the packager's loader `--list` check had resolved from
   the HOST /etc/ld.so.cache, so the check passed while the guest
   had no such lib. Fix: `package-guest-m6.sh` step 5b now
   completes the closure from the loader's resolved paths —
   every lib resolving outside the staging is copied in (from
   the sysroot copy first when one exists — libzstd 1.5.7,
   libgcrypt, libgpg-error are all from-source in
   sysroot/usr/lib64 — else the host copy), and the re-run
   `--list` fails unless every lib resolves from the staging
   except the guest-provided set from the sysroot lib64. The
   host-cache false pass is the lesson: a loader `--list` check
   is only honest when no resolved path lies outside the tree
   being packaged.
   (b) `dracterm --selftest` failed RC=1 in the guest:
   `SELFTEST-FAIL: no dracos$ prompt within 10 s` — dracsh
   prints `dracos# ` for root and `dracos$ ` otherwise, and the
   guest selftest runs as root. Fix: `dracterm --selftest` gains
   `wait_for_any` and accepts `dracos$` or `dracos#` as the
   prompt needle (host re-test green: lib 20/20 + bin 7/7,
   `TERM-SELFTEST-OK`, `P12M6-SELFTEST3-EXIT=0`). The other
   three selftests passed in the guest on run 1 (desk / fm /
   store), as did boot, login, binaries-present, and clean
   poweroff — the sysroot-built GUI stack itself loads and runs
   on the guest libc; only the compositor entry point (a) and
   the root prompt (b) were missing.
   (c) Guest run 2 was 19/24: the dracterm selftest now passes in
   the guest (the root-prompt fix works) and all four selftests
   are green, but `--session-test` / `--desk-test` failed RC=1
   with `SESSION-TEST-FAIL: ListeningSocketSource:
   RuntimeDirNotSet` — Smithay needs `XDG_RUNTIME_DIR` for the
   Wayland socket, and the guest login shell sets none (on the
   VPS host it comes from the systemd user session,
   /run/user/1001). Fix (harness, not product): the driver
   creates /tmp/xdg-runtime (0700) and exports
   `XDG_RUNTIME_DIR` before running the compositor. The M7 DRM
   guest never hit this because dracinit sets the runtime dir
   for the graphical session; the headless guest driver must do
   it itself. Run 3: 27/27 (`P12M6-GUEST3-EXIT=0`) — session-test
   SESSION-TEST-OK, desk-test SESSION-TEST-OK + marker file,
   all four selftests green in the guest, both frames extracted
   (session 19,599 B, desk 29,459 B), clean poweroff, QEMU exit
   0. Gate item 6 GREEN.
7. **Security review** — read-only scans, the M7 pattern: sysroot
   tree (0 setuid/setgid files, 0 world-writable files), Phase 12
   crates (no secrets), guest image extracted read-only (0
   setuid/setgid / world-writable files; ownership defect recorded
   honestly if present; any SSH credentials found are identified by
   fingerprint, never exposed, and removed from staging).
8. **Report + commit** — `docs/PHASE12-REPORT.md` (gate table with
   real counts, artefact table with sizes + md5s, debt carried
   forward) + local commit, no remote, no push. The owner is told
   only because a phase completed (the watchdog reporting rule) —
   terse, with real numbers.
