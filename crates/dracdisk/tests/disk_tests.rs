//! dracdisk M2 host tests — crafted image files only, never a host disk.
//! Every path the tests touch must be a file under `/tmp` (enforced by
//! [`assert_under_tmp`]); the library itself only ever opens paths
//! read-only.

use dracdisk::crc32::crc32;
use dracdisk::gpt::{guid_from_string, guid_to_string, parse_gpt};
use dracdisk::mbr::{parse_mbr, MBR_TYPE_GPT_PROTECTIVE};
use dracdisk::mounts::{parse_filesystems, parse_mounts, read_filesystems, read_mounts};
use dracdisk::sysfs::list_block_devices;
use dracdisk::{detect_table, human_size, PartitionTable};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Scratch dir for this test process. Deleted on drop.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("dracdisk-test-{}-{tag}", std::process::id()));
        assert_under_tmp(&dir);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        let p = self.dir.join(rel);
        assert_under_tmp(&p);
        p
    }

    fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.path(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, data).unwrap();
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The test harness never touches a path outside /tmp.
fn assert_under_tmp(p: &Path) {
    assert!(
        p.starts_with("/tmp"),
        "test path outside /tmp: {}",
        p.display()
    );
}

/// Slow bit-by-bit CRC-32 reference (no table) — cross-checks the
/// table-driven implementation independently of it.
fn crc32_reference(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

#[test]
fn crc32_known_vector_and_reference_agree() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
    assert_eq!(crc32(b"123456789"), crc32_reference(b"123456789"));
    let data: Vec<u8> = (0..=255u8).cycle().take(4097).collect();
    assert_eq!(crc32(&data), crc32_reference(&data));
}

#[test]
fn guid_round_trip() {
    let canonical = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
    let stored = guid_from_string(canonical).unwrap();
    assert_eq!(guid_to_string(&stored), canonical);
    assert!(guid_from_string("not-a-guid").is_none());
    assert!(guid_from_string("0FC63DAF-8483-4772-8E79-3D69D8477DE").is_none());
}

