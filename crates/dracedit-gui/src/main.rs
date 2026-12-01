//! `dracedit-gui --selftest` — render the text editor offscreen
//! over a fixture file, write PNGs, pixel-validate, exit 0 on
//! success. No compositor, no writes to the live system: the
//! fixture file is built under `--fixture-dir` (default
//! `build/phase13/edit-fixture`).
//!
//! `dracedit-gui --live --file PATH` runs the editor as a real
//! xdg-shell toplevel client under dracwm (Phase 13 M2 step 2).
//!
//! `dracedit-gui --help` prints usage.

use dracedit_gui::{
    default_font_path, load_font, render, EditKey, EditorGui, Frame, CONTENT_X, TEXT_X,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::os::unix::fs::PermissionsExt;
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

/// Validate one rendered frame: ember bar, title, path line, a
/// text line, and the cursor block (when a file is loaded).
fn validate_frame(frame: &Frame, gui: &EditorGui, what: &str) -> Result<(), String> {
    let p = &gui.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 40, 300, 68) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 80, 1100, 104) == 0 {
        return Err(format!("{what}: path line missing"));
    }
    if gui.load_error.is_some() {
        if frame.count_not_in(bg, CONTENT_X, 170, 1100, 196) == 0 {
            return Err(format!("{what}: error line missing"));
        }
    } else {
        if frame.count_not_in(bg, TEXT_X, 132, 900, 156) == 0 {
            return Err(format!("{what}: first text line missing"));
        }
        // Cursor block on the cursor line (accent fill somewhere
        // in the text band of that line).
        let baseline = EditorGui::line_baseline(gui.editor.line - gui.editor.top);
        if frame.count_in(
            accent,
            TEXT_X,
            (baseline - 18) as u32,
            1256,
            (baseline + 4) as u32,
        ) == 0
        {
            return Err(format!("{what}: cursor block missing"));
        }
    }
    if frame.count_not_in(bg, CONTENT_X, 644, 1200, 664) == 0 {
        return Err(format!("{what}: status line missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 674, 900, 694) == 0 {
        return Err(format!("{what}: footer line missing"));
    }
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase13");
    let mut fixture_dir = PathBuf::from("build/phase13/edit-fixture");
    let mut only_file: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--fixture-dir" => fixture_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--file" => only_file = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--help" | "-h" => {
                println!("usage: dracedit-gui --selftest [--file PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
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

    if let Some(file) = only_file {
        let gui = EditorGui::open(theme, &file);
        println!(
            "EDIT-SELFTEST: file={} lines={} error={:?}",
            file.display(),
            gui.editor.line_count(),
            gui.load_error
        );
        let frame = render(&gui, &font);
        if let Err(e) = validate_frame(&frame, &gui, "file") {
            return fail(&e);
        }
        let path = out_dir.join("frame-m2b-edit-file.png");
        if let Err(e) = write_png(&frame, &path) {
            return fail(&e);
        }
        println!("EDIT-FRAME-OK file -> {}", path.display());
        println!("EDIT-SELFTEST-OK");
        return ExitCode::SUCCESS;
    }

    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let fixture = fixture_dir.join("note.txt");
    let long_line = "x".repeat(200);
    let content = format!("Hello, dracOS\nSecond line of the note\n{long_line}\n");
    if let Err(e) = fs::write(&fixture, &content) {
        return fail(&format!("cannot write fixture: {e}"));
    }

    // Frame 1: the fixture file as opened (3 lines).
    let mut gui = EditorGui::open(theme.clone(), &fixture);
    println!(
        "EDIT-SELFTEST: open lines={} error={:?}",
        gui.editor.line_count(),
        gui.load_error
    );
    if gui.load_error.is_some() {
        return fail(&format!("open: {:?}", gui.load_error));
    }
    if gui.editor.line_count() != 3 {
        return fail(&format!(
            "open: expected 3 lines, got {}",
            gui.editor.line_count()
        ));
    }
    let frame = render(&gui, &font);
    if let Err(e) = validate_frame(&frame, &gui, "open") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2b-edit-open.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("EDIT-FRAME-OK open -> {}", path.display());

    // Frame 2: type at the end of line 1 + move down (cursor on
    // line 2, dirty marker set).
    gui.apply_key(EditKey::End);
    for c in " edited".chars() {
        gui.apply_key(EditKey::Char(c));
    }
    gui.apply_key(EditKey::Down);
    println!(
        "EDIT-SELFTEST: typed line1={:?} cursor=({}, {}) dirty={}",
        gui.editor.lines[0], gui.editor.line, gui.editor.col, gui.editor.dirty
    );
    if gui.editor.lines[0] != "Hello, dracOS edited" {
        return fail(&format!(
            "typed: expected 'Hello, dracOS edited', got {:?}",
            gui.editor.lines[0]
        ));
    }
    if !gui.editor.dirty {
        return fail("typed: buffer must be dirty after typing");
    }
    let frame = render(&gui, &font);
    if let Err(e) = validate_frame(&frame, &gui, "typed") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2b-edit-typed.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("EDIT-FRAME-OK typed -> {}", path.display());

    // Frame 3: a read-only file — the READ-ONLY banner.
    let ro = fixture_dir.join("locked.txt");
    if let Err(e) = fs::write(&ro, b"do not touch\n") {
        return fail(&format!("cannot write read-only fixture: {e}"));
    }
    if let Err(e) = fs::set_permissions(&ro, fs::Permissions::from_mode(0o444)) {
        return fail(&format!("cannot chmod read-only fixture: {e}"));
    }
    let gui = EditorGui::open(theme, &ro);
    println!("EDIT-SELFTEST: read-only={}", gui.editor.read_only);
    if !gui.editor.read_only {
        return fail("read-only fixture did not open read-only");
    }
    let frame = render(&gui, &font);
    if let Err(e) = validate_frame(&frame, &gui, "read-only") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m2b-edit-readonly.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("EDIT-FRAME-OK read-only -> {}", path.display());
    // Restore the mode so the fixture dir can be cleaned up.
    let _ = fs::set_permissions(&ro, fs::Permissions::from_mode(0o644));

    println!("EDIT-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracedit-gui --selftest [--file PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
        println!("       dracedit-gui --live --file PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracedit-gui --selftest [--file PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
    eprintln!("       dracedit-gui --live --file PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M2 step 2). Exit 1 with an EDIT-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut file_path: Option<PathBuf> = None;
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--file" => file_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("EDIT-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file_path) = file_path else {
        eprintln!("EDIT-ERROR: --live needs --file PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        file_path,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("EDIT-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
