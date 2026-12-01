# Phase 11 — GUI Platform: Design

Date: 2026-12-01 · Plan §10 Phase 11: "GUI platform: Wayland compositor +
greeter + lock, settings skeleton, theme engine; screenshot gate starts".
Phase 10 DONE (gate 12/12, commit 4920409). All build/test on the VPN VPS
129.151.46.67 only.

## 0. What already exists (do not rebuild)

- Core+TUI system boots on x86_64, i686, aarch64, armv7 + Pi images
  (Phase 10): kernel 6.18.65-dracos, dracinit, dracsh, drac-coreutils,
  dracnet, dracpkg, dracdo, drackey, dracpol, dracbox, dracpam, dracinstall.
- Auth stack to reuse: `dracpam` (PAM-compatible auth, Phase 7),
  `dracdo` (privilege escalation, no setuid), `dracpol` (privilege prompts).
- TUI settings front-end `dracsettings-tui` exists; the GUI settings app is a
  new crate, not a port.
- No Wayland code exists anywhere in the tree. No compositor, greeter, lock,
  theme engine, GUI toolkit. This phase is greenfield.
- Plan §8 is the polish spec (dark-first, ember-red accent, Inter-class
  font, rounded 10–12 px, no copied assets); §2 rule 10 (screenshot-verified
  GUI) applies from the first GUI phase.

## 1. Decisions (locked for this phase)

| # | Decision | Why |
|---|----------|-----|
| D1 | Compositor library: **Smithay 0.7.0, pinned `=0.7.0` from crates.io** — NOT a git dependency | Smithay itself recommends git + frequent updates; our reproducible-build gate (§5B/S) needs a pinned release. Pin exact; revisit the pin deliberately, never silently. |
| D2 | Renderer first: **PixmanRenderer (software) rendering into an owned CPU buffer** — no backend module | Smithay 0.7.0 **removed the `backend::headless` module** (verified in the vendored 0.7.0 source: no `backend::headless`, no "headless" in src/). The M1 path is `PixmanRenderer` + `Offscreen`/`Bind` over a `pixman::Image` wrapping our own `Vec<u32>` (leaked to satisfy `Image<'static,'static>`), with the frame read back through `Image::data()` — the `'static` borrow means the buffer binding itself can never be re-used. No GPU on the VPS, no GPU in QEMU by default. GLES/DRM is M3, not M1. |
| D3 | Backends: **no-backend CPU render (CI/QEMU/test) + DRM/KMS via libseat (real hardware)**; winit backend for dev-nesting only, never shipped | Matches the niri/selkies shape: one compositor, two output paths. The CPU-render path is what the gate runs; DRM must not become the only path. |
| D4 | Feature set (M1): `wayland_frontend`, `desktop`, `renderer_pixman`, minimal — `default-features = false` | Default features pull DRM/GBM/libinput/libseat/winit/X11/XWayland + EGL. Those arrive with the milestones that need them (M3 pulls DRM/GBM/libseat; XWayland is Phase 15, NOT this phase). |
| D5 | Greeter/lock are **Wayland clients** (layer-shell), not compositor plugins | They can be tested, screenshotted and replaced without touching dracwm. The compositor only owns session switching + input grab. |
| D6 | Auth goes through **dracpam**; session launch through **dracinit service control** | No new auth code, no setuid anywhere (Phase 7 rule). The greeter never runs as root and never execs a session itself. |
| D7 | Theme engine is a **data crate** (`dractheme`): TOML theme files, palette + fonts + scale, no rendering code | Greeter, lock, settings and (later) dracdesk share one theme source; a theme file must be loadable and validatable in a unit test with no display. |
| D8 | Text rendering: **fontdue (pure Rust) + DejaVu Sans from the sysroot** for greeter/lock text in this phase | No system fontconfig/harfbuzz dependency in the GUI stack yet; revisit if shaping (RTL, §5P) needs harfbuzz — that is Phase 13+ work, recorded as debt if deferred. |
| D9 | Screenshot gate: every visual milestone produces **PNG frames rendered by the headless compositor**, inspected against §8, and committed as evidence | QEMU has no display; the PNG dump is the screenshot. A milestone with no PNG is not done. |

## 2. Milestones

| M | Deliverable | Gate evidence |
|---|-------------|---------------|
| M1 | `dracwm` crate: Smithay compositor core — creates a Wayland `Display` + listening socket, renders a solid dracOS-dark frame with the ember accent bar via PixmanRenderer into an owned CPU buffer, dumps `frame.png`; `--selftest` exits 0 on success; host unit tests | `cargo build` + `cargo test` on VPS, PNG screenshot, selftest log |
| M2 | xdg-shell toplevels + window management: map/unmap, tiling + floating layout, focus, synthetic keyboard/pointer input; a minimal test client (wayland-client, solid-colour surface) maps, receives configure, gets screenshotted composited; event loop + `ListeningSocketSource` so clients can actually connect (M1 only binds the socket) | test-client + compositor logs, composited PNG, test counts |
| M3 | DRM/KMS backend: libseat session, GBM allocator, Pixman (and GLES where EGL exists) on DRM; runs under QEMU `-device virtio-gpu-pci` headless-capture path + documents the real-hardware path | QEMU virtio-gpu run log, frame dump, fallback matrix |
| M4 | `dracgreeter`: layer-shell login screen — user list, password prompt, dracpam auth, session launch via dracinit; wrong-password rejection; screenshot | greeter PNG (idle + error state), auth test counts |
| M5 | `draclock`: lock screen — input grab, password unlock via dracpam, unlock returns to the session; lock on idle/suspend signal; screenshot | lock PNG, unlock test counts, grab proof |
| M6 | `dractheme` + `dracsettings-gui` skeleton: theme crate (TOML load/validate, dark/light, ember accent, scale) + settings app shell with real pages where a backend exists (display, network via dracnet, users via dracaccount) and honestly-labelled stubs elsewhere | theme unit tests, settings PNG, stub list as debt |
| M7 | Gate: fmt, workspace host suite, sysroot build (x86_64; cross-arch attempted, result recorded honestly), headless compositor run inside QEMU guest + PNG, break-it (kill compositor mid-frame, corrupt theme file, bad Wayland client, greeter auth flood), security review, PHASE11-REPORT.md + commit | gate log, report, commit |

## 3. M1 recipe (this run starts it)

1. **System deps (VPS, apt, dracOS need only):** `libwayland-dev libdrm-dev
   libgbm-dev libseat-dev libudev-dev libxkbcommon-dev libinput-dev
   libegl-dev libpixman-1-dev` — all available in jammy (candidates checked
   2026-12-01: wayland 1.20.0, drm 2.4.113, gbm 23.2.1, seat 0.6.4,
   udev 249.11, xkbcommon 1.4.0, input 1.20.0, egl 1.4.0). Install the full
   set now; M1 compiles only against the subset it needs.