/// Build a 1 MiB GPT disk image in memory: protective MBR, header,
/// 128 entries (2 used: "rootfs" Linux fs, "home" Linux /home).
fn build_gpt_image() -> Vec<u8> {
    let total_sectors: u64 = 2048;
    let mut img = vec![0u8; (total_sectors * 512) as usize];
    // --- Protective MBR (sector 0) ---
    img[446] = 0x00; // not bootable
    img[450] = MBR_TYPE_GPT_PROTECTIVE;
    img[454..458].copy_from_slice(&1u32.to_le_bytes());
    img[458..462].copy_from_slice(&(total_sectors as u32 - 1).to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;
    // --- Entry array (LBA 2, 128 × 128 bytes) ---
    let mut entries = vec![0u8; 128 * 128];
    let put_entry =
        |entries: &mut Vec<u8>, idx: usize, type_guid: &str, name: &str, first: u64, last: u64| {
            let off = idx * 128;
            entries[off..off + 16].copy_from_slice(&guid_from_string(type_guid).unwrap());
            entries[off + 16..off + 32].copy_from_slice(
                &guid_from_string("11111111-2222-3333-4444-555555555555").unwrap(),
            );
            entries[off + 32..off + 40].copy_from_slice(&first.to_le_bytes());
            entries[off + 40..off + 48].copy_from_slice(&last.to_le_bytes());
            for (i, unit) in name.encode_utf16().enumerate() {
                entries[off + 56 + i * 2..off + 58 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
        };
    put_entry(
        &mut entries,
        0,
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4",
        "rootfs",
        34,
        1023,
    );
    put_entry(
        &mut entries,
        1,
        "933AC7E1-2EB4-4F13-B844-0E14E2AEF915",
        "home",
        1024,
        2014,
    );
    let entries_crc = crc32(&entries);
    img[1024..1024 + entries.len()].copy_from_slice(&entries);
    // --- Header (LBA 1) ---
    let mut header = vec![0u8; 512];
    header[0..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(total_sectors - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(total_sectors - 34).to_le_bytes());
    header[56..72]
        .copy_from_slice(&guid_from_string("A0B1C2D3-E4F5-4678-89AB-CDEF01234567").unwrap());
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&128u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&header[0..92]);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    img[512..1024].copy_from_slice(&header);
    img
}

#[test]
fn gpt_parses_crafted_image() {
    let img = build_gpt_image();
    let mut cur = Cursor::new(img);
    let table = parse_gpt(&mut cur, 512).expect("crafted GPT must parse");
    assert_eq!(
        guid_to_string(&table.header.disk_guid),
        "A0B1C2D3-E4F5-4678-89AB-CDEF01234567"
    );
    assert_eq!(table.header.entries_lba, 2);
    assert_eq!(table.header.entries_count, 128);
    assert_eq!(table.entries.len(), 2);
    let root = &table.entries[0];
    assert_eq!(root.name, "rootfs");
    assert_eq!(root.first_lba, 34);
    assert_eq!(root.last_lba, 1023);
    assert_eq!(root.sectors(), 990);
    assert_eq!(root.type_name(), Some("Linux filesystem"));
    let home = &table.entries[1];
    assert_eq!(home.name, "home");
    assert_eq!(home.type_name(), Some("Linux /home"));
}

#[test]
fn gpt_rejects_corruption() {
    // Bad header signature.
    let mut img = build_gpt_image();
    img[512] = b'X';
    assert!(parse_gpt(&mut Cursor::new(img), 512).is_err());

    // Bad header CRC (flip a byte the CRC covers, outside the CRC field).
    let mut img = build_gpt_image();
    img[512 + 40] ^= 0x01;
    assert!(parse_gpt(&mut Cursor::new(img), 512)
        .unwrap_err()
        .contains("header CRC32"));

    // Bad entries CRC (flip a byte inside an entry name).
    let mut img = build_gpt_image();
    img[1024 + 56] ^= 0x01;
    assert!(parse_gpt(&mut Cursor::new(img), 512)
        .unwrap_err()
        .contains("entries CRC32"));

    // Truncated image (entries cut off).
    let img = build_gpt_image();
    let truncated = img[..1500].to_vec();
    assert!(parse_gpt(&mut Cursor::new(truncated), 512).is_err());
}

#[test]
fn mbr_parses_crafted_sector() {
    let mut sector = [0u8; 512];
    sector[510] = 0x55;
    sector[511] = 0xAA;
    // Entry 0: bootable Linux, LBA 2048, 1,048,576 sectors.
    sector[446] = 0x80;
    sector[450] = 0x83;
    sector[454..458].copy_from_slice(&2048u32.to_le_bytes());
    sector[458..462].copy_from_slice(&1_048_576u32.to_le_bytes());
    // Entry 1: Linux swap, LBA 1,050,624, 524,288 sectors.
    sector[462 + 4] = 0x82;
    sector[462 + 8..462 + 12].copy_from_slice(&1_050_624u32.to_le_bytes());
    sector[462 + 12..462 + 16].copy_from_slice(&524_288u32.to_le_bytes());
    let table = parse_mbr(&sector).unwrap();
    assert!(!table.is_protective());
    assert_eq!(table.entries.len(), 2);
    assert!(table.entries[0].bootable);
    assert_eq!(table.entries[0].type_name(), Some("Linux"));
    assert_eq!(table.entries[0].first_lba, 2048);
    assert_eq!(table.entries[1].type_name(), Some("Linux swap"));

    // Bad signature.
    sector[510] = 0x00;
    assert!(parse_mbr(&sector).is_err());

    // Protective MBR detection.
    let mut sector = [0u8; 512];
    sector[510] = 0x55;
    sector[511] = 0xAA;
    sector[450] = MBR_TYPE_GPT_PROTECTIVE;
    sector[454..458].copy_from_slice(&1u32.to_le_bytes());
    let table = parse_mbr(&sector).unwrap();
    assert!(table.is_protective());
}

#[test]
fn detect_table_routes_mbr_and_gpt() {
    let scratch = Scratch::new("detect");
    let gpt_path = scratch.write("gpt.img", &build_gpt_image());
    match detect_table(&gpt_path, 512).unwrap() {
        PartitionTable::Gpt(t) => assert_eq!(t.entries.len(), 2),
        other => panic!("expected GPT, got {other:?}"),
    }
    let mut sector = [0u8; 512];
    sector[510] = 0x55;
    sector[511] = 0xAA;
    sector[450] = 0x83;
    sector[454..458].copy_from_slice(&2048u32.to_le_bytes());
    sector[458..462].copy_from_slice(&100u32.to_le_bytes());
    let mbr_path = scratch.write("mbr.img", &sector);
    match detect_table(&mbr_path, 512).unwrap() {
        PartitionTable::Mbr(t) => assert_eq!(t.entries.len(), 1),
        other => panic!("expected MBR, got {other:?}"),
    }
    // Empty file: read error, not a silent empty table.
    let empty = scratch.write("empty.img", &[]);
    assert!(detect_table(&empty, 512).is_err());
}

#[test]
fn sysfs_lists_fabricated_tree() {
    let scratch = Scratch::new("sysfs");
    let sys = scratch.path("sys");
    let vda = sys.join("block/vda");
    fs::create_dir_all(vda.join("queue")).unwrap();
    fs::create_dir_all(vda.join("device")).unwrap();
    fs::write(vda.join("size"), "20971520\n").unwrap();
    fs::write(vda.join("dev"), "253:0\n").unwrap();
    fs::write(vda.join("queue/rotational"), "0\n").unwrap();
    fs::write(vda.join("removable"), "0\n").unwrap();
    fs::write(vda.join("device/model"), "QEMU HARDDISK   \n").unwrap();
    for (name, start, size) in [("vda1", 2048, 1_048_576), ("vda2", 1_050_624, 524_288)] {
        let p = vda.join(name);
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("partition"), "1\n").unwrap();
        fs::write(p.join("start"), format!("{start}\n")).unwrap();
        fs::write(p.join("size"), format!("{size}\n")).unwrap();
        fs::write(p.join("dev"), "253:1\n").unwrap();
    }
    let loop0 = sys.join("block/loop0");
    fs::create_dir_all(loop0.join("queue")).unwrap();
    fs::write(loop0.join("size"), "0\n").unwrap();
    fs::write(loop0.join("dev"), "7:0\n").unwrap();
    fs::write(loop0.join("queue/rotational"), "1\n").unwrap();
    fs::write(loop0.join("removable"), "0\n").unwrap();

    let devices = list_block_devices(&sys).unwrap();
    assert_eq!(devices.len(), 2);
    let vda_dev = devices.iter().find(|d| d.name == "vda").unwrap();
    assert_eq!(vda_dev.size_bytes(), 20971520 * 512);
    assert_eq!(vda_dev.rotational, Some(false));
    assert_eq!(vda_dev.model.as_deref(), Some("QEMU HARDDISK"));
    assert_eq!(vda_dev.partitions.len(), 2);
    assert_eq!(vda_dev.partitions[0].name, "vda1");
    assert_eq!(vda_dev.partitions[0].start_sector, 2048);
    assert_eq!(vda_dev.partitions[1].name, "vda2");
}

#[test]
fn mounts_and_filesystems_parse() {
    assert_eq!(
        parse_mounts("/dev/vda1 / ext4 rw,relatime 0 1\n/dev/vda2 /media/my\\040disk vfat rw 0 0\nproc /proc proc rw,nosuid 0 0\n"),
        vec![
            dracdisk::mounts::Mount {
                device: "/dev/vda1".into(),
                mountpoint: "/".into(),
                fstype: "ext4".into(),
                options: "rw,relatime".into(),
            },
            dracdisk::mounts::Mount {
                device: "/dev/vda2".into(),
                mountpoint: "/media/my disk".into(),
                fstype: "vfat".into(),
                options: "rw".into(),
            },
            dracdisk::mounts::Mount {
                device: "proc".into(),
                mountpoint: "/proc".into(),
                fstype: "proc".into(),
                options: "rw,nosuid".into(),
            },
        ]
    );
    // Malformed lines are skipped.
    assert_eq!(parse_mounts("garbage\n/dev/sda1 / ext4 rw 0 1\n").len(), 1);
    assert_eq!(
        parse_filesystems("nodev\tsysfs\nnodev\tproc\n\text4\n\tvfat\n"),
        vec![
            dracdisk::mounts::Filesystem {
                name: "sysfs".into(),
                nodev: true
            },
            dracdisk::mounts::Filesystem {
                name: "proc".into(),
                nodev: true
            },
            dracdisk::mounts::Filesystem {
                name: "ext4".into(),
                nodev: false
            },
            dracdisk::mounts::Filesystem {
                name: "vfat".into(),
                nodev: false
            },
        ]
    );
    // Reads go through the fabricated proc root too.
    let scratch = Scratch::new("proc");
    let proc = scratch.path("proc");
    fs::create_dir_all(&proc).unwrap();
    fs::write(proc.join("mounts"), "/dev/vda1 / ext4 rw 0 1\n").unwrap();
    fs::write(proc.join("filesystems"), "nodev\tsysfs\n\text4\n").unwrap();
    assert_eq!(read_mounts(&proc).unwrap().len(), 1);
    assert_eq!(read_filesystems(&proc).unwrap().len(), 2);
}

#[test]
fn human_size_formats() {
    assert_eq!(human_size(0), "0");
    assert_eq!(human_size(512), "512");
    assert_eq!(human_size(1024), "1.0K");
    assert_eq!(human_size(10 * 1024 * 1024), "10.0M");
    assert_eq!(human_size(20 * 1024 * 1024 * 1024), "20.0G");
}

fn run_cli(args: &[&str]) -> (String, String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_dracdisk"))
        .args(args)
        .output()
        .expect("run dracdisk binary");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

#[test]
fn cli_end_to_end_on_crafted_files() {
    let scratch = Scratch::new("cli");
    let gpt_path = scratch.write("gpt.img", &build_gpt_image());
    let (stdout, _, ok) = run_cli(&["partitions", gpt_path.to_str().unwrap()]);
    assert!(ok);
    assert!(stdout.contains("GPT partition table"));
    assert!(stdout.contains("rootfs"));
    assert!(stdout.contains("Linux filesystem"));
    assert!(stdout.contains("A0B1C2D3-E4F5-4678-89AB-CDEF01234567"));

    let sys = scratch.path("sys");
    let vda = sys.join("block/vda");
    fs::create_dir_all(vda.join("queue")).unwrap();
    fs::write(vda.join("size"), "20971520\n").unwrap();
    fs::write(vda.join("dev"), "253:0\n").unwrap();
    fs::write(vda.join("queue/rotational"), "0\n").unwrap();
    fs::write(vda.join("removable"), "0\n").unwrap();
    let (stdout, _, ok) = run_cli(&["list", "--sys-root", sys.to_str().unwrap()]);
    assert!(ok);
    assert!(stdout.contains("vda"));
    assert!(stdout.contains("10.0G"));

    // Unknown subcommand and missing file fail cleanly.
    let (_, stderr, ok) = run_cli(&["frobnicate"]);
    assert!(!ok);
    assert!(stderr.contains("unknown subcommand"));
    let (_, stderr, ok) = run_cli(&["partitions", "/tmp/dracdisk-test-no-such-file.img"]);
    assert!(!ok);
    assert!(stderr.contains("open"));
}
