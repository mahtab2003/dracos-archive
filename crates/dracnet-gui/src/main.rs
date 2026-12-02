//! `dracnet-gui --selftest` — render the network front-end
//! offscreen over a fixture profile dir, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system. The fixture PSK is a test secret and is
//! never rendered — only the SSID.
//!
//! `dracnet-gui --live` runs the front-end as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M5 step 2).
//!
//! `dracnet-gui --help` prints usage.

use dracnet_gui::{
    default_font_path, load_font, render, NetKey, NetworkViewer, CONTENT_X, FOOTER_Y, LIST_Y0,
    ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracnet_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture profile dir: home-wifi (dhcp + SSID + PSK), office
/// (static + address/gateway/dns), broken (unknown key).
fn fixture(root: &Path) -> PathBuf {
    let dir = root.join("profiles");
    fs::create_dir_all(&dir).expect("fixture profiles dir");
    fs::write(
        dir.join("home-wifi.conf"),
        "interface=wlan0\nmode=dhcp\nwifi-ssid=HomeNet\nwifi-psk=supersecret123\n",
    )
    .unwrap();
    fs::write(
        dir.join("office.conf"),
        "interface=eth0\nmode=static\naddress=192.168.1.10/24\ngateway=192.168.1.1\ndns=1.1.1.1, 8.8.8.8\n",
    )
    .unwrap();
    fs::write(
        dir.join("broken.conf"),
        "interface=eth1\nmode=dhcp\nbogus-key=yes\n",
    )
    .unwrap();
    dir
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dracnet_gui::Frame,
    viewer: &NetworkViewer,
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
    if !viewer.rows.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + viewer.rows.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: profile rows missing"));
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
                println!("usage: dracnet-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dracnet-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let profiles = fixture(&fixture_dir);
    let theme = Theme::dark_default();

    // Frame 1: the profile list — 3 rows, incl. the broken one.
    let mut viewer = NetworkViewer::new(theme.clone());
    viewer.load(&profiles);
    if let Some(e) = &viewer.load_error {
        return fail(&format!("fixture profiles did not load: {e}"));
    }
    if viewer.profile_count() != 3 {
        return fail(&format!(
            "expected 3 profiles, got {}",
            viewer.profile_count()
        ));
    }
    println!(
        "NET-SELFTEST: load {} info={}",
        viewer.rows.len(),
        viewer.info_line()
    );
    // The no-PSK rule, checked on the rendered strings.
    let visible = viewer.visible_text().join("\n");
    if visible.contains("supersecret123") {
        return fail("PSK leaked into visible text");
    }
    if !visible.contains("HomeNet") {
        return fail("SSID missing from visible text");
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "list") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m5d-net-list.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("NET-FRAME-OK list -> {}", path.display());

    // Frame 2: selection on home-wifi (row 1) + the Apply key
    // (the honest stub — status names the profile, nothing
    // written).
    viewer.apply_key(NetKey::Down);
    if viewer.selected_row().map(|r| r.name.as_str()) != Some("home-wifi") {
        return fail(&format!(
            "expected selection on home-wifi, got {:?}",
            viewer.selected_row().map(|r| &r.name)
        ));
    }
    viewer.apply_key(NetKey::Apply);
    if !viewer
        .status
        .contains("Apply home-wifi: not yet implemented")
    {
        return fail(&format!("apply stub status wrong: {}", viewer.status));
    }
    let frame = render(&viewer, &font);
    if let Err(e) = validate_frame(&frame, &viewer, "apply-stub") {
        return fail(&e);
    }
    let field = viewer.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H; // row 1
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m5d-net-apply.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("NET-FRAME-OK apply-stub -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("NET-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracnet-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracnet-gui --live --dir PATH [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracnet-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracnet-gui --live --dir PATH [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M5 step 2). Exit 1 with a NET-ERROR line on failure.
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
                eprintln!("NET-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("NET-ERROR: --live needs --dir PATH");
        return ExitCode::from(2);
    };
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        dir,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("NET-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
