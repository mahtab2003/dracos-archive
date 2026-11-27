//! dracdisk — dracOS disk tool (Phase 4, M2: inspection, read-only).
//!
//! Parses MBR and GPT partition tables (with CRC32 verification for GPT),
//! lists block devices from sysfs, and parses `/proc/mounts` and
//! `/proc/filesystems`. No external crates; no writes to any disk — every
//! operation here only reads.
//!
//! Design note: dracdisk parses tables and drives the kernel/userspace
//! tools; it never implements a filesystem or LUKS crypto itself. The
//! destructive subcommands (M3+) get a safety guard: refuse mounted
//! filesystems and paths outside `/dev` in the guest.

pub mod crc32;
pub mod gpt;
pub mod json;
pub mod luks;
pub mod mbr;
pub mod mounts;
pub mod ops;
pub mod quota;
pub mod sha256;
pub mod snapshot;
pub mod sysfs;
pub mod tui;
pub mod zram;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Default logical sector size in bytes (QEMU virtio-blk, image files).
pub const DEFAULT_SECTOR_SIZE: u64 = 512;

/// A detected partition table.
#[derive(Debug)]
pub enum PartitionTable {
    Mbr(mbr::MbrTable),
    Gpt(gpt::GptTable),
}

/// Detect and parse the partition table of a device or image file at
/// `path`, read-only. `sector_size` is the logical sector size in bytes.
///
/// Reads sector 0: a bad MBR signature is an error; a protective MBR
/// (type `0xEE`) means GPT, parsed from LBA 1 with CRC32 verification.
pub fn detect_table(path: &Path, sector_size: u64) -> Result<PartitionTable, String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut sector0 = vec![0u8; sector_size as usize];
    file.read_exact(&mut sector0)
        .map_err(|e| format!("read sector 0 of {}: {e}", path.display()))?;
    let mbr_table = mbr::parse_mbr(&sector0)?;
    if mbr_table.is_protective() {
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("rewind {}: {e}", path.display()))?;
        let gpt_table = gpt::parse_gpt(&mut file, sector_size)?;
        return Ok(PartitionTable::Gpt(gpt_table));
    }
    Ok(PartitionTable::Mbr(mbr_table))
}

/// Format a byte count like GNU `ls -h` / `df -h`: `512`, `1.5K`, `10.0G`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes}")
    } else if value >= 100.0 {
        format!("{value:.0}{}", UNITS[unit])
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}
