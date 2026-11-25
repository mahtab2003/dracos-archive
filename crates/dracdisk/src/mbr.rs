//! MBR (Master Boot Record) parsing.
//!
//! A 512-byte sector: boot code, four 16-byte partition entries at offset
//! 446, and the `0x55AA` signature at offset 510. Read-only.

/// MBR signature (little-endian bytes at offsets 510–511).
pub const MBR_SIGNATURE: [u8; 2] = [0x55, 0xAA];

/// GPT protective-MBR partition type.
pub const MBR_TYPE_GPT_PROTECTIVE: u8 = 0xEE;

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
