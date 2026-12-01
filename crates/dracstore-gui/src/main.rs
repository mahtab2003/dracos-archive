//! `dracstore-gui --selftest` — render the software centre
//! offscreen over a fixture index + fixture installed records,
//! write PNGs, pixel-validate, exit 0 on success. No compositor,
//! no writes to the live system: the fixture lives under
//! `--fixture-dir` (default `build/phase12/store-fixture`).
//!
//! `dracstore-gui --index PATH [--installed-root PATH]` renders
//! one real index instead (parse-only for a bare file — the frame
//! says so; the signature-verified path is `dracpkg update`'s
//! cache, read by the store at runtime).
//!
//! `dracstore-gui --live [--index PATH] [--installed-root PATH]`
//! runs the software centre as a real xdg-shell toplevel client
//! (Phase 12 M5 step 2).
//!
//! `dracstore-gui --help` prints usage.

mod live;

use dracpkg::install::{render_db, InstalledPackage};
use dracpkg::manifest::Arch;
use dracpkg::repo::{render_index, IndexPackage, RepoIndex};
use dracpkg::version::Version;
use dracstore_gui::{
    default_font_path, load_font, load_index_file, render, row_y, Frame, StoreState, CONTENT_X,
    NAME_X, ROW_DY, SEARCH_W, SEARCH_X, SEARCH_Y0, SEARCH_Y1,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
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

/// Fixture index: 5 packages, built through dracpkg's own
/// `render_index` (the canonical byte format `build_index`
/// emits), so the file the store reads is byte-shaped like a
/// real repo index. Versions exercise all three statuses:
/// dracnet is installed older (update), hello-drac is installed
/// at the index version, the rest are not installed.
fn fixture_index() -> RepoIndex {
    let pkg = |name: &str, version: &str, size: u64, c: char| IndexPackage {
        name: name.to_string(),
        version: Version::parse(version).unwrap(),
        arch: Arch::X86_64,
        file: format!("pool/{name}_{version}_x86_64.drac"),
        sha256: c.to_string().repeat(64),
        size,
    };
    RepoIndex {
        repo: "dracos".to_string(),
        channel: "stable".to_string(),
        arch: Arch::X86_64,
        generated: "2026-12-01".to_string(),
        packages: vec![
            pkg("dracdesk", "0.3.0", 1_258_291, 'a'),
            pkg("dracfm-gui", "0.2.0", 2048, 'b'),
            pkg("dracnet", "0.9.1", 475, 'c'),
            pkg("dracsh", "1.0.0", 307_200, 'd'),
            pkg("hello-drac", "0.1.0", 475, 'e'),
        ],
    }
}

fn fixture_installed(name: &str, version: &str) -> InstalledPackage {
    InstalledPackage {
        name: name.to_string(),
        version: Version::parse(version).unwrap(),
        arch: Arch::X86_64,
        group: None,
        depends: vec![],
        provides: vec![],
        files: vec![],
    }
}

/// Build the fixture: `index.json` + an installed root with two
/// records written by dracpkg's own `render_db`.
fn build_fixture(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let _ = fs::remove_dir_all(dir);
    let installed_root = dir.join("root");
    let installed_dir = installed_root.join("var/lib/dracpkg/installed");
    fs::create_dir_all(&installed_dir)
        .map_err(|e| format!("cannot create {}: {e}", installed_dir.display()))?;
    let index_path = dir.join("index.json");
    fs::write(&index_path, render_index(&fixture_index()))
        .map_err(|e| format!("cannot write {}: {e}", index_path.display()))?;
    for (name, version) in [("dracnet", "0.9.0"), ("hello-drac", "0.1.0")] {
        let rec = fixture_installed(name, version);
        let path = installed_dir.join(format!("{name}.db"));
        fs::write(&path, render_db(&rec))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok((index_path, installed_root))
}

/// Validate one rendered frame: ember bar, title, repo line,
/// search field, first-row name, footer — plus the expected
/// filtered row count (rows past it must be bare background).
fn validate_frame(frame: &Frame, state: &StoreState, what: &str) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    let field = p.field.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 40, 400, 68) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 80, 900, 104) == 0 {
        return Err(format!("{what}: repo line missing"));
    }
    if frame.count_in(
        field,
        SEARCH_X + 2,
        SEARCH_Y0 + 2,
        SEARCH_X + SEARCH_W - 2,
        SEARCH_Y1 - 2,
    ) < 1000
    {
        return Err(format!("{what}: search field missing"));
    }
    let n = state.filtered().len();
    if n == 0 {
        if frame.count_not_in(bg, CONTENT_X, 170, 1100, 196) == 0 {
            return Err(format!("{what}: empty-state line missing"));
        }
    } else {
        if frame.count_not_in(bg, NAME_X, row_y(0), 500, row_y(0) + 26) == 0 {
            return Err(format!("{what}: first-row name missing"));
        }
        if frame.pixel(14, row_y(0) + 15) != accent {
            return Err(format!("{what}: selected-row tick missing"));
        }
        // Rows past the filtered count must be bare background
        // (no stale row drawn under the list).
        if n < 12 {
            let y = row_y(n);
            if frame.count_not_in(bg, NAME_X, y, 1000, y + ROW_DY) != 0 {
                return Err(format!("{what}: row {n} drawn past the filtered list"));
            }
        }
    }
    if frame.count_not_in(bg, CONTENT_X, 676, 1100, 700) == 0 {
        return Err(format!("{what}: footer missing"));
    }
    Ok(())
}

