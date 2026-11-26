//! Audit log (Phase 7 M5): append-only, hash-chained, root-only.
//!
//! One entry per line in `/var/log/dracaudit.log` (0600, root-only).
//! Each entry carries the SHA-256 of the previous entry, so any
//! deletion, reordering, or edit breaks the chain — `verify` replays
//! it and reports the first break. Entries are never rewritten in
//! place: the file is opened `O_APPEND`, writers serialise on an
//! exclusive `flock`, and every append is `fsync`ed before the lock
//! is released. The log is append-only by construction, not by
//! filesystem attribute: rotation is out of scope for v1 (a rotated
//! log must be verified first, then archived, then re-created).
//!
//! Line format (fields separated by `|`, detail escaped):
//!
//! ```text
//! v1|12|2026-11-26T22:40:00.123456Z|drac(1000)|login.ok|drac|ok|tty1|<prev-hex>|<hash-hex>
//! ```
//!
//! `hash` is the SHA-256 hex of the line up to (excluding) the final
//! `|hash`. The first entry's `prev` is 64 zero hex digits (genesis).
//! Sequence numbers start at 1 and must be consecutive. The detail
//! field escapes `\` → `\\`, `|` → `\|`, newline → `\n`, CR → `\r`;
//! actor/event/subject/result may not contain `|` or whitespace.
//!
//! Events recorded (never a password, key, or hash — only the fact):
//! `login.ok` / `login.fail` (draclogin), `dracdo.grant` /
//! `dracdo.deny` (dracdod), `dracpol.allow` / `dracpol.deny` /
//! `dracpol.auth` (dracpol), `account.useradd` / `usermod` /
//! `userdel` / `groupadd` / `groupmod` / `groupdel` / `passwd`
//! (account applets), `drackey.unlock` / `drackey.lock` /
//! `drackey.change-password` (drackey).
//!
//! Auditing is best-effort for callers: `record` returns an error
//! instead of panicking, and callers log the failure and continue —
//! a broken audit log must never break a login. The exception is
//! the audit writer itself refusing to extend a corrupt chain: if
//! the last line does not parse, `append` fails closed rather than
//! forking the chain.
//!
//! Test hook: `DRAC_AUDIT_LOG` overrides the log path (the e2e
//! suite points it at a temp file). `DRAC_ACCOUNT_ROOT` (the
//! dracaccount test pattern) overrides the `/etc/passwd` path used
//! by [`current_actor`] name lookup.

use crate::now_rfc3339;
use crate::sha256::sha256_hex;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Default audit log path (design §7: `/var/log/dracaudit.log`).
pub const DEFAULT_AUDIT_PATH: &str = "/var/log/dracaudit.log";

/// Environment variable overriding the audit log path (tests).
pub const AUDIT_LOG_ENV: &str = "DRAC_AUDIT_LOG";

/// Maximum bytes in one rendered entry line. Entries are short by
/// construction; the tail-scan in [`append_audit`] reads at most
/// twice this from the end of the file.
pub const MAX_ENTRY_BYTES: usize = 1024;

/// Maximum detail length (characters); longer details are truncated.
pub const MAX_DETAIL_CHARS: usize = 512;

/// Genesis `prev` value: 64 zero hex digits.
pub const GENESIS_PREV: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The audit log path: `DRAC_AUDIT_LOG` when set, else the default.
pub fn audit_log_path() -> PathBuf {
    match std::env::var(AUDIT_LOG_ENV) {
        Ok(p) if !p.is_empty() => PathBuf::from(p),
        _ => PathBuf::from(DEFAULT_AUDIT_PATH),
    }
}

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn getuid() -> u32;
}

const LOCK_EX: i32 = 2;
const LOCK_UN: i32 = 8;

/// The invoking user as an audit actor: `name(uid)`, or `uid:N`
/// when the name cannot be resolved. Name lookup reads
/// `$DRAC_ACCOUNT_ROOT/etc/passwd` when set, else `/etc/passwd`.
pub fn current_actor() -> String {
    let uid = unsafe { getuid() };
    let root = std::env::var("DRAC_ACCOUNT_ROOT").unwrap_or_default();
    let passwd_path = if root.is_empty() {
        PathBuf::from("/etc/passwd")
    } else {
        PathBuf::from(root).join("etc/passwd")
    };
    if let Ok(text) = std::fs::read_to_string(&passwd_path) {
        for line in text.lines() {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() >= 3 {
                if let Ok(u) = fields[2].parse::<u32>() {
                    if u == uid {
                        return format!("{}({uid})", fields[0]);
                    }
                }
            }
        }
    }
    format!("uid:{uid}")
}

