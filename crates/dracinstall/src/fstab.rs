//! `/etc/fstab` generation (Phase 9 M1).
//!
//! The installer writes fstab for the target root from the
//! applied layout: every mounted partition gets one line, keyed
//! by filesystem UUID (stable across device renames), with
//! `defaults` plus the filesystem-appropriate extras. Swap gets
//! a `none … swap sw` line. Nothing here touches a disk — the
//! caller writes the returned text into `<target>/etc/fstab`.

use crate::plan::Filesystem;

/// One fstab line's worth of data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FstabEntry {
    /// Device identifier: `UUID=<uuid>` when the UUID is known,
    /// otherwise a `/dev/<name>` fallback (the installer prefers
    /// UUIDs; the fallback exists so a plan can still be shown
    /// before formatting has produced UUIDs).
    pub device: String,
    /// Mount point (`/` , `/boot`, `/home`, …; `none` for swap).
    pub mountpoint: String,
    /// Filesystem type as fstab spells it (`ext4`, `btrfs`,
    /// `xfs`, `vfat`, `swap`).
    pub fstype: String,
    /// Mount options, comma-separated, no spaces.
    pub options: String,
    /// Dump flag (0: never dumped; 1: root only).
    pub dump: u8,
    /// fsck pass number (1: root, 2: other filesystems, 0: none).
    pub pass: u8,
}

/// Default mount options per filesystem. `relatime` is the
/// kernel default and is spelled out so the file is explicit;
/// btrfs gets `compress=zstd` (the Phase 4 snapshot design
/// assumes compression is on); FAT32 gets the UTF-8 + umask
/// treatment the EFI partition needs to be readable.
pub fn default_options(fs: Filesystem) -> &'static str {
    match fs {
        Filesystem::Ext4 => "defaults",
        Filesystem::Btrfs => "defaults,compress=zstd",
        Filesystem::Xfs => "defaults",
        Filesystem::Fat32 => "defaults,utf8,umask=0077",
        Filesystem::Swap => "sw",
    }
}

/// Build one fstab entry for a mounted partition. `uuid` is
/// the filesystem UUID read back after formatting (e.g. from
/// `blkid`); when `None`, the `/dev/<device>` fallback is used
/// and the caller is expected to rewrite the file once the
/// UUID is known.
pub fn entry_for(
    device: &str,
    uuid: Option<&str>,
    mountpoint: &str,
    fs: Filesystem,
) -> Result<FstabEntry, String> {
    if device.is_empty() {
        return Err("fstab entry needs a device name".to_string());
    }
    if !mountpoint.starts_with('/') {
        return Err(format!("mount point '{mountpoint}' is not absolute"));
    }
    if mountpoint.contains(|c: char| c.is_whitespace()) {
        return Err(format!("mount point '{mountpoint}' contains whitespace"));
    }
    if let Some(u) = uuid {
        if u.is_empty() || u.contains(|c: char| c.is_whitespace()) {
            return Err("filesystem UUID must not be empty or contain whitespace".to_string());
        }
    }
    let (dump, pass) = if mountpoint == "/" { (1, 1) } else { (0, 2) };
    Ok(FstabEntry {
        device: match uuid {
            Some(u) => format!("UUID={u}"),
            None => format!("/dev/{device}"),
        },
        mountpoint: mountpoint.to_string(),
        fstype: fs.name().to_string(),
        options: default_options(fs).to_string(),
        dump,
        pass,
    })
}

/// Build the swap line for a swap partition.
pub fn swap_entry(device: &str, uuid: Option<&str>) -> Result<FstabEntry, String> {
    if device.is_empty() {
        return Err("fstab entry needs a device name".to_string());
    }
    Ok(FstabEntry {
        device: match uuid {
            Some(u) => format!("UUID={u}"),
            None => format!("/dev/{device}"),
        },
        mountpoint: "none".to_string(),
        fstype: "swap".to_string(),
        options: "sw".to_string(),
        dump: 0,
        pass: 0,
    })
}

