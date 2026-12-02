//! `dracclip-gui --selftest` — render the clipboard viewer
//! offscreen over a fixture history file, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dracclip-gui --live` runs the clipboard viewer as a real
//! xdg-shell toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `dracclip-gui --help` prints usage.

use dracclip_gui::{
    default_font_path, load_font, render, ClipEntry, ClipHistory, ClipKey, ClipViewer, CONTENT_X,
    FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracclip_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture history: 3 entries — one multi-line, one >200 chars,
/// one from "dracwm".
fn fixture(root: &Path) -> PathBuf {
    let path = root.join("history.tsv");
    let mut history = ClipHistory::new(&path);
    history
        .append(ClipEntry::new(
            "hello clipboard\nsecond line\nthird line",
            "dracterm",
            1_700_000_000,
        ))
        .expect("fixture entry 1");
    history
        .append(ClipEntry::new(
            &"word ".repeat(50),
            "dracedit-gui",
            1_700_000_100,
        ))
        .expect("fixture entry 2");
    history
        .append(ClipEntry::new(
            "copied from the compositor",
            "dracwm",
            1_700_000_200,
        ))
        .expect("fixture entry 3");
    path
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracclip_gui::Frame,
    viewer: &ClipViewer,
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
    if frame.count_not_in(bg, CONTENT_X, 96, 600, 116) == 0 {
        return Err(format!("{what}: column header missing"));
    }
    if !viewer.history.entries.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.history.entries.len() as u32 * ROW_H,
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
                println!("usage: dracclip-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracclip-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let history_path = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: the entry list — 3 rows, incl. the multi-line and
    // the >200-char entry.
    let mut viewer = ClipViewer::new(theme.clone(), &history_path);
    if viewer.entry_count() != 3 {
        return fail(&format!("expected 3 entries, got {}", viewer.entry_count()));
    }
    if viewer.history.skipped != 0 {
        return fail(&format!(
            "expected 0 skipped lines, got {}",
            viewer.history.skipped
        ));
    }
    println!(
        "CLIP-SELFTEST: load {} info={}",
        viewer.history.entries.len(),
        viewer.info_line()
    );
    // The first-line rule, checked on the rendered strings.
    let visible = viewer.visible_text(&font).join("\n");
    if visible.contains("second line") {
        return fail("multi-line entry drew past its first line");
    }
    if !visible.contains("hello clipboard") {
        return fail("first line missing from visible text");
    }
    if !visible.contains("dracwm") {
        return fail("source dracwm missing from visible text");
    }
    if !visible.contains('…') {
        return fail("long entry not truncated with an ellipsis");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m6c-clip-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CLIP-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on row 1 (the long entry) + the Copy key
    // (the honest stub — status names the entry, nothing written).
    viewer.apply_key(ClipKey::Down);
    if viewer.selected_entry().map(|e| e.source.as_str()) != Some("dracedit-gui") {
        return fail(&format!(
            "expected selection on dracedit-gui, got {:?}",
            viewer.selected_entry().map(|e| &e.source)
        ));
    }
    let before = match fs::read_to_string(&history_path) {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot re-read history: {e}")),
    };
    viewer.apply_key(ClipKey::Copy);
    if !viewer.status.contains("not yet implemented") || !viewer.status.contains("wl_data_device") {
        return fail(&format!("copy stub status wrong: {}", viewer.status));
    }
    match fs::read_to_string(&history_path) {
        Ok(after) if after == before => {}
        Ok(_) => return fail("Copy wrote to the history file"),
        Err(e) => return fail(&format!("cannot re-read history: {e}")),
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "copy-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m6c-clip-copy.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CLIP-FRAME-OK copy-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("CLIP-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracclip-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracclip-gui --live --history PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracclip-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracclip-gui --live --history PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a CLIP-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut history_path: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--history" => history_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("CLIP-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(history_path) = history_path else {
        eprintln!("CLIP-ERROR: --live needs --history PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        history_path,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CLIP-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
