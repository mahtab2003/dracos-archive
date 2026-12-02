//! `dracfont-gui --selftest` — render the character map +
//! font viewer offscreen over the system DejaVu fonts, write
//! PNGs, pixel-validate, exit 0 on success. No compositor, no
//! writes to the live system.
//!
//! `dracfont-gui --live` runs the font viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `dracfont-gui --help` prints usage.

use dracfont_gui::{
    default_font_path, load_font, render, FontKey, FontViewer, BLOCKS, CELL_H, CELL_W, CONTENT_X,
    FOOTER_Y, GRID_ROWS, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracfont_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Validate one rendered frame: ember bar, title, header,
/// grid/list content, status line, footer.
fn validate_frame(
    frame: &dracfont_gui::Frame,
    viewer: &FontViewer,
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
    if frame.count_not_in(bg, CONTENT_X, 96, 1256, 116) == 0 {
        return Err(format!("{what}: header missing"));
    }
    match viewer.view {
        dracfont_gui::FontView::Charmap => {
            let grid_y1 = LIST_Y0 + GRID_ROWS as u32 * CELL_H;
            if frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, grid_y1) == 0 {
                return Err(format!("{what}: glyph grid missing"));
            }
        }
        dracfont_gui::FontView::FontList => {
            if !viewer.fonts.is_empty()
                && frame.count_not_in(
                    bg,
                    CONTENT_X,
                    LIST_Y0,
                    1256,
                    LIST_Y0 + viewer.fonts.len().min(22) as u32 * ROW_H,
                ) == 0
            {
                return Err(format!("{what}: font rows missing"));
            }
        }
    }
    if frame.count_not_in(
        bg,
        CONTENT_X,
        (FOOTER_Y - 16) as u32,
        1256,
        FOOTER_Y as u32 + 4,
    ) == 0
    {
        return Err(format!("{what}: status/footer lines missing"));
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
                println!("usage: dracfont-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let Some(font_dir) = font_path.parent().map(|p| p.to_path_buf()) else {
        return fail("font path has no parent directory");
    };
    let theme = Theme::dark_default();

    // The font dir is the DejaVu dir: >= 2 fonts, incl. DejaVuSans.
    let mut viewer = FontViewer::new(theme.clone());
    viewer.load_fonts(&font_dir);
    if viewer.font_count() < 2 {
        return fail(&format!(
            "expected >= 2 fonts in {}, got {}",
            font_dir.display(),
            viewer.font_count()
        ));
    }
    let Some(idx) = viewer.fonts.iter().position(|f| f.family == "DejaVuSans") else {
        return fail("DejaVuSans not found in the font dir");
    };
    viewer.select_font(idx);
    if viewer.font.is_none() {
        return fail(&format!(
            "DejaVuSans failed to load: {:?}",
            viewer.font_error
        ));
    }
    println!(
        "FONT-SELFTEST: {} fonts in {}",
        viewer.font_count(),
        font_dir.display()
    );

    // Frame 1: charmap, Basic Latin, selection on 'A'.
    if viewer.block != 0 || BLOCKS[0].0 != "Basic Latin" {
        return fail("expected Basic Latin as block 0");
    }
    // Move the selection to cell 0x41 ('A') through the key
    // path: Down x4 (rows 0-3) then Right x1.
    for _ in 0..4 {
        viewer.apply_key(FontKey::Down);
    }
    viewer.apply_key(FontKey::Right);
    if viewer.selected_codepoint() != 0x0041 || viewer.selected_char() != Some('A') {
        return fail(&format!(
            "expected selection on U+0041 A, got {}",
            viewer.status_line()
        ));
    }
    if viewer.status_line() != "U+0041 A" {
        return fail(&format!("status line wrong: {}", viewer.status_line()));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "charmap") {
        return fail(&e);
    }
    // Selected cell (row 4, col 1) is field-filled with an
    // accent tick; the 'A' glyph is drawn in accent.
    let p = &viewer.theme.palette;
    let field = p.field.to_argb();
    let accent = p.accent.to_argb();
    let sel_y0 = LIST_Y0 + 4 * CELL_H;
    let sel_x0 = CONTENT_X + CELL_W;
    if frame.count_in(field, sel_x0, sel_y0, sel_x0 + CELL_W, sel_y0 + CELL_H) < 1000 {
        return fail("selected cell highlight missing");
    }
    if frame.pixel(CONTENT_X + 2, sel_y0 + CELL_H / 2) != accent {
        return fail("selected cell accent tick missing");
    }
    // A no-ink glyph stays empty: U+007F (DEL) is cell (row 7, col 15).
    let bg = p.background.to_argb();
    let del_x0 = CONTENT_X + 15 * CELL_W;
    let del_y0 = LIST_Y0 + 7 * CELL_H;
    if frame.count_not_in(bg, del_x0, del_y0, del_x0 + CELL_W, del_y0 + CELL_H) != 0 {
        return fail("no-ink cell U+007F must stay empty");
    }
    // An unmapped glyph stays empty too: U+2700 is Dingbats cell
    // (row 0, col 0) — fontdue would rasterize the .notdef box
    // for it, so this is the real never-invent-a-glyph check.
    // (U+0378, the unit-test codepoint, is not in any of the 12
    // blocks, so it cannot be a grid cell.)
    viewer.apply_key(FontKey::End); // Dingbats block
    viewer.cell = 0x41;
    let scratch = render(&viewer, &font);
    if scratch.count_not_in(bg, CONTENT_X, LIST_Y0, CONTENT_X + CELL_W, LIST_Y0 + CELL_H) != 0 {
        return fail("missing-glyph cell U+2700 must stay empty");
    }
    // Back to Basic Latin + 'A' for the frame itself.
    viewer.apply_key(FontKey::Home);
    viewer.cell = 0x41;
    let path = out_dir.join("frame-m6d-font-charmap.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("FONT-FRAME-OK charmap -> {}", path.display());

    // Frame 2: the font list view.
    viewer.apply_key(FontKey::ToggleView);
    if viewer.view != dracfont_gui::FontView::FontList {
        return fail("Tab did not switch to the font list");
    }
    let visible = viewer.visible_text().join("\n");
    if !visible.contains("DejaVuSans") {
        return fail("DejaVuSans missing from the font list text");
    }
    if !visible.contains("family shown is the file stem") {
        return fail("file-stem label missing from the footer");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "font-list") {
        return fail(&e);
    }
    let row_y0 = LIST_Y0 + viewer.selected_font as u32 * ROW_H; // selected row
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected font row highlight missing");
    }
    let path = out_dir.join("frame-m6d-font-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("FONT-FRAME-OK font-list -> {}", path.display());

    println!("FONT-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracfont-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracfont-gui --live --dir PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracfont-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracfont-gui --live --dir PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a FONT-ERROR line on failure.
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
                eprintln!("FONT-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("FONT-ERROR: --live needs --dir PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        dir,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("FONT-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
