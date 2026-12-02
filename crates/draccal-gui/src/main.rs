//! `draccal-gui --selftest` — render the calendar offscreen over
//! a fixture event store (fixed month 2026-12: 2026-12-01 is a
//! Tuesday, verified with `date -d`), write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `draccal-gui --live` runs the calendar as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `draccal-gui --help` prints usage.

use draccal_gui::{
    default_font_path, load_font, render, weekday_of, CalKey, CalendarViewer, CELL_H, CELL_W,
    CONTENT_X, EVENTS_Y0, EVENT_ROW_H, FOOTER_Y, GRID_Y0,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &draccal_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture event store: one timed event (Dec 1) + one all-day
/// event (Dec 15) + one malformed line (skipped, counted).
fn fixture(root: &Path) -> PathBuf {
    let path = root.join("events.tsv");
    fs::write(
        &path,
        "2026-12-01\tTeam standup\t09:30\n\
         2026-12-15\tRelease day\t\n\
         not-a-date\tBroken line\t10:00\n",
    )
    .unwrap();
    path
}

/// Validate one rendered frame: ember bar, title, month header,
/// weekday header, grid cells, footer; event rows when the
/// selected day has events.
fn validate_frame(
    frame: &draccal_gui::Frame,
    viewer: &CalendarViewer,
    what: &str,
) -> Result<(), String> {
    let p = &viewer.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 20, 400, 44) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 56, 400, 80) == 0 {
        return Err(format!("{what}: month header missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 96, 1256, 116) == 0 {
        return Err(format!("{what}: weekday header missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, GRID_Y0, 1256, GRID_Y0 + 2 * CELL_H) == 0 {
        return Err(format!("{what}: grid cells missing"));
    }
    if !viewer.events_on(viewer.selected).is_empty()
        && frame.count_not_in(bg, CONTENT_X, EVENTS_Y0, 1256, EVENTS_Y0 + EVENT_ROW_H) == 0
    {
        return Err(format!("{what}: event rows missing"));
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
                println!("usage: draccal-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("draccal-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let store = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // The fixed month: 2026-12-01 is a Tuesday (weekday 2).
    if weekday_of(2026, 12, 1) != 2 {
        return fail(&format!(
            "weekday_of(2026, 12, 1) = {}, expected 2 (Tuesday)",
            weekday_of(2026, 12, 1)
        ));
    }

    let mut viewer = CalendarViewer::new(theme.clone(), 2026, 12);
    viewer.set_today((2026, 12, 1));
    viewer.load(&store);
    if viewer.event_count() != 2 {
        return fail(&format!("expected 2 events, got {}", viewer.event_count()));
    }
    if viewer.skipped != 1 {
        return fail(&format!("expected 1 skipped line, got {}", viewer.skipped));
    }
    println!(
        "CAL-SELFTEST: load {} info={}",
        viewer.events.len(),
        viewer.info_line()
    );

    // Frame 1: the month grid — selection on Dec 1 (today, timed
    // event). The event marker sits under the Dec 1 number
    // (col 2, row 0).
    if viewer.selected != (2026, 12, 1) {
        return fail(&format!(
            "expected selection on 2026-12-01, got {:?}",
            viewer.selected
        ));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "grid") {
        return fail(&e);
    }
    let accent = viewer.theme.palette.accent.to_argb();
    let cell_x0 = CONTENT_X + 2 * CELL_W; // Tuesday column
    if frame.count_in(
        accent,
        cell_x0 + 8,
        GRID_Y0 + 40,
        cell_x0 + 36,
        GRID_Y0 + 44,
    ) == 0
    {
        return fail("event marker missing on Dec 1");
    }
    if !viewer
        .visible_text()
        .join("\n")
        .contains("09:30 Team standup")
    {
        return fail("timed event missing from visible text");
    }
    let path = out_dir.join("frame-m6a-cal-grid.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CAL-FRAME-OK grid -> {}", path.display());

    // Frame 2: selection moved to Dec 15 (the all-day event).
    for _ in 0..14 {
        viewer.apply_key(CalKey::Right);
    }
    if viewer.selected != (2026, 12, 15) {
        return fail(&format!(
            "expected selection on 2026-12-15, got {:?}",
            viewer.selected
        ));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "events") {
        return fail(&e);
    }
    if !viewer
        .visible_text()
        .join("\n")
        .contains("all-day Release day")
    {
        return fail("all-day event missing from visible text");
    }
    let path = out_dir.join("frame-m6a-cal-events.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CAL-FRAME-OK events -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("CAL-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: draccal-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       draccal-gui --live --events PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: draccal-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       draccal-gui --live --events PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a CAL-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut events_path: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--events" => events_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("CAL-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(events_path) = events_path else {
        eprintln!("CAL-ERROR: --live needs --events PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        events_path,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CAL-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
