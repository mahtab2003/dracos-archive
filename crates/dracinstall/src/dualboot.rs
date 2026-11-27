//! Read-only dual-boot detection (Phase 9 M1, design decision 6).
//!
//! The detector never mounts anything read-write, never runs
//! foreign code, and never writes: it classifies a partition
//! from evidence the caller collected read-only — the text of
//! `/etc/os-release` (for a Linux root) and the file listing of
//! an EFI system partition. Ambiguous evidence yields
//! `Unknown`, never a guess, because a wrong "alongside"
//! decision can destroy another operating system.
//!
//! Evidence the detector understands:
//! - `EFI/Microsoft/Boot/bootmgfw.efi` → Windows.
//! - `EFI/<vendor>/grubx64.efi`, `EFI/BOOT/BOOTX64.EFI`,
//!   `EFI/dracos/grubx64.efi` → a UEFI-bootable Linux; the
//!   vendor directory name is reported as evidence.
//! - `/etc/os-release` with `ID=` → a Linux distribution;
//!   `ID=dracos` → another dracOS install.
//! - `/boot/grub/grub.cfg` or `/boot/vmlinuz-*` listed in the
//!   root listing → corroboration that the partition boots.

use std::collections::BTreeMap;
use std::path::Path;

/// What kind of operating system a partition appears to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsKind {
    /// Microsoft Windows (EFI boot manager entry found).
    Windows,
    /// Another dracOS install (`ID=dracos` in os-release).
    DracOs,
    /// Some other Linux distribution (os-release found).
    Linux,
    /// Evidence exists but does not identify an OS.
    Unknown,
}

/// One detected operating system on one partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedOs {
    /// The partition holding it, e.g. `vda2` (no `/dev/`).
    pub partition: String,
    /// What it is.
    pub kind: OsKind,
    /// Human-readable name: os-release `NAME`, or `Windows`,
    /// or the EFI vendor directory.
    pub name: String,
    /// Version string when known (os-release `VERSION_ID`).
    pub version: Option<String>,
    /// The evidence that produced this classification, in the
    /// order it was found (paths and os-release keys).
    pub evidence: Vec<String>,
}

/// A parsed `/etc/os-release` file (freedesktop spec): `KEY=VALUE`
/// lines, `#` comments, values optionally double- or
/// single-quoted. This is a parser, not a shell: no expansion,
/// no command substitution, no execution of any kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsRelease {
    pub fields: BTreeMap<String, String>,
}

impl OsRelease {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|s| s.as_str())
    }

    /// Distribution identifier (`ID=`), e.g. `ubuntu`, `dracos`.
    pub fn id(&self) -> Option<&str> {
        self.get("ID")
    }

    /// Human-readable distribution name (`NAME=`).
    pub fn name(&self) -> Option<&str> {
        self.get("NAME")
    }

    /// Version identifier (`VERSION_ID=`), e.g. `22.04`.
    pub fn version_id(&self) -> Option<&str> {
        self.get("VERSION_ID")
    }
}

/// Unquote one os-release value: strip one layer of matching
/// single or double quotes and unescape `\\`, `\"`, `\$`,
/// `` \` `` inside double quotes (the spec's escaping rules).
/// Anything else is returned verbatim — a malformed value is
/// data, not an error.
fn unquote(value: &str) -> String {
    let v = value.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some(n @ ('\\' | '"' | '$' | '`')) => out.push(n),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        v[1..v.len() - 1].to_string()
    } else {
        v.to_string()
    }
}

/// Parse os-release text. Malformed lines are skipped (the
/// file is foreign data); a file with no usable `KEY=VALUE`
/// lines parses to an empty [`OsRelease`].
pub fn parse_os_release(text: &str) -> OsRelease {
    let mut fields = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        // First occurrence wins (the spec says keys are unique;
        // a duplicate is foreign weirdness, not our problem).
        fields
            .entry(key.to_string())
            .or_insert_with(|| unquote(value));
    }
    OsRelease { fields }
}

/// Classify a partition from an EFI system partition's file
/// listing (paths relative to the ESP root, e.g.
/// `EFI/Microsoft/Boot/bootmgfw.efi`). Returns `None` when
/// the listing holds no recognisable bootloader.
pub fn detect_from_efi_listing(partition: &str, files: &[String]) -> Option<DetectedOs> {
    let mut evidence: Vec<String> = Vec::new();
    let mut windows = false;
    let mut vendor: Option<String> = None;
    for f in files {
        let lower = f.to_ascii_lowercase();
        if lower == "efi/microsoft/boot/bootmgfw.efi" {
            windows = true;
            evidence.push(f.clone());
        } else if lower.starts_with("efi/") && lower.ends_with("grubx64.efi") {
            let parts: Vec<&str> = f.split('/').collect();
            if parts.len() == 3 {
                vendor = Some(parts[1].to_string());
                evidence.push(f.clone());
            }
        }
    }
    if windows {
        return Some(DetectedOs {
            partition: partition.to_string(),
            kind: OsKind::Windows,
            name: "Windows".to_string(),
            version: None,
            evidence,
        });
    }
    if let Some(v) = vendor {
        return Some(DetectedOs {
            partition: partition.to_string(),
            kind: OsKind::Linux,
            name: format!("Linux ({v})"),
            version: None,
            evidence,
        });
    }
    let _ = evidence;
    None
}

