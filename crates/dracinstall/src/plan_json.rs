//! Load an [`InstallPlan`] from a JSON file (Phase 9 M2).
//!
//! The file is what the CLI (`dracinstall apply-layout --plan`)
//! and later the TUI (M6) read. It uses the minimal JSON parser
//! in `dracdisk::json` — no external crates. The shape:
//!
//! ```json
//! {
//!   "disk": "vda",
//!   "disk_size_bytes": 8589934592,
//!   "efi": true,
//!   "layout": "erase",
//!   "root_fs": "ext4",
//!   "encrypted": false,
//!   "hostname": "dracos",
//!   "timezone": "Asia/Karachi",
//!   "locale": "en_GB.UTF-8",
//!   "keyboard": "us",
//!   "username": "drac",
//!   "user_password": "correct-horse",
//!   "edition": "tui"
//! }
//! ```
//!
//! Only `disk` and `user_password` are required; everything else
//! defaults to the guided install (`InstallPlan::guided`).
//! `disk_size_bytes` may be omitted or 0 — the CLI then probes
//! the size from sysfs. `layout` is `"erase"`, or
//! `{"alongside": {"free_start_sector": N, "free_sectors": N}}`,
//! or `{"manual": {"partitions": [...]}}` with one object per
//! partition (`mountpoint` (string or null), `fs`, `size_mib`
//! (number or null = fill), `encrypted`, `label`).
//!
//! The encryption passphrase is NEVER read from the plan file:
//! it comes from `--passphrase-file` on the command line, so a
//! plan file left on disk contains no secret. The root password
//! is the same: it comes from `--root-password-file`, never
//! from the plan file.

use std::path::Path;

use dracdisk::json::{parse as parse_json, Json};

use crate::plan::{Edition, Filesystem, InstallPlan, LayoutKind, PartitionSpec};

fn field<'a>(obj: &'a Json, key: &str) -> Option<&'a Json> {
    obj.get(key)
}

fn req_str<'a>(obj: &'a Json, key: &str) -> Result<&'a str, String> {
    match field(obj, key) {
        Some(Json::Str(s)) => Ok(s),
        Some(_) => Err(format!("plan field '{key}' must be a string")),
        None => Err(format!("plan is missing required field '{key}'")),
    }
}

fn opt_str<'a>(obj: &'a Json, key: &str) -> Result<Option<&'a str>, String> {
    match field(obj, key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Str(s)) => Ok(Some(s)),
        Some(_) => Err(format!("plan field '{key}' must be a string")),
    }
}

fn opt_bool(obj: &Json, key: &str) -> Result<Option<bool>, String> {
    match field(obj, key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("plan field '{key}' must be a boolean")),
    }
}

fn opt_u64(obj: &Json, key: &str) -> Result<Option<u64>, String> {
    match field(obj, key) {
        None | Some(Json::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("plan field '{key}' must be a non-negative integer")),
    }
}

fn parse_filesystem(s: &str) -> Result<Filesystem, String> {
    match s {
        "ext4" => Ok(Filesystem::Ext4),
        "btrfs" => Ok(Filesystem::Btrfs),
        "xfs" => Ok(Filesystem::Xfs),
        "vfat" | "fat32" => Ok(Filesystem::Fat32),
        "swap" => Ok(Filesystem::Swap),
        _ => Err(format!(
            "unknown filesystem '{s}' (ext4, btrfs, xfs, fat32, swap)"
        )),
    }
}

fn parse_edition(s: &str) -> Result<Edition, String> {
    match s {
        "core" => Ok(Edition::Core),
        "tui" => Ok(Edition::Tui),
        "desktop" => Ok(Edition::Desktop),
        _ => Err(format!("unknown edition '{s}' (core, tui, desktop)")),
    }
}

