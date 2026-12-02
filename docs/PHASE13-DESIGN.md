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

## 4. M2 recipe (this run — step 1, skeletons)

Everyday apps I: Calculator + Text Editor GUI. Offscreen render
first (D1); the live xdg-shell clients are M2 step 2, not this
run. Ubuntu counterparts (D8): Calculator ↔ GNOME Calculator,
Text Editor ↔ GNOME Text Editor (gedit lineage). Deliberate
omissions recorded now: basic mode only — no scientific functions,
no history, no unit conversion (Calculator); single file, no tabs,
no syntax highlighting, no find UI yet (the `dracedit` find model
exists; the UI is later work) (Editor).

### M2a. `draccalc-gui`

1. **Crate:** `crates/draccalc-gui`, workspace member; deps
   `dractheme`, `fontdue`, `image` only (the engine is pure std).
2. **Engine (pure, unit-testable, no render):** `pub fn eval(expr:
   &str) -> Result<f64, CalcError>` — recursive descent:
   expr := term (('+'|'-') term)*, term := factor
   (('*'|'/'|'%') factor)*, factor := ('-'|'+') factor |
   primary ('^' factor)?, primary := number | '(' expr ')'.
   `CalcError`: Empty, UnexpectedChar(char), UnexpectedEnd,
   MismatchedParens, DivisionByZero, NotFinite. Numbers are
   decimal f64; `%` is remainder; `^` is power, right-associative.
   `pub fn format_result(v: f64) -> String` — up to 10 decimals,
   trailing zeros trimmed, integers shown without a point.
3. **State:** `CalcState { expr: String, result: Option<String>,
   error: Option<String>, just_evaluated: bool }` + `CalcKey`
   (Digit(char), Dot, Op(char), LParen, RParen, Equals, Clear,
   ClearEntry, Backspace, Negate). Typing a digit/dot after `=`
   starts a fresh expression; typing an operator continues from
   the result. `=` on an empty or error expression is a no-op
   with a status message, never a panic. Division by zero is an
   honest `Error: division by zero` line, never a crash.
4. **Click model:** 4×5 button grid `[C ( ) /] [7 8 9 *] [4 5 6 -]
   [1 2 3 +] [0 . % =]`; `pub fn button_at(x: u32, y: u32) ->
   Option<CalcKey>` hit-tests the grid geometry (the live client
   maps pointer clicks through it; the geometry is unit-tested
   here). `=` is the accent-filled button; operators are
   field-colour with accent text.
5. **Render:** ember bar, "Calculator" title, display field
   (expression, right-aligned, truncated from the start), result
   line, error line when set, button grid, footer with the key
   hints. Frame 1280×720.
6. **Tests (lib ≥ 14):** eval of each operator, precedence,
   parentheses, unary minus, power associativity, division by
   zero, empty, mismatched parens, bad char, result formatting
   (1/3, 2.0, 0.1+0.2); state machine (digit-after-=, operator
   continues, Clear/ClearEntry/Backspace/Negate, error clears on
   next digit); `button_at` maps every grid cell + outside →
   None; frame pixels (bar, display text, `=` button accent).
7. **Selftest (`--selftest`):** three frames — `2+3*4` (= 14),
   `(10-4)/3` (= 2), `1/0` (error line) — PNGs + pixel
   validation, `CALC-SELFTEST-OK`.

### M2b. `dracedit-gui`

1. **Crate:** `crates/dracedit-gui`, workspace member; deps
   `dractheme`, `dracedit`, `fontdue`, `image`.
2. **State:** `EditorGui { editor: dracedit::Editor, status:
   String, load_error: Option<String> }` — the buffer IS the
   `dracedit` model (D5): atomic save, changed-on-disk refusal,
   read-only banner, binary refusal at open (a binary file
   yields `load_error`, never a rendered buffer). `pub fn
   open(path) -> EditorGui`; `pub fn save(&mut self) ->
   Result<(), String>` mapping the model's io errors to
   human lines ("saved", "save refused: file changed on disk",
   "save refused: read-only"). `EditKey`: Char(char),
   Backspace, Delete, Left, Right, Up, Down, Home, End,
   PageUp, PageDown, Enter, Save, Undo. `apply_key` drives the
   model (`ensure_visible` with the frame's visible-line count
   after every move); the cursor is never left outside the
   buffer. A status message records the last action
   (saved/refused/undo).
3. **Render:** ember bar, "Text Editor" title, path line
   (truncated from the start) + `●` dirty marker + `READ-ONLY`
   banner when `editor.read_only`, up to 22 text lines at 20 px
   (line numbers in the gutter, muted), cursor as an accent
   block on the cursor cell, status line, fixed footer with key
   hints (`Ctrl+S save · Ctrl+Z undo · Esc close`). Frame
   1280×720. Long lines truncate at the frame edge (no
   horizontal scroll in step 1 — recorded as debt).
4. **Tests (lib ≥ 12):** open a text file (content + cursor at
   0,0), open a missing file (empty buffer, path kept), open a
   binary file (load_error set), type + save round-trips through
   the real file (atomic: mode preserved), save refuses after
   an external edit (changed-on-disk), save refuses a read-only
   file, undo restores, cursor clamp at buffer ends, page keys
   move `top`, frame pixels (bar, title, text line, cursor
   block, read-only banner).
5. **Selftest (`--selftest`, `--file PATH`):** fixture file
   (3 lines + a long line); frames — initial, after typing +
   cursor move, read-only file (banner) — PNGs + pixel
   validation, `EDIT-SELFTEST-OK`.
6. **Regression:** the two new crates only; `dracdesk` /
   `dracwm` untouched, so no live regression is owed this run.
   Full workspace suite re-runs at the M7 gate.

### M2 step 2 (this run — live xdg-shell clients)

The Phase 12 M3/M4/M5 step-2 pattern, twice over: one real
xdg-shell toplevel per app (`app_id` = the binary name, no fixed
size so the compositor tiles it, fresh wl_shm buffer per paint,
0-size first configure paints the lib default 1280x720 so the
window maps), keyboard via xkbcommon, markers for the compositor
test, `dracwm --calc-test` / `--edit-test` test modes. Pointer
clicks are NOT wired in this step (`button_at` stays unit-tested;
wl_pointer mapping is later work — the Phase 12 clients do not
do pointer either).

1. **`draccalc-gui --live` (`src/live.rs`, new):** `key_to_calc_key(sym, utf8) -> Option<CalcKey>` — digits / `.` / `+ - * / % ( )` from the utf8 text; `=` / Return / KP_Enter → Equals; keypad syms mapped explicitly (KP_Add / KP_Subtract / KP_Multiply / KP_Divide / KP_Decimal) so the test can type through the keypad without Shift; BackSpace → Backspace; `c` → Clear; Escape closes directly (no query to clear, unlike the store). Markers: `CALC-READY`, `CALC-KEY-RECEIVED key=<evdev> sym=<hex>`, `CALC-STATE expr=<expr> result=<r> error=<e>` after every handled key (the state proof — the test reads it, never trusts the frame alone), `CALC-CLOSED`, `CALC-EXIT`. Unit tests for the key map (arrows ignored, Escape is not a key, keypad syms, `c` clears).
2. **`dracedit-gui --live --file PATH` (`src/live.rs`, new):** `key_to_edit_key(sym, utf8, ctrl: bool) -> Option<EditKey>` — printable chars → Char; Return → Enter; BackSpace/Delete; arrows/Home/End/PageUp/PageDown; Ctrl+S → Save, Ctrl+Z → Undo (the client tracks Control_L/R press/release itself — no xkb mod query); Escape closes. Markers: `EDIT-READY`, `EDIT-KEY-RECEIVED`, `EDIT-STATE line=<l> col=<c> dirty=<bool> text="<cursor line>"` after every handled key (the buffer proof), `EDIT-CLOSED`, `EDIT-EXIT`. Unit tests for the key map incl. the ctrl variants.
3. **`dracwm` test modes:** `TestMode::Calc` / `TestMode::Edit`; `--calc-test` / `--edit-test` in `main.rs`. Calc phases: WaitCalcMap → TypeCalcKeys (main-row evdev: KEY_9 10, KEY_MINUS 12, KEY_4 5, KEY_SLASH 53, KEY_2 3, KEY_EQUAL 13 — types `9-4/2=`; the main row is deliberate — the keypad digits arrive as navigation syms while NumLock is off, proven by the first calc live test: KP_2 → KP_Down; and evdev 43 is KEY_BACKSLASH, not slash, proven by the third run) → WaitCalcEcho (all keys echoed AND the last CALC-STATE has result 7) → WaitCalcSettle (3 s, the paint-lag rule) → RenderCalcFrame (validate: both ember bars, title, display text, `= 7` result line, `=` button accent fill — geometry = offscreen render +8 px) → SendCalcEscape → WaitCalcClosed. Edit phases: WaitEditMap → TypeEditKeys (`h`, `i` — lowercase, bare keys carry no Shift — then the Ctrl+S chord via a new `send_key_down_evdev` / `send_key_up_evdev` hold pair on the harness — press LEFTCTRL 29, press+release `s` 31, release LEFTCTRL) → WaitEditEcho (all keys echoed AND the last EDIT-STATE has text `hialpha` and dirty=false after the save) → WaitEditSettle → RenderEditFrame (validate: both ember bars, title, path line, first text line, cursor accent block on line 1, status + footer) → SendEditEscape → WaitEditClosed. `run_edit_test` then reads the fixture file back and asserts its bytes are `hialpha\nbeta\ngamma\n` — the save proof (the fixture is `alpha\nbeta\ngamma\n` in a deterministic temp dir, same pattern as the fm test).
4. **Frames:** `frame-m2a-calc-live.png`, `frame-m2b-edit-live.png` — pixel-verified + visually inspected (local md5s = VPS files).
5. **Regression:** calc/edit lib + bin tests, selftests re-run (explicit `cargo build` first), `dracwm` lib, plus the four Phase 12 live tests (`--desk-test`, `--fm-test`, `--term-test`, `--store-test`) green after the session.rs change.
6. **STATUS.md + commit:** prepend the M2 step-2 entry (real numbers, commit hash); local commit, no remote, no push. Sync the tree to the VPS at the end of the run's work.

