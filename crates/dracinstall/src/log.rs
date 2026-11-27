//! Install log (Phase 9 M1, design decision 10).
//!
//! Append-only, one line per step: `YYYY-MM-DDTHH:MM:SSZ
//! <step> <result> [<detail>]`. The log lives on the target
//! root at `/var/log/dracinstall.log` (and is mirrored to the
//! live console by the caller). Timestamps are UTC, formatted
//! by hand from `SystemTime` — no date crate in this std-only
//! workspace.
//!
//! The log API takes no secrets: passphrases and keys are
//! never arguments here, so they cannot leak into the file by
//! accident. A step that fails records `FAIL` with the error
//! text; the installer stops at the first failed step.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where the install log lives inside the target root.
pub const LOG_PATH_IN_ROOT: &str = "var/log/dracinstall.log";

/// One recorded step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    /// UTC timestamp, `YYYY-MM-DDTHH:MM:SSZ`.
    pub timestamp: String,
    /// Step name, e.g. `partition`, `mkfs-root`, `install-core`.
    pub step: String,
    /// `OK` or `FAIL`.
    pub result: String,
    /// Free-form detail (must never contain a secret).
    pub detail: String,
}

/// Format a Unix timestamp as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
/// Hand-rolled civil-date conversion (Howard Hinnant's
/// algorithm): days since epoch → y/m/d, seconds → h/m/s.
pub fn format_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let (h, m, s) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    // Civil from days (Hinnant): shift epoch to 0000-03-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if mo <= 2 { y + 1 } else { y };
    format!("{year:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Current UTC timestamp in log format.
pub fn now_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_timestamp(secs)
}

/// Render one record as a single log line.
pub fn render(record: &LogRecord) -> String {
    if record.detail.is_empty() {
        format!("{} {} {}\n", record.timestamp, record.step, record.result)
    } else {
        format!(
            "{} {} {} {}\n",
            record.timestamp, record.step, record.result, record.detail
        )
    }
}

/// Parse one log line back into a record (for the TUI's
/// "show log" view and for post-mortem tooling). Returns
/// `None` for lines that do not match the format.
pub fn parse_line(line: &str) -> Option<LogRecord> {
    let mut parts = line.splitn(4, ' ');
    let timestamp = parts.next()?;
    let step = parts.next()?;
    let result = parts.next()?;
    if timestamp.len() != 20 || !timestamp.ends_with('Z') || (result != "OK" && result != "FAIL") {
        return None;
    }
    let detail = parts.next().unwrap_or("").trim_end().to_string();
    Some(LogRecord {
        timestamp: timestamp.to_string(),
        step: step.to_string(),
        result: result.to_string(),
        detail,
    })
}

/// An append-only install log bound to one file.
pub struct InstallLog {
    path: PathBuf,
}

impl InstallLog {
    /// Open (creating parent directories and the file) at
    /// `target_root/var/log/dracinstall.log`.
    pub fn open(target_root: &Path) -> Result<Self, String> {
        let path = target_root.join(LOG_PATH_IN_ROOT);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        Ok(InstallLog { path })
    }

    /// Open a log at an explicit path (tests and the live
    /// media, where the target root does not exist yet).
    pub fn open_path(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        Ok(InstallLog {
            path: path.to_path_buf(),
        })
    }

    /// Append one record. `ok` selects `OK`/`FAIL`.
    pub fn record(&self, step: &str, ok: bool, detail: &str) -> Result<(), String> {
        let record = LogRecord {
            timestamp: now_timestamp(),
            step: step.to_string(),
            result: if ok {
                "OK".to_string()
            } else {
                "FAIL".to_string()
            },
            detail: detail.to_string(),
        };
        let mut f = OpenOptions::new()
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("cannot append to {}: {e}", self.path.display()))?;
        f.write_all(render(&record).as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_known_values() {
        assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_timestamp(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_timestamp(1_766_802_667), "2025-12-27T02:31:07Z");
    }

    #[test]
    fn render_and_parse_roundtrip() {
        let r = LogRecord {
            timestamp: "2026-11-27T18:00:00Z".to_string(),
            step: "partition".to_string(),
            result: "OK".to_string(),
            detail: "vda: GPT, 4 partitions".to_string(),
        };
        let line = render(&r);
        let back = parse_line(line.trim_end()).unwrap();
        assert_eq!(back, r);
        let no_detail = LogRecord {
            timestamp: "2026-11-27T18:00:00Z".to_string(),
            step: "done".to_string(),
            result: "OK".to_string(),
            detail: String::new(),
        };
        assert_eq!(
            parse_line(render(&no_detail).trim_end()).unwrap(),
            no_detail
        );
        assert!(parse_line("garbage line").is_none());
        assert!(parse_line("2026-11-27T18:00:00Z step MAYBE").is_none());
    }

    #[test]
    fn log_appends_to_file() {
        let dir = std::env::temp_dir().join("dracinstall-log-test");
        let _ = std::fs::remove_dir_all(&dir);
        let log = InstallLog::open(&dir).unwrap();
        log.record("probe", true, "vda 8 GiB").unwrap();
        log.record("partition", false, "disk busy").unwrap();
        let text = std::fs::read_to_string(dir.join(LOG_PATH_IN_ROOT)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(parse_line(lines[0]).unwrap().step, "probe");
        assert_eq!(parse_line(lines[1]).unwrap().result, "FAIL");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
