//! draclog — dracOS structured logging (Phase 2).
//!
//! One record per line, written to a ring file (`/run/draclog/dracinit.log`,
//! 1 MiB cap, oldest lines dropped) and optionally echoed to the console:
//!
//! ```text
//! 2026-11-24T14:52:00.123456Z [INFO] dracinit: mounted /proc
//! ```
//!
//! No external crates: timestamps come from `CLOCK_REALTIME` via a direct
//! `clock_gettime` FFI declaration, so the crate builds offline and the
//! format is fully owned by dracOS. The reader binary parses exactly this
//! format (round-trip tested).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub mod audit;
mod sha256;

/// Maximum ring-file size in bytes (1 MiB). When exceeded, the oldest lines
/// are dropped on the next write.
pub const RING_MAX_BYTES: u64 = 1024 * 1024;

/// Log levels, ordered by severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }

    /// Parse a level name (case-insensitive). Unknown names are an error.
    pub fn parse(s: &str) -> Result<Level, String> {
        match s.to_ascii_uppercase().as_str() {
            "DEBUG" => Ok(Level::Debug),
            "INFO" => Ok(Level::Info),
            "WARN" | "WARNING" => Ok(Level::Warn),
            "ERROR" => Ok(Level::Error),
            other => Err(format!("unknown log level '{other}'")),
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One structured log record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// RFC 3339 UTC timestamp, microsecond precision.
    pub timestamp: String,
    pub level: Level,
    pub unit: String,
    pub message: String,
}

impl Record {
    pub fn new(level: Level, unit: &str, message: &str) -> Record {
        Record {
            timestamp: now_rfc3339(),
            level,
            unit: unit.to_string(),
            message: message.to_string(),
        }
    }

    /// Render exactly one line (no trailing newline).
    pub fn render(&self) -> String {
        format!(
            "{} [{}] {}: {}",
            self.timestamp,
            self.level.as_str(),
            self.unit,
            self.message
        )
    }

    /// Parse one line produced by [`Record::render`]. The message may
    /// contain `]: ` sequences; parsing splits on the first three fields
    /// only, so the message is recovered verbatim.
    pub fn parse(line: &str) -> Result<Record, String> {
        // timestamp SP [LEVEL] SP unit: SP message
        let (ts, rest) = line
            .split_once(' ')
            .ok_or_else(|| format!("no timestamp in log line: {line}"))?;
        if !ts.ends_with('Z') || ts.len() < 20 {
            return Err(format!("bad timestamp in log line: {line}"));
        }
        let rest = rest
            .strip_prefix('[')
            .ok_or_else(|| format!("no '[' in log line: {line}"))?;
        let (level_s, rest) = rest
            .split_once("] ")
            .ok_or_else(|| format!("no '] ' in log line: {line}"))?;
        let level = Level::parse(level_s)?;
        let (unit, message) = rest
            .split_once(": ")
            .ok_or_else(|| format!("no ': ' in log line: {line}"))?;
        if unit.is_empty() || unit.contains(char::is_whitespace) {
            return Err(format!("bad unit in log line: {line}"));
        }
        Ok(Record {
            timestamp: ts.to_string(),
            level,
            unit: unit.to_string(),
            message: message.to_string(),
        })
    }
}

/// Current UTC time as RFC 3339 with microseconds, e.g.
/// `2026-11-24T14:52:00.123456Z`. Computed from `CLOCK_REALTIME` without
/// any timezone database (Core has none).
pub fn now_rfc3339() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let micros = now.subsec_micros();
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}Z")
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's civil
/// algorithm; valid for the full i64 day range.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// A logger writing records to a ring file and optionally to the console
/// (stderr). Thread-safe: all writes go through one mutex.
pub struct Logger {
    file: Mutex<Option<BufWriter<File>>>,
    path: Option<PathBuf>,
    console: bool,
    min_console_level: Level,
}

