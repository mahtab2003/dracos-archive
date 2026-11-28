//! `dracinstall apply_layout` (Phase 9 M2): turn a validated
//! install plan into real partitions, filesystems and a mounted
//! target tree.
//!
//! The flow is: validate the plan → compute the sector layout
//! (pure, unit-tested) → write the partition table with our own
//! GPT/MBR writers (`dracdisk`) → ask the kernel to re-read it
//! → format each partition (`dracdisk` mkfs/mkswap/LUKS2 wrappers)
//! → mount the target tree. Every step is recorded in the
//! install log; `--dry-run` prints the plan without touching a
//! disk. The LUKS passphrase is never logged and never stored:
//! it travels through a 0600 temporary key file that is
//! zeroed and deleted when the format/open finishes.
//!
//! Safety guards (the installer must never eat the wrong disk):
//! the target disk must exist, none of its partitions may be
//! mounted, and the target root must be an absolute path that is
//! not `/`, not under `/dev`, `/proc`, `/sys` or `/boot`, and
//! not already a mountpoint. `apply_layout` re-validates the
//! plan itself — a caller cannot skip validation by calling it
//! directly.

use std::fs::OpenOptions;
use std::io::{Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use dracdisk::gpt::{
    gpt_first_usable_lba, gpt_last_usable_lba, linux_fs_type_guid, linux_home_type_guid,
    linux_luks_type_guid, linux_swap_type_guid, random_guid, write_gpt, GptWriteEntry,
};
use dracdisk::luks::{cmd_luks_format, cmd_luks_open, LuksFormatOpts};
use dracdisk::mbr::{build_mbr_sector_with_id, random_disk_id, MbrWriteEntry};
use dracdisk::ops::{
    blkid_uuid, cmd_mkfs, cmd_mkswap, cmd_mount, reread_partition_table, OpsConfig,
};
use dracdisk::{detect_table, PartitionTable};

use crate::log::InstallLog;
use crate::plan::{validate_layout, Filesystem, InstallPlan, LayoutKind, PartitionSpec};
use crate::progress::{
    emit, ProgressEvent, ProgressSender, PHASE_FORMAT, PHASE_MOUNT, PHASE_PARTITION,
};

/// Alignment for partition starts: 1 MiB, the same alignment
/// `sgdisk` uses by default.
pub const ALIGN_BYTES: u64 = 1024 * 1024;

/// Mapper name for an encrypted root volume.
pub const LUKS_ROOT_NAME: &str = "dracos-root";

/// Which partition-table kind the layout uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Gpt,
    Mbr,
}

impl TableKind {
    pub fn name(&self) -> &'static str {
        match self {
            TableKind::Gpt => "gpt",
            TableKind::Mbr => "mbr",
        }
    }
}

/// A partition table already on the disk (read by the
/// "alongside" flow, which keeps it and appends new entries).
#[derive(Debug, Clone)]
pub struct ExistingTable {
    pub kind: TableKind,
    /// GPT disk GUID (zero for MBR tables, which have none).
    pub disk_guid: [u8; 16],
    pub gpt_entries: Vec<GptWriteEntry>,
    pub mbr_entries: Vec<MbrWriteEntry>,
}

/// Read the existing partition table of the device at `path`.
pub fn read_existing_table(path: &Path, sector_size: u64) -> Result<ExistingTable, String> {
    match detect_table(path, sector_size)? {
        PartitionTable::Gpt(t) => Ok(ExistingTable {
            kind: TableKind::Gpt,
            disk_guid: t.header.disk_guid,
            gpt_entries: t.entries.iter().map(GptWriteEntry::from_parsed).collect(),
            mbr_entries: Vec::new(),
        }),
        PartitionTable::Mbr(t) => Ok(ExistingTable {
            kind: TableKind::Mbr,
            disk_guid: [0u8; 16],
            gpt_entries: Vec::new(),
            mbr_entries: t
                .entries
                .iter()
                .map(|e| MbrWriteEntry {
                    bootable: e.bootable,
                    part_type: e.part_type,
                    first_lba: e.first_lba,
                    sectors: e.sectors,
                })
                .collect(),
        }),
    }
}

/// One partition with its computed on-disk position.
#[derive(Debug, Clone)]
pub struct ComputedPartition {
    pub spec: PartitionSpec,
    pub first_lba: u64,
    pub last_lba: u64,
    /// GPT partition-type GUID (unused for MBR layouts).
    pub type_guid: [u8; 16],
    /// GPT unique partition GUID (random; unused for MBR).
    pub unique_guid: [u8; 16],
    /// MBR partition-type code (unused for GPT layouts).
    pub mbr_type: u8,
}

impl ComputedPartition {
    /// Size in sectors, inclusive of both end LBAs.
    pub fn sectors(&self) -> u64 {
        self.last_lba.saturating_sub(self.first_lba) + 1
    }
}

/// GPT partition-type GUID for a layout partition: the EFI
/// partition is an EFI System partition, swap is Linux swap,
/// an encrypted root is a Linux LUKS volume, `/home` gets its
/// own type, everything else is a plain Linux filesystem.
pub fn type_guid_for(spec: &PartitionSpec) -> [u8; 16] {
    if spec.mountpoint.as_deref() == Some("/boot/efi") {
        return dracdisk::gpt::efi_system_type_guid();
    }
    if spec.fs == Filesystem::Swap {
        return linux_swap_type_guid();
    }
    if spec.encrypted {
        return linux_luks_type_guid();
    }
    if spec.mountpoint.as_deref() == Some("/home") {
        return linux_home_type_guid();
    }
    linux_fs_type_guid()
}

/// MBR partition-type code for a layout partition: FAT32 is
/// `0x0C` (W95 FAT32 LBA), swap is `0x82`, everything else
/// (including a LUKS container — the type describes the
/// partition, not its contents) is `0x83` (Linux).
pub fn mbr_type_for(spec: &PartitionSpec) -> u8 {
    match spec.fs {
        Filesystem::Fat32 => 0x0C,
        Filesystem::Swap => 0x82,
        _ => 0x83,
    }
}

/// Align `lba` up to the next 1 MiB boundary (in sectors).
fn align_up(lba: u64, sector_size: u64) -> u64 {
    let align = ALIGN_BYTES / sector_size;
    lba.div_ceil(align) * align
}

