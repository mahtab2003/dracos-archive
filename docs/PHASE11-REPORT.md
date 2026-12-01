# Phase 11 — GUI Platform Complete Report

Date: 2026-12-01 · Kernel 6.18.65-dracos · QEMU 6.2.0 (distro, KVM) · VPS 129.151.46.67
Plan refs: §11 Phase 11, §2 hard rules, §5 Areas (GUI).
Design: `docs/PHASE11-DESIGN.md` (§3.1–3.7, decisions D1–D9).

Phase 11 proves the dracOS graphical stack end to end: a Smithay
0.7.0 Wayland compositor (`dracwm`, Pixman software rendering, DRM/KMS
via libseat/GBM), a layer-shell greeter (`dracgreeter`) and lock screen
(`draclock`) authenticating through dracpam, a TOML theme engine
(`dractheme`) and a settings shell (`dracsettings-gui`) — all building
against the dracOS sysroot glibc 2.44, all rendering verified from
real PNG frames (pixel-checked + visually inspected), and the
compositor + lock screen proven inside a QEMU virtio-gpu guest.
The M7 gate passed 8/8 items (see §7).

Delivered artefacts (all on the VPS under `~/dracos/`, source in the
local repo `~/workspace/dracos`; gate commit recorded in STATUS.md):

| Artefact | Size (B) | md5 (prefix) |
|---|---|---|
| `target-sysroot/release/dracwm` | 4,624,152 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracwm-test-client` | 1,158,360 | sysroot-linked |
| `target-sysroot/release/dracgreeter` | 1,587,536 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/draclock` | 1,568,144 | sysroot-linked, GLIBC max 2.39 |
| `target-sysroot/release/dracsettings-gui` | 1,405,968 | sysroot-linked, GLIBC max 2.34 |
| `images/x86_64/initramfs-p11m5s3-6.18.65-dracos.cpio.gz` (M7 guest image) | 41,585,032 | `57d2d9fa…` |

## 1. M1 — Compositor core — DONE 2026-12-01

`dracwm` crate: Wayland `Display` + listening socket `dracwm-0`,
first frame rendered with the real Smithay 0.7.0 PixmanRenderer,
`--selftest` exit 0, lib tests 4/4. Key finding: no headless backend
in Smithay 0.7.0 — M1 renders with no backend at all (PixmanRenderer
over an owned CPU buffer; pixels read back via `Image::data()` after
`finish()` + `drop(target)`, because `Bind` needs a `'static`
borrow). System deps installed on the VPS (dracOS need only):
libwayland-dev, libdrm-dev, libgbm-dev, libseat-dev, libudev-dev,
libxkbcommon-dev, libinput-dev, libegl-dev, libpixman-1-dev.

## 2. M2 — xdg-shell + window management — DONE 2026-12-01

`dracwm --session-test` **SESSION-TEST-OK** (run 9): 3 windows
mapped (2 tiled + 1 float), layout matches, synthetic input echoed
(pointer motion + click + KEY_A), frame 1 validated, float closed
via `xdg_toplevel.close`, frame 2 validated. Lib tests 12/12.
API corrections proven from the vendored Smithay 0.7.0 source (not
memory): `delegate_noop!` is `unreachable!()` for wl_shm;
`dispatch_pending()` + sleep never reads the socket (use
`prepare_read()` + `poll`); shm files need O_RDWR; first motion
onto a fresh surface produces only `enter`; `draw_render_elements`
treats the FIRST elements as topmost (collect `space.elements().rev()`).

## 3. M3 — DRM/KMS backend — DONE 2026-12-01

`dracwm --drm-test` **DRM-TEST-OK** on the VPS bochs-drm
(`/dev/dri/card0`, atomic, 1 crtc, 1280x800@75) and
**DRM-SESSION-TEST-OK** (3 windows, flips 1+2 confirmed); QEMU
virtio-gpu guest run 2 **14/14, DRM-TEST-OK**
(`DRM-PIXELS-OK centre=[26,26,26,255] bar=[226,72,46,255]`).
No kernel rebuild: the shipped bzImage already has
`CONFIG_DRM_VIRTIO_GPU=y`. Packaging: stripped dracwm (91M debug →
7.5M) + 21 host `.so` files into `/lib64` (ldd closure minus
guest-provided libc/libm/libgcc_s/ld-linux). Finding: libseat
denied the device open over SSH (logind EPERM) — the direct-open
fallback (process in `video` group) ran the test and is logged, not
silent. Test-only packaging debt: the 21 `.so` files are Ubuntu host
copies — the from-source GUI-lib sysroot build was M7 debt at the
time (closed for x86_64 in M7, see §7).

