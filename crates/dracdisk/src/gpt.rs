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

// --- Writing (Phase 9 M2) ---

/// Maximum GPT partition entries (the spec's conventional count;
/// `sgdisk` writes 128).
pub const GPT_MAX_ENTRIES: u32 = 128;
/// Bytes per GPT partition entry.
pub const GPT_ENTRY_SIZE: u32 = 128;
/// GPT header revision (`1.0`).
pub const GPT_REVISION_1_0: u32 = 0x0001_0000;

/// One partition to write into a GPT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptWriteEntry {
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    /// Partition name (UTF-16LE, at most 36 code units).
    pub name: String,
}

impl GptWriteEntry {
    /// Convert a parsed entry back to a write entry (used by the
    /// installer's "alongside" flow, which keeps the existing
    /// table's entries and appends new ones).
    pub fn from_parsed(e: &GptEntry) -> Self {
        GptWriteEntry {
            type_guid: e.type_guid,
            unique_guid: e.unique_guid,
            first_lba: e.first_lba,
            last_lba: e.last_lba,
            attributes: e.attributes,
            name: e.name.clone(),
        }
    }
}

/// Well-known GPT partition-type GUIDs (stored mixed-endian bytes),
/// for the installer to tag the partitions it creates.
pub fn efi_system_type_guid() -> [u8; 16] {
    guid_from_string("C12A7328-F81F-11D2-BA4B-00A0C93EC93B").unwrap()
}
pub fn linux_fs_type_guid() -> [u8; 16] {
    guid_from_string("0FC63DAF-8483-4772-8E79-3D69D8477DE4").unwrap()
}
pub fn linux_home_type_guid() -> [u8; 16] {
    guid_from_string("933AC7E1-2EB4-4F13-B844-0E14E2AEF915").unwrap()
}
pub fn linux_swap_type_guid() -> [u8; 16] {
    guid_from_string("0657FD6D-A4AB-43C4-84E5-0933C84B4F4F").unwrap()
}
pub fn linux_luks_type_guid() -> [u8; 16] {
    guid_from_string("CA7D7CCB-63ED-4C53-861C-1742536059CC").unwrap()
}
pub fn bios_boot_type_guid() -> [u8; 16] {
    guid_from_string("21686148-6449-6E6F-744E-656564454649").unwrap()
}

/// Sectors the 128-entry partition array occupies at a given
/// sector size (32 sectors at 512 bytes, 4 at 4096).
pub fn gpt_entries_sectors(sector_size: u64) -> u64 {
    let bytes = u64::from(GPT_MAX_ENTRIES) * u64::from(GPT_ENTRY_SIZE);
    bytes.div_ceil(sector_size)
}

/// First usable LBA: the entry array starts at LBA 2, so the first
/// usable sector follows it (34 at 512-byte sectors, 6 at 4096).
pub fn gpt_first_usable_lba(sector_size: u64) -> u64 {
    2 + gpt_entries_sectors(sector_size)
}

/// Last usable LBA: the backup array + header occupy the final
/// `entries_sectors + 1` sectors.
pub fn gpt_last_usable_lba(total_sectors: u64, sector_size: u64) -> u64 {
    total_sectors
        .saturating_sub(1 + gpt_entries_sectors(sector_size))
        .saturating_sub(1)
}

/// Generate a random GUID (version 4 shape: the version/variant
/// bits are set, the rest comes from `/dev/urandom`). Used for
/// the disk GUID and per-partition unique GUIDs at install time.
/// Tests pass fixed GUIDs instead, so their output is
/// deterministic and byte-comparable with `sgdisk`.
pub fn random_guid() -> Result<[u8; 16], String> {
    use std::io::Read;
    let mut f =
        std::fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    let mut b = [0u8; 16];
    f.read_exact(&mut b)
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    b[6] = (b[6] & 0x0F) | 0x40; // version 4
    b[8] = (b[8] & 0x3F) | 0x80; // variant 10xx
    Ok(b)
}