/// One parsed audit entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub timestamp: String,
    pub actor: String,
    pub event: String,
    pub subject: String,
    pub result: String,
    pub detail: String,
    pub prev_hash: String,
    pub hash: String,
}

fn valid_field(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("audit field must not be empty".to_string());
    }
    if s.len() > 256 {
        return Err("audit field too long".to_string());
    }
    if s.contains('|') || s.chars().any(char::is_whitespace) {
        return Err(format!("audit field contains '|' or whitespace: {s}"));
    }
    Ok(())
}

fn valid_event(s: &str) -> Result<(), String> {
    valid_field(s)?;
    if !s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
        || !s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
    {
        return Err(format!("bad audit event '{s}'"));
    }
    Ok(())
}

fn valid_result(s: &str) -> Result<(), String> {
    match s {
        "ok" | "fail" | "allow" | "deny" | "auth-required" | "auth" => Ok(()),
        other => Err(format!("bad audit result '{other}'")),
    }
}

/// Escape a detail value for the `|`-separated line format.
pub fn escape_detail(detail: &str) -> String {
    let mut out = String::with_capacity(detail.len());
    for c in detail.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// Unescape a detail value. A trailing lone `\` (malformed input)
/// is kept literally; the hash check catches tampering anyway.
pub fn unescape_detail(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut chars = escaped.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('|') => out.push('|'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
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
}

impl AuditEntry {
    /// Build (but do not write) the next entry after `prev`.
    /// `prev` is `None` for the genesis entry.
    pub fn new(
        prev: Option<&AuditEntry>,
        actor: &str,
        event: &str,
        subject: &str,
        result: &str,
        detail: &str,
    ) -> Result<AuditEntry, String> {
        valid_field(actor)?;
        valid_event(event)?;
        valid_field(subject)?;
        valid_result(result)?;
        let detail: String = detail.chars().take(MAX_DETAIL_CHARS).collect();
        let (seq, prev_hash) = match prev {
            Some(p) => (p.seq + 1, p.hash.clone()),
            None => (1, GENESIS_PREV.to_string()),
        };
        let timestamp = now_rfc3339();
        let body = format!(
            "v1|{seq}|{timestamp}|{actor}|{event}|{subject}|{result}|{}|{prev_hash}",
            escape_detail(&detail)
        );
        let hash = sha256_hex(body.as_bytes());
        Ok(AuditEntry {
            seq,
            timestamp,
            actor: actor.to_string(),
            event: event.to_string(),
            subject: subject.to_string(),
            result: result.to_string(),
            detail,
            prev_hash,
            hash,
        })
    }

    /// Render exactly one line (no trailing newline).
    pub fn render(&self) -> String {
        format!(
            "v1|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.seq,
            self.timestamp,
            self.actor,
            self.event,
            self.subject,
            self.result,
            escape_detail(&self.detail),
            self.prev_hash,
            self.hash
        )
    }

    /// Parse one line. The hash is NOT verified here — use
    /// [`verify_audit`] for the chain check. Splits on unescaped
    /// `|` only: the detail field escapes `|` as `\|`, so a naive
    /// split would miscount the fields.
    pub fn parse(line: &str) -> Result<AuditEntry, String> {
        if line.len() > MAX_ENTRY_BYTES {
            return Err("audit line too long".to_string());
        }
        let fields = split_fields(line);
        if fields.len() != 10 {
            return Err(format!(
                "audit line must have 10 fields, got {}",
                fields.len()
            ));
        }
        if fields[0] != "v1" {
            return Err(format!("unknown audit version '{}'", fields[0]));
        }
        let seq: u64 = fields[1]
            .parse()
            .map_err(|_| format!("bad audit seq '{}'", fields[1]))?;
        if seq == 0 {
            return Err("audit seq must start at 1".to_string());
        }
        let timestamp = fields[2].to_string();
        if !timestamp.ends_with('Z') || timestamp.len() < 20 {
            return Err(format!("bad audit timestamp '{timestamp}'"));
        }
        for (name, v) in [
            ("actor", fields[3].as_str()),
            ("event", fields[4].as_str()),
            ("subject", fields[5].as_str()),
            ("result", fields[6].as_str()),
        ] {
            if v.is_empty() || v.contains(char::is_whitespace) {
                return Err(format!("bad audit {name} '{v}'"));
            }
        }
        let prev_hash = fields[8].to_string();
        let hash = fields[9].to_string();
        if prev_hash.len() != 64
            || !prev_hash.chars().all(|c| c.is_ascii_hexdigit())
            || hash.len() != 64
            || !hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("audit hash fields must be 64 hex digits".to_string());
        }
        Ok(AuditEntry {
            seq,
            timestamp,
            actor: fields[3].to_string(),
            event: fields[4].to_string(),
            subject: fields[5].to_string(),
            result: fields[6].to_string(),
            detail: unescape_detail(&fields[7]),
            prev_hash,
            hash,
        })
    }

    /// The canonical bytes the entry's hash covers (the rendered
    /// line without the trailing `|hash`).
    pub fn hash_input(&self) -> String {
        format!(
            "v1|{}|{}|{}|{}|{}|{}|{}|{}",
            self.seq,
            self.timestamp,
            self.actor,
            self.event,
            self.subject,
            self.result,
            escape_detail(&self.detail),
            self.prev_hash
        )
    }

    /// Recompute the entry hash and compare it with the stored one.
    pub fn hash_valid(&self) -> bool {
        sha256_hex(self.hash_input().as_bytes()) == self.hash
    }
}

/// Split a line on unescaped `|` characters. A `\|` stays inside
/// its field (as the two characters `\` + `|`); the detail field is
/// unescaped afterwards by [`unescape_detail`].
fn split_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Keep the escape pair together so the `|` in `\|`
            // does not split the field.
            cur.push(c);
            if let Some(n) = chars.next() {
                cur.push(n);
            }
        } else if c == '|' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