## 4. M4 — Greeter — DONE 2026-12-01

`dracgreeter`: layer-shell client (Background layer, Exclusive
keyboard) + `GreeterState` + `GreeterAuth` over dracpam
(`dracgreeter` service added to `dracpam.conf`; dracpam fails
closed on unknown services). Host: **GREETER-AUTH-OK user=alice** +
**GREETER-HANDOFF** (request file 0600 in `/run/dracgreeter`,
0700); lib tests 10/10. Guest run 3 (KVM) **21/21,
DRM-GREETER-TEST-OK**. Root causes fixed in-phase: missing X11 xkb
data in the guest (libxkbcommon segfault — dracOS must always ship
`/usr/share/X11/xkb`) and TCG-without-KVM slowness (guest drivers
now pass `-enable-kvm -cpu host`, which fails loudly without KVM).
Bookkeeping: step 2 was first committed WITHOUT
`crates/dracgreeter/src/live.rs` (532 lines, untracked — the
committed tree could not build); repaired by amending the local-only
commit in place, then independently verified. Design doc §3.4 (handoff
protocol, reader validation: symlinks/owner/mode/timestamp/user).

## 5. M5 — Lock screen — DONE 2026-12-01

`draclock`: `LockState` (single session user, Manual/Idle/Suspend
reasons, failed-attempt counter + 60 s cooldown lockout after 5
failures) + layer-shell Overlay client + dracwm grab mode + dracinit
lock trigger (`ctl lock [user]`, 600 s idle timer fed by the
compositor's `/run/dracwm/last-input`, SIGUSR1 suspend, greeter
re-spawn after logout). The ONLY transition to `unlocked` is a
successful `attempt_auth` — proven by a no-bypass test exercising
every public mutator. Host: `DRM-LOCK-TEST-OK` (1280x800), grab
proof (lock echoed KEY_A, session silent), `LOCK-UNLOCK-OK
user=alice`. Guest run **20/20**, including the live fail-closed
`ctl lock` refusal with no session running. Tests 95 passed /
0 failed; lib tests draclock 12/12, dracwm 14/14, dracinit 53/53 +
9/9 bin. `draclock --live --exit-after 0` means no timeout (a
timeout exit would drop the grab WITHOUT a password — fail-open).

## 6. M6 — Theme engine + settings skeleton — DONE 2026-12-01

`dractheme` (data crate, NO rendering code): TOML themes via real
`toml` 0.8.23 + `serde` 1.0.229; `Theme` + `Rgb` + `validate`
(fail-closed: exact `#rrggbb`, `deny_unknown_fields` at every
level, scale 0.5–3.0, radius 0–24, font 8–48, WCAG AA contrast
thresholds). `Theme::dark_default()` pins the greeter/lock
constants exactly (unit test). Lib tests **24/24**.
`dracsettings-gui` skeleton: sidebar + 8 pages, offscreen render,
**SETTINGS-SELFTEST-OK** (live VPS data: 2 themes, 5 links,
42 users). Real pages: Display, Network (dracnet netlink), Users
(dracaccount); honestly-labelled stubs: Sound, Bluetooth, Printers,
Updates, About. Lib tests **9/9**. Two real bugs fixed in-phase:
selected-row pixel sampling (x=100 sampled a glyph pixel) and the
Users footer pushed off-frame by the 17-row cap (footers now drawn
at fixed y=690). New debt: `dracaccount::AccountDb::open` flocks
`/etc/.pwd.lock` even for reads, so a non-root caller cannot list
users.

## 7. M7 — Gate — DONE 2026-12-01

Gate 8/8 (all logs `build/phase11/p11m7-*` on the VPS):

