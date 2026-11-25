//! Integration tests for the dracdisk M5 snapshot subcommands.
//!
//! No real btrfs filesystem exists on the test host (no loop module,
//! no mkfs.btrfs), so these tests exercise the CLI-level guards and the
//! non-btrfs failure path against scratch trees under /tmp. The real
//! ioctl round-trip (create/list/delete/rollback on a btrfs volume) is
//! proven by the QEMU integration test on the VPS, as in M3c/M4.
//!
//! Every test path is asserted to live under /tmp; no real disk is
//! ever touched.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_dracdisk");

fn scratch(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "dracdisk-snap-it-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(
        base.starts_with("/tmp"),
        "test scratch must be under /tmp: {}",
        base.display()
    );
    fs::create_dir_all(&base).unwrap();
    base
}

fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(BIN).args(args).output().expect("run dracdisk");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn create_rejects_non_btrfs_source() {
    let base = scratch("create");
    let src = base.join("root");
    let dest = base.join("snap1");
    fs::create_dir(&src).unwrap();
    let (ok, text) = run(&[
        "snapshot",
        "create",
        src.to_str().unwrap(),
        dest.to_str().unwrap(),
    ]);
    assert!(!ok, "create on non-btrfs must fail: {text}");
    assert!(
        text.contains("not a btrfs filesystem"),
        "unexpected error: {text}"
    );
    assert!(!dest.exists(), "failed create must not leave a destination");
}

#[test]
fn create_rejects_relative_paths() {
    let (ok, text) = run(&["snapshot", "create", "root", "/tmp/snap1"]);
    assert!(!ok);
    assert!(text.contains("absolute path"), "unexpected error: {text}");
}

#[test]
fn create_checks_source_before_dest() {
    // On a non-btrfs host the source check fires before any
    // destination validation — the error is deterministic either way.
    let base = scratch("badname");
    let src = base.join("root");
    fs::create_dir(&src).unwrap();
    let (ok, text) = run(&["snapshot", "create", src.to_str().unwrap(), "/tmp/a/b/c"]);
    assert!(!ok);
    // /tmp is not btrfs either; the source check fires first and is
    // the deterministic error for this environment.
    assert!(
        text.contains("not a btrfs filesystem"),
        "unexpected error: {text}"
    );
}

#[test]
fn list_rejects_non_btrfs_dir() {
    let base = scratch("list");
    let (ok, text) = run(&["snapshot", "list", base.to_str().unwrap()]);
    assert!(!ok, "list on non-btrfs must fail: {text}");
    assert!(
        text.contains("not a btrfs filesystem"),
        "unexpected error: {text}"
    );
}

#[test]
fn delete_requires_force() {
    let base = scratch("delete");
    let (ok, text) = run(&["snapshot", "delete", base.join("snap1").to_str().unwrap()]);
    assert!(!ok);
    assert!(text.contains("--force"), "unexpected error: {text}");
}

#[test]
fn delete_rejects_non_btrfs_with_force() {
    let base = scratch("deletef");
    let target = base.join("snap1");
    fs::create_dir(&target).unwrap();
    let (ok, text) = run(&["snapshot", "delete", "--force", target.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        text.contains("not a btrfs filesystem"),
        "unexpected error: {text}"
    );
}

#[test]
fn rollback_requires_force() {
    let base = scratch("rollback");
    let (ok, text) = run(&["snapshot", "rollback", base.join("snap1").to_str().unwrap()]);
    assert!(!ok);
    assert!(text.contains("--force"), "unexpected error: {text}");
}

#[test]
fn rollback_rejects_non_btrfs_with_force() {
    let base = scratch("rollbackf");
    let target = base.join("snap1");
    fs::create_dir(&target).unwrap();
    let state = base.join("state");
    let (ok, text) = run(&[
        "snapshot",
        "rollback",
        "--force",
        "--state-file",
        state.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(
        text.contains("not a btrfs filesystem"),
        "unexpected error: {text}"
    );
    assert!(
        !state.exists(),
        "failed rollback must not write a state file"
    );
}

#[test]
fn unknown_snapshot_subcommand() {
    let (ok, text) = run(&["snapshot", "frobnicate"]);
    assert!(!ok);
    assert!(
        text.contains("unknown snapshot subcommand"),
        "unexpected: {text}"
    );
}
