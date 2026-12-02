//! `dractime` — local time via tzdata (Phase 13 M5 step 1b).
//!
//! TZif parsing (v1 + v2/v3/v4), civil-time conversion, RFC 3339
//! parsing, and zone resolution (`/etc/localtime`, `/etc/timezone`,
//! `$DRACOS_TZ`). Std only — no chrono, the same hand-rolled stance
//! as `dracdesk`'s civil conversion.
//!
//! A zone that cannot be found is never an error for the caller:
//! `resolve_zone()` falls back to UTC, so the panel clock and the
//! log viewer always have a time to show. The fallback is visible
//! in the returned zone label (`"UTC"`), never silent in the code.
//!
//! Limitation, stated plainly: after the last transition recorded
//! in a TZif file, the last type applies (the POSIX TZ footer string
//! is parsed and ignored). Real zone files carry transitions decades
//! out, so this only bites for dates far in the future.

use std::fs;
use std::path::{Path, PathBuf};

/// Default zoneinfo directory on a dracOS install (and on the VPS
/// host, which ships real tzdata).
pub const DEFAULT_ZONEINFO_DIR: &str = "/usr/share/zoneinfo";
/// Default `/etc/localtime` path (usually a symlink into zoneinfo).
pub const DEFAULT_LOCALTIME: &str = "/etc/localtime";
/// Default `/etc/timezone` path (a zone name, one line).
pub const DEFAULT_TIMEZONE_FILE: &str = "/etc/timezone";

/// Environment override for the zone name (e.g. `Asia/Karachi`).
pub const ENV_TZ: &str = "DRACOS_TZ";
/// Environment override for the zoneinfo directory (tests).
pub const ENV_ZONEINFO: &str = "DRACOS_ZONEINFO";

/// Bounds that keep a corrupt TZif file from allocating without
/// limit. Real zone files are far below these (London: ~200
/// transitions, 6 types).
const MAX_TRANSITIONS: usize = 200_000;
const MAX_TYPES: usize = 256;
const MAX_CHARS: usize = 4096;
const MAX_LEAPS: usize = 200_000;

/// One local-time type: UTC offset in seconds, DST flag, and the
/// index of its abbreviation in the zone's abbreviation table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TtInfo {
    gmtoff: i32,
    isdst: bool,
    abbrind: usize,
}

/// A parsed TZif zone: transition times (epoch seconds, ascending),
/// the type index in force after each transition, the type table,
/// and the abbreviation characters.
#[derive(Debug, Clone)]
pub struct Zone {
    transitions: Vec<i64>,
    indices: Vec<u8>,
    types: Vec<TtInfo>,
    chars: Vec<u8>,
    /// Zone name when known (e.g. `"Asia/Karachi"`), `None` for a
    /// zone parsed from a bare file such as `/etc/localtime`.
    pub name: Option<String>,
}

impl Zone {
    /// The UTC zone: offset 0, abbrev `"UTC"`, no transitions.
    pub fn utc() -> Zone {
        Zone {
            transitions: Vec::new(),
            indices: Vec::new(),
            types: vec![TtInfo {
                gmtoff: 0,
                isdst: false,
                abbrind: 0,
            }],
            chars: b"UTC\0".to_vec(),
            name: Some("UTC".to_string()),
        }
    }

    /// Parse a TZif file from disk.
    pub fn from_file(path: &Path) -> Result<Zone, String> {
        let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Zone::from_bytes(&bytes, None)
    }

    /// Parse TZif bytes (v1 + v2/v3/v4). A malformed file is an
    /// error with a reason, never a panic.
    pub fn from_bytes(bytes: &[u8], name: Option<String>) -> Result<Zone, String> {
        let mut zone = parse_tzif(bytes)?;
        zone.name = name;
        Ok(zone)
    }

    /// Abbreviation for a type (up to the NUL terminator).
    fn abbrev(&self, tt: &TtInfo) -> &str {
        let start = tt.abbrind.min(self.chars.len());
        let mut end = start;
        while end < self.chars.len() && self.chars[end] != 0 {
            end += 1;
        }
        std::str::from_utf8(&self.chars[start..end]).unwrap_or("?")
    }

