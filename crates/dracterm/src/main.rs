//! `dracterm --selftest` — spawn the real `dracsh` on a PTY,
//! prove the echo round-trip, render PNGs, pixel-validate,
//! exit 0 on success. No compositor, no writes to the live
//! system: the child gets a scratch HOME under the temp dir,
//! removed afterwards.
//!
//! `dracterm --live` runs the terminal as a real xdg-shell
//! toplevel client under dracwm (Phase 12 M4 step 2).
//!
//! `dracterm --help` prints usage.

mod live;

use dracterm::{
    default_font_path, default_shell_path, line_baseline, load_font, render, spawn_pty, Frame,
    TermState, COLS, FOOTER_Y, ROWS, TEXT_Y0,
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

/// Drain the PTY into `state` until `needle` appears or the
/// deadline passes. Returns true on success.
/// Wait for any of the needles to appear in the terminal state.
/// The prompt char depends on uid: dracsh prints `dracos$ ` for a
/// normal user and `dracos# ` for root — the guest selftest runs as
/// root, so a `$`-only needle timed out there (M6 guest run 1).
fn wait_for_any(
    state: &mut TermState,
    pty: &dracterm::Pty,
    needles: &[&str],
    timeout_ms: u64,
) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        let bytes = pty.drain(100);
        if !bytes.is_empty() {
            state.feed_bytes(&bytes);
        }
        if needles.iter().any(|n| state.contains(n)) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

fn wait_for(state: &mut TermState, pty: &dracterm::Pty, needle: &str, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        let bytes = pty.drain(100);
        if !bytes.is_empty() {
            state.feed_bytes(&bytes);
        }
        if state.contains(needle) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// Wait for the child to exit (reaped) within the deadline.
fn wait_for_exit(pty: &mut dracterm::Pty, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        if pty.try_wait().is_some() {
            return true;
        }
        let _ = pty.drain(50);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// Validate one rendered frame: ember bar, title, meta line,
/// text present, cursor block, footer line.
fn validate_frame(frame: &Frame, state: &TermState, what: &str) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, 24, 40, 400, 68) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, 24, 80, 900, 96) == 0 {
        return Err(format!("{what}: meta line missing"));
    }
    // Some text must be drawn in the text area.
    if frame.count_not_in(bg, 24, TEXT_Y0 - 20, 1256, 668) == 0 {
        return Err(format!("{what}: no text in the text area"));
    }
    // Cursor block: accent pixels on the cursor's visible row.
    let (_, cursor_row) = state.visible_lines(frame.height);
    if let Some(row) = cursor_row {
        let y = line_baseline(row);
        let mut found = false;
        for x in 24..1256 {
            if frame.pixel(x, y - 10) == accent {
                found = true;
                break;
            }
        }
        if !found {
            return Err(format!("{what}: cursor block missing"));
        }
    }
    if frame.count_not_in(bg, 24, FOOTER_Y - 16, 1200, FOOTER_Y + 4) == 0 {
        return Err(format!("{what}: footer line missing"));
    }
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut shell = default_shell_path();
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase12");
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--shell" => shell = args.next().unwrap_or_default(),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!(
                    "usage: dracterm --selftest [--shell PATH] [--font PATH] [--out-dir PATH]"
                );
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

    // Scratch HOME so dracsh writes its history file there,
    // never into the real home.
    let home = std::env::temp_dir().join(format!("dracterm-selftest-home-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    if let Err(e) = fs::create_dir_all(&home) {
        return fail(&format!("cannot create scratch HOME: {e}"));
    }
    let home_str = home.to_string_lossy().into_owned();

    // Frame 1: the live round-trip with the real dracsh.
    let mut state = TermState::new(theme.clone(), &shell);
    let mut pty = match spawn_pty(
        &shell,
        &[],
        COLS as u16,
        ROWS as u16,
        &[("HOME", home_str.as_str()), ("TERM", "xterm")],
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_dir_all(&home);
            return fail(&format!("spawn {shell}: {e}"));
        }
    };
    println!("TERM-SELFTEST: spawned {shell} (pty 80x22)");
    // NOTE: the needle has no trailing space — `all_lines`
    // trims trailing spaces, so "dracos$ " would never match.
    // dracsh prints `dracos$ ` for a normal user and `dracos# `
    // for root; accept either (the guest selftest runs as root).
    if !wait_for_any(&mut state, &pty, &["dracos$", "dracos#"], 10_000) {
        pty.kill();
        let _ = fs::remove_dir_all(&home);
        return fail("no dracos$ / dracos# prompt within 10 s");
    }
    println!("TERM-SELFTEST: prompt seen");
    if let Err(e) = pty.write_all(b"echo HELLO-DRACTERM\r") {
        pty.kill();
        let _ = fs::remove_dir_all(&home);
        return fail(&format!("write echo command: {e}"));
    }
    if !wait_for(&mut state, &pty, "HELLO-DRACTERM", 10_000) {
        pty.kill();
        let _ = fs::remove_dir_all(&home);
        return fail("HELLO-DRACTERM never appeared in the scrollback");
    }
    println!("TERM-SELFTEST: echo round-trip OK (HELLO-DRACTERM in scrollback)");
    if let Err(e) = pty.write_all(b"exit\r") {
        pty.kill();
        let _ = fs::remove_dir_all(&home);
        return fail(&format!("write exit: {e}"));
    }
    if !wait_for_exit(&mut pty, 5_000) {
        pty.kill();
        let _ = fs::remove_dir_all(&home);
        return fail("dracsh did not exit after `exit`");
    }
    println!("TERM-SELFTEST: dracsh exited cleanly");
    // Final drain (any bytes still in flight).
    let tail = pty.drain(200);
    state.feed_bytes(&tail);
    drop(pty);
    let _ = fs::remove_dir_all(&home);

    // The marker must be on a visible row for the pixel check.
    let (lines, _) = state.visible_lines(720);
    let marker_row = lines.iter().position(|l| l.contains("HELLO-DRACTERM"));
    let frame = render(&state, &font);
    if let Err(e) = validate_frame(&frame, &state, "live") {
        return fail(&e);
    }
    if let Some(row) = marker_row {
        let y = line_baseline(row);
        let bg = state.theme.palette.background.to_argb();
        if frame.count_not_in(bg, 24, y - 20, 600, y + 2) == 0 {
            return fail("live: HELLO-DRACTERM row has no text pixels");
        }
        println!("TERM-SELFTEST: marker on visible row {row}");
    } else {
        return fail("live: HELLO-DRACTERM scrolled off the visible window");
    }
    let path = out_dir.join("frame-m4-term.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("TERM-FRAME-OK live -> {}", path.display());
    println!(
        "TERM-SELFTEST: live lines={} scrollback={}",
        state.line_count(),
        state.scrollback.len()
    );

    // Frame 2: a seeded scrollback — a 100-char line (wrap),
    // a tab, a CSI redraw, 30 lines (scroll) — no PTY.
    let mut seeded = TermState::new(theme, &shell);
    seeded.feed_str("dracos$ ");
    seeded.feed_str(&"x".repeat(100));
    seeded.feed_str("\n");
    seeded.feed_str("col1\tcol2\n");
    seeded.feed_str("dracos$ ec");
    seeded.feed_str("\r\x1b[Kdracos$ echo wrapped\n");
    for i in 0..30 {
        seeded.feed_str(&format!("scroll line {i:02}\n"));
    }
    seeded.feed_str("dracos$ ");
    if !seeded.contains("echo wrapped") || !seeded.contains("scroll line 29") {
        return fail("seeded: expected lines missing from the scrollback");
    }
    if seeded.scrollback.len() < 5 {
        return fail(&format!(
            "seeded: expected scrollback, got {}",
            seeded.scrollback.len()
        ));
    }
    let frame = render(&seeded, &font);
    if let Err(e) = validate_frame(&frame, &seeded, "seeded") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m4-term-seeded.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("TERM-FRAME-OK seeded -> {}", path.display());
    println!(
        "TERM-SELFTEST: seeded lines={} scrollback={}",
        seeded.line_count(),
        seeded.scrollback.len()
    );

    println!("TERM-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracterm --selftest [--shell PATH] [--font PATH] [--out-dir PATH]");
        println!("       dracterm --live [--shell PATH] [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live_cli(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    eprintln!("usage: dracterm --selftest [--shell PATH] [--font PATH] [--out-dir PATH]");
    eprintln!("       dracterm --live [--shell PATH] [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

/// `dracterm --live` — the xdg-shell toplevel client (M4 step 2).
fn run_live_cli(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut shell = default_shell_path();
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--shell" => shell = args.next().unwrap_or_default(),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("TERM-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    match live::run_live(live::LiveArgs {
        shell,
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("TERM-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
