//! Integration tests for the dracdisk M6 zram subcommands
//! (`zram <size>` / `zram off` / `zram status`) using a fabricated
//! `/sys` tree, a fabricated `/proc` tree and stub `mkswap`/`swapon`/
//! `swapoff` tools under /tmp. No real device is ever touched — the
//! sysfs attribute files are plain files the test writes and reads
//! back, and the stubs only log their argv.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_dracdisk");

struct Fixture {
    base: PathBuf,
    sys_root: PathBuf,
    proc_root: PathBuf,
    dev_root: PathBuf,
    tool_dir: PathBuf,
    log: PathBuf,
}

impl Fixture {
    /// Fresh scratch tree under /tmp: sys/block/zram0 attributes
    /// (all writable plain files), proc/{meminfo,swaps}, dev/zram0
    /// (regular file standing in for the node), stub tools.
    fn new() -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "dracdisk-zram-it-{}-{}",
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
        let sys_root = base.join("sys");
        let proc_root = base.join("proc");
        let dev_root = base.join("dev");
        let tool_dir = base.join("tools");
        let zram = sys_root.join("block/zram0");
        for d in [&zram, &proc_root, &dev_root, &tool_dir] {
            fs::create_dir_all(d).unwrap();
        }
        for (name, value) in [
            ("disksize", "0"),
            ("comp_algorithm", "zstd"),
            ("mem_used_total", "0"),
            ("orig_data_size", "0"),
            ("compr_data_size", "0"),
            ("reset", "0"),
        ] {
            fs::write(zram.join(name), value).unwrap();
        }
        fs::write(
            proc_root.join("meminfo"),
            "MemTotal:         524288 kB\nMemFree:          123456 kB\n",
        )
        .unwrap();
        fs::write(
            proc_root.join("swaps"),
            "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n",
        )
        .unwrap();
        fs::write(dev_root.join("zram0"), b"").unwrap();
        Fixture {
            base: base.clone(),
            sys_root,
            proc_root,
            dev_root,
            tool_dir,
            log: base.join("tool.log"),
        }
    }

    fn zram_attr(&self, name: &str) -> String {
        fs::read_to_string(self.sys_root.join("block/zram0").join(name))
            .unwrap()
            .trim()
            .to_string()
    }

    fn set_attr(&self, name: &str, value: &str) {
        fs::write(self.sys_root.join("block/zram0").join(name), value).unwrap();
    }

    fn set_swaps(&self, text: &str) {
        fs::write(self.proc_root.join("swaps"), text).unwrap();
    }

    /// Stub tool that logs `"<name> <argv>"` and exits 0.
    fn stub(&self, name: &str) {
        let path = self.tool_dir.join(name);
        let body = format!(
            "#!/bin/sh\necho \"{name} $*\" >> {}\nexit 0\n",
            self.log.display()
        );
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut cmd = Command::new(BIN);
        cmd.args(args)
            .arg("--sys-root")
            .arg(&self.sys_root)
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
fn zram_size_writes_disksize_and_enables_swap() {
    let f = Fixture::new();
    f.stub("mkswap");
    f.stub("swapon");
    let dev = f.dev_root.join("zram0").display().to_string();
    let (code, out, err) = f.run(&["zram", "256M"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(f.zram_attr("disksize"), "268435456");
    assert!(out.contains("268435456"), "{out}");
    assert_eq!(f.tool_log().trim(), format!("mkswap {dev}\nswapon {dev}"));
}

#[test]
fn zram_percent_uses_mem_total() {
    let f = Fixture::new();
    f.stub("mkswap");
    f.stub("swapon");
    // MemTotal 524288 kB = 512 MiB; 50% = 256 MiB.
    let (code, out, err) = f.run(&["zram", "50%"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(f.zram_attr("disksize"), "268435456");
}

#[test]
fn zram_refuses_when_already_configured() {
    let f = Fixture::new();
    f.stub("mkswap");
    f.stub("swapon");
    f.set_attr("disksize", "268435456");
    let (code, _out, err) = f.run(&["zram", "128M"]);
    assert_eq!(code, 1);
    assert!(err.contains("already configured"), "{err}");
    assert!(f.tool_log().is_empty());
    assert_eq!(f.zram_attr("disksize"), "268435456");
}

#[test]
fn zram_bad_size_errors() {
    let f = Fixture::new();
    let (code, _out, err) = f.run(&["zram", "huge"]);
    assert_eq!(code, 1);
    assert!(err.contains("bad zram size"), "{err}");
    let (code, _out, err) = f.run(&["zram", "0"]);
    assert_eq!(code, 1);
    assert!(err.contains("greater than 0"), "{err}");
}

#[test]
fn zram_status_reports_attrs() {
    let f = Fixture::new();
    f.set_attr("disksize", "268435456");
    f.set_attr("mem_used_total", "123456");
    f.set_attr("orig_data_size", "1000000");
    f.set_attr("compr_data_size", "250000");
    f.set_swaps("Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n/dev/zram0                              partition\t262140\t0\t-2\n");
    let (code, out, err) = f.run(&["zram", "status"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("268435456"), "{out}");
    assert!(out.contains("zstd"), "{out}");
    assert!(out.contains("123456"), "{out}");
    assert!(out.contains("swap active   yes"), "{out}");
}

#[test]
fn zram_status_when_off() {
    let f = Fixture::new();
    let (code, out, err) = f.run(&["zram", "status"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert!(out.contains("disksize      0 bytes"), "{out}");
    assert!(out.contains("swap active   no"), "{out}");
}

#[test]
fn zram_off_swaps_off_and_resets() {
    let f = Fixture::new();
    f.stub("swapoff");
    f.set_attr("disksize", "268435456");
    f.set_swaps("Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n/dev/zram0                              partition\t262140\t0\t-2\n");
    let dev = f.dev_root.join("zram0").display().to_string();
    let (code, out, err) = f.run(&["zram", "off"]);
    assert_eq!(code, 0, "stdout={out} stderr={err}");
    assert_eq!(f.tool_log().trim(), format!("swapoff {dev}"));
    assert_eq!(f.zram_attr("reset"), "1");
    assert!(out.contains("off"), "{out}");
}

#[test]
fn zram_off_without_active_swap_skips_swapoff() {
    let f = Fixture::new();
    f.stub("swapoff");
    f.set_attr("disksize", "268435456");
    let (code, _out, err) = f.run(&["zram", "off"]);
    assert_eq!(code, 0, "{err}");
    assert!(f.tool_log().is_empty());
    assert_eq!(f.zram_attr("reset"), "1");
}

#[test]
fn zram_missing_device_errors() {
    let f = Fixture::new();
    fs::remove_dir_all(f.sys_root.join("block/zram0")).unwrap();
    let (code, _out, err) = f.run(&["zram", "status"]);
    assert_eq!(code, 1);
    assert!(err.contains("no zram device"), "{err}");
}
