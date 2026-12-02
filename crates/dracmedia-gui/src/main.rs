//! `dracmedia-gui --selftest` — render the media player
//! offscreen over a fixture media dir, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dracmedia-gui --live` runs the player as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `dracmedia-gui --help` prints usage.

use dracmedia_gui::{
    build_wav, default_font_path, load_font, render, MediaKey, MediaViewer, CONTENT_X, FOOTER_Y,
    LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracmedia_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture media dir: 2 WAVs (1 s mono 8000 Hz 16-bit; 2.5 s
/// stereo 44100 Hz 16-bit) + 1 .mp4 (a name only — listed as
/// video/not implemented) + 1 corrupt .wav (truncated header —
/// a row carrying its error).
fn fixture(root: &Path) -> PathBuf {
    let dir = root.join("media");
    fs::create_dir_all(&dir).expect("fixture media dir");
    fs::write(dir.join("a-tone.wav"), build_wav(1, 8000, 16, 8000)).expect("fixture wav 1");
    fs::write(dir.join("b-song.wav"), build_wav(2, 44100, 16, 110_250)).expect("fixture wav 2");
    fs::write(dir.join("c-clip.mp4"), b"fake mp4 bytes").expect("fixture mp4");
    let mut broken = build_wav(1, 8000, 16, 8000);
    broken.truncate(10);
    fs::write(dir.join("d-broken.wav"), broken).expect("fixture corrupt wav");
    dir
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracmedia_gui::Frame,
    viewer: &MediaViewer,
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
    if !viewer.entries.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.entries.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: media rows missing"));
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
                println!("usage: dracmedia-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracmedia-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let media_dir = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: the media list — 2 WAVs, 1 video, 1 corrupt WAV.
    let mut viewer = MediaViewer::new(theme.clone(), &media_dir);
    if viewer.entry_count() != 4 {
        return fail(&format!("expected 4 entries, got {}", viewer.entry_count()));
    }
    println!(
        "MEDIA-SELFTEST: load {} info={}",
        viewer.entry_count(),
        viewer.info_line()
    );
    // The real WAV figures and the honest labels, checked on the
    // rendered strings.
    let visible = viewer.visible_text(&font).join("\n");
    if !visible.contains("1.00 s") || !visible.contains("2.50 s") {
        return fail("real WAV durations missing from visible text");
    }
    if !visible.contains("8000 Hz") || !visible.contains("44100 Hz") {
        return fail("real WAV sample rates missing from visible text");
    }
    if !visible.contains("video — not implemented (D7)") {
        return fail("video D7 label missing from visible text");
    }
    if !visible.contains("corrupt") {
        return fail("corrupt WAV row missing from visible text");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m6f-media-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("MEDIA-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on row 1 (the 2.5 s stereo WAV) + the
    // Play key (the honest stub — status names the missing
    // audio backend, nothing is played).
    viewer.apply_key(MediaKey::Down);
    if viewer.selected_entry().map(|e| e.name.as_str()) != Some("b-song.wav") {
        return fail(&format!(
            "expected selection on b-song.wav, got {:?}",
            viewer.selected_entry().map(|e| &e.name)
        ));
    }
    viewer.apply_key(MediaKey::Play);
    if !viewer.status.contains("not yet implemented") || !viewer.status.contains("audio backend") {
        return fail(&format!("play stub status wrong: {}", viewer.status));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "play-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m6f-media-play.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("MEDIA-FRAME-OK play-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("MEDIA-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracmedia-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracmedia-gui --live --dir PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracmedia-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracmedia-gui --live --dir PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a MEDIA-ERROR line on failure.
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
                eprintln!("MEDIA-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("MEDIA-ERROR: --live needs --dir PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        dir,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("MEDIA-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
