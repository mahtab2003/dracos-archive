//! Phase 9 M1 — mutation fuzz for dracinstall's own parsers
//! (security review).
//!
//! The parsers are ours (os-release, install-log lines, fstab
//! rendering inputs), so they are fuzzed: a deterministic PRNG
//! mutates valid seed inputs (byte flips, truncations,
//! extensions) and every parse must return `Ok` or `Err` —
//! never panic, never hang, never index out of bounds.
//!
//! Deterministic seed (xorshift64, fixed start) so a failure
//! is reproducible. No external crates — the workspace is
//! std-only.
//!
//! Run: `cargo test -p dracinstall --release --test fuzz_parsers`

use dracdisk::json::parse as parse_json;
use dracinstall::apply::{AppliedLayout, AppliedPartition, TableKind};
use dracinstall::bootloader::{generate_grub_cfg, KernelFiles};
use dracinstall::dualboot::{parse_os_release, DetectedOs, OsKind};
use dracinstall::fstab::{entry_for, generate_fstab, swap_entry};
use dracinstall::log::parse_line;
use dracinstall::plan::{validate, validate_locale, validate_timezone, Filesystem, PartitionSpec};
use dracinstall::plan_json::plan_from_json;

/// Deterministic PRNG (xorshift64*), no external deps.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

/// One mutation pass: 1..=8 random edits (byte set / truncate
/// / extend).
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut data = seed.to_vec();
    let edits = 1 + rng.below(8);
    for _ in 0..edits {
        match rng.below(3) {
            0 if !data.is_empty() => {
                let i = rng.below(data.len());
                data[i] = rng.byte();
            }
            1 if !data.is_empty() => {
                let i = rng.below(data.len() + 1);
                data.truncate(i);
            }
            _ => {
                let i = rng.below(data.len() + 1);
                data.insert(i, rng.byte());
            }
        }
    }
    data
}

#[test]
fn fuzz_os_release_never_panics() {
    let seeds: &[&[u8]] = &[
        b"NAME=\"dracOS\"\nID=dracos\nVERSION_ID=\"0.1.0\"\n",
        b"NAME=Ubuntu\nID=ubuntu\nVERSION_ID=22.04\n",
        b"# comment\nID=\n",
        b"",
        b"NAME=\"a \\\"quoted\\\" name\"\nID=x\n",
    ];
    let mut rng = Rng(0x9d3a_c051_77e2_1f09);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let release = parse_os_release(&text);
        // Any result is fine; it must not panic, and lookups
        // must not panic either.
        let _ = release.id();
        let _ = release.name();
        let _ = release.version_id();
    }
}

#[test]
fn fuzz_log_lines_never_panics() {
    let seeds: &[&[u8]] = &[
        b"2026-11-27T18:00:00Z partition OK vda: GPT, 4 partitions\n",
        b"2026-11-27T18:00:00Z done OK\n",
        b"garbage line\n",
        b"",
    ];
    let mut rng = Rng(0x51f2_9a44_0bc7_3d6e);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let _ = parse_line(text.trim_end());
    }
}

#[test]
fn fuzz_plan_json_never_panics() {
    // Phase 9 M3: the plan file is operator-supplied input
    // (and the layout file is written by us but read back),
    // so both parsers are fuzzed the same way.
    let seeds: &[&[u8]] = &[
        br#"{"disk": "vda", "disk_size_bytes": 8589934592, "user_password": "correct-horse"}"#,
        br#"{"disk": "nvme0n1", "disk_size_bytes": 17179869184, "efi": false, "root_fs": "btrfs", "encrypted": true, "hostname": "vault", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8", "keyboard": "gb", "username": "mahtab", "user_password": "correct-horse", "edition": "core"}"#,
        br#"{"disk": "sda", "user_password": "correct-horse", "layout": {"alongside": {"free_start_sector": 4000000, "free_sectors": 8388608}}}"#,
        br#"{"disk": "sda", "user_password": "correct-horse", "layout": {"manual": {"partitions": [{"mountpoint": "/", "fs": "ext4", "size_mib": null, "encrypted": false, "label": "root"}]}}}"#,
        b"{}",
        b"",
    ];
    let mut rng = Rng(0x7a1c_90e2_4bd5_3816);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        if let Ok(v) = parse_json(&text) {
            if let Ok(plan) = plan_from_json(&v) {
                let _ = validate(&plan);
            }
        }
    }
}

#[test]
fn fuzz_layout_json_never_panics() {
    let seeds: &[&[u8]] = &[
        br#"{"disk":"vda","table_kind":"gpt","sector_size":512,"total_sectors":16777216,"target_root":"/mnt/dracos-install","dry_run":false,"partitions":[{"mountpoint":"/","fs":"ext4","size_mib":null,"encrypted":false,"label":"dracos-root","device":"/dev/vda3","raw_device":"/dev/vda3","uuid":"ROOT-UUID","luks_uuid":null,"part_uuid":null,"first_lba":2048,"last_lba":16777182}]}"#,
        br#"{"disk":"vda","table_kind":"mbr","sector_size":512,"total_sectors":8388608,"target_root":"/mnt/x","dry_run":true,"partitions":[]}"#,
        b"{}",
        b"[]",
        b"",
    ];
    let mut rng = Rng(0x3f8b_12a7_6e04_9c52);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let _ = AppliedLayout::from_json(&text);
    }
}

