//! `drackey-gui --selftest` — render the keychain offscreen over
//! a fixture vault (locked + unlocked), write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system. The fixture values are test secrets only
//! and are never rendered — only the names + the mask.
//!
//! `drackey-gui --live` runs the keychain as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M5 step 2).
//!
//! `drackey-gui --help` prints usage.

use drackey::{
    derive_key, encrypt_vault_with, serialize_entries, Entry, NONCE_LEN, PBKDF2_ITERATIONS,
    SALT_LEN,
};
use drackey_gui::{
    default_font_path, load_font, render, KeychainKey, KeychainViewer, CONTENT_X, FOOTER_Y,
    LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &drackey_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Deterministic fixture vault: 3 entries, fixed salt/nonce.
fn fixture_vault(path: &Path) -> [u8; 32] {
    let salt = [7u8; SALT_LEN];
    let nonce = [3u8; NONCE_LEN];
    let key = derive_key(b"dracos-keychain-test", &salt, PBKDF2_ITERATIONS);
    let entries = vec![
        Entry {
            name: "wifi-home".to_string(),
            value: "test-secret-wifi".to_string(),
        },
        Entry {
            name: "email".to_string(),
            value: "test-secret-mail".to_string(),
        },
        Entry {
            name: "bank".to_string(),
            value: "test-secret-bank".to_string(),
        },
    ];
    let plain = serialize_entries(&entries).expect("fixture entries");
    let bytes = encrypt_vault_with(&key, &plain, &salt, &nonce);
    fs::write(path, bytes).expect("fixture vault");
    key
}

/// Validate one rendered frame: ember bar, title, footer.
fn validate_frame(
    frame: &drackey_gui::Frame,
    viewer: &KeychainViewer,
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
                println!("usage: drackey-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("drackey-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let vault_path = fixture_dir.join("vault");
    let key = fixture_vault(&vault_path);
    let theme = Theme::dark_default();

    // Frame 1: the locked vault.
    let mut viewer = KeychainViewer::locked_viewer(theme.clone(), &vault_path);
    if !viewer.locked || viewer.entry_count() != 0 {
        return fail("locked viewer must start locked with 0 entries");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "locked") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m5c-keychain-locked.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("KEYCHAIN-FRAME-OK locked -> {}", path.display());

    // Frame 2: unlocked — 3 entries, names + mask only.
    viewer.unlock(&vault_path, &key);
    if viewer.locked || viewer.entry_count() != 3 {
        return fail(&format!(
            "expected unlocked with 3 entries, locked={} count={}",
            viewer.locked,
            viewer.entry_count()
        ));
    }
    println!(
        "KEYCHAIN-SELFTEST: unlock {} info={}",
        viewer.entry_count(),
        viewer.info_line()
    );
    // The no-value rule, checked on the rendered strings.
    let visible = viewer.visible_text().join("\n");
    for secret in ["test-secret-wifi", "test-secret-mail", "test-secret-bank"] {
        if visible.contains(secret) {
            return fail(&format!("secret {secret} leaked into visible text"));
        }
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "unlocked") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    if frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 0");
    }
    let path = out_dir.join("frame-m5c-keychain-unlocked.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("KEYCHAIN-FRAME-OK unlocked -> {}", path.display());

    // Frame 3: the Delete key (the honest stub — status names
    // the entry, nothing written).
    viewer.apply_key(KeychainKey::Delete);
    if !viewer.status.contains("Delete bank: not yet implemented") {
        return fail(&format!("delete stub status wrong: {}", viewer.status));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "delete-stub") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m5c-keychain-delete.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("KEYCHAIN-FRAME-OK delete-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("KEYCHAIN-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: drackey-gui --selftest [--font PATH] [--out-dir PATH]");
        println!(
            "       drackey-gui --live --vault PATH --password WORD [--font PATH] [--exit-after N]"
        );
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: drackey-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!(
        "       drackey-gui --live --vault PATH --password WORD [--font PATH] [--exit-after N]"
    );
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M5 step 2). Exit 1 with a KEYCHAIN-ERROR line on failure. The
/// password unlocks a fixture vault only — it is a test secret, and
/// the client never renders a vault value.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut vault_path: Option<PathBuf> = None;
    let mut password: Option<String> = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--vault" => vault_path = Some(PathBuf::from(args.next().unwrap_or_default())),
            "--password" => password = Some(args.next().unwrap_or_default()),
            other => {
                eprintln!("KEYCHAIN-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(vault_path), Some(password)) = (vault_path, password) else {
        eprintln!("KEYCHAIN-ERROR: --live needs --vault PATH --password WORD");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        vault_path,
        password,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("KEYCHAIN-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
