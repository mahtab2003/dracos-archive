//! Disk probe (Phase 9 M1).
//!
//! Read-only summary of a target disk for the installer UI:
//! the block device as sysfs reports it, the partition table
//! kind (if any), and the partitions with their sizes. All
//! roots are configurable so host tests can run against a
//! fabricated sysfs tree, following `dracdisk::sysfs`.

use std::path::{Path, PathBuf};

use dracdisk::sysfs::{find_block_device, BlockDevice};
use dracdisk::{detect_table, PartitionTable};

/// What the installer knows about a candidate target disk.
#[derive(Debug, Clone)]
pub struct DiskProbe {
    /// The block device (size, partitions from sysfs).
    pub device: BlockDevice,
    /// Partition-table kind, when the disk has a readable one:
    /// `"gpt"`, `"mbr"`, or `None` for a blank/unreadable disk.
    pub table_kind: Option<String>,
    /// Number of partitions the table itself reports (may
    /// differ from sysfs when the kernel has not re-read it).
    pub table_partitions: usize,
}

impl DiskProbe {
    /// Size in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.device.size_bytes()
    }

    /// Human-readable one-liner for the TUI's disk list, e.g.
    /// `vda — 8.0G — gpt — 3 partitions`.
    pub fn summary(&self) -> String {
        let table = self.table_kind.as_deref().unwrap_or("no table");
        format!(
            "{} — {} — {} — {} partition{}",
            self.device.name,
            dracdisk::human_size(self.size_bytes()),
            table,
            self.device.partitions.len(),
            if self.device.partitions.len() == 1 {
                ""
            } else {
                "s"
            }
        )
    }
}

/// Probe one disk by name (`vda`, `sda`, …) against a sysfs
/// root and a device root. The table is read from
/// `<dev_root>/<name>`; a missing or unreadable table is NOT
/// an error — a blank disk is a valid install target — it
/// just yields `table_kind: None`.
pub fn probe_disk(sys_root: &Path, dev_root: &Path, name: &str) -> Result<DiskProbe, String> {
    let device = find_block_device(sys_root, name)
        .map_err(|e| {
            format!(
                "cannot list block devices under {}: {e}",
                sys_root.display()
            )
        })?
        .ok_or_else(|| format!("no block device named '{name}'"))?;
    let dev_path: PathBuf = dev_root.join(name);
    let (table_kind, table_partitions) = match detect_table(&dev_path, 512) {
        Ok(PartitionTable::Gpt(t)) => (Some("gpt".to_string()), t.entries.len()),
        Ok(PartitionTable::Mbr(t)) => (
            Some("mbr".to_string()),
            t.entries.iter().filter(|e| e.part_type != 0).count(),
        ),
        Err(_) => (None, 0),
    };
    Ok(DiskProbe {
        device,
        table_kind,
        table_partitions,
    })
}

/// List every whole disk (not partition) under a sysfs root:
/// entries in `/sys/block` whose name does not look like a
/// partition of another device. Loop devices are included —
/// the installer runs its tests against them.
pub fn list_disks(sys_root: &Path) -> Result<Vec<BlockDevice>, String> {
    let dir = sys_root.join("block");
    let mut out = Vec::new();
    let entries =
        std::fs::read_dir(&dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        // Skip partitions: sysfs puts them under their disk's
        // directory, not at the top level — but a fabricated
        // tree or a `dm-`/`md` device can still confuse us, so
        // only accept names that parse as whole disks.
        if name.starts_with("dm-") || name.starts_with("md") {
            continue;
        }
        if let Some(dev) =
            find_block_device(sys_root, &name).map_err(|e| format!("cannot read {name}: {e}"))?
        {
            out.push(dev);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture_sysfs() -> PathBuf {
        // A fabricated /sys/block tree: vda (8 GiB, 2 partitions)
        // and sda (4 GiB, blank).
        let dir = std::env::temp_dir().join("dracinstall-probe-test");
        let _ = fs::remove_dir_all(&dir);
        for (disk, sectors, parts) in [
            (
                "vda",
                16_777_216u64,
                vec![
                    ("vda1", 2048u64, 1_048_576u64),
                    ("vda2", 1_050_624, 15_726_592),
                ],
            ),
            ("sda", 8_388_608u64, vec![]),
        ] {
            let d = dir.join("block").join(disk);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("size"), format!("{sectors}\n")).unwrap();
            fs::write(d.join("dev"), "253:0\n").unwrap();
            fs::write(d.join("queue/rotational"), "0\n").unwrap_or_else(|_| {
                fs::create_dir_all(d.join("queue")).unwrap();
                fs::write(d.join("queue/rotational"), "0\n").unwrap();
            });
            for (pname, start, size) in parts {
                let p = d.join(pname);
                fs::create_dir_all(&p).unwrap();
                fs::write(p.join("partition"), "1\n").unwrap();
                fs::write(p.join("start"), format!("{start}\n")).unwrap();
                fs::write(p.join("size"), format!("{size}\n")).unwrap();
                fs::write(p.join("dev"), "253:1\n").unwrap();
            }
        }
        dir
    }

    #[test]
    fn list_and_probe_fixture() {
        let sys = fixture_sysfs();
        let disks = list_disks(&sys).unwrap();
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].name, "sda");
        assert_eq!(disks[1].name, "vda");
        assert_eq!(disks[1].size_bytes(), 16_777_216 * 512);
        assert_eq!(disks[1].partitions.len(), 2);
        // No device files under the fake dev root: blank table.
        let probe = probe_disk(&sys, &std::env::temp_dir(), "vda").unwrap();
        assert_eq!(probe.table_kind, None);
        assert_eq!(probe.table_partitions, 0);
        assert!(probe.summary().contains("vda"));
        assert!(probe.summary().contains("no table"));
        assert!(probe_disk(&sys, &std::env::temp_dir(), "nvme9").is_err());
        let _ = fs::remove_dir_all(&sys);
    }
}
