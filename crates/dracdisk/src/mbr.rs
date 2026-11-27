//! MBR (Master Boot Record) parsing and writing.
//!
//! A 512-byte sector: boot code, four 16-byte partition entries at offset
//! 446, and the `0x55AA` signature at offset 510. The parser is
//! read-only; the writer (Phase 9 M2) builds a table from partition
//! specs — the installer uses it for BIOS installs and for the GPT
//! protective MBR (see [`protective_mbr_sector`]).

/// MBR signature (little-endian bytes at offsets 510–511).
pub const MBR_SIGNATURE: [u8; 2] = [0x55, 0xAA];

/// GPT protective-MBR partition type.
pub const MBR_TYPE_GPT_PROTECTIVE: u8 = 0xEE;

/// Heads per cylinder for CHS fields (the conventional 255/63 geometry
/// `sgdisk`/`sfdisk` assume when they write CHS values).
pub const CHS_HEADS: u64 = 255;
/// Sectors per track for CHS fields.
pub const CHS_SECTORS_PER_TRACK: u64 = 63;
/// Largest cylinder CHS can express.
pub const CHS_MAX_CYLINDER: u64 = 1023;

/// Convert an LBA to its CHS triple `[head, sector|cylinder-high, cylinder-low]`
/// under the 255-head / 63-sector geometry. LBAs past the largest
/// expressible cylinder clamp to the conventional maximum
/// (head 254, sector 63, cylinder 1023).
pub fn lba_to_chs(lba: u64) -> [u8; 3] {
    let max_lba = CHS_MAX_CYLINDER * CHS_HEADS * CHS_SECTORS_PER_TRACK;
    if lba >= max_lba {
        return [0xFE, 0xFF, 0xFF];
    }
    let cylinder = lba / (CHS_HEADS * CHS_SECTORS_PER_TRACK);
    let head = (lba / CHS_SECTORS_PER_TRACK) % CHS_HEADS;
    let sector = (lba % CHS_SECTORS_PER_TRACK) + 1;
    [
        head as u8,
        ((sector | ((cylinder >> 2) & 0xC0)) & 0xFF) as u8,
        (cylinder & 0xFF) as u8,
    ]
}

/// One MBR partition entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MbrEntry {
    pub bootable: bool,
    pub part_type: u8,
    pub first_lba: u32,
    /// Length in sectors.
    pub sectors: u32,
}

impl MbrEntry {
    /// Human name for a well-known MBR partition type, if any.
    pub fn type_name(&self) -> Option<&'static str> {
        type_name_for_code(self.part_type)
    }
}

/// A parsed MBR: the non-empty entries, in slot order.
#[derive(Debug, Clone)]
pub struct MbrTable {
    pub entries: Vec<MbrEntry>,
}

impl MbrTable {
    /// True when the table is a GPT protective MBR: exactly one entry of
    /// type `0xEE` starting at LBA 1.
    pub fn is_protective(&self) -> bool {
        self.entries.len() == 1
            && self.entries[0].part_type == MBR_TYPE_GPT_PROTECTIVE
            && self.entries[0].first_lba == 1
    }
}

/// Well-known MBR partition-type codes.
pub fn type_name_for_code(code: u8) -> Option<&'static str> {
    match code {
        0x00 => Some("Empty"),
        0x01 => Some("FAT12"),
        0x04 | 0x06 => Some("FAT16"),
        0x05 | 0x0F => Some("Extended"),
        0x07 => Some("HPFS/NTFS/exFAT"),
        0x0B | 0x0C => Some("W95 FAT32"),
        0x0E => Some("W95 FAT16 (LBA)"),
        0x82 => Some("Linux swap"),
        0x83 => Some("Linux"),
        0x8E => Some("Linux LVM"),
        0xA5 => Some("FreeBSD"),
        0xAF => Some("HFS / HFS+"),
        0xDA => Some("Non-FS data"),
        0xEE => Some("GPT protective"),
        0xEF => Some("EFI System"),
        0xFD => Some("Linux RAID"),
        _ => None,
    }
}