fn parse_layout(v: &Json) -> Result<LayoutKind, String> {
    match v {
        Json::Str(s) if s == "erase" => Ok(LayoutKind::EraseDisk),
        Json::Str(s) => Err(format!("unknown layout '{s}' (erase, alongside, manual)")),
        Json::Obj(_) => {
            if let Some(a) = v.get("alongside") {
                let start = a
                    .get("free_start_sector")
                    .and_then(|x| x.as_u64())
                    .ok_or("alongside layout needs free_start_sector")?;
                let sectors = a
                    .get("free_sectors")
                    .and_then(|x| x.as_u64())
                    .ok_or("alongside layout needs free_sectors")?;
                return Ok(LayoutKind::Alongside {
                    free_start_sector: start,
                    free_sectors: sectors,
                });
            }
            if let Some(m) = v.get("manual") {
                let parts = m
                    .get("partitions")
                    .and_then(|x| x.as_array())
                    .ok_or("manual layout needs a partitions array")?;
                let mut out = Vec::with_capacity(parts.len());
                for (i, p) in parts.iter().enumerate() {
                    let mountpoint = match p.get("mountpoint") {
                        None | Some(Json::Null) => None,
                        Some(Json::Str(s)) => Some(s.clone()),
                        Some(_) => {
                            return Err(format!(
                                "manual partition {i}: mountpoint must be a string or null"
                            ))
                        }
                    };
                    let fs = match p.get("fs") {
                        Some(Json::Str(s)) => parse_filesystem(s)?,
                        _ => {
                            return Err(format!(
                            "manual partition {i}: fs is required (ext4, btrfs, xfs, fat32, swap)"
                        ))
                        }
                    };
                    let size_mib = match p.get("size_mib") {
                        None | Some(Json::Null) => None,
                        Some(v) => Some(v.as_u64().ok_or_else(|| {
                            format!("manual partition {i}: size_mib must be a non-negative integer")
                        })?),
                    };
                    let encrypted = p
                        .get("encrypted")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    let label = match p.get("label") {
                        None | Some(Json::Null) => None,
                        Some(Json::Str(s)) => Some(s.clone()),
                        Some(_) => {
                            return Err(format!(
                                "manual partition {i}: label must be a string or null"
                            ))
                        }
                    };
                    out.push(PartitionSpec {
                        mountpoint,
                        fs,
                        size_mib,
                        encrypted,
                        label,
                    });
                }
                return Ok(LayoutKind::Manual { partitions: out });
            }
            Err("layout object must have 'alongside' or 'manual'".to_string())
        }
        _ => Err("layout must be \"erase\" or an object".to_string()),
    }
}

/// Build a plan from a parsed JSON value (shared by the file
/// loader and the tests).
pub fn plan_from_json(v: &Json) -> Result<InstallPlan, String> {
    let disk = req_str(v, "disk")?.to_string();
    let mut plan = InstallPlan::guided(&disk, 0, true);
    if let Some(n) = opt_u64(v, "disk_size_bytes")? {
        plan.disk_size_bytes = n;
    }
    if let Some(b) = opt_bool(v, "efi")? {
        plan.efi = b;
    }
    if let Some(l) = field(v, "layout") {
        plan.layout = parse_layout(l)?;
    }
    if let Some(s) = opt_str(v, "root_fs")? {
        plan.root_fs = parse_filesystem(s)?;
    }
    if let Some(b) = opt_bool(v, "encrypted")? {
        plan.encrypted = b;
    }
    if let Some(s) = opt_str(v, "hostname")? {
        plan.hostname = s.to_string();
    }
    if let Some(s) = opt_str(v, "timezone")? {
        plan.timezone = s.to_string();
    }
    if let Some(s) = opt_str(v, "locale")? {
        plan.locale = s.to_string();
    }
    if let Some(s) = opt_str(v, "keyboard")? {
        plan.keyboard = s.to_string();
    }
    if let Some(s) = opt_str(v, "username")? {
        plan.username = s.to_string();
    }
    if let Some(s) = opt_str(v, "user_full_name")? {
        plan.user_full_name = Some(s.to_string());
    }
    plan.user_password = req_str(v, "user_password")?.to_string();
    if let Some(b) = opt_bool(v, "root_password_set")? {
        plan.root_password_set = b;
    }
    if let Some(s) = opt_str(v, "edition")? {
        plan.edition = parse_edition(s)?;
    }
    Ok(plan)
}