| # | Item | Result |
|---|---|---|
| 1 | `cargo fmt --check` | **EXIT=0** — the M7-prep run's `P11M7-FMT-EXIT=0` predated the flood test; this run's re-check found one over-long assert (dracgreeter lib.rs:568), fixed with `cargo fmt -p dracgreeter`, formatted file pulled back md5-verified, flood test re-run 1 passed, fmt re-check EXIT=0. |
| 2 | Workspace host suite | **EXIT=0 — 965 passed / 0 failed** (104 `test result: ok` lines, 0 FAILED; `p11m7-suite.log`). The pre-existing drac-coreutils host-test failure (`chmod_octal_symbolic_reference`) passes in this run. |
| 3 | Sysroot build (x86_64) | **EXIT=0** (`P11M7-SYSROOT-BUILD3-SCREEN-EXIT=0`, screen `dracos-p11m7-sysroot3`). All 23 binaries incl. the 5 GUI ones (see artefact table). |
| 4 | Sysroot verify | **EXIT=0** (`P11M7-SYSROOT-VERIFY3-SCREEN-EXIT=0`). Linkage + GLIBC max ≤ 2.39 for every binary; host-loader refusal + sysroot-loader smokes for the Phase 3–7 set (unchanged). GUI smokes under the sysroot loader, all green: `dracwm --selftest` SELFTEST-OK, `dracgreeter --selftest` SELFTEST-OK, `draclock --selftest` SELFTEST-OK, `dracsettings-gui --selftest` SETTINGS-SELFTEST-OK (8 pages). |
| 5 | Break-it | **14/14, EXIT=0** (`P11M7-BREAKIT2-EXIT=0`, `test-p11m7-breakit.py`): kill compositor mid-frame (SIGKILL after frame 1, restart SESSION-TEST-OK), corrupt theme files (1 valid + 4 corrupt → themes=1 skipped=4, exit 0, 8 pages), bad Wayland client (garbage / immediate-close / zeroed-header probes, session still SESSION-TEST-OK), greeter auth flood (50 wrong passwords + 1 correct, no bypass/wedge — new `dracgreeter` lib test). |
| 6 | QEMU guest compositor run + PNG | **20/20, EXIT=0** (`P11M7-GUEST-SCREEN-EXIT=0`, screen `dracos-p11m7-guest`, KVM, 512 MB, virtio-gpu): boot, `/dev/dri/card0`, fail-closed `ctl lock` refusal, `DRM-LOCK-TEST-OK`, grab proof, `LOCK-UNLOCK-OK`, frame extracted (40,675 B), clean poweroff, QEMU exit 0. Frame `build/phase11/frame-m7-guest-lock.png` md5 `2f9332bf…` (== M5S3 deterministic render): 1024x768, 212 colours, ember 8,192 px = bar only, bar ember at (0,0)/(512,4)/(1023,7), row 8 dark; visually inspected: "Locked", Alice Liddell, "Locked after 10 minutes idle", 28 `*` dots, hint line, session windows covered. |
| 7 | Security review | See §8. No new blocking finding. |
| 8 | Report + commit | This report; commit — see §9. |

### 7.1 The sysroot dracwm link — root cause + fix (the M7 hard part)

