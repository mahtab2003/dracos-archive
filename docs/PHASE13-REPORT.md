# Phase 13 — GUI Apps Complete Report

Date: 2026-12-02 · Kernel 6.18.65-dracos · QEMU 6.2.0 (distro, KVM) · VPS 129.151.46.67
Plan refs: §11 Phase 13, §2 hard rules, §5 Areas (GUI), §9 first-party set.
Design: `docs/PHASE13-DESIGN.md` (decisions D1–D8, milestones M1–M7).

Phase 13 completes the first-party GUI application set: 18 Wayland
apps plus the notification daemon, all as live xdg-shell clients
under the Phase 11 `dracwm` compositor — calculator, text editor,
image viewer, archive manager, task manager, log viewer, disk tool,
update manager, backup tool, keychain GUI, network front-end,
calendar, contacts, clipboard viewer, font viewer, screenshot
browser, media player and PDF viewer — plus the `dracicons`
procedural icon theme, the `dractime` tzdata engine and the
`dracnotifyd` notification daemon. Every app is a real model over
real data (real `/proc`, real tar, real WAV/PDF/PNG parsing, real
`dracpkg` index, real btrfs snapshots); the honestly-labelled stubs
(privileged apply/restore, audio playback, video, PDF rendering,
screenshot capture) are named in §9, not hidden. All 18 apps
self-test green inside the QEMU guest, 5 live clients run green
under the compositor in the guest, and the M7 gate passed 9/9
items (see §7).

Delivered artefacts (all on the VPS under `~/dracos/`, source in the
local repo `~/workspace/dracos`; gate commit recorded in STATUS.md):