/// Compute the sector layout for a plan: which table kind, and
/// where each partition goes. Pure — no disk is touched, so the
/// TUI can preview it and the tests can assert exact sectors.
///
/// * EraseDisk / Manual: the whole disk is the region. GPT when
///   the machine boots UEFI, MBR otherwise (BIOS GRUB loads its
///   core image from the post-MBR gap; a GPT BIOS install would
///   need a bios-boot partition the guided layout does not have).
/// * Alongside: the existing table kind is kept and the new
///   partitions go into the given free region; the root (fill)
///   ends at the region's end, not the disk's end.
pub fn compute_layout(
    plan: &InstallPlan,
    total_sectors: u64,
    sector_size: u64,
    existing: Option<&ExistingTable>,
) -> Result<(TableKind, Vec<ComputedPartition>), String> {
    if sector_size == 0 || !sector_size.is_power_of_two() {
        return Err(format!("implausible sector size {sector_size}"));
    }
    if total_sectors == 0 {
        return Err("disk has 0 sectors".to_string());
    }
    let (kind, raw_start, raw_end) = match &plan.layout {
        LayoutKind::Alongside {
            free_start_sector,
            free_sectors,
        } => {
            let ex = existing
                .ok_or("alongside install needs the disk's existing partition table".to_string())?;
            let end = free_start_sector
                .saturating_add(*free_sectors)
                .saturating_sub(1);
            if *free_sectors == 0 || end >= total_sectors {
                return Err(format!(
                    "alongside free region (start {free_start_sector}, {free_sectors} sectors) is outside the disk ({total_sectors} sectors)"
                ));
            }
            (ex.kind, *free_start_sector, end)
        }
        _ => {
            let kind = if plan.efi {
                TableKind::Gpt
            } else {
                TableKind::Mbr
            };
            let (start, end) = match kind {
                TableKind::Gpt => (
                    gpt_first_usable_lba(sector_size),
                    gpt_last_usable_lba(total_sectors, sector_size),
                ),
                // MBR: the first partition starts at the 1 MiB
                // boundary, leaving the post-MBR gap for GRUB's
                // core image (Phase 9 M4).
                TableKind::Mbr => (align_up(1, sector_size), total_sectors - 1),
            };
            (kind, start, end)
        }
    };
    // Clamp the region into the table's usable range: an alongside
    // free region must never cover the GPT headers / backup area
    // (the probe only offers real free space, but apply must not
    // trust it).
    let (region_start, region_end) = match kind {
        TableKind::Gpt => (
            raw_start.max(gpt_first_usable_lba(sector_size)),
            raw_end.min(gpt_last_usable_lba(total_sectors, sector_size)),
        ),
        TableKind::Mbr => (raw_start.max(align_up(1, sector_size)), raw_end),
    };
    if region_end <= region_start {
        return Err("install region is empty".to_string());
    }
    // Alongside capacity checks (the table must have room for the
    // new entries on top of the existing ones).
    if let LayoutKind::Alongside { .. } = &plan.layout {
        let ex = existing.unwrap();
        match kind {
            TableKind::Gpt => {
                if ex.gpt_entries.len() + plan.partitions().len() > 128 {
                    return Err(format!(
                        "alongside GPT install needs {} free entries, the table holds {}",
                        plan.partitions().len(),
                        128 - ex.gpt_entries.len()
                    ));
                }
            }
            TableKind::Mbr => {
                if ex.mbr_entries.len() + plan.partitions().len() > 4 {
                    return Err(format!(
                        "alongside MBR install needs {} free slots, the table holds {}",
                        plan.partitions().len(),
                        4 - ex.mbr_entries.len()
                    ));
                }
            }
        }
    }
    let parts = plan.partitions();
    let mut computed = Vec::with_capacity(parts.len());
    let mut lba = align_up(region_start, sector_size);
    for p in &parts {
        let size_sectors = match p.size_mib {
            Some(mib) => mib
                .checked_mul(ALIGN_BYTES)
                .and_then(|b| b.checked_div(sector_size))
                .ok_or_else(|| format!("partition size {mib} MiB overflows sector math"))?,
            None => {
                if lba > region_end {
                    return Err(format!(
                        "no room left for the fill partition '{}'",
                        p.label.as_deref().unwrap_or("?")
                    ));
                }
                region_end - lba + 1
            }
        };
        if size_sectors == 0 {
            return Err("partition with 0 sectors".to_string());
        }
        let first = lba;
        let last = first
            .checked_add(size_sectors - 1)
            .ok_or("partition end overflows")?;
        if last > region_end {
            return Err(format!(
                "partition '{}' ({}..{}) runs past the install region end {}",
                p.label.as_deref().unwrap_or("?"),
                first,
                last,
                region_end
            ));
        }
        computed.push(ComputedPartition {
            spec: p.clone(),
            first_lba: first,
            last_lba: last,
            type_guid: type_guid_for(p),
            unique_guid: random_guid()?,
            mbr_type: mbr_type_for(p),
        });
        lba = last + 1;
        // Next partition starts on the next 1 MiB boundary (fixed
        // MiB sizes already land there; the fill partition is last
        // so nothing follows it).
        lba = align_up(lba, sector_size);
    }
    Ok((kind, computed))
}

/// Device node name for partition `index` (1-based) of `disk`:
/// `sda` → `sda1`, `nvme0n1` → `nvme0n1p1`, `loop0` → `loop0p1`
/// (a disk name ending in a digit takes the `p` separator).
pub fn partition_device(disk: &str, index: usize) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{disk}p{index}")
    } else {
        format!("{disk}{index}")
    }
}

/// Runtime roots for `apply_layout`. `--sys-root`, `--dev-root`,
/// `--proc-root` and `--tool-dir` are test overrides; the live
/// installer runs with `/sys`, `/dev`, `/proc` and the tools on
/// `PATH`.
#[derive(Debug, Clone)]
pub struct ApplyConfig {
    pub sys_root: PathBuf,
    pub dev_root: PathBuf,
    pub proc_root: PathBuf,
    pub tool_dir: Option<PathBuf>,
    /// Where the target tree is mounted (e.g. `/mnt/dracos-install`).
    pub target_root: PathBuf,
    /// Where the install engine sends progress events (M6):
    /// `Started`/`Finished` per phase, `Detail` per partition.
    /// `None` means "no front-end attached".
    pub progress: Option<ProgressSender>,
    /// Print the steps without touching any disk.
    pub dry_run: bool,
}

impl ApplyConfig {
    pub fn live(target_root: PathBuf, dry_run: bool) -> Self {
        ApplyConfig {
            sys_root: PathBuf::from("/sys"),
            dev_root: PathBuf::from("/dev"),
            proc_root: PathBuf::from("/proc"),
            tool_dir: None,
            target_root,
            progress: None,
            dry_run,
        }
    }

    fn ops_config(&self) -> OpsConfig {
        OpsConfig::new(
            self.proc_root.clone(),
            self.dev_root.clone(),
            self.tool_dir.clone(),
        )
    }
}

/// One applied partition: where it is, what is on it.
#[derive(Debug, Clone)]
pub struct AppliedPartition {
    pub spec: PartitionSpec,
    /// The node to mount/format (`/dev/vda1`, or
    /// `/dev/mapper/dracos-root` for an encrypted root).
    pub device: String,
    /// The partition node itself (`/dev/vda1`).
    pub raw_device: String,
    /// Filesystem UUID read back after formatting (`None` when
    /// `blkid` reports none).
    pub uuid: Option<String>,
    /// LUKS UUID of an encrypted partition (`None` otherwise).
    pub luks_uuid: Option<String>,
    /// GPT unique partition GUID, canonical string form.
    pub part_uuid: Option<String>,
    pub first_lba: u64,
    pub last_lba: u64,
}