/// Validate a set of entries before rendering: exactly one
/// root, no duplicate mount points, no whitespace anywhere a
/// field would break the file's columns.
pub fn validate_entries(entries: &[FstabEntry]) -> Result<(), String> {
    let mut roots = 0;
    let mut mounts: Vec<&str> = Vec::new();
    for e in entries {
        for field in [&e.device, &e.mountpoint, &e.fstype, &e.options] {
            if field.is_empty() || field.contains(|c: char| c.is_whitespace()) {
                return Err(format!(
                    "fstab field '{field}' is empty or contains whitespace"
                ));
            }
        }
        if e.mountpoint == "/" {
            roots += 1;
        }
        if e.mountpoint != "none" {
            if mounts.contains(&e.mountpoint.as_str()) {
                return Err(format!(
                    "mount point '{}' appears twice in fstab",
                    e.mountpoint
                ));
            }
            mounts.push(e.mountpoint.as_str());
        }
    }
    if roots != 1 {
        return Err(format!(
            "fstab must have exactly one root entry, found {roots}"
        ));
    }
    Ok(())
}

/// Render entries as `/etc/fstab` text: the dracOS header
/// comment, then one line per entry, columns separated by a
/// single tab. The header records that the file is generated
/// by the installer so a hand-edited file is never silently
/// overwritten (M3 checks for the marker before rewriting).
pub fn generate_fstab(entries: &[FstabEntry]) -> Result<String, String> {
    validate_entries(entries)?;
    let mut out = String::from(
        "# /etc/fstab — generated by dracinstall; edit with care\n\
         # <device> <mountpoint> <fstype> <options> <dump> <pass>\n",
    );
    for e in entries {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            e.device, e.mountpoint, e.fstype, e.options, e.dump, e.pass
        ));
    }
    Ok(out)
}

/// True when fstab text carries the installer marker (i.e. it
/// was generated by us and may be regenerated on reinstall).
pub fn is_generated(text: &str) -> bool {
    text.lines()
        .next()
        .map(|l| l.contains("generated by dracinstall"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_entry_defaults() {
        let e = entry_for("vda3", Some("1234-ABCD"), "/", Filesystem::Ext4).unwrap();
        assert_eq!(e.device, "UUID=1234-ABCD");
        assert_eq!(e.dump, 1);
        assert_eq!(e.pass, 1);
        let b = entry_for("vda3", Some("1234-ABCD"), "/", Filesystem::Btrfs).unwrap();
        assert_eq!(b.options, "defaults,compress=zstd");
    }

    #[test]
    fn device_fallback_without_uuid() {
        let e = entry_for("vda2", None, "/boot", Filesystem::Ext4).unwrap();
        assert_eq!(e.device, "/dev/vda2");
    }

    #[test]
    fn efi_and_swap_lines() {
        let e = entry_for("vda1", Some("ABCD-1234"), "/boot/efi", Filesystem::Fat32).unwrap();
        assert_eq!(e.fstype, "vfat");
        assert_eq!(e.pass, 2);
        let s = swap_entry("vda4", None).unwrap();
        assert_eq!(s.mountpoint, "none");
        assert_eq!(s.fstype, "swap");
    }

    #[test]
    fn full_fstab_renders_and_validates() {
        let entries = vec![
            entry_for("vda3", Some("1111"), "/", Filesystem::Ext4).unwrap(),
            entry_for("vda2", Some("2222"), "/boot", Filesystem::Ext4).unwrap(),
            entry_for("vda1", Some("3333"), "/boot/efi", Filesystem::Fat32).unwrap(),
            swap_entry("vda4", Some("4444")).unwrap(),
        ];
        let text = generate_fstab(&entries).unwrap();
        assert!(is_generated(&text));
        assert!(text.contains("UUID=1111\t/\text4\tdefaults\t1\t1"));
        assert!(text.contains("UUID=4444\tnone\tswap\tsw\t0\t0"));
    }

    #[test]
    fn validation_catches_missing_root_and_duplicates() {
        let no_root = vec![entry_for("vda1", None, "/boot", Filesystem::Ext4).unwrap()];
        assert!(generate_fstab(&no_root).is_err());
        let dup = vec![
            entry_for("vda3", None, "/", Filesystem::Ext4).unwrap(),
            entry_for("vda2", None, "/", Filesystem::Ext4).unwrap(),
        ];
        assert!(generate_fstab(&dup).is_err());
    }

    #[test]
    fn bad_inputs_rejected() {
        assert!(entry_for("", None, "/", Filesystem::Ext4).is_err());
        assert!(entry_for("vda1", None, "boot", Filesystem::Ext4).is_err());
        assert!(entry_for("vda1", Some("has space"), "/", Filesystem::Ext4).is_err());
    }
}