/// Parse the 512-byte MBR sector. Errors on a bad signature.
pub fn parse_mbr(sector: &[u8]) -> Result<MbrTable, String> {
    if sector.len() < 512 {
        return Err(format!(
            "MBR sector too short: {} bytes, need 512",
            sector.len()
        ));
    }
    if sector[510..512] != MBR_SIGNATURE {
        return Err("no MBR signature (0x55AA) at offset 510".to_string());
    }
    let mut entries = Vec::new();
    for i in 0..4 {
        let off = 446 + i * 16;
        let e = &sector[off..off + 16];
        let part_type = e[4];
        if part_type == 0x00 {
            continue;
        }
        let first_lba = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
        let sectors = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
        entries.push(MbrEntry {
            bootable: e[0] == 0x80,
            part_type,
            first_lba,
            sectors,
        });
    }
    Ok(MbrTable { entries })
}

// --- Writing (Phase 9 M2) ---

/// One partition to write into an MBR sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MbrWriteEntry {
    pub bootable: bool,
    pub part_type: u8,
    /// First sector (LBA), as a `u32` — MBR cannot address past 2 TiB.
    pub first_lba: u32,
    /// Length in sectors.
    pub sectors: u32,
}

/// Build a 512-byte MBR sector from up to four entries (unused slots
/// stay zero). Boot code is zero — dracOS never ships MBR boot code;
/// BIOS boot loads GRUB's core image from the post-MBR gap (Phase 9
/// M4), it does not execute this sector.
///
/// `disk_id` is the 32-bit disk signature at offset 440 (what
/// Windows uses to identify the disk); 0 means "no signature".
///
/// Validation: at most 4 entries, no entry may be type `0x00`
/// (that is the "empty" marker), entries must not overlap, and
/// `first_lba + sectors` must fit in a `u32`.
pub fn build_mbr_sector_with_id(
    entries: &[MbrWriteEntry],
    disk_id: u32,
) -> Result<[u8; 512], String> {
    if entries.len() > 4 {
        return Err(format!(
            "MBR holds at most 4 partitions, got {}",
            entries.len()
        ));
    }
    let mut sorted: Vec<MbrWriteEntry> = entries.to_vec();
    sorted.sort_by_key(|e| e.first_lba);
    for w in sorted.windows(2) {
        let end = w[0].first_lba as u64 + w[0].sectors as u64;
        if end > w[1].first_lba as u64 {
            return Err(format!(
                "MBR partitions overlap: entry at LBA {} ({} sectors) runs into LBA {}",
                w[0].first_lba, w[0].sectors, w[1].first_lba
            ));
        }
    }
    let mut sector = [0u8; 512];
    sector[440..444].copy_from_slice(&disk_id.to_le_bytes());
    for (i, e) in entries.iter().enumerate() {
        if e.part_type == 0x00 {
            return Err("MBR partition type 0x00 means empty; refuse to write it".to_string());
        }
        if e.sectors == 0 {
            return Err("MBR partition with 0 sectors".to_string());
        }
        let end_lba = e.first_lba as u64 + e.sectors as u64 - 1;
        if end_lba > u32::MAX as u64 {
            return Err(format!(
                "MBR partition at LBA {} runs past the 32-bit LBA limit",
                e.first_lba
            ));
        }
        let off = 446 + i * 16;
        sector[off] = if e.bootable { 0x80 } else { 0x00 };
        sector[off + 1..off + 4].copy_from_slice(&lba_to_chs(u64::from(e.first_lba)));
        sector[off + 4] = e.part_type;
        sector[off + 5..off + 8].copy_from_slice(&lba_to_chs(end_lba));
        sector[off + 8..off + 12].copy_from_slice(&e.first_lba.to_le_bytes());
        sector[off + 12..off + 16].copy_from_slice(&e.sectors.to_le_bytes());
    }
    sector[510..512].copy_from_slice(&MBR_SIGNATURE);
    Ok(sector)
}

/// Build a 512-byte MBR sector with disk signature 0 (the
/// protective MBR and tests use this; the installer writes a
/// random signature via [`build_mbr_sector_with_id`]).
pub fn build_mbr_sector(entries: &[MbrWriteEntry]) -> Result<[u8; 512], String> {
    build_mbr_sector_with_id(entries, 0)
}

/// A random 32-bit MBR disk signature from `/dev/urandom`.
pub fn random_disk_id() -> Result<u32, String> {
    use std::io::Read;
    let mut f =
        std::fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b)
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    Ok(u32::from_le_bytes(b))
}