impl Logger {
    /// Open (creating parent dirs) the ring file at `path`. Console echo
    /// is off unless `console` is true.
    pub fn open(path: &Path, console: bool, min_console_level: Level) -> std::io::Result<Logger> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Logger {
            file: Mutex::new(Some(BufWriter::new(file))),
            path: Some(path.to_path_buf()),
            console,
            min_console_level,
        })
    }

    /// Console-only logger (no file). Used before the rootfs is writable
    /// or when the caller only wants stderr.
    pub fn console_only(min_console_level: Level) -> Logger {
        Logger {
            file: Mutex::new(None),
            path: None,
            console: true,
            min_console_level,
        }
    }

    /// Write one record. File failures are reported on stderr but never
    /// panic: logging must not kill PID 1.
    pub fn log(&self, level: Level, unit: &str, message: &str) {
        let record = Record::new(level, unit, message);
        let line = record.render();
        if self.console && level >= self.min_console_level {
            eprintln!("{line}");
        }
        let mut guard = match self.file.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(w) = guard.as_mut() {
            if writeln!(w, "{line}").is_err() {
                return;
            }
            let _ = w.flush();
        }
        drop(guard);
        // Ring maintenance: if the file grew past the cap, drop oldest lines.
        if let Some(path) = &self.path {
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.len() > RING_MAX_BYTES {
                    let _ = trim_ring_file(path);
                }
            }
        }
    }

    pub fn debug(&self, unit: &str, msg: &str) {
        self.log(Level::Debug, unit, msg);
    }
    pub fn info(&self, unit: &str, msg: &str) {
        self.log(Level::Info, unit, msg);
    }
    pub fn warn(&self, unit: &str, msg: &str) {
        self.log(Level::Warn, unit, msg);
    }
    pub fn error(&self, unit: &str, msg: &str) {
        self.log(Level::Error, unit, msg);
    }
}

/// Drop the oldest lines of `path` until it is back under the cap.
/// Reads the whole file (bounded: at most ~2 MiB by construction) and
/// rewrites it keeping the newest half.
fn trim_ring_file(path: &Path) -> std::io::Result<()> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let lines: Vec<String> = reader.lines().collect::<Result<_, _>>()?;
    if lines.is_empty() {
        return Ok(());
    }
    let keep_from = lines.len() / 2;
    let kept = &lines[keep_from..];
    let mut out = File::create(path)?;
    for line in kept {
        writeln!(out, "{line}")?;
    }
    out.flush()?;
    Ok(())
}

/// Read all records from a log file, skipping (with a count) any malformed
/// lines instead of failing the whole read.
pub fn read_records(path: &Path) -> std::io::Result<(Vec<Record>, usize)> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut records = Vec::new();
    let mut skipped = 0usize;
    for line in reader.lines() {
        let line = line?;
        match Record::parse(&line) {
            Ok(r) => records.push(r),
            Err(_) => skipped += 1,
        }
    }
    Ok((records, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_parse_round_trip() {
        let r = Record {
            timestamp: "2026-11-24T14:52:00.123456Z".into(),
            level: Level::Warn,
            unit: "dracinit".into(),
            message: "missing Wants entry foo.service: skipped".into(),
        };
        let parsed = Record::parse(&r.render()).expect("round-trip parse");
        assert_eq!(parsed, r);
    }

    #[test]
    fn message_with_brackets_and_colons_survives() {
        let r = Record {
            timestamp: "2026-11-24T14:52:00.000001Z".into(),
            level: Level::Error,
            unit: "dracdev".into(),
            message: "uevent: [add] /devices/pci0000:00: bad: data".into(),
        };
        assert_eq!(Record::parse(&r.render()).unwrap(), r);
    }

    #[test]
    fn malformed_lines_rejected() {
        assert!(Record::parse("no timestamp here").is_err());
        assert!(Record::parse("2026-11-24T14:52:00Z [NOPE] x: y").is_err());
        assert!(Record::parse("2026-11-24T14:52:00Z [INFO] bad unit: y").is_err());
        assert!(Record::parse("2026-11-24T14:52:00Z [INFO] unit-no-colon").is_err());
    }

    #[test]
    fn level_parse_case_insensitive() {
        assert_eq!(Level::parse("warn").unwrap(), Level::Warn);
        assert_eq!(Level::parse("WARNING").unwrap(), Level::Warn);
        assert!(Level::parse("trace").is_err());
    }

    #[test]
    fn civil_date_known_values() {
        // Verified against `date -d @<secs> +%F` on the build host.
        assert_eq!(civil_from_days(20_781), (2026, 11, 24));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_000), (2000, 2, 13));
    }

    #[test]
    fn logger_writes_and_reads_back() {
        let dir = std::env::temp_dir().join("draclog-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.log");
        let logger = Logger::open(&path, false, Level::Info).unwrap();
        logger.info("dracinit", "hello world");
        logger.error("dracdev", "boom: [x] y");
        let (records, skipped) = read_records(&path).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].unit, "dracinit");
        assert_eq!(records[0].message, "hello world");
        assert_eq!(records[1].level, Level::Error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ring_trim_keeps_newest_half() {
        let dir = std::env::temp_dir().join("draclog-trim-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ring.log");
        {
            let mut f = File::create(&path).unwrap();
            for i in 0..100 {
                writeln!(f, "line {i}").unwrap();
            }
        }
        trim_ring_file(&path).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.starts_with("line 50\n"));
        assert!(content.ends_with("line 99\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