Build1 failed on proc-macro2's build script linking against the
sysroot (host loader: `GLIBC_2.39 not found`) — fixed in the linker
wrapper, which now detects host-run links (`build_script_build`
argv / `--crate-type proc-macro`) and links those with plain host
gcc-12. Build2 then failed ONLY at the dracwm final link:
undefined references from the host libseat.so/libgbm.so
(sd_bus_*@LIBSYSTEMD, drmIoctl, XML_*). Root cause, proven by
standalone repro (t2.c/t3.c): under `gcc --sysroot=...` ld does NOT
resolve a shared library's DT_NEEDED entries from `-L`
directories ("not found (try using -rpath or -rpath-link)") —
`-lseat` alone fails, `-Wl,-rpath-link,<dir>` links cleanly.
Fix, three parts (all committed this phase):
(1) new `build/phase11/install-gui-libs-sysroot.sh` copies the GUI
.so closure (ldd union of dracwm + test-client + greeter + lock,
minus guest-provided libc/libm/libgcc_s/ld-linux; **18 libs
copied, 7 skipped** as already sysroot-provided from source) into
`$SYSROOT/usr/lib/x86_64-linux-gnu` + the 7 probed .pc files
(libseat, gbm, libdrm, pixman-1, xkbcommon, wayland-client,
wayland-server) with libdir rewritten to the sysroot dir
(includedir stays /usr/include — headers only exist on the host,
and no bindgen runs in this build); (2) the linker wrapper
(`build/phase3/x86_64-dracos-gcc`) gains `-Wl,-rpath-link` for
the closure dir + the other sysroot lib dirs (link-time only,
embeds no rpath); (3) `build-sysroot.sh` step_build puts the
sysroot pkgconfig dirs first on PKG_CONFIG_PATH
(PKG_CONFIG_SYSROOT_DIR deliberately NOT set — it would rewrite
every crate's -I/-L paths). `build-sysroot.sh` step_build and
step_verify now also assert/check the 5 GUI binaries.
Honesty: the copied libs are Ubuntu host binaries (glibc
2.35-linked), the SAME class as the M3 step-3 guest .so closure —
the guest already runs them on dracOS glibc 2.44. Building
libseat/libdrm/libgbm/libsystemd/libexpat from source into the
sysroot remains future work (§9); this only makes the sysroot
build complete from one tree. The script had one bug in its first
run (ldd prints `/lib/...`, the filter wanted `/usr/lib/...` —
0 libs copied); fixed to accept both spellings, re-run green.
Cross-arch: smithay links system libs the i686/aarch64/armv7
sysroots do not have; the cross-arch GUI build was attempted in
design only and is recorded honestly here, NOT claimed — it is
future work (§9).

### 7.2 Break-it run 1 — 13/14 was a harness race

Run 1 failed only "bad-client: compositor still alive after
probes": the check polled after the session test had already
finished normally (rc 0 + SESSION-TEST-OK in the log). Fixed:
a clean exit with SESSION-TEST-OK already logged counts as
survived, not killed. Run 2: 14/14.

### 7.3 Wayland client stack links no system lib

The sysroot `dracgreeter`/`draclock`/`dracwm-test-client` NEEDED
lists contain no libwayland-client — and neither do the host
debug binaries. Verified: 0 `wl_` undefined symbols; the Rust
wayland-client stack speaks the protocol directly over the
socket (pure Rust backend), so there is no missing link. The
server side (`dracwm`) DOES link libwayland-server.so.0 (in
NEEDED). No finding.

## 8. Cybersecurity review

Host-side + guest-image scans, all read-only (the review never
modifies the tree):

- **Sysroot tree:** 0 setuid/setgid FILES, 0 world-writable
  FILES. (253 setgid DIRECTORIES — the known staging-tree
  pattern, umask 002 + setgid parent; delivered images are
  protected by the Phase 10 normalize step, which enforces
  0:0 ownership and strips setuid/setgid. An earlier scan's
  "world-writable" hits were symlinks — `find -type f` is
  authoritative: none.)
- **Phase 11 crates:** no secrets. Only test fixtures (the
  "correct horse battery staple" passphrase, "secret12" in the
  selftest mains) + doc comments.
- **Guest image** (`initramfs-p11m5s3`, 1,057 entries, extracted
  read-only and deleted after): 0 setuid/setgid files, 0
  world-writable files. 106 setgid dirs; /bin /etc /usr /sbin
  /lib are ubuntu:ubuntu 2775 and /etc/shadow is 0600 owned by
  uid 1000 — the KNOWN p8-staging ownership defect (pre-normalize
  staging; the guest runs as root in a throwaway QEMU VM and the
  image is never a deliverable). In the guest uid 1000 IS drac,
  so drac could read /etc/shadow in this test image — recorded
  honestly; the fix path (re-package from normalized staging)
  is §9 debt, not a gate blocker.
- **SSH test credentials in the image — found, identified,
  cleaned:** the scan found `/root/.ssh/id_ed25519` in the
  image. Identified WITHOUT exposing private material (public
  key derived via `ssh-keygen -y`, fingerprint compared): it is
  the `dracos-m4-test` TEST key (SHA256:
  `ol8t+EtD27e6alg5/uJH9EV0MLEr091yHmar+4Rz9RM`), generated by
  `build/phase5/build-rootfs-m4.sh` for the Phase 5 guest SSH
  test — NOT the owner's login key (different fingerprint,
  not in the VPS authorized_keys). The p8 staging also held its
  public half in `authorized_keys` and a Dropbear host key
  (`id_dropbear`) with the same material. All three were removed
  from the p8 staging (our own artefact; Phase 11 guests use
  serial only, nothing needs them), so future guest packagings
  carry no SSH credentials. The M7 guest image in the artefact
  table (md5 `57d2d9fa…`) was packaged BEFORE this cleanup and
  still carries the test key — recorded honestly; the image is a
  throwaway test artefact that never leaves the VPS. The Phase 5
  build script would regenerate the keys if that lineage is
  rebuilt (its own design, untouched).