/// Read the last entry of the open audit file (or `None` when the
/// file is empty). Reads at most `2 * MAX_ENTRY_BYTES` from the
/// tail, so the cost does not grow with the log. Returns an error
/// when the tail is not a well-formed entry — the caller must not
/// extend a corrupt chain.
fn read_last_entry(file: &mut File) -> Result<Option<AuditEntry>, String> {
    let len = file
        .metadata()
        .map_err(|e| format!("cannot stat audit log: {e}"))?
        .len();
    if len == 0 {
        return Ok(None);
    }
    let take = len.min((2 * MAX_ENTRY_BYTES) as u64);
    file.seek(SeekFrom::End(-(take as i64)))
        .map_err(|e| format!("cannot seek audit log: {e}"))?;
    let mut buf = vec![0u8; take as usize];
    file.read_exact(&mut buf)
        .map_err(|e| format!("cannot read audit log tail: {e}"))?;
    let text =
        String::from_utf8(buf).map_err(|_| "audit log tail is not valid UTF-8".to_string())?;
    // The last complete line: drop a trailing newline, then take
    // the text after the previous newline (a partial line at the
    // very start of the window means the entry is longer than the
    // window — that is itself corrupt).
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let last_line = match text.rfind('\n') {
        Some(i) => &text[i + 1..],
        None => {
            if take < len {
                return Err("audit log tail: last entry exceeds scan window".to_string());
            }
            text
        }
    };
    if last_line.is_empty() {
        return Ok(None);
    }
    AuditEntry::parse(last_line).map(Some)
}