fn selftest(out_dir: &Path, fixture_dir: &Path, font_path: &Path) -> Result<(), String> {
    let (index_path, installed_root) = build_fixture(fixture_dir)?;
    // The fixture index must parse through the real loader.
    let index = load_index_file(&index_path)?;
    if index.packages.len() != 5 {
        return Err(format!(
            "fixture index has {} packages, expected 5",
            index.packages.len()
        ));
    }
    let font = load_font(font_path)?;
    let theme = Theme::dark_default();
    fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;

    // Frame 1: all packages.
    let mut state = StoreState::new(theme.clone());
    state.load_index_file(&index_path);
    state.load_installed(&installed_root);
    if state.index_error.is_some() || state.installed_error.is_some() {
        return Err(format!(
            "fixture load failed: index={:?} installed={:?}",
            state.index_error, state.installed_error
        ));
    }
    if state.filtered().len() != 5 || state.count_line() != "5 packages, 2 installed" {
        return Err(format!("all frame: {}", state.count_line()));
    }
    let frame = render(&state, &font);
    validate_frame(&frame, &state, "all")?;
    write_png(&frame, &out_dir.join("frame-m5-store-all.png"))?;
    println!("STORE-SELFTEST all: {}", state.footer_line());

    // Frame 2: search "desk" (1 match — the filter narrows).
    for c in "desk".chars() {
        state.apply_key(dracstore_gui::StoreKey::Char(c));
    }
    if state.filtered().len() != 1 {
        return Err(format!(
            "search frame: {} matches, expected 1",
            state.filtered().len()
        ));
    }
    let frame = render(&state, &font);
    validate_frame(&frame, &state, "search")?;
    write_png(&frame, &out_dir.join("frame-m5-store-search.png"))?;
    println!("STORE-SELFTEST search \"desk\": 1 match");

    // Frame 3: installed-only (2 packages).
    let mut state = StoreState::new(theme);
    state.load_index_file(&index_path);
    state.load_installed(&installed_root);
    state.apply_key(dracstore_gui::StoreKey::ToggleInstalled);
    if state.filtered().len() != 2 {
        return Err(format!(
            "installed-only frame: {} packages, expected 2",
            state.filtered().len()
        ));
    }
    let names: Vec<&str> = state.filtered().iter().map(|p| p.name.as_str()).collect();
    if names != ["dracnet", "hello-drac"] {
        return Err(format!("installed-only frame: unexpected {names:?}"));
    }
    let frame = render(&state, &font);
    validate_frame(&frame, &state, "installed-only")?;
    write_png(&frame, &out_dir.join("frame-m5-store-installed.png"))?;
    println!("STORE-SELFTEST installed-only: 2 packages");
    println!("STORE-SELFTEST-OK");
    Ok(())
}