/// Mount order for the applied partitions: parents before
/// children, so no mount is hidden under a later one. Depth is
/// the number of path components (`/` is 0, `/boot` is 1,
/// `/boot/efi` is 2). Counting `/` characters is wrong: `/` has
/// one slash but depth 0, so it used to sort after `/boot` — the
/// encrypted layout mounted /boot first, then hid it under the
/// root mount (M2 verify run 3: /boot unreachable by path,
/// `umount` said "not mounted", the loop device stayed attached
/// and the target could not be removed).
fn mount_order(applied: &[AppliedPartition]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..applied.len())
        .filter(|&i| applied[i].spec.mountpoint.is_some())
        .collect();
    order.sort_by_key(|&i| {
        applied[i]
            .spec
            .mountpoint
            .as_ref()
            .map(|m| m.split('/').filter(|s| !s.is_empty()).count())
            .unwrap_or(0)
    });
    order
}

/// The result of `apply_layout`: the table kind, the mounted
/// target root, and one entry per partition (in layout order).
#[derive(Debug, Clone)]
pub struct AppliedLayout {
    pub disk: String,
    pub table_kind: TableKind,
    pub sector_size: u64,
    pub total_sectors: u64,
    pub target_root: PathBuf,
    pub dry_run: bool,
    pub partitions: Vec<AppliedPartition>,
}

impl AppliedLayout {
    /// Serialise the layout as JSON, so the CLI can chain
    /// `apply-layout --layout-out FILE` into `install --layout
    /// FILE` without re-probing the disk (the UUIDs read back
    /// after formatting are part of the file). Hand-rolled
    /// writer: the workspace has a JSON parser
    /// (`dracdisk::json`) but no serialiser.
    pub fn to_json(&self) -> String {
        fn esc(s: &str) -> String {
            let mut out = String::with_capacity(s.len() + 2);
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out
        }
        fn opt_str(v: &Option<String>) -> String {
            match v {
                Some(s) => format!("\"{}\"", esc(s)),
                None => "null".to_string(),
            }
        }
        let mut parts = String::new();
        for (i, p) in self.partitions.iter().enumerate() {
            if i > 0 {
                parts.push(',');
            }
            parts.push_str(&format!(
                "{{\"mountpoint\":{},\"fs\":\"{}\",\"size_mib\":{},\"encrypted\":{},\"label\":{},\"device\":\"{}\",\"raw_device\":\"{}\",\"uuid\":{},\"luks_uuid\":{},\"part_uuid\":{},\"first_lba\":{},\"last_lba\":{}}}",
                opt_str(&p.spec.mountpoint),
                p.spec.fs.name(),
                match p.spec.size_mib {
                    Some(n) => n.to_string(),
                    None => "null".to_string(),
                },
                p.spec.encrypted,
                opt_str(&p.spec.label),
                esc(&p.device),
                esc(&p.raw_device),
                opt_str(&p.uuid),
                opt_str(&p.luks_uuid),
                opt_str(&p.part_uuid),
                p.first_lba,
                p.last_lba,
            ));
        }
        format!(
            "{{\"disk\":\"{}\",\"table_kind\":\"{}\",\"sector_size\":{},\"total_sectors\":{},\"target_root\":\"{}\",\"dry_run\":{},\"partitions\":[{}]}}",
            esc(&self.disk),
            self.table_kind.name(),
            self.sector_size,
            self.total_sectors,
            esc(&self.target_root.display().to_string()),
            self.dry_run,
            parts,
        )
    }

    /// Parse a layout written by [`AppliedLayout::to_json`].
    /// Unknown fields are ignored; missing required fields are
    /// an error.
    pub fn from_json(text: &str) -> Result<Self, String> {
        use dracdisk::json::{parse as parse_json, Json};
        let v = parse_json(text).map_err(|e| format!("parse layout: {e}"))?;
        let obj = match &v {
            Json::Obj(_) => &v,
            _ => return Err("layout must be a JSON object".to_string()),
        };
        let req_str = |key: &str| -> Result<String, String> {
            match obj.get(key) {
                Some(Json::Str(s)) => Ok(s.clone()),
                _ => Err(format!("layout is missing string field '{key}'")),
            }
        };
        let req_u64 = |key: &str| -> Result<u64, String> {
            obj.get(key)
                .and_then(|x| x.as_u64())
                .ok_or_else(|| format!("layout is missing integer field '{key}'"))
        };
        let disk = req_str("disk")?;
        let table_kind = match req_str("table_kind")?.as_str() {
            "gpt" => TableKind::Gpt,
            "mbr" => TableKind::Mbr,
            other => return Err(format!("layout has unknown table kind '{other}'")),
        };
        let sector_size = req_u64("sector_size")?;
        let total_sectors = req_u64("total_sectors")?;
        let target_root = PathBuf::from(req_str("target_root")?);
        let dry_run = match obj.get("dry_run") {
            Some(Json::Bool(b)) => *b,
            _ => return Err("layout is missing boolean field 'dry_run'".to_string()),
        };
        let parts_json = match obj.get("partitions") {
            Some(Json::Arr(a)) => a.clone(),
            _ => return Err("layout is missing array field 'partitions'".to_string()),
        };
        let mut partitions = Vec::with_capacity(parts_json.len());
        for (i, p) in parts_json.iter().enumerate() {
            let get = |key: &str| -> Result<&Json, String> {
                p.get(key)
                    .ok_or_else(|| format!("layout partition {i} is missing field '{key}'"))
            };
            let mountpoint = match get("mountpoint")? {
                Json::Null => None,
                Json::Str(s) => Some(s.clone()),
                _ => {
                    return Err(format!(
                        "layout partition {i}: mountpoint must be a string or null"
                    ))
                }
            };
            let fs_name = match get("fs")? {
                Json::Str(s) => s.clone(),
                _ => return Err(format!("layout partition {i}: fs must be a string")),
            };
            let fs = match fs_name.as_str() {
                "ext4" => Filesystem::Ext4,
                "btrfs" => Filesystem::Btrfs,
                "xfs" => Filesystem::Xfs,
                "vfat" => Filesystem::Fat32,
                "swap" => Filesystem::Swap,
                other => {
                    return Err(format!(
                        "layout partition {i}: unknown filesystem '{other}'"
                    ))
                }
            };
            let size_mib = match get("size_mib")? {
                Json::Null => None,
                v => Some(v.as_u64().ok_or_else(|| {
                    format!("layout partition {i}: size_mib must be a number or null")
                })?),
            };
            let encrypted = match get("encrypted")? {
                Json::Bool(b) => *b,
                _ => return Err(format!("layout partition {i}: encrypted must be a boolean")),
            };
            let label = match get("label")? {
                Json::Null => None,
                Json::Str(s) => Some(s.clone()),
                _ => {
                    return Err(format!(
                        "layout partition {i}: label must be a string or null"
                    ))
                }
            };
            let str_field = |key: &str| -> Result<String, String> {
                match get(key)? {
                    Json::Str(s) => Ok(s.clone()),
                    _ => Err(format!("layout partition {i}: {key} must be a string")),
                }
            };
            let opt_field = |key: &str| -> Result<Option<String>, String> {
                match get(key)? {
                    Json::Null => Ok(None),
                    Json::Str(s) => Ok(Some(s.clone())),
                    _ => Err(format!(
                        "layout partition {i}: {key} must be a string or null"
                    )),
                }
            };
            partitions.push(AppliedPartition {
                spec: PartitionSpec {
                    mountpoint,
                    fs,
                    size_mib,
                    encrypted,
                    label,
                },
                device: str_field("device")?,
                raw_device: str_field("raw_device")?,
                uuid: opt_field("uuid")?,
                luks_uuid: opt_field("luks_uuid")?,
                part_uuid: opt_field("part_uuid")?,
                first_lba: get("first_lba")?
                    .as_u64()
                    .ok_or_else(|| format!("layout partition {i}: first_lba must be a number"))?,
                last_lba: get("last_lba")?
                    .as_u64()
                    .ok_or_else(|| format!("layout partition {i}: last_lba must be a number"))?,
            });
        }
        Ok(AppliedLayout {
            disk,
            table_kind,
            sector_size,
            total_sectors,
            target_root,
            dry_run,
            partitions,
        })
    }
}

