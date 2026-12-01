//! `draclock --selftest` — render the lock screen locked + error
//! frames offscreen, write PNGs, pixel-validate, exit 0 on success.
//! No compositor, no auth against the live system: the demo user is
//! a fixture, so the selftest proves layout + text + error state.
//!
//! `draclock --live` — the lock screen as a real layer-shell client
//! (see `live.rs`): connects to the compositor, renders the lock
//! screen fullscreen on the Overlay layer, takes keyboard input,
//! unlocks via dracpam, and exits on a successful unlock.

mod live;

use draclock::{
    default_font_path, load_font, render, Frame, LockReason, LockState, LockedUser, BAR_H, BG,
    EMBER, FIELD_BG, TEXT,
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

/// `draclock --live [--root PATH] [--font PATH] [--fixture]
/// [--user NAME] [--reason manual|idle:N|suspend] [--exit-after SECS]`:
/// the layer-shell client (live.rs). `--fixture` builds the lib-test
/// fixture root (alice / "correct horse battery staple") so the
/// compositor test can type a known-good password; `--root` + `--user`
/// select a real root and locked user instead. `--exit-after 0` means
/// no timeout (run until unlock — what dracinit's lock trigger
/// passes); any other value is a deadline in seconds.
fn run_live_mode(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut live_args = live::LiveArgs {
        root: PathBuf::from("/"),
        font_path: default_font_path(),
        fixture: false,
        user: "alice".to_string(),
        reason: LockReason::Idle(10),
        exit_after: 140,
    };
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--root" => live_args.root = PathBuf::from(args.next().unwrap_or_default()),
            "--font" => live_args.font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--fixture" => live_args.fixture = true,
            "--user" => live_args.user = args.next().unwrap_or_default(),
            "--reason" => {
                let text = args.next().unwrap_or_default();
                match live::parse_reason(&text) {
                    Ok(r) => live_args.reason = r,
                    Err(e) => return fail(&e),
                }
            }
            "--exit-after" => {
                live_args.exit_after = args.next().unwrap_or_default().parse().unwrap_or(140);
            }
            "--help" | "-h" => {
                println!("usage: draclock --live [--root PATH] [--font PATH] [--fixture] [--user NAME] [--reason manual|idle:N|suspend] [--exit-after SECS]");
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    match live::run_live(live_args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("LOCK-FAIL: {e}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    // std::env::Args is not Clone: collect once, then dispatch.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--live") {
        return run_live_mode(argv.into_iter());
    }
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase11");
    let mut args = argv.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: draclock --selftest [--font PATH] [--out-dir DIR]");
                return ExitCode::SUCCESS;
            }
            "--selftest" => {}
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return fail(&format!("cannot create {}: {e}", out_dir.display()));
    }
    let font = match load_font(&font_path) {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let user = LockedUser {
        name: "alice".into(),
        display: "Alice Liddell".into(),
    };
    let mut locked = LockState::new(user.clone(), LockReason::Idle(10));
    for c in "secret12".chars() {
        locked.push_char(c);
    }
    let mut error = LockState::new(user, LockReason::Idle(10));
    // The error frame is a REAL failed attempt: build the same
    // fixture root the lib tests use and run attempt_auth against
    // it, so the frame's error line + attempt count come from the
    // actual auth path, not from hand-set state. Type a wrong
    // password first so the attempt is a genuine rejection.
    error.push_char('x');
    let root = std::env::temp_dir().join(format!("draclock-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(root.join("etc"));
    let today = dracaccount::today_days();
    let hash = dracaccount::hash_password("correct horse battery staple").unwrap();
    let _ = std::fs::write(
        root.join("etc/passwd"),
        "alice:x:1000:1000:Alice Liddell:/home/alice:/bin/dracsh\n",
    );
    let _ = std::fs::write(
        root.join("etc/shadow"),
        format!("alice:{hash}:{today}:0:99999:7:::\n"),
    );
    let _ = std::fs::write(root.join("etc/group"), "alice:x:1000:\n");
    let _ = std::fs::write(root.join("etc/dracpam.conf"), dracpam::DEFAULT_CONFIG);
    match draclock::LockAuth::open(&root) {
        Ok(auth) => {
            if error.attempt_auth(&auth) {
                return fail("error frame: fixture auth must reject 'x'");
            }
        }
        Err(e) => return fail(&format!("error frame: fixture auth open failed: {e}")),
    }
    let _ = std::fs::remove_dir_all(&root);

    let f_locked = render(&locked, &font);
    let f_err = render(&error, &font);

    let locked_path = out_dir.join("frame-m5-lock-locked.png");
    let err_path = out_dir.join("frame-m5-lock-error.png");
    if let Err(e) = write_png(&f_locked, &locked_path) {
        return fail(&e);
    }
    if let Err(e) = write_png(&f_err, &err_path) {
        return fail(&e);
    }

    // Pixel validation (same checks as the lib unit tests, on the
    // shipped PNGs' source frames).
    if f_locked.pixel(640, BAR_H / 2) != EMBER {
        return fail("locked frame: ember bar missing");
    }
    if f_locked.pixel(640, 700) != BG {
        return fail("locked frame: background wrong below the card");
    }
    if f_locked.count_in(TEXT, 0, 150, f_locked.width, 205) <= 50 {
        return fail("locked frame: title text missing");
    }
    if f_locked.count_in(EMBER, 0, 455, f_locked.width, 500) != 0 {
        return fail("locked frame: error line must not be shown");
    }
    if f_err.count_in(EMBER, 0, 455, f_err.width, 500) <= 50 {
        return fail("error frame: ember error line missing");
    }
    // Field interior only (card ±160): a full-width count would
    // also catch the card and background outside the field.
    let field_x0 = f_locked.width / 2 - 160;
    let field_x1 = f_locked.width / 2 + 160;
    let dots = f_locked.count_not_in(FIELD_BG, field_x0, 400, field_x1, 444);
    if dots <= 20 {
        return fail(&format!(
            "locked frame: password mask dots missing ({dots})"
        ));
    }
    let card_x0 = f_err.width / 2 - 200;
    let card_x1 = f_err.width / 2 + 200;
    if f_err.count_not_in(draclock::CARD, card_x0, 500, card_x1, 530) <= 20 {
        return fail("error frame: failed-attempt count missing");
    }

    println!("LOCK-LOCKED={}", locked_path.display());
    println!("LOCK-ERROR={}", err_path.display());
    println!("SELFTEST-OK");
    ExitCode::SUCCESS
}
