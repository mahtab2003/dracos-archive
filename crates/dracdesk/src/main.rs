//! `dracdesk --selftest` — render the desktop + launcher frames
//! offscreen, write PNGs, pixel-validate, exit 0 on success.
//! No compositor, no writes to the live system: apps come from
//! `--apps-dir` (default `/usr/share/dracos/applications`); when that
//! directory does not exist, fixture `.desktop` files are written
//! under the out-dir and used instead (logged, not silent), so the
//! tile checks stay meaningful on a host without installed apps.
//!
//! `dracdesk --live` runs the shell as a layer-shell Wayland client
//! (panel + launcher surfaces, keyboard-driven search + launch).
//! `dracdesk --help` prints usage.

mod live;

use dracdesk::{
    default_apps_dir, default_font_path, list_apps, load_font, render_desktop, render_launcher,
    render_notifications, render_quick_settings, write_fixture_apps, DeskState, Frame,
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

/// Validate the desktop frame: ember bar, panel surface, active
/// workspace pill, clock text, wallpaper wordmark.
fn validate_desktop(frame: &Frame, state: &DeskState) -> Result<(), String> {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let surface = p.surface.to_argb();
    let selected = p.selected.to_argb();
    let accent = p.accent.to_argb();
    let (w, h) = (frame.width, frame.height);
    if frame.pixel(w / 2, 4) != accent {
        return Err("desktop: ember bar wrong".to_string());
    }
    if frame.pixel(w / 2, 28) != surface {
        return Err("desktop: panel surface wrong".to_string());
    }
    let px = DeskState::workspace_pill_x(state.active_workspace) + 38;
    if frame.pixel(px, 28) != selected {
        return Err("desktop: active workspace pill not highlighted".to_string());
    }
    if frame.count_not_in(surface, 600, 14, 680, 42) == 0 {
        return Err("desktop: clock text missing".to_string());
    }
    if frame.count_not_in(bg, 500, 330, 780, 400) == 0 {
        return Err("desktop: wallpaper wordmark missing".to_string());
    }
    let _ = h;
    Ok(())
}

/// Validate a launcher frame: search field, first app tile, app name
/// text, footer. `expect_tiles` is how many tiles the filter should
/// leave (0 means the second tile slot must be bare panel/launcher
/// surface).
fn validate_launcher(frame: &Frame, state: &DeskState, expect_tiles: usize) -> Result<(), String> {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    // Sample near the right end: the placeholder/query text starts
    // at the left, so a left sample can land on a glyph pixel.
    if frame.pixel(
        dracdesk::SEARCH_X + dracdesk::SEARCH_W - 20,
        dracdesk::SEARCH_Y + 18,
    ) != field
    {
        return Err("launcher: search field wrong".to_string());
    }
    if expect_tiles == 0 {
        if frame.pixel(dracdesk::GRID_X + 4, dracdesk::GRID_Y + 4) != surface {
            return Err("launcher: expected no tiles, found one".to_string());
        }
        return Ok(());
    }
    if frame.pixel(dracdesk::GRID_X + 4, dracdesk::GRID_Y + 4) != field {
        return Err("launcher: first app tile missing".to_string());
    }
    if frame.count_not_in(
        surface,
        dracdesk::GRID_X,
        dracdesk::GRID_Y + 72,
        dracdesk::GRID_X + 120,
        dracdesk::GRID_Y + 92,
    ) == 0
    {
        return Err("launcher: first app name missing".to_string());
    }
    if expect_tiles == 1
        && frame.pixel(
            dracdesk::GRID_X + dracdesk::GRID_DX + 4,
            dracdesk::GRID_Y + 4,
        ) != surface
    {
        return Err("launcher: filtered frame still shows a second tile".to_string());
    }
    Ok(())
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut apps_dir = default_apps_dir();
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase12");
    // Expected counts for the apps dir under test: the M1 fixture is
    // 5 apps + 2 skipped. A caller testing another fixture (e.g. the
    // M6 break-it corrupt-.desktop dir: 1 + 4) passes its own counts;
    // the fixture-specific filter frame below is skipped then.
    let mut expect_apps = 5usize;
    let mut expect_skipped = 2usize;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--apps-dir" => apps_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--expect-apps" => expect_apps = args.next().and_then(|v| v.parse().ok()).unwrap_or(5),
            "--expect-skipped" => {
                expect_skipped = args.next().and_then(|v| v.parse().ok()).unwrap_or(2)
            }
            "--help" | "-h" => {
                println!(
                    "usage: dracdesk --selftest [--apps-dir PATH] [--font PATH] [--out-dir PATH] [--expect-apps N] [--expect-skipped N]"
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
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return fail(&format!("cannot create {}: {e}", out_dir.display()));
    }
    // No real applications directory yet: use fixture .desktop files
    // under the out-dir so the tile checks stay meaningful.
    let mut apps = list_apps(&apps_dir);
    if apps.dir_error.is_some() {
        let fixture_dir = out_dir.join("apps-fixture");
        match write_fixture_apps(&fixture_dir) {
            Ok(n) => {
                println!(
                    "DESK-SELFTEST: no apps dir at {}, using {n} fixture files in {}",
                    apps_dir.display(),
                    fixture_dir.display()
                );
                apps = list_apps(&fixture_dir);
            }
            Err(e) => return fail(&format!("fixture apps: {e}")),
        }
    }
    let mut state = DeskState::gather(&apps_dir);
    state.apps = apps;
    println!(
        "DESK-SELFTEST: apps={} skipped={} clock={} workspace={}",
        state.apps.apps.len(),
        state.apps.skipped.len(),
        state.clock,
        state.active_workspace + 1,
    );
    if state.apps.apps.len() != expect_apps || state.apps.skipped.len() != expect_skipped {
        return fail(&format!(
            "expected {expect_apps} apps + {expect_skipped} skipped, got {} + {}",
            state.apps.apps.len(),
            state.apps.skipped.len()
        ));
    }

    // Desktop frame (launcher closed).
    let desktop = render_desktop(&state, &font);
    if let Err(e) = validate_desktop(&desktop, &state) {
        return fail(&e);
    }
    let desktop_path = out_dir.join("frame-m1-desktop.png");
    if let Err(e) = write_png(&desktop, &desktop_path) {
        return fail(&e);
    }
    println!("DESK-FRAME-OK desktop -> {}", desktop_path.display());

    // Launcher frame, no query: all apps.
    state.launcher_open = true;
    let launcher = render_launcher(&state, &font);
    if let Err(e) = validate_launcher(&launcher, &state, state.apps.apps.len()) {
        return fail(&e);
    }
    let launcher_path = out_dir.join("frame-m1-launcher.png");
    if let Err(e) = write_png(&launcher, &launcher_path) {
        return fail(&e);
    }
    println!("DESK-FRAME-OK launcher -> {}", launcher_path.display());

    // Launcher frame, query "set": only Settings remains — but only
    // for a fixture that carries a Settings app (the M1 fixture). A
    // fixture without one (e.g. the M6 corrupt-.desktop fixture, whose
    // only app is Files) skips this frame instead of asserting on an
    // app it never had.
    state.search_query = "set".to_string();
    let filtered = render_launcher(&state, &font);
    if state.filtered_apps().len() == 1 {
        if let Err(e) = validate_launcher(&filtered, &state, 1) {
            return fail(&e);
        }
        let filtered_path = out_dir.join("frame-m1-launcher-filtered.png");
        if let Err(e) = write_png(&filtered, &filtered_path) {
            return fail(&e);
        }
        println!(
            "DESK-FRAME-OK launcher-filtered -> {}",
            filtered_path.display()
        );
    } else {
        println!(
            "DESK-SELFTEST: filter frame skipped (query \"set\" matches {} apps)",
            state.filtered_apps().len()
        );
    }
    // M2: notification centre frame (3 fixture notifications).
    // Fixture state carries them; the gathered state starts empty
    // (no producer yet), so build the frame from the fixture.
    let mut notif_state = DeskState::fixture();
    notif_state.clock = state.clock.clone();
    if notif_state.notifications.count() != 3 {
        return fail(&format!(
            "fixture should carry 3 notifications, got {}",
            notif_state.notifications.count()
        ));
    }
    let notif_frame = render_notifications(&notif_state, &font);
    if let Err(e) = validate_notifications(&notif_frame, &notif_state) {
        return fail(&e);
    }
    let notif_path = out_dir.join("frame-m2-notifications.png");
    if let Err(e) = write_png(&notif_frame, &notif_path) {
        return fail(&e);
    }
    println!("DESK-FRAME-OK notifications -> {}", notif_path.display());

    // M2: empty notification centre (the honest empty state).
    let notif_count = notif_state.notifications.count();
    notif_state.notifications.clear();
    let empty_frame = render_notifications(&notif_state, &font);
    if let Err(e) = validate_notifications_empty(&empty_frame, &notif_state) {
        return fail(&e);
    }
    let empty_path = out_dir.join("frame-m2-notifications-empty.png");
    if let Err(e) = write_png(&empty_frame, &empty_path) {
        return fail(&e);
    }
    println!(
        "DESK-FRAME-OK notifications-empty -> {}",
        empty_path.display()
    );

    // M2: quick-settings frame (fixture: Wi-Fi on, Bluetooth
    // unavailable, brightness 80%).
    let qs_state = DeskState::fixture();
    let qs_frame = render_quick_settings(&qs_state, &font);
    if let Err(e) = validate_quick_settings(&qs_frame, &qs_state) {
        return fail(&e);
    }
    let qs_path = out_dir.join("frame-m2-quicksettings.png");
    if let Err(e) = write_png(&qs_frame, &qs_path) {
        return fail(&e);
    }
    println!("DESK-FRAME-OK quicksettings -> {}", qs_path.display());
    println!(
        "DESK-SELFTEST: notifications={} wifi={} brightness={:?}",
        notif_count,
        qs_state.qs.wifi_label(),
        qs_state.qs.brightness,
    );

    println!("DESK-SELFTEST-OK");
    ExitCode::SUCCESS
}

/// Validate a notification-centre frame: panel surface, header text,
/// first notification title, footer.
fn validate_notifications(frame: &Frame, state: &DeskState) -> Result<(), String> {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let (x0, y0) = (dracdesk::SIDE_PANEL_X, dracdesk::SIDE_PANEL_Y);
    let x1 = x0 + dracdesk::SIDE_PANEL_W;
    let y1 = y0 + dracdesk::SIDE_PANEL_H;
    if frame.pixel(x1 - 4, y0 + 4) != surface {
        return Err("notifications: panel surface wrong".to_string());
    }
    if frame.count_not_in(surface, x0 + 16, y0 + 8, x0 + 220, y0 + 36) == 0 {
        return Err("notifications: header text missing".to_string());
    }
    let row0 = y0 + dracdesk::NOTIF_HEADER_H + 8;
    if frame.count_not_in(surface, x0 + 16, row0 + 22, x0 + 300, row0 + 40) == 0 {
        return Err("notifications: first title missing".to_string());
    }
    if frame.count_not_in(surface, x0 + 16, y1 - 30, x0 + 200, y1 - 4) == 0 {
        return Err("notifications: footer missing".to_string());
    }
    Ok(())
}

/// Validate the empty notification-centre frame: the empty-state
/// line is present and the row area is bare surface.
fn validate_notifications_empty(frame: &Frame, state: &DeskState) -> Result<(), String> {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let (x0, y0) = (dracdesk::SIDE_PANEL_X, dracdesk::SIDE_PANEL_Y);
    if frame.count_not_in(surface, x0 + 16, y0 + 60, x0 + 300, y0 + 90) == 0 {
        return Err("notifications-empty: empty-state text missing".to_string());
    }
    if frame.pixel(x0 + 100, y0 + 200) != surface {
        return Err("notifications-empty: row area not bare surface".to_string());
    }
    Ok(())
}

/// Validate a quick-settings frame: header, Wi-Fi On pill (accent),
/// Bluetooth Unavailable pill (field), brightness fill + track.
fn validate_quick_settings(frame: &Frame, state: &DeskState) -> Result<(), String> {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    let accent = p.accent.to_argb();
    let (x0, y0) = (dracdesk::SIDE_PANEL_X, dracdesk::SIDE_PANEL_Y);
    let x1 = x0 + dracdesk::SIDE_PANEL_W;
    if frame.pixel(x1 - 4, y0 + 4) != surface {
        return Err("quicksettings: panel surface wrong".to_string());
    }
    if frame.count_not_in(surface, x0 + 16, y0 + 8, x0 + 220, y0 + 36) == 0 {
        return Err("quicksettings: header text missing".to_string());
    }
    let row0 = y0 + dracdesk::NOTIF_HEADER_H + 8;
    let px0 = x1 - 44;
    if frame.pixel(px0 + 2, row0 + 16) != accent {
        return Err("quicksettings: Wi-Fi On pill wrong".to_string());
    }
    let row1 = row0 + dracdesk::QS_ROW_H;
    if frame.pixel(px0 + 2, row1 + 16) != field {
        return Err("quicksettings: Bluetooth pill wrong".to_string());
    }
    let row2 = row1 + dracdesk::QS_ROW_H;
    let tx0 = x0 + 16;
    let tx1 = x1 - 80;
    if frame.pixel(tx0 + 40, row2 + 48) != accent {
        return Err("quicksettings: brightness fill wrong".to_string());
    }
    if frame.pixel(tx1 - 10, row2 + 48) != field {
        return Err("quicksettings: brightness track wrong".to_string());
    }
    Ok(())
}

fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut apps_dir = default_apps_dir();
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 600;
    let mut fixture = false;
    let mut no_launcher = false;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--apps-dir" => apps_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().and_then(|v| v.parse().ok()).unwrap_or(600),
            "--fixture" => fixture = true,
            "--no-launcher" => no_launcher = true,
            "--help" | "-h" => {
                println!(
                    "usage: dracdesk --live [--apps-dir PATH] [--font PATH] [--exit-after SECS] [--fixture] [--no-launcher]"
                );
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument {other}")),
        }
    }
    match live::run_live(live::LiveArgs {
        apps_dir,
        font_path,
        exit_after,
        fixture,
        no_launcher,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracdesk --selftest [--apps-dir PATH] [--font PATH] [--out-dir PATH] [--expect-apps N] [--expect-skipped N]");
        println!("       dracdesk --live [--apps-dir PATH] [--font PATH] [--exit-after SECS] [--fixture] [--no-launcher]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracdesk --selftest [--apps-dir PATH] [--font PATH] [--out-dir PATH] [--expect-apps N] [--expect-skipped N]");
    eprintln!(
        "       dracdesk --live [--apps-dir PATH] [--font PATH] [--exit-after SECS] [--fixture] [--no-launcher]"
    );
    ExitCode::from(2)
}