/// Build the GPT protective MBR for a disk of `total_sectors`
/// sectors: one entry of type `0xEE` starting at LBA 1, spanning
/// the whole disk (saturating at the 32-bit sector count, per the
/// UEFI spec). Starting CHS is the spec's fixed `0x000200`
/// (head 0, sector 2, cylinder 0); ending CHS clamps to the
/// maximum. The disk-signature bytes (440–443) are zero, matching
/// what `sgdisk` writes (verified byte-for-byte in
/// `tests/gpt_write_tests.rs`).
pub fn protective_mbr_sector(total_sectors: u64) -> [u8; 512] {
    let sectors = total_sectors.saturating_sub(1).min(u32::MAX as u64) as u32;
    build_mbr_sector(&[MbrWriteEntry {
        bootable: false,
        part_type: MBR_TYPE_GPT_PROTECTIVE,
        first_lba: 1,
        sectors,
    }])
    .expect("protective MBR entry is always valid")
}

/// Write an MBR sector at the start of `writer` (which must be
/// positioned by the caller — normally the device or image file
/// itself). Only sector 0 is touched.
pub fn write_mbr<W: std::io::Write + std::io::Seek>(
    writer: &mut W,
    entries: &[MbrWriteEntry],
) -> Result<(), String> {
    let sector = build_mbr_sector(entries)?;
    writer
        .seek(std::io::SeekFrom::Start(0))
        .and_then(|_| writer.write_all(&sector))
        .and_then(|_| writer.flush())
        .map_err(|e| format!("write MBR: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chs_vectors() {
        assert_eq!(lba_to_chs(0), [0, 1, 0]);
        assert_eq!(lba_to_chs(1), [0, 2, 0]);
        assert_eq!(lba_to_chs(62), [0, 63, 0]);
        assert_eq!(lba_to_chs(63), [1, 1, 0]);
        // 2048 = cylinder 0, head 32, sector 33.
        assert_eq!(lba_to_chs(2048), [32, 33, 0]);
        // Past the largest expressible cylinder: clamped maximum.
        assert_eq!(lba_to_chs(16_434_495), [0xFE, 0xFF, 0xFF]);
        assert_eq!(lba_to_chs(u64::MAX), [0xFE, 0xFF, 0xFF]);
    }

    #[test]
    fn mbr_round_trip() {
        let entries = [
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
        ];
        let sector = build_mbr_sector(&entries).unwrap();
        let parsed = parse_mbr(&sector).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        assert!(parsed.entries[0].bootable);
        assert_eq!(parsed.entries[0].part_type, 0x83);
        assert_eq!(parsed.entries[0].first_lba, 2048);
        assert_eq!(parsed.entries[0].sectors, 1_048_576);
        assert!(!parsed.entries[1].bootable);
        assert_eq!(parsed.entries[1].part_type, 0x82);
        // CHS start of the first entry: LBA 2048 -> [32, 33, 0].
        assert_eq!(&sector[447..450], &[32, 33, 0]);
        assert_eq!(&sector[510..512], &[0x55, 0xAA]);
    }

    #[test]
    fn mbr_rejects_overlap_and_too_many() {
        let overlapping = [
            MbrWriteEntry {
                bootable: false,
                part_type: 0x83,
                first_lba: 2048,
                sectors: 1000,
            },
            MbrWriteEntry {
                bootable: false,
                part_type: 0x83,
                first_lba: 3000,
                sectors: 1000,
            },
        ];
        assert!(build_mbr_sector(&overlapping).is_err());
        let five = [MbrWriteEntry {
            bootable: false,
            part_type: 0x83,
            first_lba: 2048,
            sectors: 100,
        }; 5];
        assert!(build_mbr_sector(&five).is_err());
    }

    #[test]
    fn protective_mbr_shape() {
        let sector = protective_mbr_sector(16_777_216);
        let parsed = parse_mbr(&sector).unwrap();
        assert!(parsed.is_protective());
        assert_eq!(parsed.entries[0].sectors, 16_777_215);
        // Spec-fixed starting CHS 0x000200, clamped ending CHS.
        assert_eq!(&sector[447..450], &[0, 2, 0]);
        assert_eq!(&sector[451..454], &[0xFE, 0xFF, 0xFF]);
        assert_eq!(&sector[440..444], &[0, 0, 0, 0]);
    }
}