/// Append one entry to the audit log at `path`, creating parent
/// directories and the file (0600) as needed. Serialises writers
/// with an exclusive `flock`, re-reads the chain head under the
/// lock, appends, and `fsync`s before releasing. Fails closed
/// (returns `Err`) when the existing tail does not parse — a
/// corrupt chain must be repaired by hand, never forked.
pub fn append_audit(
    path: &Path,
    actor: &str,
    event: &str,
    subject: &str,
    result: &str,
    detail: &str,
) -> Result<AuditEntry, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create audit dir {}: {e}", parent.display()))?;
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot open audit log {}: {e}", path.display()))?;
    let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
    if rc != 0 {
        return Err(format!(
            "cannot lock audit log {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    let outcome = (|| -> Result<AuditEntry, String> {
        let prev = read_last_entry(&mut file)?;
        let entry = AuditEntry::new(prev.as_ref(), actor, event, subject, result, detail)?;
        let line = entry.render();
        if line.len() > MAX_ENTRY_BYTES {
            return Err("audit entry exceeds maximum line length".to_string());
        }
        file.write_all(line.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("cannot write audit log: {e}"))?;
        Ok(entry)
    })();
    unsafe {
        flock(file.as_raw_fd(), LOCK_UN);
    }
    outcome
}

/// Append one entry to the default audit log (see
/// [`audit_log_path`]). Best-effort helper for callers: returns the
/// error for the caller to log, never panics.
pub fn record(
    actor: &str,
    event: &str,
    subject: &str,
    result: &str,
    detail: &str,
) -> Result<AuditEntry, String> {
    let path = audit_log_path();
    append_audit(&path, actor, event, subject, result, detail)
}

/// Read and parse every entry in the audit log at `path`.
/// Returns the entries plus the number of malformed lines skipped.
pub fn read_audit(path: &Path) -> Result<(Vec<AuditEntry>, usize), String> {
    let file =
        File::open(path).map_err(|e| format!("cannot open audit log {}: {e}", path.display()))?;
    let mut reader = std::io::BufReader::new(file);
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    let mut line = String::new();
    use std::io::BufRead;
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("cannot read audit log: {e}"))?;
        if n == 0 {
            break;
        }
        let text = line.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            continue;
        }
        match AuditEntry::parse(text) {
            Ok(e) => entries.push(e),
            Err(_) => skipped += 1,
        }
    }
    Ok((entries, skipped))
}

