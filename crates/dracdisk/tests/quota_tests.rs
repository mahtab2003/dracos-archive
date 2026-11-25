//! Integration tests for the dracdisk M6 quota subcommands
//! (`quota on/off/set/report`).
//!
//! Every test path is asserted to live under `/tmp`; no real disk is
//! ever touched. The `quotactl(2)` calls themselves cannot be
//! exercised on the host — they need a mounted ext4 filesystem with
//! quotas, which only the QEMU guest provides (see the M6 QEMU
//! driver). What is tested here:
//!
//! * the guard paths: not mounted, wrong fstype, quotas not on,
//!   unknown user/group, bad arguments — all fail before any
//!   `quotactl` or `mount(2)` runs;
//! * `quota report` on the host's own root filesystem, when it is
//!   ext4 (read-only probe: `Q_GETQUOTA` only reads quota state);
//!   the test skips itself on non-ext4 roots.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_dracdisk");

struct Fixture {
    base: PathBuf,
    proc_root: PathBuf,
    dev_root: PathBuf,
    tool_dir: PathBuf,
}

impl Fixture {
    /// Fresh scratch tree under /tmp with a fabricated proc/dev and a
    /// stub-tool dir. `mounts_text` is the content of `proc/mounts`.
    fn new(mounts_text: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "dracdisk-quota-it-{}-{}",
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
        let proc_root = base.join("proc");
        let dev_root = base.join("dev");
        let tool_dir = base.join("tools");
        for d in [&proc_root, &dev_root, &tool_dir] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(
            proc_root.join("mounts"),
            mounts_text.replace("{DEV}", &dev_root.join("vda").display().to_string()),
        )
        .unwrap();
        // Fake block device: a regular file under the test dev-root.
        fs::write(dev_root.join("vda"), b"").unwrap();
        Fixture {
            base: base.clone(),
            proc_root,
            dev_root,
            tool_dir,
        }
    }

    fn dev(&self) -> String {
        self.dev_root.join("vda").display().to_string()
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut cmd = Command::new(BIN);
        cmd.args(args)
            .arg("--proc-root")
            .arg(&self.proc_root)
            .arg("--dev-root")
            .arg(&self.dev_root)
            .arg("--tool-dir")
            .arg(&self.tool_dir);
        let out = cmd.output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn ext4_mount(dev: &str, opts: &str) -> String {
    format!("{dev} /mnt ext4 {opts} 0 0\n")
}

#[test]
fn quota_on_refuses_unmounted_device() {
    let f = Fixture::new("");
    let (code, _out, err) = f.run(&["quota", "on", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("not mounted"), "{err}");
}

#[test]
fn quota_on_refuses_non_ext4() {
    let f = Fixture::new("{DEV} /mnt btrfs rw 0 0\n");
    let (code, _out, err) = f.run(&["quota", "on", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("ext4 only"), "{err}");
}

#[test]
fn quota_off_refuses_non_ext4() {
    let f = Fixture::new("{DEV} /mnt xfs rw 0 0\n");
    let (code, _out, err) = f.run(&["quota", "off", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("ext4 only"), "{err}");
}

#[test]
fn quota_set_refuses_when_quotas_not_on() {
    // Fabricated ext4 mount without usrquota: the probe fails, so
    // `set` must refuse before any quotactl runs.
    let f = Fixture::new(&ext4_mount("{DEV}", "rw,relatime"));
    let (code, _out, err) = f.run(&["quota", "set", &f.dev(), "user", "1000", "1024", "2048"]);
    assert_eq!(code, 1);
    assert!(err.contains("not on"), "{err}");
}

#[test]
fn quota_set_rejects_unknown_type() {
    let f = Fixture::new(&ext4_mount("{DEV}", "rw,usrquota"));
    let (code, _out, err) = f.run(&["quota", "set", &f.dev(), "project", "1000", "1", "2"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown quota type"), "{err}");
}

#[test]
fn quota_set_rejects_non_numeric_limits() {
    let f = Fixture::new(&ext4_mount("{DEV}", "rw,usrquota"));
    let (code, _out, err) = f.run(&["quota", "set", &f.dev(), "user", "1000", "1K", "2K"]);
    assert_eq!(code, 1);
    assert!(err.contains("must be a number"), "{err}");
}

#[test]
fn quota_report_refuses_unmounted_device() {
    let f = Fixture::new("");
    let (code, _out, err) = f.run(&["quota", "report", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("not mounted"), "{err}");
}

#[test]
fn quota_report_unknown_user_errors() {
    // Mounted (fabricated) ext4: report with an unknown name fails
    // in resolve_id before any quotactl runs.
    let f = Fixture::new(&ext4_mount("{DEV}", "rw,usrquota"));
    let (code, _out, err) = f.run(&["quota", "report", &f.dev(), "user", "no-such-user-xyz"]);
    assert_eq!(code, 1);
    assert!(err.contains("no such user"), "{err}");
}

#[test]
fn quota_on_unknown_type_errors() {
    let f = Fixture::new(&ext4_mount("{DEV}", "rw,usrquota"));
    let (code, _out, err) = f.run(&["quota", "on", &f.dev(), "--type", "project"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown quota type"), "{err}");
}

/// Read-only probe of the host's own root filesystem: `quota report`
/// only calls `Q_GETQUOTA` (a read) and parses `/proc/mounts`. Runs
/// only when `/` is ext4; on any other root fs the test skips.
#[test]
fn quota_report_on_host_root_when_ext4() {
    let mounts = fs::read_to_string("/proc/mounts").unwrap();
    let root = mounts
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let dev = it.next()?;
            let mp = it.next()?;
            let fstype = it.next()?;
            if mp == "/" {
                Some((dev.to_string(), fstype.to_string()))
            } else {
                None
            }
        })
        .next();
    let Some((dev, fstype)) = root else { return };
    if fstype != "ext4" {
        return;
    }
    let out = Command::new(BIN)
        .args(["quota", "report", &dev])
        .output()
        .unwrap();
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("quotas:"), "{stdout}");
    assert!(stdout.contains("NAME"), "{stdout}");
}
