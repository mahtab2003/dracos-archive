//! `dracfm-gui --selftest` — render the file manager offscreen
//! over a fixture directory tree, write PNGs, pixel-validate,
//! exit 0 on success. No compositor, no writes to the live
//! system: the fixture tree is built under `--fixture-dir`
//! (default `build/phase12/fm-fixture`).
//!
//! `dracfm-gui --live --dir PATH` runs the file manager as a real
//! xdg-shell toplevel client under dracwm (Phase 12 M3 step 2).
//!
//! `dracfm-gui --help` prints usage.

mod live;

use dracfm_gui::{default_font_path, load_font, render, row_y, FmState, Frame, CONTENT_X, ROW_DY};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::os::unix::fs::symlink;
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

/// Build the fixture tree: two directories with files, one empty
/// directory, a file, a symlink to a directory, a broken symlink,
/// and a hidden file (hidden from the default listing).
fn build_fixture(dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(dir);
    for d in ["docs", "src", "empty"] {
        fs::create_dir_all(dir.join(d))
            .map_err(|e| format!("cannot create {}: {e}", dir.join(d).display()))?;
    }
    let write = |rel: &str, bytes: &[u8]| -> Result<(), String> {
        fs::write(dir.join(rel), bytes)
            .map_err(|e| format!("cannot write {}: {e}", dir.join(rel).display()))
    };
    write("docs/readme.txt", &vec![b'x'; 1200])?;
    write("docs/notes.md", &vec![b'x'; 300])?;
    write("src/main.rs", &vec![b'x'; 500])?;
    write("photo.png", &vec![0u8; 2048])?;
    write("README", b"hello world\n")?;
    write(".hidden", b"secret\n")?;
    symlink("docs", dir.join("link-to-docs"))
        .map_err(|e| format!("cannot symlink link-to-docs: {e}"))?;
    symlink("missing-target", dir.join("broken"))
        .map_err(|e| format!("cannot symlink broken: {e}"))?;
    Ok(())
}

/// Validate one rendered frame: ember bar, title, path line, and
/// (for a listing) the selected-row tick + first-row name text.
fn validate_frame(frame: &Frame, state: &FmState, what: &str) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 40, 400, 68) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 80, 900, 104) == 0 {
        return Err(format!("{what}: path text missing"));
    }
    if state.dir_error.is_some() {
        if frame.count_not_in(bg, CONTENT_X, 170, 1100, 196) == 0 {
            return Err(format!("{what}: error line missing"));
        }
    } else if state.entries.is_empty() {
        if frame.count_not_in(bg, CONTENT_X, 170, 400, 196) == 0 {
            return Err(format!("{what}: empty-state line missing"));
        }
    } else {
        if frame.pixel(14, row_y(0) + 14) != accent {
            return Err(format!("{what}: selected-row tick missing"));
        }
        if frame.count_not_in(bg, 64, row_y(0), 800, row_y(0) + 26) == 0 {
            return Err(format!("{what}: first row name text missing"));
        }
    }
    // Footer line is drawn at a fixed position (settings lesson):
    // it must be present whatever the list length is.
    if frame.count_not_in(bg, CONTENT_X, 676, 1200, 694) == 0 {
        return Err(format!("{what}: footer line missing"));
    }
    let _ = ROW_DY;
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase12");
    let mut fixture_dir = PathBuf::from("build/phase12/fm-fixture");
    let mut only_dir: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--fixture-dir" => fixture_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--dir" => only_dir = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--help" | "-h" => {
                println!("usage: dracfm-gui --selftest [--dir PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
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

    if let Some(dir) = only_dir {
        let state = FmState::new(theme, &dir);
        println!(
            "FM-SELFTEST: dir={} entries={} skipped={} error={:?}",
            dir.display(),
            state.entries.len(),
            state.skipped,
            state.dir_error
        );
        let frame = render(&state, &font);
        if let Err(e) = validate_frame(&frame, &state, "dir") {
            return fail(&e);
        }
        let path = out_dir.join("frame-m3-dir.png");
        if let Err(e) = write_png(&frame, &path) {
            return fail(&e);
        }
        println!("FM-FRAME-OK dir -> {}", path.display());
        println!("FM-SELFTEST-OK");
        return ExitCode::SUCCESS;
    }

    if let Err(e) = build_fixture(&fixture_dir) {
        return fail(&e);
    }
    // Frame 1: the fixture root (7 visible entries, hidden excluded).
    let mut state = FmState::new(theme.clone(), &fixture_dir);
    println!(
        "FM-SELFTEST: root entries={} skipped={} (hidden file excluded)",
        state.entries.len(),
        state.skipped
    );
    if state.entries.len() != 7 {
        return fail(&format!(
            "root: expected 7 entries, got {}",
            state.entries.len()
        ));
    }
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "root") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3-root.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("FM-FRAME-OK root -> {}", path.display());

    // Frame 2: enter the selected directory (docs, 2 entries).
    if !state.enter_selected() {
        return fail("root: could not enter docs");
    }
    if state.entries.len() != 2 {
        return fail(&format!(
            "docs: expected 2 entries, got {}",
            state.entries.len()
        ));
    }
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "subdir") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3-subdir.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("FM-FRAME-OK subdir -> {}", path.display());

    // Frame 3: the empty directory.
    let state = FmState::new(theme, &fixture_dir.join("empty"));
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "empty") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3-empty.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("FM-FRAME-OK empty -> {}", path.display());

    println!("FM-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracfm-gui --selftest [--dir PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
        println!("       dracfm-gui --live [--dir PATH] [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live_cli(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    eprintln!("usage: dracfm-gui --selftest [--dir PATH] [--font PATH] [--out-dir PATH] [--fixture-dir PATH]");
    eprintln!("       dracfm-gui --live [--dir PATH] [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// `dracfm-gui --live` — the xdg-shell toplevel client (M3 step 2).
fn run_live_cli(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--dir" => dir = PathBuf::from(args.next().unwrap_or_default()),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("FM-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    match live::run_live(live::LiveArgs {
        dir,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("FM-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