/// Verify the audit log at `path`: every entry must parse, the
/// sequence must run 1..=n with no gaps, each entry's `prev` must
/// equal the previous entry's hash (genesis for the first), and
/// each stored hash must match its recomputed value. Also reports
/// a non-0600 file mode (the log is root-only by design). Returns
/// the entry count on success, or the list of problems.
pub fn verify_audit(path: &Path) -> Result<usize, Vec<String>> {
    let mut problems = Vec::new();
    if let Ok(meta) = std::fs::metadata(path) {
        let mode = meta.mode() & 0o777;
        if mode != 0o600 {
            problems.push(format!(
                "audit log mode is {mode:03o}, expected 0600 (root-only)"
            ));
        }
    }
    let (entries, skipped) = match read_audit(path) {
        Ok(r) => r,
        Err(e) => return Err(vec![e]),
    };
    if skipped > 0 {
        problems.push(format!("{skipped} malformed line(s) in audit log"));
    }
    let mut expected_seq: u64 = 1;
    let mut expected_prev = GENESIS_PREV.to_string();
    for e in &entries {
        if e.seq != expected_seq {
            problems.push(format!(
                "sequence gap: expected seq {expected_seq}, found {}",
                e.seq
            ));
            // Re-sync on the found seq so later problems are still
            // reported against the real chain.
            expected_seq = e.seq;
        }
        expected_seq += 1;
        if e.prev_hash != expected_prev {
            problems.push(format!(
                "seq {}: prev hash does not match entry {}'s hash (chain broken)",
                e.seq,
                e.seq - 1
            ));
        }
        if !e.hash_valid() {
            problems.push(format!("seq {}: stored hash does not match content", e.seq));
        }
        expected_prev = e.hash.clone();
    }
    if problems.is_empty() {
        Ok(entries.len())
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn entry_round_trip_with_escapes() {
        let detail = "a|b\\c\nd\re";
        let e = AuditEntry::new(None, "drac(1000)", "login.ok", "drac", "ok", detail).unwrap();
        assert_eq!(e.seq, 1);
        assert_eq!(e.prev_hash, GENESIS_PREV);
        assert!(e.hash_valid());
        let parsed = AuditEntry::parse(&e.render()).unwrap();
        assert_eq!(parsed, e);
        assert_eq!(parsed.detail, detail);
    }

    #[test]
    fn second_entry_chains_to_first() {
        let first = AuditEntry::new(None, "root(0)", "account.useradd", "bob", "ok", "").unwrap();
        let second =
            AuditEntry::new(Some(&first), "root(0)", "account.passwd", "bob", "ok", "").unwrap();
        assert_eq!(second.seq, 2);
        assert_eq!(second.prev_hash, first.hash);
        assert!(second.hash_valid());
    }

    #[test]
    fn field_validation_rejects_bad_input() {
        assert!(AuditEntry::new(None, "bad actor", "login.ok", "x", "ok", "").is_err());
        assert!(AuditEntry::new(None, "root(0)", "Login.ok", "x", "ok", "").is_err());
        assert!(AuditEntry::new(None, "root(0)", "login.ok", "x", "maybe", "").is_err());
        assert!(AuditEntry::new(None, "root(0)", "login.ok", "", "ok", "").is_err());
    }

    #[test]
    fn append_verify_round_trip() {
        let dir = tmpdir("draclog-audit-test");
        let path = dir.join("dracaudit.log");
        append_audit(&path, "root(0)", "login.ok", "drac", "ok", "tty1").unwrap();
        append_audit(&path, "drac(1000)", "drackey.unlock", "drac", "ok", "").unwrap();
        append_audit(&path, "root(0)", "dracdo.deny", "drac", "deny", "no rule").unwrap();
        assert_eq!(verify_audit(&path).unwrap(), 3);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "audit log must be created 0600");
        let (entries, skipped) = read_audit(&path).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].seq, 1);
        assert_eq!(entries[2].event, "dracdo.deny");
        assert_eq!(entries[2].prev_hash, entries[1].hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_catches_tamper_delete_and_gap() {
        let dir = tmpdir("draclog-audit-tamper-test");
        let path = dir.join("dracaudit.log");
        for i in 0..3 {
            append_audit(&path, "root(0)", "login.ok", &format!("user{i}"), "ok", "").unwrap();
        }
        assert!(verify_audit(&path).is_ok());

        // Tamper: change one character in the middle entry's detail.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines[1] = lines[1].replacen("user1", "userX", 1);
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let problems = verify_audit(&path).unwrap_err();
        assert!(
            problems.iter().any(|p| p.contains("hash does not match")),
            "tamper must be caught: {problems:?}"
        );

        // Delete the middle entry: seq gap + broken prev link.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines.remove(1);
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let problems = verify_audit(&path).unwrap_err();
        assert!(
            problems.iter().any(|p| p.contains("sequence gap")),
            "deletion must be caught: {problems:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_refuses_to_extend_corrupt_tail() {
        let dir = tmpdir("draclog-audit-corrupt-test");
        let path = dir.join("dracaudit.log");
        append_audit(&path, "root(0)", "login.ok", "drac", "ok", "").unwrap();
        std::fs::write(&path, "this is not an audit line\n").unwrap();
        let err = append_audit(&path, "root(0)", "login.ok", "drac", "ok", "").unwrap_err();
        assert!(err.contains("audit line"), "unexpected error: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_flags_wrong_mode() {
        let dir = tmpdir("draclog-audit-mode-test");
        let path = dir.join("dracaudit.log");
        append_audit(&path, "root(0)", "login.ok", "drac", "ok", "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let problems = verify_audit(&path).unwrap_err();
        assert!(
            problems.iter().any(|p| p.contains("0600")),
            "mode problem must be reported: {problems:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_fields_respects_escaped_pipes() {
        let fields = split_fields("v1|1|ts|root(0)|login.ok|drac|ok|a\\|b|prev|hash");
        assert_eq!(fields.len(), 10);
        assert_eq!(fields[7], "a\\|b");
    }

    #[test]
    fn detail_escaping_round_trips() {
        assert_eq!(escape_detail("a|b"), "a\\|b");
        assert_eq!(unescape_detail("a\\|b"), "a|b");
        assert_eq!(unescape_detail("a\\nb"), "a\nb");
        assert_eq!(unescape_detail("a\\\\b"), "a\\b");
        assert_eq!(unescape_detail("trailing\\"), "trailing\\");
    }
}