NEW debt (M2 step 1): the `dracedit` conflict check compares
mtimes, and this filesystem's mtime granularity is ~1 ms
(probed on the VPS: two writes 1,000,014 ns apart) — an
external edit landing in the same tick as the open/save is
not detected and a save would silently overwrite it. A
content-hash check would close the window; later work. The
GUI test sleeps 10 ms before the external rewrite (the
`dracedit` lib's own pattern) so the refusal is exercised
deterministically.

## 6. M3 recipe (this run — step 1, skeletons)

Everyday apps II: Image Viewer + Archive Manager. Offscreen
render first (D1); the live xdg-shell clients are M3 step 2,
not this run. Ubuntu counterparts (D8): Image Viewer ↔ GNOME
Image Viewer (Eye of GNOME / Loupe lineage), Archive Manager
↔ GNOME Archive Manager (File Roller). Deliberate omissions
recorded now: PNG + JPEG decode only (no WebP/GIF/TIFF yet —
the `image` crate features are added one format at a time, and
each needs its own decode proof); nearest-neighbour scaling
(no bilinear filter yet); archive create is later work (list +
extract only); plain `.tar` only — a `.drac` package is
tar+zstd and belongs to `dracpkg`, so opening one here yields
an honest "not a plain tar archive" error, never a silent
misread.

### M3a. `dracimage-gui`

1. **Crate:** `crates/dracimage-gui`, workspace member; deps
   `dractheme`, `fontdue`, `image` with features `["png",
   "jpeg"]` (the jpeg feature is new here — the M2 crates used
   png only).
2. **Decode (pure, unit-testable):** `pub fn decode(bytes:
   &[u8]) -> Result<DecodedImage, String>` — `image::
   load_from_memory` → RGBA8; `DecodedImage { width, height,
   pixels: Vec<u8> }` (RGBA8, row-major). A corrupt file is an
   honest error string, never a panic. `pub fn
   is_image_path(path: &Path) -> bool` — extension png/jpg/jpeg
   (case-insensitive); anything else is refused with "unsupported
   image format" before any decode is attempted.
3. **State:** `ImageViewer { path, image: Option<DecodedImage>,
   load_error: Option<String>, zoom: Zoom, pan: (i32, i32),
   siblings: Vec<PathBuf>, index: usize, status: String, theme:
   Theme }` — `Zoom` is Fit | Percent(u32) (50/100/200; `+`/`-`
   step through them, `f` returns to Fit, `1` is 100%).
   `pub fn open(path) -> ImageViewer` reads + decodes + collects
   the sibling images in the same directory (sorted, image
   extensions only) and sets `index` to the opened file.
   `next()` / `prev()` cycle the siblings (wrapping) and reload.
   Pan clamps so the image never leaves the view entirely.
4. **Keys:** `ImageKey` (ZoomIn, ZoomOut, ZoomFit, Zoom100,
   Next, Prev, PanLeft/Right/Up/Down). `apply_key` drives the
   state; zoom changes reset the pan to the centre.
5. **Render:** ember bar, "Image Viewer" title, path line
   (truncated from the start) + `WxH · zoom% · n/m` info line,
   image area (24, 96 .. 1256, 680) — fit scaling preserves
   aspect, centres the image, nearest-neighbour sampling;
   100%/200% scale from the centre with pan. A missing/corrupt
   image renders the error line in accent, never a blank frame.
   Footer with key hints. Frame 1280×720.
6. **Tests (lib ≥ 14):** PNG decode of a fixture generated
   in-test with the `image` PNG encoder (solid blocks +
   gradient, exact pixel read-back); JPEG decode of a fixture
   generated in-test with the `image` JPEG encoder (dimensions
   + approximate pixel read-back — JPEG is lossy, so assert
   within a tolerance, never exact bytes); corrupt bytes →
   honest error; non-image extension refused; fit scale math
   (wide/tall/square vs the view area); zoom steps + pan clamp;
   next/prev over a temp dir with 3 fixtures (wraps); frame
   pixels (bar, title, image pixels present — a solid-colour
   test image gives an exact pixel count; error line shows).
7. **Selftest (`--selftest`):** fixtures generated in the
   binary with the `image` encoders (a 320×240 PNG with four
   solid quadrants + a 160×120 JPEG gradient) into a temp dir;
   frames — fit PNG, 200% zoom PNG (centre-crop proof), JPEG
   opened — PNGs + pixel validation, `IMAGE-SELFTEST-OK`.
   `--live` honestly refuses (exit 2, "M3 step 2, not
   implemented yet").

### M3b. `dracarchive-gui`

1. **Crate:** `crates/dracarchive-gui`, workspace member; deps
   `dractheme`, `dracpkg` (its pure-Rust `tar` module — the
   repo's own tar handling, D5), `fontdue`, `image` (png only,
   for the frame dump).
2. **Open (pure, unit-testable):** `pub fn open(path) ->
   ArchiveViewer` — read bytes, `dracpkg::tar::read_tar` →
   entries. The `.drac` v1 safety rules in that reader (no
   absolute paths, no `..`, no device nodes, no setuid, no
   duplicates, entry/size caps, end-of-archive marker) are the
   archive reader's rules too — a hostile tar is rejected with
   its reason, never extracted. A `.drac` file fails here with
   an honest error (it is zstd-compressed tar, not plain tar).
3. **State:** `ArchiveViewer { path, entries: Vec<Entry>,
   load_error: Option<String>, selected: usize, top: usize,
   status: String, extracted_to: Option<PathBuf>, theme: Theme
   }` — `total_size()` sums file entries. `ArchiveKey` (Up,
   Down, PageUp, PageDown, Home, End, ExtractAll,
   ExtractSelected). Selection clamps; `top` keeps the selected
   row visible (22 rows per frame).
4. **Extract (real, safe):** `pub fn extract_all(&mut self,
   dest: &Path) -> Result<(), String>` and `extract_selected`
   — write entries under `dest`, each path re-validated with
   `dracpkg::tar::valid_payload_path` and joined-then-checked to
   stay inside `dest` (defence in depth: the reader already
   validated, the writer checks again); parent dirs created;
   files written with their stored mode (masked to 0o777, no
   setuid — the reader forbids it); symlinks created via
   `std::os::unix::fs::symlink` only after
   `symlink_target_ok`; directories created. On success
   `extracted_to` is set and the status line names the
   destination + entry count.
5. **Render:** ember bar, "Archive Manager" title, path line +
   `N entries · total size` info line, entry list (kind letter
   D/F/L, size right-aligned, path), selected row in field
   colour with accent tick, status line, footer with key hints
   + the honest label "Create archive: not yet implemented".
   Frame 1280×720.
6. **Tests (lib ≥ 12):** open a fixture tar built in-test
   with `dracpkg::tar::write_tar` (dir + files + symlink,
   counts/sizes/kinds); selection clamp + paging (`top`
   follows); extract_all round-trips bytes + modes + symlink
   target into a temp dir; extract_selected writes one file
   only; traversal archive rejected; bad-checksum archive
   rejected; non-tar file rejected; frame pixels (bar, title,
   entry rows, selected-row highlight, footer label).
7. **Selftest (`--selftest`):** fixture tar built in the
   binary with `write_tar` (a dir, two text files, one
   symlink); frames — list view, after `extract_all` (status
   proof + the extracted bytes read back and compared) — PNGs
   + pixel validation, `ARCHIVE-SELFTEST-OK`. `--live`
   honestly refuses (exit 2).
8. **Regression:** the two new crates only; `dracdesk` /
   `dracwm` untouched, so no live regression is owed this run.
   Full workspace suite re-runs at the M7 gate.

### M3 step 2 (this run — live xdg-shell clients)

The Phase 12 M3/M4/M5 + Phase 13 M2 step-2 pattern, twice
over: one real xdg-shell toplevel per app (`app_id` = the binary
name, no fixed size so the compositor tiles it, fresh wl_shm
buffer per paint, 0-size first configure paints the lib default
1280x720 so the window maps), keyboard via xkbcommon, markers
for the compositor test, `dracwm --image-test` /
`--archive-test` test modes. Pointer clicks are NOT wired in
this step (the Phase 12/13 clients do not do pointer either).

1. **`dracimage-gui --live --file PATH` (`src/live.rs`, new):**
   `key_to_image_key(sym, utf8) -> Option<ImageKey>` — `+`/`=`
   → ZoomIn (bare `=` is the unshifted `+` key, so the test
   types it without Shift), `-` → ZoomOut, `f`/`F` → ZoomFit,
   `1` → Zoom100, `[` → Prev, `]` → Next, arrows → Pan
   (Up/Down/Left/Right); Escape closes. Markers: `IMAGE-READY`,
   `IMAGE-KEY-RECEIVED key=<evdev> sym=<hex>`,
   `IMAGE-STATE path=<file name> zoom=<fit|N%> index=<n/m>
   status=<status>` after every handled key (the state proof —
   the test reads it, never trusts the frame alone),
   `IMAGE-CLOSED`, `IMAGE-EXIT`. Unit tests for the key map
   (arrows pan, brackets cycle, `=` zooms in, Escape is not a
   key, other keys ignored). Footer fix (step-1 wording was
   contradictory — "←/→ previous/next image · arrows pan"):
   the footer now reads "+/- zoom · f fit · 1 actual size ·
   [ ] previous/next · arrows pan · Esc close", matching the
   live mapping; the selftest frames regenerate with it.
2. **`dracarchive-gui --live --file PATH --extract-dir DIR`
   (`src/live.rs`, new):** `key_to_archive_key(sym, utf8) ->
   Option<ArchiveKey>` — arrows Up/Down, PageUp/PageDown,
   Home/End, `x`/`X` → ExtractAll, Return/KP_Enter →
   ExtractSelected, Escape closes. `--extract-dir` sets the
   viewer's extract destination (without it the Extract keys
   honestly report "no extract destination set", the step-1
   rule). Markers: `ARCHIVE-READY`, `ARCHIVE-KEY-RECEIVED`,
   `ARCHIVE-STATE selected=<n> entries=<n> status=<status>
   extracted=<dest|->` after every handled key,
   `ARCHIVE-CLOSED`, `ARCHIVE-EXIT`. Unit tests for the key
   map incl. the extract keys.
3. **`dracwm` test modes:** `TestMode::Image` / `TestMode::Archive`;
   `--image-test` / `--archive-test` in `main.rs`. Image
   phases: WaitImageMap → TypeImageKeys (evdev: KEY_EQUAL 13
   `=` → ZoomIn, KEY_RIGHTBRACKET 27 `]` → Next — the fixture
   dir holds `quadrants.png` + `gradient.jpg`, so Next moves
   from the PNG to the JPEG) → WaitImageEcho (all keys echoed
   AND some IMAGE-STATE had zoom=100% — the zoom proof, scanned
   over all states because Next reloads and resets the zoom to
   Fit — AND the last IMAGE-STATE has path `gradient.jpg`,
   index 1/2) → WaitImageSettle (3 s, the paint-lag rule) →
   RenderImageFrame (validate: both ember bars, title, path
   line, info line, image pixels in the view area, centre pixel
   mid-grey — the JPEG gradient at fit, centre ≈ (125,125,125)
   — footer) → SendImageEscape → WaitImageClosed. Archive
   phases: WaitArchiveMap → TypeArchiveKeys (evdev: KEY_DOWN
   108 → selection 1, KEY_X 45 `x` → ExtractAll) →
   WaitArchiveEcho (all keys echoed AND the last ARCHIVE-STATE
   status names "extracted 4 entries") → WaitArchiveSettle →
   RenderArchiveFrame (validate: both ember bars, title, path
   line, info line "4 entries", entry rows, selected row 1
   field-filled with the accent tick, status line, footer) →
   SendArchiveEscape → WaitArchiveClosed. `run_archive_test`
   then reads the extract dir back and asserts `docs/a.txt`
   is `hello archive`, `b.txt` is `world`, and `link` is a
   symlink to `b.txt` — the extract proof (the fixture tar is
   the step-1 selftest's: dir + 2 files + symlink, 4 entries,
   built with `dracpkg::tar::write_tar`).
4. **Frames:** `frame-m3a-image-live.png`,
   `frame-m3b-archive-live.png` — pixel-verified + visually
   inspected (local md5s = VPS files).
5. **Regression:** image/archive lib + bin tests, selftests
   re-run (explicit `cargo build` first), `dracwm` lib, plus
   the four Phase 12 live tests (`--desk-test`, `--fm-test`,
   `--term-test`, `--store-test`) and the two M2 live tests
   (`--calc-test`, `--edit-test`) green after the session.rs
   change.
6. **STATUS.md + commit:** prepend the M3 step-2 entry (real
   numbers, commit hash); local commit, no remote, no push.
   Sync the tree to the VPS at the end of the run's work.

## 7. M4 recipe (this run — step 1, skeletons)

System apps I: Task Manager + Log Viewer + Disk Tool. Offscreen
render first (D1); the live xdg-shell clients are M4 step 2,
not this run. Ubuntu counterparts (D8): Task Manager ↔ GNOME
System Monitor (Processes tab), Log Viewer ↔ GNOME Logs, Disk
Tool ↔ GNOME Disks. Deliberate omissions recorded now: the task
manager kills with the `dracmon-tui` model's direct `kill(2)`
only — it refuses PID 1 and itself, and can only signal
processes the caller may already signal; killing another user's
process via the `dracdo` daemon is M4 step-2 work, and the
footer says so. The log viewer reads the `draclog` ring file
only (no journald — dracOS has none); the disk tool lists
devices/partitions/mounts and reports mount info — format,
partition and fsck actions are honestly-labelled stubs until
the privileged path (D6) is proven for them.

### M4a. `dractask-gui`

1. **Crate:** `crates/dractask-gui`, workspace member; deps
   `dractheme`, `dracmon-tui` (the `/proc` snapshot model, D5),
   `fontdue`, `image` (png only, for the frame dump).
2. **State:** `TaskManager { procs: Vec<Process>, cpu: CpuTotals,
   mem: MemInfo, cpu_busy: f32, sort: SortKey, selected: usize,
   top: usize, status: String, refresh_error: Option<String>,
   proc_root: PathBuf, passwd_path: PathBuf, theme: Theme }` —
   `refresh(proc_root, passwd_path)` reads a `Snapshot`, fills
   per-process CPU% against the previous snapshot
   (`with_cpu_pct`), sorts, and stores the snapshot as `prev`;
   a read failure sets `refresh_error` and the status line,
   never a panic. `refresh_live()` reads `/proc` + `/etc/passwd`.
3. **Keys:** `TaskKey` (Up, Down, PageUp, PageDown, Home, End,
   SortCycle, KillTerm, KillKill, Refresh). SortCycle steps
   Cpu → Mem → Pid and re-sorts (CPU/Mem descending, PID
   ascending — the model's own order). KillTerm/KillKill call
   `dracmon_tui::kill_process` on the selected pid and report
   the result in the status line (refusals included — the
   model refuses PID 1, the monitor itself, and bad signals).
4. **Render:** ember bar, "Task Manager" title, info line
   (`N processes · CPU x% · Mem used / total`, right-aligned),
   column header row (`PID USER %CPU %MEM RSS COMMAND`) in
   muted, process rows (22 per frame, selected row in field
   colour with accent tick), status line, footer with key hints
   + the honest label "kill: own processes only · other users
   need dracdo". Frame 1280×720.
5. **Tests (lib ≥ 14):** refresh over a fixture `/proc` tree
   (2 processes, one with a tricky comm, one kernel-style —
   the `dracmon-tui` fixture shape) reads both + mem figures;
   CPU% from a two-snapshot delta with advanced ticks (the
   model's own test, through the GUI refresh path); sort cycle
   order (Cpu → Mem → Pid); selection clamp + paging (`top`
   follows); kill refusals (PID 1, self, bad signal) + a real
   kill of a spawned `sleep` (SIGTERM, reaped); refresh error
   on a missing proc root; frame pixels (bar, title, header,
   rows, selected-row highlight, footer label).
6. **Selftest (`--selftest`):** fixture `/proc` tree in a temp
   dir (3 processes: a busy one, a big-RSS one, a kernel
   thread); frames — list sorted by CPU, then sorted by memory
   with the selection moved — PNGs + pixel validation; the
   CPU% proof (advance one process's ticks between two
   refreshes, assert 30–70%); `TASK-SELFTEST-OK`. `--live`
   honestly refuses (exit 2, "M4 step 2, not implemented yet").

### M4b. `draclog-gui`

1. **Crate:** `crates/draclog-gui`, workspace member; deps
   `dractheme`, `draclog` (the ring-file records, D5), `fontdue`,
   `image` (png only).
2. **State:** `LogViewer { path, records: Vec<Record>, skipped:
   usize, load_error: Option<String>, min_level: Option<Level>,
   selected: usize, top: usize, status: String, follow: bool,
   theme: Theme }` — `open(path, theme)` reads with
   `draclog::read_records` (malformed lines counted in
   `skipped`, never fatal); `reload()` re-reads the same path
   (the follow path). `visible()` filters by `min_level`
   (`None` = all; a level shows records at or above it).
3. **Keys:** `LogKey` (Up, Down, PageUp, PageDown, Home, End,
   FilterAll, FilterInfo, FilterWarn, FilterError, FollowToggle).
   Digit keys set the filter (0 all, 1 info+, 2 warn+,
   3 errors only); `f` toggles follow. Filter/selection state
   is kept consistent: filtering clamps the selection into the
   visible list.
4. **Render:** ember bar, "Log Viewer" title, path line +
   info line (`N records · M skipped · filter: all|info+|…`,
   right-aligned), record rows (time `HH:MM:SS` + `[LEVEL]` +
   unit + message, truncated; Error level in accent, the rest
   in text/muted), selected row in field colour with accent
   tick, status line, footer with key hints. Frame 1280×720.
5. **Tests (lib ≥ 12):** open a fixture log (all four levels
   + one malformed line → `skipped == 1`); filter counts
   (all/info+/warn+/errors); selection clamp + paging;
   reload picks up an appended record; load error on a
   missing file; frame pixels (bar, title, rows, error row
   accent, filter line).
6. **Selftest (`--selftest`):** fixture log written with the
   `draclog::Logger` (32 records: 10 info + 10 debug + 10 warn +
   2 errors) +
   one hand-written malformed line; frames — all records,
   then errors-only with the selection moved — PNGs + pixel
   validation; `LOG-SELFTEST-OK`. `--live` honestly refuses
   (exit 2).

### M4c. `dracdisk-gui`

1. **Crate:** `crates/dracdisk-gui`, workspace member; deps
   `dractheme`, `dracdisk` (sysfs block devices + mounts,
   D5), `fontdue`, `image` (png only).
2. **State:** `DiskViewer { devices: Vec<BlockDevice>, mounts:
   Vec<Mount>, rows: Vec<DiskRow>, selected: usize, top: usize,
   status: String, load_error: Option<String>, theme: Theme }`
   — `DiskRow { label, size_bytes, mountpoint: Option<String>,
   fstype: Option<String>, is_partition: bool }`, built by
   `rebuild_rows`: one row per device (`sda`, size, model in
   the label when present) plus one indented row per partition
   (`└─ sda1`), each matched to its mountpoint by
   `/dev/<name>` in the mounts list. `load(sys_root,
   proc_root, theme)` reads both lists; a missing sysfs is a
   load error, a missing mounts file yields an empty mount
   list + a status note (read-only mounts info is best-effort).
   `load_live()` reads `/sys` + `/proc`.
3. **Keys:** `DiskKey` (Up, Down, PageUp, PageDown, Home, End,
   Format). Format is the labelled stub (D6): it sets the
   status to "Format /dev/X: not yet implemented — needs the
   privileged path (dracdo/dracdisk as root)" and writes
   nothing.
4. **Render:** ember bar, "Disk Tool" title, info line
   (`N devices · M partitions · K mounted`, right-aligned),
   column header row (`DEVICE SIZE MOUNTED AT TYPE`) in muted,
   device/partition rows (22 per frame, selected row in field
   colour with accent tick), status line, footer with key hints
   + "format: not yet implemented". Frame 1280×720.
5. **Tests (lib ≥ 12):** load over a fixture sysfs tree
   (vda 20 GiB + 2 partitions, sda with a model + 1 partition,
   a size-less entry skipped) + a fixture mounts file (one
   `\040`-escaped mountpoint, proving the unescape path);
   row building (device rows, indented partition rows,
   mountpoint + fstype matching); format stub status names
   the selected device and writes nothing; selection clamp +
   paging; load error on a missing sysfs; frame pixels (bar,
   title, header, rows, selected-row highlight, footer label).
6. **Selftest (`--selftest`):** fixture sysfs + mounts in a
   temp dir (same shape as the tests, plus a second disk);
   frames — device list, then selection on a partition with
   the Format key pressed (status proof) — PNGs + pixel
   validation; `DISK-SELFTEST-OK`. `--live` honestly refuses
   (exit 2).
7. **Regression:** the three new crates only; `dracdesk` /
   `dracwm` untouched, so no live regression is owed this run.
   Full workspace suite re-runs at the M7 gate.

### M4 step 2 (this run — live xdg-shell clients)

The Phase 12 M3/M4/M5 + Phase 13 M2/M3 step-2 pattern, three
times over: one real xdg-shell toplevel per app (`app_id` = the
binary name, no fixed size so the compositor tiles it, fresh
wl_shm buffer per paint, 0-size first configure paints the lib
default 1280x720 so the window maps), keyboard via xkbcommon,
markers for the compositor test, `dracwm --task-test` /
`--log-test` / `--disk-test` test modes. Pointer clicks are NOT
wired in this step (the Phase 12/13 clients do not do pointer
either). No kill key is ever sent by the compositor test — the
task test types Down + `s` only, so no live process is signalled.

1. **`dractask-gui --live` (`src/live.rs`, new):**
   `key_to_task_key(sym, utf8) -> Option<TaskKey>` — arrows /
   PageUp / PageDown / Home / End from the syms; `s` →
   SortCycle; `r` → Refresh; `k` → KillTerm; `K` (utf8 "K",
   Shift held) → KillKill; Escape closes (returns `None`, never
   a key). The client calls `refresh_live()` once at start (live
   `/proc` + `/etc/passwd`; first refresh has no CPU delta, so
   CPU% reads 0.0 — the frame is not the proof). Markers:
   `TASK-READY`, `TASK-KEY-RECEIVED key=<evdev> sym=<hex>`,
   `TASK-STATE procs=<n> selected=<i> selected_pid=<pid>
   sort=<label> status="<status>"` after every handled key (the
   state proof), `TASK-CLOSED`, `TASK-EXIT`. Unit tests for the
   key map (arrows, `s`/`r`/`k`/`K`, Escape is not a key, other
   keys ignored).
2. **`draclog-gui --live --file PATH` (`src/live.rs`, new):**
   `key_to_log_key(sym, utf8) -> Option<LogKey>` — arrows /
   PageUp / PageDown / Home / End; `0` → FilterAll, `1` →
   FilterInfo, `2` → FilterWarn, `3` → FilterError; `f` →
   FollowToggle; Escape closes. The client opens the path with
   `LogViewer::open` (the `--file` is required — the default
   ring path does not exist on the VPS host). Markers:
   `LOG-READY`, `LOG-KEY-RECEIVED`, `LOG-STATE records=<n>
   visible=<n> selected=<i> filter=<label> follow=<bool>
   status="<status>"` after every handled key, `LOG-CLOSED`,
   `LOG-EXIT`. Unit tests for the key map (digits, `f`,
   Escape is not a key).
3. **`dracdisk-gui --live` (`src/live.rs`, new):**
   `key_to_disk_key(sym, utf8) -> Option<DiskKey>` — arrows /
   PageUp / PageDown / Home / End; `f` → Format (the labelled
   stub — it writes nothing, so the test may press it);
   Escape closes. The client calls `load_live()` once at start
   (live `/sys` + `/proc/mounts`). Markers: `DISK-READY`,
   `DISK-KEY-RECEIVED`, `DISK-STATE devices=<n>
   partitions=<n> mounted=<n> selected=<i>
   selected_label="<label>" status="<status>"` after every
   handled key, `DISK-CLOSED`, `DISK-EXIT`. Unit tests for the
   key map.
4. **`dracwm` test modes:** `TestMode::Task` / `TestMode::Log` /
   `TestMode::Disk`; `--task-test` / `--log-test` /
   `--disk-test` in `main.rs`. Task phases: WaitTaskMap →
   TypeTaskKeys (Down evdev 108, then `s` evdev 31) →
   WaitTaskEcho (both keys echoed AND the last TASK-STATE has
   selected=1 and sort=memory) → WaitTaskSettle (3 s, the
   paint-lag rule) → RenderTaskFrame (validate: both ember
   bars, title, info line, header, selected row 1 field-filled
   with the accent tick, status "sorted by memory", footer —
   geometry = offscreen render +8 px) → SendTaskEscape →
   WaitTaskClosed. Log phases: WaitLogMap → TypeLogKeys (`3`
   evdev 4, Down 108, `f` 33) → WaitLogEcho (all keys echoed
   AND the last LOG-STATE has filter=errors, visible=2,
   selected=1, follow=true) → WaitLogSettle → RenderLogFrame
   (validate: both ember bars, title, info line, selected row
   1 field-filled, error rows in accent, footer) →
   SendLogEscape → WaitLogClosed. The log fixture is a
   deterministic temp dir (`draclog-gui-log-test`, cleaned
   before each run): 32 raw lines in the `draclog` format
   (10 info + 10 debug + 10 warn + 2 errors) + 1 malformed
   line (skipped=1), so errors-only shows exactly 2 rows.
   Disk phases: WaitDiskMap → TypeDiskKeys (Down 108, `f` 33)
   → WaitDiskEcho (both keys echoed AND the last DISK-STATE
   has selected=1 and status naming "not yet implemented")
   → WaitDiskSettle → RenderDiskFrame (validate: both ember
   bars, title, info line, header, selected row 1
   field-filled, status line naming the format stub, footer)
   → SendDiskEscape → WaitDiskClosed. `run_log_test` writes
   the fixture; `run_task_test` / `run_disk_test` need no
   fixture (live `/proc` / `/sys` on the host).
5. **Frames:** `frame-m4a-task-live.png`,
   `frame-m4b-log-live.png`, `frame-m4c-disk-live.png` —
   pixel-verified + visually inspected (local md5s = VPS files).
6. **Regression:** task/log/disk lib + bin tests, selftests
   re-run (explicit `cargo build` first), `dracwm` lib, plus
   the six earlier live tests (`--desk-test`, `--fm-test`,
   `--term-test`, `--store-test`, `--calc-test`, `--edit-test`,
   `--image-test`, `--archive-test`) green after the
   session.rs change — eight in total.
7. **STATUS.md + commit:** prepend the M4 step-2 entry (real
   numbers, commit hash); local commit, no remote, no push.
   Sync the tree to the VPS at the end of the run's work.

NEW debt (M4 step 1): kill in the task manager is direct
`kill(2)` only — another user's process needs the `dracdo`
daemon client (M4 step 2); the log viewer has no full-text
search and no live tail beyond the follow re-read; disk
format/partition/fsck are labelled stubs until the privileged
path is proven; the task manager has no tree view and no CPU
graph; log timestamps are UTC (the Phase 12 D5 tzdata debt,
now visible in the viewer); disk rows sort by device name;
the +12 px first-column rule (accent tick clearance) is now
the convention for list renders — the task manager never
needed it (right-aligned PID) but any new list render must
apply it.

## 8. M5 recipe

System apps II. Split into three steps because of its size:
step 1 = the four app skeletons (this run); step 1b =
`dracsettings-gui` pages completed + notification daemon
protocol/persistence + local time via tzdata (next run);
step 2 = live xdg-shell clients + `dracwm` test modes.
D8 counterparts: Update Manager ↔ GNOME Software (Updates
tab); Backup ↔ GNOME Backups; Keychain GUI ↔ GNOME
Seahorse; Network front-end ↔ GNOME Settings Network.
Deliberate omissions: apply/restore/delete/create actions
are honestly-labelled stubs in step 1 (D6 — the privileged
path is not proven for them yet); the keychain never
renders a secret value, only names + bullets; the network
front-end never renders a Wi-Fi PSK.

### M5a. `dracupdate-gui`

1. **Model (D5):** `dracpkg` — `list_installed` on an
   `InstallRoot` + `parse_index` on an index file. One
   `UpdateRow { name, installed: Version, available: Version,
   size: u64, arch: Arch }`; `check(index, installed)` keeps
   rows where the index has the same name and a strictly
   greater `Version` (arch must match, or the index arch is
   `All`). A package absent from the index is up to date, not
   an error. `UpdateManager::load(index_path, root)` re-reads
   both files; a missing/corrupt index or installed DB is a
   shown error, never a crash.
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `u` →
   Recheck (re-reads the files), `a` → ApplyAll (the labelled
   stub: status names the privileged path —
   "`dracpkg` install as root via `dracdo`").
3. **Render:** title "Update Manager", info line "`N`
   updates available · `M` packages up to date" (or the load
   error in accent), columns PACKAGE / INSTALLED / AVAILABLE
   / SIZE, selected row field + accent tick, first column at
   +12 px, footer with the honest apply note.
4. **Selftest fixture:** temp root with 2 installed packages
   via `save_installed` (hello-drac 0.1.0, dracsh 0.1.0) +
   index file via `render_index` (hello-drac 0.2.0, dracsh
   0.1.0, newpkg 1.0.0) → exactly 1 update row (hello-drac
   0.1.0 → 0.2.0). Frames: list + apply-stub (selection on
   the update row, `a` pressed).
5. **Lib tests ≥ 12:** check finds the update / skips a
   same-version package / skips an arch mismatch / empty
   index → 0 updates / missing installed DB → error, no crash
   / version order is `Version` order (0.10.0 > 0.9.0, not
   lexicographic) / keys move + clamp the selection /
   ApplyAll stub status names the privileged path /
   `load` on the fixture reads both files.

### M5b. `dracbackup-gui`

1. **Model (D5):** `dracdisk::snapshot::snapshot_list(dir)`
   for the live path; the viewer holds `Vec<SubvolInfo>`
   and `set_snapshots` takes fixture rows directly. Rows are
   snapshots only (`is_snapshot`); a plain subvolume in the
   same dir is excluded, never shown. Columns: SNAPSHOT /
   GENERATION / READ-ONLY / UUID (first 8 hex chars).
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `r` →
   Restore, `d` → Delete, `c` → Create — all labelled
   stubs in step 1 (they name the snapshot and the
   privileged path, and write nothing; restore is
   destructive, so even the future implementation needs a
   confirmation step first).
3. **Render:** title "Backup", info line "`N` snapshots",
   selected row field + accent tick, first column at +12 px,
   footer with the honest restore note.
4. **Selftest fixture:** 3 `SubvolInfo` values constructed
   directly (names `@2026-11-30`, `@2026-12-01`,
   `@root-backup`; generations 42/43/44; mixed readonly;
   `is_snapshot` true) + 1 plain subvolume (excluded).
   Frames: list + restore-stub (selection on row 1, `r`
   pressed).
5. **Lib tests ≥ 12:** snapshot rows only / sorted by name
   / uuid short format / readonly label / keys move + clamp
   / all three stubs name the snapshot + privileged path /
   `load` on a non-btrfs dir errors honestly (ENOTTY
   message), never panics.

### M5c. `drackey-gui`

1. **Model (D5):** `drackey` — `read_vault_at` +
   `parse_vault` + `decrypt_vault` + `parse_entries`.
   Viewer states: `Locked { path }` / `Unlocked { entries,
   path }`. `unlock(path, key)` reads the vault bytes; a
   wrong key or corrupt vault is a shown error and the
   viewer stays locked, never showing entries. **The render
   NEVER draws a secret value** — rows show the entry name +
   "••••••" only. `visible_text()` returns exactly the
   strings the render draws, so the no-value rule is
   unit-testable.
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `r` →
   Refresh (re-reads the vault with the same key; on a
   locked viewer it reports "vault locked"),
   `a` → Add (stub), `d` → Delete (stub) — both need the
   write path + unlock flow, honestly labelled.
3. **Render:** title "Keychain", info line "`N` entries" or
   "vault locked — unlock to list entries", selected row
   field + accent tick, first column at +12 px, footer with
   the honest add/delete note.
4. **Selftest fixture:** deterministic vault via
   `encrypt_vault_with` + `derive_key(b"dracos-keychain-test",
   salt, PBKDF2_ITERATIONS)` + `serialize_entries` of 3
   entries (wifi-home, email, bank) → unlock → 3 rows.
   Frames: locked + unlocked + delete-stub.
5. **Lib tests ≥ 12:** unlock lists the 3 names / values
   never appear in `visible_text()` / wrong key stays
   locked with an error / corrupt vault stays locked /
   missing file is a shown error / keys move + clamp /
   stubs name the entry + the write path.

### M5d. `dracnet-gui`

1. **Model (D5):** `dracnet::profile::load_dir(dir)` for
   profiles; `load_live()` also reads live links via
   netlink `list_links` (read-only, unprivileged) for the
   interface column. One row per profile file; a file that
   fails to parse is a row carrying its error, never
   silently dropped (the dractheme rule). Columns: PROFILE /
   INTERFACE / MODE / ADDRESS / DNS / WI-FI — the Wi-Fi
   SSID is shown, **the PSK is never rendered or logged**.
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `a` →
   Apply (the labelled stub: netlink writes need root —
   the privileged path), `r` → Refresh (re-reads the dir).
3. **Render:** title "Network", info line "`N` profiles ·
   `M` interfaces" (or the load error in accent), selected
   row field + accent tick, first column at +12 px, footer
   with the honest apply note.
4. **Selftest fixture:** temp dir with 3 profiles
   (home-wifi: dhcp + wifi-ssid; office: static with
   address/gateway/dns; broken: an unknown key) → 3 rows,
   the broken row shows its parse error. Frames: list +
   apply-stub.
5. **Lib tests ≥ 12:** load_dir rows incl. the error row /
   mode labels dhcp/static/off / static address shown /
   wifi SSID shown / PSK never in `visible_text()` /
   keys move + clamp / Apply stub names the profile +
   privileged path / Refresh re-reads after a fixture
   change.

### M5 step 1 (common)

- **Build:** `cargo build -p dracupdate-gui -p
  dracbackup-gui -p drackey-gui -p dracnet-gui` on the VPS
  in a named screen session; `-j2` max. `--live` honestly
  refuses in all four binaries (exit 2, "M5 step 2, not
  implemented yet").
- **Tests:** lib ≥ 12 per crate (see above); `cargo test`
  on the four crates. **fmt:** clean on the four crates.
- **Selftests + frames:** `*-SELFTEST-OK` after explicit
  `cargo build`; 2–3 PNGs per app, pixel-verified +
  visually inspected (local md5s = VPS files).
- **Regression:** the four new crates only; `dracdesk` /
  `dracwm` untouched, so no live regression is owed this
  run. Full workspace suite re-runs at the M7 gate.
- **STATUS.md + commit:** prepend the M5 step-1 entry
  (real numbers, commit hash); local commit, no remote, no
  push. Sync the tree to the VPS at the end of the run's
  work.

### M5 step 1b (next run)

`dracsettings-gui` pages completed (Updates becomes real
via the `dracupdate-gui` check; About becomes real — kernel
+ dracOS version from `/proc/version` + the repo channel;
Sound/Bluetooth/Printers stay labelled stubs with the
reason: no audio stack, no Bluetooth stack, no printer
stack in-tree yet) + the notification daemon protocol +
persistence (closes Phase 12 D8: `dracdesk` notifications
move from in-memory to the daemon's on-disk store) +
local time via tzdata (closes Phase 12 D5: the panel clock
and the log viewer stop reading UTC only).

### M5 step 1b (this run)

Three parts, one run. Common rules: no new crates.io deps
(std only for the two new crates); every new behaviour is
lib-tested on the VPS host against REAL data (real TZif
files pulled from the host's `/usr/share/zoneinfo`, a real
repo index + installed DB fixture for Updates, a real
daemon socket for the notification protocol).

#### 1b-A. `dracsettings-gui` pages completed

- `Page::is_stub`: Updates + About become real; only
  Sound/Bluetooth/Printers stay stubs, with reasons naming
  the missing stack ("No audio stack in-tree yet." /
  "No Bluetooth stack in-tree yet." / "No printer stack
  in-tree yet.").
- `SettingsState` gains `updates: Result<UpdateSummary,
  String>` and `about: SystemInfo`.
  - `UpdateSummary { rows: Vec<UpdateRow>,
    installed_count: usize }` — built by running a
    `dracupdate_gui::UpdateManager::load` on the cached
    index path `<state_dir>/indexes/<channel>-<arch>/
    index.json` with the install root; the path layout
    mirrors `dracpkg::ClientConfig::cache_dir` but needs no
    repo pubkey (state dir from `$DRACPKG_STATE` or
    `/var/lib/dracpkg`; channel from `$DRACPKG_CHANNEL` or
    `"stable"`; arch from `$DRACPKG_ARCH` or the host
    default). A missing/corrupt index or installed DB is a
    shown error, never a crash.
  - `SystemInfo { dracos_version, kernel, repo_base,
    channel, arch }` — kernel from `<root>/proc/version`
    (`"Linux version X …"` → `X`); dracOS version is the
    `DRACOS_VERSION` const (`"0.1.0"`, tracks the workspace
    `Cargo.toml` version); repo base from `$DRACPKG_REPO`
    or `dracpkg::client::DEFAULT_REPO_BASE`; channel/arch as above.
- New row fns `updates_rows` / `about_rows` + footer notes
  for both pages ("Updates are applied from the Update
  Manager…" / "Read-only view…"). `SettingsState::fixture`
  gains canned updates (1 update + 1 up to date) + about
  rows. The selftest renders all 8 pages as before;
  Updates/About now validate as real pages.
- Lib tests ≥ 12 total on the new code: stub flags +
  reasons; updates rows on the fixture; about parse of a
  fake `/proc/version` (incl. a missing file → error row);
  `gather` on a temp root with a real index + installed DB
  (reuse the update fixture: hello-drac 0.1.0 installed,
  index offers 0.2.0 → exactly 1 row); missing index →
  `updates` is `Err`, render still draws the error row.
- **Row truncation (found by visual inspection):** the
  Updates error row ran off the frame edge (a missing-index
  message is longer than the content width) — `draw_rows`
  now truncates every row to the content width with
  `truncate_end` (the `dracupdate-gui` helper, copied), and
  a lib test pins it (truncated row ends with "…" and no
  glyph pixels land in the 24 px right margin).

#### 1b-B. `dracnotify` — notification daemon protocol + persistence

New crate `dracnotify` (lib + `dracnotifyd` binary).
Closes Phase 12 D8: the centre stops being in-memory-only.

- **Record:** `Notification { id, app, title, body,
  received_at }` — the same fields as `dracdesk`'s
  `Notification`, so the centre maps 1:1.
- **Store:** `NotificationStore { path }`, append-only
  line file `notifications.log`: one record per line,
  tab-separated fields with backslash escaping (`\` →
  `\\`, tab → `\t`, newline → `\n`, CR → `\r`); `load()`
  parses (a malformed line is skipped + counted, never
  fatal); `append()` / `dismiss(id)` / `clear()` rewrite
  via a temp file + rename; cap 100 records (oldest
  evicted on append — the daemon never grows the file
  unboundedly). Default store path
  `/var/lib/dracos/notifications/notifications.log`
  (overridable per call — tests use temp dirs).
- **Protocol:** line-based over a Unix stream socket
  (std `UnixListener`/`UnixStream` — no new dep, no peer
  credential needed: posting a notification is not
  privileged, the same trust model as the in-memory
  centre). One command per line, replies one line unless
  noted; max line 64 KiB, anything longer is rejected:
  `POST <app>\t<title>\t<body>` → `OK <id>` ·
  `LIST` → `OK <n>` + `n` record lines + `END` ·
  `DISMISS <id>` → `OK` / `ERR no such notification` ·
  `CLEAR` → `OK` · `PING` → `PONG`. Unknown commands →
  `ERR unknown command`. Pure `encode_*` / `decode_*`
  fns (unit-tested) + a `Client` (connect, send one
  command, read the reply) + `run_daemon(socket_path,
  store_path)` (single-threaded accept loop; each
  connection handled inline — commands are tiny). A
  connection carries exactly one command: `Client::call`
  consumes the client, so a second call on the same
  connection is a compile error, not a runtime EPIPE
  (caught live by the first daemon test run).
- **Binary `dracnotifyd`:** `--socket PATH --store PATH`
  (defaults `/run/dracnotify.sock` and the store path
  above); prints `DRACNOTIFYD-READY` on stdout once
  listening; no config to reload, so no SIGHUP handling.
- **`dracdesk` integration:** `NotificationCentre`
  gains `save_to_store(&Path)` / `load_from_store(&Path)`
  (via the `dracnotify` store; the centre's own cap of 20
  still applies on load) + `default_store_path()`. The
  shell loads the store at start and saves after every
  add/dismiss/clear — the wiring is the two methods plus
  the call sites in `DeskState`; the daemon socket client
  is used by later milestones, not by the shell yet.
- **Tests:** lib ≥ 14 — store round-trip incl. a body
  with tab + newline (escaping proof); malformed line
  skipped + counted; cap evicts the oldest; dismiss of an
  unknown id is `false`; protocol encode/decode incl. the
  over-long line rejection; daemon integration test (spawn
  the daemon on a temp socket + temp store, POST via the
  client, LIST back, DISMISS, PING; then restart the
  daemon on the same store file and LIST again — the
  persistence proof).

#### 1b-C. `dractime` — local time via tzdata

New crate `dractime` (std only, no chrono — the same
hand-rolled stance as `dracdesk`'s civil conversion).
Closes Phase 12 D5: the clock and the log viewer stop
reading UTC only — they read local time whenever a zone
is configured, and UTC otherwise.

- **TZif parser:** `Zone::from_bytes` / `from_file` —
  TZif v1 + v2/v3/v4 (32-bit and 64-bit transition times,
  local-time-type records with `gmtoff`/`isdst`/abbr,
  abbreviation table); `offset_at(secs) -> (i32, &str)`
  via binary search on the transition list (before the
  first transition the first non-DST type applies, the
  tzcode rule); malformed files are rejected with a
  reason, never a panic. `Zone::utc()` is the empty zone
  (offset 0, abbrev "UTC").
- **Civil time:** `civil_from_epoch(secs)` (the Howard
  Hinnant algorithm, as in `dracdesk`) + `local_civil
  (secs, zone) -> LocalTime { year, month, day, hour,
  minute, second, offset_secs, abbrev }` +
  `clock_hhmm(secs, zone)` + `hhmmss_local(epoch, zone)`
  + `rfc3339_to_epoch(s) -> Option<u64>` (parses the
  `draclog` shape `…T…Z` and numeric offsets).
- **Zone resolution:** `resolve_zone() ->
  ResolvedZone { name: Option<String>, zone: Zone }` —
  `$DRACOS_TZ` first (a zone name, looked up under the
  zoneinfo dir from `$DRACOS_ZONEINFO` or
  `/usr/share/zoneinfo`), then `/etc/localtime` (a
  symlink under zoneinfo → its name; a regular file →
  parsed directly), then `/etc/timezone` (a name), else
  UTC. `clock_local_now() -> (String, String)` returns
  the `HH:MM` clock plus the zone label (`"UTC"` or the
  zone name) for the panel.
- **Fixtures:** real TZif files pulled from the VPS host
  into `crates/dractime/tests/fixtures/zoneinfo/` —
  `Asia/Karachi` (379 B), `Europe/London` (3,664 B),
  `Etc/UTC` (114 B).
- **Wiring:** `dracdesk::DeskState::new` takes its clock
  from `clock_local_now()` (the old `clock_utc_now()`
  stays as the UTC primitive for tests); `draclog-gui`
  `LogViewer` gains a `zone: Zone` (resolved once in
  `open()`, default UTC) and renders `time_of_day_local
  (ts, zone)` with fallback to the UTC substring when a
  timestamp does not parse.
- **Tests:** lib ≥ 14 — Karachi is +05:00 at epoch
  1700000000 → 03:13:20 on 2023-11-15; London is +00:00
  (GMT) in January and +01:00 (BST) in July 2026; UTC is
  offset 0; civil known epochs (0 → 1970-01-01 00:00:00);
  rfc3339 parse incl. a `+05:00` offset form and a
  malformed input → `None`; resolve via env vars against
  the fixture dir; malformed TZif rejected; `dracdesk`
  clock test with `DRACOS_TZ=Asia/Karachi` reads 03:13
  at the fixture epoch; `draclog-gui` renders 19:52:00
  for a 14:52:00Z record under a Karachi zone.
- **Guest note (debt):** no sysroot ships zoneinfo yet
  (checked: all four arches lack
  `/usr/share/zoneinfo`), so a guest clock stays UTC
  until tzdata ships — M7 gate work: a tzdata `.drac`
  package (or zoneinfo bundled into the rootfs) + the
  installer collecting the timezone (Phase 9 debt). The
  code path itself is proven on the host with real TZif
  data.

#### 1b common

- **Build:** `cargo build -p dracnotify -p dractime -p
  dracsettings-gui -p dracdesk -p draclog-gui` on the VPS
  in a named screen session; `-j2` max.
- **Tests:** the three new/changed suites above
  (`dracnotify` ≥ 14, `dractime` ≥ 14, settings new
  tests) + `dracdesk` + `draclog-gui` lib suites green.
- **fmt:** clean on all five crates.
- **Selftests + frames:** `SETTINGS-SELFTEST-OK` (all 8
  pages, Updates + About now real) + `DESK-SELFTEST-OK`
  + `LOG-SELFTEST-OK` after explicit `cargo build`;
  settings Updates + About PNGs pixel-verified +
  visually inspected (local md5s = VPS files).
- **Regression:** the dracdesk + draclog-gui + settings
  live/offscreen paths they touch; full workspace suite
  re-runs at the M7 gate.
- **STATUS.md + commit:** prepend the M5 step-1b entry
  (real numbers, commit hash); local commit, no remote,
  no push. Sync the tree to the VPS at the end of the
  run's work.

### M5 step 2 (this run — live xdg-shell clients)

The Phase 12 M3/M4/M5 + Phase 13 M2/M3/M4 step-2 pattern,
four times over: one real xdg-shell toplevel per app
(`app_id` = the binary name), keyboard via xkbcommon,
markers for the compositor test, `dracwm --update-test` /
`--backup-test` / `--key-test` / `--net-test`. No apply /
restore / delete key is ever sent by the compositor test
(the stub keys are pressed only in the offscreen
selftests, never live — the live test types navigation
keys + the honest re-check/refresh keys only).

1. **`dracupdate-gui --live --index PATH --root PATH`
   (`src/live.rs`, new):** `key_to_update_key(sym, utf8) ->
   Option<UpdateKey>` — arrows / PageUp / PageDown / Home /
   End from the syms; `u` → Recheck; `a` → ApplyAll (the
   labelled stub — it writes nothing); Escape closes (returns
   `None`, never a key). The client calls `load(index, root)`
   once at start (the fixture index + installed DB). Markers:
   `UPDATE-READY`, `UPDATE-KEY-RECEIVED key=<evdev>
   sym=<hex>`, `UPDATE-STATE updates=<n> selected=<i>
   selected_name="<name>" status="<status>"` after every
   handled key (the state proof), `UPDATE-CLOSED`,
   `UPDATE-EXIT`. Unit tests for the key map (arrows, `u`/`a`,
   Escape is not a key, other keys ignored).
2. **`dracbackup-gui --live --dir DIR` (`src/live.rs`, new):**
   `key_to_backup_key(sym, utf8) -> Option<BackupKey>` —
   arrows / PageUp / PageDown / Home / End; `r` → Restore,
   `d` → Delete, `c` → Create (all labelled stubs — they
   write nothing); Escape closes. The client calls
   `load(dir)` once at start; on the VPS host the dir is not
   btrfs, so the load honestly fails and the frame shows the
   real load error (the live list render is proven offscreen
   by the selftest until a btrfs guest run at the M7 gate).
   Markers: `BACKUP-READY`, `BACKUP-KEY-RECEIVED`,
   `BACKUP-STATE snapshots=<n> selected=<i>
   selected_name="<name>" status="<status>"` after every
   handled key, `BACKUP-CLOSED`, `BACKUP-EXIT`. Unit tests
   for the key map.
3. **`drackey-gui --live --vault PATH --password WORD`
   (`src/live.rs`, new):** `key_to_keychain_key(sym, utf8) ->
   Option<KeychainKey>` — arrows / PageUp / PageDown / Home /
   End; `r` → Refresh; `a` → Add, `d` → Delete (labelled
   stubs — they write nothing); Escape closes. The client
   reads the salt + iteration count from the vault header,
   derives the key with PBKDF2, and unlocks with
   `KeychainViewer::unlock` (a wrong password stays locked
   with a shown error). The password is a test-only fixture
   secret; the render never draws a value. Markers:
   `KEYCHAIN-READY`, `KEYCHAIN-KEY-RECEIVED`,
   `KEYCHAIN-STATE entries=<n> selected=<i>
   selected_name="<name>" locked=<bool> status="<status>"`
   after every handled key, `KEYCHAIN-CLOSED`,
   `KEYCHAIN-EXIT`. Unit tests for the key map.
4. **`dracnet-gui --live --dir DIR` (`src/live.rs`, new):**
   `key_to_net_key(sym, utf8) -> Option<NetKey>` — arrows /
   PageUp / PageDown / Home / End; `a` → Apply (the labelled
   stub — it writes nothing); `r` → Refresh; Escape closes.
   The client calls `load(dir)` once at start + live links
   via netlink `list_links` (read-only, unprivileged). The
   SSID is shown; the PSK is never rendered or logged.
   Markers: `NET-READY`, `NET-KEY-RECEIVED`, `NET-STATE
   profiles=<n> interfaces=<n> selected=<i>
   selected_name="<name>" status="<status>"` after every
   handled key, `NET-CLOSED`, `NET-EXIT`. Unit tests for the
   key map.
5. **`dracwm` test modes:** `TestMode::Update` / `Backup` /
   `Keychain` / `Net`; `--update-test` / `--backup-test` /
   `--key-test` / `--net-test` in `main.rs`. Update phases:
   WaitUpdateMap → TypeUpdateKeys (Down evdev 108, then `u`
   evdev 22) → WaitUpdateEcho (both keys echoed AND the last
   UPDATE-STATE has updates=2, selected=1, status "2 updates
   available") → WaitUpdateSettle (3 s, the paint-lag rule) →
   RenderUpdateFrame (validate: both ember bars, title, info
   line, header, selected row 1 field-filled with the accent
   tick, status "2 updates available", footer — geometry =
   offscreen render +8 px) → SendUpdateEscape →
   WaitUpdateClosed. The update fixture is a deterministic
   temp dir (`dracupdate-gui-update-test`, cleaned before each
   run): 2 installed records via `save_installed` (hello-drac
   0.1.0, dracsh 0.1.0) + an index offering hello-drac 0.2.0
   AND dracsh 0.2.0 (2 updates) + newpkg 1.0.0 (not
   installed), in canonical order. Backup phases mirror it
   (Down 108, End 107 → WaitBackupEcho: BACKUP-STATE
   snapshots=0, selected=0, status "load failed" →
   RenderBackupFrame: both bars, title, info line (the load
   error in accent), footer — no selected-row check, there
   are no rows); the backup fixture is an empty temp dir
   (`dracbackup-gui-backup-test`, not btrfs). Keychain
   phases: `r` 19, Down 108 → WaitKeychainEcho:
   KEYCHAIN-STATE entries=3, selected=1, locked=false,
   status "refreshed · 3 entries" → RenderKeychainFrame
   (both bars, title, info, header, selected row 1
   field-filled, status, footer); the keychain fixture is a
   deterministic vault (`drackey-gui-key-test`, the selftest
   recipe: salt `[7u8; 16]`, nonce `[3u8; 12]`, password
   `dracos-keychain-test`, 3 entries — built with drackey's
   own encryptor, so the bytes are vault-real; the
   `dracwm` crate gains a `drackey` dep for it). The keys go
   `r`-then-Down, not Down-then-`r`: the refresh re-unlocks
   the vault, and `unlock` resets the selection to 0, so a
   Down-first order would end selected=0 and the state proof
   would fail on a correct client (found live in run 1 —
   the client was right, the check was wrong). Net phases:
   Down 108, `r` 19 → WaitNetEcho: NET-STATE profiles=3,
   selected=1, status "refreshed · 3 profiles" →
   RenderNetFrame (both bars, title, info, header, selected
   row 1 field-filled, status, footer); the net fixture is
   the 3-profile dir (`dracnet-gui-net-test`, the selftest's
   home-wifi + office + broken). `run_update_test` /
   `run_backup_test` / `run_keychain_test` / `run_net_test`
   build the fixtures; every other `SessionConfig` literal
   gains the 9 new fields as placeholders.
6. **Frames:** `frame-m5a-update-live.png`,
   `frame-m5b-backup-live.png`, `frame-m5c-keychain-live.png`,
   `frame-m5d-net-live.png` — pixel-verified + visually
   inspected (local md5s = VPS files).
7. **Regression:** the four crates' lib + bin tests, selftests
   re-run (explicit `cargo build` first), `dracwm` lib, plus
   the eleven earlier live tests (`--desk-test`, `--fm-test`,
   `--term-test`, `--store-test`, `--calc-test`, `--edit-test`,
   `--image-test`, `--archive-test`, `--task-test`,
   `--log-test`, `--disk-test`) green after the session.rs
   change — eleven in total.
8. **STATUS.md + commit:** prepend the M5 step-2 entry (real
   numbers, commit hash); local commit, no remote, no push.
   Sync the tree to the VPS at the end of the run's work.

NEW debt (M5 step 2): the backup live test proves the load-error
path only — the live list render needs a btrfs guest (M7 gate
work); the keychain `--password` travels on argv (a test-only
fixture password — the real unlock flow prompts, it never takes
a password on the command line).

## 9. M6 recipe

Everyday apps III. Split into three steps because of its
size: step 1 = the four data-viewer skeletons below (this
run); step 1b = Screenshot/Recorder + Media Player + PDF
Viewer skeletons (next run); step 2 = live xdg-shell
clients + `dracwm` test modes for all seven. D8
counterparts: Calendar ↔ GNOME Calendar; Contacts ↔
GNOME Contacts; Clipboard viewer ↔ GNOME Clipboard
Indicator (no stock GNOME clipboard viewer ships — this
one is a history viewer, not a manager); Character/Font
viewers ↔ GNOME Characters + GNOME Fonts. Deliberate
omissions: add/delete actions that need a text-entry flow
or a confirmation step are honestly-labelled stubs in
step 1 (the model write is real and unit-tested, the GUI
key only reports); the clipboard copy key is a stub until
the wl_data_device write path exists; the font viewer
shows the file stem as the family name until the name
table is parsed. **Models live in the gui crate's lib**
(no separate model crates): each model is one small file
format + a view with no second consumer yet — if a second
consumer appears, extract it then (the dractime/dracnotify
precedent). All four crates share the M5 skeleton pattern
(D1): offscreen render with fontdue + DejaVu Sans from a
path, `--selftest` writing PNGs, `--live` honestly
refusing (exit 2) until step 2.

### M6a. `draccal-gui`

1. **Model (D5):** `Event { date: (i64, u32, u32), title:
   String, time: Option<String> }`; the store is one
   event per line, tab-separated fields with the
   `dracnotify` backslash escaping (`\\` → `\\\\`, tab →
   `\\t`, newline → `\\n`, CR → `\\r`);
   `load_events(path)` (a malformed line is skipped +
   counted, never fatal); `save_events` (temp file +
   rename); `add_event` (real write, unit-tested).
   Month math: `days_in_month(y, m)` (the leap rule);
   `weekday_of(y, m, d)` via `dractime::days_from_civil`
   + 4 mod 7 (Sun = 0; 1970-01-01 was a Thursday);
   `month_grid(y, m)` → 42 cells (6 rows × 7 cols),
   each `Option<u32>` (the day number, or `None` outside
   the month).
2. **Keys:** Left/Right ±1 day, Up/Down ±7 days,
   PageUp/PageDown ±1 month, Home/End first/last day of
   the month, `t` → today, `a` → Add (the labelled stub:
   needs the text-entry flow — the model `add_event` is
   real and tested, the key only reports).
3. **Render:** title "Calendar", month/year header,
   weekday header Su..Sa, the 6×7 grid (today in accent,
   a day with events gets an accent marker under its
   number), the selected day's events listed below the
   grid, footer with the honest add note. Selected day
   field + accent tick.
4. **Selftest fixture:** the fixed month 2026-12 (verify
   the weekday of 2026-12-01 with `date -d` on the VPS —
   never assume it) + events on two days (one timed, one
   all-day). Frames: month grid + selected-day events
   (selection moved to a day with events).
5. **Lib tests ≥ 12:** days_in_month incl. Feb 2024 =
   29 / Feb 2025 = 28; weekday_of for 2026-12-01 and
   1970-01-01 (Thursday); grid shape (42 cells, first
   cell matches the weekday); events load + malformed
   line skipped + counted; add_event round-trips through
   the file; keys move + clamp (month rollover on
   Right past the last day); Add stub names the
   text-entry flow; render draws the grid + event rows.

### M6b. `draccontacts-gui`

1. **Model (D5):** `Contact { name, phone, email, org:
   String }`; the store is one contact per line,
   tab-separated fields with the same backslash
   escaping; `load_contacts(path)` (malformed skipped +
   counted); `save_contacts` (temp file + rename —
   rewrites from parsed rows only, so a malformed line
   is dropped on the next save, the same rewrite rule
   as the `dracnotify` store);
   `delete_contact(name)` (real, unit-tested — removes
   the row and saves); `search(query)` — case-insensitive
   substring over name/phone/email/org (the model fn;
   the GUI key lands with the text-entry flow in step 2).
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `a` →
   Add (labelled stub — needs the text-entry flow),
   `d` → Delete (labelled stub in step 1 — destructive,
   needs a confirmation step first; the model delete is
   real and tested, the key only reports).
3. **Render:** title "Contacts", info line "`N`
   contacts" (or the load error in accent), columns
   NAME / PHONE / EMAIL / ORG, selected row field +
   accent tick, first column at +12 px, footer with the
   honest add/delete note.
4. **Selftest fixture:** temp dir with 3 contacts
   (one with an empty org, one with a long name) + 1
   malformed line (skipped, counted). Frames: list +
   delete-stub (selection on row 1, `d` pressed).
5. **Lib tests ≥ 12:** load reads 3 + skips 1 /
   search matches name/phone/email case-insensitively /
   delete removes the row and the file re-reads without
   it / save round-trips a contact with a tab in the
   org (escaping proof) / keys move + clamp / both stubs
   name the contact + the reason / render draws the
   header + rows + footer.

### M6c. `dracclip-gui`

1. **Model (D5):** `ClipEntry { text, source: String,
   received_at: u64 }`; the history file is one entry
   per line, tab-separated with the same backslash
   escaping; `load_history(path)` (malformed skipped +
   counted); `append(entry)` (real — this is the future
   producer's write path, unit-tested; cap 50 entries,
   oldest evicted on append, so the file never grows
   unboundedly); `clear()` (real model fn, unit-tested).
   Default history path
   `~/.local/share/dracos/clipboard/history.tsv`
   (overridable per call — tests use temp dirs).
2. **Keys:** Up/Down/PageUp/PageDown/Home/End, `c` →
   Copy (the labelled stub: needs the wl_data_device
   write path), `x` → Clear (labelled stub in step 1 —
   destructive, needs a confirmation step first; the
   model `clear` is real and tested).
3. **Render:** title "Clipboard", info line "`N`
   entries", rows show the time + the first line of the
   text truncated to the column width (a multi-line
   paste never draws past its row; a very long entry is
   truncated with "…"), selected row field + accent
   tick, first column at +12 px, footer with the honest
   copy/clear note.
4. **Selftest fixture:** 3 entries (one multi-line,
   one >200 chars, one from "dracwm"). Frames: list +
   copy-stub (selection on row 1, `c` pressed).
5. **Lib tests ≥ 12:** load reads 3 + skips the
   malformed line / append round-trips incl. a body
   with tab + newline (escaping proof) / cap evicts
   the oldest at 51 / clear empties the file / visible
   text truncates the long entry and shows only the
   first line of the multi-line one / keys move + clamp
   / both stubs name the entry + the missing path.

### M6d. `dracfont-gui`

1. **Model (D5):** font scan — `list_fonts(dir)`
   walks one dir for `.ttf` / `.otf` (case-insensitive
   extension) and returns `FontInfo { path, family }`
   where the family is the file stem, honestly labelled
   (the real name-table parse is later work — the
   render and the tests say "file stem" where that is
   what is shown). Character map — `glyph_present(font,
   c)` is true when `font.has_glyph(c)` AND
   `font.rasterize(c, px)` returns non-empty coverage:
   **fontdue returns the font's `.notdef` fallback box
   for a missing codepoint, so rasterize coverage alone
   is NOT a presence test** (proven 2026-12-02 with
   fontdue 0.9.5 + DejaVu Sans: U+0378, U+FFFF, U+E000
   and U+10FFFF all rasterize to the identical 17×29
   `.notdef` box; `has_glyph` is the discriminator).
   Space has a cmap entry but no ink, so it reports
   absent and renders as an empty cell (visually
   correct). `BLOCKS: &[(&str, u32)]` — 12 blocks
   (Basic Latin 0x0000, Latin-1 Supplement 0x0080,
   Latin Extended-A 0x0100, General Punctuation
   0x2000, Currency Symbols 0x20A0, Arrows 0x2190,
   Mathematical Operators 0x2200, Box Drawing 0x2500,
   Block Elements 0x2580, Geometric Shapes 0x25A0,
   Miscellaneous Symbols 0x2600, Dingbats 0x2700),
   each a 16×16 grid of codepoints.
2. **Keys:** arrows move the selection in the 16-col
   grid, PageUp/PageDown ±1 block, Home/End first/last
   block, Tab toggles the charmap / font-list views.
3. **Render:** charmap view — title "Characters",
   block name + `U+XXXX–U+YYYY` header, the 16×16 glyph
   grid (absent glyphs draw as an empty cell, never an
   invented glyph), selected cell field + accent tick,
   status line `U+0041 A` (codepoint + the char itself);
   font-list view — title "Fonts", rows FAMILY / PATH,
   selected row field + accent tick, first column at
   +12 px. Footer names the Tab toggle + the file-stem
   label.
4. **Selftest fixture:** DejaVu Sans from
   `/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf`;
   the font dir is that same dir (≥ 2 fonts). Frames:
   charmap (Basic Latin, selection on `A`) + font list.
5. **Lib tests ≥ 12:** `glyph_present` true for `A`
   / false for a codepoint DejaVu lacks (empirically
   verified) / block list has 12 entries in order /
   `list_fonts` finds DejaVuSans in the fixture dir /
   family is the file stem / keys move + clamp incl.
   block changes on PageDown / Tab toggles the view /
   render draws the grid + the selected cell.

### M6 step 1 (common)

- **Build:** `cargo build -p draccal-gui -p
  draccontacts-gui -p dracclip-gui -p dracfont-gui` on
  the VPS in a named screen session; `-j2` max.
  `--live` honestly refuses in all four binaries (exit
  2, "M6 step 2, not implemented yet").
- **Tests:** lib ≥ 12 per crate (see above); `cargo
  test` on the four crates. **fmt:** clean on the four
  crates.
- **Selftests + frames:** `CAL-` / `CONTACTS-` /
  `CLIP-` / `FONT-SELFTEST-OK` after explicit `cargo
  build`; 2 PNGs per app, pixel-verified + visually
  inspected (local md5s = VPS files).
- **Regression:** the four new crates only; `dracdesk`
  / `dracwm` untouched, so no live regression is owed
  this run. Full workspace suite re-runs at the M7 gate.
- **STATUS.md + commit:** prepend the M6 step-1 entry
  (real numbers, commit hash); local commit, no remote,
  no push. Sync the tree to the VPS at the end of the
  run's work.

### M6e. `dracshot-gui`

1. **Model (D5):** `ShotEntry { path: PathBuf, name:
   String, size_bytes: u64, modified: u64, width: u32,
   height: u32 }`; `list_shots(dir)` walks one dir for
   `.png` (case-insensitive extension) and parses the
   PNG IHDR in-tree (8-byte signature + IHDR chunk:
   width/height are big-endian u32 at bytes 16–23) —
   no image decode, no `image` dependency for the
   model; a non-PNG or truncated file is skipped +
   counted, never fatal; rows sort newest-first by
   `modified`. `format_size(bytes)` — "12.1 KB" style
   (B / KB / MB, one decimal above 1023 B).
   `capture()` is the labelled stub: capture needs the
   compositor's screenshot protocol, which does not
   exist yet — the key only reports, nothing is
   written. `record()` is the same class of stub (the
   compositor's frame-capture path). Default dir
   `~/Pictures/Screenshots` (overridable per call —
   tests use temp dirs).
2. **Keys:** Up/Down/PageUp/PageDown/Home/End,
   `c` → Capture (labelled stub naming the missing
   `dracwm` screenshot protocol), `r` → Record
   (labelled stub naming the missing frame-capture
   path).
3. **Render:** title "Screenshots", info line "`N`
   screenshots" (or the load error in accent), columns
   NAME / SIZE / MODIFIED / DIMS, selected row field +
   accent tick, first column at +12 px, footer with
   the honest capture/record note.
4. **Selftest fixture:** temp dir with 3 real PNGs
   written by the selftest via the `image` crate
   (1×1, 800×600, 1920×1080, distinct mtimes) + 1
   non-PNG file (skipped, counted). Frames: list +
   capture-stub (selection on row 1, `c` pressed).
5. **Lib tests ≥ 12:** list finds 3 + skips 1 /
   IHDR dims parsed for all three sizes / sort is
   newest-first / truncated PNG skipped + counted /
   empty dir 0 entries / `format_size` boundaries
   (1023 B, 1024 B, 1.5 MB) / keys move + clamp /
   both stubs name the missing compositor path /
   render draws the header + rows + footer.

### M6f. `dracmedia-gui`

1. **Model (D5):** real WAV decode in-tree, no
   decoder dependency: parse the RIFF header
   (`RIFF`/`WAVE`, `fmt ` chunk — audio format,
   channels, sample rate, bits per sample; `data`
   chunk size → sample count → duration =
   samples / sample rate). `WavInfo { channels:
   u16, sample_rate: u32, bits_per_sample: u16,
   samples: u64, duration_secs: f64 }`;
   `parse_wav(bytes)` rejects non-RIFF, truncated
   headers, and non-PCM formats (format ≠ 1 →
   "unsupported format" — float/IEEE is not
   decoded). `MediaEntry { path, name, kind }`
   where `kind` is `Wav(WavInfo)` for `.wav`,
   `Unsupported("video — not implemented (D7)")`
   for `.mp4`/`.mkv`/`.webm`, and
   `Unsupported("audio decode not implemented")`
   for `.mp3`/`.flac`/`.ogg`; a corrupt `.wav` is a
   row carrying its parse error, never dropped (the
   `dracnet-gui` broken-profile precedent).
   `list_media(dir)` walks one dir. Playback:
   `p` Play / `s` Stop are labelled stubs — there
   is no audio backend yet; the key only reports.
2. **Keys:** Up/Down/PageUp/PageDown/Home/End,
   `p` → Play (labelled stub naming the missing
   audio backend), `s` → Stop (labelled stub).
3. **Render:** title "Media Player", info line
   "`N` media files", columns NAME / FORMAT /
   DURATION / RATE, selected row field + accent
   tick, first column at +12 px, footer with the
   honest playback note (video labelled not
   implemented, D7).
4. **Selftest fixture:** temp dir with 2 WAVs
   written in-tree by the selftest (1 s mono 8000
   Hz 16-bit; 2.5 s stereo 44100 Hz 16-bit) + 1
   `.mp4` file (a name only — listed as
   video/not implemented) + 1 corrupt `.wav`
   (truncated header — a row carrying its error).
   Frames: list + play-stub (selection on row 1,
   `p` pressed).
5. **Lib tests ≥ 12:** WAV header parse (channels
   / rate / bits / samples / duration incl. the
   2.5 s stereo case) / non-PCM rejected / truncated
   file error / non-RIFF error / list finds the WAVs
   + the video row labelled / corrupt WAV row
   carries its error / keys move + clamp / both
   stubs name the missing audio backend / render
   draws the header + rows + footer.

### M6g. `dracpdf-gui`

1. **Model (D5):** real text extraction in-tree,
   no PDF dependency: `parse_pdf(bytes)` requires
   the `%PDF-` header; page count = occurrences of
   `/Type /Page` not followed by `s` (i.e. not
   `/Type /Pages`); literal strings are extracted
   from content streams between `stream` /
   `endstream` — `(...)` with PDF escape handling
   (`\(`, `\)`, `\\`, `\n`, `\r`, `\t`, octal
   `\ddd`); a stream whose dictionary names
   `/FlateDecode` is counted as a compressed stream
   and its text is NOT extracted (honest label, not
   a fake decode). `PdfDoc { pages: usize,
   lines: Vec<String>, compressed_streams: usize }`.
   The viewer is labelled "text extraction" in the
   title and footer — it never claims to render a
   page (D7).
2. **Keys:** Up/Down ±1 line, PageUp/PageDown ±10
   lines, Home/End first/last line.
3. **Render:** title "PDF Viewer — text
   extraction", info line "`N` pages · `M` text
   lines" (+ "`K` compressed streams — text not
   extracted" when K > 0), the extracted lines as
   rows, selected line field + accent tick, first
   column at +12 px, footer with the honest
   not-a-rendered-page note.
4. **Selftest fixture:** a minimal PDF written
   in-tree by the selftest (header + 2 pages +
   content streams carrying `(Hello dracOS)` and
   `(Page two \(with parens\))` + one `/FlateDecode`
   stream carrying no extractable text). The
   fixture needs only the markers the parser looks
   for — exact xref offsets are not required.
   Frames: list + scrolled (selection moved down
   several lines).
5. **Lib tests ≥ 12:** page count 2 (not 3 —
   `/Pages` must not count) / extracts "Hello
   dracOS" / paren escape round-trips / octal
   escape decodes / compressed stream counted, its
   text absent / missing header error / empty
   document 0 pages / keys move + clamp incl.
   PageDown ±10 / render draws the header + lines
   + footer.

### M6 step 1b (next run)

Screenshot/Recorder (`dracshot-gui`, M6e) + Media
Player (`dracmedia-gui`, M6f) + PDF Viewer
(`dracpdf-gui`, M6g) skeletons, following the M6
step-1 common pattern: build the three crates on
the VPS in a named screen session (`-j2` max); lib
≥ 12 per crate; `cargo fmt` clean; `--selftest`
writing 2 PNGs per app, pixel-verified + visually
inspected (local md5s = VPS files);
`SHOT-` / `MEDIA-` / `PDF-SELFTEST-OK` after explicit
`cargo build`; `--live` honestly refuses in all
three binaries (exit 2, "M6 step 2, not implemented
yet"); regression is the three new crates only
(`dracdesk` / `dracwm` untouched, no live regression
owed); STATUS.md + commit (real numbers, commit
hash), local commit, no remote, no push; sync the
tree to the VPS at the end of the run's work.

### M6 step 2 (later run)

Live xdg-shell clients for all seven apps +
`dracwm --cal-test` / `--contacts-test` /
`--clip-test` / `--font-test` / `--shot-test` /
`--media-test` / `--pdf-test`, mirroring the M2–M5
step-2 pattern (fresh shm buffer per paint, xkbcommon
keymap, `*-READY` / `*-KEY-RECEIVED` / `*-STATE` /
`*-CLOSED` / `*-EXIT` markers, state proofs, 3 s
paint-lag settle, frame validation, regression over
the earlier live tests).

DONE 2026-12-02 (M6 COMPLETE): all seven live clients +
seven `dracwm --*-test` modes, build 0, tests 158/0
(lib 117 + live-key 27 + dracwm 14), fmt 0, 7 selftests
OK, 7 live SESSION-TEST-OK with STATE proofs,
regression 11/11, 7 live frames md5-verified + visually
inspected. Key sequences: cal Down+`t`, contacts Down+`d`,
clip Down+`c`, font `v`+Down+`v` (client starts in
charmap), shot Down+`c`, media Down+`p`, pdf Down+End.
Pointer clicks NOT wired in any of the seven (same class
as M2–M5); font charmap cell movement proven by frame
only; cal today-assertion uses UTC date math copied into
`session.rs`.

NEW debt (M6 step 1): add/delete actions that need a
text-entry flow or a confirmation step are GUI stubs
(the model writes are real); clipboard copy needs the
wl_data_device write path; the font viewer shows the
file stem as the family name until the name table is
parsed; the calendar has no week-number column and no
recurring events (both later work).

## 5. Debt carried into Phase 13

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
  clock UTC only (closed by M5 step 1b — local time via `dractime`
  whenever a zone is configured; UTC fallback when no tzdata is
  present, which is still the guest's state: no sysroot ships
  zoneinfo yet, so shipping tzdata is M7 gate work); app grid
  sorts by file name;
  no real `/usr/share/dracos/applications` installed anywhere yet;
  launcher is a fullscreen layer surface; panel clock never
  repaints live; reopening the launcher needs a compositor
  keybinding or `dracinit ctl` trigger that does not exist yet;
  pointer input to the shell is unimplemented; `DESK_PANEL_HEIGHT`
  (48) duplicated between dracdesk and dracwm; notification centre
  has no producer yet (persistence closed by M5 step 1b — the
  `dracnotify` daemon + on-disk store; the producer itself is
  still later work); QS toggling NOT implemented;
  Bluetooth is a stub by design; side panel geometry fixed
  (880,56,384x400), overflows at 1024x768 guest width; QS clock in
  the fixture frame reads 12:00 while the notifications frame reads
  the live clock (cosmetic); opening a side panel hides the
  launcher.
- NEW debt (M1): tile corners are square, not the plan §8 10–12 px
  rounded corners — rounded tile rendering is a later polish item.
  Icons are two-shade glyphs by design (D3); multi-colour icons
  would need a third shade in `IconDef` and are not planned.
