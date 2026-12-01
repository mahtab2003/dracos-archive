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
