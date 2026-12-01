# Phase 13 — GUI Apps Complete: Design

Date: 2026-12-02 · Plan §10 Phase 13: "GUI apps complete: the §9
first-party set, each parity-sheeted". Phase 12 DONE (gate 8/8,
commit 2eb590d). All build/test on the VPN VPS 129.151.46.67 only.

## 0. What already exists (do not rebuild)

- GUI platform (Phase 11): `dracwm` Smithay compositor, `dracgreeter`
  + `draclock`, `dractheme`, `dracsettings-gui` skeleton (sidebar + 8
  pages; Display/Network/Users real, Sound/Bluetooth/Printers/
  Updates/About honestly-labelled stubs).
- Desktop shell + four §9 apps (Phase 12): `dracdesk` (panel +
  launcher + notifications + quick settings), `dracfm-gui` (real
  listing/navigation; Copy/Move/Delete/New Folder stubs),
  `dracterm` (real `dracsh` over PTY; SGR monochrome, no scrollback
  key, no Ctrl+C/Ctrl+D yet), `dracstore-gui` (real dracpkg index +
  installed records; Install/Remove/Update stubs).
- TUI models to reuse, NOT to port blindly: `dracedit` lib (buffer
  model: atomic save, conflict refusal, read-only, binary refusal,
  undo cap 200), `dracmon-tui` (process model), `dracdisk` (mkfs/
  mount/fsck/resize, LUKS2, snapshots, quotas, zram), `dracnet`
  (profiles, firewall, VPN), `drackey` (keychain), `dracpkg`
  (index/install/verify), `dracdo` (privileged actions, no setuid).
- No icon theme (Phase 12 D4 debt — this phase owns it). No
  notification daemon protocol (Phase 12 D8 debt — in-memory only).
  Clock is UTC only (Phase 12 D5 debt — no tzdata in the guest).

## 1. Decisions (locked for this phase)

| # | Decision | Why |
|---|----------|-----|
| D1 | Offscreen render first for every new GUI app (the Phase 11/12 pattern): fontdue + DejaVu Sans from a path, owned CPU buffer, PNG frames, `--selftest`. Live xdg-shell client is each milestone's step 2, not step 1. | The screenshot gate (§8) needs a verifiable image before any live Wayland work; the pattern is proven five times over. |
| D2 | Icon theme is **procedural vector glyphs in code** (`dracicons` crate): each icon is a named list of shapes (rect / circle / ring / thick line / polygon) in a 64×64 viewBox, rasterised with 3×3 supersampling into an ARGB buffer. No image files, no copied assets. | Plan §8 demands original artwork only and "every icon from the one icon theme". A drawn glyph is honest; a shipped PNG copied from elsewhere would violate §8, and an icon file we did not draw is placeholder art. Shapes in code are reviewable, testable, and scale to any size. |
| D3 | Icons draw in two shades only: foreground (theme accent, ember) and background (the tile colour, used for cutouts). A tile is the theme `field` colour, square, glyph inset so the 4 px corners stay tile-coloured. | Keeps the Phase 12 letter-tile geometry (64 px, field square, ember glyph) so every existing pixel test still passes and the desktop stays visually continuous. Rounded tile corners (plan §8, 10–12 px) are a later polish item, recorded as debt. |
| D4 | `.desktop` `Icon=` wins when it names a known icon; otherwise the app name maps by keyword table (`icon_for_app`); otherwise the letter tile is kept as the honest fallback. Unknown `Icon=` values are reported as skipped, never silently dropped (the dractheme rule). | Real apps ship real `Icon=` values eventually; until then the launcher must not invent an icon for an app it cannot identify. The letter tile remains the visible "no icon yet" state. |
| D5 | Each GUI app reuses its TUI/core model crate where one exists (editor ← `dracedit`, task manager ← `dracmon-tui` model, disk tool ← `dracdisk`, log viewer ← `draclog`, keychain ← `drackey`, network ← `dracnet`, update ← `dracpkg`). A GUI app with no model behind it is a stub, not an app. | The completeness rule: a new window around fake data is a minimal slice. The model crates already carry the tested behaviour; the GUI is a new view on it. |
| D6 | Privileged writes (install/remove, disk format, user changes) go through the existing privileged path only (`dracpkg` / `dracdo` / `dracdisk` as root via the daemon), never by making a GUI binary setuid or by shelling out to a password prompt. Where the privileged path does not exist yet, the button is an honestly-labelled stub. | Phase 7 settled this: no setuid anywhere. A GUI that writes as root by accident is a security defect, not a feature. |
| D7 | Media Player plays real audio only where a decoder exists in-tree; video is honestly-labelled as not yet implemented until a decoder lands. PDF Viewer renders real PDF pages only when a renderer exists; until then it is a text-extraction viewer, labelled as such — never a fake rendered page. | Same rule as D5: no invented content. A player that cannot decode is a file list, and must say so. |
| D8 | Parity sheets are written per app in Phase 16, but each Phase 13 app records its Ubuntu counterpart + the features it deliberately omits in its design-doc section, so Phase 16 is a check, not a discovery. | The plan counts ~45 first-party programs with parity sheets; recording the comparison at build time is cheaper than reconstructing it at audit time. |

