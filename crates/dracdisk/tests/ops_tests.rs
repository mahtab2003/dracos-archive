//! Integration tests for the dracdisk M3 wrappers (`mkfs` / `mount` /
//! `umount` / `fsck` / `resize`) using stub tools under /tmp.
//!
//! Every test path is asserted to live under `/tmp`; no real disk is
//! ever touched — the stubs only log their argv. The safety guard is
//! exercised through fabricated `--proc-root` / `--dev-root` trees.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_dracdisk");

struct Fixture {
    base: PathBuf,
    proc_root: PathBuf,
    dev_root: PathBuf,
    tool_dir: PathBuf,
    log: PathBuf,
}

impl Fixture {
    /// Fresh scratch tree under /tmp with a fabricated proc/dev and a
    /// stub-tool dir. `mounts_text` is the content of `proc/mounts`.
    fn new(mounts_text: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "dracdisk-ops-it-{}-{}",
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
        let mnt = base.join("mnt");
        for d in [&proc_root, &dev_root, &tool_dir, &mnt] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(proc_root.join("mounts"), mounts_text).unwrap();
        // Fake block device: a regular file under the test dev-root.
        fs::write(dev_root.join("vda"), b"").unwrap();
        Fixture {
            base: base.clone(),
            proc_root,
            dev_root,
            tool_dir,
            log: base.join("tool.log"),
        }
    }

    fn dev(&self) -> String {
        self.dev_root.join("vda").display().to_string()
    }

    fn mnt(&self) -> String {
        self.base.join("mnt").display().to_string()
    }

