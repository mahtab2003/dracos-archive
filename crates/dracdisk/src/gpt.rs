//! GPT (GUID Partition Table) parsing — UEFI spec §5.3.
//!
//! Read-only: the parser takes a `Read + Seek` source (a block device or
//! an image file) and never writes. It verifies the header CRC32 and the
//! partition-entry-array CRC32, so a corrupt table is reported, not
//! trusted.
//!
//! GPT GUIDs are stored mixed-endian: the first three components are
//! little-endian, the last two are big-endian. [`guid_to_string`] decodes
//! that into the canonical `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX` form;
//! [`guid_from_string`] is the inverse (used by tests to build tables).

use crate::crc32::crc32;
use std::io::{Read, Seek, SeekFrom};

/// GPT signature at the start of LBA 1.
pub const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";

/// Minimum header size the spec allows.
pub const GPT_MIN_HEADER_SIZE: u32 = 92;

/// A parsed GPT header (LBA 1).
#[derive(Debug, Clone)]
pub struct GptHeader {
    pub revision: u32,
    pub header_size: u32,
    pub my_lba: u64,
    pub alternate_lba: u64,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    /// Disk GUID in raw stored (mixed-endian) bytes.
    pub disk_guid: [u8; 16],
    pub entries_lba: u64,
    pub entries_count: u32,
    pub entry_size: u32,
}

/// One GPT partition entry.
#[derive(Debug, Clone)]
pub struct GptEntry {
    /// Partition-type GUID in raw stored (mixed-endian) bytes.
    pub type_guid: [u8; 16],
    /// Unique partition GUID in raw stored (mixed-endian) bytes.
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    /// UTF-16LE name, decoded (lossy) to a Rust string.
    pub name: String,
}

impl GptEntry {
    /// Size in sectors, inclusive of both end LBAs.
    pub fn sectors(&self) -> u64 {
        self.last_lba.saturating_sub(self.first_lba) + 1
    }

    /// Human name for a well-known partition-type GUID, if any.
    pub fn type_name(&self) -> Option<&'static str> {
        type_name_for_guid(&self.type_guid)
    }
}

/// A fully parsed GPT: header plus its non-empty entries.
#[derive(Debug, Clone)]
pub struct GptTable {
    pub header: GptHeader,
    pub entries: Vec<GptEntry>,
}