## 2. Milestones

| M | Deliverable | Gate evidence |
|---|-------------|---------------|
| M1 | Icon theme: `dracicons` crate (named registry, procedural glyphs, 3×3 supersampled rasteriser) + `dracdesk` launcher migrates from letter tiles to real icons (letter fallback kept) | lib tests, launcher PNGs (icons visible, pixel-verified + visually inspected), selftest log |
| M2 | Everyday apps I: Calculator (real arithmetic, keyboard + click model) + Text Editor GUI (real `dracedit` buffer: open/save atomic, conflict refusal, read-only banner) | lib tests, app PNGs, selftest logs |
| M3 | Everyday apps II: Image Viewer (real decode via `image` crate: PNG/JPEG; zoom/fit, next/prev) + Archive Manager (real list/extract via the repo's tar handling; create is later work) | lib tests, app PNGs, guest file proof |
| M4 | System apps I: Task Manager (real process list from the `dracmon-tui` model; kill via `dracdo`) + Log Viewer (real `draclog` journal read) + Disk Tool (real `dracdisk` model: list, mount info; format is a labelled stub until the privileged path is proven) | lib tests, app PNGs, guest proof |
| M5 | System apps II: Update Manager (real `dracpkg` update check; apply via the privileged path) + Backup (real snapshot list/restore via `dracdisk` snapshots) + Keychain GUI (real `drackey` records) + Network Manager front-end (real `dracnet` profiles) + `dracsettings-gui` pages completed (Sound/Bluetooth/Printers/Updates/About become real or stay labelled with the reason) + notification daemon protocol + persistence (closes Phase 12 D8) + local time via tzdata (closes Phase 12 D5) | lib tests, app PNGs, guest proof |
| M6 | Everyday apps III: Calendar + Contacts + Clipboard viewer + Character/Font viewers + Screenshot/Recorder (frame grab via the compositor's screenshot path) + Media Player (real audio decode where a decoder exists; video labelled) + PDF Viewer (see D7) | lib tests, app PNGs, guest proof |
| M7 | Gate: fmt, workspace host suite, sysroot build (x86_64; cross-arch attempted, result recorded honestly), headless compositor + shell + new apps run inside QEMU guest + PNG, break-it (kill app mid-render, corrupt icon name, corrupt .desktop, bad archive, huge image), security review, PHASE13-REPORT.md + commit | gate log, report, commit |

## 3. M1 recipe (this run)

1. **Crate:** `crates/dracicons`, added to workspace members; NO new
   deps (pure std). Lib only, no binary.
2. **Geometry:** `pub enum Op { Rect { x, y, w, h }, Circle { cx, cy,
   r }, Ring { cx, cy, r, w }, Line { x0, y0, x1, y1, w }, Poly {
   pts: &[(f32, f32)] } }` — all coordinates in a 64×64 viewBox.
   `pub struct IconDef { pub name: &'static str, pub fg: &'static
   [Op], pub bg: &'static [Op] }` — `fg` ops draw in the foreground
   colour, `bg` ops cut out in the background colour (drawn after
   `fg`). `pub static ICONS: &[IconDef]`.
3. **Rasteriser:** `pub fn draw_icon(name: &str, size: u32, fg: u32,
   bg: u32) -> Option<Vec<u32>>` — ARGB buffer `size`×`size`,
   filled `bg`, shapes scaled by `size / 64`, 3×3 supersampling
   per pixel (coverage 0–9 → alpha blend). `None` for an unknown
   name. `pub fn icon_names() -> Vec<&'static str>` (sorted).
   Point-in-polygon by even-odd ray casting; line coverage by
   point-to-segment distance ≤ w/2 (round caps included).
4. **Icon set (M1, 40 names):** settings, files, terminal, store,
   editor, calculator, calendar, contacts, image, media, document,
   archive, task-manager, disk, log, backup, keychain, network,
   power, display, sound, bluetooth, printer, user, about, update,
   screenshot, clipboard, font, search, trash, lock, wifi, battery,
   clock, home, star, check, plus, save, warning, app, file, music,
   video, mail, refresh, edit. Every glyph stays inside the
   [8,56] box so the 4 px tile corners stay tile-coloured (the
   existing dracdesk pixel tests depend on it).
5. **`dracdesk` migration:** dep on `dracicons`; `pub fn
   icon_for_app(app: &AppEntry) -> Option<&'static str>` — `Icon=`
   wins when known, else the name keyword table (settings, files,
   terminal, software centre/store, text editor/editor, calculator,
   calendar, contacts, image, media, document/pdf, archive, task,
   disk, log, backup, keychain, network, update, screenshot,
   clipboard, font/character, music, video, mail, web→network,
   home, clock, lock), else `None` → letter tile. `draw_launcher`
   blits `draw_icon(name, TILE_ICON, accent, field)` at the tile
   position; the fill + letter path stays as the fallback.
6. **Build:** `cargo build -p dracicons -p dracdesk` on the VPS in a
   named screen session (`dracos-p13m1-build`); `-j2` max. Do not
   block a watchdog run on a long build; check next run.
7. **Tests:** `dracicons` lib ≥ 10 — every icon renders non-empty
   at 64 px and at 16 px; glyph coverage in (0.5%, 60%) of the
   canvas; corners stay background at 64 px; deterministic bytes;
   names sorted + unique; unknown name → `None`; `icon_names`
   covers the §9 app set. `dracdesk` lib: `icon_for_app` maps all
   five fixture apps to known icons; unknown app → `None`;
   existing launcher pixel tests unchanged (tile corners still
   field-coloured).
8. **Selftest + frames:** `dracdesk --selftest` re-run on the VPS
   (explicit `cargo build` first — the AGENTS.md lesson: `cargo
   test` does not rebuild the bin); launcher PNGs pulled back
   md5-verified, pixel-checked (tile corners, glyph pixels present
   where an icon maps, letter tile where it does not — the
   "Marker" fixture app) + visually inspected.
9. **Regression:** `dracdesk` 39/39 + `dracwm --desk-test` live
   test green (the shared toplevel focus path after the render
   change); `dracicons` has no dependents besides `dracdesk` in
   M1, so no wider regression is owed.
10. **STATUS.md + commit:** prepend the M1 entry (real numbers,
    commit hash); local commit, no remote, no push. Sync the tree
    to the VPS at the end of the run's work.

## 4. Debt carried into Phase 13

- glibc 2.44 has 5 CVEs (upgrade to 2.45 is maintenance debt);
  zstd CVE-2026-124851 (upgrade to 1.6.0 is top maintenance item).
- Phase 9 debt: timezone/locale/keyboard not collected by the
  installer; Alongside/Manual still TUI-less; installed root stays
  read-only; LUKS fs-UUID cache stale. Test images ship known
  default passwords — must be locked/forced-change before any
  release. Hand-rolled crypto needs vetted-crate review before
  release. Bash upstream patches not applied, no fork-bomb guard,
  getty-tty1 coldplug race deferred.
- Phase 10 debt: armv7 image ships without the C userland; i386
  `_llseek` latent gap; x86_64 live ISO carries the rootfs
  ownership defect (normalize fix needed in the live-media
  pipeline); real-Pi hardware boot test is an owner checklist item
  (plan §12.5).
- Phase 11 M7 gate debt: cross-arch GUI sysroot build; M7 guest
  image predates the SSH-credential cleanup; lock repaint per
  keystroke; pointer events to lock surface; `--exit-after 0`
  code-reviewed only; idle feed synthetic-only; full dracinit-driven
  graphical login not yet proven.
- Phase 12 debt: Install/Remove/Update stubs (M5); fm
  Copy/Move/Delete/New Folder stubs (M3); no scrollback key, no
  Ctrl+C/Ctrl+D, SGR monochrome (M4); 16 px double ember bar under
  the compositor (M3/M5 cosmetic); `load_verified` has no test
  against a real signed cache; no icon theme (closed by M1);
  clock UTC only (M5 closes it); app grid sorts by file name;
  no real `/usr/share/dracos/applications` installed anywhere yet;
  launcher is a fullscreen layer surface; panel clock never
  repaints live; reopening the launcher needs a compositor
  keybinding or `dracinit ctl` trigger that does not exist yet;
  pointer input to the shell is unimplemented; `DESK_PANEL_HEIGHT`
  (48) duplicated between dracdesk and dracwm; notification centre
  has no producer yet (M5 closes it); QS toggling NOT implemented;
  Bluetooth is a stub by design; side panel geometry fixed
  (880,56,384x400), overflows at 1024x768 guest width; QS clock in
  the fixture frame reads 12:00 while the notifications frame reads
  the live clock (cosmetic); opening a side panel hides the
  launcher.
- NEW debt (M1): tile corners are square, not the plan §8 10–12 px
  rounded corners — rounded tile rendering is a later polish item.
  Icons are two-shade glyphs by design (D3); multi-colour icons
  would need a third shade in `IconDef` and are not planned.