- **Wayland socket:** the session test binds `dracwm-0` in a
  fresh per-run `XDG_RUNTIME_DIR`; no socket is left behind
  after the test exits (verified in `/tmp/p11m7-breakit/`).
- **No telemetry, no licensing, no network calls** in any
  Phase 11 crate (pure Rust + system libs; the only network use
  in the phase was `cargo fetch` from crates.io at build time).

## 9. Completeness debt (open, carried to Phase 12)

From Phase 10 + earlier (unchanged): glibc 2.44 5 CVEs
(upgrade to 2.45 is maintenance debt); Phase 9 debt; armv7
image ships without the C userland; pre-existing drac-coreutils
host-test failure (`chmod_octal_symbolic_reference`) — passes
in the M7 suite run, but kept listed until a full release-suite
re-run confirms it; i386 `_llseek` latent gap; x86_64 live ISO
carries the rootfs ownership defect (normalize fix needed in
the live-media pipeline); real-Pi hardware boot test is an owner
checklist item (plan §12.5).

Phase 11 debt (new / carried):

- Greeter/lock still hardcode their palette constants — migration
  to read dractheme is future work (the `dark_default()` pin test
  is the bridge).
- `dracaccount::AccountDb::open` flocks `/etc/.pwd.lock` even for
  reads — a non-root caller cannot list users (settings Users page
  renders the error honestly).
- From-source GUI-lib sysroot build (libseat/libdrm/libgbm/
  libsystemd/libexpat) + cross-arch (i686/aarch64/armv7) GUI
  sysroot build — attempted in design only, recorded honestly,
  not claimed.
- Guest packaging still copies the host .so closure into the
  guest (the guest rootfs has no GUI libs installed); sourcing
  the closure from the sysroot tree instead is follow-up work.
- The M7 guest image (md5 `57d2d9fa…`) predates the p8 staging
  SSH-credential cleanup (§8) and the normalize fix — the next
  guest packaging from the cleaned staging is clean by
  construction; the ownership defect in test images is fixed by
  re-packaging from normalized staging.
- Lock client repaints the full frame per keystroke (~1.4 s/key
  in the test); pointer events to the lock surface have nowhere
  to go; `send_input_to_lock` duplicates `send_synthetic_input`;
  some tests write frames to the process CWD, not
  `build/phase11/` (copies made for the record).
- `draclock`/`dracgreeter` password buffers use `clear()` only,
  no zeroize.
- rsync pull-backs report code 23 on file attrs (files land
  root:nogroup 0600; content md5-verified every time — cosmetic).
- The `--exit-after 0` (no-timeout) lock path is code-reviewed
  only — no live test has run a dracinit-triggered lock yet; the
  idle feed covers synthetic input only until the libinput
  backend lands.

## 10. What Phase 11 proves

The GUI platform is real and proven as far as QEMU allows:
compositor + greeter + lock + theme + settings build, render,
authenticate, grab input, lock/unlock, survive kills, bad
clients, corrupt themes and auth floods, and run in the guest.
What it does NOT yet prove: a full dracinit-driven graphical
login in the guest (needs a libinput keyboard backend in dracwm
— no input backend exists yet, all input so far is synthetic —
plus dracwm's persistent `--session` mode and the
`dracwm.service` unit), real hardware (no GPU anywhere we own),
or the live layer-shell settings client (applying changes is
later work; every settings page is read-only by construction).

## 11. Next

Phase 12 via watchdog (per plan §11). The M7 gate items that
repeat there: the sysroot build now includes the GUI crates, so
Phase 12 starts from a green sysroot build, not a red one.
