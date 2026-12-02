//! DRM/KMS backend probe (Phase 11 M3, step 1).
//!
//! `--drm-test` opens a real DRM device (`/dev/dri/card0` by default,
//! `DRACWM_DRM_DEVICE` overrides) through a libseat session — direct open
//! as a documented fallback when no seat is available — enumerates the
//! connectors/crtcs/modes, modesets a dumb scanout buffer rendered with the
//! PixmanRenderer, holds the frame for one second, dumps the presented
//! buffer to `frame-m3-drm.png` (a true screenshot of the scanout memory,
//! not a CPU-side re-render), then blanks the crtc again.
//!
//! This proves the whole KMS stack end to end on real hardware: seat,
//! DRM master, resource enumeration, dumb-buffer allocation, mmap render,
//! modeset, page-flip-visible frame. The production compositor path —
//! `DrmCompositor` + `DrmSurface` in the session loop — is step 2
//! (`DrmBackend` + `run_drm_session_test` below); it builds on the
//! device/session code proven here. (Step 2 uses the dumb-buffer
//! swapchain on the bochs target; the GBM findings are in the
//! `DrmSessionCompositor` docs and design doc §3.3. The ember accent
//! bar is painted into the swapchain dmabuf by `paint_bar_dmabuf` — the
//! element list cannot carry it without a heterogeneous element enum.)
//!
//! API evidence (vendored Smithay 0.7.0 source + drm 0.14, read on the
//! VPS 2026-12-01, not memory):
//! - `LibSeatSession::new()` -> `(LibSeatSession, LibSeatSessionNotifier)`;
//!   the session holds only a `Weak` to its internal state, so the
//!   notifier MUST stay alive for the whole test or `Session::open`
//!   fails. `Session::open(path, OFlags)` returns an `OwnedFd`.
//! - `DrmDeviceFd::new(DeviceFd)` tries to acquire the DRM master lock
//!   itself and tolerates failure on newer kernels (it only warns).
//! - `DrmDevice::new(fd, disable_connectors)` probes atomic support
//!   (`SMITHAY_USE_LEGACY=1` forces the legacy path) and reads the
//!   resource handles; `DrmDevice::is_atomic()` reports which won.
//! - `DrmDeviceFd` implements `drm::control::Device`, so resource
//!   enumeration (`resource_handles`, `get_connector`), modeset
//!   (`set_crtc`) and dumb-buffer mapping (`map_dumb_buffer`) all go
//!   through the fd directly.
//! - `DumbBuffer` (drm 0.14) is created with `create_dumb_buffer`, mapped
//!   with `map_dumb_buffer(&mut buf)` (it takes `&mut`, and smithay's
//!   `DumbBuffer` wrapper exposes no `&mut` handle — so step 1 uses the
//!   drm crate's own buffer type directly), attached with the legacy
//!   `add_framebuffer(&buf, 24, 32)`, and freed with
//!   `destroy_dumb_buffer`. `DumbMapping` derefs to `&mut [u8]` and
//!   munmaps on drop, so the mapping must stay alive through the PNG
//!   readback.
//! - Blanking pattern (from `backend/drm/device/legacy.rs`):
//!   `set_crtc(crtc, None, (0, 0), &[], None)`.

use std::os::unix::io::{AsRawFd, OwnedFd};
use std::path::Path;
use std::thread;
use std::time::Duration;

use drm::buffer::{Buffer as DrmBuffer, DrmFourcc};
use drm::control::{
    connector, crtc, dumbbuffer::DumbMapping, framebuffer, Device as ControlDevice, Mode,
};
use rustix::fs::OFlags;
use smithay::backend::allocator::dmabuf::{AsDmabuf, Dmabuf};
use smithay::backend::allocator::dumb::DumbAllocator;
use smithay::backend::drm::compositor::{
    DrmCompositor, FrameError, FrameFlags, PrimaryPlaneElement,
};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::{Bind, Color32F, Frame as _, ImportDma, Renderer};
use smithay::backend::session::{
    libseat::{LibSeatSession, LibSeatSessionNotifier},
    Session,
};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Subpixel};
use smithay::utils::{DeviceFd, Physical, Rectangle, Size, Transform};

use crate::session::{
    install_live_shutdown_handler, run_session, DracWm, SessionConfig, TestMode,
    LIVE_DESKTOP_APPS_DIR, LIVE_DESKTOP_FRAME,
};
use crate::{frame_is_valid, pixel_at, ACCENT_BAR_HEIGHT, COLOR_BACKGROUND, COLOR_EMBER};

/// Default DRM device node (the VPS's bochs VGA is `/dev/dri/card0`).
pub const DEFAULT_DRM_DEVICE: &str = "/dev/dri/card0";
/// How long the modeset frame stays live on the display before the PNG
/// dump (the flip must be real, not a stillborn modeset).
pub const DRM_HOLD_SECS: u64 = 1;
/// PNG evidence file, written to the current directory.
pub const DRM_FRAME_PNG: &str = "frame-m3-drm.png";

fn f32_from_u8(v: u8) -> f32 {
    v as f32 / 255.0
}