/// Render one real index file (+ optional installed root) and
/// print its contents — the proof the store reads a real index.
fn render_index_mode(
    index_path: &Path,
    installed_root: Option<&Path>,
    font_path: &Path,
    out_dir: &Path,
) -> Result<(), String> {
    let font = load_font(font_path)?;
    let mut state = StoreState::new(Theme::dark_default());
    state.load_index_file(index_path);
    if let Some(root) = installed_root {
        state.load_installed(root);
    }
    if let Some(e) = &state.index_error {
        return Err(format!("index load failed: {e}"));
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let frame = render(&state, &font);
    validate_frame(&frame, &state, "real-index")?;
    write_png(&frame, &out_dir.join("frame-m5-real-index.png"))?;
    for pkg in state.packages() {
        println!(
            "STORE-INDEX {} {} {} {}",
            pkg.name,
            pkg.version,
            pkg.arch.as_str(),
            dracstore_gui::human_size(pkg.size)
        );
    }
    println!(
        "STORE-INDEX-OK {} {}",
        state.count_line(),
        state.index_label
    );
    Ok(())
}

fn usage() -> &'static str {
    "usage:\n  dracstore-gui --selftest [--fixture-dir PATH] [--font PATH] [--out-dir PATH]\n  dracstore-gui --index PATH [--installed-root PATH] [--font PATH] [--out-dir PATH]\n  dracstore-gui --live [--index PATH] [--installed-root PATH] [--font PATH] [--exit-after N]\n  dracstore-gui --help"
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--live") {
        return run_live_cli(&args);
    }
    let mut selftest_flag = false;
    let mut index_path: Option<PathBuf> = None;
    let mut installed_root: Option<PathBuf> = None;
    let mut fixture_dir = PathBuf::from("build/phase12/store-fixture");
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase12");
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--selftest" => selftest_flag = true,
            "--index" => {
                i += 1;
                index_path = args.get(i).map(PathBuf::from);
            }
            "--installed-root" => {
                i += 1;
                installed_root = args.get(i).map(PathBuf::from);
            }
            "--fixture-dir" => {
                i += 1;
                fixture_dir = args.get(i).map(PathBuf::from).unwrap_or(fixture_dir);
            }
            "--font" => {
                i += 1;
                font_path = args.get(i).map(PathBuf::from).unwrap_or(font_path);
            }
            "--out-dir" => {
                i += 1;
                out_dir = args.get(i).map(PathBuf::from).unwrap_or(out_dir);
            }
            "--help" | "-h" => {
                println!("{usage}", usage = usage());
                return ExitCode::from(0);
            }
            other => {
                eprintln!("unknown argument: {other}\n{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let result = if selftest_flag {
        selftest(&out_dir, &fixture_dir, &font_path)
    } else if let Some(path) = &index_path {
        render_index_mode(path, installed_root.as_deref(), &font_path, &out_dir)
    } else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
    match result {
        Ok(()) => ExitCode::from(0),
        Err(e) => fail(&e),
    }
}

/// `dracstore-gui --live` — the xdg-shell toplevel client (M5 step 2).
fn run_live_cli(args: &[String]) -> ExitCode {
    let mut index_path: Option<PathBuf> = None;
    let mut installed_root: Option<PathBuf> = None;
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--live" => {}
            "--index" => {
                i += 1;
                index_path = args.get(i).map(PathBuf::from);
            }
            "--installed-root" => {
                i += 1;
                installed_root = args.get(i).map(PathBuf::from);
            }
            "--font" => {
                i += 1;
                font_path = args.get(i).map(PathBuf::from).unwrap_or(font_path);
            }
            "--exit-after" => {
                i += 1;
                exit_after = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(120);
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return ExitCode::from(0);
            }
            other => {
                eprintln!("unknown argument: {other}\n{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    match live::run_live(live::LiveArgs {
        index_path,
        installed_root,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::from(0),
        Err(e) => fail(&e),
    }
}