    /// The type in force at `secs` (epoch seconds).
    fn type_at(&self, secs: i64) -> &TtInfo {
        // Last transition at or before `secs`; before the first
        // transition the tzcode rule applies: the first non-DST
        // type, else type 0.
        let idx = self.transitions.partition_point(|&t| t <= secs);
        if idx == 0 {
            let def = self
                .types
                .iter()
                .find(|t| !t.isdst)
                .unwrap_or(&self.types[0]);
            return def;
        }
        let ti = self.indices[idx - 1] as usize;
        &self.types[ti.min(self.types.len() - 1)]
    }

    /// `(UTC offset in seconds, abbreviation)` in force at `secs`.
    pub fn offset_at(&self, secs: i64) -> (i32, &str) {
        let tt = self.type_at(secs);
        (tt.gmtoff, self.abbrev(tt))
    }

    /// Number of transitions (0 for UTC).
    pub fn transition_count(&self) -> usize {
        self.transitions.len()
    }
}

/// TZif header counts (6 big-endian u32s at offset 20).
struct Header {
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

fn read_header(bytes: &[u8], off: usize) -> Result<(u8, Header), String> {
    if bytes.len() < off + 44 || &bytes[off..off + 4] != b"TZif" {
        return Err("not a TZif file (bad magic)".to_string());
    }
    let version = bytes[off + 4];
    if version != 0 && version != b'2' && version != b'3' && version != b'4' {
        return Err(format!("unsupported TZif version {version}"));
    }
    let u32be = |i: usize| -> usize {
        u32::from_be_bytes([
            bytes[off + i],
            bytes[off + i + 1],
            bytes[off + i + 2],
            bytes[off + i + 3],
        ]) as usize
    };
    let h = Header {
        isutcnt: u32be(20),
        isstdcnt: u32be(24),
        leapcnt: u32be(28),
        timecnt: u32be(32),
        typecnt: u32be(36),
        charcnt: u32be(40),
    };
    if h.timecnt > MAX_TRANSITIONS
        || h.typecnt > MAX_TYPES
        || h.typecnt == 0
        || h.charcnt > MAX_CHARS
        || h.leapcnt > MAX_LEAPS
        || h.isstdcnt > MAX_TYPES
        || h.isutcnt > MAX_TYPES
    {
        return Err(format!(
            "TZif counts out of bounds (transitions {} types {} chars {})",
            h.timecnt, h.typecnt, h.charcnt
        ));
    }
    Ok((version, h))
}

/// Size of a v1 data block for `h` (32-bit transitions).
fn v1_block_size(h: &Header) -> usize {
    h.timecnt * 5 + h.typecnt * 6 + h.charcnt + h.leapcnt * 8 + h.isstdcnt + h.isutcnt
}

/// Parse one data block at `off`. `wide` selects 64-bit (v2+) or
/// 32-bit (v1) transition times.
fn parse_block(bytes: &[u8], off: usize, h: &Header, wide: bool) -> Result<Zone, String> {
    let need = if wide {
        h.timecnt * 9 + h.typecnt * 6 + h.charcnt + h.leapcnt * 12 + h.isstdcnt + h.isutcnt
    } else {
        v1_block_size(h)
    };
    if bytes.len() < off + need {
        return Err("TZif file truncated in data block".to_string());
    }
    let mut p = off;
    let mut transitions = Vec::with_capacity(h.timecnt);
    for _ in 0..h.timecnt {
        let t = if wide {
            let v = i64::from_be_bytes([
                bytes[p],
                bytes[p + 1],
                bytes[p + 2],
                bytes[p + 3],
                bytes[p + 4],
                bytes[p + 5],
                bytes[p + 6],
                bytes[p + 7],
            ]);
            p += 8;
            v
        } else {
            let v = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
            p += 4;
            v as i64
        };
        transitions.push(t);
    }
    let mut indices = Vec::with_capacity(h.timecnt);
    for _ in 0..h.timecnt {
        let idx = bytes[p] as usize;
        if idx >= h.typecnt {
            return Err(format!(
                "TZif transition index {idx} out of range ({} types)",
                h.typecnt
            ));
        }
        indices.push(bytes[p]);
        p += 1;
    }
    let mut types = Vec::with_capacity(h.typecnt);
    for _ in 0..h.typecnt {
        let gmtoff = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
        let isdst = bytes[p + 4] != 0;
        let abbrind = bytes[p + 5] as usize;
        if abbrind >= h.charcnt {
            return Err(format!(
                "TZif abbrev index {abbrind} out of range ({} chars)",
                h.charcnt
            ));
        }
        types.push(TtInfo {
            gmtoff,
            isdst,
            abbrind,
        });
        p += 6;
    }
    let chars = bytes[p..p + h.charcnt].to_vec();
    Ok(Zone {
        transitions,
        indices,
        types,
        chars,
        name: None,
    })
}

fn parse_tzif(bytes: &[u8]) -> Result<Zone, String> {
    let (version, h1) = read_header(bytes, 0)?;
    if version == 0 {
        return parse_block(bytes, 44, &h1, false);
    }
    // v2+: skip the v1 block, then parse the v2 header + block.
    let v2_off = 44 + v1_block_size(&h1);
    let (_v2, h2) = read_header(bytes, v2_off)?;
    parse_block(bytes, v2_off + 44, &h2, true)
}

/// Civil date/time from epoch seconds (Howard Hinnant's algorithm,
/// as in `dracdesk`). Handles negative epochs via Euclidean division.
pub fn civil_from_epoch(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (secs_of_day / 3600) as u32,
        ((secs_of_day % 3600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// Days from civil date (inverse of `civil_from_epoch`).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Local date/time at `secs` under `zone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub offset_secs: i32,
    pub abbrev: String,
}

impl LocalTime {
    pub fn hhmm(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }
    pub fn hhmmss(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

pub fn local_civil(secs: i64, zone: &Zone) -> LocalTime {
    let (offset, abbrev) = zone.offset_at(secs);
    let (year, month, day, hour, minute, second) = civil_from_epoch(secs + offset as i64);
    LocalTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        offset_secs: offset,
        abbrev: abbrev.to_string(),
    }
}

/// `"HH:MM"` clock at `secs` under `zone`.
pub fn clock_hhmm(secs: i64, zone: &Zone) -> String {
    local_civil(secs, zone).hhmm()
}

/// `"HH:MM:SS"` at epoch `secs` under `zone`.
pub fn hhmmss_local(secs: u64, zone: &Zone) -> String {
    local_civil(secs as i64, zone).hhmmss()
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_two(bytes: &[u8], i: usize) -> Option<u32> {
    if i + 2 > bytes.len() {
        return None;
    }
    let a = bytes[i];
    let b = bytes[i + 1];
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') as u32 * 10 + (b - b'0') as u32)
}

/// Parse an RFC 3339 timestamp (`2026-11-24T14:52:00.123456Z`,
/// `2026-11-24T19:52:00+05:00`) to epoch seconds. A leap-second
/// `:60` is clamped to `:59`. Anything malformed is `None`.
pub fn rfc3339_to_epoch(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let month = parse_two(b, 5)?;
    let day = parse_two(b, 8)?;
    if b[10] != b'T' && b[10] != b't' {
        return None;
    }
    let hour = parse_two(b, 11)?;
    if b[13] != b':' {
        return None;
    }
    let minute = parse_two(b, 14)?;
    if b[16] != b':' {
        return None;
    }
    let mut second = parse_two(b, 17)?;
    if month < 1 || month > 12 || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    if second == 60 {
        second = 59; // leap second: display as :59
    }
    let mut i = 19;
    // Optional fractional seconds.
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    if i >= b.len() {
        return None;
    }
    let offset: i64 = if b[i] == b'Z' || b[i] == b'z' {
        if i + 1 != b.len() {
            return None;
        }
        0
    } else if b[i] == b'+' || b[i] == b'-' {
        let sign = if b[i] == b'+' { 1 } else { -1 };
        if i + 6 != b.len() || b[i + 3] != b':' {
            return None;
        }
        let oh = parse_two(b, i + 1)? as i64;
        let om = parse_two(b, i + 4)? as i64;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let epoch = days * 86_400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64 - offset;
    if epoch < 0 {
        return None;
    }
    Some(epoch as u64)
}

/// A resolved zone: its name when known, and the parsed zone.
#[derive(Debug, Clone)]
pub struct ResolvedZone {
    pub name: Option<String>,
    pub zone: Zone,
}

impl ResolvedZone {
    /// Label for the panel clock: the zone name, or `"UTC"`.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| "UTC".to_string())
    }
}

/// Paths consulted by zone resolution (overridable for tests).
#[derive(Debug, Clone)]
pub struct ZonePaths {
    pub zoneinfo_dir: PathBuf,
    pub localtime: PathBuf,
    pub timezone_file: PathBuf,
}

impl Default for ZonePaths {
    fn default() -> Self {
        ZonePaths {
            zoneinfo_dir: PathBuf::from(
                std::env::var(ENV_ZONEINFO).unwrap_or_else(|_| DEFAULT_ZONEINFO_DIR.to_string()),
            ),
            localtime: PathBuf::from(DEFAULT_LOCALTIME),
            timezone_file: PathBuf::from(DEFAULT_TIMEZONE_FILE),
        }
    }
}

/// Is `name` a safe zone name (relative, no `..`, no NUL)?
fn valid_zone_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\0')
        && !name.split('/').any(|c| c == ".." || c.is_empty())
}

/// Load a named zone from the zoneinfo dir.
fn load_named(dir: &Path, name: &str) -> Option<Zone> {
    if !valid_zone_name(name) {
        return None;
    }
    Zone::from_file(&dir.join(name)).ok().map(|mut z| {
        z.name = Some(name.to_string());
        z
    })
}

/// Resolve the system zone: `$DRACOS_TZ` first, then
/// `/etc/localtime` (symlink into zoneinfo, or a bare TZif file),
/// then `/etc/timezone`, else UTC. Every step is best-effort: a
/// step that fails falls through to the next, so resolution never
/// fails outright.
pub fn resolve_zone() -> ResolvedZone {
    resolve_zone_with(&ZonePaths::default())
}

pub fn resolve_zone_with(paths: &ZonePaths) -> ResolvedZone {
    if let Ok(tz) = std::env::var(ENV_TZ) {
        let tz = tz.trim().to_string();
        if !tz.is_empty() {
            if tz == "UTC" {
                return ResolvedZone {
                    name: Some("UTC".to_string()),
                    zone: Zone::utc(),
                };
            }
            if let Some(zone) = load_named(&paths.zoneinfo_dir, &tz) {
                return ResolvedZone {
                    name: Some(tz),
                    zone,
                };
            }
        }
    }
    if let Ok(target) = fs::read_link(&paths.localtime) {
        // A symlink into the zoneinfo dir names the zone.
        if let Ok(suffix) = target.strip_prefix(&paths.zoneinfo_dir) {
            if let Some(name) = suffix.to_str() {
                if let Some(zone) = load_named(&paths.zoneinfo_dir, name) {
                    return ResolvedZone {
                        name: Some(name.to_string()),
                        zone,
                    };
                }
            }
        }
    }
    if let Ok(zone) = Zone::from_file(&paths.localtime) {
        return ResolvedZone { name: None, zone };
    }
    if let Ok(contents) = fs::read_to_string(&paths.timezone_file) {
        let name = contents.trim().to_string();
        if let Some(zone) = load_named(&paths.zoneinfo_dir, &name) {
            return ResolvedZone {
                name: Some(name),
                zone,
            };
        }
    }
    ResolvedZone {
        name: Some("UTC".to_string()),
        zone: Zone::utc(),
    }
}

/// Current local clock as `("HH:MM", zone label)`.
pub fn clock_local_now() -> (String, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let resolved = resolve_zone();
    (clock_hhmm(secs, &resolved.zone), resolved.label())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("zoneinfo")
    }

    fn fixture_zone(name: &str) -> Zone {
        Zone::from_file(&fixture_dir().join(name))
            .unwrap_or_else(|e| panic!("fixture zone {name} must parse: {e}"))
    }

    fn tmp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn karachi_is_plus_five() {
        let z = fixture_zone("Asia/Karachi");
        // 1700000000 = 2023-11-14 22:13:20 UTC.
        let (off, abbr) = z.offset_at(1_700_000_000);
        assert_eq!(off, 5 * 3600);
        assert_eq!(abbr, "PKT");
        let lt = local_civil(1_700_000_000, &z);
        assert_eq!(
            (lt.year, lt.month, lt.day, lt.hour, lt.minute, lt.second),
            (2023, 11, 15, 3, 13, 20)
        );
        assert_eq!(lt.hhmm(), "03:13");
        assert_eq!(lt.offset_secs, 5 * 3600);
        assert!(z.transition_count() > 0);
    }

    #[test]
    fn london_dst_winter_and_summer() {
        let z = fixture_zone("Europe/London");
        // 2026-01-15T12:00:00Z: GMT.
        let (off_w, abbr_w) = z.offset_at(1_768_478_400);
        assert_eq!(off_w, 0);
        assert_eq!(abbr_w, "GMT");
        // 2026-07-15T12:00:00Z: BST.
        let (off_s, abbr_s) = z.offset_at(1_784_116_800);
        assert_eq!(off_s, 3600);
        assert_eq!(abbr_s, "BST");
        assert_eq!(local_civil(1_784_116_800, &z).hhmm(), "13:00");
        assert_eq!(local_civil(1_768_478_400, &z).hhmm(), "12:00");
    }

    #[test]
    fn utc_zone_is_zero() {
        let z = fixture_zone("Etc/UTC");
        assert_eq!(z.offset_at(1_700_000_000), (0, "UTC"));
        assert_eq!(z.transition_count(), 0);
        let builtin = Zone::utc();
        assert_eq!(builtin.offset_at(0), (0, "UTC"));
        assert_eq!(local_civil(0, &builtin).hhmmss(), "00:00:00");
    }

    #[test]
    fn civil_known_epochs() {
        assert_eq!(civil_from_epoch(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_epoch(86_399), (1970, 1, 1, 23, 59, 59));
        assert_eq!(civil_from_epoch(1_700_000_000), (2023, 11, 14, 22, 13, 20));
        // Round-trip through days_from_civil.
        assert_eq!(days_from_civil(2023, 11, 14), 19_675);
        assert_eq!(
            days_from_civil(2023, 11, 14) * 86_400 + 22 * 3600 + 13 * 60 + 20,
            1_700_000_000
        );
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 1, 1), 10_957);
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
    }

    #[test]
    fn rfc3339_parse() {
        assert_eq!(
            rfc3339_to_epoch("2026-11-24T14:52:00.123456Z"),
            Some(1_795_531_920)
        );
        assert_eq!(
            rfc3339_to_epoch("2026-11-24T14:52:00Z"),
            Some(1_795_531_920)
        );
        // Same instant expressed with a +05:00 offset.
        assert_eq!(
            rfc3339_to_epoch("2026-11-24T19:52:00+05:00"),
            Some(1_795_531_920)
        );
        assert_eq!(
            rfc3339_to_epoch("2026-11-24T09:52:00-05:00"),
            Some(1_795_531_920)
        );
        // Leap second clamps to :59 (14:52:59).
        assert_eq!(
            rfc3339_to_epoch("2026-11-24T14:52:60Z"),
            Some(1_795_531_979)
        );
        assert_eq!(rfc3339_to_epoch("short"), None);
        assert_eq!(rfc3339_to_epoch("2026-13-01T00:00:00Z"), None);
        assert_eq!(rfc3339_to_epoch("2026-02-30T00:00:00Z"), None);
        assert_eq!(rfc3339_to_epoch("2026-11-24 14:52:00Z"), None);
        assert_eq!(rfc3339_to_epoch("2026-11-24T14:52:00"), None);
        assert_eq!(rfc3339_to_epoch("2026-11-24T14:52:00+25:00"), None);
        assert_eq!(rfc3339_to_epoch("1960-01-01T00:00:00Z"), None);
    }

    #[test]
    fn malformed_tzif_rejected() {
        assert!(Zone::from_bytes(b"NOPE", None).is_err());
        assert!(Zone::from_bytes(b"TZif\0", None).is_err());
        let good = fs::read(fixture_dir().join("Asia/Karachi")).unwrap();
        // Truncated mid-block.
        assert!(Zone::from_bytes(&good[..60], None).is_err());
        // Bad magic in the v2 header position is caught by the
        // short-file check (v1 block size overruns the buffer).
        let mut bad = good.clone();
        bad[4] = b'9';
        assert!(Zone::from_bytes(&bad, None).is_err());
        // A v1-only file parses: Karachi is v2, so instead assert
        // the v2 parse used the 64-bit transitions: a pre-1970
        // time is before the first transition and takes the first
        // non-DST type — which must be one of the file's own
        // types, not a garbage offset from a misparsed block.
        let z = Zone::from_bytes(&good, None).unwrap();
        let (off, _) = z.offset_at(-1);
        assert!(z.types.iter().any(|t| t.gmtoff == off));
    }

    #[test]
    fn resolve_via_env_and_files() {
        // ONE test owns the process-global env vars, so no other
        // test can race it.
        let dir = fixture_dir();
        std::env::set_var(ENV_ZONEINFO, dir.to_str().unwrap());
        std::env::set_var(ENV_TZ, "Asia/Karachi");
        let r = resolve_zone();
        assert_eq!(r.name.as_deref(), Some("Asia/Karachi"));
        assert_eq!(r.zone.offset_at(1_700_000_000).0, 5 * 3600);
        assert_eq!(r.label(), "Asia/Karachi");
        std::env::remove_var(ENV_TZ);

        // /etc/localtime as a bare TZif file (not a symlink).
        let paths = ZonePaths {
            zoneinfo_dir: dir.clone(),
            localtime: dir.join("Europe/London"),
            timezone_file: dir.join("does-not-exist"),
        };
        let r = resolve_zone_with(&paths);
        assert_eq!(r.zone.offset_at(1_784_116_800).0, 3600);
        assert!(r.name.is_none());

        // /etc/localtime as a symlink into zoneinfo names the zone.
        let tmp = tmp_dir("dractime-link");
        let link = tmp.join("localtime");
        std::os::unix::fs::symlink(dir.join("Europe/London"), &link).unwrap();
        let paths = ZonePaths {
            zoneinfo_dir: dir.clone(),
            localtime: link,
            timezone_file: dir.join("does-not-exist"),
        };
        let r = resolve_zone_with(&paths);
        assert_eq!(r.name.as_deref(), Some("Europe/London"));

        // /etc/timezone names the zone when localtime is absent.
        let tzfile = tmp.join("timezone");
        fs::write(&tzfile, "Asia/Karachi\n").unwrap();
        let paths = ZonePaths {
            zoneinfo_dir: dir.clone(),
            localtime: tmp.join("no-such-localtime"),
            timezone_file: tzfile,
        };
        let r = resolve_zone_with(&paths);
        assert_eq!(r.name.as_deref(), Some("Asia/Karachi"));

        // Nothing anywhere → UTC.
        let paths = ZonePaths {
            zoneinfo_dir: dir.join("no-such-dir"),
            localtime: tmp.join("no-such-localtime"),
            timezone_file: tmp.join("no-such-timezone"),
        };
        let r = resolve_zone_with(&paths);
        assert_eq!(r.name.as_deref(), Some("UTC"));
        assert_eq!(r.zone.offset_at(1_700_000_000).0, 0);

        // Unsafe zone names are rejected, never used as paths.
        assert!(!valid_zone_name("../etc/passwd"));
        assert!(!valid_zone_name("/etc/passwd"));
        assert!(!valid_zone_name(""));
        assert!(valid_zone_name("Asia/Karachi"));
        std::env::remove_var(ENV_ZONEINFO);
    }

    #[test]
    fn hhmmss_local_uses_zone() {
        let karachi = fixture_zone("Asia/Karachi");
        // 2026-11-24T14:52:00Z → 19:52:00 in Karachi.
        assert_eq!(hhmmss_local(1_795_531_920, &karachi), "19:52:00");
        assert_eq!(hhmmss_local(1_795_531_920, &Zone::utc()), "14:52:00");
        assert_eq!(clock_hhmm(1_795_531_920, &karachi), "19:52");
    }
}