/// Render the M1 frame (dark background + ember accent bar) with the
/// PixmanRenderer directly into `pixels`, a `width` x `height` A8R8G8B8
/// buffer with `rowstride_bytes` per row.
fn render_into(
    pixels: &mut [u32],
    width: u32,
    height: u32,
    rowstride_bytes: usize,
) -> Result<(), String> {
    // pixman::Image::from_slice_mut borrows the slice; Bind requires
    // Image<'static, 'static>, so the caller must hand us a slice whose
    // storage outlives this call (the dumb-buffer mapping does).
    let pixels_static: &'static mut [u32] = unsafe { std::mem::transmute(pixels) };
    let mut image = pixman::Image::from_slice_mut(
        pixman::FormatCode::A8R8G8B8,
        width as usize,
        height as usize,
        pixels_static,
        rowstride_bytes,
        false,
    )
    .map_err(|_| "pixman Image::from_slice_mut failed".to_string())?;

    let mut renderer = PixmanRenderer::new().map_err(|e| format!("PixmanRenderer::new: {e:?}"))?;
    let bg = Color32F::new(
        f32_from_u8(COLOR_BACKGROUND[0]),
        f32_from_u8(COLOR_BACKGROUND[1]),
        f32_from_u8(COLOR_BACKGROUND[2]),
        f32_from_u8(COLOR_BACKGROUND[3]),
    );
    let ember = Color32F::new(
        f32_from_u8(COLOR_EMBER[0]),
        f32_from_u8(COLOR_EMBER[1]),
        f32_from_u8(COLOR_EMBER[2]),
        f32_from_u8(COLOR_EMBER[3]),
    );
    let mut target = renderer
        .bind(&mut image)
        .map_err(|e| format!("PixmanRenderer::bind: {e:?}"))?;
    let size = Size::<i32, Physical>::from((width as i32, height as i32));
    let mut frame = renderer
        .render(&mut target, size, Transform::Normal)
        .map_err(|e| format!("PixmanRenderer::render: {e:?}"))?;
    frame
        .clear(bg, &[Rectangle::from_size(size)])
        .map_err(|e| format!("frame.clear background: {e:?}"))?;
    frame
        .clear(
            ember,
            &[Rectangle::new(
                (0, 0).into(),
                (width as i32, ACCENT_BAR_HEIGHT as i32).into(),
            )],
        )
        .map_err(|e| format!("frame.clear accent bar: {e:?}"))?;
    let sync = frame.finish().map_err(|e| format!("frame.finish: {e:?}"))?;
    drop(sync);
    drop(target);
    // The Image borrows the mapping; drop it before the caller reads the
    // mapping back (pixman wrote synchronously, the pixels are final).
    drop(image);
    Ok(())
}

/// Convert A8R8G8B8 u32s (little-endian memory order B,G,R,A) with a
/// `stride_u32` pitch to contiguous RGBA8 bytes.
fn a8r8g8b8_to_rgba(pixels: &[u32], width: u32, height: u32, stride_u32: usize) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let p = pixels[y * stride_u32 + x];
            rgba.push(((p >> 16) & 0xff) as u8); // R
            rgba.push(((p >> 8) & 0xff) as u8); // G
            rgba.push((p & 0xff) as u8); // B
            rgba.push(((p >> 24) & 0xff) as u8); // A
        }
    }
    rgba
}

/// Open the DRM device: libseat session first, direct open as fallback.
/// Returns the fd, which path was used, and — on the libseat path — the
/// session + notifier that opened it. The notifier MUST stay alive while
/// the session is used (the session holds only a `Weak` to its internal
/// state), so callers keep both: the DRM backend owns the notifier for
/// the whole run, and the libinput backend mints its session handle
/// from it (`LibSeatSessionNotifier::session()`). The direct-open path
/// has no session (`None`) — the libinput backend cannot be built
/// there, and `--live-desktop` fails honestly instead.
/// (Phase 14 M4a: previously both were forgotten here; the fd stayed
/// open either way, but the session was unreachable for input.)
fn open_drm_device(
    path: &Path,
) -> Result<
    (
        OwnedFd,
        &'static str,
        Option<(LibSeatSession, LibSeatSessionNotifier)>,
    ),
    String,