/// Decode a stored (mixed-endian) GUID to its canonical string form.
pub fn guid_to_string(b: &[u8; 16]) -> String {
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-\
         {:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[3],
        b[2],
        b[1],
        b[0],
        b[5],
        b[4],
        b[7],
        b[6],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Encode a canonical GUID string to stored (mixed-endian) bytes.
/// Returns `None` on a malformed string. Used by tests to build tables;
/// the parser itself never needs it.
pub fn guid_from_string(s: &str) -> Option<[u8; 16]> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut raw = [0u8; 16];
    for i in 0..16 {
        raw[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    // Stored order is mixed-endian: reverse the first three components.
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&[raw[3], raw[2], raw[1], raw[0]]);
    out[4..6].copy_from_slice(&[raw[5], raw[4]]);
    out[6..8].copy_from_slice(&[raw[7], raw[6]]);
    out[8..16].copy_from_slice(&raw[8..16]);
    Some(out)
}

/// Well-known GPT partition-type GUIDs (canonical string form).
pub fn type_name_for_guid(guid: &[u8; 16]) -> Option<&'static str> {
    match guid_to_string(guid).as_str() {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => Some("EFI System"),
        "024DEE41-33E7-11D3-9D69-0008C781F39F" => Some("MBR partition scheme"),
        "21686148-6449-6E6F-744E-656564454649" => Some("BIOS boot"),
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => Some("Microsoft basic data"),
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => Some("Microsoft reserved"),
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => Some("Linux filesystem"),
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => Some("Linux swap"),
        "933AC7E1-2EB4-4F13-B844-0E14E2AEF915" => Some("Linux /home"),
        "3B8F8425-20E0-4F3B-907F-1A25A76F98E8" => Some("Linux /srv"),
        "4D21B016-B534-45C2-A9FB-5C16E091E2D8" => Some("Linux /var"),
        "7EC6F557-3BC5-4ACA-B293-1F06857D7BC8" => Some("Linux /tmp"),
        "CA7D7CCB-63ED-4C53-861C-1742536059CC" => Some("Linux LUKS"),
        "A19D880F-05FC-4D3B-A006-743F0F84911E" => Some("Linux RAID"),
        "E6D6D379-F507-44C2-A23C-238F2A3DF928" => Some("Linux LVM"),
        _ => None,
    }
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Parse a GPT from `reader`, whose first byte is LBA 0.
/// `sector_size` is the logical sector size in bytes (512 for QEMU
/// virtio-blk and for image files; pass the value from
/// `/sys/block/<dev>/queue/logical_block_size` for real disks).
///
/// The caller must already have established that sector 0 is a protective
/// MBR (see [`crate::mbr`]); this function starts at LBA 1.
pub fn parse_gpt<R: Read + Seek>(reader: &mut R, sector_size: u64) -> Result<GptTable, String> {
    if sector_size == 0 || sector_size > 1 << 20 {
        return Err(format!("implausible sector size {sector_size}"));
    }
    // --- Header at LBA 1 ---
    reader
        .seek(SeekFrom::Start(sector_size))
        .map_err(|e| format!("seek to GPT header: {e}"))?;
    let mut header_buf = vec![0u8; sector_size as usize];
    reader
        .read_exact(&mut header_buf)
        .map_err(|e| format!("read GPT header: {e}"))?;
    if &header_buf[0..8] != GPT_SIGNATURE {
        return Err("no GPT signature at LBA 1".to_string());
    }
    let header_size = u32le(&header_buf[12..16]);
    if header_size < GPT_MIN_HEADER_SIZE || u64::from(header_size) > sector_size {
        return Err(format!("implausible GPT header size {header_size}"));
    }
    let stored_crc = u32le(&header_buf[16..20]);
    let mut crc_buf = header_buf[0..header_size as usize].to_vec();
    crc_buf[16..20].copy_from_slice(&[0, 0, 0, 0]);
    if crc32(&crc_buf) != stored_crc {
        return Err(format!(
            "GPT header CRC32 mismatch: stored {stored_crc:#010x}, computed {:#010x}",
            crc32(&crc_buf)
        ));
    }
    let header = GptHeader {
        revision: u32le(&header_buf[8..12]),
        header_size,
        my_lba: u64le(&header_buf[24..32]),
        alternate_lba: u64le(&header_buf[32..40]),
        first_usable_lba: u64le(&header_buf[40..48]),
        last_usable_lba: u64le(&header_buf[48..56]),
        disk_guid: header_buf[56..72].try_into().unwrap(),
        entries_lba: u64le(&header_buf[72..80]),
        entries_count: u32le(&header_buf[80..84]),
        entry_size: u32le(&header_buf[84..88]),
    };
    if header.entry_size < 128 {
        return Err(format!("implausible GPT entry size {}", header.entry_size));
    }
    if header.entries_count == 0 || header.entries_count > 1024 {
        return Err(format!(
            "implausible GPT entry count {}",
            header.entries_count
        ));
    }
    // --- Entry array ---
    let entries_bytes = u64::from(header.entries_count) * u64::from(header.entry_size);
    let entries_offset = header
        .entries_lba
        .checked_mul(sector_size)
        .ok_or("GPT entries LBA overflows")?;
    reader
        .seek(SeekFrom::Start(entries_offset))
        .map_err(|e| format!("seek to GPT entries: {e}"))?;
    let mut entries_buf = vec![0u8; entries_bytes as usize];
    reader
        .read_exact(&mut entries_buf)
        .map_err(|e| format!("read GPT entries: {e}"))?;
    let stored_entries_crc = u32le(&header_buf[88..92]);
    if crc32(&entries_buf) != stored_entries_crc {
        return Err(format!(
            "GPT entries CRC32 mismatch: stored {stored_entries_crc:#010x}, computed {:#010x}",
            crc32(&entries_buf)
        ));
    }
    // --- Entries ---
    let mut entries = Vec::new();
    for i in 0..header.entries_count as usize {
        let off = i * header.entry_size as usize;
        let raw = &entries_buf[off..off + header.entry_size as usize];
        let type_guid: [u8; 16] = raw[0..16].try_into().unwrap();
        if type_guid == [0u8; 16] {
            continue; // unused entry
        }
        let first_lba = u64le(&raw[32..40]);
        let last_lba = u64le(&raw[40..48]);
        if first_lba > last_lba {
            return Err(format!(
                "GPT entry {i}: first LBA {first_lba} > last LBA {last_lba}"
            ));
        }
        let name_units: Vec<u16> = raw[56..128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        entries.push(GptEntry {
            type_guid,
            unique_guid: raw[16..32].try_into().unwrap(),
            first_lba,
            last_lba,
            attributes: u64le(&raw[48..56]),
            name: String::from_utf16_lossy(&name_units),
        });
    }
    Ok(GptTable { header, entries })
}
