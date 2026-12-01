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
//! GBM allocator + `DrmCompositor` + `DrmSurface` in the session loop —
//! is step 2; it builds on the device/session code proven here.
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

use std::os::unix::io::OwnedFd;
use std::path::Path;
use std::thread;
use std::time::Duration;

use drm::buffer::Buffer as DrmBuffer;
use drm::control::{
    connector, crtc, dumbbuffer::DumbMapping, framebuffer, Device as ControlDevice, Mode,
};
use rustix::fs::OFlags;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::{Bind, Color32F, Frame as _, Renderer};
use smithay::backend::session::{libseat::LibSeatSession, Session};
use smithay::utils::{DeviceFd, Physical, Rectangle, Size, Transform};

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
/// Returns the fd and which path was used.
fn open_drm_device(path: &Path) -> Result<(OwnedFd, &'static str), String> {
    match LibSeatSession::new() {
        Ok((mut session, notifier)) => {
            // The notifier MUST stay alive while the session is used (the
            // session holds only a Weak to its internal state). Both are
            // forgotten for the life of this short-lived probe: the fd is
            // already open, and the seat must not revoke the device
            // mid-test. Forgetting them costs nothing here.
            match session.open(path, OFlags::RDWR | OFlags::CLOEXEC) {
                Ok(fd) => {
                    println!("DRM-SESSION=libseat seat={}", session.seat());
                    std::mem::forget(session);
                    std::mem::forget(notifier);
                    return Ok((fd, "libseat"));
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
    Ok((OwnedFd::from(file), "direct"))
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

    let (fd, _via) = open_drm_device(path)?;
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
