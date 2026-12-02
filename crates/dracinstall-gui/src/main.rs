//! `dracinstall-gui --selftest` — walk the installer through
//! every step over a fixture sysfs tree (one 4 GiB blank disk +
//! one 8 GiB seeded disk), render + write PNGs, pixel-validate,
//! exit 0 on success. No compositor, no real install, no disk
//! writes anywhere (the fixture lives under the temp dir).
//!
//! `dracinstall-gui --live` runs the installer as a real
//! xdg-shell toplevel client under dracwm (Phase 14 M2).
//!
//! `dracinstall-gui --help` prints usage.

use dracinstall::progress::ProgressEvent;
use dracinstall_gui::{
    default_font_path, load_font, render, Installer, InstallerKey, Step, CONTENT_X, FOOTER_Y,
    LIST_Y0, PROGRESS_H, PROGRESS_Y, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dracinstall_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture: a fabricated sysfs tree + device root with the
/// named disks. Each entry is `(name, sectors, mbr_entries)`:
/// `mbr_entries` are `(first_lba, sectors, part_type)` written
/// into a 512-byte MBR sector; an empty list means a blank
/// (all-zero) device file. Sysfs partition subdirs mirror the
/// MBR entries.
fn fixture_disks(base: &Path, disks: &[(&str, u64, &[(u32, u32, u8)])]) -> (PathBuf, PathBuf) {
    let sys = base.join("sys");
    let dev = base.join("dev");
    for (disk, sectors, entries) in disks {
        let d = sys.join("block").join(disk);
        fs::create_dir_all(d.join("queue")).expect("fixture sysfs dir");
        fs::write(d.join("size"), format!("{sectors}\n")).expect("fixture size");
        fs::write(d.join("dev"), "253:0\n").expect("fixture dev");
        fs::write(d.join("queue/rotational"), "0\n").expect("fixture rotational");
        for (i, (first, size, _ty)) in entries.iter().enumerate() {
            let p = d.join(format!("{disk}{}", i + 1));
            fs::create_dir_all(&p).expect("fixture partition dir");
            fs::write(p.join("partition"), "1\n").expect("fixture partition");
            fs::write(p.join("start"), format!("{first}\n")).expect("fixture start");
            fs::write(p.join("size"), format!("{size}\n")).expect("fixture psize");
            fs::write(p.join("dev"), "253:1\n").expect("fixture pdev");
        }
        fs::create_dir_all(&dev).expect("fixture dev root");
        let mut sector = vec![0u8; 512];
        for (i, (first, size, ty)) in entries.iter().enumerate() {
            let off = 446 + i * 16;
            sector[off + 4] = *ty;
            sector[off + 8..off + 12].copy_from_slice(&first.to_le_bytes());
            sector[off + 12..off + 16].copy_from_slice(&size.to_le_bytes());
        }
        if !entries.is_empty() {
            sector[510] = 0x55;
            sector[511] = 0xAA;
        }
        fs::write(dev.join(disk), sector).expect("fixture device file");
    }
    (sys, dev)
}

/// Validate one rendered frame: ember bar, title, step header,
/// footer.
fn validate_frame(
    frame: &dracinstall_gui::Frame,
    installer: &Installer,
    what: &str,
) -> Result<(), String> {
    let p = &installer.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();
    if frame.pixel(frame.width / 2, 4) != accent {
        return Err(format!("{what}: ember bar wrong"));
    }
    if frame.count_not_in(bg, CONTENT_X, 20, 400, 44) == 0 {
        return Err(format!("{what}: title text missing"));
    }
    if frame.count_not_in(bg, CONTENT_X, 56, 700, 80) == 0 {
        return Err(format!("{what}: step header missing"));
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

fn render_and_write(
    installer: &Installer,
    font: &fontdue::Font,
    out_dir: &Path,
    name: &str,
) -> Result<dracinstall_gui::Frame, String> {
    let frame = render(installer, font);
    validate_frame(&frame, installer, name)?;
    let path = out_dir.join(format!("frame-{name}.png"));
    write_png(&frame, &path)?;
    println!("INSTALL-FRAME-OK {name} -> {}", path.display());
    Ok(frame)
}

fn run_selftest(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut out_dir = PathBuf::from("build/phase14");
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selftest" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--out-dir" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--help" | "-h" => {
                println!("usage: dracinstall-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let base = std::env::temp_dir().join("dracinstall-gui-selftest");
    let _ = fs::remove_dir_all(&base);
    if let Err(e) = fs::create_dir_all(&base) {
        return fail(&format!("cannot create {}: {e}", base.display()));
    }

    // Fixture: sda 4 GiB blank + vda 8 GiB with an MBR table
    // (2 partitions), so the disk list shows both kinds.
    let (sys_root, dev_root) = fixture_disks(
        &base,
        &[
            ("sda", 8_388_608, &[]),
            (
                "vda",
                16_777_216,
                &[(2048, 1_048_576, 0x83), (1_050_624, 15_726_592, 0x83)],
            ),
        ],
    );
    let theme = Theme::dark_default();
    let mut installer = Installer::new(theme.clone());
    installer.load_disks_into(&sys_root, &dev_root);
    if let Some(e) = &installer.disk_error {
        return fail(&format!("fixture disks did not load: {e}"));
    }
    if installer.disks.len() != 2 {
        return fail(&format!(
            "expected 2 fixture disks, got {}",
            installer.disks.len()
        ));
    }
    if installer.disks[0].table_kind.is_some() || installer.disks[1].table_kind.is_none() {
        return fail("fixture disks are not blank + seeded as expected");
    }
    // M2: the User step fills the plan's user + password by
    // keys (see below) — no fixture fill here any more.
    println!(
        "INSTALL-SELFTEST: disks {} / {}",
        installer.disks[0].summary(),
        installer.disks[1].summary()
    );

    // Welcome.
    if installer.step != Step::Welcome {
        return fail("installer did not start at Welcome");
    }
    if let Err(e) = render_and_write(&installer, &font, &out_dir, "m1-welcome") {
        return fail(&e);
    }

    // Edition (Desktop is the default — tick on row 2).
    installer.apply_key(InstallerKey::Enter);
    if installer.step != Step::Edition {
        return fail("Enter on Welcome did not reach Edition");
    }
    let frame = match render_and_write(&installer, &font, &out_dir, "m1-edition") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let field = installer.theme.palette.field.to_argb();
    let y0 = LIST_Y0 + 2 * (ROW_H + 8);
    if frame.count_in(field, CONTENT_X, y0, 1256, y0 + ROW_H) < 1000 {
        return fail("selection tick missing on the Desktop edition row");
    }

    // Disk: select vda (row 1) and continue.
    installer.apply_key(InstallerKey::Enter);
    if installer.step != Step::Disk {
        return fail("Enter on Edition did not reach Disk");
    }
    installer.apply_key(InstallerKey::Down);
    if installer.selected_disk().map(|d| d.name.as_str()) != Some("vda") {
        return fail("Down on Disk did not select vda");
    }
    let frame = match render_and_write(&installer, &font, &out_dir, "m1-disk") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let y0 = LIST_Y0 + ROW_H;
    if frame.count_in(field, CONTENT_X, y0, 1256, y0 + ROW_H) < 1000 {
        return fail("selection tick missing on the vda disk row");
    }

    // Layout (ext4 default, hostname dracos, LUKS off).
    installer.apply_key(InstallerKey::Enter);
    if installer.step != Step::Layout {
        return fail("Enter on Disk did not reach Layout");
    }
    if let Err(e) = render_and_write(&installer, &font, &out_dir, "m1-layout") {
        return fail(&e);
    }

    // User step (M2): clear the default "drac", type a new
    // username, Tab to the password + confirm fields and type
    // the same password twice, then continue to Summary.
    installer.apply_key(InstallerKey::Enter);
    if installer.step != Step::User {
        return fail("Enter on Layout did not reach User");
    }
    for _ in 0..4 {
        installer.apply_key(InstallerKey::Back);
    }
    if !installer.username.is_empty() {
        return fail("Back did not clear the default username");
    }
    for c in "mahtab".chars() {
        installer.apply_key(InstallerKey::Char(c));
    }
    if installer.username != "mahtab" {
        return fail(&format!("typed username is {:?}", installer.username));
    }
    installer.apply_key(InstallerKey::Tab);
    for c in "correct-horse".chars() {
        installer.apply_key(InstallerKey::Char(c));
    }
    installer.apply_key(InstallerKey::Tab);
    for c in "correct-horse".chars() {
        installer.apply_key(InstallerKey::Char(c));
    }
    // The password is never rendered: the frame shows
    // asterisks only (the model proves it — the mask is 13
    // asterisks and contains no password character).
    if installer.user_password.masked() != "*************" {
        return fail("user password mask is not 13 asterisks");
    }
    if installer.user_password.masked().contains("correct") {
        return fail("user password mask leaks the password");
    }
    let frame = match render_and_write(&installer, &font, &out_dir, "m2-user") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let bg = installer.theme.palette.background.to_argb();
    // Username row (row 0) and both password rows (rows 1-2)
    // are drawn: non-background pixels in each row band.
    for row in 0..3u32 {
        let y0 = LIST_Y0 + row * ROW_H;
        if frame.count_not_in(bg, CONTENT_X, y0, 1256, y0 + ROW_H) == 0 {
            return fail(&format!("user step row {row} is blank"));
        }
    }

    // Summary: the fixture plan validates.
    installer.apply_key(InstallerKey::Enter);
    if installer.step != Step::Summary {
        return fail("Enter on User did not reach Summary");
    }
    if !installer.validation_errors.is_empty() {
        return fail(&format!(
            "fixture plan should validate, got {:?}",
            installer.validation_errors
        ));
    }
    let frame = match render_and_write(&installer, &font, &out_dir, "m1-summary") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let bg = installer.theme.palette.background.to_argb();
    if frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 7 * ROW_H) == 0 {
        return fail("summary lines missing");
    }

    // Installing: a scripted event stream — never a real install.
    if let Err(errs) = installer.start_install() {
        return fail(&format!("start_install failed: {errs:?}"));
    }
    installer.feed_event(ProgressEvent::Started("partition"));
    installer.feed_event(ProgressEvent::Detail(
        "Writing partition table on /dev/vda".to_string(),
    ));
    installer.feed_event(ProgressEvent::Finished("partition"));
    installer.feed_event(ProgressEvent::Started("packages"));
    installer.feed_event(ProgressEvent::Detail("Installing drac-core".to_string()));
    let frame = match render_and_write(&installer, &font, &out_dir, "m1-installing") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let accent = installer.theme.palette.accent.to_argb();
    if frame.count_in(accent, CONTENT_X, PROGRESS_Y, 1256, PROGRESS_Y + PROGRESS_H) == 0 {
        return fail("installing progress bar fill missing");
    }
    if frame.count_not_in(bg, CONTENT_X, PROGRESS_Y + PROGRESS_H, 1256, 560) == 0 {
        return fail("installing phase list / detail log missing");
    }

    // Done.
    installer.feed_event(ProgressEvent::Done);
    if installer.step != Step::Done {
        return fail("Done event did not reach Done");
    }
    if let Err(e) = render_and_write(&installer, &font, &out_dir, "m1-done") {
        return fail(&e);
    }

    // Failed (fresh installer, same scripted path).
    let mut failed = Installer::new(theme.clone());
    failed.step = Step::Installing;
    failed.feed_event(ProgressEvent::Failed(
        "apply_layout: cannot write partition table on /dev/vda".to_string(),
    ));
    if failed.step != Step::Failed {
        return fail("Failed event did not reach Failed");
    }
    if failed.failure_reason.as_deref()
        != Some("apply_layout: cannot write partition table on /dev/vda")
    {
        return fail("failure reason was not kept verbatim");
    }
    if let Err(e) = render_and_write(&failed, &font, &out_dir, "m1-failed") {
        return fail(&e);
    }
    // D9 recovery: Back from Failed returns to Summary.
    failed.apply_key(InstallerKey::Back);
    if failed.step != Step::Summary {
        return fail("Back on Failed did not return to Summary");
    }

    // Validation-error summary: a 2 GiB disk cannot hold the
    // Desktop edition (1536 MiB fixed + 2048 MiB root).
    let small_base = base.join("small");
    let (sys2, dev2) = fixture_disks(&small_base, &[("vdb", 4_194_304, &[])]);
    let mut small = Installer::new(theme);
    small.load_disks_into(&sys2, &dev2);
    small.set_user_password("correct-horse");
    small.set_user_password_confirm("correct-horse");
    for _ in 0..5 {
        small.apply_key(InstallerKey::Enter);
    }
    if small.step != Step::Summary {
        return fail("small-disk walk did not reach Summary");
    }
    if small.validation_errors.is_empty() {
        return fail("expected validation errors for the 2 GiB Desktop plan");
    }
    if !small.validation_errors.iter().any(|e| e.contains("2048")) {
        return fail(&format!(
            "expected a 2048 MiB complaint, got {:?}",
            small.validation_errors
        ));
    }
    let frame = match render_and_write(&small, &font, &out_dir, "m1-summary-error") {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let bg = small.theme.palette.background.to_argb();
    if frame.count_not_in(bg, CONTENT_X, LIST_Y0 + 7 * ROW_H, 1256, 560) == 0 {
        return fail("validation error block missing on the summary frame");
    }

    let _ = fs::remove_dir_all(&base);
    println!("INSTALL-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dracinstall-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dracinstall-gui --live [--font PATH] [--exit-after N] [--repo URL] [--target-root PATH] [--kernel-dir PATH] [--log-path PATH]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dracinstall-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dracinstall-gui --live [--font PATH] [--exit-after N] [--repo URL] [--target-root PATH] [--kernel-dir PATH] [--log-path PATH]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 14
/// M2). Exit 1 with an INSTALL-ERROR line on failure. The disk
/// roots come from the test-only env overrides
/// `DRACINSTALL_GUI_SYS_ROOT` / `DRACINSTALL_GUI_DEV_ROOT`
/// (default `/sys` / `/dev`); the fake-install stream only when
/// `DRACINSTALL_GUI_FAKE_INSTALL=1`.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    // Live-media defaults (the CLI's own defaults): the on-media
    // repo, the install target mount, the live kernel dir, the
    // install log. Overridable per flag for the M4 guest proof.
    let mut repo = "file:///repo".to_string();
    let mut target_root = PathBuf::from("/mnt/dracos-install");
    let mut kernel_dir = PathBuf::from("/boot");
    let mut log_path = PathBuf::from("/var/log/dracinstall.log");
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            "--repo" => repo = args.next().unwrap_or_default(),
            "--target-root" => target_root = PathBuf::from(args.next().unwrap_or_default()),
            "--kernel-dir" => kernel_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--log-path" => log_path = PathBuf::from(args.next().unwrap_or_default()),
            other => {
                eprintln!("INSTALL-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
        repo,
        target_root,
        kernel_dir,
        log_path,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("INSTALL-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
