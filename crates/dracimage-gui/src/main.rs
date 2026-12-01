//! `dracimage-gui --selftest` — render the image viewer offscreen
//! over generated fixtures, write PNGs, pixel-validate, exit 0
//! on success. No compositor, no writes to the live system.
//!
//! `dracimage-gui --live` runs the viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M3 step 2).
//!
//! `dracimage-gui --help` prints usage.

use dracimage_gui::{
    default_font_path, load_font, render, ImageKey, ImageViewer, Zoom, CONTENT_X, IMAGE_X0,
    IMAGE_X1, IMAGE_Y0, IMAGE_Y1,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod live;

fn write_png(frame: &dracimage_gui::Frame, path: &Path) -> Result<(), String> {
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

/// A PNG with four solid quadrants: red | green / blue | white.
fn png_fixture(w: u32, h: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let px = if x < w / 2 && y < h / 2 {
                [255, 0, 0, 255]
            } else if x >= w / 2 && y < h / 2 {
                [0, 255, 0, 255]
            } else if x < w / 2 {
                [0, 0, 255, 255]
            } else {
                [255, 255, 255, 255]
            };
            img.put_pixel(x, y, image::Rgba(px));
        }
    }
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .expect("PNG encode must succeed");
    buf
}

/// A JPEG gradient (black → white left to right).
fn jpeg_fixture(w: u32, h: u32) -> Vec<u8> {
    let mut img = image::RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let v = (x * 255 / w.max(1)) as u8;
            img.put_pixel(x, y, image::Rgb([v, v, v]));
        }
    }
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut buf);
    enc.encode(&img.into_raw(), w, h, image::ExtendedColorType::Rgb8)
        .expect("JPEG encode must succeed");
    buf
}

/// Validate one rendered frame: ember bar, title, image pixels
/// inside the view area, footer.
fn validate_frame(
    frame: &dracimage_gui::Frame,
    viewer: &ImageViewer,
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
    if viewer.image.is_some()
        && frame.count_not_in(
            bg,
            IMAGE_X0 as u32,
            IMAGE_Y0 as u32,
            IMAGE_X1 as u32,
            IMAGE_Y1 as u32,
        ) == 0
    {
        return Err(format!("{what}: no image pixels in the view area"));
    }
    if frame.count_not_in(bg, CONTENT_X, 684, 900, 704) == 0 {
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
                println!("usage: dracimage-gui --selftest [--font PATH] [--out-dir PATH]");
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
    // Fixtures live in a deterministic temp dir (same pattern as
    // the fm test): the viewer reads real files off disk.
    let fixture_dir = std::env::temp_dir().join("dracimage-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let png_path = fixture_dir.join("quadrants.png");
    let jpg_path = fixture_dir.join("gradient.jpg");
    if let Err(e) = fs::write(&png_path, png_fixture(320, 240)) {
        return fail(&format!("cannot write fixture: {e}"));
    }
    if let Err(e) = fs::write(&jpg_path, jpeg_fixture(160, 120)) {
        return fail(&format!("cannot write fixture: {e}"));
    }
    let theme = Theme::dark_default();

    // Frame 1: PNG at fit (320x240 in a 1232x584 area).
    let mut viewer = ImageViewer::open(&png_path, theme.clone());
    println!(
        "IMAGE-SELFTEST: fit {} info={}",
        png_path.display(),
        viewer.info_line()
    );
    if viewer.image.is_none() {
        return fail(&format!(
            "PNG fixture did not decode: {:?}",
            viewer.load_error
        ));
    }
    if viewer.zoom != Zoom::Fit {
        return fail("fit zoom expected after open");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "fit") {
        return fail(&e);
    }
    // The four quadrants are solid: exact colour counts prove
    // the image really rendered (not just the field colour).
    let red = 0xFFFF0000;
    let green = 0xFF00FF00;
    let blue = 0xFF0000FF;
    let white = 0xFFFFFFFF;
    for (colour, name) in [
        (red, "red"),
        (green, "green"),
        (blue, "blue"),
        (white, "white"),
    ] {
        let n = frame.count_in(
            colour,
            IMAGE_X0 as u32,
            IMAGE_Y0 as u32,
            IMAGE_X1 as u32,
            IMAGE_Y1 as u32,
        );
        if n < 1000 {
            return fail(&format!("fit: {name} quadrant only {n} px"));
        }
    }
    let path = out_dir.join("frame-m3a-image-fit.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("IMAGE-FRAME-OK fit -> {}", path.display());

    // Frame 2: 200% zoom (centre-crop proof — the centre pixel
    // must be one of the four quadrant colours).
    viewer.apply_key(ImageKey::ZoomIn); // 100%
    viewer.apply_key(ImageKey::ZoomIn); // 200%
    if viewer.zoom != Zoom::Percent(200) {
        return fail(&format!("expected 200% zoom, got {:?}", viewer.zoom));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "zoom200") {
        return fail(&e);
    }
    let centre = frame.pixel(frame.width / 2, (IMAGE_Y0 + IMAGE_Y1) as u32 / 2);
    if ![red, green, blue, white].contains(&centre) {
        return fail(&format!(
            "zoom200: centre pixel {centre:#010x} is not a quadrant colour"
        ));
    }
    let path = out_dir.join("frame-m3a-image-zoom200.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("IMAGE-FRAME-OK zoom200 -> {}", path.display());

    // Frame 3: JPEG opened (next sibling: gradient.jpg).
    viewer.apply_key(ImageKey::Next);
    println!(
        "IMAGE-SELFTEST: jpeg {} info={}",
        viewer.path.display(),
        viewer.info_line()
    );
    if viewer.image.is_none() {
        return fail(&format!(
            "JPEG fixture did not decode: {:?}",
            viewer.load_error
        ));
    }
    if !viewer.path.ends_with("gradient.jpg") {
        return fail(&format!(
            "next did not reach gradient.jpg: {}",
            viewer.path.display()
        ));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "jpeg") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m3a-image-jpeg.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("IMAGE-FRAME-OK jpeg -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("IMAGE-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracimage-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracimage-gui --live --file PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracimage-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracimage-gui --live --file PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M3 step 2). Exit 1 with an IMAGE-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut file_path: Option<PathBuf> = None;
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--file" => file_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("IMAGE-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file_path) = file_path else {
        eprintln!("IMAGE-ERROR: --live needs --file PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        file_path,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("IMAGE-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