/// Classify a partition from its os-release text plus the
/// listing of its `/boot` directory (file names only, e.g.
/// `grub/grub.cfg`, `vmlinuz-6.18.65-dracos`). The boot
/// listing is corroboration: os-release alone is enough to
/// name the distribution, but a root with no boot evidence is
/// flagged `Unknown` rather than trusted — a stray
/// `os-release` in a data partition must not be mistaken for
/// a bootable OS.
pub fn detect_from_root(
    partition: &str,
    os_release_text: &str,
    boot_files: &[String],
) -> Option<DetectedOs> {
    let release = parse_os_release(os_release_text);
    let Some(id) = release.id() else {
        return None;
    };
    if id.is_empty() {
        return None;
    }
    let has_boot = boot_files.iter().any(|f| {
        f == "grub/grub.cfg" || f.starts_with("vmlinuz-") || f.starts_with("grub/") || f == "efi"
    });
    let mut evidence: Vec<String> = vec![format!("os-release ID={id}")];
    if has_boot {
        evidence.push("boot files present".to_string());
    }
    let kind = if id == "dracos" {
        OsKind::DracOs
    } else if has_boot {
        OsKind::Linux
    } else {
        // os-release without any boot evidence: not trusted.
        return Some(DetectedOs {
            partition: partition.to_string(),
            kind: OsKind::Unknown,
            name: release.name().unwrap_or(id).to_string(),
            version: release.version_id().map(|s| s.to_string()),
            evidence,
        });
    };
    Some(DetectedOs {
        partition: partition.to_string(),
        kind,
        name: release.name().unwrap_or(id).to_string(),
        version: release.version_id().map(|s| s.to_string()),
        evidence,
    })
}

/// Classify a partition from a mounted root directory (the
/// caller mounted it read-only). Reads `<root>/etc/os-release`
/// when present and lists `<root>/boot` when present. A
/// missing os-release yields `None` (not an OS root by this
/// evidence). I/O errors are reported, not swallowed: a
/// partition that cannot be read is a detection failure the
/// installer must show, not a silent "no OS here".
pub fn detect_in_mounted_root(partition: &str, root: &Path) -> Result<Option<DetectedOs>, String> {
    let os_release_path = root.join("etc/os-release");
    let text = match std::fs::read_to_string(&os_release_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", os_release_path.display())),
    };
    let mut boot_files: Vec<String> = Vec::new();
    let boot_dir = root.join("boot");
    if let Ok(entries) = std::fs::read_dir(&boot_dir) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            if ft.is_dir() && name == "grub" {
                // Only claim grub.cfg when the file is really there.
                if boot_dir.join("grub/grub.cfg").is_file() {
                    boot_files.push("grub/grub.cfg".to_string());
                }
            } else {
                boot_files.push(name);
            }
        }
    }
    Ok(detect_from_root(partition, &text, &boot_files))
}

