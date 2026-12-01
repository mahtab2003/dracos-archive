//! `dracdisk-gui --selftest` — render the disk tool offscreen
//! over a fixture sysfs + mounts tree, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dracdisk-gui --live` runs the tool as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M4 step 2).
//!
//! `dracdisk-gui --help` prints usage.

use dracdisk_gui::{
    default_font_path, load_font, render, DiskKey, DiskViewer, CONTENT_X, FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracdisk_gui::Frame, path: &Path) -> Result<(), String> {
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

fn write_device(
    block: &Path,
    name: &str,
    size_sectors: u64,
    model: Option<&str>,
    rotational: u32,
    parts: &[(&str, u64, u64)],
) {
    let dir = block.join(name);
    fs::create_dir_all(dir.join("queue")).unwrap();
    fs::write(dir.join("size"), format!("{size_sectors}\n")).unwrap();
    fs::write(dir.join("dev"), "8:0\n").unwrap();
    fs::write(dir.join("queue/rotational"), format!("{rotational}\n")).unwrap();
    fs::write(dir.join("removable"), "0\n").unwrap();
    if let Some(model) = model {
        fs::create_dir_all(dir.join("device")).unwrap();
        fs::write(dir.join("device/model"), format!("{model}\n")).unwrap();
    }
    for (pname, start, size) in parts {
        let pdir = dir.join(pname);
        fs::create_dir_all(&pdir).unwrap();
        fs::write(pdir.join("partition"), "1\n").unwrap();
        fs::write(pdir.join("start"), format!("{start}\n")).unwrap();
        fs::write(pdir.join("size"), format!("{size}\n")).unwrap();
        fs::write(pdir.join("dev"), "8:1\n").unwrap();
    }
}

/// Fixture sysfs + mounts: vda (20 GiB SSD, 2 partitions, vda1
/// mounted at /) + sda (500 GiB spinning with a model, 1
/// partition mounted at an escaped path).
fn fixture(root: &Path) -> (PathBuf, PathBuf) {
    let sys = root.join("sys");
    let block = sys.join("block");
    fs::create_dir_all(&block).expect("fixture block dir");
    write_device(
        &block,
        "vda",
        41_943_040,
        None,
        0,
        &[("vda1", 2048, 2_097_152), ("vda2", 2_099_200, 39_843_840)],
    );
    write_device(
        &block,
        "sda",
        1_048_576_000,
        Some("ATA TestDisk 500"),
        1,
        &[("sda1", 2048, 1_048_573_952)],
    );
    let proc = root.join("proc");
    fs::create_dir_all(&proc).unwrap();
    fs::write(
        proc.join("mounts"),
        "/dev/vda1 / ext4 rw,relatime 0 0\n/dev/sda1 /mnt/my\\040disk ext4 rw,relatime 0 0\n",
    )
    .unwrap();
    (sys, proc)
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracdisk_gui::Frame,
    viewer: &DiskViewer,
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
        return Err(format!("{what}: device rows missing"));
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
                println!("usage: dracdisk-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracdisk-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let (sys, proc) = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: device list.
    let mut viewer = DiskViewer::new(theme.clone());
    viewer.load(&sys, &proc);
    if let Some(e) = &viewer.load_error {
        return fail(&format!("fixture sysfs did not load: {e}"));
    }
    if viewer.device_count() != 2 || viewer.partition_count() != 3 {
        return fail(&format!(
            "expected 2 devices / 3 partitions, got {} / {}",
            viewer.device_count(),
            viewer.partition_count()
        ));
    }
    println!(
        "DISK-SELFTEST: load {} info={}",
        viewer.rows.len(),
        viewer.info_line()
    );
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m4c-disk-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("DISK-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on the sda1 partition (row 1) + the Format key
    // (the honest stub — status names the device, nothing written).
    viewer.apply_key(DiskKey::Down); // selection on sda1 (row 1)
    if viewer.selected_row().map(|r| r.dev_path.as_str()) != Some("/dev/sda1") {
        return fail(&format!(
            "expected selection on /dev/sda1, got {:?}",
            viewer.selected_row().map(|r| &r.dev_path)
        ));
    }
    viewer.apply_key(DiskKey::Format);
    if !viewer
        .status
        .contains("Format /dev/sda1: not yet implemented")
    {
        return fail(&format!("format stub status wrong: {}", viewer.status));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "format-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m4c-disk-format.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("DISK-FRAME-OK format-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("DISK-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracdisk-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracdisk-gui --live [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracdisk-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracdisk-gui --live [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M4 step 2). Exit 1 with a DISK-ERROR line on failure.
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
                eprintln!("DISK-ERROR: unknown argument {other}");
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
            eprintln!("DISK-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
