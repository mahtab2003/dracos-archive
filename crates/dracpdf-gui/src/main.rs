//! `dracpdf-gui --selftest` — render the PDF viewer offscreen
//! over the in-tree sample PDF, write PNGs, pixel-validate,
//! exit 0 on success. No compositor, no writes to the live
//! system.
//!
//! `dracpdf-gui --live` runs the viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `dracpdf-gui --help` prints usage.

use dracpdf_gui::{
    default_font_path, load_font, parse_pdf, render, sample_pdf_bytes, PdfKey, PdfViewer,
    CONTENT_X, FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracpdf_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracpdf_gui::Frame,
    viewer: &PdfViewer,
    what: &str,
) -> Result<(), String> {
    let p = &viewer.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 20, 600, 44) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 96, 600, 116) == 0 {
        return Err(format!("{what}: column header missing"));
    }
    if !viewer.doc.lines.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.doc.lines.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: text rows missing"));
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
                println!("usage: dracpdf-gui --selftest [--font PATH] [--out-dir PATH]");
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

    // The sample PDF: 2 pages, 8 extracted lines, 1 compressed
    // stream whose text must never appear.
    let doc = match parse_pdf(&sample_pdf_bytes()) {
        Ok(d) => d,
        Err(e) => return fail(&format!("sample PDF parse: {e}")),
    };
    if doc.pages != 2 {
        return fail(&format!("expected 2 pages, got {}", doc.pages));
    }
    if doc.lines.len() != 8 {
        return fail(&format!("expected 8 text lines, got {}", doc.lines.len()));
    }
    if doc.compressed_streams != 1 {
        return fail(&format!(
            "expected 1 compressed stream, got {}",
            doc.compressed_streams
        ));
    }
    if !doc.lines.contains(&"Hello dracOS".to_string()) {
        return fail("extracted lines missing \"Hello dracOS\"");
    }
    if !doc.lines.contains(&"Page two (with parens)".to_string()) {
        return fail("extracted lines missing the paren-escaped line");
    }
    if doc.lines.iter().any(|l| l.contains("Hidden compressed")) {
        return fail("FlateDecode stream text was extracted");
    }
    let mut viewer = PdfViewer::new(doc, theme);
    println!(
        "PDF-SELFTEST: load {} info={}",
        viewer.line_count(),
        viewer.info_line()
    );

    // Frame 1: the extracted-line list.
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m6g-pdf-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("PDF-FRAME-OK list -> {}", path.display());

    // Frame 2: selection moved down several lines (5 × Down —
    // the paren-escaped line on page two).
    for _ in 0..5 {
        viewer.apply_key(PdfKey::Down);
    }
    if viewer.selected_line() != Some("Page two (with parens)") {
        return fail(&format!(
            "expected selection on the paren line, got {:?}",
            viewer.selected_line()
        ));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "scrolled") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + 5 * ROW_H; // row 5
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 5");
    }
    let path = out_dir.join("frame-m6g-pdf-scrolled.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("PDF-FRAME-OK scrolled -> {}", path.display());

    println!("PDF-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracpdf-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracpdf-gui --live --file PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracpdf-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracpdf-gui --live --file PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a PDF-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut file_path: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--file" => file_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("PDF-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file_path) = file_path else {
        eprintln!("PDF-ERROR: --live needs --file PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        file_path,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("PDF-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