fn build_entry_array(entries: &[GptWriteEntry]) -> Result<Vec<u8>, String> {
    let array_bytes = (u64::from(GPT_MAX_ENTRIES) * u64::from(GPT_ENTRY_SIZE)) as usize;
    let mut array = vec![0u8; array_bytes];
    for (i, e) in entries.iter().enumerate() {
        let units: Vec<u16> = e.name.encode_utf16().collect();
        if units.len() > 36 {
            return Err(format!(
                "GPT partition name '{}' is {} UTF-16 units; the limit is 36",
                e.name,
                units.len()
            ));
        }
        let off = i * GPT_ENTRY_SIZE as usize;
        let raw = &mut array[off..off + GPT_ENTRY_SIZE as usize];
        raw[0..16].copy_from_slice(&e.type_guid);
        raw[16..32].copy_from_slice(&e.unique_guid);
        raw[32..40].copy_from_slice(&e.first_lba.to_le_bytes());
        raw[40..48].copy_from_slice(&e.last_lba.to_le_bytes());
        raw[48..56].copy_from_slice(&e.attributes.to_le_bytes());
        for (j, u) in units.iter().enumerate() {
            raw[56 + j * 2..58 + j * 2].copy_from_slice(&u.to_le_bytes());
        }
    }
    Ok(array)
}

/// Parameters for one GPT header (primary and backup share the
/// builder; a struct keeps the argument count down).
struct HeaderParams {
    my_lba: u64,
    alternate_lba: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: [u8; 16],
    entries_lba: u64,
    entries_crc: u32,
    sector_size: u64,
}

fn build_header(p: &HeaderParams) -> Vec<u8> {
    let mut h = vec![0u8; p.sector_size as usize];
    h[0..8].copy_from_slice(GPT_SIGNATURE);
    h[8..12].copy_from_slice(&GPT_REVISION_1_0.to_le_bytes());
    h[12..16].copy_from_slice(&GPT_MIN_HEADER_SIZE.to_le_bytes());
    // h[16..20] is the header CRC32, filled in below.
    h[24..32].copy_from_slice(&p.my_lba.to_le_bytes());
    h[32..40].copy_from_slice(&p.alternate_lba.to_le_bytes());
    h[40..48].copy_from_slice(&p.first_usable.to_le_bytes());
    h[48..56].copy_from_slice(&p.last_usable.to_le_bytes());
    h[56..72].copy_from_slice(&p.disk_guid);
    h[72..80].copy_from_slice(&p.entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&GPT_MAX_ENTRIES.to_le_bytes());
    h[84..88].copy_from_slice(&GPT_ENTRY_SIZE.to_le_bytes());
    h[88..92].copy_from_slice(&p.entries_crc.to_le_bytes());
    let crc = crc32(&h[0..GPT_MIN_HEADER_SIZE as usize]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    h
}

/// Validate a set of entries against the usable range and each
/// other (no overlaps, no duplicate unique GUIDs).
fn validate_entries(
    entries: &[GptWriteEntry],
    first_usable: u64,
    last_usable: u64,
) -> Result<(), String> {
    if entries.len() > GPT_MAX_ENTRIES as usize {
        return Err(format!(
            "GPT holds at most {} partitions, got {}",
            GPT_MAX_ENTRIES,
            entries.len()
        ));
    }
    let mut sorted: Vec<&GptWriteEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.first_lba);
    let mut prev_last: Option<u64> = None;
    let mut guids: Vec<[u8; 16]> = Vec::new();
    for e in &sorted {
        if e.type_guid == [0u8; 16] {
            return Err("GPT partition with a zero type GUID".to_string());
        }
        if e.unique_guid == [0u8; 16] {
            return Err("GPT partition with a zero unique GUID".to_string());
        }
        if guids.contains(&e.unique_guid) {
            return Err(format!(
                "duplicate GPT unique GUID {}",
                guid_to_string(&e.unique_guid)
            ));
        }
        guids.push(e.unique_guid);
        if e.first_lba < first_usable || e.last_lba > last_usable {
            return Err(format!(
                "GPT partition '{}' (LBA {}..{}) is outside the usable range {}..{}",
                e.name, e.first_lba, e.last_lba, first_usable, last_usable
            ));
        }
        if e.first_lba > e.last_lba {
            return Err(format!(
                "GPT partition '{}': first LBA {} > last LBA {}",
                e.name, e.first_lba, e.last_lba
            ));
        }
        if let Some(pl) = prev_last {
            if e.first_lba <= pl {
                return Err(format!("GPT partitions overlap at LBA {}", e.first_lba));
            }
        }
        prev_last = Some(e.last_lba);
    }
    Ok(())
}

