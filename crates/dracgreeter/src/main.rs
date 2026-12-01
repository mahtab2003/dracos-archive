//! `dracgreeter --selftest` — render the login screen idle + error
//! frames offscreen, write PNGs, pixel-validate, exit 0 on success.
//! No compositor, no auth against the live system: the demo users
//! are fixtures, so the selftest proves layout + text + error state.

use dracgreeter::{
    default_font_path, load_font, render, Frame, GreeterState, User, BAR_H, BG, EMBER, TEXT,
};
use image::{ImageBuffer, Rgba};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &Frame, path: &Path) -> Result<(), String> {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(frame.width, frame.height, frame.to_rgba8())
            .ok_or_else(|| format!("bad frame size {}x{}", frame.width, frame.height))?;
    img.save(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("SELFTEST-FAIL: {msg}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase11");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: dracgreeter --selftest [--font PATH] [--out-dir DIR]");
                return ExitCode::SUCCESS;
            }
            "--selftest" => {}
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return fail(&format!("cannot create {}: {e}", out_dir.display()));
    }
    let font = match load_font(&font_path) {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let users = vec![
        User {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        },
        User {
            name: "drac".into(),
            display: "drac".into(),
        },
    ];
    let mut idle = GreeterState::new(users.clone());
    for c in "secret12".chars() {
        idle.push_char(c);
    }
    let mut error = GreeterState::new(users);
    error.error = true;

    let f_idle = render(&idle, &font);
    let f_err = render(&error, &font);

    let idle_path = out_dir.join("frame-m4-greeter-idle.png");
    let err_path = out_dir.join("frame-m4-greeter-error.png");
    if let Err(e) = write_png(&f_idle, &idle_path) {
        return fail(&e);
    }
    if let Err(e) = write_png(&f_err, &err_path) {
        return fail(&e);
    }

    // Pixel validation (same checks as the lib unit tests, on the
    // shipped PNGs' source frames).
    if f_idle.pixel(640, BAR_H / 2) != EMBER {
        return fail("idle frame: ember bar missing");
    }
    if f_idle.pixel(640, 700) != BG {
        return fail("idle frame: background wrong below the card");
    }
    if f_idle.count_in(TEXT, 0, 150, f_idle.width, 205) <= 50 {
        return fail("idle frame: title text missing");
    }
    if f_idle.count_in(EMBER, 0, 455, f_idle.width, 500) != 0 {
        return fail("idle frame: error line must not be shown");
    }
    if f_err.count_in(EMBER, 0, 455, f_err.width, 500) <= 50 {
        return fail("error frame: ember error line missing");
    }
    let dots = f_idle.count_not_in(dracgreeter::FIELD_BG, 0, 400, f_idle.width, 444);
    if dots <= 20 {
        return fail(&format!("idle frame: password mask dots missing ({dots})"));
    }

    println!("GREETER-IDLE={}", idle_path.display());
    println!("GREETER-ERROR={}", err_path.display());
    println!("SELFTEST-OK");
    ExitCode::SUCCESS
}
