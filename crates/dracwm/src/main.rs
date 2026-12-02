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
    frame_is_valid, ACCENT_BAR_HEIGHT, COLOR_BACKGROUND, COLOR_EMBER, DEFAULT_HEIGHT, DEFAULT_WIDTH,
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
    if args.iter().any(|a| a == "--session-test") {
        return match dracwm::session::run_session_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("SESSION-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--greeter-test") {
        return match dracwm::session::run_greeter_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("GREETER-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--lock-test") {
        return match dracwm::session::run_lock_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("LOCK-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--drm-test") {
        return match dracwm::drm::run_drm_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("DRM-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--greeter-test-drm") {
        return match dracwm::drm::run_greeter_test_drm() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("GREETER-TEST-DRM-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--drm-session-test") {
        return match dracwm::drm::run_drm_session_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("DRM-SESSION-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--lock-test-drm") {
        return match dracwm::drm::run_lock_test_drm() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("DRM-LOCK-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--desk-test") {
        return match dracwm::session::run_desk_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("DESK-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--fm-test") {
        return match dracwm::session::run_fm_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("FM-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--term-test") {
        return match dracwm::session::run_term_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("TERM-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--store-test") {
        return match dracwm::session::run_store_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("STORE-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--calc-test") {
        return match dracwm::session::run_calc_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("CALC-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--edit-test") {
        return match dracwm::session::run_edit_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("EDIT-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--image-test") {
        return match dracwm::session::run_image_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("IMAGE-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--archive-test") {
        return match dracwm::session::run_archive_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("ARCHIVE-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--task-test") {
        return match dracwm::session::run_task_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("TASK-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--log-test") {
        return match dracwm::session::run_log_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("LOG-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--disk-test") {
        return match dracwm::session::run_disk_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("DISK-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--update-test") {
        return match dracwm::session::run_update_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("UPDATE-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--backup-test") {
        return match dracwm::session::run_backup_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("BACKUP-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--key-test") {
        return match dracwm::session::run_keychain_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("KEYCHAIN-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--net-test") {
        return match dracwm::session::run_net_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("NET-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--cal-test") {
        return match dracwm::session::run_cal_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("CAL-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--contacts-test") {
        return match dracwm::session::run_contacts_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("CONTACTS-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--clip-test") {
        return match dracwm::session::run_clip_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("CLIP-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--font-test") {
        return match dracwm::session::run_font_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("FONT-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--shot-test") {
        return match dracwm::session::run_shot_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("SHOT-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--media-test") {
        return match dracwm::session::run_media_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("MEDIA-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--pdf-test") {
        return match dracwm::session::run_pdf_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("PDF-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--install-test") {
        return match dracwm::session::run_install_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("INSTALL-TEST-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracwm [--selftest | --session-test | --greeter-test | --lock-test | --greeter-test-drm | --drm-test | --drm-session-test | --lock-test-drm | --desk-test | --fm-test | --term-test | --store-test | --calc-test | --edit-test | --image-test | --archive-test | --task-test | --log-test | --disk-test | --update-test | --backup-test | --key-test | --net-test | --cal-test | --contacts-test | --clip-test | --font-test | --shot-test | --media-test | --pdf-test | --install-test | --live-desktop | --version]");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--live-desktop") {
        return match dracwm::drm::run_live_desktop() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("LIVE-DESKTOP-FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--version") {
        println!("dracwm 0.1.0 (dracOS Phase 12 M1)");
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "usage: dracwm [--selftest | --session-test | --greeter-test | --lock-test | --greeter-test-drm | --drm-test | --drm-session-test | --lock-test-drm | --desk-test | --fm-test | --term-test | --store-test | --calc-test | --edit-test | --image-test | --archive-test | --task-test | --log-test | --disk-test | --update-test | --backup-test | --key-test | --net-test | --cal-test | --contacts-test | --clip-test | --font-test | --shot-test | --media-test | --pdf-test | --install-test | --live-desktop | --version]"
    );
    eprintln!("dracwm is the dracOS Wayland compositor; --live-desktop is the persistent live-media session (DRM + dracdesk + installer, runs until SIGTERM/SIGINT).");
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
    // NOTE: once the Image exists, the `pixels` binding can never be used
    // again — Bind's Image<'static, 'static> makes the borrow of the buffer
    // 'static, so no scoped drop releases it. Readback therefore goes
    // through Image::data() (valid for the image's lifetime) instead.
    let pixels: &'static mut [u32] =
        Box::leak(vec![0u32; (width as usize) * (height as usize)].into_boxed_slice());
    let count = pixels.len();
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
    // Pixman rendering is synchronous CPU work; finish() completes the frame.
    let sync = frame.finish().map_err(|e| format!("frame.finish: {e:?}"))?;
    // frame is consumed by finish(); release the sync point and the bind
    // target so the image can be borrowed for readback.
    drop(sync);
    drop(target);

    // A8R8G8B8 u32s are 0xAARRGGBB; in little-endian memory the bytes are
    // B, G, R, A. Convert to RGBA8 for the PNG. The pointer comes from the
    // image itself (see NOTE above); pixman wrote into it synchronously, so
    // the pixels are final by the time finish() returned.
    let data = unsafe { std::slice::from_raw_parts(image.data(), count) };
    let mut rgba = Vec::with_capacity(count * 4);
    for p in data {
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