#[test]
fn fuzz_fstab_inputs_never_panics() {
    let seeds: &[&[u8]] = &[
        b"/dev/vda3",
        b"UUID=1234-ABCD",
        b"/",
        b"/boot/efi",
        b"Asia/Karachi",
        b"en_GB.UTF-8",
    ];
    let mut rng = Rng(0x2b8e_41d0_6f93_5a17);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let s = text.trim();
        // Feed mutated strings into every string-taking fstab
        // / plan entry point; all must return, never panic.
        let _ = entry_for(s, Some(s), "/", Filesystem::Ext4);
        let _ = entry_for(s, None, s, Filesystem::Btrfs);
        let _ = swap_entry(s, Some(s));
        let _ = validate_timezone(s);
        let _ = validate_locale(s);
        // And a two-entry render (validation runs inside).
        let entries = vec![
            entry_for("vda3", Some("1111"), "/", Filesystem::Ext4).unwrap(),
            entry_for(s, None, "/boot", Filesystem::Ext4)
                .unwrap_or_else(|_| entry_for("vda2", None, "/boot", Filesystem::Ext4).unwrap()),
        ];
        let _ = generate_fstab(&entries);
    }
}

#[test]
fn fuzz_grub_cfg_never_panics_and_never_injects() {
    // Phase 9 M4: the grub.cfg generator takes operator/foreign
    // strings (cmdline from /etc/dracos/cmdline, kernel names,
    // detected OS names + EFI paths). A mutated input must never
    // panic, and a generated config must never smuggle a second
    // GRUB command in: every output line must be one of the
    // shapes the generator itself writes.
    let layout = AppliedLayout {
        disk: "vda".to_string(),
        table_kind: TableKind::Gpt,
        sector_size: 512,
        total_sectors: 16_777_216,
        target_root: std::path::PathBuf::from("/mnt/x"),
        dry_run: false,
        partitions: vec![
            AppliedPartition {
                spec: PartitionSpec {
                    mountpoint: Some("/boot/efi".to_string()),
                    fs: Filesystem::Fat32,
                    size_mib: None,
                    encrypted: false,
                    label: None,
                },
                device: "/dev/vda1".to_string(),
                raw_device: "/dev/vda1".to_string(),
                uuid: Some("ABCD-1234".to_string()),
                luks_uuid: None,
                part_uuid: None,
                first_lba: 2048,
                last_lba: 4096,
            },
            AppliedPartition {
                spec: PartitionSpec {
                    mountpoint: Some("/".to_string()),
                    fs: Filesystem::Ext4,
                    size_mib: None,
                    encrypted: false,
                    label: None,
                },
                device: "/dev/vda2".to_string(),
                raw_device: "/dev/vda2".to_string(),
                uuid: Some("ROOT-UUID".to_string()),
                luks_uuid: None,
                part_uuid: None,
                first_lba: 4096,
                last_lba: 8192,
            },
        ],
    };
    let seeds: &[&[u8]] = &[
        b"root=UUID=ROOT-UUID ro",
        b"root=UUID=ROOT-UUID ro\nset default=9",
        b"root=UUID=X ro # comment",
        b"vmlinuz-6.18.65-dracos",
        b"Windows",
        b"EFI/Microsoft/Boot/bootmgfw.efi",
        b"a'b\nc",
        b"",
    ];
    let mut rng = Rng(0x6d1e_83b4_2a05_7f19);
    for _ in 0..2000 {
        let cmd_seed = seeds[rng.below(seeds.len())];
        let kern_seed = seeds[rng.below(seeds.len())];
        let name_seed = seeds[rng.below(seeds.len())];
        let ev_seed = seeds[rng.below(seeds.len())];
        let cmdline = String::from_utf8_lossy(&mutate(&mut rng, cmd_seed)).into_owned();
        let kernel = String::from_utf8_lossy(&mutate(&mut rng, kern_seed)).into_owned();
        let name = String::from_utf8_lossy(&mutate(&mut rng, name_seed)).into_owned();
        let evidence = String::from_utf8_lossy(&mutate(&mut rng, ev_seed)).into_owned();
        let files = KernelFiles {
            kernel,
            initrd: None,
        };
        let other = DetectedOs {
            partition: "vda1".to_string(),
            kind: OsKind::Windows,
            name,
            version: None,
            evidence: vec![evidence],
        };
        let Ok(generated) = generate_grub_cfg(&cmdline, &files, &layout, &[other], 5) else {
            continue;
        };
        for line in generated.text.lines() {
            let ok = line.is_empty()
                || line.starts_with('#')
                || line.starts_with("set timeout=")
                || line == "set default=0"
                || line.starts_with("menuentry '")
                || line.starts_with("    search --no-floppy")
                || line.starts_with("    linux ")
                || line.starts_with("    initrd ")
                || line.starts_with("    chainloader ")
                || line == "}";
            assert!(
                ok,
                "injected line in grub.cfg: {line:?}\n{}",
                generated.text
            );
        }
        // Exactly one linux line (the dracOS entry) and no
        // second `set default`.
        assert_eq!(
            generated
                .text
                .lines()
                .filter(|l| l.starts_with("    linux "))
                .count(),
            1
        );
        assert_eq!(
            generated
                .text
                .lines()
                .filter(|l| l.starts_with("set default="))
                .count(),
            1
        );
    }
}
