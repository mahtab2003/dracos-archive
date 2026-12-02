//! `dracshot-gui --selftest` — render the screenshots viewer
//! offscreen over a fixture directory, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dracshot-gui --live` runs the viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `dracshot-gui --help` prints usage.

use dracshot_gui::{
    default_font_path, load_font, render, ShotKey, ShotViewer, CONTENT_X, FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, UNIX_EPOCH};

fn write_png(frame: &dracshot_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Write one solid-colour PNG at `path` with a pinned mtime
/// (distinct mtimes make the newest-first sort deterministic).
fn write_fixture_png(path: &Path, w: u32, h: u32, mtime: u64) -> Result<(), String> {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(w, h, Rgba([200u8, 60, 40, 255]));
    img.save(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let f = fs::File::options()
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    f.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(mtime)))
        .map_err(|e| format!("cannot set mtime on {}: {e}", path.display()))
}

/// Fixture directory: 3 real PNGs (1×1, 800×600, 1920×1080,
/// distinct mtimes) + 1 non-PNG file (skipped, counted).
fn fixture(root: &Path) -> Result<PathBuf, String> {
    write_fixture_png(&root.join("shot-1x1.png"), 1, 1, 1_700_000_000)?;
    write_fixture_png(&root.join("shot-800x600.png"), 800, 600, 1_700_000_100)?;
    write_fixture_png(&root.join("shot-1920x1080.png"), 1920, 1080, 1_700_000_200)?;
    fs::write(root.join("notes.txt"), "not a png\n")
        .map_err(|e| format!("cannot write notes.txt: {e}"))?;
    Ok(root.to_path_buf())
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracshot_gui::Frame,
    viewer: &ShotViewer,
    what: &str,
) -> Result<(), String> {
    let p = &viewer.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 20, 300, 44) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 96, 1100, 116) == 0 {
        return Err(format!("{what}: column header missing"));
    }
    if !viewer.entries.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.entries.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: entry rows missing"));
    }
    if frame.count_not_in(
        bg,
        CONTENT_X,
        (FOOTER_Y - 16) as u32,
        1256,
        FOOTER_Y as u32 + 4,
    ) == 0
    {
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
                println!("usage: dracshot-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracshot-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let shots_dir = match fixture(&fixture_dir) {
        Ok(d) => d,
        Err(e) => return fail(&e),
    };
    let theme = Theme::dark_default();

    // Frame 1: the shot list — 3 rows, newest first.
    let mut viewer = ShotViewer::new(theme.clone(), &shots_dir);
    if viewer.entry_count() != 3 {
        return fail(&format!("expected 3 entries, got {}", viewer.entry_count()));
    }
    if viewer.skipped != 1 {
        return fail(&format!("expected 1 skipped file, got {}", viewer.skipped));
    }
    if viewer.load_error.is_some() {
        return fail(&format!(
            "unexpected load error: {}",
            viewer.load_error.as_ref().unwrap()
        ));
    }
    println!(
        "SHOT-SELFTEST: load {} info={}",
        viewer.entries.len(),
        viewer.info_line()
    );
    // Newest-first: the 1920×1080 shot (mtime +200) is row 0.
    if viewer.entries[0].name != "shot-1920x1080.png" {
        return fail(&format!(
            "expected newest shot first, got {}",
            viewer.entries[0].name
        ));
    }
    if viewer.entries[0].dims() != "1920x1080" {
        return fail(&format!(
            "expected 1920x1080 dims, got {}",
            viewer.entries[0].dims()
        ));
    }
    let visible = viewer.visible_text(&font).join("\n");
    if !visible.contains("1920x1080") || !visible.contains("800x600") || !visible.contains("1x1") {
        return fail("dims missing from visible text");
    }
    if visible.contains("notes.txt") {
        return fail("skipped file must never be drawn");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m6e-shot-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("SHOT-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on row 1 (the 800×600 shot) + the
    // Capture key (the honest stub — status names the dracwm
    // screenshot protocol, nothing written).
    viewer.apply_key(ShotKey::Down);
    if viewer.selected_entry().map(|e| e.name.as_str()) != Some("shot-800x600.png") {
        return fail(&format!(
            "expected selection on shot-800x600.png, got {:?}",
            viewer.selected_entry().map(|e| &e.name)
        ));
    }
    let before: Vec<_> = match fs::read_dir(&shots_dir) {
        Ok(rd) => rd.map(|e| e.unwrap().file_name()).collect(),
        Err(e) => return fail(&format!("cannot re-read shots dir: {e}")),
    };
    viewer.apply_key(ShotKey::Capture);
    if !viewer.status.contains("not yet implemented")
        || !viewer.status.contains("dracwm screenshot protocol")
    {
        return fail(&format!("capture stub status wrong: {}", viewer.status));
    }
    match fs::read_dir(&shots_dir) {
        Ok(rd) => {
            let after: Vec<_> = rd.map(|e| e.unwrap().file_name()).collect();
            if after != before {
                return fail("Capture wrote to the shots directory");
            }
        }
        Err(e) => return fail(&format!("cannot re-read shots dir: {e}")),
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "capture-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m6e-shot-capture.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("SHOT-FRAME-OK capture-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("SHOT-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracshot-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracshot-gui --live --dir PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracshot-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracshot-gui --live --dir PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a SHOT-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut dir: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--dir" => dir = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("SHOT-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("SHOT-ERROR: --live needs --dir PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        dir,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("SHOT-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
