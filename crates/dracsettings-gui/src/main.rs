//! `dracsettings-gui --selftest` — render every settings page
//! offscreen, write PNGs, pixel-validate, exit 0 on success.
//! No compositor, no writes to the live system: themes come from
//! `--themes-dir` (default `/usr/share/dracos/themes`), users from
//! `--root` (default `/`).
//!
//! `dracsettings-gui --help` prints usage. A live layer-shell client
//! is later work, not this milestone.

use dracsettings_gui::{
    default_font_path, default_themes_dir, load_font, render, Frame, Page, SettingsState,
};
use image::{ImageBuffer, Rgba};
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

/// Validate one rendered page frame: ember bar, sidebar surface,
/// selected-row highlight, title text, and the page's first content
/// band (or stub heading for stub pages).
fn validate_page(frame: &Frame, state: &SettingsState, page: Page) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let surface = p.surface.to_argb();
    let selected = p.selected.to_argb();
    let accent = p.accent.to_argb();
    let (w, h) = (frame.width, frame.height);
    if frame.pixel(w / 2, 4) != accent {
        return Err(format!(
            "{}: ember bar wrong at ({},4)",
            page.label(),
            w / 2
        ));
    }
    if frame.pixel(140, h - 40) != surface {
        return Err(format!("{}: sidebar surface wrong", page.label()));
    }
    let idx = Page::ALL.iter().position(|p| *p == page).unwrap();
    let y = SettingsState::sidebar_row_y(idx);
    // x=250 is inside the row fill but past the end of the label
    // text, so no glyph pixel can land on the sampled point.
    if frame.pixel(250, y + 20) != selected {
        return Err(format!("{}: selected row not highlighted", page.label()));
    }
    if frame.pixel(14, y + 20) != accent {
        return Err(format!("{}: selected row tick missing", page.label()));
    }
    if frame.count_not_in(bg, dracsettings_gui::CONTENT_X, 40, 700, 76) == 0 {
        return Err(format!("{}: title text missing", page.label()));
    }
    if page.is_stub() {
        if frame.count_not_in(bg, dracsettings_gui::CONTENT_X, 130, 900, 165) == 0 {
            return Err(format!("{}: stub heading missing", page.label()));
        }
        if frame.count_not_in(bg, dracsettings_gui::CONTENT_X, 170, 1100, 205) == 0 {
            return Err(format!("{}: stub reason missing", page.label()));
        }
    } else if frame.count_not_in(bg, dracsettings_gui::CONTENT_X, 140, 1100, 166) == 0 {
        return Err(format!("{}: first content row missing", page.label()));
    }
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut themes_dir = default_themes_dir();
    let mut root = PathBuf::from("/");
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase11");
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--themes-dir" => themes_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--root" => root = PathBuf::from(args.next().unwrap_or_default()),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: dracsettings-gui --selftest [--themes-dir PATH] [--root PATH] [--font PATH] [--out-dir PATH]");
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    let font = match load_font(&font_path) {
        Ok(f) => f,
        Err(e) => return fail(&format!("font: {e}")),
    };
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return fail(&format!("cannot create {}: {e}", out_dir.display()));
    }
    let mut state = SettingsState::gather(&themes_dir, &root);
    println!(
        "SETTINGS-SELFTEST: themes={} skipped={} network={} users={}",
        state.themes.themes.len(),
        state.themes.skipped.len(),
        match &state.network {
            Ok(n) => format!("ok ({} links)", n.links.len()),
            Err(e) => format!("ERR {e}"),
        },
        match &state.users {
            Ok(u) => format!("ok ({} users)", u.len()),
            Err(e) => format!("ERR {e}"),
        },
    );
    for page in Page::ALL {
        state.selected = page;
        let frame = render(&state, &font);
        if let Err(e) = validate_page(&frame, &state, page) {
            return fail(&e);
        }
        let name = page.label().to_ascii_lowercase();
        let path = out_dir.join(format!("frame-m6-settings-{name}.png"));
        if let Err(e) = write_png(&frame, &path) {
            return fail(&e);
        }
        println!("SETTINGS-PAGE-OK {} -> {}", page.label(), path.display());
    }
    println!("SETTINGS-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracsettings-gui --selftest [--themes-dir PATH] [--root PATH] [--font PATH] [--out-dir PATH]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    eprintln!("usage: dracsettings-gui --selftest [--themes-dir PATH] [--root PATH] [--font PATH] [--out-dir PATH]");
    ExitCode::from(2)
}