/// Write a complete GPT (protective MBR + primary header + entry
/// array + backup entry array + backup header) to `writer`, whose
/// first byte is LBA 0. Only the table sectors are written — the
/// caller owns the device/image, which must already be at least
/// `total_sectors * sector_size` bytes.
///
/// `sector_size` is 512 for QEMU virtio-blk and image files
/// (4096 is also accepted). The layout matches `sgdisk`: 128
/// entries of 128 bytes, first usable LBA 34 at 512-byte sectors,
/// entry array at LBA 2, backup array + header at the end of the
/// disk. Byte-for-byte equality with `sgdisk` output (same GUIDs,
/// names and LBAs) is asserted in `tests/gpt_write_tests.rs`.
pub fn write_gpt<W: std::io::Write + std::io::Seek>(
    writer: &mut W,
    sector_size: u64,
    total_sectors: u64,
    disk_guid: [u8; 16],
    entries: &[GptWriteEntry],
) -> Result<(), String> {
    if !sector_size.is_power_of_two() || !(512..=65536).contains(&sector_size) {
        return Err(format!("implausible sector size {sector_size}"));
    }
    let entries_sectors = gpt_entries_sectors(sector_size);
    let first_usable = gpt_first_usable_lba(sector_size);
    let last_usable = gpt_last_usable_lba(total_sectors, sector_size);
    if total_sectors < first_usable + entries_sectors + 2 {
        return Err(format!(
            "disk of {total_sectors} sectors is too small for a GPT (needs at least {})",
            first_usable + entries_sectors + 2
        ));
    }
    if last_usable < first_usable {
        return Err("GPT usable range is empty".to_string());
    }
    validate_entries(entries, first_usable, last_usable)?;
    let array = build_entry_array(entries)?;
    let entries_crc = crc32(&array);
    let primary = build_header(&HeaderParams {
        my_lba: 1,
        alternate_lba: total_sectors - 1,
        first_usable,
        last_usable,
        disk_guid,
        entries_lba: 2,
        entries_crc,
        sector_size,
    });
    let backup_entries_lba = total_sectors - 1 - entries_sectors;
    let backup = build_header(&HeaderParams {
        my_lba: total_sectors - 1,
        alternate_lba: 1,
        first_usable,
        last_usable,
        disk_guid,
        entries_lba: backup_entries_lba,
        entries_crc,
        sector_size,
    });
    let protective = crate::mbr::protective_mbr_sector(total_sectors);

    let mut write_at = |offset_sectors: u64, data: &[u8]| -> Result<(), String> {
        writer
            .seek(std::io::SeekFrom::Start(offset_sectors * sector_size))
            .and_then(|_| writer.write_all(data))
            .map_err(|e| format!("write GPT at LBA {offset_sectors}: {e}"))
    };
    write_at(0, &protective)?;
    write_at(1, &primary)?;
    write_at(2, &array)?;
    write_at(backup_entries_lba, &array)?;
    write_at(total_sectors - 1, &backup)?;
    writer.flush().map_err(|e| format!("flush GPT: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn fixed_guids() -> ([u8; 16], [u8; 16], [u8; 16], [u8; 16]) {
        (
            guid_from_string("11111111-2222-3333-4444-555555555555").unwrap(),
            guid_from_string("AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE").unwrap(),
            guid_from_string("BBBBBBBB-CCCC-DDDD-EEEE-FFFFFFFFFFFF").unwrap(),
            guid_from_string("CCCCCCCC-DDDD-EEEE-FFFF-000000000000").unwrap(),
        )
    }

    fn sample_entries() -> Vec<GptWriteEntry> {
        let (_, g1, g2, g3) = fixed_guids();
        vec![
            GptWriteEntry {
                type_guid: efi_system_type_guid(),
                unique_guid: g1,
                first_lba: 2048,
                last_lba: 8191,
                attributes: 0,
                name: "EFI".to_string(),
            },
            GptWriteEntry {
                type_guid: linux_swap_type_guid(),
                unique_guid: g2,
                first_lba: 8192,
                last_lba: 16383,
                attributes: 0,
                name: "dracos-swap".to_string(),
            },
            GptWriteEntry {
                type_guid: linux_fs_type_guid(),
                unique_guid: g3,
                first_lba: 16384,
                last_lba: 131038,
                attributes: 0,
                name: "dracos-root".to_string(),
            },
        ]
    }

    #[test]
    fn gpt_write_round_trip() {
        let (disk_guid, _, _, _) = fixed_guids();
        let total_sectors = 131072u64; // 64 MiB at 512-byte sectors
        let mut image = vec![0u8; (total_sectors * 512) as usize];
        {
            let mut cursor = Cursor::new(&mut image);
            write_gpt(
                &mut cursor,
                512,
                total_sectors,
                disk_guid,
                &sample_entries(),
            )
            .unwrap();
        }
        // Protective MBR first.
        let mbr = crate::mbr::parse_mbr(&image[0..512]).unwrap();
        assert!(mbr.is_protective());
        // Our own parser accepts the table, CRCs included.
        let mut cursor = Cursor::new(&image[..]);
        let table = parse_gpt(&mut cursor, 512).unwrap();
        assert_eq!(table.header.my_lba, 1);
        assert_eq!(table.header.alternate_lba, total_sectors - 1);
        assert_eq!(table.header.first_usable_lba, 34);
        assert_eq!(table.header.last_usable_lba, 131038);
        assert_eq!(table.header.entries_lba, 2);
        assert_eq!(table.header.entries_count, 128);
        assert_eq!(table.header.entry_size, 128);
        assert_eq!(table.header.disk_guid, disk_guid);
        assert_eq!(table.entries.len(), 3);
        assert_eq!(table.entries[0].name, "EFI");
        assert_eq!(table.entries[0].type_name(), Some("EFI System"));
        assert_eq!(table.entries[1].type_name(), Some("Linux swap"));
        assert_eq!(table.entries[2].first_lba, 16384);
        assert_eq!(table.entries[2].last_lba, 131038);
        // Backup header at the last sector, backup array before it.
        let backup_off = ((total_sectors - 1) * 512) as usize;
        assert_eq!(&image[backup_off..backup_off + 8], b"EFI PART");
        assert_eq!(
            u64le(&image[backup_off + 24..backup_off + 32]),
            total_sectors - 1
        );
        assert_eq!(u64le(&image[backup_off + 32..backup_off + 40]), 1);
        // Primary and backup entry arrays are byte-identical.
        let primary_array = &image[(2 * 512) as usize..(34 * 512) as usize];
        let backup_array_off = ((total_sectors - 33) * 512) as usize;
        let backup_array = &image[backup_array_off..backup_array_off + (32 * 512) as usize];
        assert_eq!(primary_array, backup_array);
    }

    #[test]
    fn gpt_write_4096_sectors() {
        let (disk_guid, _, _, _) = fixed_guids();
        let total_sectors = 32768u64; // 128 MiB at 4096-byte sectors
        let mut image = vec![0u8; (total_sectors * 4096) as usize];
        let entries = vec![GptWriteEntry {
            type_guid: linux_fs_type_guid(),
            unique_guid: fixed_guids().1,
            first_lba: 256,
            last_lba: 32762,
            attributes: 0,
            name: "root".to_string(),
        }];
        {
            let mut cursor = Cursor::new(&mut image);
            write_gpt(&mut cursor, 4096, total_sectors, disk_guid, &entries).unwrap();
        }
        let mut cursor = Cursor::new(&image[..]);
        let table = parse_gpt(&mut cursor, 4096).unwrap();
        assert_eq!(table.header.first_usable_lba, 6);
        assert_eq!(table.header.last_usable_lba, 32762);
        assert_eq!(table.entries.len(), 1);
    }

    #[test]
    fn gpt_write_rejects_bad_entries() {
        let (disk_guid, _, _, _) = fixed_guids();
        let mut image = vec![0u8; 131072 * 512];
        let mut overlapping = sample_entries();
        overlapping[1].first_lba = 8000; // inside the EFI partition
        let mut c = Cursor::new(&mut image);
        assert!(write_gpt(&mut c, 512, 131072, disk_guid, &overlapping).is_err());
        let mut too_low = sample_entries();
        too_low[0].first_lba = 33; // below first usable (34)
        let mut c = Cursor::new(&mut image);
        assert!(write_gpt(&mut c, 512, 131072, disk_guid, &too_low).is_err());
        let mut dup = sample_entries();
        dup[1].unique_guid = dup[0].unique_guid;
        let mut c = Cursor::new(&mut image);
        assert!(write_gpt(&mut c, 512, 131072, disk_guid, &dup).is_err());
        let mut long_name = sample_entries();
        long_name[0].name = "x".repeat(37);
        let mut c = Cursor::new(&mut image);
        assert!(write_gpt(&mut c, 512, 131072, disk_guid, &long_name).is_err());
        let mut tiny = Cursor::new(&mut image);
        assert!(write_gpt(&mut tiny, 512, 40, disk_guid, &sample_entries()).is_err());
    }

    #[test]
    fn gpt_write_random_entries_round_trip() {
        // Property check: 50 deterministic pseudo-random tables all
        // write and parse back identically (no panic, no CRC error).
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
            state
        };
        for _ in 0..50 {
            let total_sectors = 1_000_000u64;
            let mut image = vec![0u8; (total_sectors * 512) as usize];
            let n = 1 + (next() % 5) as usize;
            let mut entries = Vec::new();
            let mut lba = 2048u64;
            for i in 0..n {
                let len = 2048 + (next() % 100_000);
                let mut guid = [0u8; 16];
                for b in guid.iter_mut() {
                    *b = next() as u8;
                }
                guid[0] |= 1; // never zero
                entries.push(GptWriteEntry {
                    type_guid: linux_fs_type_guid(),
                    unique_guid: guid,
                    first_lba: lba,
                    last_lba: lba + len - 1,
                    attributes: 0,
                    name: format!("p{i}"),
                });
                lba += len + 2048;
            }
            let disk_guid = random_guid().unwrap();
            {
                let mut cursor = Cursor::new(&mut image);
                write_gpt(&mut cursor, 512, total_sectors, disk_guid, &entries).unwrap();
            }
            let mut cursor = Cursor::new(&image[..]);
            let table = parse_gpt(&mut cursor, 512).unwrap();
            assert_eq!(table.entries.len(), entries.len());
            for (got, want) in table.entries.iter().zip(entries.iter()) {
                assert_eq!(got.first_lba, want.first_lba);
                assert_eq!(got.last_lba, want.last_lba);
                assert_eq!(got.unique_guid, want.unique_guid);
                assert_eq!(got.name, want.name);
            }
        }
    }
}
