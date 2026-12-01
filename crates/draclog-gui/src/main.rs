//! `draclog-gui --selftest` — render the log viewer offscreen
//! over a fixture log, write PNGs, pixel-validate, exit 0 on
//! success. No compositor, no writes to the live system.
//!
//! `draclog-gui --live` runs the viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M4 step 2).
//!
//! `draclog-gui --help` prints usage.

use draclog::{Level, Logger};
use draclog_gui::{
    default_font_path, load_font, render, LogKey, LogViewer, CONTENT_X, FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &draclog_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture log: 30 records across all levels + two units, written
/// with the real `draclog::Logger`, plus one hand-written
/// malformed line (skipped, never fatal).
fn fixture_log(path: &Path) -> Result<(), String> {
    let logger = Logger::open(path, false, Level::Debug)
        .map_err(|e| format!("cannot open fixture log: {e}"))?;
    for i in 0..10 {
        logger.info("dracinit", &format!("boot step {i} done"));
        logger.debug("dracdev", &format!("uevent {i} processed"));
        logger.warn("dracnet", &format!("retry {i} after timeout"));
    }
    logger.error("dracinit", "service bar failed to start");
    logger.error("dracdev", "cannot open /dev/tty1");
    drop(logger);
    // One malformed line, appended by hand.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot append malformed line: {e}"))?;
    writeln!(f, "this line is not a log record")
        .map_err(|e| format!("cannot write malformed line: {e}"))?;
    Ok(())
}

/// Validate one rendered frame: ember bar, title, rows, footer.
fn validate_frame(
    frame: &draclog_gui::Frame,
    viewer: &LogViewer,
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
    let n = viewer.visible_len().min(22);
    if n > 0 && frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + n as u32 * ROW_H) == 0 {
        return Err(format!("{what}: record rows missing"));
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
                println!("usage: draclog-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("draclog-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let log_path = fixture_dir.join("dracinit.log");
    if let Err(e) = fixture_log(&log_path) {
        return fail(&e);
    }
    let theme = Theme::dark_default();

    // Frame 1: all records (32: 30 + 2 errors).
    let mut viewer = LogViewer::open(&log_path, theme.clone());
    if let Some(e) = &viewer.load_error {
        return fail(&format!("fixture log did not open: {e}"));
    }
    if viewer.records.len() != 32 {
        return fail(&format!(
            "expected 32 records, got {}",
            viewer.records.len()
        ));
    }
    if viewer.skipped != 1 {
        return fail(&format!("expected 1 skipped line, got {}", viewer.skipped));
    }
    println!(
        "LOG-SELFTEST: open {} info={}",
        log_path.display(),
        viewer.info_line()
    );
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "all") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m4b-log-all.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("LOG-FRAME-OK all -> {}", path.display());

    // Frame 2: errors only, selection moved to the second error.
    viewer.apply_key(LogKey::FilterError);
    if viewer.visible_len() != 2 {
        return fail(&format!(
            "expected 2 error records, got {}",
            viewer.visible_len()
        ));
    }
    viewer.apply_key(LogKey::Down);
    if viewer.selected != 1 {
        return fail(&format!("expected selection 1, got {}", viewer.selected));
    }
    let rec = viewer.selected_record().expect("selected error record");
    if rec.message != "cannot open /dev/tty1" {
        return fail(&format!("wrong selected error: {}", rec.message));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "errors") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H;
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m4b-log-errors.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("LOG-FRAME-OK errors -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("LOG-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: draclog-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       draclog-gui --live [--file PATH] [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: draclog-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       draclog-gui --live [--file PATH] [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M4 step 2). Exit 1 with a LOG-ERROR line on failure.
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
                eprintln!("LOG-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file_path) = file_path else {
        eprintln!("LOG-ERROR: --live needs --file PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        file_path,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("LOG-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
