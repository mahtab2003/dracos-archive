//! CLI `--help` regression tests (Phase 9 M4 verify run 3).
//!
//! Run 3 ended M4-VERIFY-EXIT=1 with everything green except the
//! bootloader smoke: `dracinstall bootloader --help` exited 2 with
//! "--layout FILE is required" because no subcommand handled
//! `--help` — it fell through to the missing-argument error.
//! The same failure was already in the run-1 and run-2 logs
//! (2/1/2/0) and was missed in both triages, hidden behind the
//! stage_kernel bug (run 1) and the OOM kill (run 2).

use std::path::PathBuf;
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_dracinstall"))
}

#[test]
fn top_level_help_exits_zero_and_lists_bootloader() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success(), "--help exit: {}", out.status);
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("dracinstall bootloader --plan"),
        "top-level usage must list bootloader:\n{text}"
    );
}

#[test]
fn bootloader_help_exits_zero_and_shows_plan_flag() {
    let out = Command::new(bin())
        .args(["bootloader", "--help"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "bootloader --help exit: {}",
        out.status
    );
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("dracinstall bootloader --plan"),
        "bootloader --help must show its usage:\n{text}"
    );
}

#[test]
fn bootloader_short_help_flag_also_exits_zero() {
    let out = Command::new(bin())
        .args(["bootloader", "-h"])
        .output()
        .unwrap();
    assert!(out.status.success(), "bootloader -h exit: {}", out.status);
}

#[test]
fn bare_bootloader_still_refuses_with_exit_two() {
    let out = Command::new(bin()).arg("bootloader").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "bare bootloader exit: {}",
        out.status
    );
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("layout FILE is required"),
        "bare bootloader must name the missing --layout:\n{text}"
    );
}