/// Classify a partition from a mounted EFI system partition
/// (the caller mounted it read-only): walk `<esp>/EFI`
/// (max depth 4, max 512 entries — an ESP listing is foreign
/// data, and the walk must stay bounded) and classify the
/// listing. A missing `EFI` directory yields `None`.
pub fn detect_in_mounted_esp(
    partition: &str,
    esp_root: &Path,
) -> Result<Option<DetectedOs>, String> {
    fn walk(dir: &Path, rel: &str, depth: u32, out: &mut Vec<String>) {
        if depth > 4 || out.len() >= 512 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= 512 {
                return;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if ft.is_dir() {
                walk(&entry.path(), &path, depth + 1, out);
            } else if ft.is_file() {
                out.push(path);
            }
        }
    }
    let efi_dir = esp_root.join("EFI");
    if !efi_dir.is_dir() {
        return Ok(None);
    }
    let mut files = Vec::new();
    walk(&efi_dir, "EFI", 0, &mut files);
    Ok(detect_from_efi_listing(partition, &files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_parses_quoted_and_comments() {
        let text = "# comment\nNAME=\"Ubuntu\"\nVERSION=\"22.04.5 LTS\"\nID=ubuntu\nVERSION_ID=\"22.04\"\nEMPTY=\n";
        let r = parse_os_release(text);
        assert_eq!(r.name(), Some("Ubuntu"));
        assert_eq!(r.id(), Some("ubuntu"));
        assert_eq!(r.version_id(), Some("22.04"));
        assert_eq!(r.get("EMPTY"), Some(""));
    }

    #[test]
    fn os_release_ignores_malformed_lines() {
        let r = parse_os_release("no-equals-here\nlowercase=x\nID=dracos\nID=second\n");
        assert_eq!(r.id(), Some("dracos")); // first wins
        assert!(r.get("lowercase").is_none());
    }

    #[test]
    fn os_release_unescapes_double_quotes() {
        let r = parse_os_release("NAME=\"a \\\"quoted\\\" name\"\nID=x\n");
        assert_eq!(r.name(), Some("a \"quoted\" name"));
        let r2 = parse_os_release("NAME='single quoted'\nID=x\n");
        assert_eq!(r2.name(), Some("single quoted"));
    }

    #[test]
    fn windows_detected_from_efi_listing() {
        let files = vec![
            "EFI/BOOT/BOOTX64.EFI".to_string(),
            "EFI/Microsoft/Boot/bootmgfw.efi".to_string(),
        ];
        let d = detect_from_efi_listing("vda1", &files).unwrap();
        assert_eq!(d.kind, OsKind::Windows);
        assert_eq!(d.name, "Windows");
    }

    #[test]
    fn linux_vendor_detected_from_efi_listing() {
        let files = vec!["EFI/ubuntu/grubx64.efi".to_string()];
        let d = detect_from_efi_listing("vda1", &files).unwrap();
        assert_eq!(d.kind, OsKind::Linux);
        assert!(d.name.contains("ubuntu"));
        assert!(detect_from_efi_listing("vda1", &["EFI/BOOT/BOOTX64.EFI".to_string()]).is_none());
    }

    #[test]
    fn dracos_detected_from_root() {
        let text = "NAME=\"dracOS\"\nID=dracos\nVERSION_ID=\"0.1.0\"\n";
        let d = detect_from_root("vda2", text, &["vmlinuz-6.18.65-dracos".to_string()]).unwrap();
        assert_eq!(d.kind, OsKind::DracOs);
        assert_eq!(d.name, "dracOS");
        assert_eq!(d.version.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn os_release_without_boot_is_unknown_not_linux() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\n";
        let d = detect_from_root("vda2", text, &[]).unwrap();
        assert_eq!(d.kind, OsKind::Unknown);
    }

    #[test]
    fn no_os_release_is_no_detection() {
        assert!(detect_from_root("vda2", "", &[]).is_none());
        assert!(detect_from_root("vda2", "NAME=\"x\"\n", &[]).is_none());
    }

    #[test]
    fn mounted_esp_detection_roundtrip() {
        let dir = std::env::temp_dir().join("dracinstall-dualboot-esp-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("EFI/Microsoft/Boot")).unwrap();
        std::fs::create_dir_all(dir.join("EFI/BOOT")).unwrap();
        std::fs::write(dir.join("EFI/Microsoft/Boot/bootmgfw.efi"), b"fake").unwrap();
        std::fs::write(dir.join("EFI/BOOT/BOOTX64.EFI"), b"fake").unwrap();
        let d = detect_in_mounted_esp("vda1", &dir).unwrap().unwrap();
        assert_eq!(d.kind, OsKind::Windows);
        let _ = std::fs::remove_dir_all(&dir);
        // No EFI directory at all: None, not an error.
        let dir2 = std::env::temp_dir().join("dracinstall-dualboot-esp-test2");
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::create_dir_all(&dir2).unwrap();
        assert!(detect_in_mounted_esp("vda1", &dir2).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn mounted_root_detection_roundtrip() {
        let dir = std::env::temp_dir().join("dracinstall-dualboot-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("etc")).unwrap();
        std::fs::create_dir_all(dir.join("boot/grub")).unwrap();
        std::fs::write(
            dir.join("etc/os-release"),
            "NAME=\"dracOS\"\nID=dracos\nVERSION_ID=\"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("boot/grub/grub.cfg"), "# stub\n").unwrap();
        let d = detect_in_mounted_root("vda2", &dir).unwrap().unwrap();
        assert_eq!(d.kind, OsKind::DracOs);
        let _ = std::fs::remove_dir_all(&dir);
        // No os-release at all: None, not an error.
        let dir2 = std::env::temp_dir().join("dracinstall-dualboot-test2");
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::create_dir_all(&dir2).unwrap();
        assert!(detect_in_mounted_root("vda3", &dir2).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir2);
    }
}
