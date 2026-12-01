//! `dracarchive-gui --selftest` — render the archive manager
//! offscreen over a generated fixture tar, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dracarchive-gui --live` runs the manager as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M3 step 2).
//!
//! `dracarchive-gui --help` prints usage.

use dracarchive_gui::{
    default_font_path, load_font, render, ArchiveKey, ArchiveViewer, CONTENT_X, FOOTER_Y, LIST_Y0,
    ROW_H,
};
use dracpkg::tar::{write_tar, Entry, EntryKind};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod live;

fn write_png(frame: &dracarchive_gui::Frame, path: &Path) -> Result<(), String> {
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

fn file(path: &str, data: &[u8]) -> Entry {
    Entry {
        path: path.to_string(),
        kind: EntryKind::File,
        mode: 0o644,
        size: data.len() as u64,
        data: data.to_vec(),
    }
}

/// Fixture tar: a dir, two text files, one symlink.
fn fixture_tar() -> Vec<u8> {
    let entries = vec![
        Entry {
            path: "docs".to_string(),
            kind: EntryKind::Dir,
            mode: 0o755,
            size: 0,
            data: Vec::new(),
        },
        file("docs/a.txt", b"hello archive"),
        file("b.txt", b"world"),
        Entry {
            path: "link".to_string(),
            kind: EntryKind::Symlink,
            mode: 0o777,
            size: 0,
            data: b"b.txt".to_vec(),
        },
    ];
    write_tar(&entries).expect("fixture tar must build")
}

/// Validate one rendered frame: ember bar, title, entry rows,
/// footer.
fn validate_frame(
    frame: &dracarchive_gui::Frame,
    viewer: &ArchiveViewer,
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
    if viewer.entries.len() > 0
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
                println!("usage: dracarchive-gui --selftest [--font PATH] [--out-dir PATH]");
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
    // Fixture tar + extract destination in a deterministic temp
    // dir (same pattern as the fm test).
    let fixture_dir = std::env::temp_dir().join("dracarchive-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let tar_path = fixture_dir.join("fixture.tar");
    if let Err(e) = fs::write(&tar_path, fixture_tar()) {
        return fail(&format!("cannot write fixture: {e}"));
    }
    let theme = Theme::dark_default();

    // Frame 1: list view.
    let mut viewer = ArchiveViewer::open(&tar_path, theme.clone());
    println!(
        "ARCHIVE-SELFTEST: open {} info={}",
        tar_path.display(),
        viewer.info_line()
    );
    if viewer.load_error.is_some() {
        return fail(&format!(
            "fixture tar did not open: {:?}",
            viewer.load_error
        ));
    }
    if viewer.entries.len() != 4 {
        return fail(&format!("expected 4 entries, got {}", viewer.entries.len()));
    }
    if viewer.total_size() != 18 {
        return fail(&format!("expected total 18 B, got {}", viewer.total_size()));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3b-archive-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("ARCHIVE-FRAME-OK list -> {}", path.display());

    // Frame 2: after extract_all — the status proof + the
    // extracted bytes read back and compared.
    let dest = fixture_dir.join("extracted");
    if let Err(e) = viewer.extract_all(&dest) {
        return fail(&format!("extract_all: {e}"));
    }
    let back = match fs::read(dest.join("docs/a.txt")) {
        Ok(b) => b,
        Err(e) => return fail(&format!("extracted file unreadable: {e}")),
    };
    if back != b"hello archive" {
        return fail(&format!("extracted bytes wrong: {back:?}"));
    }
    if fs::read_link(dest.join("link")).is_err() {
        return fail("extracted symlink missing");
    }
    println!(
        "ARCHIVE-SELFTEST: extracted {} entries to {}",
        viewer.entries.len(),
        dest.display()
    );
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "extracted") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3b-archive-extracted.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("ARCHIVE-FRAME-OK extracted -> {}", path.display());

    // Frame 3: selection moved to the symlink row (Down x3) —
    // the selected-row highlight moves with it.
    viewer.apply_key(ArchiveKey::Down);
    viewer.apply_key(ArchiveKey::Down);
    viewer.apply_key(ArchiveKey::Down);
    if viewer.entries[viewer.selected].path != "link" {
        return fail(&format!(
            "expected selection on link, got {}",
            viewer.entries[viewer.selected].path
        ));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "selected") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + 3 * ROW_H;
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on the link row");
    }
    let path = out_dir.join("frame-m3b-archive-selected.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("ARCHIVE-FRAME-OK selected -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("ARCHIVE-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracarchive-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracarchive-gui --live --file PATH [--extract-dir DIR] [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracarchive-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracarchive-gui --live --file PATH [--extract-dir DIR] [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M3 step 2). Exit 1 with an ARCHIVE-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut file_path: Option<PathBuf> = None;
    let mut extract_dir: Option<PathBuf> = None;
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--file" => file_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--extract-dir" => extract_dir = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("ARCHIVE-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file_path) = file_path else {
        eprintln!("ARCHIVE-ERROR: --live needs --file PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        file_path,
        extract_dir,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ARCHIVE-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
