//! `draccontacts-gui --selftest` — render the contacts viewer
//! offscreen over a fixture store file, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `draccontacts-gui --live` runs the viewer as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M6 step 2).
//!
//! `draccontacts-gui --help` prints usage.

use draccontacts_gui::{
    default_font_path, load_font, render, ContactKey, ContactViewer, CONTENT_X, FOOTER_Y, LIST_Y0,
    ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &draccontacts_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture store: 3 contacts (one with an empty org, one with a
/// long name) + 1 malformed line (skipped, counted).
fn fixture(root: &Path) -> PathBuf {
    let path = root.join("contacts.tsv");
    fs::write(
        &path,
        "Ada Lovelace\t+44 20 7946 0001\tada@example.com\tAnalytical Engines\n\
         Grace Hopper\t+1 202 555 0147\tgrace@example.com\t\n\
         Alexandrina Victoria Windsor-Mountbatten the Third of Her Name\t+44 20 7946 0002\talex@example.com\tRoyal Society\n\
         not-a-contact-line\n",
    )
    .unwrap();
    path
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &draccontacts_gui::Frame,
    viewer: &ContactViewer,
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
    if !viewer.contacts.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.contacts.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: contact rows missing"));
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
                println!("usage: draccontacts-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("draccontacts-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let store = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: the contact list — 3 rows, 1 malformed line skipped.
    let mut viewer = ContactViewer::new(theme.clone());
    viewer.load(&store);
    if let Some(e) = &viewer.load_error {
        return fail(&format!("fixture contacts did not load: {e}"));
    }
    if viewer.contact_count() != 3 {
        return fail(&format!(
            "expected 3 contacts, got {}",
            viewer.contact_count()
        ));
    }
    if viewer.skipped != 1 {
        return fail(&format!("expected 1 skipped line, got {}", viewer.skipped));
    }
    println!(
        "CONTACTS-SELFTEST: load {} info={} skipped={}",
        viewer.contacts.len(),
        viewer.info_line(),
        viewer.skipped
    );
    let visible = viewer.visible_text().join("\n");
    if !visible.contains("Ada Lovelace") || !visible.contains("grace@example.com") {
        return fail("fixture contacts missing from visible text");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m6b-contacts-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CONTACTS-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on row 1 (Grace Hopper) + the Delete key
    // (the honest stub — status names the contact, nothing
    // written: the file still holds 3 contacts afterwards).
    viewer.apply_key(ContactKey::Down);
    if viewer.selected_contact().map(|c| c.name.as_str()) != Some("Grace Hopper") {
        return fail(&format!(
            "expected selection on Grace Hopper, got {:?}",
            viewer.selected_contact().map(|c| &c.name)
        ));
    }
    let before = match fs::read(&store) {
        Ok(b) => b,
        Err(e) => return fail(&format!("cannot re-read fixture: {e}")),
    };
    viewer.apply_key(ContactKey::Delete);
    if !viewer.status.contains("Delete Grace Hopper") {
        return fail(&format!("delete stub status wrong: {}", viewer.status));
    }
    if !viewer.status.contains("confirmation step") {
        return fail(&format!(
            "delete stub must name the confirmation step: {}",
            viewer.status
        ));
    }
    match fs::read(&store) {
        Ok(after) if after == before => {}
        Ok(_) => return fail("delete stub wrote to the store file"),
        Err(e) => return fail(&format!("cannot re-read fixture: {e}")),
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "delete-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m6b-contacts-delete.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("CONTACTS-FRAME-OK delete-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("CONTACTS-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: draccontacts-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       draccontacts-gui --live --contacts PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: draccontacts-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       draccontacts-gui --live --contacts PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M6 step 2). Exit 1 with a CONTACTS-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut contacts_path: Option<PathBuf> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--contacts" => contacts_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            other => {
                eprintln!("CONTACTS-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(contacts_path) = contacts_path else {
        eprintln!("CONTACTS-ERROR: --live needs --contacts PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        contacts_path,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CONTACTS-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