> {
    match LibSeatSession::new() {
        Ok((mut session, notifier)) => {
            // The notifier MUST stay alive while the session is used (the
            // session holds only a Weak to its internal state). Both are
            // returned to the caller now instead of forgotten: the fd is
            // already open, and the seat must not be dropped mid-run.
            match session.open(path, OFlags::RDWR | OFlags::CLOEXEC) {
                Ok(fd) => {
                    println!("DRM-SESSION=libseat seat={}", session.seat());
                    return Ok((fd, "libseat", Some((session, notifier))));
                }
                Err(e) => {
                    eprintln!("DRM-SESSION libseat open failed ({e:?}); trying direct open");
                }
            }
        }
        Err(e) => {
            eprintln!("DRM-SESSION libseat unavailable ({e:?}); trying direct open");
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("direct open of {}: {e}", path.display()))?;
    println!("DRM-SESSION=direct (no seat; process must be in the video group)");
    Ok((OwnedFd::from(file), "direct", None))
}

/// Pick the first connected connector with modes, its first mode, and a
/// crtc for it (the connector's current encoder's crtc, else the first
/// crtc in the resource list).
fn pick_output(
    fd: &DrmDeviceFd,
) -> Result<(connector::Handle, Mode, crtc::Handle, String), String> {
    let resources = fd
        .resource_handles()
        .map_err(|e| format!("resource_handles: {e:?}"))?;
    for &conn_handle in resources.connectors() {
        let info = fd
            .get_connector(conn_handle, true)
            .map_err(|e| format!("get_connector {conn_handle:?}: {e:?}"))?;
        let state = info.state();
        let modes = info.modes();
        println!(
            "DRM-CONNECTOR id={:?} state={state:?} modes={} encoders={:?}",
            conn_handle,
            modes.len(),
            info.encoders()
        );
        if state != connector::State::Connected || modes.is_empty() {
            continue;
        }
        let mode = modes[0];
        let (mw, mh) = mode.size();
        println!(
            "DRM-MODE connector={:?} {}x{}@{}",
            conn_handle,
            mw,
            mh,
            mode.vrefresh(),
        );
        let crtc_handle = match info.current_encoder() {
            Some(enc) => {
                let enc_info = fd
                    .get_encoder(enc)
                    .map_err(|e| format!("get_encoder {enc:?}: {e:?}"))?;
                match enc_info.crtc() {
                    Some(c) => c,
                    None => {
                        return Err(format!(
                            "connector {conn_handle:?} encoder {enc:?} has no crtc"
                        ))
                    }
                }
            }
            None => *resources
                .crtcs()
                .first()
                .ok_or("device has no crtcs at all")?,
        };
        let name = format!("connector-{conn_handle:?}");
        return Ok((conn_handle, mode, crtc_handle, name));
    }
    Err("no connected connector with modes found".to_string())
}

pub fn run_drm_test() -> Result<(), String> {
    let device_path =
        std::env::var("DRACWM_DRM_DEVICE").unwrap_or_else(|_| DEFAULT_DRM_DEVICE.to_string());
    let path = Path::new(&device_path);
    println!("DRM-DEVICE={device_path}");

    let (fd, _via, _libseat) = open_drm_device(path)?;
    // `_libseat` stays bound for the whole probe: dropping the
    // session/notifier early could revoke the device mid-test.
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (device, _notifier) =
        DrmDevice::new(drm_fd.clone(), false).map_err(|e| format!("DrmDevice::new: {e:?}"))?;
    println!(
        "DRM-DEVICE-OK atomic={} crtcs={}",
        device.is_atomic(),
        device.crtcs().len()
    );

    let (conn_handle, mode, crtc_handle, _name) = pick_output(&drm_fd)?;
    let (width, height) = mode.size();
    let width = width as u32;
    let height = height as u32;
    println!("DRM-OUTPUT connector={conn_handle:?} crtc={crtc_handle:?} mode={width}x{height}");

    // Dumb scanout buffer at the mode size (drm crate's own buffer type:
    // smithay's DumbBuffer wrapper cannot hand out the &mut that
    // map_dumb_buffer requires — see the module docs).
    let mut dumb = drm_fd
        .create_dumb_buffer((width, height), drm::buffer::DrmFourcc::Argb8888, 32)
        .map_err(|e| format!("create_dumb_buffer: {e:?}"))?;
    let pitch = dumb.pitch();
    println!(
        "DRM-BUFFER dumb {}x{} pitch={pitch} format=Argb8888",
        dumb.size().0,
        dumb.size().1
    );
    let fb_handle: framebuffer::Handle = drm_fd
        .add_framebuffer(&dumb, 24, 32)
        .map_err(|e| format!("add_framebuffer: {e:?}"))?;

    // Map the buffer and render the M1 frame straight into scanout memory.
    // The mapping derefs to &mut [u8] and munmaps on drop, so it stays
    // alive until after the PNG readback below.
    let mut mapping: DumbMapping = drm_fd
        .map_dumb_buffer(&mut dumb)
        .map_err(|e| format!("map_dumb_buffer: {e:?}"))?;
    let bytes: &mut [u8] = &mut mapping;
    let stride_u32 = (pitch / 4) as usize;
    let pixel_count = stride_u32 * (height as usize);
    let pixels: &mut [u32] =
        unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr() as *mut u32, pixel_count) };
    render_into(pixels, width, height, pitch as usize)?;
    println!("DRM-RENDER-OK {}x{} into scanout buffer", width, height);

    // Modeset: show the buffer on the connector.
    drm_fd
        .set_crtc(
            crtc_handle,
            Some(fb_handle),
            (0, 0),
            &[conn_handle],
            Some(mode),
        )
        .map_err(|e| format!("set_crtc: {e:?}"))?;
    println!("DRM-MODESET-OK crtc={crtc_handle:?} fb={fb_handle:?}");
    thread::sleep(Duration::from_secs(DRM_HOLD_SECS));

    // True screenshot: read the presented scanout memory back.
    let rgba = a8r8g8b8_to_rgba(pixels, width, height, stride_u32);
    if !frame_is_valid(width, height, &rgba) {
        return Err("scanout buffer failed pixel validation (ember bar / background)".to_string());
    }
    println!(
        "DRM-PIXELS-OK centre={:?} bar={:?}",
        pixel_at(&rgba, width, width / 2, height / 2),
        pixel_at(&rgba, width, width / 2, 0)
    );
    image::save_buffer(DRM_FRAME_PNG, &rgba, width, height, image::ColorType::Rgba8)
        .map_err(|e| format!("writing {DRM_FRAME_PNG}: {e}"))?;
    println!("DRM-FRAME={DRM_FRAME_PNG} {width}x{height}");

    // Blank the crtc again so the VPS console is left as we found it.
    drm_fd
        .set_crtc(crtc_handle, None, (0, 0), &[], None)
        .map_err(|e| format!("blank set_crtc: {e:?}"))?;
    println!("DRM-BLANK-OK");
    // Release the scanout resources: unmap first (the mapping borrows the
    // buffer), then destroy the framebuffer and the dumb buffer. The fd
    // close at process exit would free them anyway; explicit cleanup keeps
    // a repeated --drm-test run from leaking GEM objects.
    drop(mapping);
    drm_fd
        .destroy_framebuffer(fb_handle)
        .map_err(|e| format!("destroy_framebuffer: {e:?}"))?;
    drm_fd
        .destroy_dumb_buffer(dumb)
        .map_err(|e| format!("destroy_dumb_buffer: {e:?}"))?;
    println!("DRM-CLEANUP-OK");
    println!("DRM-TEST-OK");
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 11 M3, step 2: DrmCompositor in the session loop (dumb-buffer
// swapchain on the bochs target; the GBM findings are in the
// DrmSessionCompositor docs + design doc §3.3).
// ---------------------------------------------------------------------------

/// PNG evidence files for the DRM session test, written to the current
/// directory (same frames as the M2 headless test, rendered through the
/// DrmCompositor onto the real KMS output instead of a CPU buffer).
pub const DRM_SESSION_FRAME1: &str = "frame-m3-drm-session.png";
pub const DRM_SESSION_FRAME2: &str = "frame-m3-drm-session-after-unmap.png";

/// PNG evidence files for the DRM greeter test (M4 step 3): the
/// composited greeter frame (frame 1). Frame 2 is never rendered in
/// Greeter mode — the test ends after auth + handoff, it has no
/// after-unmap phase — but the config still names it.
pub const DRM_GREETER_FRAME1: &str = "frame-m4-greeter-drm.png";
pub const DRM_GREETER_FRAME2: &str = "frame-m4-greeter-drm-after.png";
pub const DRM_LOCK_FRAME1: &str = "frame-m5-lock-drm-session.png";
pub const DRM_LOCK_FRAME2: &str = "frame-m5-lock-drm-after-unlock.png";
pub const DRM_LOCK_FRAME: &str = "frame-m5-lock-drm-live.png";

/// The concrete DrmCompositor type for the dumb-buffer backend:
/// `DumbAllocator` swapchain, `DrmDeviceFd` as the framebuffer exporter
/// (smithay implements `ExportFramebuffer<DumbBuffer>` for the device fd
/// itself), `()` user data on queued frames, and the DrmDeviceFd as the
/// cursor-plane GBM device type (no cursor plane is created — `None` is
/// passed for the cursor GBM device — but the type parameter still has to
/// name a device type).
///
/// Why dumb buffers and not GBM on this target (proven 2026-12-01, see
/// design doc §3.3): the VPS's bochs-drm runs mesa's kmsro GBM backend,
/// which rejects `GBM_BO_USE_WRITE` (EINVAL) and whose primary plane
/// advertises only the `Invalid` modifier — so a GBM swapchain buffer
/// carries modifier `Invalid`, and PixmanRenderer hard-requires `Linear`
/// (`import_dmabuf` returns `UnsupportedModifier(Invalid)`). Dumb buffers
/// are linear by definition and `DumbAllocator` tags them `Linear`, so
/// Pixman renders into them. The GBM allocator itself was proven working
/// on this target (create + dmabuf export OK with `SCANOUT|RENDERING`);
/// the block is the Pixman↔GBM modifier handshake on this driver, and
/// GLES is the GBM renderer for such hardware (a later step, not this
/// one). On real hardware with a real GPU driver the GBM path is the one
/// to use; the allocator choice is per-target, recorded in §3.3.
pub type DrmSessionCompositor = DrmCompositor<DumbAllocator, DrmDeviceFd, (), DrmDeviceFd>;

/// The DRM backend for the session test: the KMS device + surface, the
/// dumb-buffer allocator, and the DrmCompositor that renders the session's
/// tiled windows onto the real output.
pub struct DrmBackend {
    /// Kept alive for the whole session. The surface and the notifier hold
    /// Arcs to the device internals, but the handle itself is the session
    /// activation state; dropping it early would be guessing, not knowing.
    _device: DrmDevice,
    compositor: DrmSessionCompositor,
    width: u32,
    height: u32,
    /// Set by the page-flip event handler; cleared by the test loop once
    /// it has seen the flip.
    pub flip_received: bool,
    /// Page flips seen so far.
    pub flips: u32,
    /// First DRM-side error surfaced to the test loop (event errors and
    /// `frame_submitted` failures land here instead of panicking the
    /// calloop callback).
    pub error: Option<String>,
    /// The libseat session notifier that opened the DRM device (M4a):
    /// it owns the shared session state, so it must stay alive for
    /// the whole run — the libinput backend mints its session handle
    /// from it (`libseat_session()`). `None` when the device was
    /// opened directly with no seat (then there is no input backend).
    libseat_notifier: Option<LibSeatSessionNotifier>,
}

impl DrmBackend {
    /// A session handle sharing the DRM session's seat, for the
    /// libinput backend — or `None` when the DRM device was opened
    /// directly with no seat.
    pub fn libseat_session(&self) -> Option<LibSeatSession> {
        self.libseat_notifier.as_ref().map(|n| n.session())
    }
}

fn color32f(c: [u8; 4]) -> Color32F {
    Color32F::new(
        f32_from_u8(c[0]),
        f32_from_u8(c[1]),
        f32_from_u8(c[2]),
        f32_from_u8(c[3]),
    )
}

/// Paint the compositor's ember accent bar (top `ACCENT_BAR_HEIGHT`
/// rows) into a swapchain dmabuf: mmap the PRIME fd read+write and fill
/// the rows with the ember A8R8G8B8 word. `DrmCompositor::render_frame`
/// takes a single clear colour plus one homogeneous element list, so the
/// bar — compositor chrome, not a client surface — cannot ride along as
/// a render element without a custom heterogeneous element enum (a
/// `SolidColorRenderElement` + `WaylandSurfaceRenderElement` mix); the
/// bar is therefore painted into the scanout buffer with the same CPU
/// technique step 1 proved for the whole frame. The swapchain buffer is
/// dumb-backed and linear, so the PRIME fd is mappable; Pixman rendering
/// is synchronous, so painting after `render_frame` and before
/// `queue_frame` cannot race the scanout. Works for both Argb8888 and
/// Xrgb8888 swapchains: the high byte is opaque alpha in the former and
/// ignored padding in the latter, and the readback forces alpha to 0xff
/// either way.
fn paint_bar_dmabuf(dmabuf: &Dmabuf, width: u32, height: u32) -> Result<(), String> {
    let stride = dmabuf
        .strides()
        .next()
        .ok_or("dmabuf has no planes/strides")? as usize;
    let fd = dmabuf.handles().next().ok_or("dmabuf has no handles")?;
    let len = stride * (height as usize);
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(format!(
            "mmap dmabuf fd for bar paint failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // A8R8G8B8 u32, little-endian memory order B,G,R,A.
    let ember: u32 = ((COLOR_EMBER[3] as u32) << 24)
        | ((COLOR_EMBER[0] as u32) << 16)
        | ((COLOR_EMBER[1] as u32) << 8)
        | (COLOR_EMBER[2] as u32);
    let pixels = unsafe { std::slice::from_raw_parts_mut(ptr as *mut u32, len / 4) };
    let stride_u32 = stride / 4;
    for y in 0..(ACCENT_BAR_HEIGHT as usize).min(height as usize) {
        for x in 0..width as usize {
            pixels[y * stride_u32 + x] = ember;
        }
    }
    unsafe {
        libc::munmap(ptr, len);
    }
    Ok(())
}

/// Read the composited pixels back out of a dmabuf: export the swapchain
/// buffer, mmap its PRIME fd (a dumb-backed dma-buf, so the fd is
/// mappable — the same mapping PixmanRenderer uses to render into it),
/// and convert the linear A8R8G8B8 rows to RGBA8.
/// The alpha byte is forced to 0xff: the swapchain may be Xrgb8888 (its
/// high byte is undefined padding), and the test content is fully opaque.
fn readback_dmabuf(dmabuf: &Dmabuf, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let stride = dmabuf
        .strides()
        .next()
        .ok_or("dmabuf has no planes/strides")? as usize;
    let fd = dmabuf.handles().next().ok_or("dmabuf has no handles")?;
    let len = stride * (height as usize);
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(format!(
            "mmap dmabuf fd failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let pixels = unsafe { std::slice::from_raw_parts(ptr as *const u32, len / 4) };
    let mut rgba = a8r8g8b8_to_rgba(pixels, width, height, stride / 4);
    for chunk in rgba.chunks_exact_mut(4) {
        chunk[3] = 0xff;
    }
    unsafe {
        libc::munmap(ptr, len);
    }
    Ok(rgba)
}

/// Build the DRM backend: open the device, create the KMS surface, the
/// dumb-buffer allocator, the output at the KMS mode, and the
/// DrmCompositor. Returns the backend, its page-flip event source, the
/// output (already at the KMS mode), and the mode size.
fn build_drm_backend() -> Result<(DrmBackend, DrmDeviceNotifier, Output, u32, u32), String> {
    let device_path =
        std::env::var("DRACWM_DRM_DEVICE").unwrap_or_else(|_| DEFAULT_DRM_DEVICE.to_string());
    let path = Path::new(&device_path);
    println!("DRM-DEVICE={device_path}");

    let (fd, _via, libseat) = open_drm_device(path)?;
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (mut device, notifier) =
        DrmDevice::new(drm_fd.clone(), false).map_err(|e| format!("DrmDevice::new: {e:?}"))?;
    println!(
        "DRM-DEVICE-OK atomic={} crtcs={}",
        device.is_atomic(),
        device.crtcs().len()
    );

    let (conn_handle, mode, crtc_handle, _name) = pick_output(&drm_fd)?;
    let (width, height) = mode.size();
    let width = width as u32;
    let height = height as u32;
    println!("DRM-OUTPUT connector={conn_handle:?} crtc={crtc_handle:?} mode={width}x{height}");

    let surface = device
        .create_surface(crtc_handle, mode, &[conn_handle])
        .map_err(|e| format!("DrmDevice::create_surface: {e:?}"))?;
    println!("DRM-SURFACE-OK plane={:?}", surface.plane());

    // Swapchain allocator: dumb buffers, not GBM, on this target. See the
    // DrmSessionCompositor docs above for the proven reason (kmsro rejects
    // GBM_BO_USE_WRITE; the plane advertises only the Invalid modifier, so
    // a GBM swapchain buffer is one Pixman refuses to render into).
    // Dumb buffers are linear by definition and DumbAllocator tags them
    // Linear, which is exactly what PixmanRenderer's import_dmabuf
    // requires. The framebuffer exporter for dumb buffers is the device
    // fd itself (smithay's ExportFramebuffer<DumbBuffer> impl for
    // DrmDeviceFd).
    let allocator = DumbAllocator::new(drm_fd.clone());
    let exporter: DrmDeviceFd = drm_fd.clone();
    println!("DRM-ALLOCATOR-OK dumb (Linear dmabufs for Pixman)");

    // Renderer formats come from a throwaway PixmanRenderer: the formats
    // are static (the SUPPORTED_FORMATS set), and the real renderer lives
    // in the session state built later.
    let formats_renderer =
        PixmanRenderer::new().map_err(|e| format!("PixmanRenderer::new: {e:?}"))?;
    let renderer_formats = formats_renderer.dmabuf_formats();
    drop(formats_renderer);

    let output = Output::new(
        "dracwm-drm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm DRM".to_string(),
        },
    );
    let out_mode = OutputMode::from(mode);
    output.set_preferred(out_mode);
    output.change_current_state(Some(out_mode), None, None, Some((0, 0).into()));

    let compositor: DrmSessionCompositor = DrmCompositor::new(
        &output,
        surface,
        None,
        allocator,
        exporter,
        [DrmFourcc::Argb8888, DrmFourcc::Xrgb8888],
        renderer_formats,
        device.cursor_size(),
        None,
    )
    .map_err(|e| format!("DrmCompositor::new: {e:?}"))?;
    println!(
        "DRM-COMPOSITOR-OK format={:?} modifiers={:?}",
        compositor.format(),
        compositor.modifiers()
    );

    Ok((
        DrmBackend {
            _device: device,
            compositor,
            width,
            height,
            flip_received: false,
            flips: 0,
            error: None,
            libseat_notifier: libseat.map(|(_, notifier)| notifier),
        },
        notifier,
        output,
        width,
        height,
    ))
}

impl DrmBackend {
    /// Render one composited frame through the DrmCompositor (the M2
    /// session's tiled windows, collected from the session state), paint
    /// the ember accent bar into the swapchain buffer (compositor chrome
    /// the element list cannot carry — see `paint_bar_dmabuf`), read the
    /// composited swapchain buffer back into RGBA8, queue the frame for
    /// scanout, and write the PNG. The page-flip event that proves the
    /// frame reached the display arrives asynchronously and is handled by
    /// `on_vblank`.
    ///
    /// `FrameFlags::empty()` forces the composited path: with the default
    /// flags the compositor may assign a client buffer to the primary plane
    /// for direct scanout, in which case there is no swapchain buffer to
    /// read back. Direct scanout is an optimisation, not the path under
    /// test here — the swapchain allocation, Pixman-on-dmabuf render,
    /// framebuffer export and KMS commit are all exercised either way.
    pub fn render_frame(&mut self, state: &mut DracWm, filename: &str) -> Result<Vec<u8>, String> {
        let elements = state.collect_elements();
        let result = self
            .compositor
            .render_frame(
                &mut state.renderer,
                &elements,
                color32f(COLOR_BACKGROUND),
                FrameFlags::empty(),
            )
            .map_err(|e| format!("DrmCompositor::render_frame: {e:?}"))?;
        // True screenshot: paint the accent bar into the scanout buffer,
        // then read the composited swapchain buffer back through its
        // dmabuf export before it is queued.
        let rgba = match &result.primary_element {
            PrimaryPlaneElement::Swapchain(elem) => {
                let buffer = elem.buffer();
                let dmabuf = buffer
                    .export()
                    .map_err(|e| format!("dmabuf export of swapchain buffer: {e:?}"))?;
                paint_bar_dmabuf(&dmabuf, self.width, self.height)?;
                readback_dmabuf(&dmabuf, self.width, self.height)?
            }
            PrimaryPlaneElement::Element(_) => {
                return Err(
                    "DrmCompositor scanned an element out directly (expected the \
                     composited swapchain path with FrameFlags::empty())"
                        .to_string(),
                );
            }
        };
        // Dropping the result releases the swapchain slot reference; the
        // prepared frame itself lives in the compositor until queue_frame.
        drop(result);
        // `queue_frame` returns `EmptyFrame` when the render produced
        // no damage: smithay only stores a next frame if it contains
        // changes (or a commit is pending). On an idle desktop the
        // 30 s live refresh re-renders an unchanged scene, so there
        // is nothing new to present and the previously queued frame
        // correctly stays on scanout. That is a benign no-op, not a
        // failure — the PNG above already holds the current desktop
        // (the swapchain buffer still carries the last presented
        // frame). Treating it as fatal killed the live compositor on
        // every idle refresh (Phase 14 M4 guest run 1: the second
        // refresh, with no damage, exited the session and dracinit
        // restarted it mid-install-drive).
        match self.compositor.queue_frame(()) {
            Ok(()) => println!("DRM-QUEUE-OK frame queued for scanout"),
            Err(FrameError::EmptyFrame) => {
                println!("DRM-QUEUE-EMPTY no damage, previous frame stands")
            }
            Err(e) => return Err(format!("DrmCompositor::queue_frame: {e:?}")),
        }
        image::save_buffer(
            filename,
            &rgba,
            self.width,
            self.height,
            image::ColorType::Rgba8,
        )
        .map_err(|e| format!("writing {filename}: {e}"))?;
        println!("DRM-FRAME={filename} {}x{}", self.width, self.height);
        Ok(rgba)
    }

    /// Page-flip event handler (called from the DrmDeviceNotifier source):
    /// confirm the queued frame was submitted, count the flip, and send the
    /// frame callbacks — the Wayland-correct moment for them.
    pub fn on_vblank(&mut self, state: &mut DracWm) -> Result<(), String> {
        match self.compositor.frame_submitted() {
            Ok(Some(())) => {
                self.flips += 1;
                self.flip_received = true;
                println!("DRM-FLIP-OK flips={} (queued frame presented)", self.flips);
            }
            Ok(None) => {
                println!("DRM-FLIP-IGNORED (vblank with no pending frame)");
            }
            Err(e) => {
                let msg = format!("DrmCompositor::frame_submitted: {e:?}");
                self.error = Some(msg.clone());
                return Err(msg);
            }
        }
        state.send_frame_callbacks();
        Ok(())
    }
}

/// Run the M3 step-2 session test: the full M2 session (test client, tiling
/// + floating layout, synthetic input, two composited frames) rendered
/// through the DrmCompositor backend onto the real KMS output, with
/// a page-flip event proving each frame reached scanout. The final frame
/// is left presented on the output — a compositor does not blank on exit.
/// Returns Ok on `DRM-SESSION-TEST-OK`.
pub fn run_drm_session_test() -> Result<(), String> {
    let (backend, notifier, output, width, height) = build_drm_backend()?;
    println!("DRM-SESSION-START {width}x{height}");
    run_session(SessionConfig {
        width,
        height,
        output,
        frame1_png: DRM_SESSION_FRAME1,
        frame2_png: DRM_SESSION_FRAME2,
        lock_frame_png: "frame-m3-drm-lock-unused.png",
        client_exit_after: 110,
        deadline_secs: 90,
        drm: Some((backend, notifier)),
        mode: TestMode::Session,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    println!("DRM-SESSION-TEST-OK");
    Ok(())
}

/// Run the M4 step-3 greeter test through the DRM backend (QEMU
/// virtio-gpu guest path): the same greeter state machine as the
/// headless `--greeter-test` — layer-shell map, synthetic password,
/// composited frame validation, Enter, GREETER-AUTH-OK, session
/// request verification — rendered through the DrmCompositor onto the
/// real KMS output, with a page flip proving the greeter frame
/// reached scanout. The handoff directory is the same deterministic
/// scratch dir as the headless run, so the guest driver can read the
/// request file after the run. Returns Ok on
/// `DRM-GREETER-TEST-OK`.
pub fn run_greeter_test_drm() -> Result<(), String> {
    let (backend, notifier, output, width, height) = build_drm_backend()?;
    println!("DRM-GREETER-START {width}x{height}");
    let handoff_dir = std::env::temp_dir().join("dracgreeter-handoff");
    let _ = std::fs::remove_dir_all(&handoff_dir);
    std::fs::create_dir_all(&handoff_dir)
        .map_err(|e| format!("cannot create handoff dir {}: {e}", handoff_dir.display()))?;
    println!("GREETER-HANDOFF-DIR={}", handoff_dir.display());
    run_session(SessionConfig {
        width,
        height,
        output,
        frame1_png: DRM_GREETER_FRAME1,
        frame2_png: DRM_GREETER_FRAME2,
        lock_frame_png: "frame-m4-drm-lock-unused.png",
        client_exit_after: 110,
        deadline_secs: 90,
        drm: Some((backend, notifier)),
        mode: TestMode::Greeter,
        handoff_dir: Some(handoff_dir),
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    println!("DRM-GREETER-TEST-OK");
    Ok(())
}

/// Run the M5 step-3 lock test through the DRM backend (QEMU
/// virtio-gpu guest path): the same lock state machine as the
/// headless `--lock-test` — session first, then the lock layer
/// maps over it, grab pins input to the lock, a session window
/// closes while locked without dropping the lock layer, the fixture
/// password unlocks it, the layer unmaps and the session receives
/// input again — rendered through the DrmCompositor onto the real
/// KMS output, with page flips proving the lock frame reached
/// scanout. Returns Ok on `DRM-LOCK-TEST-OK`.
pub fn run_lock_test_drm() -> Result<(), String> {
    let (backend, notifier, output, width, height) = build_drm_backend()?;
    println!("DRM-LOCK-START {width}x{height}");
    run_session(SessionConfig {
        width,
        height,
        output,
        frame1_png: DRM_LOCK_FRAME1,
        frame2_png: DRM_LOCK_FRAME2,
        lock_frame_png: DRM_LOCK_FRAME,
        client_exit_after: 170,
        deadline_secs: 160,
        drm: Some((backend, notifier)),
        mode: TestMode::Lock,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    println!("DRM-LOCK-TEST-OK");
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 14 M3: the persistent live desktop (`dracwm --live-desktop`).
// ---------------------------------------------------------------------------

/// Run the live desktop: the DRM session with `TestMode::LiveDesktop`
/// — dracdesk (layer shell) + dracinstall-gui (xdg toplevel) as the
/// two clients, `LIVE-DESKTOP-READY` once both are mapped and the
/// first frame has flipped to scanout, then the event loop until
/// SIGTERM/SIGINT. No deadline, no scripted exit: the mode ends only
/// on signal (clean shutdown, exit 0) or on a real failure (the desk
/// shell dying, a DRM error — non-zero exit, one clear line).
///
/// Honest failure: with no DRM device, `build_drm_backend()` returns
/// the open error and this function returns it unchanged — the
/// process exits non-zero with `LIVE-DESKTOP-FAIL: <reason>` and
/// never starts a session. There is no headless fallback: a live
/// Desktop medium without a display is not a desktop.
/// Default runtime dir for the live desktop (Phase 14 M3 step 2):
/// the compositor's own dir under /run — the same dir as the
/// last-input feed (`dracinit::session::LAST_INPUT_PATH`).
const LIVE_DESKTOP_RUNTIME_DIR: &str = "/run/dracwm";

/// Resolve the runtime dir the live desktop's Wayland socket binds
/// in: the operator's `XDG_RUNTIME_DIR` when it is set and absolute,
/// else [`LIVE_DESKTOP_RUNTIME_DIR`]. Pure (no env/fs touch) so it
/// is unit-testable; the caller creates the dir + sets the env var.
fn live_runtime_dir(env: Option<&str>) -> std::path::PathBuf {
    match env {
        Some(v) if !v.is_empty() && v.starts_with('/') => std::path::PathBuf::from(v),
        _ => std::path::PathBuf::from(LIVE_DESKTOP_RUNTIME_DIR),
    }
}

/// Ensure the live desktop has a runtime dir to bind its Wayland
/// socket in (Phase 14 M3 step 2): `ListeningSocket::bind`
/// (wayland-server) refuses with `RuntimeDirNotSet` when
/// `XDG_RUNTIME_DIR` is unset or relative — and dracinit sets no
/// environment for `live-desktop.service`, so without this the live
/// guest would fail before the first frame. An operator-set absolute
/// value is honoured untouched; otherwise the default dir is created
/// 0700 and exported (the spawned desk + installer children inherit
/// it, so they connect to the same socket).
fn ensure_live_runtime_dir() -> Result<(), String> {
    let current = std::env::var("XDG_RUNTIME_DIR").ok();
    let usable = matches!(current.as_deref(), Some(v) if !v.is_empty() && v.starts_with('/'));
    if usable {
        return Ok(());
    }
    let dir = live_runtime_dir(current.as_deref());
    std::fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "live desktop: cannot create runtime dir {}: {e}",
            dir.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    std::env::set_var("XDG_RUNTIME_DIR", &dir);
    println!("LIVE-DESKTOP-RUNTIME-DIR {}", dir.display());
    Ok(())
}

pub fn run_live_desktop() -> Result<(), String> {
    // Install the signal handler before the backend is built so a
    // SIGTERM during startup still ends the run cleanly.
    install_live_shutdown_handler();
    // The Wayland socket binds below (inside run_session) — the
    // runtime dir must exist before that, not after.
    ensure_live_runtime_dir()?;
    let (backend, notifier, output, width, height) = build_drm_backend()?;
    println!("LIVE-DESKTOP-START {width}x{height}");
    run_session(SessionConfig {
        width,
        height,
        output,
        frame1_png: LIVE_DESKTOP_FRAME,
        frame2_png: "frame-unused-live-desktop-2.png",
        lock_frame_png: "frame-unused-live-desktop-lock.png",
        // Unused in this mode: the live clients get the decade
        // bound (LIVE_DESKTOP_EXIT_AFTER_SECS), not this value.
        client_exit_after: 0,
        // No deadline: the session runs until SIGTERM/SIGINT.
        deadline_secs: u64::MAX,
        drm: Some((backend, notifier)),
        mode: TestMode::LiveDesktop,
        handoff_dir: None,
        desk_apps_dir: Some(std::path::PathBuf::from(LIVE_DESKTOP_APPS_DIR)),
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    println!("LIVE-DESKTOP-OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_construction_fails_honestly_without_a_drm_device() {
        // The honest-failure path for --live-desktop: with no DRM
        // device at all, build_drm_backend() must return a clear
        // one-line error (not panic, not hang). The device path is
        // pointed at a node that cannot exist, via the existing
        // DRACWM_DRM_DEVICE override — no production code changes
        // for this test, and no other test reads that variable.
        // SAFETY: tests in this module are the only readers of the
        // variable; the old value is restored afterwards.
        let old = std::env::var("DRACWM_DRM_DEVICE").ok();
        std::env::set_var(
            "DRACWM_DRM_DEVICE",
            "/dev/dri/card-does-not-exist-dracwm-test",
        );
        let result = build_drm_backend();
        match old {
            Some(v) => std::env::set_var("DRACWM_DRM_DEVICE", v),
            None => std::env::remove_var("DRACWM_DRM_DEVICE"),
        }
        let err = match result {
            Ok(_) => panic!("backend must fail without a DRM device"),
            Err(e) => e,
        };
        assert!(
            err.contains("card-does-not-exist-dracwm-test"),
            "error must name the missing device, got: {err}"
        );
        assert!(!err.contains('\n'), "error must be one line, got: {err}");
    }

    #[test]
    fn live_runtime_dir_uses_operator_absolute_value() {
        assert_eq!(
            live_runtime_dir(Some("/tmp/xdg-runtime")),
            std::path::PathBuf::from("/tmp/xdg-runtime")
        );
    }

    #[test]
    fn live_runtime_dir_defaults_when_unset_empty_or_relative() {
        let def = std::path::PathBuf::from(LIVE_DESKTOP_RUNTIME_DIR);
        assert_eq!(live_runtime_dir(None), def);
        assert_eq!(live_runtime_dir(Some("")), def);
        assert_eq!(live_runtime_dir(Some("relative/path")), def);
        assert_eq!(LIVE_DESKTOP_RUNTIME_DIR, "/run/dracwm");
    }
}
