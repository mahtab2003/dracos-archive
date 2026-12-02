//! `dracbackup-gui --selftest` — render the backup tool offscreen
//! over a fixture snapshot list, write PNGs, pixel-validate,
//! exit 0 on success. No compositor, no writes to the live
//! system.
//!
//! `dracbackup-gui --live` runs the tool as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M5 step 2).
//!
//! `dracbackup-gui --help` prints usage.

use dracbackup_gui::{
    default_font_path, load_font, render, BackupKey, BackupViewer, CONTENT_X, FOOTER_Y, LIST_Y0,
    ROW_H,
};
use dracdisk::snapshot::SubvolInfo;
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracbackup_gui::Frame, path: &Path) -> Result<(), String> {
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

fn info(name: &str, generation: u64, readonly: bool, is_snapshot: bool, uuid0: u8) -> SubvolInfo {
    let mut uuid = [0u8; 16];
    uuid[0] = uuid0;
    SubvolInfo {
        treeid: generation,
        name: name.to_string(),
        parent_id: 5,
        generation,
        readonly,
        is_snapshot,
        uuid,
        parent_uuid: [0; 16],
    }
}

/// Fixture: 3 snapshots + 1 plain subvolume (excluded).
fn fixture() -> Vec<SubvolInfo> {
    vec![
        info("@2026-12-01", 43, true, true, 0xab),
        info("@2026-11-30", 42, true, true, 0xcd),
        info("@root-backup", 44, false, true, 0xef),
        info("@root", 5, false, false, 0x01),
    ]
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracbackup_gui::Frame,
    viewer: &BackupViewer,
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
    if !viewer.rows.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.rows.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: snapshot rows missing"));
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
                println!("usage: dracbackup-gui --selftest [--font PATH] [--out-dir PATH]");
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

    // Frame 1: the snapshot list — 3 rows, sorted by name.
    let mut viewer = BackupViewer::new(theme.clone());
    viewer.set_snapshots(fixture());
    if viewer.snapshot_count() != 3 {
        return fail(&format!(
            "expected 3 snapshots, got {}",
            viewer.snapshot_count()
        ));
    }
    println!(
        "BACKUP-SELFTEST: load {} info={}",
        viewer.rows.len(),
        viewer.info_line()
    );
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m5b-backup-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("BACKUP-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on row 1 + the Restore key (the honest
    // stub — status names the snapshot, nothing written).
    viewer.apply_key(BackupKey::Down);
    if viewer.selected_row().map(|r| r.name.as_str()) != Some("@2026-12-01") {
        return fail(&format!(
            "expected selection on @2026-12-01, got {:?}",
            viewer.selected_row().map(|r| &r.name)
        ));
    }
    viewer.apply_key(BackupKey::Restore);
    if !viewer
        .status
        .contains("Restore @2026-12-01: not yet implemented")
    {
        return fail(&format!("restore stub status wrong: {}", viewer.status));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "restore-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m5b-backup-restore.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("BACKUP-FRAME-OK restore-stub -> {}", path.display());

    println!("BACKUP-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracbackup-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracbackup-gui --live --dir PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracbackup-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracbackup-gui --live --dir PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M5 step 2). Exit 1 with a BACKUP-ERROR line on failure.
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
                eprintln!("BACKUP-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("BACKUP-ERROR: --live needs --dir PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        dir,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("BACKUP-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
