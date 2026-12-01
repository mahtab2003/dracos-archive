//! dracwm binary — the dracOS Wayland compositor.
//!
//! Phase 11 M1: `--selftest` starts the Wayland server side (Display +
//! listening socket), renders one frame with the PixmanRenderer into an
//! owned CPU buffer, validates the pixels and dumps `frame.png`.
//!
//! Smithay 0.7.0 removed the `backend::headless` module, so there is no
//! headless *backend* to use. M1 therefore renders with no backend at all:
//! `PixmanRenderer` + `Offscreen`/`Bind` over a `pixman::Image` that wraps
//! our own pixel buffer. The Wayland protocol state (globals, xdg-shell,
//! seat, event loop) arrives in M2; the DRM/KMS backend in M3.

use std::process::ExitCode;

use dracwm::{
    ACCENT_BAR_HEIGHT, COLOR_BACKGROUND, COLOR_EMBER, DEFAULT_HEIGHT, DEFAULT_WIDTH,
    frame_is_valid,
};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::{Bind, Color32F, Frame, Renderer};
use smithay::reexports::wayland_server::{Display, ListeningSocket};
use smithay::utils::{Physical, Rectangle, Size, Transform};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest") {
        return match selftest() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("SELFTEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--version") {
        println!("dracwm 0.1.0 (dracOS Phase 11 M1)");
        return ExitCode::SUCCESS;
    }
    eprintln!("usage: dracwm [--selftest | --version]");
    eprintln!("dracwm is the dracOS Wayland compositor; the session mode arrives in M2+.");
    ExitCode::FAILURE
}

fn f32_from_u8(v: u8) -> f32 {
    v as f32 / 255.0
}

/// Render one M1 frame (dark background + ember accent bar) with the real
/// Smithay PixmanRenderer and return the pixels as RGBA8 bytes.
fn render_frame() -> Result<Vec<u8>, String> {
    let width = DEFAULT_WIDTH;
    let height = DEFAULT_HEIGHT;
    // A8R8G8B8: one u32 per pixel, 0xAARRGGBB. The buffer is leaked on
    // purpose: pixman::Image::from_slice_mut borrows it, and Bind requires
    // Image<'static, 'static>. The selftest is short-lived; the buffer is
    // 1280*720*4 = 3.7 MB and is freed with the process.
    let pixels: &'static mut [u32] =
        Box::leak(vec![0u32; (width as usize) * (height as usize)].into_boxed_slice());
    let mut image = pixman::Image::from_slice_mut(
        pixman::FormatCode::A8R8G8B8,
        width as usize,
        height as usize,
        pixels,
        (width as usize) * 4,
        false,
    )
    .map_err(|_| "pixman Image::from_slice_mut failed".to_string())?;

    let mut renderer = PixmanRenderer::new().map_err(|e| format!("PixmanRenderer::new: {e:?}"))?;
    let mut target = renderer
        .bind(&mut image)
        .map_err(|e| format!("PixmanRenderer::bind: {e:?}"))?;

    let size = Size::<i32, Physical>::from((width as i32, height as i32));
    let mut frame = renderer
        .render(&mut target, size, Transform::Normal)
        .map_err(|e| format!("PixmanRenderer::render: {e:?}"))?;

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
    frame
        .clear(bg, &[Rectangle::from_loc_and_size((0, 0), size)])
        .map_err(|e| format!("frame.clear background: {e:?}"))?;
    frame
        .clear(
            ember,
            &[Rectangle::from_loc_and_size(
                (0, 0),
                (width as i32, ACCENT_BAR_HEIGHT as i32),
            )],
        )
        .map_err(|e| format!("frame.clear accent bar: {e:?}"))?;
    // Pixman rendering is synchronous CPU work; finish() completes the frame.
    let _sync = frame
        .finish()
        .map_err(|e| format!("frame.finish: {e:?}"))?;

    // A8R8G8B8 u32s are 0xAARRGGBB; in little-endian memory the bytes are
    // B, G, R, A. Convert to RGBA8 for the PNG.
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for p in pixels.iter() {
        rgba.push(((p >> 16) & 0xff) as u8); // R
        rgba.push(((p >> 8) & 0xff) as u8); // G
        rgba.push((p & 0xff) as u8); // B
        rgba.push(((p >> 24) & 0xff) as u8); // A
    }
    Ok(rgba)
}

fn selftest() -> Result<(), String> {
    // Wayland server side: Display + listening socket (no globals yet;
    // protocol wiring is M2).
    let _display = Display::<()>::new().map_err(|e| format!("Display::new: {e:?}"))?;
    let _socket =
        ListeningSocket::bind("dracwm-0").map_err(|e| format!("ListeningSocket::bind: {e:?}"))?;
    println!("WAYLAND-SOCKET=dracwm-0");

    let rgba = render_frame()?;
    if !frame_is_valid(DEFAULT_WIDTH, DEFAULT_HEIGHT, &rgba) {
        return Err("rendered frame failed pixel validation".to_string());
    }
    image::save_buffer(
        "frame.png",
        &rgba,
        DEFAULT_WIDTH,
        DEFAULT_HEIGHT,
        image::ColorType::Rgba8,
    )
    .map_err(|e| format!("writing frame.png: {e}"))?;
    println!("FRAME-PNG=frame.png {}x{}", DEFAULT_WIDTH, DEFAULT_HEIGHT);
    println!("SELFTEST-OK");
    Ok(())
}
