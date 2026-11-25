//! `/proc/mounts` and `/proc/filesystems` parsing.
//!
//! Read-only. Mountpoints and device names in `/proc/mounts` use octal
//! escapes (`\040` space, `\011` tab, `\012` newline, `\134` backslash),
//! which [`unescape_mount_field`] decodes.

use std::fs;
use std::io;
use std::path::Path;

/// One mounted filesystem, from a `/proc/mounts` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub device: String,
    pub mountpoint: String,
    pub fstype: String,
    /// Comma-separated mount options, as printed.
    pub options: String,
}

/// One filesystem type, from a `/proc/filesystems` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filesystem {
    pub name: String,
    /// `nodev` filesystems (proc, sysfs, …) have no block device.
    pub nodev: bool,
}

/// Decode the octal escapes `/proc/mounts` uses in device and mountpoint
/// fields: `\040` → space, `\011` → tab, `\012` → newline, `\134` →
/// backslash. Any other `\X` sequence passes through as `X`.
pub fn unescape_mount_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut digits = String::new();
        while digits.len() < 3 {
            match chars.peek() {
                Some(d) if d.is_ascii_digit() && *d < '8' => {
                    digits.push(*d);
                    chars.next();
                }
                _ => break,
            }
        }
        if digits.len() == 3 {
            let v = u8::from_str_radix(&digits, 8).unwrap_or(b'?');
            out.push(v as char);
        } else {
            // Malformed escape: keep the consumed digits verbatim.
            out.push_str(&digits);
        }
    }
    out
}

/// Parse the contents of `/proc/mounts` (one mount per line, six fields).
/// Malformed lines are skipped, never fatal.
pub fn parse_mounts(text: &str) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        mounts.push(Mount {
            device: unescape_mount_field(fields[0]),
            mountpoint: unescape_mount_field(fields[1]),
            fstype: fields[2].to_string(),
            options: fields[3].to_string(),
        });
    }
    mounts
}

/// Parse the contents of `/proc/filesystems` (one type per line, an
/// optional leading `nodev`).
pub fn parse_filesystems(text: &str) -> Vec<Filesystem> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix("nodev") {
            let name = name.trim();
            if !name.is_empty() {
                out.push(Filesystem {
                    name: name.to_string(),
                    nodev: true,
                });
            }
        } else {
            out.push(Filesystem {
                name: line.to_string(),
                nodev: false,
            });
        }
    }
    out
}

/// Read `/proc/mounts` under `proc_root` (default `/proc`).
pub fn read_mounts(proc_root: &Path) -> io::Result<Vec<Mount>> {
    Ok(parse_mounts(&fs::read_to_string(proc_root.join("mounts"))?))
}

/// Read `/proc/filesystems` under `proc_root` (default `/proc`).
pub fn read_filesystems(proc_root: &Path) -> io::Result<Vec<Filesystem>> {
    Ok(parse_filesystems(&fs::read_to_string(
        proc_root.join("filesystems"),
    )?))
}