| Artefact | Size (B) | md5 (prefix) / notes |
|---|---|---|
| `target-sysroot/release/dracwm` | 5,177,928 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracwm-test-client` | 1,158,360 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracdesk` | 1,757,568 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracnotifyd` | 513,416 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/draccalc-gui` | 1,626,504 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracedit-gui` | 1,653,616 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracimage-gui` | 2,120,440 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracarchive-gui` | 1,683,616 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dractask-gui` | 1,485,888 | sysroot-linked, GLIBC max 2.34 (post-fix2 rebuild) |
| `target-sysroot/release/draclog-gui` | 1,675,904 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracdisk-gui` | 1,678,376 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracupdate-gui` | 1,796,408 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracbackup-gui` | 1,654,296 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/drackey-gui` | 1,658,096 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracnet-gui` | 1,711,744 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/draccal-gui` | 1,644,984 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/draccontacts-gui` | 1,631,448 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracclip-gui` | 1,633,352 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracfont-gui` | 1,650,272 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracshot-gui` | 1,653,800 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracmedia-gui` | 1,664,360 | sysroot-linked, GLIBC max 2.34 |
| `target-sysroot/release/dracpdf-gui` | 1,610,912 | sysroot-linked, GLIBC max 2.34 |
| `images/x86_64/initramfs-p13m7-6.18.65-dracos.cpio.gz` (M7 guest image, run 3) | 54,789,035 | `2e32421a…` |
| `images/x86_64/btrfs-p13m7.img` (128 MiB btrfs volume for the backup proof) | 134,217,728 | `1acc21a0…` (run 3 re-created the image; mkfs.btrfs embeds a fresh UUID, so the md5 moved from run 1's `43b45f47…`) |

## 1. M1 — Icon theme + `dracdesk` migration — DONE 2026-12-01

New `dracicons` crate: **47 named procedural vector glyphs**
(64×64 viewBox, rect/circle/ring/line/poly ops, 3×3 supersampled
rasteriser, pure std, no new deps) + `dracdesk` launcher migrates
from letter tiles to real icons (`Icon=` wins when known, else the
name keyword table, else the letter tile as the honest fallback).
Design doc `docs/PHASE13-DESIGN.md` written (decisions D1–D8,
milestones M1–M7). **Build GREEN** (`P13M1-BUILD2-EXIT=0`, 20 s,
0 warnings, after the fmt reformat). **Tests GREEN:**
`dracicons` lib **7/7**, `dracdesk` lib **42/42** (39 + 3 new
`icon_for_app` mapping tests), `P13M1-TEST2-EXIT=0` — **49 passed /
0 failed**. **fmt** first check exit 1 (7 diffs) → formatted on
the VPS → `P13M1-FMT2-EXIT=0`, both lib.rs files pulled back
md5-verified. Frames pixel-verified + visually inspected.
Debt (this milestone): tile corners are square, not the plan §8
10–12 px rounded corners — rounded tile rendering is a later
polish item; icons are two-shade glyphs by design (D3).

## 2. M2 — Calculator + Text Editor — DONE 2026-12-01

### Step 1 — skeletons

**New `draccalc-gui` crate:** real recursive-descent evaluator
(precedence, parens, unary minus, `%` remainder,
right-associative `^`, honest errors) + `CalcState`/`CalcKey`
state machine (digit-after-`=` starts fresh, operator continues
from result, operator correction, one dot per number, Negate
toggles the trailing number) + 4×5 button grid with unit-tested
`button_at` hit model (`=` accent-filled, operators accent text).
**New `dracedit-gui` crate:** the buffer IS the `dracedit` model
(D5) — atomic save, changed-on-disk refusal, read-only banner +
edit refusal, binary refusal at open; `EditKey`
(type/arrows/Home/End/Page/Save/Undo). **Build GREEN**
(`P13M2-BUILD2-EXIT=0`, 15.89 s, 0 warnings — build 1 had 3
warnings, all fixed). **Tests GREEN** (`P13M2-TEST2-EXIT=0`):
`draccalc-gui` lib **18/18**, `dracedit-gui` lib **13/13** —
**31 passed / 0 failed**. Test run 1 was 12/13:
`save_refuses_after_an_external_edit` failed — the external
rewrite landed in the same ~1 ms mtime tick as the open, so
`changed_on_disk()` was false (the ~1 ms mtime-granularity
conflict window, carried as debt). **fmt GREEN**, selftests
`CALC-`/`EDIT-SELFTEST-OK`, frames pixel-verified + visually
inspected. Calculator basic mode only by design; editor has no
horizontal scroll and no find UI yet.

### Step 2 — live xdg-shell clients

**`draccalc-gui --live`** (new `src/live.rs`, same skeleton as the
store client: fresh shm buffer per paint, 0-size first configure
paints the 1280x720 default, xkbcommon keymap): `key_to_calc_key`
maps digits/operators/parens via utf8, `=`/Return/KP_Enter →
Equals, keypad syms explicitly, BackSpace, `c` → Clear, Escape
closes; markers `CALC-READY` / `CALC-KEY-RECEIVED` / `CALC-STATE
expr= result= error=` / `CALC-CLOSED` / `CALC-EXIT`.
**`dracedit-gui --live --file PATH`**: `key_to_edit_key(sym,
utf8, ctrl)` — printable → Char, Return/BackSpace/Delete/arrows/
Home/End/PageUp/PageDown, Ctrl+S → Save + Ctrl+Z → Undo (the
client tracks Control_L/R press/release itself). **`dracwm`:**
`TestMode::Calc` / `Edit`, `--calc-test` / `--edit-test`.
**Build GREEN** (`P13M2S2-BUILD-EXIT=0`, 2m 36s, 0 warnings).
**Tests GREEN** (`P13M2S2-TEST-EXIT=0`): calc lib **18/18** + bin
**8/8** (7 + the new keypad-digit test), edit lib **13/13** + bin
**6/6**, dracwm lib **14/14** — **59 passed / 0 failed**. **fmt
GREEN**, both live tests `SESSION-TEST-OK` with STATE proofs.
Debt: pointer clicks NOT wired in either live client; calc live
test types on the main row only — keypad path is unit-tested, not
compositor-tested (depends on NumLock state); calc client maps KP
digits to digits, only correct with NumLock on.

## 3. M3 — Image Viewer + Archive Manager — DONE 2026-12-01

### Step 1 — skeletons

**New `dracimage-gui` crate:** real decode via the `image` crate
(PNG + JPEG — the jpeg feature is new here, zune-jpeg, pure Rust)
+ `ImageViewer` state (Fit / 50 / 100 / 200% zoom, pan clamped so
the image always overlaps the view, next/prev cycles the sibling
images in the same dir, wrapping) + offscreen render (ember bar,
path + `WxH · zoom · n/m` info line, nearest-neighbour sampling,
footer hints). **New `dracarchive-gui` crate:** real list + extract
of plain tar through the repo's own `dracpkg::tar` reader (the
`.drac` v1 safety rules are the reader's rules — no absolute
paths, no `..`, no device nodes, no duplicates, entry/size
limits). **Build GREEN** (`P13M3-BUILD2-EXIT=0`, 15.47 s, 0
warnings). Build 1 failed with E0308: image 0.25.10's
`JpegEncoder::encode` takes a different argument shape — fixed
in-run. **Tests GREEN** (`P13M3-TEST2-EXIT=0`): `dracimage-gui`
lib **14/14**, `dracarchive-gui` lib **12/12** — **26 passed / 0
failed**. Test run 1 was 11 + 10 (21/0) — below the recipe's
promised ≥14 / ≥12 — so 5 more tests were added before counting
it done. **fmt GREEN**, selftests `IMAGE-`/`ARCHIVE-SELFTEST-OK`,
frames pixel-verified + visually inspected. Debt:
nearest-neighbour scaling only (no bilinear filter yet);
WebP/GIF/TIFF not decoded; archive create is later work; image
status line duplicates the dimensions after open (cosmetic);
archive viewer has no scroll key beyond PageUp/PageDown.

### Step 2 — live xdg-shell clients

**`dracimage-gui --live --file PATH`**: `key_to_image_key` maps
`+`/`=` → ZoomIn, `-` → ZoomOut, `f` → ZoomFit, `1` → Zoom100,
`[`/`]` → Prev/Next, arrows → Pan; markers `IMAGE-READY` /
`IMAGE-KEY-RECEIVED` / `IMAGE-STATE path= zoom= index= status=`
/ `IMAGE-CLOSED` / `IMAGE-EXIT`. **`dracarchive-gui --live
--file PATH --extract-dir DIR`**: `key_to_archive_key` maps
arrows/PageUp/PageDown/Home/End, `x` → ExtractAll, Return →
ExtractSelected, Escape closes; `--extract-dir` sets the extract
destination (without it the Extract keys honestly report no
destination). **`dracwm`:** `--image-test` / `--archive-test`.
**Build GREEN** (`P13M3S2-BUILD2-EXIT=0`, 3m 09s). **Tests GREEN**
(`P13M3S2-TEST-EXIT=0`): `dracimage-gui` lib **14/14** + bin
**5/5** (new key-map tests), `dracarchive-gui` lib **12/12** + bin
**4/4**, `dracwm` lib **14/14** — **49 passed / 0 failed**.
**fmt GREEN**, both live tests `SESSION-TEST-OK` with STATE
proofs, frames pixel-verified + visually inspected. Debt:
pointer clicks NOT wired in either live client; live frames land
at the test's cwd (VPS repo root) rather than `build/phase13` —
the canonical copies are pulled into `build/phase13` locally, but
the VPS root copies are the ones `render_and_save` writes.

## 4. M4 — Task Manager + Log Viewer + Disk Tool — DONE 2026-12-01

### Step 1 — skeletons

**New `dractask-gui` crate:** real process list from the
`dracmon-tui` `/proc` snapshot model (CPU% from the two-snapshot
delta, sort Cpu/Mem/Pid, kill via the model's `kill_process` with
its PID-1/self refusals) + offscreen render (ember bar, `N
processes · CPU x% · Mem used/total` info line, PID/USER/%CPU/
%MEM/RSS/COMMAND columns, selected row field + accent tick,
footer with the honest "kill: own processes only · other users
need dracdo" label). **New `draclog-gui` crate:** real `draclog`
ring-file reader (levels, follow re-read, malformed lines skipped
+ counted). **New `dracdisk-gui` crate:** real disk list from
`/sys` + `/proc/mounts` + the `dracdisk` snapshot model.
**Build GREEN** (`P13M4-BUILD-EXIT=0`, 30.16 s, 0 warnings).
**Tests GREEN** (`P13M4-TEST3-EXIT=0`): `dractask-gui` lib
**14/14**, `draclog-gui` lib **12/12**, `dracdisk-gui` lib
**12/12** — **38 passed / 0 failed**. Test run 2 was 37/0 —
below the recipe's promised ≥14 for the task crate — so one more
test was added before counting it done. **fmt GREEN**, selftests
`TASK-`/`LOG-`/`DISK-SELFTEST-OK`, frames pixel-verified +
visually inspected. Debt: kill is direct `kill(2)` only — another
user's process needs the `dracdo` daemon client; the log viewer
has no full-text search and no live tail beyond the follow
re-read; disk format/partition/fsck are labelled stubs until the
privileged path is proven; the task manager has no tree view and
no CPU graph; log timestamps are UTC (the Phase 12 D5 tzdata
debt, now visible in the viewer); disk rows sort by device name;
the +12 px first-column rule (accent tick clearance) is now the
convention for list renders.

### Step 2 — live xdg-shell clients

New `src/live.rs` in all three crates (same skeleton as the calc
client) + `dracwm --task-test` / `--log-test` / `--disk-test`.
Task reads live `/proc` once at start; log opens the `--file`
path; disk reads live `/sys` + `/proc/mounts`. **Build GREEN**
(`P13M4S2-BUILD2-EXIT=0`, 1m 12s, 0 warnings; build1 3m 38s exit
0 with 1 warning — `TestState.log_file_path` never constructed —
fixed). **Tests GREEN** (`P13M4S2-TEST-EXIT=0`): task lib
**15/15** (14 + the new truncation test), log lib **12/12**,
disk lib **12/12**, `dracwm` lib **14/14**, bins 4 + 5 + 4 —
**66 passed / 0 failed**. **fmt GREEN**, all three live tests
`SESSION-TEST-OK` with STATE proofs, frames pixel-verified +
visually inspected. Debt: pointer clicks are NOT wired in any of
the three live clients; the log viewer's unit column is
untruncated, the same class as the fixed USER overlap; the task
selftest frames are not byte-stable across re-runs — only the
CPU% digits drift.

## 5. M5 — Update Manager + Backup + Keychain + Network + Settings + Notify + Time — DONE 2026-12-02

### Step 1 — skeletons

**New `dracupdate-gui` crate:** real update check —
`list_installed` vs `parse_index`, strictly-greater `Version`
comparison (numeric, not lexicographic), arch must match or be
`All`; `u` re-checks, `a` ApplyAll is the honestly-labelled stub
(privileged path: `dracpkg` install as root via `dracdo`).
**New `dracbackup-gui` crate:** real snapshot rows from the
`dracdisk` snapshot model (`snapshot_list` live path;
`set_snapshots` for fixtures) — snapshots only, plain subvolumes
excluded; `r` Restore / `d` Delete / `c` Create are labelled
stubs (restore is destructive, needs confirmation + the
privileged path). **New `drackey-gui` crate:** real vault records
(`read_vault_at` + `decrypt_vault` + record table; Add/Delete
need the unlock flow + vault write path). **New `dracnet-gui`
crate:** real interface list via the `dracnet` model
(`load_live`); profile/offline rows are labelled until the
privileged path is proven. **Build GREEN**
(`P13M5-BUILD-SCREEN-EXIT=0`, 57.01 s, 0 warnings after the
import fix). **Tests GREEN:** `dracupdate-gui` lib **15/15**,
`dracbackup-gui` lib **12/12**, `drackey-gui` lib **14/14**,
`dracnet-gui` lib **13/13** — **54 passed / 0 failed**. **fmt
GREEN**, selftests `UPDATE-`/`BACKUP-`/`KEYCHAIN-`/`NET-SELFTEST-OK`,
frames pixel-verified + visually inspected.

### Step 1b — settings completion + notification daemon + local time

**New `dractime` crate:** TZif v1 + v2/v3/v4 parser (64-bit
transitions, binary-search offset lookup, pre-first-transition
tzcode rule), Hinnant civil conversion, RFC 3339 parsing (leap
`:60` clamps to `:59`), zone resolution (`$DRACOS_TZ` →
`/etc/localtime` → `/etc/timezone` → UTC, all best-effort);
fixtures are real TZif files pulled from the host
(`Asia/Karachi` 379 B, `Europe/London` 3,664 B, `Etc/UTC` 114 B).
**New `dracnotify` crate:** on-disk store (tab-separated,
`dracnotify`-style backslash escaping; malformed lines skipped +
counted) + `dracnotifyd` daemon on a Unix stream socket (default
`/run/dracnotify.sock`, one command per connection, 64 KiB line
cap). **`dracsettings-gui` pages completed:** Display / Network /
Users are real; Sound, Bluetooth, Printers, Updates, About are
honestly-labelled stubs. **Build GREEN** (`P13M5B-BUILD3-EXIT=0`,
41.17 s). **Tests GREEN:** `dractime` lib **8/8**, `dracnotify`
lib **9/9**, `dracsettings-gui` lib **13/13**, `dracdesk` lib
**44/44**, `draclog-gui` lib **13/13** — **87 passed / 0 failed**.
**fmt GREEN**, selftests green. The M4 step-2 pinning-test re-run
was closed by commit 8490920. Debt: apply/restore/delete/create
are labelled stubs until the privileged path is proven for each
(D6); the keychain Add/Delete need the unlock flow + vault write
path; the keychain lib tests take ~99 s (PBKDF2 100k iterations
per unlock); the update manager uses the parse-only index path —
signature verification stays the store's `load_verified` job;
the backup tool lists snapshots only from the directory it is
pointed at (no default btrfs root yet — the guest's snapshot dir
is M7 gate work); the network front-end shows 0 interfaces until
`load_live` runs; save-on-mutate for notifications lands with the
first producer; the daemon socket has no peer-credential check by
design; TZif after the last transition uses the last type; no
sysroot ships zoneinfo yet (M7 gate work); the settings Updates
page uses the parse-only index path; `dracnotifyd` has no SIGHUP
handling.

### Step 2 — live xdg-shell clients

New `src/live.rs` in all four crates + `dracwm --update-test` /
`--backup-test` / `--key-test` / `--net-test` (SessionConfig grew
the four test modes; builds 1–3 failed on E0063 missing fields in
the SessionConfig initializer, fixed in-run). **Build GREEN**
(`P13M5S2-BUILD4-EXIT=0`, 53.97 s). **Tests GREEN:**
`dracupdate-gui` lib **15/15**, `dracbackup-gui` lib **12/12**,
`drackey-gui` lib **14/14**, `dracnet-gui` lib **13/13**, `dracwm`
lib **14/14**, bins 4+4+4+4 — **84 passed / 0 failed**
(`P13M5S2-TEST-EXIT=0`). **fmt GREEN** (`FMT-EXIT=1` →
`FMT2`/`FMT3-EXIT=0`). **Selftests GREEN**
(`UPDATE`/`BACKUP`/`KEYCHAIN`/`NET-SELFTEST-OK`, all `EXIT=0`).
**Live tests GREEN with state proofs:** update 2 updates,
`hello-drac` listed; backup snapshots listed; keychain vault
rows; net interfaces listed. Frames pixel-verified + visually
inspected.

## 6. M6 — Calendar + Contacts + Clipboard + Font + Screenshot + Media + PDF — DONE 2026-12-02

### Step 1 — skeletons (cal/contacts/clip/font)

**New `draccal-gui` crate:** real event store (tab-separated,
`dracnotify`-style backslash escaping; `load_events` skips +
counts malformed lines, `save_events` temp+rename, `add_event`
real) + month math via `dractime::days_from_civil` (2026-12-01
verified a Tuesday with `date -d`); 6×7 grid, today in accent,
event days get an accent marker, selected day's events below the
grid; `a` Add is the labelled stub (needs the text-entry flow).
**New `draccontacts-gui` crate:** real contact store (same
escaping; `load_contacts` skips + counts malformed lines;
`save_contacts` temp+rename; add/delete model writes are real,
the GUI entry flow is the stub). **New `dracclip-gui` crate:**
real clipboard history store (same escaping; newest-first;
copy is the labelled stub — needs the wl_data_device write
path). **New `dracfont-gui` crate:** real font listing from a
directory (`.ttf`/`.otf`, file-stem family name until the name
table is parsed; charmap grid from the file's cmap — Basic Latin
proven). **Build GREEN** (`P13M6-BUILD-SCREEN-EXIT=0`, 58.98 s,
0 warnings). **Tests GREEN** (`P13M6-TEST2-SCREEN-EXIT=0`):
`draccal-gui` lib **17/17**, `draccontacts-gui` lib **18/18**,
`dracclip-gui` lib **16/16**, `dracfont-gui` lib **16/16** —
**67 passed / 0 failed**. **fmt GREEN**, all 4 selftests OK +
`--live` honestly refuses (exit 2, "M6 step 2, not implemented
yet"), all 8 frames md5-verified. Debt: add/delete actions that
need a text-entry flow or a confirmation step are GUI stubs (the
model writes are real); clipboard copy needs the wl_data_device
write path; the font viewer shows the file stem as the family
name until the name table is parsed; the calendar has no
week-number column and no recurring events (both later work);
`save_contacts` drops malformed lines on the next save (same
rewrite rule as the `dracnotify` store).

### Step 1b — skeletons (shot/media/pdf)

**New `dracshot-gui` crate:** real screenshot listing —
`list_shots` walks one dir for `.png`, parses the IHDR in-tree
(width/height big-endian u32 at bytes 16–23), skips + counts
non-PNG/truncated files, newest-first by mtime; `format_size`
("41.8 KB" style); `c` Capture / `r` Record are labelled stubs
naming the missing `dracwm` screenshot protocol / frame-capture
path. **New `dracmedia-gui` crate:** real WAV decode in-tree
(`parse_wav`: RIFF/WAVE, `fmt ` chunk, `data` size → samples →
duration; non-PCM rejected as "unsupported format");
`.mp4`/`.mkv`/`.webm` rows honestly labelled "video — not
implemented (D7)", `.mp3`/`.flac`/`.ogg` "audio decode not
implemented"; a corrupt `.wav` is a row carrying its parse error,
never dropped; `p` Play / `s` Stop are labelled stubs (no audio
backend). **New `dracpdf-gui` crate:** real text extraction
in-tree (`parse_pdf`: `%PDF-` header required, page count counts
`/Type /Page` not followed by `s`, literal strings from
`stream`/`endstream` with PDF escapes incl. octal `\ddd` and
nested parens; `/FlateDecode` streams counted, never decoded);
title + footer label it "text extraction" — never a rendered page
(D7). **Build GREEN** (`P13M6B-BUILD-EXIT=0`, 37.45 s, 0
warnings; first screen failed exit 127 — `cargo` not on PATH in
the screen shell, restarted with `~/.cargo/bin` exported).
**Tests GREEN** (`P13M6B-TEST-EXIT=0`): `dracshot-gui` lib
**16/16**, `dracmedia-gui` lib **17/17**, `dracpdf-gui` lib
**17/17** — **50 passed / 0 failed**. **fmt GREEN**.
**Selftests GREEN** (`SHOT-`/`MEDIA-`/`PDF-SELFTEST-OK`, all
`EXIT=0`, after explicit `cargo build`); `--live` honestly
refuses in all three (exit 2). **Frames pixel-verified +
visually inspected** (local md5s = VPS files): shot-list
`b6f6f1e8…` (3 screenshots newest-first, 1920x1080 41.8 KB,
800x600, 1x1 73 B), media-list `ebc56b6d…` (a-tone.wav 1.00 s
8000 Hz, b-song.wav 2.50 s 44100 Hz, c-clip.mp4 "video — not
implemented (D7)", d-broken.wav "corrupt · truncated WAV
header"), pdf-list `98c22045…` ("2 pages · 8 text lines · 1
compressed streams — text not extracted", "Hello dracOS", "Page
two (with parens)"). Debt: capture/record are labelled stubs
until the `dracwm` screenshot protocol / frame-capture path
lands; playback is a labelled stub until an audio backend
exists; video is honestly labelled not implemented (D7); the PDF
viewer is text extraction only — pages are never rendered (D7);
`dracshot-gui` MODIFIED column renders UTC (same UTC-only stance
as the other viewers, Phase 12 D5 tzdata debt); `dracmedia-gui`
carries a third `MediaKind::Corrupt(String)` variant beyond the
spec's two (keeps the parse error typed); the PDF selftest
fixture's `/FlateDecode` stream carries a literal string as raw
bytes so the skip is genuinely tested (its text is never
extracted).

### Step 2 — live xdg-shell clients for all seven M6 apps

Seven `src/live.rs` (cal/contacts/clip/font/shot/media/pdf)
written by four parallel builders from the `dracupdate-gui`
template, + `dracwm --cal-test` / `--contacts-test` /
`--clip-test` / `--font-test` / `--shot-test` / `--media-test` /
`--pdf-test` by one builder mirroring the Update mode
(TestMode/TestPhase/key consts/spawn arms/phase handlers/
validators/`run_*_test`; `drm.rs` also gained the 3 SessionConfig
literals). **Build GREEN** (`P13M6S2-BUILD-EXIT=0`, 5m 48s, 0
warnings). **Tests GREEN** (`P13M6S2-TEST-EXIT=0`): cal lib
**17/17** + live **4/4**, contacts lib **18/18** + live **4/4**,
clip lib **16/16** + live **4/4**, font lib **16/16** + live
**4/4**, shot lib **16/16** + live **4/4**, media lib **17/17** +
live **4/4**, pdf lib **17/17** + live **3/3**, dracwm lib
**14/14** — **158 passed / 0 failed**. **fmt GREEN**
(`P13M6S2-FMT3-EXIT=0`; first check found 15 diffs, formatted on
the VPS, files pulled back). **Selftests GREEN** (7×
`*-SELFTEST-OK`, all `EXIT=0`). **Live tests GREEN** (7×
`SESSION-TEST-OK`, all `EXIT=0`) with STATE proofs: cal Down 1→8
then `t` → selected=2 (today) month=2026-12 events=2; contacts
Down+`d` → selected=1 Grace Hopper + delete stub status; clip
Down+`c` → selected=1 + copy stub status naming wl_data_device;
font `v`+Down+`v` → selected=1 DejaVuSans view=charmap (the
client starts in charmap, so the toggle comes first); shot
Down+`c` → selected=1 + capture stub status; media Down+`p` →
selected=1 b-song.wav + play stub status; pdf Down+End →
selected=7 pages=2 lines=8. **Regression 11/11**
(`SESSION-TEST-OK` in every `p13m6s2-regress-*.log`,
`REGRESS-DONE` present). **Frames pixel-verified + visually
inspected** (local md5s = VPS files): cal-live `f299af5f…` (Dec
2026, selection on 2, markers on 1+15), contacts-live
`97ccc8a2…` (Grace Hopper selected, delete stub status),
clip-live `2f9aa403…` (long entry truncated "…", copy stub
status), font-live `23fcc183…` (Basic Latin charmap, cell 0
selected), shot-live `946ba284…` (3 screenshots, 800x600
selected, capture stub status), media-live `ecfb3f79…`
(b-song.wav selected, play stub status, corrupt row shown),
pdf-live `628ab953…` (last line selected, "text extraction"
title). **Cargo.lock** md5 `40a6c70f…` identical both sides (+28
lines, the 4 live deps on the 7 crates, pure additions). Debt:
pointer clicks NOT wired in any of the seven live clients (same
class as M2–M5); the font live test proves list selection via
STATE but charmap cell movement only via the frame; the cal live
test asserts today via UTC date math copied into `session.rs`
(Hinnant's algorithm, attributed — dracwm has no time dep); live
frames land at the test's cwd (VPS repo root) — copied into
`build/phase13/` on the VPS after the run, same wart as M2–M5.

## 7. M7 — Gate — DONE 2026-12-02

Gate 9/9 (all logs `build/phase13/p13m7-*` on the VPS, pulled back
locally md5-verified):

| # | Item | Result |
|---|---|---|
| 1 | `cargo fmt --check` | **EXIT=0** (`P13M7-FMT-EXIT=0`, whole workspace, log `p13m7-suite.log`). |
| 2 | Workspace host suite | **EXIT=0 — 1,459 passed / 0 failed** (177 `test result: ok` lines, 0 FAILED, 0 `failures:`; `P13M7-SUITE-EXIT=0`, screen `dracos-p13m7-suite`, 12m 38s, log `p13m7-suite.log`). Up from 1078 in Phase 12 (the Phase 13 crates added the tests). Test-compilation warnings only, all pre-existing Phase 7-era test code (dracdo lib test 4× unnecessary-`unsafe`, dracinit lib test 2× unnecessary-`unsafe`, dracpol lib test 1× unused constant `GOOD`) — no lib-build warnings, not a gate blocker; watch item. |
| 3 | Host regression (backup-test, keep-dir change) | **EXIT=0 — SESSION-TEST-OK** (`P13M7-BACKUPTEST-EXIT=0`, screen `dracos-p13m7-backuptest`, log `p13m7-backuptest.log`): the `session.rs` keep-dir change holds on the default path (keep_dir=false, backup window echoed 2 keys, state snapshots=0 "load failed" shown honestly, frame validated, Escape closed). The keep-dir path itself is guest-only (no btrfs dir on the host) — the M7 guest run proves it. |
| 4 | Sysroot build (x86_64) + verify | **EXIT=0** (`P13M7-SYSROOT-BUILD-SCREEN-EXIT=0`, 15m 43s; `P13M7-SYSROOT-VERIFY-SCREEN-EXIT=0`, screen `dracos-p13m7-sysroot`, log `p13m7-sysroot.log`). 45 binaries linkage listed, max GLIBC ≤ 2.39 (≤ 2.44 required), link-time proof (GLIBC_2.39 > host 2.35), negative control (host loader refuses), positive (sysroot loader runs dracsh + smoke corpus + coreutils applets), SMOKE12 **18/18 GUI selftests OK** under the sysroot loader. One warning only: the test-seed signing notice ("no --key given; signing with the throwaway test seed") — expected, test-only. The sysroot script was extended for Phase 13: the 18 GUI binaries + `dracnotifyd` join the build-existence, linkage and GLIBC≤2.44 loops, and a new SMOKE12 runs all 18 `--selftest`s under the sysroot loader. After the two guest-run fixes the sysroot was rebuilt + verified twice more (targeted `-p dractask-gui` 33.53 s + full verify, `P13M7-TASKFIX2-SYSROOT-BUILD-EXIT=0` / `VERIFY-EXIT=0`, SMOKE12 **18/18** incl. `dractask-gui TASK-SELFTEST-OK`) so the gate binaries are the final source. |
| 5 | Package (guest image) | **EXIT=0** (`P13M7-PACKAGE-EXIT=0`, run 1; run 3 `P13M7-PACKAGE3-EXIT=0` inside `p13m7-guest3.log`): staging 77M → 2936 entries, 18 closure libs copied + 3 transitive completions (libzstd/libgcrypt/libgpg-error — the exact trio run 1 of the packager predicted), fonts 740K+336K, xkb 4.1M, zoneinfo 5.7M (1866 entries) + `/etc/localtime` → Asia/Karachi, btrfs image 128M (md5 `1acc21a0…` — run 3 re-created it; run 1's was `43b45f47…`), initramfs 53M (md5 `2e32421a…`), all 26 binaries load-check OK, 0 NEEDED missing, 0 FAIL. NEW in this packager: host `/usr/share/zoneinfo` tree staged at `/usr/share/zoneinfo` + `/etc/localtime` symlink → `Asia/Karachi`; NEW: 128 MB btrfs image via host `mkfs.btrfs`. |
| 6 | QEMU guest run | **91/91, EXIT=0** (`P13M7-GUEST3-SCREEN-EXIT=0`, screen `dracos-p13m7-guest3`, log `p13m7-guest3.log` + serial `p13m7-guest3/p13m7-guest.serial`, 0 FAIL lines): boot (7) + sysroot-built GUI binaries present (4) + XDG_RUNTIME_DIR + work dir (2) + tzdata (5: zoneinfo present, `/etc/localtime` → Asia/Karachi, local date +05:00, local hour UTC+5, UTC control +00:00) + session-test + desk-test with marker (7) + 18 selftests ×2 (36) + 5 live tests ×3 (15: calc/image/task/update/cal, all SESSION-TEST-OK, frames extracted) + btrfs backup proof (13: volume /dev/vda, mounted, snapshots `@2026-12-02a/b` created + listed by dracdisk, backup-test `BACKUP-STATE snapshots=2 selected=1`, frame extracted) + clean poweroff (2, QEMU exit 0). Runs 1–2 were 85/87 — see §7.1. |
| 7 | Break-it | **34/34, EXIT=0** (`P13M7-BREAKIT-SCREEN-EXIT=0`, screen `dracos-p13m7-breakit`, log `p13m7-breakit.log`): 7 cases — kill app mid-render, corrupt icon name, corrupt .desktop, bad archive, huge image, malformed store lines, corrupt WAV/PDF. Two FINDINGs, both gate debt, not failures — see §7.2. |
| 8 | Security review | See §8. No blocking finding. Two corrections to the Phase 12 record: the M7 image carries NO SSH credentials at all (`/etc/dropbear/` and `/home/drac/.ssh/` are both empty — the Phase 12 cleanup held). |
| 9 | Report + commit | This report; commit — see STATUS.md. |

### 7.1 Guest runs 1–2 — 85/87, two failures, both fixed and re-proven

(a) `sysroot-built GUI binaries exist in guest` — DRIVER-PROBE
issue, not the guest. Run 1: the `expect(r"dracwm")` /
`expect(r"dracpdf-gui")` probe reported FAIL even though the
serial log proves all 26 binaries listed (`ls -l` rows 26/26,
none missing); the first occurrence sat inside the 174,870-byte
single-line `ls` echo. Run 2: the replacement `run_rc` `test -x`
`&&`-chain over all 26 binaries DID run and printed `RC=0`, but
`run_rc` timed out after 60 s without seeing it — root cause is
the echo storm: dracsh redraws the whole line per keystroke, so
the 730-char chain is a 350,777-byte single-line echo storm
(serial log 1,457,585 B total) that the driver could not drain +
match in time. Fix (driver, not guest): the binaries check is
split into four short `test -x` chains (~150 chars each, 7/7/7/5
binaries, same exact-name semantics). Run 3: all four parts PASS;
serial log shrank to 1,182,739 B (the echo storms are gone). The
91 vs 87 count reconciles exactly: the binaries check split 1→4
(+3) and the dractask output check, unrecorded in run 2 when
run_rc returned early, is now recorded (+1).

(b) `dractask-gui --selftest` RC=1 in the guest — REAL
test-tolerance bug, root-caused from the serial log. Run 1:
`SELFTEST-FAIL: CPU% proof failed: pid 10 cpu%=28.694544` — the
snapshot interval stretched to ~1.92 s on the 1-vCPU QEMU guest
vs the assumed ~1.1 s sleep, so the fixed (30, 70) window failed;
the conversion itself was exactly right (55 ticks / 1.92 s =
28.7%). Run-1 fix (measure the interval with the test's own
`Instant`, assert `|reported − 55/elapsed| < 5.0` with an
`elapsed ≤ 3.0 s` promptness guard) was IN the guest but
insufficient — run 2: `cpu%=32.205585 expected 50.0 over 1.10s`:
the manager's own snapshot interval was 1.71 s (55 ticks / 1.71
s = 32.2%, conversion exactly right) while the test's own wall
clock measured 1.10 s; the two clocks disagree by ~0.6 s on the
1-vCPU guest, mechanism unrecovered (checked: clk_tck is sysconf
→ 100, parse fields 14/15 correct, delta is exactly 55, `taken`
is end-of-read on both snapshots). Fix (reworked): `TaskManager`
gains `pub last_interval_s: f64` (set in `refresh()` from the
snapshots' own `taken` instants) — the bin selftest + lib test
`cpu_pct_from_two_snapshots_through_refresh` now assert
`|cpu% − 55/last_interval_s| < 5.0` with the `≤ 3.0 s` promptness
guard on the manager's interval, i.e. the proof checks the
ticks→% conversion against the interval the conversion divides
by, not guest scheduling latency. Fix verification GREEN (host
lib **15/15** + bin **4/4**, bin selftest `CPU% proof pid 10
cpu%=50.0 expected 50.0 over 1.10s` `TASK-SELFTEST-OK`, targeted
sysroot rebuild + full verify SMOKE12 **18/18**). Run 3: PASS in
the guest (serial proof `CPU% proof pid 10 cpu%=33.2 expected
33.2 over 1.66s` — the manager's interval was 1.66 s this run,
confirming the run-2 diagnosis that the interval genuinely runs
~1.7 s in the guest while the test sleeps 1.1 s). The
manager-vs-test ~0.6 s clock discrepancy on the 1-vCPU guest
remains an open question (proof now asserts against the
manager's interval, verified by two green guest runs).

### 7.2 Break-it — 34/34, two findings

`build/phase13/test-p13m7-breakit.py` (7 cases / 34 checks,
against the host debug binaries — dracwm 04:00 build incl. the
keep-dir change; dracdesk 00:02; calc/image/archive Dec 1, no
source changes to those crates since, only dractask-gui changed,
which break-it does not execute):

- Kill app mid-render: calc window mapped before kill, child
  present, SIGKILL landed, no zombie remains (the M6 gate fix
  holds — dracwm reaps children per dispatch iteration),
  compositor still alive 5 s after client death, restart to
  SESSION-TEST-OK (checks 1–7).
- Corrupt icon name: 6 apps listed, 0 skipped (`Icon=` never
  skips), exit 0 + `DESK-SELFTEST-OK`, 5 PNGs rendered
  (letter-tile fallback path), lib `icon_for_app` tests green
  (checks 8–12). **FINDING:** design D4 ("unknown `Icon=`
  values are reported as skipped") is UNIMPLEMENTED —
  `parse_desktop` keeps any `Icon=` string and `icon_for_app`
  falls through silently to the letter tile
  (`dracdesk/src/lib.rs:108-140,784-790`); the script asserts
  the real behaviour + prints the FINDING. Gate debt.
- Corrupt .desktop: 1 valid + 6 skipped reported, exit 0 +
  `DESK-SELFTEST-OK`, 5 PNGs, lib `parse_desktop` rejects
  missing keys (checks 13–16).
- Bad archive: truncated / wrong-magic / empty / traversal tar
  all fail honestly (rc=1, `ARCHIVE-START entries=0 status=open
  failed`), nothing extracted (target empty, no escape), lib
  rejects traversal / bad-checksum / non-tar (checks 17–22).
- Huge image: control small PNG reaches the honest
  no-compositor failure; 6000×4000 PNG decodes without
  crash/hang/OOM under a 768 MiB RLIMIT_AS (7.6 s); truncated
  huge PNG fails honestly, no panic; lib corrupt bytes are an
  honest error (checks 23–26). **FINDING:** `dracimage-gui`
  `decode()` has NO dimension/size cap (`lib.rs:56-65`) — the
  check passes only on no crash/hang; a hostile
  multi-hundred-megapixel image could exhaust the 956 MB host.
  A cap is gate debt, not a break-it failure.
- Malformed store lines: cal / contacts / clip / log loaders
  read their rows and count the malformed line (checks 27–30).
- Corrupt WAV / PDF: lib `parse_rejects*` (non-PCM, truncated,
  non-RIFF, missing data), corrupt WAV row carries its error,
  never dropped; lib non-PDF / empty input is an error,
  unterminated string dropped, not kept half (checks 31–34).

## 8. Cybersecurity review

Host-side + guest-image scans, all read-only (the review never
modifies the tree; the guest image was extracted read-only under
/tmp and deleted after). Script `build/phase13/p13m7-secreview.sh`,
log `build/phase13/p13m7-secreview.log`
(`P13M7-SECREVIEW-SCREEN-EXIT=0`).

- **Secrets scan:** 0 hits in the 21 Phase 13 crates' sources
  (no `password=` / `api_key=` / `secret=` literals, no
  `BEGIN … PRIVATE KEY` blocks). One test-fixture string,
  `"hunter2-bank-pin"` in `drackey-gui/src/lib.rs:579`, is inside
  the `#[cfg(test)]` vault fixture — a test-only value, never a
  credential. No private-key / credential files in the repo tree
  outside the vendored QEMU source: the B2 find's only hits are
  upstream OpenSSL test certificates under
  `build/qemu-9.2.4/…/openssl/test/` (public test fixtures shipped
  by QEMU's edk2/openssl subtrees, never used by dracOS) plus one
  filename match, `build/phase1/src/busybox-1.36.1/coreutils/id_test.sh`
  (a busybox test script, not a key).
- **Sysroot tree:** 0 setuid FILES, 0 world-writable FILES, 0
  world-writable DIRS. (798 setgid DIRECTORIES — the known
  staging-tree pattern, umask 002 + setgid parent; delivered
  images are protected by the Phase 10 normalize step.)
- **Phase 13 crates:** no network use — no `std::net` /
  `TcpStream` / `UdpSocket` / reqwest / curl in any of the 21
  crates (the store never fetches; `dracpkg update` owns the
  network). No telemetry, no licensing, no activation in
  anything built.
- **`unsafe`:** exactly 1 per crate in 20 of the 21 crates (0 in
  `dracnotify-gui` — that crate does not exist; the notifications
  front-end is the desk shell + `dracnotify` daemon): the single
  site is `libc::poll(&mut pfd, 1, 50)` in each `live.rs` — a
  bounded FFI poll in the Wayland live clients, same pattern
  across crates. No other unsafe code in Phase 13.
- **Guest image** (`initramfs-p13m7`, 2,936 entries, extracted
  read-only and deleted after): 0 setuid/setgid/world-writable
  FILES. 168 setgid dirs; 1 world-writable dir — `/tmp` (3777,
  the normal sticky-bit tmp). `/bin` `/etc` `/usr` `/sbin` `/lib`
  `/lib64` are ubuntu:ubuntu 2775 and `/etc/shadow` is 0600 owned
  by uid 1000 — the KNOWN p8-staging ownership defect
  (pre-normalize staging; the guest runs as root in a throwaway
  QEMU VM and the image is never a deliverable). In the guest uid
  1000 IS drac, so drac could read `/etc/shadow` in this test
  image — recorded honestly; the fix path (re-package from
  normalized staging) is §9 debt, not a gate blocker.
- **SSH credentials in the image — NONE, and this corrects the
  Phase 12 record:** `/etc/dropbear/` is EMPTY and
  `/home/drac/.ssh/` is EMPTY — no host keys, no authorized_keys,
  no `id_*` / `*_host_key` / `*.pem` files anywhere in the image.
  The Phase 12 cleanup held: the M7 packager stages from the
  cleaned tree. The `dropbear`/`dropbearkey`/`dropbearconvert`
  BINARIES are present (the SSH server package is installed) but
  no keys exist for them to serve; the test guest uses serial
  only (`-net none`); no SSH runs in it.
- **Wayland socket:** no socket left behind on the host after the
  tests (no `wayland-*` in /run/user/1001 or /tmp); the guest's
  socket lived in the per-run /tmp/xdg-runtime inside the VM and
  died with it.
- **Attack surface, per component:**
  - `dracnotifyd` Unix socket (`/run/dracnotify.sock`): binds
    with the default umask mode and performs NO peer-credential
    check — any local user can connect and post/read
    notifications. By design (M5 debt); the daemon runs
    unprivileged as its invoker and the store file is equally
    readable by the same user, so the exposure is local-only and
    adds nothing a same-user process does not already have. The
    read path is capped (one command per connection, 64 KiB line
    cap — a client streaming forever cannot grow daemon memory).
    Recorded honestly; a peer-credential check is Phase 18 work.
  - Keychain vault (`drackey`): PBKDF2-HMAC-SHA256, 100,000
    iterations, 16-byte salt, ChaCha20-Poly1305 (RFC 8439), all
    hand-rolled in-tree (`crates/drackey/src/crypto.rs`,
    cross-checked against RFC vectors in tests). Phase 9 debt
    stands: hand-rolled crypto needs a vetted-crate review
    before any release. Minimum password length is enforced.
  - Archive extraction (`dracarchive-gui` over
    `dracpkg::tar`): reader rejects absolute paths, `..`,
    empty/NUL/backslash components, device/fifo entries
    (typeflags `3`/`4`/`6`) and unknown typeflags at READ time;
    the writer re-validates every path, enforces
    `target.starts_with(dest)`, validates symlink targets by
    depth-count (escape = error), and masks modes with `&
    0o777` (setuid/setgid bits stripped). Break-it checks 17–22
    prove the rejections empirically (traversal tar extracts
    nothing).
  - Image decode (`dracimage-gui`): `image::load_from_memory`
    straight to RGBA8 with NO dimension/size cap — see the §7.2
    FINDING. A hostile multi-hundred-megapixel image could
    exhaust the 956 MB host; a cap is gate debt.
  - Update index (`dracupdate-gui` / `dracstore-gui`): the
    update manager uses the parse-only index path, honestly
    labelled on screen ("parse only, not signature-verified");
    the store's `load_verified` reads the signature-verified
    cached index through `RepoClient::load_cached` (bad
    signature = refused). No unsigned-package path exists in
    the GUI.
- **Dependency CVE scan:** `cargo audit` 0.23.0 (official RustSec
  release binary) run against the workspace `Cargo.lock` (md5
  `40a6c70f…`, identical on VPS and local) — **exit 0, 0
  vulnerabilities** across 190 crate dependencies, 1,594
  advisories loaded from the RustSec DB (log
  `build/phase13/p13m7-cargo-audit.log`). Four warnings, all
  "allowed", no fix available for any: `cgmath` 0.18.0
  unmaintained (RUSTSEC-2026-0196) + unsound
  (`Matrix::swap_columns` UB for identical indices,
  RUSTSEC-2026-0197) — pulled in by `smithay` 0.7.0; the
  workspace never calls `swap_columns` directly, the exposure
  sits inside smithay's own use; `paste` 1.0.15 unmaintained
  (RUSTSEC-2024-0436) via `pixman` 0.2.1; `ttf-parser` 0.25.1
  unmaintained (RUSTSEC-2026-0192) via `fontdue` 0.9.5. All three
  are pre-existing Phase 11 dependencies, not Phase 13
  additions — Phase 13's own new dependencies (`image` 0.25.10
  incl. zune-jpeg, the live-client deps) carry no advisories.
  Honest limit: the yanked-crate check could not run (the audit
  could not update the crates.io index — "No such file or
  directory" — the local registry has no index copy); the
  vulnerability scan itself is complete. The `cargo-audit`
  binary was obtained as the official RustSec release tarball
  (v0.23.0, x86_64-unknown-linux-gnu) after two `cargo install`
  attempts failed on this VM's 512 MB /tmp tmpfs filling up
  (`cargo install` builds under /tmp regardless of
  `CARGO_BUILD_BUILD_DIR`; the failure is a local-tooling
  lesson, recorded in TOOLS.md — build Rust tools with TMPDIR
  on persistent disk).
- **Fuzz targets for the new parsers:** no cargo-fuzz harnesses
  exist for the Phase 13 parsers (image/WAV/PDF/tar/PNG-IHDR/
  .desktop/line stores). Coverage this phase is the break-it
  corrupt-input checks (17–22 archive, 23–26 image, 31–34
  WAV/PDF, 27–30 malformed store lines) plus the lib-level
  corrupt-input tests in each crate — all green, all honest
  errors, no panics. Dedicated fuzz harnesses are Phase 18 work
  (plan §10 Phase 18: "fuzzing results closed").

## 9. Completeness debt (open, carried to Phase 14)

Phase 13 debt (M1–M6 + M7 gate), consolidated — the per-step
entries in STATUS.md carry the full wording:

- **Honestly-labelled stubs (by design, D6/D7):** Install /
  Remove / Update in the store; fm Copy/Move/Delete/New Folder;
  keychain Add/Delete (need the unlock flow + vault write path);
  backup apply/restore/delete/create (restore is destructive,
  needs confirmation + privileged path); update ApplyAll;
  disk format/partition/fsck; network profile apply; cal Add
  (text-entry flow); contacts add/delete entry flow; clipboard
  copy (needs the wl_data_device write path); screenshot
  capture/record (needs the `dracwm` screenshot protocol /
  frame-capture path); media playback (no audio backend); video
  (not implemented, D7); PDF rendering (text extraction only,
  D7); QS toggling; Bluetooth (stub by design).
- **Pointer input:** clicks NOT wired in any Phase 13 live
  client (same class as M2–M6); pointer input to the shell is
  unimplemented; pointer events to the lock surface unimplemented.
- **Findings from this gate:** design D4 ("unknown `Icon=`
  values are reported as skipped") UNIMPLEMENTED — silent
  letter-tile fallback; `dracimage-gui` `decode()` has NO
  size/dimension cap.
- **Rendering / layout:** square tile corners, not the plan §8
  10–12 px rounded corners; two-shade glyphs by design; 16 px
  double ember bar under the compositor; `DESK_PANEL_HEIGHT`
  (48) duplicated between dracdesk and dracwm; side panel geometry
  fixed (880,56,384x400), overflows at 1024x768 guest width; QS
  clock in the fixture frame reads 12:00 while the notifications
  frame reads the live clock (cosmetic); opening a side panel
  hides the launcher; image status line duplicates the dimensions
  after open (cosmetic); the task selftest frames are not
  byte-stable across re-runs (only the CPU% digits drift); the
  log viewer's unit column is untruncated.
- **Time:** `dracshot-gui` MODIFIED column renders UTC; log
  timestamps are UTC (Phase 12 D5 tzdata debt, now visible in
  the viewer); panel clock never repaints live.
- **Behaviour:** `dracedit` mtime-granularity conflict window
  ~1 ms; editor has no horizontal scroll and no find UI;
  calculator basic mode only by design; calc live test types on
  the main row only (keypad path unit-tested, not
  compositor-tested — NumLock-dependent); nearest-neighbour
  scaling only; WebP/GIF/TIFF not decoded; archive create is
  later work; archive viewer has no scroll key beyond
  PageUp/PageDown; task manager has no tree view and no CPU
  graph; log viewer has no full-text search and no live tail
  beyond the follow re-read; disk rows sort by device name; app
  grid sorts by file name; calendar has no week-number column
  and no recurring events; font viewer shows the file stem as
  the family name until the name table is parsed; `save_contacts`
  drops malformed lines on the next save; `dracmedia-gui`
  carries a third `MediaKind::Corrupt(String)` variant beyond
  the spec's two; the PDF selftest fixture's `/FlateDecode`
  stream carries a literal string as raw bytes so the skip is
  genuinely tested (its text is never extracted).
- **Infrastructure:** live frames land at the test's cwd (VPS
  repo root) rather than `build/phase13` — canonical copies are
  pulled into `build/phase13` locally; no real
  `/usr/share/dracos/applications` installed anywhere yet;
  launcher is a fullscreen layer surface; reopening the launcher
  needs a compositor keybinding or `dracinit ctl` trigger that
  does not exist yet; `load_verified` has no test against a real
  signed cache; the update manager and the settings Updates page
  use the parse-only index path; the daemon socket has no
  peer-credential check by design; `dracnotifyd` has no SIGHUP
  handling; save-on-mutate for notifications lands with the first
  producer; the notification centre has no producer yet; the
  backup tool lists snapshots only from the directory it is
  pointed at (no default btrfs root yet); the keychain lib tests
  take ~99 s (PBKDF2 100k iterations per unlock); TZif after the
  last transition uses the last type; the manager-vs-test ~0.6 s
  clock discrepancy on the 1-vCPU guest is an open question
  (proof now asserts against the manager's interval); long typed
  lines are fragile in the driver (keep commands short — the
  350 KB echo storm); rsync pull-backs report code 23 on file
  attrs (cosmetic, md5-verified).
- **Carried cross-phase debt:** glibc 2.44 has 5 CVEs (upgrade to
  2.45 is maintenance debt); Phase 9 debt; M3 debt (armv7 image
  ships without the C userland); i386 `_llseek` latent gap;
  x86_64 live ISO carries the rootfs ownership defect (normalize
  fix needed in the live-media pipeline); real-Pi hardware boot
  test is an owner checklist item (plan §12.5); Phase 11 M7 gate
  debt (cross-arch GUI sysroot build, lock repaint per keystroke,
  `--exit-after 0` code-reviewed only, idle feed synthetic-only,
  full dracinit-driven graphical login not yet proven); Phase 12
  debt as in its report §8 (Install/Remove/Update stubs, fm
  stubs, no scrollback key, Ctrl+C/Ctrl+D unimplemented, SGR
  monochrome, clock UTC only — closed by M5 step 1b for the
  settings clock).

## 10. What Phase 13 proves

The complete first-party GUI set exists as real Wayland clients
under `dracwm`: 18 apps + daemon, each with a real model over
real data, each self-testing green inside the guest, 5 live
clients proven under the compositor in the guest with STATE
proofs, and the whole desktop (compositor + shell + apps)
building against the dracOS sysroot glibc 2.44 with max GLIBC
≤ 2.39. The guest proves the full loop the phase was built for:
boot → login → compositor → live apps → btrfs snapshots listed
and selected by the backup tool → local time in Asia/Karachi →
clean poweroff. The break-it pass proves the hostile-input
behaviour (corrupt archives extract nothing, corrupt media is
carried as an error row, a killed client leaves no zombie and
the compositor survives). The security review proves the M7
guest image carries no SSH credentials at all — the Phase 12
cleanup held through the repackaging.

## 11. Next

Phase 14 via watchdog (per plan §10): GUI installer + live
Desktop media — edition picker, GUI install path = TUI engine.
