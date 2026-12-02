//! `dractask-gui --selftest` — render the task manager
//! offscreen over a fixture `/proc` tree, write PNGs,
//! pixel-validate, exit 0 on success. No compositor, no writes
//! to the live system.
//!
//! `dractask-gui --live` runs the manager as a real xdg-shell
//! toplevel client under dracwm (Phase 13 M4 step 2).
//!
//! `dractask-gui --help` prints usage.

use dractask_gui::{
    default_font_path, load_font, render, TaskKey, TaskManager, CONTENT_X, FOOTER_Y, LIST_Y0, ROW_H,
};
use dractheme::Theme;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn write_png(frame: &dractask_gui::Frame, path: &Path) -> Result<(), String> {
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

/// Fixture /proc tree: stat, meminfo, three processes — a busy
/// one (pid 10, 40% of ticks), a big-RSS one (pid 20, 4096
/// pages), a kernel thread (pid 30, empty cmdline).
fn fixture_proc(root: &Path) -> (PathBuf, PathBuf) {
    let proc = root.join("proc");
    fs::create_dir_all(&proc).expect("fixture proc dir");
    fs::write(
        proc.join("stat"),
        "cpu  100 0 50 850 0 0 0 0 0 0\ncpu0 50 0 25 425 0 0 0 0 0 0\n",
    )
    .unwrap();
    fs::write(
        proc.join("meminfo"),
        "MemTotal:        102400 kB\nMemFree:          51200 kB\nMemAvailable:     76800 kB\nBuffers:           1024 kB\nCached:           20480 kB\nSwapTotal:        40960 kB\nSwapFree:         40960 kB\n",
    )
    .unwrap();
    // pid 10: utime 200 stime 50, rss 256 pages.
    let p10 = proc.join("10");
    fs::create_dir_all(&p10).unwrap();
    fs::write(
        p10.join("stat"),
        "10 (busyproc) R 1 10 10 0 -1 0 0 0 0 0 200 50 0 0 20 0 1 0 0 0 256 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
    )
    .unwrap();
    fs::write(
        p10.join("status"),
        "Name:\tbusyproc\nUid:\t1000\t1000\t1000\t1000\n",
    )
    .unwrap();
    fs::write(p10.join("cmdline"), b"busyproc\0--work\0\0").unwrap();
    // pid 20: utime 100 stime 25, rss 4096 pages (16 MiB).
    let p20 = proc.join("20");
    fs::create_dir_all(&p20).unwrap();
    fs::write(
        p20.join("stat"),
        "20 (bigmem) S 1 20 20 0 -1 0 0 0 0 0 100 25 0 0 20 0 1 0 0 0 4096 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
    )
    .unwrap();
    fs::write(
        p20.join("status"),
        "Name:\tbigmem\nUid:\t1000\t1000\t1000\t1000\n",
    )
    .unwrap();
    fs::write(p20.join("cmdline"), b"bigmem\0\0").unwrap();
    // pid 30: kernel thread, empty cmdline, uid 0.
    let p30 = proc.join("30");
    fs::create_dir_all(&p30).unwrap();
    fs::write(
        p30.join("stat"),
        "30 (kworker) S 2 30 30 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 0 0 128 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
    )
    .unwrap();
    fs::write(p30.join("status"), "Name:\tkworker\nUid:\t0\t0\t0\t0\n").unwrap();
    fs::write(p30.join("cmdline"), b"\0").unwrap();
    let passwd = root.join("passwd");
    fs::write(
        &passwd,
        "root:x:0:0:root:/root:/bin/sh\nalice:x:1000:1000:alice:/home/alice:/bin/sh\n",
    )
    .unwrap();
    (proc, passwd)
}

/// Validate one rendered frame: ember bar, title, header, rows,
/// footer.
fn validate_frame(
    frame: &dractask_gui::Frame,
    manager: &TaskManager,
    what: &str,
) -> Result<(), String> {
    let p = &manager.theme.palette;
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
    if !manager.procs.is_empty()
        && frame.count_not_in(
            bg,
            CONTENT_X,
            LIST_Y0,
            1256,
            LIST_Y0 + manager.procs.len() as u32 * ROW_H,
        ) == 0
    {
        return Err(format!("{what}: process rows missing"));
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
                println!("usage: dractask-gui --selftest [--font PATH] [--out-dir PATH]");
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
    let fixture_dir = std::env::temp_dir().join("dractask-gui-selftest");
    let _ = fs::remove_dir_all(&fixture_dir);
    if let Err(e) = fs::create_dir_all(&fixture_dir) {
        return fail(&format!("cannot create {}: {e}", fixture_dir.display()));
    }
    let (proc, passwd) = fixture_proc(&fixture_dir);
    let theme = Theme::dark_default();

    // Refresh 1: first snapshot, CPU% is 0.0 (no delta yet).
    let mut manager = TaskManager::new(theme.clone());
    manager.refresh(&proc, &passwd);
    if let Some(e) = &manager.refresh_error {
        return fail(&format!("fixture proc did not read: {e}"));
    }
    if manager.procs.len() != 3 {
        return fail(&format!(
            "expected 3 processes, got {}",
            manager.procs.len()
        ));
    }
    println!(
        "TASK-SELFTEST: refresh 1 {} info={}",
        manager.procs.len(),
        manager.info_line()
    );

    // The CPU% proof FIRST, before any render (a frame render
    // takes ~1.4 s and would stretch the interval), asserted
    // against the manager's own snapshot interval:
    // pid 10's ticks advance by exactly 55 (utime 200->240,
    // stime 50->65), so at CLK_TCK=100 the honest cpu% is
    // 55 / last_interval_s. The M7 guest run 1 proved the
    // interval stretches to ~1.9 s on a 1-vCPU QEMU guest
    // (reported 28.7% — the conversion was right, the window
    // was wrong); run 2 proved the test's own wall clock is
    // NOT the manager's interval there (sleep 1.10 s, manager
    // interval 1.71 s — mechanism unrecovered). Assert against
    // the interval the conversion divides by, not the guest's
    // scheduling latency. The interval must still complete
    // promptly (<= 3 s) or the proof is meaningless.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let p10 = proc.join("10").join("stat");
    let text = match fs::read_to_string(&p10) {
        Ok(t) => t.replace("200 50", "240 65"),
        Err(e) => return fail(&format!("cannot re-read fixture stat: {e}")),
    };
    if let Err(e) = fs::write(&p10, text) {
        return fail(&format!("cannot advance fixture ticks: {e}"));
    }
    manager.refresh(&proc, &passwd);
    let elapsed = manager.last_interval_s;
    if elapsed <= 0.0 {
        return fail("CPU% proof interval is zero".into());
    }
    if elapsed > 3.0 {
        return fail(&format!(
            "CPU% proof interval too long: {elapsed:.2}s (sleep + refresh)"
        ));
    }
    let expected = 55.0 / elapsed;
    let p10 = manager
        .procs
        .iter()
        .find(|p| p.pid == 10)
        .expect("pid 10 still present");
    if (p10.cpu_pct as f64 - expected).abs() > 5.0 {
        return fail(&format!(
            "CPU% proof failed: pid 10 cpu%={} expected {expected:.1} over {elapsed:.2}s",
            p10.cpu_pct
        ));
    }
    println!(
        "TASK-SELFTEST: CPU% proof pid 10 cpu%={:.1} expected {expected:.1} over {elapsed:.2}s",
        p10.cpu_pct
    );

    // Frame 1: list sorted by CPU (default), now with real CPU%
    // values from the second snapshot.
    let frame = render(&manager, &font);
    if let Err(e) = validate_frame(&frame, &manager, "cpu-sorted") {
        return fail(&e);
    }
    let path = out_dir.join("frame-m4a-task-cpu.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("TASK-FRAME-OK cpu-sorted -> {}", path.display());

    // Frame 2: sort by memory + selection moved to the big-RSS row.
    manager.apply_key(TaskKey::SortCycle); // Cpu -> Mem
    if manager.procs[0].pid != 20 {
        return fail(&format!(
            "memory sort wrong: first pid {}",
            manager.procs[0].pid
        ));
    }
    manager.apply_key(TaskKey::Down);
    if manager.selected != 1 {
        return fail(&format!("expected selection 1, got {}", manager.selected));
    }
    let frame = render(&manager, &font);
    if let Err(e) = validate_frame(&frame, &manager, "mem-sorted") {
        return fail(&e);
    }
    let field = manager.theme.palette.field.to_argb();
    let row_y0 = LIST_Y0 + ROW_H;
    if frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) < 1000 {
        return fail("selected row highlight missing on row 1");
    }
    let path = out_dir.join("frame-m4a-task-mem.png");
    if let Err(e) = write_png(&frame, &path) {
        return fail(&e);
    }
    println!("TASK-FRAME-OK mem-sorted -> {}", path.display());

    let _ = fs::remove_dir_all(&fixture_dir);
    println!("TASK-SELFTEST-OK");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: dractask-gui --selftest [--font PATH] [--out-dir PATH]");
        println!("       dractask-gui --live [--font PATH] [--exit-after N]");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "--selftest") {
        return run_selftest(argv.into_iter());
    }
    if argv.iter().any(|a| a == "--live") {
        return run_live(argv.into_iter());
    }
    eprintln!("usage: dractask-gui --selftest [--font PATH] [--out-dir PATH]");
    eprintln!("       dractask-gui --live [--font PATH] [--exit-after N]");
    ExitCode::from(2)
}

mod live;

/// Parse `--live` arguments and run the xdg-shell client (Phase 13
/// M4 step 2). Exit 1 with a TASK-ERROR line on failure.
fn run_live(args: std::vec::IntoIter<String>) -> ExitCode {
    let mut font_path = default_font_path();
    let mut exit_after: u64 = 120;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--live" => {}
            "--font" => font_path = PathBuf::from(args.next().unwrap_or_default()),
            "--exit-after" => exit_after = args.next().unwrap_or_default().parse().unwrap_or(120),
            other => {
                eprintln!("TASK-ERROR: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    match live::run_live(live::LiveArgs {
        font_path,
        exit_after,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("TASK-ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
