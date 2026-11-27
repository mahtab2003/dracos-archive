//! Phase 9 M2 — byte-level verification of the GPT/MBR writers
//! against the reference tools (`sgdisk` for GPT, `sfdisk` for
//! MBR).
//!
//! The writer output must be byte-identical to what the reference
//! tool produces for the same GUIDs, names, types and LBAs —
//! otherwise a disk our installer writes would differ from one
//! any other tool writes, and firmware/tools could disagree about
//! it. When a reference tool is not installed (this dev VM has
//! neither), the comparison is skipped with a note — the VPS
//! toolchain is the arbiter and has both.
//!
//! Run: `cargo test -p dracdisk --release --test gpt_write_tests`

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Command;

use dracdisk::gpt::{
    guid_from_string, linux_fs_type_guid, linux_swap_type_guid, write_gpt, GptWriteEntry,
};
use dracdisk::mbr::{build_mbr_sector_with_id, MbrWriteEntry};

fn tool_present(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn scratch_dir(name: &str) -> PathBuf {
    // One directory per test: cargo runs the tests in this file in
    // parallel threads of one process, so the process id alone is
    // NOT unique — both tests used to share `ours.img` in one
    // directory and read each other's image (M2 verify run 2:
    // the MBR test saw the GPT test's 64 MiB file and failed
    // "image sizes differ"; the GPT test's remove_dir_all could
    // also delete the MBR test's files mid-run).
    let dir =
        std::env::temp_dir().join(format!("dracdisk-gpt-write-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn read_range(path: &PathBuf, offset: u64, len: usize) -> Vec<u8> {
    // Read one byte range, never the whole image: the MBR test
    // image is 4 GiB (sparse) and the VPS has 956 MB RAM — a
    // whole-file read is an OOM kill (the M2 verify run 1 hit
    // exactly that: SIGKILL in gpt_write_tests).
    let mut f = File::open(path).unwrap();
    f.seek(SeekFrom::Start(offset)).unwrap();
    let mut data = vec![0u8; len];
    f.read_exact(&mut data).unwrap();
    data
}

/// First differing byte offsets between two files (at most `n`),
/// with the values on each side — so a mismatch names the exact
/// field to fix in the writer.
fn first_diffs(a: &[u8], b: &[u8], n: usize) -> Vec<(usize, u8, u8)> {
    let mut out = Vec::new();
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            out.push((i, *x, *y));
            if out.len() >= n {
                break;
            }
        }
    }
    if a.len() != b.len() {
        out.push((a.len().min(b.len()), 0, 0));
    }
    out
}

const DISK_GUID: &str = "11111111-2222-3333-4444-555555555555";
const P1_GUID: &str = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";
const P2_GUID: &str = "BBBBBBBB-CCCC-DDDD-EEEE-FFFFFFFFFFFF";
const P3_GUID: &str = "CCCCCCCC-DDDD-EEEE-FFFF-000000000000";

/// Build the same 3-partition table both ways on a 64 MiB image:
/// EFI 2048..8191, swap 8192..16383, root 16384..131038.
fn our_gpt_image(path: &PathBuf) {
    let total_sectors = 131072u64;
    let f = File::create(path).unwrap();
    f.set_len(total_sectors * 512).unwrap();
    let mut f = f;
    let entries = vec![
        GptWriteEntry {
            type_guid: dracdisk::gpt::efi_system_type_guid(),
            unique_guid: guid_from_string(P1_GUID).unwrap(),
            first_lba: 2048,
            last_lba: 8191,
            attributes: 0,
            name: "EFI".to_string(),
        },
        GptWriteEntry {
            type_guid: linux_swap_type_guid(),
            unique_guid: guid_from_string(P2_GUID).unwrap(),
            first_lba: 8192,
            last_lba: 16383,
            attributes: 0,
            name: "dracos-swap".to_string(),
        },
        GptWriteEntry {
            type_guid: linux_fs_type_guid(),
            unique_guid: guid_from_string(P3_GUID).unwrap(),
            first_lba: 16384,
            last_lba: 131038,
            attributes: 0,
            name: "dracos-root".to_string(),
        },
    ];
    write_gpt(
        &mut f,
        512,
        total_sectors,
        guid_from_string(DISK_GUID).unwrap(),
        &entries,
    )
    .unwrap();
}

fn sgdisk_gpt_image(path: &PathBuf) {
    let f = File::create(path).unwrap();
    f.set_len(131072 * 512).unwrap();
    drop(f);
    let status = Command::new("sgdisk")
        .args([
            "--clear",
            &format!("--disk-guid={DISK_GUID}"),
            "--new=1:2048:8191",
            "--typecode=1:C12A7328-F81F-11D2-BA4B-00A0C93EC93B",
            "--change-name=1:EFI",
            &format!("--partition-guid=1:{P1_GUID}"),
            "--new=2:8192:16383",
            "--typecode=2:0657FD6D-A4AB-43C4-84E5-0933C84B4F4F",
            "--change-name=2:dracos-swap",
            &format!("--partition-guid=2:{P2_GUID}"),
            "--new=3:16384:131038",
            "--typecode=3:0FC63DAF-8483-4772-8E79-3D69D8477DE4",
            "--change-name=3:dracos-root",
            &format!("--partition-guid=3:{P3_GUID}"),
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "sgdisk failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

#[test]
fn gpt_writer_matches_sgdisk_byte_for_byte() {
    if !tool_present("sgdisk") {
        eprintln!("SKIP: sgdisk is not installed (VPS is the arbiter)");
        return;
    }
    let dir = scratch_dir("gpt");
    let ours = dir.join("ours.img");
    let theirs = dir.join("sgdisk.img");
    our_gpt_image(&ours);
    sgdisk_gpt_image(&theirs);
    let len_a = std::fs::metadata(&ours).unwrap().len();
    let len_b = std::fs::metadata(&theirs).unwrap().len();
    assert_eq!(len_a, len_b, "image sizes differ");
    // Only the table sectors can differ: the primary table (the
    // first 34 sectors) and the backup table (the last 33); the
    // middle is zeroes in both (sparse images).
    let total_sectors = 131072u64;
    let mut diffs = first_diffs(
        &read_range(&ours, 0, 34 * 512),
        &read_range(&theirs, 0, 34 * 512),
        20,
    );
    if diffs.is_empty() {
        let backup_off = (total_sectors - 33) * 512;
        diffs = first_diffs(
            &read_range(&ours, backup_off, 33 * 512),
            &read_range(&theirs, backup_off, 33 * 512),
            20,
        )
        .into_iter()
        .map(|(off, a, b)| (off + backup_off as usize, a, b))
        .collect();
    }
    assert!(
        diffs.is_empty(),
        "GPT bytes differ from sgdisk at {} offsets (offset, ours, sgdisk): {diffs:?}",
        diffs.len()
    );
    // And sgdisk itself must accept our table.
    let verify = Command::new("sgdisk")
        .args(["--verify", ours.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "sgdisk --verify rejects our GPT: {}",
        String::from_utf8_lossy(&verify.stdout)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn our_mbr_image(path: &PathBuf) {
    let sector = build_mbr_sector_with_id(
        &[
            MbrWriteEntry {
                bootable: true,
                part_type: 0x83,
                first_lba: 2048,
                sectors: 1_048_576,
            },
            MbrWriteEntry {
                bootable: false,
                part_type: 0x82,
                first_lba: 1_050_624,
                sectors: 2_097_152,
            },
        ],
        0x12345678,
    )
    .unwrap();
    let mut f = File::create(path).unwrap();
    f.set_len(4 * 1024 * 1024 * 1024).unwrap();
    f.seek(SeekFrom::Start(0)).unwrap();
    f.write_all(&sector).unwrap();
}

fn sfdisk_mbr_image(path: &PathBuf) {
    let f = File::create(path).unwrap();
    f.set_len(4 * 1024 * 1024 * 1024).unwrap();
    drop(f);
    let mut child = Command::new("sfdisk")
        .arg(path.to_str().unwrap())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Partition lines are positional (no device names — the target
    // is an image file, not a device node).
    let script = "label: dos\nlabel-id: 0x12345678\nunit: sectors\n\n\
        start=2048, size=1048576, type=83, bootable\n\
        start=1050624, size=2097152, type=82\n";
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "sfdisk failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn mbr_writer_matches_sfdisk() {
    if !tool_present("sfdisk") {
        eprintln!("SKIP: sfdisk is not installed (VPS is the arbiter)");
        return;
    }
    let dir = scratch_dir("mbr");
    let ours = dir.join("ours.img");
    let theirs = dir.join("sfdisk.img");
    our_mbr_image(&ours);
    sfdisk_mbr_image(&theirs);
    let len_a = std::fs::metadata(&ours).unwrap().len();
    let len_b = std::fs::metadata(&theirs).unwrap().len();
    assert_eq!(len_a, len_b, "image sizes differ");
    // Only sector 0 carries the table (the rest is zeroes in
    // both); compare that sector only — never read the 4 GiB
    // sparse images whole (OOM on the 956 MB VPS).
    let diffs = first_diffs(&read_range(&ours, 0, 512), &read_range(&theirs, 0, 512), 20);
    assert!(
        diffs.is_empty(),
        "MBR bytes differ from sfdisk at {} offsets (offset, ours, sfdisk): {diffs:?}",
        diffs.len()
    );
    // sfdisk must also accept our table.
    let verify = Command::new("sfdisk")
        .args(["--verify", ours.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "sfdisk --verify rejects our MBR: {}",
        String::from_utf8_lossy(&verify.stdout)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
