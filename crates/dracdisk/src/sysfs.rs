//! Block-device listing from sysfs (`/sys/block`).
//!
//! Read-only: only small attribute files are read. Every root is
//! configurable so host tests can run against a fabricated sysfs tree.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One partition of a block device, from its sysfs directory.
#[derive(Debug, Clone)]
pub struct SysfsPartition {
    /// e.g. `vda1`, `sda2`, `nvme0n1p1`.
    pub name: String,
    /// First sector (512-byte units, as the kernel reports it).
    pub start_sector: u64,
    /// Length in sectors.
    pub size_sectors: u64,
    pub major: u32,
    pub minor: u32,
}

/// One block device, from `/sys/block/<name>`.
#[derive(Debug, Clone)]
pub struct BlockDevice {
    /// e.g. `vda`, `sda`, `nvme0n1`, `loop0`.
    pub name: String,
    /// Size in 512-byte sectors (the `size` attribute's unit).
    pub size_sectors: u64,
    pub major: u32,
    pub minor: u32,
    /// `queue/rotational`: true = spinning disk, false = SSD/flash.
    pub rotational: Option<bool>,
    pub removable: Option<bool>,
    /// `device/model`, when the kernel exposes one (absent for virtio-blk).
    pub model: Option<String>,
    pub partitions: Vec<SysfsPartition>,
}

impl BlockDevice {
    /// Size in bytes (sectors are 512 bytes).
    pub fn size_bytes(&self) -> u64 {
        self.size_sectors.saturating_mul(512)
    }
}

fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn read_bool(path: &Path) -> Option<bool> {
    match read_u64(path)? {
        0 => Some(false),
        _ => Some(true),
    }
}

fn read_dev(path: &Path) -> Option<(u32, u32)> {
    let s = fs::read_to_string(path).ok()?;
    let (maj, min) = s.trim().split_once(':')?;
    Some((maj.parse().ok()?, min.parse().ok()?))
}

fn read_partition(dir: &Path, name: &str) -> Option<SysfsPartition> {
    let start_sector = read_u64(&dir.join("start"))?;
    let size_sectors = read_u64(&dir.join("size"))?;
    let (major, minor) = read_dev(&dir.join("dev"))?;
    Some(SysfsPartition {
        name: name.to_string(),
        start_sector,
        size_sectors,
        major,
        minor,
    })
}

fn read_device(dir: &Path, name: &str) -> Option<BlockDevice> {
    let size_sectors = read_u64(&dir.join("size"))?;
    let (major, minor) = read_dev(&dir.join("dev"))?;
    let rotational = read_bool(&dir.join("queue/rotational"));
    let removable = read_bool(&dir.join("removable"));
    let model = fs::read_to_string(dir.join("device/model"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut partitions = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join("partition").exists() {
                continue;
            }
            let part_name = entry.file_name().to_string_lossy().into_owned();
            if let Some(p) = read_partition(&path, &part_name) {
                partitions.push(p);
            }
        }
    }
    partitions.sort_by(|a, b| a.start_sector.cmp(&b.start_sector));
    Some(BlockDevice {
        name: name.to_string(),
        size_sectors,
        major,
        minor,
        rotational,
        removable,
        model,
        partitions,
    })
}

/// List every block device under `sys_root/block`, sorted by name.
/// A device whose `size` or `dev` attribute is unreadable is skipped
/// (it is not a usable block device) rather than failing the whole list.
pub fn list_block_devices(sys_root: &Path) -> io::Result<Vec<BlockDevice>> {
    let block_root = sys_root.join("block");
    let mut devices = Vec::new();
    for entry in fs::read_dir(&block_root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(dev) = read_device(&path, &name) {
            devices.push(dev);
        }
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(devices)
}

/// Find one device by name under `sys_root/block`.
pub fn find_block_device(sys_root: &Path, name: &str) -> io::Result<Option<BlockDevice>> {
    let dir: PathBuf = sys_root.join("block").join(name);
    if !dir.is_dir() {
        return Ok(None);
    }
    Ok(read_device(&dir, name))
}