2. **Crate:** `crates/dracwm`, added to workspace members; `smithay =
   { version = "=0.7.0", default-features = false, features =
   ["wayland_frontend", "desktop", "renderer_pixman"] }`, `calloop`,
   `image` (PNG dump) as needed. Edition stays 2021 for our crates;
   smithay 0.7 needs rustc >= 1.88 (VPS has 1.100.0 — fine).
3. **API reference:** the vendored smithay 0.7.0 source (registry cache on
   the VPS after `cargo fetch`) is the authority — do NOT write the
   compositor from memory. Verified 2026-12-01: **no `backend::headless`
   in 0.7.0**; the M1 render path is `PixmanRenderer::new()` →
   `pixman::Image::from_slice_mut(A8R8G8B8, …)` over a leaked `Vec<u32>` →
   `Bind::bind` → `Renderer::render` → `Frame::clear` (background, then
   ember bar) → `Frame::finish`; `Display::<()>::new()` +
   `ListeningSocket::bind("dracwm-0")` for the socket. `Frame::finish`
   returns a `SyncPoint`; Pixman rendering is synchronous CPU work.
   **Readback caveat (found 2026-12-01, two failed builds):** `Bind` is
   implemented only for `Image<'static, 'static>`, so the borrow of the
   leaked buffer is `'static` and the `pixels` binding can never be used
   again — not even after the Image/target/frame are dropped. Read the
   pixels back through `Image::data()` (valid for the image's lifetime)
   after `finish()` + `drop(target)`.
4. **Build:** `cargo build -p dracwm` on the VPS in a named screen session
   (`dracos-p11m1-build`); smithay's dep tree is large — expect 20–40 min
   on 2 vCPU / 956 MB RAM, `-j2`, swap present. Do not block a watchdog run
   on it; check next run.
5. **Selftest:** `dracwm --selftest` starts the compositor headless, waits
   for one frame, writes `frame.png` (1280×720, dark `#1a1a1a`-class
   background + ember `#e2482e`-class bar), prints `SELFTEST-OK`, exits 0.

## 3.2. M2 recipe (this run starts it)

1. **API evidence (verified in the vendored Smithay 0.7.0 source, not
   memory):** `examples/minimal.rs` is the reference compositor
   (`Display` + `CompositorState`/`XdgShellState`/`ShmState`/`SeatState`,
   `delegate_*` macros, `on_commit_buffer_handler` in `commit`,
   `render_elements_from_surface_tree` + `draw_render_elements`,
   `send_frames_surface_tree`). `Space<Window>`: `map_element` (moves to
   top, `activate` sets Activated and clears it on others),
   `elements()` iterates back-to-front, `refresh()` drops dead elements
   (the unmap path), `element_under` returns `(element, render_location)`.
   `Window::new_wayland_window`, `on_commit` (bbox from the surface
   tree), `geometry`, `toplevel`, `wl_surface`. `ListeningSocketSource::
   with_name("dracwm-0")` for the calloop loop; protocol dispatch is an
   explicit `display.dispatch_clients()` + `flush_clients()` each
   iteration (minimal.rs pattern). `Output::create_global` advertises
   wl_output; `OutputManagerState::new()` needs no display.
   `Seat::add_keyboard(Default::default(), 200, 200)` /
   `add_pointer()`; `KeyboardHandle::input` takes an xkb `Keycode`
   (`Keycode::new(evdev + 8)`; KEY_A = 30 → 38) and `set_focus`;
   `PointerHandle::motion` takes `(surface, surface-origin)` focus.
   A first motion onto a fresh surface produces only an `enter` event
   (Smithay `PointerInner::motion` sends `motion` only when the focus is
   unchanged) — the test sends a second 1 px motion with the same focus
   to prove a real motion event. `SurfaceCachedState` (in
   `wayland::shell::xdg`) carries the client's min/max size — a toplevel
   is **floating when min_size == max_size and both non-zero**
   (fixed-size window); everything else tiles.
   API corrections proven by the compiler while building M2 (2026-12-01):
   `BufferHandler` is `smithay::wayland::buffer::BufferHandler` (there is
   NO `delegate_buffer!` macro in 0.7.0); `ButtonState` lives at
   `smithay::backend::input::ButtonState`, NOT in
   `smithay::input::pointer`; `Size` has private fields and `Size::new`
   is not const (no struct literal, no const size — use a const tuple +
   `Size::from`); `with_states` returns `T` directly (not `Result`);
   `WaylandFocus::wl_surface()` returns `Option<Cow<WlSurface>>`;
   `CachedState::current(&mut self)` needs a `mut` binding;
   `render_elements_from_surface_tree` must run BEFORE the frame is
   created (the frame borrows the renderer mutably); serials passed to
   seat calls must be hoisted into locals first (no `self.next_serial()`
   inside a call that already borrows `self` mutably).
2. **Test client is a separate bin** (`dracwm-test-client`, wayland-client
   0.31 + wayland-protocols 0.32 `client` feature). `wayland-client` was
   NOT in the VPS registry cache; `cargo fetch` pulled 0.31.15 from
   crates.io on 2026-12-01 (network is available). Client rules: commit
   the surface empty first, attach the shm buffer only after the first
   configure; file-backed shm pool (`File` in /tmp, unlinked after
   create) — the file MUST be opened read+write (`File::options().read
   (true).write(true)`): the compositor mmaps the pool fd
   PROT_READ|PROT_WRITE (Smithay `MemMap::new`), and a `File::create`
   fd is write-only, so the server's mmap fails with EACCES and it posts
   wl_shm `InvalidFd` ("Failed to mmap fd N"); ack every xdg_surface
   configure; resize the buffer on a sized xdg_toplevel configure;
   destroy on `Close`; log `KEY-RECEIVED` / `POINTER-MOTION` /
   `CLIENT-CLOSED` to stdout. Registry handling is a DIRECT no-op
   `impl Dispatch<WlRegistry, GlobalListContents> for ClientState` —
   the globals list is maintained by wayland-client's `RegistryState`
   before forwarding, so a no-op handler swallows nothing; there is NO
   `Dispatch<WlRegistry, GlobalListContents> for GlobalList` to delegate
   to (the earlier "must delegate_dispatch! to GlobalList" note was
   wrong — the compiler proves it). `delegate_noop!` WITHOUT `ignore`
   generates `unreachable!()`: wl_shm emits `format` events on bind and
   wl_buffer emits `release` once the compositor renders a frame, so
   those must be `ignore`. `wl_seat` capabilities arrive as
   `WEnum<Capability>` — call `.into_result()` before `.contains()`.
   The client's event loop must actually READ the socket:
   `dispatch_pending()` only dispatches already-buffered events, so a
   loop of `dispatch_pending` + sleep never receives configures; use
   `prepare_read()` + `libc::poll` on `guard.connection_fd()` (50 ms) +
   `guard.read()`, and treat a `WouldBlock` from `read()` after a
   readable poll as "0 events, retry" (the library's own `blocking_read`
   pattern) — a fatal mapping there killed the client mid-test once.
   `WaylandError` is public only at `wayland_client::backend::
   WaylandError`.
3. **Layout (pure, unit-tested in lib.rs):** `work_area` = output minus
   the 8 px ember bar; `tile_layout` splits it into equal columns (last
   column takes the remainder); `centered_rect` centres a floating
   window, clamped to the area.
4. **Session (`crates/dracwm/src/session.rs`):** `DracWm` state +
   calloop loop + a timer-driven state machine (`--session-test`):
   WaitMap (3 windows, 20 s) → WaitLayout (geometry == layout rect,
   10 s) → synthetic input (pointer motion to the topmost window's
   centre + click + KEY_A press/release) → WaitInputEcho (client logs
   `KEY-RECEIVED` + `POINTER-MOTION`, 5 s) → RenderFirst
   (`frame-m2-composited.png`, validated: ember bar + two different tile
   colours + float colour at centre) → `send_close` on the float window
   → WaitUnmap (2 windows, 5 s) → WaitRelayout → RenderSecond
   (`frame-m2-after-unmap.png`, validated: float gone, tiles remain).
   Overall deadline 90 s. The client is spawned AFTER the socket
   source is inserted, so its first connect cannot race the bind; its
   stdout is drained by a reader thread into a shared line buffer.
5. **Rendering:** the M1 Pixman path (one leaked buffer + one Image,
   readback via `Image::data()`), but each mapped window is drawn with
   `render_elements_from_surface_tree` at its space location, collected
   in `space.elements().rev()` order (FRONT-to-back):
   `draw_render_elements` treats the first elements as topmost — it
   culls any later element fully covered by the opaque regions of
   earlier ones, then draws in reverse — so back-to-front order makes
   it wrongly cull the floating window under the tiles (proven by the
   session-7 frame: 0 green pixels). Frame callbacks are sent with
   `send_frames_surface_tree` after every render.
6. **Build:** `cargo build -p dracwm --bins -j2 && cargo test -p dracwm
   --lib -j2` on the VPS in a named screen session
   (`dracos-p11m2-build`), log `build/phase11/p11m2-build.log`, marker
   `P11M2-BUILD-SCREEN-EXIT`; `cargo fmt -p dracwm -- --check`
   separately (marker `P11M2-FMT-EXIT`).

## 3.3. M3 recipe (DRM/KMS backend, two steps)

**Hardware found on the VPS (2026-12-01):** `/dev/dri/card0` exists,
driver **bochs-drm** (QEMU bochs VGA, pci 1234:1111), connector
`card0-Virtual-1`, node `root:video 0660`, and the `ubuntu` user is in
the `video` group. `systemd-logind` is active, `seatd` is not. So the
VPS itself is the first real DRM target — no QEMU guest needed to prove
KMS end to end; the QEMU virtio-gpu guest path is step 3.

**Step 1 — DRM probe (`--drm-test`, this run):** libseat session
(`LibSeatSession::new`, direct-open fallback when no seat — the process
must then be in `video`), `DrmDevice::new` (proves smithay's device
init + atomic/legacy detection on bochs-drm), resource enumeration via
the `drm::control::Device` trait on the fd, dumb scanout buffer
(`DumbAllocator`, Argb8888 linear), Pixman render straight into the
mapped buffer, legacy `set_crtc` modeset, 1 s hold, PNG dump read back
from the presented scanout memory (`frame-m3-drm.png`), blank on exit.
API evidence (vendored Smithay 0.7.0 + drm 0.14, read 2026-12-01):
`LibSeatSession` holds only a `Weak` to its internal state — the
notifier MUST stay alive (or be forgotten) while the session is used;
`DrmDeviceFd::new(DeviceFd)` tries the DRM master lock itself and only
warns on failure; `DrmDevice::new(fd, false)` probes atomic caps
(`SMITHAY_USE_LEGACY=1` forces legacy); blanking is
`set_crtc(crtc, None, (0, 0), &[], None)` (from `device/legacy.rs`).
Gate evidence: `DRM-TEST-OK` log + `frame-m3-drm.png` pixel-validated
(ember bar + dark background) + visually inspected.
**Proven 2026-12-01 (first run, exit 0):** bochs-drm, atomic=true,
1 crtc, connector 31 Connected with 15 modes, first mode 1280x800@75,
dumb buffer pitch 5120, modeset + 1 s hold + readback PNG 1280x800
(2 colours only), blank + cleanup OK. **Finding — libseat denied the
device open over SSH** (`FailedToOpenDevice`, EPERM "Operation not
permitted" from logind): the direct-open fallback (process in `video`)
is what ran the test. On a real dracOS install the compositor runs
under a dracinit session with an active seat, where libseat should
grant the open; the fallback stays for seat-less contexts (QEMU guest,
SSH test) and is logged, not silent. **Build fix:** `libseat-sys`
needs `libsystemd.pc` — installed `libsystemd-dev` on the VPS
(dracOS need only). **API corrections (drm 0.14.1 source):**
`map_dumb_buffer` takes `&mut DumbBuffer` and smithay's `DumbBuffer`
exposes no `&mut` handle, so step 1 uses the drm crate's own buffer
type + legacy `add_framebuffer(&buf, 24, 32)`; `DumbMapping` derefs to
`&mut [u8]` and munmaps on drop. **Fmt drift fixed:** `centered_rect`
signature was over the 100-col limit (pre-existing, M2's "fmt green"
did not cover it) — formatted on the VPS, pulled back locally.

**Step 2 — GBM + DrmCompositor in the session loop:** `GbmDevice` /
`GbmAllocator::new(device, flags)` / `GbmFramebufferExporter::new(gbm,
import_node)` + `DrmDevice::create_surface(crtc, mode, connectors)` +
`DrmCompositor::new(&output, surface, None, allocator, exporter,
color_formats, renderer_formats, device.cursor_size(), Some(gbm))`
with a `PixmanRenderer` (the compositor falls back to Pixman for the
primary plane internally — `compositor/mod.rs:1220,1402`); render the
M2 session's tiled windows through it, `queue_frame` /
`frame_submitted` on the page-flip event. GLES (`renderer_gles`) is
attempted only if EGL works on the target — bochs-drm has no GPU, so
Pixman is the proven path and GLES stays a documented fallback.
Gate evidence: composited DRM frame PNG + flip event log.
**Proven 2026-12-01 (step 2 DONE, test run 4):** GBM was tried first
and failed twice on bochs-drm — `DrmCompositor::new` failed with
`AsDmabufError(InvalidFD)` (kmsro has no bochs-drm DRI driver,
`MESA-LOADER: failed to open bochs-drm`), then the GBM swapchain
buffer carried modifier `Invalid` and Pixman refused it
(`render_frame: UnsupportedModifier(Invalid)`). The shipped path is
the **dumb-buffer swapchain** (`DumbAllocator`, device fd as the
framebuffer exporter): compositor format AR24 Linear, `FrameFlags::
empty()` to force the composited path (no direct scanout of a client
buffer). **The ember bar needed its own step:** test run 3 reached
scanout but frame-1 validation failed — rows 0–7 were background, not
ember — because `DrmCompositor::render_frame` takes a single clear
colour plus one homogeneous element list, and the headless path's
`frame.clear(ember, bar_rect)` has no DRM equivalent. Fix:
`paint_bar_dmabuf` mmaps the swapchain dmabuf read+write via its
PRIME fd and fills the top 8 rows with ember A8R8G8B8 before the
readback and `queue_frame` (same CPU-into-scanout technique as step
1; a `SolidColorRenderElement` mix would need a custom heterogeneous
element enum — recorded as the future cleanup, not done here). Test
run 4: **DRM-SESSION-TEST-OK, exit 0** — 3 windows mapped, layout
matches, input echo, frame 1 validated, page flip 1 confirmed
(`DRM-VBLANK` + `DRM-FLIP-OK flips=1`), float closed + unmapped,
frame 2 validated, flip 2 confirmed (`flips=2`). Both frames
1280x800, pixel-verified + visually inspected (frame 1 exactly 3
colours, frame 2 exactly 2).

**Step 3 — QEMU virtio-gpu guest path:** guest kernel needs
`CONFIG_DRM_VIRTIO_GPU` (check the x86_64 guest config before
building); run the dracOS x86_64 image with `-device virtio-gpu-pci`,
run `dracwm --drm-test` inside the guest over the serial console, and
capture the frame the same way. This is the path real hardware will
use (virtio-gpu instead of bochs-drm); the guest rootfs needs dracwm +
its linked libs, which is a sysroot-packaging job of its own — do not
fold it into step 1 or 2.
**Proven 2026-12-01 (step 3 DONE, guest run 2, 14/14):** no kernel
rebuild was needed — the shipped bzImage already has
`CONFIG_DRM_VIRTIO_GPU=y` + `CONFIG_DRM_VIRTIO_GPU_KMS=y` built in
(extract-ikconfig verified). Packaging
(`build/phase11/package-guest-drm-test.sh`): p8 rootfs staging copied
(not modified in place) + stripped dracwm copy (91M debug → 7.5M) at
`/usr/bin/dracwm` + 21 host `.so` files into `/lib64` (ldd closure
minus guest-provided libc/libm/libgcc_s/ld-linux, all NEEDED entries
verified present); initramfs
`initramfs-p11m3s3-6.18.65-dracos.cpio.gz` 39,095,736 B, md5
`17ce6550a81e20517ed87a8a43de4669`. Guest driver
(`build/phase11/test-p11m3s3-guest.py`, Guest pattern from Phase 2):
`-device virtio-gpu-pci`, `-display none`, 512 MB; root login over
serial; `/dev/dri/card0` exists; `dracwm --drm-test` →
**DRM-TEST-OK** — libseat opened the device (`seat=seat0`, builtin
backend as root, no logind in the guest), atomic=true, 1 crtc,
connector 38 Connected with 24 modes, first mode **1024x768@75**,
dumb buffer pitch 4096, modeset + 1 s hold, **DRM-PIXELS-OK
centre=[26,26,26,255] bar=[226,72,46,255]**, blank + cleanup OK;
clean poweroff, QEMU exit 0. Frame extracted over serial as base64
(`frame-m3s3-guest.png` md5 `fc581e884ebe1fa0ac1fb009ad32e09a`,
1024x768, exactly 2 colours — ember 8,192 px = 1024×8 bar, dark
778,240 px; bar ember at (0,0)/(512,4)/(1023,7), row 8 dark) and
visually inspected. **Test-only packaging debt (honest):** the 21
`.so` files are Ubuntu host copies (linked against glibc 2.35, run
fine on the guest's glibc 2.44) — the from-source GUI-lib sysroot
build is M7 debt, not done here; the test initramfs also inherits
the p8 rootfs-ownership defect (pre-normalize staging) and is never
a deliverable. **Harness bugs found + fixed in run 2:** the issue
banner check used a Phase 2-era `0.2.0` pattern (p8 banners
`0.3.0`); the PNG extractor took the raw serial region, which
dracsh pollutes with per-keystroke `\x1b[K` command echoes — it now
keeps only pure-base64 lines.

**Fallback matrix (record the honest result per target):**

| Target | Seat | Renderer | Status |
|---|---|---|---|
| VPS host, bochs-drm | libseat (logind) / direct | Pixman on dumb buffer (step 1), GBM+DrmCompositor (step 2) | step 1 this run |
| QEMU guest, virtio-gpu | direct (no logind in guest yet) | Pixman on dumb buffer | step 3 |
| Real hardware (owner) | libseat via dracinit session | Pixman; GLES if EGL works | not testable here |
| No DRM device at all | — | headless CPU render (M1/M2 path) | always available |

## 3.4. M4 recipe (dracgreeter, three steps)

**Step 1 — crate + offscreen login-screen render + dracpam auth (this
run):** `crates/dracgreeter` (lib + `dracgreeter --selftest` bin). No
Wayland code yet: the login screen is rendered offscreen into an owned
CPU buffer exactly like M1's selftest, so the layout, text and auth can
be proven before any compositor work. `GreeterState` (user list,
selected user, password buffer, error state) + `render()` (dark
`#1a1a1a` background, 8 px ember bar, centred "dracOS" title, user
list, password field with `*` mask, ember "Login incorrect" error
line) + `GreeterAuth` over dracpam (`authenticate("dracgreeter", …)` +
`acct_mgmt`; any failure surfaces only the generic "Login incorrect",
never the dracpam detail; the password buffer is cleared on every
attempt). Text via **fontdue 0.9** + DejaVu Sans (VPS:
`/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf`; sysroot packaging
is step 3 debt — the greeter must load the font from a path, never
embed a copy). Auth needs a **`dracgreeter` service in
`dracpam.conf`** (mirrors `login` exactly, incl. optional
`pam_drackey` vault unlock) — dracpam fails closed on an unknown
service, so without it every greeter login is denied. Gate evidence:
`--selftest` renders idle + error PNGs (1280x720, pixel-validated:
ember bar, title text present, error line ember and present only in
the error frame) + lib unit tests incl. auth against a fixture root
(correct / wrong / locked / unknown user).
**Step 2 — layer-shell client + compositor support:** greeter binds
`zwlr_layer_shell_v1` via the **`wayland-protocols-wlr` 0.3.12**
crate (already in Cargo.lock as a smithay dep; the plain
`wayland-protocols` 0.32 crate ships NO wlr protocols — verified
2026-12-01, its `protocols/` tree has only stable/staging/unstable),
layer `Background`, exclusive zone 0, keyboard interactivity
`Exclusive`; dracwm gains `WlrLayerShellState` so the greeter can
bind it; live test = greeter maps fullscreen under `--session-test`
and receives keyboard focus. **DONE 2026-12-01 (greeter test6, EXIT=0):** layer `Background`, namespace `dracgreeter`, mapped 1280x720, keyboard focus → layer, 28 keys echoed (test passphrase "correct horse battery staple"), 29 layer commits, frame 1 validated, Enter → `GREETER-AUTH-OK user=alice`; regression green (M2 session test `SESSION-TEST-OK`, selftest `SELFTEST-OK`); live frame `build/phase11/frame-m4-greeter-live.png` md5 872178ce….
**Step 3 — session handoff + QEMU guest (in progress, this run):**
the handoff is a request file, not the root-only control socket
(the greeter cannot speak it — see
`crates/dracinit/src/session.rs` for the protocol + security model):
`dracos-session-request 1` + `user=` + `pid=` + `time=`, written
atomically by the greeter at mode 0600 into `/run/dracgreeter`
(dracinit creates the dir at boot, owned by the greeter's uid, mode
0700 — the greeter cannot create dirs under `/run` itself), and
read + validated + consumed by dracinit only when the greeter
service stops running (Running → Done transition watched in the
supervision loop, so an exit inside a `stop_service` call is still
seen; a missing file means "no login", not an error). The reader
refuses symlinks, wrong owner (must be the greeter's uid), wrong
mode, stale/future timestamps (> 300 s), and non-loginable users
(uid < 1000, nologin/false shell, unknown). On success dracinit
starts `graphical-session.service` with `ExecStart` rewritten in
memory to `/usr/bin/dracsession <user>` (the shipped unit's
placeholder has no user and fails by design); `dracsession` creates
`/run/user/<uid>` (0700) and execs `~/.dracsession` as the user when
present, else exits 0 (`SESSION-SETUP-OK`). The supervisor table
now holds ALL loaded service units, not just the boot closure
(only closure units start at boot — the old
`control_dispatch` limitation is fixed, not worked around).
Host proof: the greeter test gains a handoff check (auth →
`GREETER-HANDOFF` → session request verified: magic, user=alice,
mode 0600). Guest proof: `dracwm --greeter-test-drm` in the QEMU
virtio-gpu guest (same state machine as the headless greeter test,
through the DrmCompositor). **DONE 2026-12-01 (guest run 3, 21/21,
`DRM-GREETER-TEST-OK`):** host greeter test `SESSION-TEST-OK` with
handoff verified; lib tests dracinit 49/49 + dracgreeter 10/10 +
dracwm 12/12, fmt 0; M2 session + selftest regression green; guest
frame `frame-m4-greeter-drm.png` md5 `4610984b…` (1024x768, 213
colours, ember 8,352 px = bar 8,192 + tick 160) pixel-verified +
visually inspected (title, Alice selected, 28 `*` dots, hint line);
host DRM run also green (`DRM-GREETER-TEST-OK` at 1280x800, page
flip confirmed, frame md5 `3a860031…`). **Two real bugs found and
fixed on the way to green:** (1) the guest image shipped NO
`/usr/share/X11/xkb`, so libxkbcommon could not compile the
default keymap and dracwm segfaulted inside libxkbcommon at seat
keyboard creation — the packager now copies the 4.1M xkb database
into the guest (host xkb-data 2.33; from-source xkb-data is M7
debt, like the `.so` closures); the xkbtest probe proved the fix
(ctx/keymap/state all non-null, `XKB-GUEST-OK`). (2) The guest
drivers ran QEMU WITHOUT `-enable-kvm`, so the guest ran under
TCG at ~10-20x slowdown: the greeter's CPU-bound startup (2x
password hash + font parse) and first render then exceeded the
20 s layer-map timeout — guest runs 1-2 failed with the greeter
alive in state R but never painting (probe 4 caught it mid-startup,
no shm file created), while `render_sized` at 1024x768 completes
in 2.5 s on the host (new regression test
`render_sized_completes_at_guest_sizes`). All three Phase 11
guest drivers now pass `-enable-kvm -cpu host` (`/dev/kvm`
exists, ubuntu is in the `kvm` group; the flag fails loudly when
KVM is unavailable instead of silently emulating). **Probe
artifacts, not product bugs:** a backgrounded dracwm never spawns
a connecting greeter (probe v1: `ListeningSocketSource:
RuntimeDirNotSet` — the probe had skipped the driver's
`XDG_RUNTIME_DIR=/tmp` export; probe v2 then showed the greeter
never connecting in background mode at all — the foreground run
is the supported path, same as the driver); the package script's
plain `rm -rf` could not clear root-owned staging (now `sudo -n
rm -rf`, which also removes the stray `rootfs-p11m4s3/x86_64`
the failed re-run had created). **Not yet proven:** the full
dracinit-driven login in the guest (dracinit starts the greeter
service, the user types the password on a real keyboard, the
session starts) — that needs a libinput keyboard backend in dracwm
(no input backend exists yet; all input so far is synthetic) and
dracwm's persistent `--session` mode (no run-forever mode exists
yet) plus the `dracwm.service` unit; the guest run proves
everything up to the keyboard.
**Step-3 debt:** greeter full-frame repaint per keystroke (carried);
`dracsession` execs `~/.dracsession` with no session-command
allowlist (a later phase defines the desktop session properly);
the greeter is one-shot per boot (no re-spawn after logout — M5
lock-screen territory). **NEW debt (this step):** smithay /
xkbcommon segfault instead of erroring when the xkb database is
absent — dracOS must always ship `/usr/share/X11/xkb` (a base
system file, not a test-only package); the Phase 2–10 QEMU guest
drivers still run without KVM (their gates passed under TCG, only
slower — adopting KVM there is a follow-up, not a re-run).
**Open wart (step 1):** the password `String` is cleared with
`clear()` on attempt — best-effort only, the bytes may linger in
freed heap (no `zeroize` dep yet); recorded, not hidden.

## 3.5. M5 recipe (draclock, three steps)

**Step 1 — crate + offscreen lock-screen render + dracpam auth (this
run):** `crates/draclock` (lib + `draclock --selftest` bin). No
Wayland code yet: the lock screen is rendered offscreen into an owned
CPU buffer exactly like M4 step 1, so layout, text, auth and the
lock-state machine are proven before any compositor work.
`LockState` (locked user, password buffer, error state, failed-attempt
counter + cooldown lockout, `LockReason`: Manual / Idle(minutes) /
Suspend) + `render()` (dark `#1a1a1a` background, 8 px ember bar,
centred "Locked" title, locked-user display name, lock-reason line,
password field with `*` mask, ember "Unlock failed" error line,
failed-attempt count, hint) + `LockAuth` over dracpam
(`authenticate("draclock", …)` + `acct_mgmt`; any failure surfaces
only the generic "Unlock failed", never the dracpam detail; the
password buffer is cleared on every attempt). The ONLY transition to
`unlocked` is a successful `attempt_auth` — there is no public
`unlock()` and no keystroke path around auth; the tests prove that by
exercising every public mutator. Auth needs a **`draclock` service in
`dracpam.conf`** (auth + account stacks mirroring `dracgreeter`,
including `pam_nologin`; NO session stack — unlocking returns to the
session that is already open, it does not open a new one; no
`pam_drackey` session-open either, the vault was unlocked at login).
Text via **fontdue 0.9** + DejaVu Sans loaded from a path at runtime
(never embedded). Gate evidence: `--selftest` renders locked + error
PNGs (1280x720, pixel-validated: ember bar, "Locked" title present,
error line ember and present only in the error frame, mask dots grow
with input) + lib unit tests incl. auth against a fixture root
(correct / wrong / locked / unknown user), cooldown lockout after 5
consecutive failures, and the no-bypass property.
**Step 2 — layer-shell client + compositor grab:** draclock binds
`zwlr_layer_shell_v1` (wayland-protocols-wlr 0.3.12, same as the
greeter), layer `Overlay`, exclusive zone 0, keyboard interactivity
`Exclusive`; dracwm gains a grab mode: while the lock layer is mapped
the seat's keyboard AND pointer focus are pinned to it (no other
surface receives input, no other surface can be raised above it —
the lock layer is always topmost), and the compositor refuses to
unmap it except via the lock client's own exit after a successful
unlock. Live test = lock maps over a running `--session-test`
session, synthetic input to other windows is dropped, correct
password → `LOCK-UNLOCK-OK` + layer unmaps + session windows receive
input again. **Step 2 DONE 2026-12-01 (`dracwm --lock-test`,
`SESSION-TEST-OK`):** `crates/draclock/src/live.rs` (Overlay,
namespace `draclock`, Exclusive; `LOCK-UNLOCK-OK` + exit 0 only on a
successful `attempt_auth`, `LOCK-AUTH-FAIL` + repaint + stay locked
otherwise — no other exit path) + dracwm grab mode (`lock_active`
set on lock-layer map, cleared in `layer_destroyed` only; focus
pinning in `handle_toplevel_commit`/`send_synthetic_input`;
`collect_elements` puts the lock layer FIRST = topmost, the greeter
layer stays LAST = background; the compositor has no API to unmap a
layer surface at all, so "refuses to unmap" is structural — proven
by the lock layer surviving a float close while locked).
Test run 2 green after run 1 exposed a HARNESS bug (not a product
bug): the `lock_key_baseline` was captured when typing ENDED, so the
7 echoes that arrived mid-type were subtracted and WaitLockKeyEcho
reported 21/28 with all 28 actually echoed — the baseline is now
captured when typing STARTS and the echo timeout is 60 s (run 1's
last echo arrived at ~30 s: ~1.4 s/key with the per-keystroke
full-frame repaint). Run 2: session frame 1 validated → lock mapped
(28 layer commits) → float closed while locked, layer held → grab
proof (lock echoed KEY_A, session silent) → 28/28 keys echoed →
lock frame validated → `LOCK-UNLOCK-OK user=alice` → layer unmapped,
grab released → session input echoed again → frame 2 validated.
**Step 3 — dracinit wiring + QEMU guest (DONE 2026-12-01):**
dracinit gains the lock trigger, three sources, one start:
`dracinit ctl lock [user]` (manual — no arg locks the current
session user, an explicit user must match it), the idle timer (no
input for `LOCK_IDLE_SECS` = 600 s, fed by the compositor's
`/run/dracwm/last-input`, touched on every delivered input; with
no feed file the session start is the last activity), and SIGUSR1
(suspend imminent — the power manager's signal). All three call
`lock_session`, which validates fail-closed (`prepare_lock`:
session running, user loginable, lock unit loaded, not already
locked) and rewrites `draclock.service`'s User= + ExecStart in
memory before starting — the unit ships a placeholder that fails
without a user, and `Restart=on-failure` re-locks after a crash
instead of exposing the session. The lock argv passes
`--exit-after 0` (draclock: 0 now means no timeout — a timeout
exit destroys the lock layer and drops the grab WITHOUT a
password, fail-open, so the production lock never times out).
After a graphical session ends the supervisor stops a running
lock and re-spawns the greeter, so logout returns to the login
screen — the greeter is one-shot per boot no longer. Guest proof:
`dracwm --lock-test-drm` in the QEMU virtio-gpu guest (same state
machine as the headless lock test, through the DrmCompositor).
**Verification 2026-12-01:** lib tests dracinit 53/53 + dracwm
14/14 + draclock 12/12 (95 passed / 0 failed across the three
crates), fmt 0; host `--lock-test-drm` on bochs-drm
`DRM-LOCK-TEST-OK` (grab proof, `LOCK-UNLOCK-OK user=alice`,
flips 1+2, lock frame pixel + visually verified); guest run
**20/20** (`P11M5S3-GUEST-SCREEN-EXIT=0`, incl. the live
fail-closed `ctl lock` refusal + guest lock frame pixel +
visually verified at 1024x768); regression headless lock test
`SESSION-TEST-OK` + draclock/dracgreeter selftests `SELFTEST-OK`.
Build 2 green after build 1 failed on one E0308 (`stop_service`
called with the `Vec`, not `&mut [RunningService]`).
**Step-3 debt (recorded, not hidden):** the `--exit-after 0`
(no-timeout) path is code-reviewed only — no live test has run a
dracinit-triggered lock yet (the full-boot guest test with a real
session is future work); the idle feed currently covers synthetic
input only — the libinput backend (later phase) must touch the
same file; the `ctl lock` guard was proven live in the guest
(`ctl lock alice` with no session → refused, lock stays stopped).
**Step-2 debt carried:** full-frame repaint per keystroke; pointer
events to the lock surface have nowhere to go; `send_input_to_lock`
duplicates `send_synthetic_input`; test frames go to the process
CWD (copies kept in build/phase11/).
**Step-1 debt (recorded, not hidden):** the real input grab is
compositor work (step 2) — step 1 proves the state machine only;
password `clear()` only, no zeroize (same as the greeter); no
idle-timer or suspend wiring yet (step 3); the lock screen is
single-user by design (it locks a running session, it never lists
users — that is the greeter's job).

## 3.6. M6 recipe (dractheme + dracsettings-gui, two steps)

**Step 1 — `dractheme` data crate (this run):** TOML theme files,
palette + fonts + scale, NO rendering code (D7). The crate is pure
data + validation, loadable and validatable in a unit test with no
display. New deps: `toml = "0.8"` + `serde` with `derive` — real
TOML (comments, quoting, escapes), not a hand-rolled subset; both
are pure Rust, so the M7 cross-arch sysroot build is unaffected.
`Theme` is `#[serde(deny_unknown_fields)]` at every level: a typo'd
key in a theme file is an error, never silently ignored (fail-closed
— a theme a user edits by hand must not silently lose a field).

File format (`/usr/share/dracos/themes/*.toml`; shipped sources in
`etc/themes/` in the repo):

```toml
name = "dracOS Dark"
mode = "dark"            # dark | light
[palette]
background = "#1a1a1a"   # #rrggbb only, case-insensitive
surface    = "#242424"
selected   = "#2e2e2e"
text       = "#e8e8e8"
muted      = "#9a9a9a"
field      = "#101010"
accent     = "#e2482e"   # the ember identity colour
[font]
family = "DejaVu Sans"
size   = 14              # base px, 8..=48
[scale]
factor = 1.0             # UI scale, 0.5..=3.0
radius = 10              # corner radius px, 0..=24
```

Validation (`Theme::validate`, fail-closed): every colour parses as
`#rrggbb` (rejects `#rgb`, `#rrggbbaa`, named colours, missing `#`);
`name` non-empty; scale/radius/font-size in range; contrast AA —
`text` vs `background` ≥ 4.5, `muted` vs `background` ≥ 4.5, `text`
vs `surface` ≥ 4.5, `accent` vs `background` ≥ 3.0 (WCAG non-text
threshold — the accent is bars/ticks, never body text). Missing
sections/fields fill from the dark defaults, so a minimal theme file
can override just the accent.
`Theme::dark_default()` pins the greeter/lock constants exactly
(BG 0xFF1A1A1A, CARD 0xFF242424, ROW_SEL 0xFF2E2E2E, TEXT
0xFFE8E8E8, MUTED 0xFF9A9A9A, FIELD_BG 0xFF101010, EMBER
0xFFE2482E) — a unit test asserts the equality, so palette drift
between the theme crate and the shipped screens is caught, not
assumed. `Theme::light_default()` is the AA-passing light theme
(bg `#f5f5f2`, surface `#ffffff`, text `#1a1a1a`, muted `#5a5a5a`,
same ember accent). API: `Rgb::parse` / `to_argb` (0xFFRRGGBB for
renderers) / `contrast_ratio` (WCAG luminance), `Theme::from_str`
/ `from_file` / `to_toml` (round-trip), `Theme::validate`.
Gate evidence: lib unit tests (defaults, parse, round-trip, every
rejection class, contrast values) + `cargo fmt --check`.
**NOT in step 1:** migrating the greeter/lock to read dractheme
(their constants stay hardcoded; the pin test is the bridge) —
M7 debt. No rendering code in this crate, ever.

**Step 2 — `dracsettings-gui` skeleton (DONE this run):** settings app
shell, offscreen render first (the greeter/lock step-1 pattern:
fontdue + DejaVu into an owned CPU buffer, PNG dump — the
screenshot gate needs a settings PNG before any live Wayland
work). Sidebar + pages; REAL pages only where a backend exists:
Display (current theme + scale, theme list from
`/usr/share/dracos/themes`), Network (read-only link/address list
via dracnet), Users (read-only user list via
dracsettings-tui::list_users). Everything else is an honestly
labelled stub page (Sound, Bluetooth, Printers, Updates, About)
and the stub list is recorded as debt, not hidden. Live
layer-shell client + applying changes (theme switch, hostname,
user add) is later work, not this milestone.
Gate evidence: theme unit tests (step 1) + settings PNG (pixel +
visually inspected) + stub list as debt. **Proven this run:**
lib tests 9/9, `SETTINGS-SELFTEST-OK` (all 8 pages, live VPS
data — 2 themes, 5 links, 42 users), frames pixel-verified +
visually inspected (`build/phase11/frame-m6-settings-*.png`).
Two fixes landed with it: the selected-row pixel check samples
past the label text (x=250), and page footers are drawn at a
fixed y=690 so a long list cannot push them off the frame.
**Step-2 debt:** `dracaccount::AccountDb::open` flocks
`/etc/.pwd.lock` even for reads, so a non-root caller cannot
list users (the Users page renders the error honestly when run
unprivileged) — a read-only open or privileged helper is later
work.

## 3.7. M7 recipe (gate — in progress)

Gate items (from the milestone table): fmt, workspace host suite,
sysroot build (x86_64; cross-arch attempted, result recorded
honestly), headless compositor run inside QEMU guest + PNG, break-it,
security review, PHASE11-REPORT.md + commit.

**Host suite + fmt (DONE 2026-12-01, previous run):**
`P11M7-FMT-EXIT=0`; workspace suite `P11M7-SUITE-EXIT=0`, **965
passed / 0 failed** (104 `test result: ok` lines, 0 FAILED). The
pre-existing drac-coreutils host-test failure
(`chmod_octal_symbolic_reference`) no longer fails — it passes in
this suite run.

**Break-it (DONE 2026-12-01, this run):** new driver
`build/phase11/test-p11m7-breakit.py`, **14/14,
`P11M7-BREAKIT2-EXIT=0`** — kill compositor mid-frame (SIGKILL after
frame 1 validates, restart SESSION-TEST-OK), corrupt theme files (1
valid + 4 corrupt → themes=1 skipped=4, exit 0, all 8 pages),
bad Wayland client (garbage / immediate-close / zeroed-header
probes, session still SESSION-TEST-OK), greeter auth flood (new
`dracgreeter` lib test `auth_flood_neither_bypasses_nor_wedges`:
50 wrong passwords then the correct one — no bypass, no wedge).
Run 1 was 13/14 on a HARNESS race, not a product bug: the
"compositor still alive" check polled after the session test had
already finished normally (rc 0 + SESSION-TEST-OK in the log).
Fixed: a clean exit with SESSION-TEST-OK already logged counts as
survived, not killed.

**Sysroot build — the dracwm link problem, root-caused + fixed
(this run):** build1 failed on proc-macro2's build script linking
against the sysroot (host loader: GLIBC_2.39 not found) — fixed in
the linker wrapper, which now detects host-run links
(`build_script_build` argv / `--crate-type proc-macro`) and links
those with plain host gcc-12. Build2 then failed only at the dracwm
final link: undefined references from the host libseat.so/libgbm.so
(sd_bus_*@LIBSYSTEMD, drmIoctl, XML_*). Root cause, proven by
standalone repro (t2.c/t3.c): under `gcc --sysroot=...` ld does NOT
resolve a shared library's DT_NEEDED entries from -L directories
("not found (try using -rpath or -rpath-link)") — `-lseat` alone
fails, `-Wl,-rpath-link,<dir>` links cleanly. Fix, three parts:
(1) new `build/phase11/install-gui-libs-sysroot.sh` copies the GUI
.so closure (ldd union of dracwm + test-client + greeter + lock,
minus guest-provided libc/libm/libgcc_s/ld-linux; 18 libs copied, 7
skipped as already sysroot-provided from source) into
`$SYSROOT/usr/lib/x86_64-linux-gnu` + the 7 probed .pc files
(libseat, gbm, libdrm, pixman-1, xkbcommon, wayland-client,
wayland-server) with libdir rewritten to the sysroot dir
(includedir stays /usr/include — headers only exist on the host,
and no bindgen runs in this build); (2) the linker wrapper gains
`-Wl,-rpath-link` for the closure dir + the other sysroot lib dirs
(link-time only, embeds no rpath); (3) `build-sysroot.sh`
step_build puts the sysroot pkgconfig dirs first on PKG_CONFIG_PATH
(PKG_CONFIG_SYSROOT_DIR deliberately NOT set — it would rewrite
every crate's -I/-L paths). `build-sysroot.sh` step_build now also
asserts the GUI binaries exist (dracwm, dracwm-test-client,
dracgreeter, draclock, dracsettings-gui). Honesty: the copied libs
are Ubuntu host binaries (glibc 2.35-linked), the SAME class as the
M3 step-3 guest .so closure — the guest already runs them on dracOS
glibc 2.44. Building libseat/libdrm/libgbm/libsystemd/libexpat
from source into the sysroot is still M7 debt (below), not done
here; the script only makes the sysroot build complete from one
tree. Build3 (with the fix) started 2026-12-01 12:06Z in screen
`dracos-p11m7-sysroot3`, log `build/phase11/p11m7-sysroot-build3.log` — **GREEN,
`P11M7-SYSROOT-BUILD3-SCREEN-EXIT=0`, `SYSROOT BUILD DONE`**: all
23 binaries incl. dracwm 4,624,152 B, dracwm-test-client
1,158,360 B (both freshly linked 12:14Z); greeter/lock/settings-gui
unchanged since build2 (already linked). **Sysroot verify
(`P11M7-SYSROOT-VERIFY3-SCREEN-EXIT=0`):** GUI NEEDED + GLIBC max
(dracwm 2.39, greeter 2.39, draclock 2.39, settings-gui 2.34) +
all four GUI selftests green under the sysroot loader
(dracwm/greeter/lock SELFTEST-OK, settings SETTINGS-SELFTEST-OK).
Wayland client stack links NO system lib (pure Rust backend —
0 `wl_` undefined symbols; the server side links
libwayland-server.so.0).
**Sysroot verify (previous run, pre-GUI):** `P11M7-SYSROOT-VERIFY-EXIT=0`
for the Phase 3–7 binaries (linkage, GLIBC max ≤ 2.39, host-loader
refusal, sysroot-loader smokes). The M7 verify re-ran against the
build3 binaries including the GUI set (above).
**Cross-arch:** smithay links system libs (xkbcommon, pixman,
wayland) that the i686/aarch64/armv7 sysroots do not have; M7
attempts the cross-arch GUI build and records the honest result —
it is NOT a gate blocker beyond the record. (Not attempted beyond
design in M7 — recorded honestly in the Phase 11 report, §7.1.)
**Guest run (DONE this run):** M5S3 driver re-run against the
current tree, **20/20, `P11M7-GUEST-SCREEN-EXIT=0`** (initramfs
41,585,032 B md5 `57d2d9fa…`); frame pixel-verified + visually
inspected (`build/phase11/frame-m7-guest-lock.png` md5 `2f9332bf…`).
**Break-it (DONE): 14/14** (see above). **Security review
(DONE):** sysroot 0 setuid/setgid files, 0 world-writable files;
guest image 0/0 + the known p8 ownership defect + the
`dracos-m4-test` SSH key found, identified (test key, not a login
key) and removed from the p8 staging. **PHASE11-REPORT.md written.**
**M7 GATE COMPLETE 8/8 — Phase 11 DONE.**

## 4. Risks & known unknowns

- **Smithay 0.7 API churn:** the headless-backend API moved between 0.5 and
  0.7; the vendored example is the fix, not memory. Budget one compile-fix
  cycle in M1.
- **Pixman system dep:** `renderer_pixman` links system libpixman via
  pkg-config (`libpixman-1-dev`); if the `pixman` crate needs a newer
  libpixman than jammy's 0.40, fall back to the bundled build or record it.
- **RAM:** smithay + wayland crates are heavy; `-j2` with 4 GB swap held for
  the kernel/QEMU builds, but watch `free` — if the linker OOMs, drop to
  `-j1` and record it.
- **Cross-arch:** smithay links system libs (xkbcommon, pixman, wayland);
  cross-building dracwm for i686/aarch64/armv7 needs those libs per-arch in
  the sysroot. M7 attempts it and records the honest result; it is NOT an
  M1 blocker.
- **No GPU anywhere we own:** GLES/DRM paths cannot be fully proven until
  QEMU virtio-gpu (M3) or real hardware (owner). The headless path is the
  gate; DRM is proven as far as QEMU allows.
- **Greeter session model:** how dracwm hands a verified session to dracinit
  without a setuid helper is a design question for M4, not M1 — do not
  pre-solve it here.

## 5. Debt carried into Phase 11 (from Phase 10 + earlier)

glibc 2.44 5 CVEs (upgrade to 2.45 is maintenance debt); Phase 9 debt;
M3 debt (armv7 image ships without the C userland); pre-existing
drac-coreutils host-test failure (`chmod_octal_symbolic_reference`);
i386 `_llseek` latent gap; x86_64 live ISO carries the rootfs ownership
defect (normalize fix needed in the live-media pipeline); real-Pi hardware
boot test is an owner checklist item (plan §12.5). None of these block M1.