/// A temporary key file holding the LUKS passphrase: created
/// 0600, zeroed and deleted on drop — the passphrase never
/// reaches the install log and never survives the install.
struct TempKeyFile {
    path: PathBuf,
    len: usize,
}

impl TempKeyFile {
    fn create(passphrase: &str) -> Result<Self, String> {
        let mut rand = [0u8; 8];
        let mut urandom =
            std::fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
        urandom
            .read_exact(&mut rand)
            .map_err(|e| format!("read /dev/urandom: {e}"))?;
        let path = std::env::temp_dir().join(format!(
            "dracinstall-key-{}-{:x}.key",
            std::process::id(),
            u64::from_le_bytes(rand)
        ));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("create temporary key file: {e}"))?;
        f.write_all(passphrase.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("write temporary key file: {e}"))?;
        Ok(TempKeyFile {
            path,
            len: passphrase.len(),
        })
    }
}

impl Drop for TempKeyFile {
    fn drop(&mut self) {
        if let Ok(mut f) = OpenOptions::new().write(true).open(&self.path) {
            let zeros = vec![0u8; self.len];
            let _ = f.write_all(&zeros);
            let _ = f.sync_all();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Read the logical sector size of `disk` from sysfs
/// (`/sys/block/<disk>/queue/logical_block_size`); 512 when the
/// file is missing or unreadable (image files and QEMU virtio-blk
/// are 512).
fn logical_sector_size(sys_root: &Path, disk: &str) -> u64 {
    let path = sys_root
        .join("block")
        .join(disk)
        .join("queue/logical_block_size");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|s| *s >= 512 && s.is_power_of_two())
        .unwrap_or(512)
}

/// Sectors of `disk` from sysfs (`/sys/block/<disk>/size`);
/// `None` when the device is not in sysfs.
fn sysfs_sectors(sys_root: &Path, disk: &str) -> Option<u64> {
    let path = sys_root.join("block").join(disk).join("size");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// True when `device` (a disk node or one of its partitions) is
/// mounted, per `/proc/mounts` under `proc_root`.
///
/// The partition-suffix rule depends on the disk name: a disk
/// whose name ends in a digit takes the `p` separator
/// (`loop0` → `loop0p1`, `nvme0n1` → `nvme0n1p1`), so a
/// remainder starting with a digit is a *different device*, not
/// a partition — `/dev/loop10` (a mounted snap) is not a
/// partition of `/dev/loop1` (the M2 verify run 1 failure: the
/// guard refused every loop image because loop10 was mounted).
/// A disk ending in a letter takes the bare number (`sda` →
/// `sda1`).
fn device_or_partition_mounted(proc_root: &Path, disk_dev: &str) -> bool {
    let mounts = dracdisk::mounts::read_mounts(proc_root).unwrap_or_default();
    let disk_ends_digit = disk_dev.ends_with(|c: char| c.is_ascii_digit());
    mounts.iter().any(|m| {
        if m.device == disk_dev {
            return true;
        }
        let Some(rest) = m.device.strip_prefix(disk_dev) else {
            return false;
        };
        if disk_ends_digit {
            rest.starts_with('p')
                && rest[1..]
                    .chars()
                    .next()
                    .map_or(false, |c| c.is_ascii_digit())
        } else {
            rest.chars().next().map_or(false, |c| c.is_ascii_digit())
        }
    })
}

/// Partition-number offset for the new partitions of an
/// alongside install: the new entries are appended after the
/// existing ones when the table is written (both writers pack
/// entries in vector order, starting at slot 1 — the GPT and
/// MBR parsers both skip unused slots, so the written table
/// is compact), so the first new partition is number
/// `existing + 1`, not 1. Without the offset the applied
/// nodes name the EXISTING partitions: the wait-partitions
/// step finds those nodes, and step 7 formats the seeded
/// disk (the M7 dual-boot design finding). Erase/Manual have
/// no existing table, so the offset is 0.
fn alongside_partition_offset(existing: Option<&ExistingTable>, kind: TableKind) -> usize {
    match existing {
        Some(ex) => match kind {
            TableKind::Gpt => ex.gpt_entries.len(),
            TableKind::Mbr => ex.mbr_entries.len(),
        },
        None => 0,
    }
}

/// Apply a validated install plan to its disk: write the
/// partition table, format, LUKS-open when encrypted, mount the
/// target tree. Returns the applied layout (with UUIDs read back
/// from the formatted partitions) for the M3 install step.
///
/// On failure the error names the step; partitions already
/// formatted stay formatted — the installer does not attempt a
/// rollback (the disk was being erased anyway; re-running the
/// install from the same plan is the recovery, per the M7
/// power-cut scenario).
pub fn apply_layout(
    plan: &InstallPlan,
    cfg: &ApplyConfig,
    log: &InstallLog,
) -> Result<AppliedLayout, String> {
    let fail = |step: &str, detail: &str| -> String {
        let _ = log.record(step, false, detail);
        format!("{step}: {detail}")
    };
    // --- 1. validate (again — apply must never trust the caller).
    // Layout validation only: apply-layout never sets users, so
    // a plan that sets a root password is valid here without the
    // password file; `install` enforces it (full `validate`). ---
    if let Err(errs) = validate_layout(plan) {
        return Err(fail(
            "validate",
            &format!("plan is invalid: {}", errs.join("; ")),
        ));
    }
    let _ = log.record("validate", true, "plan valid");
    // --- 2. resolve the disk ---
    let disk_path = cfg.dev_root.join(&plan.disk);
    let disk_dev = disk_path.display().to_string();
    let sector_size = logical_sector_size(&cfg.sys_root, &plan.disk);
    let total_sectors = plan.disk_size_bytes / sector_size;
    if total_sectors == 0 {
        return Err(fail(
            "resolve-disk",
            "disk size is 0 (probe the disk size before applying)",
        ));
    }
    if let Some(sys_sectors) = sysfs_sectors(&cfg.sys_root, &plan.disk) {
        if sys_sectors != total_sectors {
            return Err(fail(
                "resolve-disk",
                &format!(
                    "plan says {total_sectors} sectors but sysfs says {sys_sectors}; re-probe the disk"
                ),
            ));
        }
    }
    // --- 3. guards ---
    if !disk_path.exists() {
        return Err(fail(
            "guard-disk",
            &format!("target disk {disk_dev} does not exist"),
        ));
    }
    if device_or_partition_mounted(&cfg.proc_root, &disk_dev) {
        return Err(fail(
            "guard-disk",
            &format!("{disk_dev} or one of its partitions is mounted; unmount it first"),
        ));
    }
    if !cfg.target_root.is_absolute()
        || cfg.target_root == Path::new("/")
        || cfg.target_root.starts_with("/dev")
        || cfg.target_root.starts_with("/proc")
        || cfg.target_root.starts_with("/sys")
        || cfg.target_root.starts_with("/boot")
    {
        return Err(fail(
            "guard-target",
            &format!(
                "target root {} is not a safe mountpoint",
                cfg.target_root.display()
            ),
        ));
    }
    let mounts = dracdisk::mounts::read_mounts(&cfg.proc_root).unwrap_or_default();
    if mounts
        .iter()
        .any(|m| Path::new(&m.mountpoint) == cfg.target_root)
    {
        return Err(fail(
            "guard-target",
            &format!("{} is already a mountpoint", cfg.target_root.display()),
        ));
    }
    // --- 4. existing table (alongside only) + layout ---
    let existing = match &plan.layout {
        LayoutKind::Alongside { .. } => Some(read_existing_table(&disk_path, sector_size)?),
        _ => None,
    };
    let (kind, computed) = compute_layout(plan, total_sectors, sector_size, existing.as_ref())?;
    let _ = log.record(
        "compute-layout",
        true,
        &format!(
            "{} table, {} partitions, {} sectors at {} bytes",
            kind.name(),
            computed.len(),
            total_sectors,
            sector_size
        ),
    );
    let mut applied: Vec<AppliedPartition> = Vec::with_capacity(computed.len());
    // Alongside: the new partitions are appended after the
    // existing entries, so their device nodes start at
    // `existing + 1` — see alongside_partition_offset.
    let node_offset = alongside_partition_offset(existing.as_ref(), kind);
    for (i, c) in computed.iter().enumerate() {
        let raw = cfg
            .dev_root
            .join(partition_device(&plan.disk, node_offset + i + 1))
            .display()
            .to_string();
        applied.push(AppliedPartition {
            spec: c.spec.clone(),
            device: raw.clone(),
            raw_device: raw,
            uuid: None,
            luks_uuid: None,
            part_uuid: match kind {
                TableKind::Gpt => Some(dracdisk::gpt::guid_to_string(&c.unique_guid)),
                TableKind::Mbr => None,
            },
            first_lba: c.first_lba,
            last_lba: c.last_lba,
        });
    }
    if cfg.dry_run {
        for (c, a) in computed.iter().zip(applied.iter()) {
            let _ = log.record(
                "dry-run",
                true,
                &format!(
                    "partition {} {}..{} {} {} -> {}",
                    a.raw_device,
                    c.first_lba,
                    c.last_lba,
                    c.spec.fs.name(),
                    c.spec.label.as_deref().unwrap_or(""),
                    c.spec.mountpoint.as_deref().unwrap_or("(swap)"),
                ),
            );
        }
        let _ = log.record("dry-run", true, "no disk was touched");
        return Ok(AppliedLayout {
            disk: plan.disk.clone(),
            table_kind: kind,
            sector_size,
            total_sectors,
            target_root: cfg.target_root.clone(),
            dry_run: true,
            partitions: applied,
        });
    }
    // --- 5. write the partition table ---
    emit(&cfg.progress, ProgressEvent::Started(PHASE_PARTITION));
    {
        let mut dev = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&disk_path)
            .map_err(|e| fail("open-disk", &format!("open {disk_dev}: {e}")))?;
        match kind {
            TableKind::Gpt => {
                let mut entries: Vec<GptWriteEntry> = existing
                    .as_ref()
                    .map(|ex| ex.gpt_entries.clone())
                    .unwrap_or_default();
                entries.extend(computed.iter().map(|c| GptWriteEntry {
                    type_guid: c.type_guid,
                    unique_guid: c.unique_guid,
                    first_lba: c.first_lba,
                    last_lba: c.last_lba,
                    attributes: 0,
                    name: c.spec.label.clone().unwrap_or_default(),
                }));
                let disk_guid = match &existing {
                    Some(ex) => ex.disk_guid,
                    None => random_guid()?,
                };
                write_gpt(&mut dev, sector_size, total_sectors, disk_guid, &entries)
                    .map_err(|e| fail("write-gpt", &e))?;
            }
            TableKind::Mbr => {
                for c in computed.iter() {
                    if c.first_lba > u32::MAX as u64 || c.sectors() > u32::MAX as u64 {
                        return Err(fail(
                            "write-mbr",
                            "partition past the 2 TiB MBR addressing limit",
                        ));
                    }
                }
                let mut entries: Vec<MbrWriteEntry> = existing
                    .as_ref()
                    .map(|ex| ex.mbr_entries.clone())
                    .unwrap_or_default();
                entries.extend(computed.iter().map(|c| MbrWriteEntry {
                    bootable: false,
                    part_type: c.mbr_type,
                    first_lba: c.first_lba as u32,
                    sectors: c.sectors() as u32,
                }));
                let disk_id = random_disk_id().map_err(|e| fail("write-mbr", &e))?;
                let sector = build_mbr_sector_with_id(&entries, disk_id)
                    .map_err(|e| fail("write-mbr", &e))?;
                dev.seek(std::io::SeekFrom::Start(0))
                    .and_then(|_| dev.write_all(&sector))
                    .and_then(|_| dev.flush())
                    .map_err(|e| fail("write-mbr", &format!("write MBR: {e}")))?;
            }
        }
    }
    let _ = log.record(
        "partition-table",
        true,
        &format!("{} table written to {disk_dev}", kind.name()),
    );
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_PARTITION));
    emit(&cfg.progress, ProgressEvent::Started(PHASE_FORMAT));
    // --- 6. kernel re-read + wait for the partition nodes ---
    let ops_cfg = cfg.ops_config();
    reread_partition_table(&disk_path, &ops_cfg).map_err(|e| fail("reread-partitions", &e))?;
    for a in &applied {
        let mut found = false;
        for _ in 0..100 {
            if Path::new(&a.raw_device).exists() {
                found = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if !found {
            return Err(fail(
                "wait-partitions",
                &format!("partition node {} never appeared", a.raw_device),
            ));
        }
    }
    let _ = log.record("reread-partitions", true, "partition nodes present");
    // --- 7. format each partition ---
    let passphrase = plan.encryption_passphrase.clone();
    for a in applied.iter_mut() {
        // One detail line per partition, so a front-end can
        // show what is being formatted right now (never a
        // secret: device, filesystem and mount point only).
        emit(
            &cfg.progress,
            ProgressEvent::Detail(format!(
                "Formatting {} as {} ({})",
                a.raw_device,
                a.spec.fs.name(),
                a.spec.mountpoint.as_deref().unwrap_or("swap")
            )),
        );
        let dev = Path::new(&a.raw_device);
        match a.spec.fs {
            Filesystem::Swap => {
                cmd_mkswap(dev, a.spec.label.as_deref(), &ops_cfg)
                    .map_err(|e| fail("mkswap", &e))?;
                a.uuid = blkid_uuid(dev, &ops_cfg).map_err(|e| fail("blkid", &e))?;
                let _ = log.record(
                    "mkswap",
                    true,
                    &format!(
                        "{} (uuid {})",
                        a.raw_device,
                        a.uuid.as_deref().unwrap_or("?")
                    ),
                );
            }
            _ => {
                let mut fs_dev = a.raw_device.clone();
                if a.spec.encrypted {
                    let pass = passphrase.clone().ok_or_else(|| {
                        fail(
                            "luks-format",
                            "encrypted partition but no passphrase in the plan",
                        )
                    })?;
                    let key = TempKeyFile::create(&pass).map_err(|e| fail("luks-keyfile", &e))?;
                    // KDF budget for the installer: the live media
                    // guest has at most 512 MB RAM (plan §1) and
                    // the build VPS 956 MB, so cryptsetup's 1 GiB
                    // argon2id default would not fit. 128 MiB /
                    // 2 threads / 1 s is the pragmatic floor for
                    // an install-time format; the passphrase, not
                    // the KDF memory, carries the security here.
                    let opts = LuksFormatOpts {
                        label: a.spec.label.clone(),
                        pbkdf_memory: Some(128 * 1024),
                        pbkdf_parallel: Some(2),
                        iter_time: Some(1000),
                        key_file: Some(key.path.clone()),
                        ..LuksFormatOpts::default()
                    };
                    cmd_luks_format(dev, true, &opts, &ops_cfg)
                        .map_err(|e| fail("luks-format", &e))?;
                    a.luks_uuid = blkid_uuid(dev, &ops_cfg).map_err(|e| fail("blkid", &e))?;
                    let _ = log.record(
                        "luks-format",
                        true,
                        &format!(
                            "LUKS2 on {} (uuid {})",
                            a.raw_device,
                            a.luks_uuid.as_deref().unwrap_or("?")
                        ),
                    );
                    cmd_luks_open(dev, LUKS_ROOT_NAME, Some(&key.path), &ops_cfg)
                        .map_err(|e| fail("luks-open", &e))?;
                    // The key file is zeroed + deleted here (end of
                    // the enclosing scope is too late — drop it as
                    // soon as the volume is open).
                    drop(key);
                    fs_dev = format!("/dev/mapper/{LUKS_ROOT_NAME}");
                    a.device = fs_dev.clone();
                    let _ = log.record(
                        "luks-open",
                        true,
                        &format!("{} opened as {fs_dev}", a.raw_device),
                    );
                }
                cmd_mkfs(
                    a.spec.fs.name(),
                    Path::new(&fs_dev),
                    a.spec.label.as_deref(),
                    true,
                    &ops_cfg,
                )
                .map_err(|e| fail("mkfs", &e))?;
                a.uuid = blkid_uuid(Path::new(&fs_dev), &ops_cfg).map_err(|e| fail("blkid", &e))?;
                let _ = log.record(
                    "mkfs",
                    true,
                    &format!(
                        "{} {} on {} (uuid {})",
                        a.spec.fs.name(),
                        a.spec.label.as_deref().unwrap_or(""),
                        fs_dev,
                        a.uuid.as_deref().unwrap_or("?")
                    ),
                );
            }
        }
    }
    // --- 8. mount the target tree (parents before children) ---
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_FORMAT));
    emit(&cfg.progress, ProgressEvent::Started(PHASE_MOUNT));
    std::fs::create_dir_all(&cfg.target_root).map_err(|e| {
        fail(
            "mount-target",
            &format!("create {}: {e}", cfg.target_root.display()),
        )
    })?;
    let mount_order = mount_order(&applied);
    for &i in &mount_order {
        let a = &applied[i];
        let mp = a.spec.mountpoint.clone().unwrap();
        let dir = if mp == "/" {
            cfg.target_root.clone()
        } else {
            cfg.target_root.join(mp.trim_start_matches('/'))
        };
        std::fs::create_dir_all(&dir)
            .map_err(|e| fail("mount-target", &format!("create {}: {e}", dir.display())))?;
        cmd_mount(
            Path::new(&a.device),
            &dir,
            Some(a.spec.fs.name()),
            None,
            &ops_cfg,
        )
        .map_err(|e| fail("mount", &e))?;
        let _ = log.record("mount", true, &format!("{} on {}", a.device, dir.display()));
    }
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_MOUNT));
    // --- 9. the install log survives on the target root ---
    // The copy is fsynced (file + directory): a power cut
    // mid-install must still leave it behind (M7 run 8 — the
    // plain copy never reached the disk before the kill).
    let target_log = cfg.target_root.join("var/log/dracinstall.log");
    match crate::log::copy_to_target(log.path(), &target_log) {
        Ok(_) => {
            let _ = log.record(
                "log-copy",
                true,
                &format!("install log copied to {}", target_log.display()),
            );
        }
        Err(e) => {
            let _ = log.record(
                "log-copy",
                false,
                &format!("could not copy log to {}: {e}", target_log.display()),
            );
        }
    }
    Ok(AppliedLayout {
        disk: plan.disk.clone(),
        table_kind: kind,
        sector_size,
        total_sectors,
        target_root: cfg.target_root.clone(),
        dry_run: false,
        partitions: applied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Edition, InstallPlan};

    fn good_plan() -> InstallPlan {
        let mut p = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        p.user_password = "correct-horse".to_string();
        p
    }

    fn sectors(bytes: u64) -> u64 {
        bytes / 512
    }

    #[test]
    fn layout_uefi_ext4_8gib_exact_sectors() {
        let plan = good_plan();
        let (kind, parts) =
            compute_layout(&plan, sectors(8 * 1024 * 1024 * 1024), 512, None).unwrap();
        assert_eq!(kind, TableKind::Gpt);
        assert_eq!(parts.len(), 3); // EFI + swap + root
                                    // EFI: 512 MiB at LBA 2048.
        assert_eq!(parts[0].first_lba, 2048);
        assert_eq!(parts[0].last_lba, 2048 + 512 * 2048 - 1);
        assert_eq!(parts[0].type_guid, dracdisk::gpt::efi_system_type_guid());
        // Swap: 1 GiB right after.
        assert_eq!(parts[1].first_lba, 2048 + 512 * 2048);
        assert_eq!(parts[1].last_lba, parts[1].first_lba + 1024 * 2048 - 1);
        assert_eq!(parts[1].type_guid, linux_swap_type_guid());
        // Root fills to the last usable LBA (8 GiB disk: 16777182).
        assert_eq!(parts[2].first_lba, parts[1].last_lba + 1);
        assert_eq!(parts[2].last_lba, 16_777_182);
        assert_eq!(parts[2].type_guid, linux_fs_type_guid());
        assert_eq!(parts[2].spec.mountpoint.as_deref(), Some("/"));
    }

    #[test]
    fn layout_bios_mbr_4gib() {
        let mut plan = good_plan();
        plan.efi = false;
        plan.disk_size_bytes = 4 * 1024 * 1024 * 1024;
        let (kind, parts) =
            compute_layout(&plan, sectors(4 * 1024 * 1024 * 1024), 512, None).unwrap();
        assert_eq!(kind, TableKind::Mbr);
        assert_eq!(parts.len(), 2); // swap + root
        assert_eq!(parts[0].first_lba, 2048);
        assert_eq!(parts[0].mbr_type, 0x82);
        assert_eq!(parts[1].first_lba, 2048 + 1024 * 2048);
        assert_eq!(parts[1].last_lba, 4 * 1024 * 1024 * 2 - 1); // last sector
        assert_eq!(parts[1].mbr_type, 0x83);
    }

    #[test]
    fn layout_uefi_encrypted_btrfs() {
        let mut plan = good_plan();
        plan.encrypted = true;
        plan.root_fs = Filesystem::Btrfs;
        plan.edition = Edition::Tui;
        plan.encryption_passphrase = Some("long-enough-pass".to_string());
        plan.encryption_passphrase_confirm = Some("long-enough-pass".to_string());
        let (kind, parts) =
            compute_layout(&plan, sectors(8 * 1024 * 1024 * 1024), 512, None).unwrap();
        assert_eq!(kind, TableKind::Gpt);
        assert_eq!(parts.len(), 4); // EFI + boot + swap + root
        assert_eq!(parts[1].spec.mountpoint.as_deref(), Some("/boot"));
        assert_eq!(parts[3].spec.encrypted, true);
        assert_eq!(parts[3].type_guid, linux_luks_type_guid());
        assert_eq!(parts[3].spec.fs, Filesystem::Btrfs);
    }

    #[test]
    fn layout_alongside_uses_free_region_and_keeps_table() {
        let mut plan = good_plan();
        plan.layout = LayoutKind::Alongside {
            free_start_sector: 4_000_000,
            free_sectors: 8_388_608, // 4 GiB
        };
        let existing = ExistingTable {
            kind: TableKind::Gpt,
            disk_guid: [7u8; 16],
            gpt_entries: vec![GptWriteEntry {
                type_guid: dracdisk::gpt::efi_system_type_guid(),
                unique_guid: [1u8; 16],
                first_lba: 2048,
                last_lba: 1_050_623,
                attributes: 0,
                name: "EFI".to_string(),
            }],
            mbr_entries: Vec::new(),
        };
        let (kind, parts) = compute_layout(
            &plan,
            sectors(16 * 1024 * 1024 * 1024),
            512,
            Some(&existing),
        )
        .unwrap();
        assert_eq!(kind, TableKind::Gpt);
        // First new partition aligns the free start up to 1 MiB.
        assert_eq!(parts[0].first_lba, 4_001_792);
        // Root fills to the free region's end, not the disk's end.
        assert_eq!(parts[2].last_lba, 4_000_000 + 8_388_608 - 1);
    }

    #[test]
    fn alongside_partition_offset_counts_existing_entries() {
        // Regression test for the M7 dual-boot design finding:
        // an alongside install on a disk with N existing
        // partitions must name its new partitions N+1.. —
        // naming them 1.. formats the seeded partitions.
        assert_eq!(alongside_partition_offset(None, TableKind::Gpt), 0);
        assert_eq!(alongside_partition_offset(None, TableKind::Mbr), 0);
        let gpt_two = ExistingTable {
            kind: TableKind::Gpt,
            disk_guid: [7u8; 16],
            gpt_entries: vec![
                GptWriteEntry {
                    type_guid: dracdisk::gpt::efi_system_type_guid(),
                    unique_guid: [1u8; 16],
                    first_lba: 2048,
                    last_lba: 1_050_623,
                    attributes: 0,
                    name: "EFI".to_string(),
                },
                GptWriteEntry {
                    type_guid: linux_fs_type_guid(),
                    unique_guid: [2u8; 16],
                    first_lba: 1_050_624,
                    last_lba: 3_000_000,
                    attributes: 0,
                    name: "Windows".to_string(),
                },
            ],
            mbr_entries: Vec::new(),
        };
        assert_eq!(
            alongside_partition_offset(Some(&gpt_two), TableKind::Gpt),
            2
        );
        // The offset follows the table kind being written,
        // not whichever list happens to be populated.
        assert_eq!(
            alongside_partition_offset(Some(&gpt_two), TableKind::Mbr),
            0
        );
        let mbr_one = ExistingTable {
            kind: TableKind::Mbr,
            disk_guid: [0u8; 16],
            gpt_entries: Vec::new(),
            mbr_entries: vec![MbrWriteEntry {
                bootable: false,
                part_type: 0x83,
                first_lba: 2048,
                sectors: 1_048_576,
            }],
        };
        assert_eq!(
            alongside_partition_offset(Some(&mbr_one), TableKind::Mbr),
            1
        );
    }

    #[test]
    fn layout_rejects_region_too_small_after_alignment() {
        let mut plan = good_plan();
        plan.layout = LayoutKind::Alongside {
            free_start_sector: 2049, // 1 sector past alignment
            free_sectors: 1024,      // 512 KiB
        };
        let existing = ExistingTable {
            kind: TableKind::Gpt,
            disk_guid: [7u8; 16],
            gpt_entries: Vec::new(),
            mbr_entries: Vec::new(),
        };
        assert!(compute_layout(
            &plan,
            sectors(16 * 1024 * 1024 * 1024),
            512,
            Some(&existing)
        )
        .is_err());
    }

    #[test]
    fn mounted_check_distinguishes_loop1_from_loop10() {
        // Regression test for the M2 verify run 1 failure: the
        // VPS mounts snap squashfs images on /dev/loop0..loop11,
        // so /dev/loop10 is mounted while /dev/loop1 is a free
        // target disk. The old prefix check mistook loop10 for a
        // partition of loop1 and refused every loop image.
        let dir = std::env::temp_dir().join(format!("p9m2-mounts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mounts"),
            "/dev/loop10 /snap/snapd/28332 squashfs ro 0 0\n/dev/sda1 / ext4 rw 0 0\n",
        )
        .unwrap();
        assert!(!device_or_partition_mounted(&dir, "/dev/loop1"));
        assert!(device_or_partition_mounted(&dir, "/dev/sda"));
        assert!(device_or_partition_mounted(&dir, "/dev/loop10"));
        std::fs::write(dir.join("mounts"), "/dev/loop1p1 /mnt/x ext4 rw 0 0\n").unwrap();
        assert!(device_or_partition_mounted(&dir, "/dev/loop1"));
        std::fs::write(dir.join("mounts"), "/dev/nvme0n1p2 /mnt/y ext4 rw 0 0\n").unwrap();
        assert!(device_or_partition_mounted(&dir, "/dev/nvme0n1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partition_device_names() {
        assert_eq!(partition_device("sda", 1), "sda1");
        assert_eq!(partition_device("vda", 2), "vda2");
        assert_eq!(partition_device("nvme0n1", 1), "nvme0n1p1");
        assert_eq!(partition_device("mmcblk0", 3), "mmcblk0p3");
        assert_eq!(partition_device("loop0", 1), "loop0p1");
    }

    #[test]
    fn type_guid_and_mbr_type_mapping() {
        let efi = PartitionSpec {
            mountpoint: Some("/boot/efi".to_string()),
            fs: Filesystem::Fat32,
            size_mib: Some(512),
            encrypted: false,
            label: Some("EFI".to_string()),
        };
        assert_eq!(type_guid_for(&efi), dracdisk::gpt::efi_system_type_guid());
        assert_eq!(mbr_type_for(&efi), 0x0C);
        let swap = PartitionSpec {
            mountpoint: None,
            fs: Filesystem::Swap,
            size_mib: Some(1024),
            encrypted: false,
            label: Some("dracos-swap".to_string()),
        };
        assert_eq!(type_guid_for(&swap), linux_swap_type_guid());
        assert_eq!(mbr_type_for(&swap), 0x82);
        let luks_root = PartitionSpec {
            mountpoint: Some("/".to_string()),
            fs: Filesystem::Btrfs,
            size_mib: None,
            encrypted: true,
            label: Some("dracos-root".to_string()),
        };
        assert_eq!(type_guid_for(&luks_root), linux_luks_type_guid());
        assert_eq!(mbr_type_for(&luks_root), 0x83);
    }

    fn applied_part(mountpoint: Option<&str>, fs: Filesystem) -> AppliedPartition {
        AppliedPartition {
            spec: PartitionSpec {
                mountpoint: mountpoint.map(|m| m.to_string()),
                fs,
                size_mib: None,
                encrypted: false,
                label: None,
            },
            device: "/dev/loop0p1".to_string(),
            raw_device: "/dev/loop0p1".to_string(),
            uuid: None,
            luks_uuid: None,
            part_uuid: None,
            first_lba: 2048,
            last_lba: 4096,
        }
    }

    #[test]
    fn mount_order_parents_before_children() {
        // The encrypted UEFI layout in partition order is EFI
        // (/boot/efi), boot (/boot), swap (no mountpoint), root
        // (/). The old slash-count key gave / and /boot the
        // same key (1), so the stable sort kept /boot first and
        // the root mount hid it (M2 verify run 3: /boot
        // unreachable by path, loop stayed attached).
        let parts = vec![
            applied_part(Some("/boot/efi"), Filesystem::Fat32),
            applied_part(Some("/boot"), Filesystem::Ext4),
            applied_part(None, Filesystem::Swap),
            applied_part(Some("/"), Filesystem::Ext4),
        ];
        let order = mount_order(&parts);
        let points: Vec<&str> = order
            .iter()
            .map(|&i| parts[i].spec.mountpoint.as_deref().unwrap())
            .collect();
        assert_eq!(points, vec!["/", "/boot", "/boot/efi"]);
    }

    #[test]
    fn layout_json_round_trip() {
        // The CLI chains apply-layout into install through
        // this file, so the round-trip must be exact — including
        // UUIDs, the LUKS UUID, and a label with characters
        // that need escaping.
        let layout = AppliedLayout {
            disk: "nvme0n1".to_string(),
            table_kind: TableKind::Gpt,
            sector_size: 512,
            total_sectors: 33_554_432,
            target_root: PathBuf::from("/mnt/dracos-install"),
            dry_run: false,
            partitions: vec![
                AppliedPartition {
                    spec: PartitionSpec {
                        mountpoint: Some("/boot/efi".to_string()),
                        fs: Filesystem::Fat32,
                        size_mib: Some(512),
                        encrypted: false,
                        label: Some("EFI".to_string()),
                    },
                    device: "/dev/nvme0n1p1".to_string(),
                    raw_device: "/dev/nvme0n1p1".to_string(),
                    uuid: Some("ABCD-1234".to_string()),
                    luks_uuid: None,
                    part_uuid: Some("11111111-2222-3333-4444-555555555555".to_string()),
                    first_lba: 2048,
                    last_lba: 1_050_623,
                },
                AppliedPartition {
                    spec: PartitionSpec {
                        mountpoint: Some("/".to_string()),
                        fs: Filesystem::Btrfs,
                        size_mib: None,
                        encrypted: true,
                        label: Some("dracos-\"root\" \\ test".to_string()),
                    },
                    device: "/dev/mapper/dracos-root".to_string(),
                    raw_device: "/dev/nvme0n1p2".to_string(),
                    uuid: Some("FS-UUID".to_string()),
                    luks_uuid: Some("LUKS-UUID".to_string()),
                    part_uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_string()),
                    first_lba: 1_050_624,
                    last_lba: 33_554_399,
                },
            ],
        };
        let text = layout.to_json();
        let back = AppliedLayout::from_json(&text).unwrap();
        assert_eq!(back.disk, "nvme0n1");
        assert_eq!(back.table_kind, TableKind::Gpt);
        assert_eq!(back.total_sectors, 33_554_432);
        assert_eq!(back.target_root, PathBuf::from("/mnt/dracos-install"));
        assert_eq!(back.partitions.len(), 2);
        assert_eq!(back.partitions[0].uuid.as_deref(), Some("ABCD-1234"));
        assert_eq!(
            back.partitions[1].spec.label.as_deref(),
            Some("dracos-\"root\" \\ test")
        );
        assert_eq!(back.partitions[1].luks_uuid.as_deref(), Some("LUKS-UUID"));
        assert_eq!(back.partitions[1].device, "/dev/mapper/dracos-root");
        // Malformed layouts are refused, not half-parsed.
        assert!(AppliedLayout::from_json("not json").is_err());
        assert!(AppliedLayout::from_json("{\"disk\": \"vda\"}").is_err());
        assert!(AppliedLayout::from_json(
            "{\"disk\":\"vda\",\"table_kind\":\"apple\",\"sector_size\":512,\"total_sectors\":1,\"target_root\":\"/mnt/x\",\"dry_run\":false,\"partitions\":[]}"
        )
        .is_err());
    }
}