    /// Stub tool that logs `"<name> <argv>"` and exits `code`.
    /// `stdout` is printed to stdout when non-empty (for blkid).
    fn stub(&self, name: &str, code: i32, stdout: &str) {
        let path = self.tool_dir.join(name);
        let body = format!(
            "#!/bin/sh\necho \"{name} $*\" >> {}\n[ -n \"{stdout}\" ] && printf '%s\\n' \"{stdout}\"\nexit {code}\n",
            self.log.display()
        );
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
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

    fn tool_log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[test]
fn mkfs_ext4_force_with_label_calls_tool() {
    let f = Fixture::new("");
    f.stub("mkfs.ext4", 0, "");
    let (code, out, err) = f.run(&["mkfs", "ext4", &f.dev(), "--label", "rootfs", "--force"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("mkfs ext4"), "{out}");
    assert_eq!(
        f.tool_log().trim(),
        format!("mkfs.ext4 -L rootfs -F {}", f.dev())
    );
}

#[test]
fn mkfs_all_types_argv() {
    for (ty, tool, extra) in [
        ("btrfs", "mkfs.btrfs", "-f"),
        ("vfat", "mkfs.vfat", "-I"),
        ("xfs", "mkfs.xfs", "-f"),
    ] {
        let f = Fixture::new("");
        f.stub(tool, 0, "");
        let (code, _out, err) = f.run(&["mkfs", ty, &f.dev(), "--force"]);
        assert_eq!(code, 0, "{ty}: {err}");
        assert_eq!(f.tool_log().trim(), format!("{tool} {extra} {}", f.dev()));
    }
}

#[test]
fn mkfs_without_force_refuses_and_does_not_call_tool() {
    let f = Fixture::new("");
    f.stub("mkfs.ext4", 0, "");
    let (code, _out, err) = f.run(&["mkfs", "ext4", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("--force"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn mkfs_on_mounted_device_refuses() {
    let f = Fixture::new("");
    let mounted = format!("{} /mnt ext4 rw 0 0\n", f.dev());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("mkfs.ext4", 0, "");
    let (code, _out, err) = f.run(&["mkfs", "ext4", &f.dev(), "--force"]);
    assert_eq!(code, 1);
    assert!(err.contains("mounted on /mnt"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn mkfs_outside_dev_root_refuses() {
    let f = Fixture::new("");
    f.stub("mkfs.ext4", 0, "");
    let (code, _out, err) = f.run(&["mkfs", "ext4", "/tmp/evil.img", "--force"]);
    assert_eq!(code, 1);
    assert!(err.contains("outside"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn mkfs_tool_failure_propagates() {
    let f = Fixture::new("");
    f.stub("mkfs.ext4", 1, "");
    // Stub logs argv then exits 1 with no stderr; dracdisk must fail.
    let (code, _out, err) = f.run(&["mkfs", "ext4", &f.dev(), "--force"]);
    assert_eq!(code, 1);
    assert!(err.contains("mkfs.ext4 exited 1"), "{err}");
    assert!(!f.tool_log().is_empty());
}

#[test]
fn mount_with_type_and_options_calls_tool() {
    let f = Fixture::new("");
    f.stub("mount", 0, "");
    let (code, out, err) = f.run(&[
        "mount",
        &f.dev(),
        &f.mnt(),
        "--type",
        "ext4",
        "--options",
        "noatime",
    ]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("mounted"), "{out}");
    assert_eq!(
        f.tool_log().trim(),
        format!("mount -t ext4 -o noatime {} {}", f.dev(), f.mnt())
    );
}

#[test]
fn mount_already_mounted_refuses() {
    let f = Fixture::new("");
    let mounted = format!("{} /mnt ext4 rw 0 0\n", f.dev());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("mount", 0, "");
    let (code, _out, err) = f.run(&["mount", &f.dev(), &f.mnt()]);
    assert_eq!(code, 1);
    assert!(err.contains("already mounted"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn mount_missing_mountpoint_refuses() {
    let f = Fixture::new("");
    f.stub("mount", 0, "");
    let missing = f.base.join("no-such-dir").display().to_string();
    let (code, _out, err) = f.run(&["mount", &f.dev(), &missing]);
    assert_eq!(code, 1);
    assert!(err.contains("mountpoint"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn umount_by_device_and_by_dir() {
    let f = Fixture::new("");
    let mounted = format!("{} {} ext4 rw 0 0\n", f.dev(), f.mnt());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("umount", 0, "");
    let (code, out, err) = f.run(&["umount", &f.dev()]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("unmounted"), "{out}");
    assert_eq!(f.tool_log().trim(), format!("umount {}", f.dev()));

    let (code, _out, err) = f.run(&["umount", &f.mnt()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        f.tool_log().trim().lines().last().unwrap(),
        format!("umount {}", f.mnt())
    );
}

#[test]
fn umount_not_mounted_refuses() {
    let f = Fixture::new("");
    f.stub("umount", 0, "");
    let (code, _out, err) = f.run(&["umount", &f.dev()]);
    assert_eq!(code, 1);
    assert!(err.contains("not mounted"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn fsck_readonly_and_repair_argv() {
    let f = Fixture::new("");
    f.stub("e2fsck", 0, "");
    let (code, out, err) = f.run(&["fsck", &f.dev(), "--type", "ext4"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("clean"), "{out}");
    assert_eq!(f.tool_log().trim(), format!("e2fsck -n {}", f.dev()));

    let f2 = Fixture::new("");
    f2.stub("e2fsck", 0, "");
    let (code, out, err) = f2.run(&["fsck", &f2.dev(), "--type", "ext4", "--repair"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("repaired"), "{out}");
    assert_eq!(f2.tool_log().trim(), format!("e2fsck -fy {}", f2.dev()));
}

#[test]
fn fsck_detects_type_via_blkid() {
    let f = Fixture::new("");
    f.stub("blkid", 0, "ext4");
    f.stub("e2fsck", 0, "");
    let (code, _out, err) = f.run(&["fsck", &f.dev()]);
    assert_eq!(code, 0, "{err}");
    let log = f.tool_log();
    assert!(log.contains("blkid -o value -s TYPE"), "{log}");
    assert!(log.contains(&format!("e2fsck -n {}", f.dev())), "{log}");
}

#[test]
fn fsck_repair_on_mounted_refuses() {
    let f = Fixture::new("");
    let mounted = format!("{} /mnt ext4 rw 0 0\n", f.dev());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("e2fsck", 0, "");
    let (code, _out, err) = f.run(&["fsck", &f.dev(), "--type", "ext4", "--repair"]);
    assert_eq!(code, 1);
    assert!(err.contains("mounted on /mnt"), "{err}");
    assert!(f.tool_log().is_empty());
}

#[test]
fn fsck_readonly_allowed_on_mounted() {
    let f = Fixture::new("");
    let mounted = format!("{} /mnt ext4 rw 0 0\n", f.dev());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("e2fsck", 0, "");
    let (code, _out, err) = f.run(&["fsck", &f.dev(), "--type", "ext4"]);
    assert_eq!(code, 0, "{err}");
}

#[test]
fn resize_ext4_offline_calls_resize2fs() {
    let f = Fixture::new("");
    f.stub("resize2fs", 0, "");
    let (code, out, err) = f.run(&["resize", &f.dev(), "--type", "ext4"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(f.tool_log().trim(), format!("resize2fs {}", f.dev()));
}

#[test]
fn resize_btrfs_needs_mount_and_uses_mountpoint() {
    // Unmounted: refuse.
    let f = Fixture::new("");
    f.stub("btrfs", 0, "");
    let (code, _out, err) = f.run(&["resize", &f.dev(), "--type", "btrfs"]);
    assert_eq!(code, 1);
    assert!(err.contains("needs") && err.contains("mounted"), "{err}");
    assert!(f.tool_log().is_empty());

    // Mounted: `btrfs filesystem resize max <mountpoint>`.
    let f2 = Fixture::new("");
    let mounted = format!("{} {} btrfs rw 0 0\n", f2.dev(), f2.mnt());
    fs::write(f2.proc_root.join("mounts"), mounted).unwrap();
    f2.stub("btrfs", 0, "");
    let (code, out, err) = f2.run(&["resize", &f2.dev(), "--type", "btrfs"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(
        f2.tool_log().trim(),
        format!("btrfs filesystem resize max {}", f2.mnt())
    );
}

#[test]
fn resize_xfs_uses_mountpoint() {
    let f = Fixture::new("");
    let mounted = format!("{} {} xfs rw 0 0\n", f.dev(), f.mnt());
    fs::write(f.proc_root.join("mounts"), mounted).unwrap();
    f.stub("xfs_growfs", 0, "");
    let (code, out, err) = f.run(&["resize", &f.dev(), "--type", "xfs"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(f.tool_log().trim(), format!("xfs_growfs {}", f.mnt()));
}

#[test]
fn detect_ambiguous_signatures_names_both_types() {
    // Regression test for the M7 gate run 2: a stale ext4 superblock
    // under a live btrfs makes blkid print NOTHING (ambiguous), so
    // detection must say "multiple signatures", not "no signature".
    let f = Fixture::new("");
    // blkid exits 2 with empty output on an ambiguous device.
    f.stub("blkid", 2, "");
    // wipefs --no-act lists every signature it finds.
    let table = format!(
        "DEVICE OFFSET TYPE UUID LABEL\n{} 0x438 ext4 413670ba-e908-11f1-8fb6-ab205f268232 \n{} 0x10040 btrfs aaaf821e-e90a-11f1-92bc-bd2bd6b6549f ",
        f.dev(),
        f.dev()
    );
    f.stub("wipefs", 0, &table);
    let (code, _out, err) = f.run(&["resize", &f.dev()]);
    assert_eq!(code, 1, "stderr={err}");
    assert!(err.contains("multiple filesystem signatures"), "{err}");
    assert!(err.contains("ext4"), "{err}");
    assert!(err.contains("btrfs"), "{err}");
    assert!(err.contains("wipefs -a"), "{err}");
    // No resize tool ran: detection refused before dispatch.
    assert!(!f.tool_log().contains("resize2fs"), "{}", f.tool_log());
    assert!(
        !f.tool_log().contains("btrfs filesystem"),
        "{}",
        f.tool_log()
    );
}

#[test]
fn detect_no_signature_still_reports_no_signature() {
    // blkid empty AND wipefs finds nothing => the old message.
    let f = Fixture::new("");
    f.stub("blkid", 2, "");
    f.stub("wipefs", 1, "");
    let (code, _out, err) = f.run(&["fsck", &f.dev()]);
    assert_eq!(code, 1, "stderr={err}");
    assert!(err.contains("no filesystem signature"), "{err}");
}