/// Load a plan from the JSON file at `path`.
pub fn load_plan_file(path: &Path) -> Result<InstallPlan, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("read plan file {}: {e}", path.display()))?;
    let value = parse_json(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    plan_from_json(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::validate;

    fn load(text: &str) -> InstallPlan {
        let v = parse_json(text).unwrap();
        plan_from_json(&v).unwrap()
    }

    #[test]
    fn minimal_plan_loads_with_defaults() {
        let p = load(
            r#"{"disk": "vda", "disk_size_bytes": 8589934592, "user_password": "correct-horse"}"#,
        );
        assert_eq!(p.disk, "vda");
        assert!(p.efi); // default
        assert_eq!(p.root_fs, Filesystem::Ext4);
        assert_eq!(p.edition, Edition::Tui);
        assert!(matches!(p.layout, LayoutKind::EraseDisk));
        assert!(validate(&p).is_ok());
    }

    /// Phase 14 M1: the Desktop edition parses from plan JSON.
    #[test]
    fn desktop_edition_parses() {
        let p = load(
            r#"{"disk": "vda", "disk_size_bytes": 17179869184, "user_password": "correct-horse", "edition": "desktop"}"#,
        );
        assert_eq!(p.edition, Edition::Desktop);
        assert!(validate(&p).is_ok());
    }

    #[test]
    fn full_plan_round_trips() {
        let p = load(
            r#"{
              "disk": "nvme0n1", "disk_size_bytes": 17179869184, "efi": false,
              "root_fs": "btrfs", "encrypted": true,
              "hostname": "vault", "timezone": "Asia/Karachi",
              "locale": "en_GB.UTF-8", "keyboard": "gb",
              "username": "mahtab", "user_password": "correct-horse",
              "edition": "core"
            }"#,
        );
        assert_eq!(p.disk, "nvme0n1");
        assert!(!p.efi);
        assert_eq!(p.root_fs, Filesystem::Btrfs);
        assert!(p.encrypted);
        assert_eq!(p.hostname, "vault");
        assert_eq!(p.timezone, "Asia/Karachi");
        assert_eq!(p.edition, Edition::Core);
        // Encrypted without a passphrase fails validation — the
        // passphrase comes from --passphrase-file, not the JSON.
        assert!(validate(&p).is_err());
    }

    #[test]
    fn alongside_and_manual_layouts_parse() {
        let p = load(
            r#"{"disk": "sda", "disk_size_bytes": 17179869184,
                "user_password": "correct-horse",
                "layout": {"alongside": {"free_start_sector": 4000000, "free_sectors": 8388608}}}"#,
        );
        assert!(matches!(
            p.layout,
            LayoutKind::Alongside {
                free_start_sector: 4_000_000,
                free_sectors: 8_388_608
            }
        ));
        let p = load(
            r#"{"disk": "sda", "disk_size_bytes": 17179869184,
                "user_password": "correct-horse",
                "layout": {"manual": {"partitions": [
                  {"mountpoint": "/", "fs": "ext4", "size_mib": null, "encrypted": false, "label": "root"},
                  {"mountpoint": null, "fs": "swap", "size_mib": 1024, "encrypted": false, "label": "swap"}
                ]}}}"#,
        );
        if let LayoutKind::Manual { partitions } = &p.layout {
            assert_eq!(partitions.len(), 2);
            assert_eq!(partitions[0].mountpoint.as_deref(), Some("/"));
            assert!(partitions[0].size_mib.is_none());
            assert_eq!(partitions[1].fs, Filesystem::Swap);
        } else {
            panic!("expected a manual layout");
        }
    }

    #[test]
    fn bad_plan_fields_are_rejected() {
        assert!(plan_from_json(&parse_json(r#"{"user_password": "x"}"#).unwrap()).is_err());
        assert!(plan_from_json(&parse_json(r#"{"disk": "vda"}"#).unwrap()).is_err());
        assert!(plan_from_json(
            &parse_json(r#"{"disk": "vda", "user_password": "correct-horse", "root_fs": "ntfs"}"#)
                .unwrap()
        )
        .is_err());
        assert!(plan_from_json(
            &parse_json(
                r#"{"disk": "vda", "user_password": "correct-horse", "edition": "server"}"#
            )
            .unwrap()
        )
        .is_err());
        assert!(plan_from_json(
            &parse_json(r#"{"disk": "vda", "user_password": "correct-horse", "layout": "shrink"}"#)
                .unwrap()
        )
        .is_err());
    }
}
