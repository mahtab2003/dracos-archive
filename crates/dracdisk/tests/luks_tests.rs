//! Integration tests for the LUKS subcommands (`luksFormat`,
//! `luksOpen`, `luksClose`, `luksDump`).
//!
//! Same pattern as `ops_tests.rs`: fabricated /proc + /dev trees under
//! `/tmp` (never the real ones), and a stub `cryptsetup` under a
//! `--tool-dir` that logs its argv and exits 0. Guard negatives assert
//! the stub was never called. The real cryptsetup behaviour (wrong
//! passphrase, dm-crypt activation) is covered by the QEMU suite,
//! not here — these tests pin the wrapper's argv, guards and header
//! parsing.

use dracdisk::luks::{
    cmd_luks_close, cmd_luks_dump, cmd_luks_format, cmd_luks_open, parse_luks2_header,
    LuksFormatOpts,
};
use dracdisk::ops::OpsConfig;
use dracdisk::sha256;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    base: PathBuf,
    cfg: OpsConfig,
    stub_log: PathBuf,
}

impl Fixture {
    fn new(proc_text: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("dracdisk-luks-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("proc")).unwrap();
        fs::create_dir_all(base.join("dev")).unwrap();
        fs::create_dir_all(base.join("tools")).unwrap();
        fs::write(base.join("proc/mounts"), proc_text).unwrap();
        // Stub cryptsetup: logs argv, exits 0.
        let stub_log = base.join("stub.log");
        fs::write(
            base.join("tools/cryptsetup"),
            format!(
                "#!/bin/bash\necho \"$@\" >> \"{}\"\nexit 0\n",
                stub_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(
            base.join("tools/cryptsetup"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let cfg = OpsConfig::new(
            base.join("proc"),
            base.join("dev"),
            Some(base.join("tools")),
        );
        Fixture {
            base,
            cfg,
            stub_log,
        }
    }

    fn dev(&self, name: &str) -> PathBuf {
        let p = self.cfg.dev_root.join(name);
        fs::write(&p, b"").unwrap();
        p
    }

    fn key_file(&self) -> PathBuf {
        let kf = self.base.join("keyfile");
        fs::write(&kf, b"test-passphrase-42").unwrap();
        fs::set_permissions(&kf, fs::Permissions::from_mode(0o600)).unwrap();
        kf
    }

    fn stub_calls(&self) -> Vec<String> {
        fs::read_to_string(&self.stub_log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.to_string())
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn default_opts(key_file: Option<PathBuf>) -> LuksFormatOpts {
    LuksFormatOpts {
        key_file,
        ..Default::default()
    }
}

/// Build a LUKS2 image by hand (spec layout, not the parser's code):
/// binary header + JSON area + correct SHA-256 checksum.
fn build_luks_image(path: &Path, uuid: &str) {
    let json = r#"{"keyslots":{"0":{"type":"luks2","key_size":64,"kdf":{"type":"argon2id","time":4,"memory":32,"cpus":1,"salt":"AA=="},"area":{"offset":"32768","size":"258048","encryption":"aes-xts-plain64","key_size":64}}},"segments":{"0":{"type":"crypt","offset":"16777216","size":"268435456","encryption":"aes-xts-plain64","sector_size":4096}},"digests":{"0":{"type":"pbkdf2","keyslots":["0"],"segments":["0"]}},"config":{}}"#;
    let hdr_size: u64 = 16384;
    let mut data = vec![0u8; hdr_size as usize];
    data[0..6].copy_from_slice(b"LUKS\xba\xbe");
    data[6..8].copy_from_slice(&2u16.to_be_bytes());
    data[8..16].copy_from_slice(&hdr_size.to_be_bytes());
    data[16..24].copy_from_slice(&1u64.to_be_bytes());
    data[24..24 + 5].copy_from_slice(b"test1");
    data[72..72 + 6].copy_from_slice(b"sha256");
    data[168..168 + uuid.len()].copy_from_slice(uuid.as_bytes());
    data[4096..4096 + json.len()].copy_from_slice(json.as_bytes());
    let digest = sha256::sha256(&data);
    data[448..480].copy_from_slice(&digest);
    fs::write(path, &data).unwrap();
}

#[test]
fn format_requires_force() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    let err = cmd_luks_format(&dev, false, &default_opts(None), &f.cfg).unwrap_err();
    assert!(err.contains("--force"), "{err}");
    assert!(f.stub_calls().is_empty(), "cryptsetup must not run");
}

#[test]
fn format_rejects_outside_dev_root() {
    let f = Fixture::new("");
    let outside = f.base.join("evil.img");
    fs::write(&outside, b"").unwrap();
    let err = cmd_luks_format(&outside, true, &default_opts(None), &f.cfg).unwrap_err();
    assert!(err.contains("outside"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn format_rejects_mounted_device() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    fs::write(
        f.cfg.proc_root.join("mounts"),
        format!("{} /mnt ext4 rw 0 0\n", dev.display()),
    )
    .unwrap();
    let err = cmd_luks_format(&dev, true, &default_opts(None), &f.cfg).unwrap_err();
    assert!(err.contains("mounted"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn format_rejects_world_readable_key_file() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    let kf = f.base.join("badkey");
    fs::write(&kf, b"secret").unwrap(); // mode 644 under umask 022
    let err = cmd_luks_format(&dev, true, &default_opts(Some(kf)), &f.cfg).unwrap_err();
    assert!(err.contains("0600"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn format_argv_and_is_luks_check() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    let kf = f.key_file();
    cmd_luks_format(
        &dev,
        true,
        &LuksFormatOpts {
            key_file: Some(kf.clone()),
            label: Some("dracos-test".to_string()),
            pbkdf_memory: Some(65536),
            pbkdf_parallel: Some(1),
            ..Default::default()
        },
        &f.cfg,
    )
    .unwrap();
    let calls = f.stub_calls();
    assert_eq!(calls.len(), 2, "format + isLuks, got {calls:?}");
    let fmt = &calls[0];
    assert!(fmt.starts_with("luksFormat --type luks2"), "{fmt}");
    assert!(fmt.contains("--cipher aes-xts-plain64"), "{fmt}");
    assert!(fmt.contains("--key-size 512"), "{fmt}");
    assert!(fmt.contains("--hash sha256"), "{fmt}");
    assert!(fmt.contains("--pbkdf argon2id"), "{fmt}");
    assert!(fmt.contains("--pbkdf-memory 65536"), "{fmt}");
    assert!(fmt.contains("--pbkdf-parallel 1"), "{fmt}");
    assert!(fmt.contains("--label dracos-test"), "{fmt}");
    assert!(fmt.contains("--batch-mode"), "{fmt}");
    assert!(fmt.contains("--key-file"), "{fmt}");
    assert!(fmt.contains(&kf.display().to_string()), "{fmt}");
    assert!(fmt.ends_with(&dev.display().to_string()), "{fmt}");
    // The passphrase itself must never appear in the argv.
    assert!(!fmt.contains("test-passphrase-42"), "{fmt}");
    assert_eq!(calls[1], format!("isLuks {}", dev.display()));
}

#[test]
fn open_rejects_bad_names() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    for bad in ["", "../evil", "a/b", "-x", "."] {
        let err = cmd_luks_open(&dev, bad, None, &f.cfg).unwrap_err();
        assert!(
            err.contains("mapper name") || err.contains("empty"),
            "{bad}: {err}"
        );
    }
    assert!(f.stub_calls().is_empty());
}

#[test]
fn open_rejects_existing_mapper() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    fs::create_dir_all(f.cfg.dev_root.join("mapper")).unwrap();
    fs::write(f.cfg.dev_root.join("mapper/testvol"), b"").unwrap();
    let err = cmd_luks_open(&dev, "testvol", None, &f.cfg).unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn open_argv() {
    let f = Fixture::new("");
    let dev = f.dev("vda");
    let kf = f.key_file();
    cmd_luks_open(&dev, "testvol", Some(&kf), &f.cfg).unwrap();
    let calls = f.stub_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        calls[0],
        format!(
            "open --type luks2 {} testvol --key-file {}",
            dev.display(),
            kf.display()
        )
    );
}

#[test]
fn close_rejects_missing_mapper() {
    let f = Fixture::new("");
    let err = cmd_luks_close("testvol", &f.cfg).unwrap_err();
    assert!(err.contains("no mapped device"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn close_rejects_mounted_mapper() {
    let f = Fixture::new("");
    fs::create_dir_all(f.cfg.dev_root.join("mapper")).unwrap();
    let mp = f.cfg.dev_root.join("mapper/testvol");
    fs::write(&mp, b"").unwrap();
    fs::write(
        f.cfg.proc_root.join("mounts"),
        format!("{} /mnt ext4 rw 0 0\n", mp.display()),
    )
    .unwrap();
    let err = cmd_luks_close("testvol", &f.cfg).unwrap_err();
    assert!(err.contains("mounted on /mnt"), "{err}");
    assert!(f.stub_calls().is_empty());
}

#[test]
fn close_argv() {
    let f = Fixture::new("");
    fs::create_dir_all(f.cfg.dev_root.join("mapper")).unwrap();
    fs::write(f.cfg.dev_root.join("mapper/testvol"), b"").unwrap();
    cmd_luks_close("testvol", &f.cfg).unwrap();
    assert_eq!(f.stub_calls(), vec!["close testvol".to_string()]);
}

#[test]
fn dump_parses_crafted_image() {
    let f = Fixture::new("");
    let img = f.base.join("luks.img");
    build_luks_image(&img, "12345678-1234-1234-1234-123456789abc");
    let bytes = fs::read(&img).unwrap();
    let h = parse_luks2_header(&bytes).unwrap();
    assert_eq!(h.uuid, "12345678-1234-1234-1234-123456789abc");
    assert_eq!(h.csum_verified, Some(true));
    assert_eq!(
        h.json
            .get("segments")
            .and_then(|s| s.get("0"))
            .and_then(|s| s.get("encryption"))
            .and_then(|v| v.as_str()),
        Some("aes-xts-plain64")
    );
    // The CLI-level dump must succeed on the same file.
    cmd_luks_dump(&img).unwrap();
}

#[test]
fn dump_rejects_non_luks_file() {
    let f = Fixture::new("");
    let img = f.base.join("plain.img");
    fs::write(&img, vec![0u8; 16384]).unwrap();
    let err = cmd_luks_dump(&img).unwrap_err();
    assert!(err.contains("bad magic"), "{err}");
}

#[test]
fn dump_rejects_truncated_file() {
    let f = Fixture::new("");
    let img = f.base.join("short.img");
    fs::write(&img, vec![0u8; 100]).unwrap();
    assert!(cmd_luks_dump(&img).is_err());
}
