//! `draccalc-gui --selftest` — render the calculator offscreen
//! over three scripted expressions, write PNGs, pixel-validate,
//! exit 0 on success. No compositor, no writes to the live
//! system.
//!
//! `draccalc-gui --live` runs the calculator as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M2 step 2).
//!
//! `draccalc-gui --help` prints usage.

use draccalc_gui::{
    button_rect, default_font_path, load_font, render, CalcKey, CalcState, Frame, CONTENT_X,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod live;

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

fn type_keys(state: &mut CalcState, keys: &[CalcKey]) {
    for k in keys {
        state.apply_key(*k);
    }
}

/// Validate one rendered frame: ember bar, title, display text,
/// the result/error line, and the accent-filled `=` button.
fn validate_frame(frame: &Frame, state: &CalcState, what: &str) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 20, 300, 44) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 48, 1256, 128) == 0 {
        return Err(format!("{what}: display text missing"));
    }
    if state.result.is_some() || state.error.is_some() {
        if frame.count_not_in(bg, CONTENT_X, 140, 1256, 176) == 0 {
            return Err(format!("{what}: result/error line missing"));
        }
    }
    let (x0, y0, x1, y1) = button_rect(4, 3);
    if frame.count_in(accent, x0, y0, x1, y1) == 0 {
        return Err(format!("{what}: = button missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 684, 900, 704) == 0 {
        return Err(format!("{what}: footer line missing"));
    }
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase13");
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: draccalc-gui --selftest [--font PATH] [--out-dir PATH]");
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    let font = match load_font(&font_path) {
        Ok(f) => f,
        Err(e) => return fail(&format!("font: {e}")),
    };
    if let Err(e) = fs::create_dir_all(&out_dir) {
        return fail(&format!("cannot create {}: {e}", out_dir.display()));
    }
    let theme = Theme::dark_default();

    // Frame 1: 2+3*4 = 14 (precedence proof).
    let mut state = CalcState::new(theme.clone());
    type_keys(
        &mut state,
        &[
            CalcKey::Digit('2'),
            CalcKey::Op('+'),
            CalcKey::Digit('3'),
            CalcKey::Op('*'),
            CalcKey::Digit('4'),
            CalcKey::Equals,
        ],
    );
    println!("CALC-SELFTEST: 2+3*4 result={:?}", state.result);
    if state.result.as_deref() != Some("14") {
        return fail(&format!(
            "precedence: expected result 14, got {:?}",
            state.result
        ));
    }
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "precedence") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2a-calc-precedence.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CALC-FRAME-OK precedence -> {}", path.display());

    // Frame 2: (10-4)/3 = 2 (parentheses proof).
    let mut state = CalcState::new(theme.clone());
    type_keys(
        &mut state,
        &[
            CalcKey::LParen,
            CalcKey::Digit('1'),
            CalcKey::Digit('0'),
            CalcKey::Op('-'),
            CalcKey::Digit('4'),
            CalcKey::RParen,
            CalcKey::Op('/'),
            CalcKey::Digit('3'),
            CalcKey::Equals,
        ],
    );
    println!("CALC-SELFTEST: (10-4)/3 result={:?}", state.result);
    if state.result.as_deref() != Some("2") {
        return fail(&format!(
            "parentheses: expected result 2, got {:?}",
            state.result
        ));
    }
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "parentheses") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2a-calc-parens.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CALC-FRAME-OK parentheses -> {}", path.display());

    // Frame 3: 1/0 — the honest error line.
    let mut state = CalcState::new(theme);
    type_keys(
        &mut state,
        &[
            CalcKey::Digit('1'),
            CalcKey::Op('/'),
            CalcKey::Digit('0'),
            CalcKey::Equals,
        ],
    );
    println!("CALC-SELFTEST: 1/0 error={:?}", state.error);
    if state.error.as_deref() != Some("Error: division by zero") {
        return fail(&format!(
            "div-zero: expected the division-by-zero error, got {:?}",
            state.error
        ));
    }
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "div-zero") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2a-calc-divzero.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CALC-FRAME-OK div-zero -> {}", path.display());

    println!("CALC-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: draccalc-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       draccalc-gui --live [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: draccalc-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       draccalc-gui --live [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M2 step 2). Exit 1 with a CALC-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("CALC-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CALC-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
