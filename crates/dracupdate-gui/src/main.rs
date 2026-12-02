//! `dracupdate-gui --selftest` — render the update manager
//! offscreen over a fixture installed DB + repo index, write
//! PNGs, pixel-validate, exit 0 on success. No compositor, no
//! writes to the live system.
//!
//! `dracupdate-gui --live` runs the manager as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M5 step 2).
//!
//! `dracupdate-gui --help` prints usage.

use dracpkg::install::{save_installed, InstallRoot, InstalledPackage};
use dracpkg::manifest::Arch;
use dracpkg::repo::{render_index, IndexPackage, RepoIndex};
use dracpkg::version::Version;
use dractheme::Theme;
use dracupdate_gui::{
    default_font_path, load_font, render, UpdateKey, UpdateManager, CONTENT_X, FOOTER_Y, LIST_Y0,
    ROW_H,
};
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracupdate_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture: a temp root with hello-drac 0.1.0 + dracsh 0.1.0
/// installed, and an index offering hello-drac 0.2.0 (an update),
/// dracsh 0.1.0 (current) and newpkg 1.0.0 (not installed).
fn fixture(root: &Path) -> (PathBuf, PathBuf) {
    let install_root = InstallRoot::resolve_with_root(Some(root.to_path_buf()), None);
    for (name, version) in [("hello-drac", "0.1.0"), ("dracsh", "0.1.0")] {
        let pkg = InstalledPackage {
            name: name.to_string(),
            version: Version::parse(version).unwrap(),
            arch: Arch::X86_64,
            group: None,
            depends: Vec::new(),
            provides: Vec::new(),
            files: Vec::new(),
        };
        save_installed(&install_root, &pkg).expect("fixture installed record");
    }
    // Packages MUST be in canonical (name, version) order:
    // parse_index rejects any other order.
    let index = RepoIndex {
        repo: "dracos".to_string(),
        channel: "stable".to_string(),
        arch: Arch::X86_64,
        generated: "2026-12-01".to_string(),
        packages: vec![
            IndexPackage {
                name: "dracsh".to_string(),
                version: Version::parse("0.1.0").unwrap(),
                arch: Arch::X86_64,
                file: "pool/dracsh_0.1.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 99_999,
            },
            IndexPackage {
                name: "hello-drac".to_string(),
                version: Version::parse("0.2.0").unwrap(),
                arch: Arch::X86_64,
                file: "pool/hello-drac_0.2.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 12_345,
            },
            IndexPackage {
                name: "newpkg".to_string(),
                version: Version::parse("1.0.0").unwrap(),
                arch: Arch::X86_64,
                file: "pool/newpkg_1.0.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 5_000,
            },
        ],
    };
    let index_path = root.join("index.json");
    fs::write(&index_path, render_index(&index)).expect("fixture index");
    (root.to_path_buf(), index_path)
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracupdate_gui::Frame,
    manager: &UpdateManager,
    what: &str,
) -> Result<(), String> {
    let p = &manager.theme.palette;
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
    if !manager.rows.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + manager.rows.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: update rows missing"));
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
                println!("usage: dracupdate-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracupdate-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let (root, index_path) = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: the update list — exactly one row, hello-drac.
    let mut manager = UpdateManager::new(theme.clone());
    manager.load(&index_path, &root);
    if let Some(e) = &manager.index_error {
        return fail(&format!("fixture index did not load: {e}"));
    }
    if let Some(e) = &manager.installed_error {
        return fail(&format!("fixture installed DB did not load: {e}"));
    }
    if manager.update_count() != 1 || manager.installed_count() != 2 {
        return fail(&format!(
            "expected 1 update / 2 installed, got {} / {}",
            manager.update_count(),
            manager.installed_count()
        ));
    }
    println!(
        "UPDATE-SELFTEST: load {} info={}",
        manager.rows.len(),
        manager.info_line()
    );
    let frame = render(&manager, &font);
    if let Err(e) = validate_frame(&frame, &manager, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m5a-update-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("UPDATE-FRAME-OK list -> {}", path.display());

    // Frame 2: the Apply key (the honest stub — status names the
    // privileged path, nothing written).
    manager.apply_key(UpdateKey::ApplyAll);
    if !manager
        .status
        .contains("Apply 1 updates: not yet implemented")
    {
        return fail(&format!("apply stub status wrong: {}", manager.status));
    }
    let frame = render(&manager, &font);
    if let Err(e) = validate_frame(&frame, &manager, "apply-stub") {
        return fail(&e);
    }
    let field = manager.theme.palette.field.to_argb();
    if frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 0");
    }
    let path = out_dir.join("frame-m5a-update-apply.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("UPDATE-FRAME-OK apply-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("UPDATE-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracupdate-gui --selftest [--font PATH] [--out-dir PATH]");
        println!(
            "       dracupdate-gui --live --index PATH --root PATH [--font PATH] [--exit-after N]"
        );
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracupdate-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!(
        "       dracupdate-gui --live --index PATH --root PATH [--font PATH] [--exit-after N]"
    );
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M5 step 2). Exit 1 with an UPDATE-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut index_path: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--index" => index_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--root" => root = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("UPDATE-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(index_path), Some(root)) = (index_path, root) else {
        eprintln!("UPDATE-ERROR: --live needs --index PATH --root PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        index_path,
        root,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("UPDATE-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
