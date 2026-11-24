//! System applets: uname, hostname, id, date, chmod, df, du, free,
//! ps, sync, clear, tty, mktemp, readlink, realpath.
//!
//! Parity target: busybox 1.36.1 + GNU. New FFI lives in `sys.rs`
//! (`uname`, `statvfs`, `gethostname`, `getuid`/`getgroups`, `sync`,
//! `ttyname`, `mktime`/`timegm`, `clock_settime`, `umask`).
//! Notable busybox-vs-GNU calls (verified on the VPS): `df`/`du`/`free`
//! round human sizes to one decimal (`4.0K`, `95.7M`); `free`'s
//! buff/cache includes `SReclaimable`; `ps -o vsz` prints plain KiB
//! below 10240 KiB and a human value above (`164m`, `2.0g`); `readlink
//! -f` / `realpath` need every component but the last to exist;
//! `chmod -v` prints `mode of 'x' changed to 0600 (rw-------)` even
//! when the mode did not change.

use crate::ls::blocks_1k;
use crate::sys;
use crate::{err, io_err, parse_args, EXIT_USAGE};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

// ------------------------------------------------------------- helpers ---

/// Busybox-style human size: `0` for zero, a plain number below 1024,
/// otherwise one decimal + suffix (`4.0K`, `95.7M`, `2.0G`).
pub fn human_size(bytes: u64) -> String {
    if bytes == 0 {
        return "0".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes}");
    }
    let units = ["K", "M", "G", "T", "P", "E"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    // `u` counts divisions; the first division lands on K (index 0).
    format!("{v:.1}{}", units[u - 1])
}

/// Round `x / unit` to the nearest whole unit (busybox `df -m` /
/// `free -m` rounding).
fn round_div(x: u64, unit: u64) -> u64 {
    (x + unit / 2) / unit
}

// ------------------------------------------------- /etc/passwd + group ---

struct PasswdEntry {
    name: String,
    uid: u32,
    gid: u32,
}

struct GroupEntry {
    name: String,
    gid: u32,
    members: Vec<String>,
}

fn load_passwd() -> Vec<PasswdEntry> {
    let mut out = Vec::new();
    if let Ok(text) = fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() >= 4 {
                if let (Ok(uid), Ok(gid)) = (f[2].parse(), f[3].parse()) {
                    out.push(PasswdEntry {
                        name: f[0].to_string(),
                        uid,
                        gid,
                    });
                }
            }
        }
    }
    out
}

fn load_groups() -> Vec<GroupEntry> {
    let mut out = Vec::new();
    if let Ok(text) = fs::read_to_string("/etc/group") {
        for line in text.lines() {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() >= 4 {
                if let Ok(gid) = f[2].parse() {
                    out.push(GroupEntry {
                        name: f[0].to_string(),
                        gid,
                        members: f[3]
                            .split(',')
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                            .collect(),
                    });
                }
            }
        }
    }
    out
}

fn user_name(uid: u32) -> String {
    load_passwd()
        .into_iter()
        .find(|e| e.uid == uid)
        .map(|e| e.name)
        .unwrap_or_else(|| uid.to_string())
}

fn group_name(gid: u32) -> String {
    load_groups()
        .into_iter()
        .find(|e| e.gid == gid)
        .map(|e| e.name)
        .unwrap_or_else(|| gid.to_string())
}

// ------------------------------------------------------- canonicalize ---

/// Owned path components (so symlink targets can be spliced into
/// the work queue without borrowing a dropped `PathBuf`).
#[derive(Clone)]
enum Comp {
    Root,
    Cur,
    Parent,
    Normal(std::ffi::OsString),
}

fn comps_of(p: &Path) -> VecDeque<Comp> {
    p.components()
        .map(|c| match c {
            Component::RootDir | Component::Prefix(_) => Comp::Root,
            Component::CurDir => Comp::Cur,
            Component::ParentDir => Comp::Parent,
            Component::Normal(n) => Comp::Normal(n.to_os_string()),
        })
        .collect()
}

/// Resolve `path` to an absolute, symlink-free form (busybox
/// `readlink -f` / `realpath` semantics: every component but the last
/// must exist, unless `allow_missing_tail` is false — then all must
/// exist — or `allow_missing_any` — then none need exist, as with
/// GNU `realpath -m`). `.` and `..` are resolved lexically against
/// the already-canonical prefix. Symlink loops fail with ELOOP after
/// 40 resolutions.
pub fn canonicalize_path(
    path: &Path,
    allow_missing_tail: bool,
    allow_missing_any: bool,
) -> io::Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut comps = comps_of(&abs);
    let mut resolved: Vec<Vec<u8>> = Vec::new();
    let mut links = 0u32;
    while let Some(comp) = comps.pop_front() {
        match comp {
            Comp::Root => {}
            Comp::Cur => {}
            Comp::Parent => {
                resolved.pop();
            }
            Comp::Normal(name) => {
                let is_last = comps.is_empty();
                let mut cand = PathBuf::from("/");
                for c in &resolved {
                    cand.push(std::ffi::OsStr::from_bytes(c));
                }
                cand.push(&name);
                match fs::symlink_metadata(&cand) {
                    Ok(md) if md.file_type().is_symlink() => {
                        links += 1;
                        if links > 40 {
                            return Err(io::Error::from_raw_os_error(40)); // ELOOP
                        }
                        let target = fs::read_link(&cand)?;
                        if target.is_absolute() {
                            resolved.clear();
                        }
                        let target_comps = comps_of(&target);
                        for c in target_comps.into_iter().rev() {
                            comps.push_front(c);
                        }
                    }
                    Ok(_) => resolved.push(name.as_bytes().to_vec()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        if allow_missing_any || (allow_missing_tail && is_last) {
                            resolved.push(name.as_bytes().to_vec());
                        } else {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    let mut out = PathBuf::from("/");
    for c in resolved {
        out.push(std::ffi::OsStr::from_bytes(&c));
    }
    Ok(out)
}

/// Path of `path` relative to `base` (both absolute); `..` segments
/// as needed. Falls back to `path` when there is no common prefix.
pub fn relative_to(path: &Path, base: &Path) -> PathBuf {
    let p: Vec<Component> = path.components().collect();
    let b: Vec<Component> = base.components().collect();
    let mut common = 0;
    while common < p.len() && common < b.len() && p[common] == b[common] {
        common += 1;
    }
    if common == 0 {
        return path.to_path_buf();
    }
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &p[common..] {
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human_size(0), "0");
        assert_eq!(human_size(512), "512");
        assert_eq!(human_size(1023), "1023");
        assert_eq!(human_size(4096), "4.0K");
        assert_eq!(human_size(100_311_040), "95.7M");
        assert_eq!(human_size(501_555_200), "478.3M");
        assert_eq!(human_size(4_294_967_296), "4.0G");
    }

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_to(Path::new("/a/b/c"), Path::new("/a/x")),
            PathBuf::from("../b/c")
        );
        assert_eq!(
            relative_to(Path::new("/a/b"), Path::new("/a/b/c/d")),
            PathBuf::from("../..")
        );
        assert_eq!(
            relative_to(Path::new("/a/b"), Path::new("/a/b")),
            PathBuf::from(".")
        );
    }
}

// --------------------------------------------------------------- uname ---

pub fn uname(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("all", 'a'),
            ("kernel-name", 's'),
            ("nodename", 'n'),
            ("kernel-release", 'r'),
            ("kernel-version", 'v'),
            ("machine", 'm'),
            ("processor", 'p'),
            ("hardware-platform", 'i'),
            ("operating-system", 'o'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("uname", &e);
            return EXIT_USAGE;
        }
    };
    let Some(u) = sys::uname_info() else {
        err("uname", "cannot get system information");
        return 1;
    };
    let sysname = sys::uts_field(&u.sysname);
    let nodename = sys::uts_field(&u.nodename);
    let release = sys::uts_field(&u.release);
    let version = sys::uts_field(&u.version);
    let machine = sys::uts_field(&u.machine);
    // Linux reports no processor / hardware platform (GNU: "unknown").
    if args.has('a') {
        println!("{sysname} {nodename} {release} {version} {machine} GNU/Linux");
        return 0;
    }
    let mut fields: Vec<String> = Vec::new();
    if args.has('s') || args.flags.is_empty() {
        fields.push(sysname);
    }
    if args.has('n') {
        fields.push(nodename);
    }
    if args.has('r') {
        fields.push(release);
    }
    if args.has('v') {
        fields.push(version);
    }
    if args.has('m') {
        fields.push(machine);
    }
    if args.has('p') {
        fields.push("unknown".to_string());
    }
    if args.has('i') {
        fields.push("unknown".to_string());
    }
    if args.has('o') {
        fields.push("GNU/Linux".to_string());
    }
    println!("{}", fields.join(" "));
    0
}

// ------------------------------------------------------------ hostname ---

/// FQDN for `hostname -f`: the first dotted name for our hostname in
/// /etc/hosts, else the hostname itself.
fn fqdn(hostname: &str) -> String {
    if let Ok(text) = fs::read_to_string("/etc/hosts") {
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let names: Vec<&str> = line.split_whitespace().collect();
            if names.len() >= 2 && names[1..].contains(&hostname) {
                for n in &names[1..] {
                    if n.contains('.') {
                        return n.to_string();
                    }
                }
            }
        }
    }
    hostname.to_string()
}

pub fn hostname_cmd(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "F:",
        &[
            ("short", 's'),
            ("fqdn", 'f'),
            ("domain", 'd'),
            ("file", 'F'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("hostname", &e);
            return EXIT_USAGE;
        }
    };
    // Setting: `hostname NAME` or `hostname -F FILE`.
    let set_name: Option<String> = if let Some(f) = args.val('F') {
        match fs::read_to_string(f) {
            Ok(text) => text.lines().next().map(|l| l.trim().to_string()),
            Err(e) => return io_err("hostname", f, &e),
        }
    } else if !args.args.is_empty() {
        Some(args.args[0].clone())
    } else {
        None
    };
    if let Some(name) = set_name {
        if name.is_empty() {
            err("hostname", "empty hostname");
            return EXIT_USAGE;
        }
        let r = sys::set_hostname(&name);
        if r != 0 {
            let e = io::Error::last_os_error();
            err(
                "hostname",
                &format!("sethostname: {}", crate::os_error_text(&e)),
            );
            return 1;
        }
        return 0;
    }
    let Some(host) = sys::hostname() else {
        err("hostname", "cannot get hostname");
        return 1;
    };
    if args.has('s') {
        println!("{}", host.split('.').next().unwrap_or(&host));
    } else if args.has('f') {
        println!("{}", fqdn(&host));
    } else if args.has('d') {
        let f = fqdn(&host);
        // No domain part: busybox/GNU print nothing at all, not
        // even a newline.
        if let Some((_, domain)) = f.split_once('.') {
            println!("{domain}");
        }
    } else {
        println!("{host}");
    }
    0
}

// ------------------------------------------------------------------ id ---

const ID_USAGE: &str = "Usage: id [-ugGnr] [USER]\n\nPrint information about USER or the current user\n\n\t-u\tUser ID\n\t-g\tGroup ID\n\t-G\tSupplementary group IDs\n\t-n\tPrint names instead of numbers\n\t-r\tPrint real ID instead of effective ID";

/// Groups for a named user: primary gid first, then the groups in
/// /etc/group that list the user as a member (file order).
fn groups_for_user(name: &str, primary_gid: u32) -> Vec<u32> {
    let mut out = vec![primary_gid];
    for g in load_groups() {
        if g.gid != primary_gid && g.members.iter().any(|m| m == name) {
            out.push(g.gid);
        }
    }
    out
}

pub fn id(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("user", 'u'),
            ("group", 'g'),
            ("groups", 'G'),
            ("name", 'n'),
            ("real", 'r'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("id", &e);
            return EXIT_USAGE;
        }
    };
    let show_user = args.has('u');
    let show_group = args.has('g');
    let show_groups = args.has('G');
    let names = args.has('n');
    let real = args.has('r');
    if names && !show_user && !show_group && !show_groups {
        // busybox prints its usage and exits 1.
        eprintln!("{ID_USAGE}");
        return 1;
    }
    if args.args.len() > 1 {
        err("id", "extra operand");
        return EXIT_USAGE;
    }

    // Resolve the subject: the current process, or a named user.
    let passwd = load_passwd();
    let (uid, euid, gid, egid, groups): (u32, u32, u32, u32, Vec<u32>) =
        if let Some(name) = args.args.first() {
            let Some(entry) = passwd.iter().find(|e| e.name == *name) else {
                err("id", &format!("unknown user {name}"));
                return 1;
            };
            let groups = groups_for_user(&entry.name, entry.gid);
            (entry.uid, entry.uid, entry.gid, entry.gid, groups)
        } else {
            let (uid, euid, gid, egid) = sys::uids();
            // Supplementary groups, kernel order; the effective gid
            // is listed separately by -G (busybox dedups it).
            (uid, euid, gid, egid, sys::supplementary_groups())
        };

    if show_user {
        let id = if real { uid } else { euid };
        if names {
            println!("{}", user_name(id));
        } else {
            println!("{id}");
        }
        return 0;
    }
    if show_group {
        let id = if real { gid } else { egid };
        if names {
            println!("{}", group_name(id));
        } else {
            println!("{id}");
        }
        return 0;
    }
    if show_groups {
        let mut all = vec![egid];
        for g in &groups {
            if *g != egid && !all.contains(g) {
                all.push(*g);
            }
        }
        let parts: Vec<String> = if names {
            all.iter().map(|g| group_name(*g)).collect()
        } else {
            all.iter().map(|g| g.to_string()).collect()
        };
        println!("{}", parts.join(" "));
        return 0;
    }

    // Default: uid=…(…) gid=…(…) groups=…(…),…
    let uname = user_name(euid);
    let gname = group_name(egid);
    let mut line = format!("uid={euid}({uname}) gid={egid}({gname})");
    if !groups.is_empty() {
        let parts: Vec<String> = groups
            .iter()
            .map(|g| format!("{g}({})", group_name(*g)))
            .collect();
        line.push_str(&format!(" groups={}", parts.join(",")));
    }
    println!("{line}");
    0
}

// --------------------------------------------------------------- date ---

/// Parse a date string (busybox `-d` set): `@<seconds>`, or
/// `YYYY-MM-DD[ HH:MM[:SS]]` / `YYYY-MM-DDTHH:MM:SS`. Returns the unix
/// time, or None when the string is not a valid date (busybox rejects
/// `tomorrow`, negative `@`, month 13, …).
fn parse_datetime(s: &str, utc: bool) -> Option<i64> {
    if let Some(num) = s.strip_prefix('@') {
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return num.parse::<i64>().ok();
    }
    let (date_part, time_part) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let d: Vec<&str> = date_part.split('-').collect();
    if d.len() != 3 {
        return None;
    }
    let (year, month, day) = (
        d[0].parse::<i64>().ok()?,
        d[1].parse::<i64>().ok()?,
        d[2].parse::<i64>().ok()?,
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Day-of-month validity (leap years included).
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let dim = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day > dim[(month - 1) as usize] {
        return None;
    }
    let (mut hour, mut min, mut sec) = (0i64, 0i64, 0i64);
    if let Some(t) = time_part {
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return None;
        }
        hour = parts[0].parse().ok()?;
        min = parts[1].parse().ok()?;
        if parts.len() == 3 {
            sec = parts[2].parse().ok()?;
        }
        if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=59).contains(&sec) {
            return None;
        }
    }
    let mut tm = sys::Tm {
        tm_sec: sec as i32,
        tm_min: min as i32,
        tm_hour: hour as i32,
        tm_mday: day as i32,
        tm_mon: (month - 1) as i32,
        tm_year: (year - 1900) as i32,
        tm_isdst: -1,
        ..sys::Tm::default()
    };
    let t = if utc {
        sys::mktime_utc(&mut tm)
    } else {
        sys::mktime_local(&mut tm)
    };
    if t == -1 {
        None
    } else {
        Some(t)
    }
}

/// Parse the positional set form `MMDDhhmm[[CC]YY][.ss]`.
fn parse_set_format(s: &str) -> Option<i64> {
    let now = sys::now_timespec().tv_sec;
    let (main, sec) = match s.split_once('.') {
        Some((m, sec)) => (m, sec.parse::<i64>().ok()?),
        None => (s, 0),
    };
    if !(0..=59).contains(&sec) || main.len() < 8 || main.len() > 12 {
        return None;
    }
    if !main.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let month: i64 = main[0..2].parse().ok()?;
    let day: i64 = main[2..4].parse().ok()?;
    let hour: i64 = main[4..6].parse().ok()?;
    let min: i64 = main[6..8].parse().ok()?;
    let year: i64 = match main.len() {
        8 => {
            // MMDDhhmm: current year.
            sys::format_time(now, "%Y").parse::<i64>().ok()?
        }
        10 => {
            // MMDDhhmmYY.
            let yy: i64 = main[8..10].parse().ok()?;
            if yy < 69 {
                2000 + yy
            } else {
                1900 + yy
            }
        }
        12 => main[8..12].parse().ok()?,
        _ => return None,
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
    {
        return None;
    }
    let mut tm = sys::Tm {
        tm_sec: sec as i32,
        tm_min: min as i32,
        tm_hour: hour as i32,
        tm_mday: day as i32,
        tm_mon: (month - 1) as i32,
        tm_year: (year - 1900) as i32,
        tm_isdst: -1,
        ..sys::Tm::default()
    };
    let t = sys::mktime_local(&mut tm);
    if t == -1 {
        None
    } else {
        Some(t)
    }
}

pub fn date(argv: &[String]) -> i32 {
    // Manual option scan: -I takes an optional attached value.
    let mut utc = false;
    let mut rfc2822 = false;
    let mut iso: Option<String> = None;
    let mut date_str: Option<String> = None;
    let mut set_str: Option<String> = None;
    let mut ref_file: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut no_more = false;
    while i < argv.len() {
        let a = &argv[i];
        if no_more {
            positional.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "--" => no_more = true,
            "-u" | "--utc" | "--universal" => utc = true,
            "-R" | "--rfc-2822" | "--rfc-email" => rfc2822 = true,
            "-I" | "--iso-8601" => iso = Some("date".to_string()),
            "-d" | "--date" => {
                i += 1;
                let Some(v) = argv.get(i) else {
                    err("date", "option requires an argument -- 'd'");
                    return EXIT_USAGE;
                };
                date_str = Some(v.clone());
            }
            "-s" | "--set" => {
                i += 1;
                let Some(v) = argv.get(i) else {
                    err("date", "option requires an argument -- 's'");
                    return EXIT_USAGE;
                };
                set_str = Some(v.clone());
            }
            "-r" | "--reference" => {
                i += 1;
                let Some(v) = argv.get(i) else {
                    err("date", "option requires an argument -- 'r'");
                    return EXIT_USAGE;
                };
                ref_file = Some(v.clone());
            }
            _ if a.starts_with("--date=") => date_str = Some(a[7..].to_string()),
            _ if a.starts_with("--set=") => set_str = Some(a[6..].to_string()),
            _ if a.starts_with("--reference=") => ref_file = Some(a[12..].to_string()),
            _ if a.starts_with("-I") => iso = Some(a[2..].to_string()),
            _ if a.starts_with("--iso-8601=") => iso = Some(a[12..].to_string()),
            _ if a.starts_with('-') && a.len() > 1 => {
                // Clustered short flags (-uR, -dVALUE, …).
                let chars: Vec<char> = a[1..].chars().collect();
                let mut j = 0;
                let mut bad: Option<char> = None;
                while j < chars.len() {
                    match chars[j] {
                        'u' => utc = true,
                        'R' => rfc2822 = true,
                        'I' => {
                            iso = Some(if j + 1 < chars.len() {
                                chars[j + 1..].iter().collect()
                            } else {
                                "date".to_string()
                            });
                            break;
                        }
                        'd' | 's' | 'r' => {
                            let opt = chars[j];
                            let val: Option<String> = if j + 1 < chars.len() {
                                Some(chars[j + 1..].iter().collect())
                            } else {
                                i += 1;
                                argv.get(i).cloned()
                            };
                            let Some(v) = val else {
                                err("date", &format!("option requires an argument -- '{opt}'"));
                                return EXIT_USAGE;
                            };
                            match opt {
                                'd' => date_str = Some(v),
                                's' => set_str = Some(v),
                                _ => ref_file = Some(v),
                            }
                            break;
                        }
                        c => {
                            bad = Some(c);
                            break;
                        }
                    }
                    j += 1;
                }
                if let Some(c) = bad {
                    err("date", &format!("invalid option -- '{c}'"));
                    return EXIT_USAGE;
                }
            }
            _ => positional.push(a.clone()),
        }
        i += 1;
    }

    if utc {
        sys::set_utc_tz();
    }

    // The time to display: -d > -r > now; -s / positional set form
    // set the clock first (busybox prints the error but still prints
    // the date and exits 0 when the set fails).
    let mut display: Option<i64> = None;
    if let Some(d) = &date_str {
        match parse_datetime(d, utc) {
            Some(t) => display = Some(t),
            None => {
                err("date", &format!("invalid date '{d}'"));
                return 1;
            }
        }
    } else if let Some(f) = &ref_file {
        match fs::metadata(f) {
            Ok(m) => {
                display = Some(m.mtime());
            }
            Err(e) => return io_err("date", f, &e),
        }
    }
    let mut set_to: Option<i64> = None;
    if let Some(s) = &set_str {
        match parse_datetime(s, utc) {
            Some(t) => set_to = Some(t),
            None => {
                err("date", &format!("invalid date '{s}'"));
                return 1;
            }
        }
    } else if let Some(p) = positional.first() {
        if !p.starts_with('+') {
            match parse_set_format(p) {
                Some(t) => {
                    set_to = Some(t);
                    positional.remove(0);
                }
                None => {
                    err("date", &format!("invalid date '{p}'"));
                    return 1;
                }
            }
        }
    }
    if let Some(t) = set_to {
        let ts = sys::Timespec {
            tv_sec: t,
            tv_nsec: 0,
        };
        if sys::set_realtime(&ts) != 0 {
            let e = io::Error::last_os_error();
            err(
                "date",
                &format!("can't set date: {}", crate::os_error_text(&e)),
            );
        }
        if display.is_none() {
            display = Some(t);
        }
    }
    let when = display.unwrap_or_else(|| sys::now_timespec().tv_sec);

    // The format.
    let format = positional
        .first()
        .and_then(|p| p.strip_prefix('+'))
        .map(|f| f.to_string());
    let out = if let Some(f) = format {
        sys::format_time(when, &f)
    } else if rfc2822 {
        sys::format_time(when, "%a, %d %b %Y %H:%M:%S %z")
    } else if let Some(spec) = &iso {
        let base = sys::format_time(when, "%Y-%m-%d");
        let off = if utc {
            "+00:00".to_string()
        } else {
            let gmtoff = sys::local_gmtoff(when);
            let sign = if gmtoff < 0 { '-' } else { '+' };
            let a = gmtoff.abs();
            format!("{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
        };
        match spec.as_str() {
            "date" => base,
            "hours" => format!("{}T{}:00:00{off}", base, sys::format_time(when, "%H")),
            "minutes" => format!("{}T{}{off}", base, sys::format_time(when, "%H:%M")),
            "seconds" => format!("{}T{}{off}", base, sys::format_time(when, "%H:%M:%S")),
            "ns" => format!(
                "{}T{}.000000000{off}",
                base,
                sys::format_time(when, "%H:%M:%S")
            ),
            _ => {
                err(
                    "date",
                    &format!("invalid argument '{spec}' for '--iso-8601'"),
                );
                return EXIT_USAGE;
            }
        }
    } else {
        sys::format_time(when, "%a %b %e %H:%M:%S %Z %Y")
    };
    println!("{out}");
    0
}

// -------------------------------------------------------------- chmod ---

/// `rwxrwxrwx` string for `chmod -v` (9 chars, `s`/`S`/`t`/`T`).
fn mode_string(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (i, (bit, ch)) in bits.iter().enumerate() {
        let mut c = if mode & bit != 0 { *ch } else { '-' };
        if i == 2 && mode & 0o4000 != 0 {
            c = if c == 'x' { 's' } else { 'S' };
        }
        if i == 5 && mode & 0o2000 != 0 {
            c = if c == 'x' { 's' } else { 'S' };
        }
        if i == 8 && mode & 0o1000 != 0 {
            c = if c == 'x' { 't' } else { 'T' };
        }
        s.push(c);
    }
    s
}

/// Apply one symbolic clause (`[ugoa]*[+-=][rwxXstugo]*`) to `mode`.
/// `is_dir` feeds `X`. Returns the new mode or an error string.
fn apply_clause(mode: u32, clause: &str, is_dir: bool, umask: u32) -> Result<u32, String> {
    let bytes: Vec<char> = clause.chars().collect();
    let mut i = 0;
    let mut who: u32 = 0;
    let mut who_given = false;
    while i < bytes.len() && matches!(bytes[i], 'u' | 'g' | 'o' | 'a') {
        who_given = true;
        who |= match bytes[i] {
            'u' => 0o700,
            'g' => 0o070,
            'o' => 0o007,
            _ => 0o777,
        };
        i += 1;
    }
    if i >= bytes.len() || !matches!(bytes[i], '+' | '-' | '=') {
        return Err(format!("invalid mode '{clause}'"));
    }
    let op = bytes[i];
    i += 1;
    if i >= bytes.len() {
        return Err(format!("invalid mode '{clause}'"));
    }
    let perms = &bytes[i..];
    let who_mask = if who_given { who } else { 0o777 };
    // Permission bits this clause asks for, in the classes it names.
    let mut perm_bits: u32 = 0;
    for &p in perms {
        match p {
            'r' => perm_bits |= 0o444,
            'w' => perm_bits |= 0o222,
            'x' => perm_bits |= 0o111,
            'X' => {
                if is_dir || mode & 0o111 != 0 {
                    perm_bits |= 0o111;
                }
            }
            's' => {
                if who_mask & 0o700 != 0 {
                    perm_bits |= 0o4000;
                }
                if who_mask & 0o070 != 0 {
                    perm_bits |= 0o2000;
                }
            }
            't' => perm_bits |= 0o1000,
            'u' | 'g' | 'o' => {
                let src = match p {
                    'u' => (mode >> 6) & 0o7,
                    'g' => (mode >> 3) & 0o7,
                    _ => mode & 0o7,
                };
                // Copy the source class's rwx into each named class.
                for class in 0..3 {
                    let shift = 6 - 3 * class;
                    let class_mask = 0o700 >> (3 * class);
                    if who_mask & class_mask != 0 {
                        perm_bits |= src << shift;
                    }
                }
            }
            _ => return Err(format!("invalid mode '{clause}'")),
        }
    }
    // Bits the clause touches, restricted to the named classes.
    let class_bits = perm_bits & who_mask;
    let special = perm_bits & 0o7000;
    match op {
        '+' => {
            // Without an explicit who, the umask masks the change
            // (setuid/setgid/sticky are outside the umask's range).
            let mut add = class_bits | special;
            if !who_given {
                add &= (!umask & 0o777) | special;
            }
            Ok(mode | add)
        }
        '-' => {
            let mut sub = class_bits | special;
            if !who_given {
                sub &= (!umask & 0o777) | special;
            }
            Ok(mode & !sub)
        }
        '=' => {
            // '=' clears the named classes (rwx + setuid for u,
            // setgid for g, sticky when all classes are named).
            let mut clear = who_mask;
            if who_mask & 0o700 != 0 {
                clear |= 0o4000;
            }
            if who_mask & 0o070 != 0 {
                clear |= 0o2000;
            }
            if who_mask == 0o777 {
                clear |= 0o1000;
            }
            Ok((mode & !clear) | class_bits | special)
        }
        _ => unreachable!(),
    }
}

/// Apply a whole symbolic mode (`clause,clause,…`) to `mode`.
fn apply_symbolic(mode: u32, spec: &str, is_dir: bool, umask: u32) -> Result<u32, String> {
    let mut m = mode;
    for clause in spec.split(',') {
        if clause.is_empty() {
            return Err(format!("invalid mode '{spec}'"));
        }
        m = apply_clause(m, clause, is_dir, umask)?;
    }
    Ok(m)
}

fn parse_octal_mode(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return None;
    }
    u32::from_str_radix(s, 8).ok()
}

/// Apply `mode` to one path (no recursion). Returns the new mode.
fn chmod_one(path: &Path, new_mode: u32, verbose: bool, changes_only: bool) -> io::Result<u32> {
    let old = fs::metadata(path)?.mode() & 0o7777;
    fs::set_permissions(path, fs::Permissions::from_mode(new_mode))?;
    if verbose || (changes_only && old != new_mode) {
        println!(
            "mode of '{}' changed to {:04o} ({})",
            path.display(),
            new_mode,
            mode_string(new_mode)
        );
    }
    Ok(new_mode)
}

fn chmod_recursive(
    path: &Path,
    compute: &dyn Fn(u32, bool) -> u32,
    verbose: bool,
    changes_only: bool,
    rc: &mut i32,
) {
    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            *rc = io_err("chmod", &path.to_string_lossy(), &e);
            return;
        }
    };
    let is_dir = md.is_dir();
    let cur = md.mode() & 0o7777;
    let new = compute(cur, is_dir);
    if let Err(e) = chmod_one(path, new, verbose, changes_only) {
        *rc = io_err("chmod", &path.to_string_lossy(), &e);
        return;
    }
    if !is_dir {
        return;
    }
    let rd = match fs::read_dir(path) {
        Ok(r) => r,
        Err(e) => {
            *rc = io_err("chmod", &path.to_string_lossy(), &e);
            return;
        }
    };
    for entry in rd.flatten() {
        let child = entry.path();
        let cmd = match fs::symlink_metadata(&child) {
            Ok(m) => m,
            Err(e) => {
                // GNU/busybox report the child and fail the run;
                // silently skipping it would hide a real error.
                *rc = io_err("chmod", &child.to_string_lossy(), &e);
                continue;
            }
        };
        if cmd.is_dir() {
            chmod_recursive(&child, compute, verbose, changes_only, rc);
        } else {
            let cur = cmd.mode() & 0o7777;
            let new = compute(cur, false);
            if let Err(e) = chmod_one(&child, new, verbose, changes_only) {
                *rc = io_err("chmod", &child.to_string_lossy(), &e);
            }
        }
    }
}

pub fn chmod(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "r:",
        &[
            ("recursive", 'R'),
            ("verbose", 'v'),
            ("changes", 'c'),
            ("reference", 'r'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("chmod", &e);
            return EXIT_USAGE;
        }
    };
    let reference = args.val('r').map(|s| s.to_string());
    let recursive = args.has('R');
    let verbose = args.has('v');
    let changes_only = args.has('c');
    let mut operands = args.args.clone();
    if operands.is_empty() {
        err("chmod", "missing operand");
        return EXIT_USAGE;
    }
    // The first operand is the mode, unless --reference is given.
    let umask = sys::current_umask();
    let compute: Box<dyn Fn(u32, bool) -> u32> = if let Some(ref_file) = reference {
        let mode = match fs::metadata(&ref_file) {
            Ok(m) => m.mode() & 0o7777,
            Err(e) => return io_err("chmod", &ref_file, &e),
        };
        Box::new(move |_, _| mode)
    } else {
        let spec = operands.remove(0);
        if operands.is_empty() {
            err("chmod", "missing operand after mode");
            return EXIT_USAGE;
        }
        if let Some(oct) = parse_octal_mode(&spec) {
            Box::new(move |_, _| oct)
        } else if spec
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
        {
            // GNU/busybox exit 1 (not 2) on an invalid mode.
            err("chmod", &format!("invalid mode '{spec}'"));
            return 1;
        } else {
            // Validate the symbolic mode up front (a bad mode fails
            // before any file is touched).
            if let Err(e) = apply_symbolic(0o644, &spec, false, umask) {
                err("chmod", &e);
                return 1;
            }
            let spec_owned = spec.clone();
            Box::new(move |cur, is_dir| {
                apply_symbolic(cur, &spec_owned, is_dir, umask).unwrap_or(cur)
            })
        }
    };
    let mut rc = 0;
    for p in &operands {
        let path = Path::new(p);
        if recursive {
            chmod_recursive(path, &compute, verbose, changes_only, &mut rc);
        } else {
            match fs::metadata(path) {
                Ok(md) => {
                    let cur = md.mode() & 0o7777;
                    let new = compute(cur, md.is_dir());
                    if let Err(e) = chmod_one(path, new, verbose, changes_only) {
                        rc = io_err("chmod", p, &e);
                    }
                }
                Err(e) => rc = io_err("chmod", p, &e),
            }
        }
    }
    rc
}

// ----------------------------------------------------------------- df ---

struct Mount {
    device: String,
    point: String,
    fstype: String,
}

/// Parse /proc/mounts: `device point fstype options …` (octal escapes
/// in device/point are unescaped).
fn read_mounts() -> Vec<Mount> {
    let mut out = Vec::new();
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return out;
    };
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let unescape = |s: &str| -> String {
            let mut r = String::new();
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let oct: String = chars.by_ref().take(3).collect();
                    if let Ok(n) = u32::from_str_radix(&oct, 8) {
                        if let Some(ch) = char::from_u32(n) {
                            r.push(ch);
                            continue;
                        }
                    }
                    r.push('\\');
                    r.push_str(&oct);
                } else {
                    r.push(c);
                }
            }
            r
        };
        out.push(Mount {
            device: unescape(fields[0]),
            point: unescape(fields[1]),
            fstype: fields[2].to_string(),
        });
    }
    out
}

/// Parse a `-B` size: plain number, or `N` with a K/M/G suffix.
fn parse_block_size(s: &str) -> Option<u64> {
    let (num, mult) = match s.chars().last() {
        Some('K') | Some('k') => (&s[..s.len() - 1], 1024u64),
        Some('M') => (&s[..s.len() - 1], 1024 * 1024),
        Some('G') => (&s[..s.len() - 1], 1024 * 1024 * 1024),
        _ => (s, 1u64),
    };
    num.parse::<u64>().ok().map(|v| v * mult)
}

/// Header label for a `-B` block size (busybox: `4K-blocks`,
/// `1M-blocks`, plain number otherwise).
fn block_size_label(unit: u64) -> String {
    if unit % (1024 * 1024) == 0 {
        format!("{}M-blocks", unit / (1024 * 1024))
    } else if unit % 1024 == 0 {
        format!("{}K-blocks", unit / 1024)
    } else {
        format!("{unit}-blocks")
    }
}

pub fn df(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "B:",
        &[
            ("all", 'a'),
            ("human-readable", 'h'),
            ("print-type", 'T'),
            ("inodes", 'i'),
            ("block-size", 'B'),
            ("total", 't'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("df", &e);
            return EXIT_USAGE;
        }
    };
    // `-k` / `-m` are flags; `-t` is --total here (busybox df has no
    // --total; GNU does). `-P` is accepted and ignored.
    let all = args.has('a');
    let human = args.has('h');
    let show_type = args.has('T');
    let inodes = args.has('i');
    let total = args.has('t');
    let unit: u64 = if human {
        1024
    } else if args.has('m') {
        1024 * 1024
    } else if let Some(b) = args.val('B') {
        match parse_block_size(b) {
            Some(0) => {
                err("df", "invalid block size '0'");
                return EXIT_USAGE;
            }
            Some(u) => u,
            None => {
                err("df", &format!("invalid block size '{b}'"));
                return EXIT_USAGE;
            }
        }
    } else {
        1024
    };

    let mounts = read_mounts();
    // Resolve operands to (device, mountpoint, fstype).
    let mut rows: Vec<(String, String, String, sys::Statvfs)> = Vec::new();
    let mut rc = 0;
    if args.args.is_empty() {
        for m in &mounts {
            let Some(v) = sys::statvfs_of(&m.point) else {
                continue;
            };
            if v.f_blocks == 0 && !all {
                continue;
            }
            rows.push((m.device.clone(), m.point.clone(), m.fstype.clone(), v));
        }
    } else {
        for operand in &args.args {
            let Some(v) = sys::statvfs_of(operand) else {
                rc = io_err("df", operand, &io::Error::last_os_error());
                continue;
            };
            // Match against the absolute path: a relative operand is
            // under no mountpoint as written ("text.txt" matches
            // nothing), so canonicalise first.
            let abs = fs::canonicalize(operand)
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(operand));
            let abs = abs.to_string_lossy().into_owned();
            // The mount containing this path: longest mountpoint
            // prefix (or a mount whose device is the operand).
            let mut best: Option<&Mount> = None;
            for m in &mounts {
                if m.device == *operand {
                    best = Some(m);
                    break;
                }
                let under = abs == m.point
                    || abs.starts_with(&format!("{}/", m.point.trim_end_matches('/')));
                if under {
                    match best {
                        Some(b) if b.point.len() >= m.point.len() => {}
                        _ => best = Some(m),
                    }
                }
            }
            match best {
                Some(m) => rows.push((m.device.clone(), m.point.clone(), m.fstype.clone(), v)),
                None => rows.push((operand.clone(), operand.clone(), "?".to_string(), v)),
            }
        }
    }

    // Column layout (measured against busybox): default
    // `%-20s%10s %9s %9s %4s %s`; `-h`/`-i` use `%-24s%6s …`.
    let fs_w = if human || inodes { 24 } else { 20 };
    let num_w = if human || inodes { 6 } else { 10 };
    let blocks_label = if inodes {
        "Inodes".to_string()
    } else if human {
        "Size".to_string()
    } else if args.has('m') {
        "1M-blocks".to_string()
    } else if args.val('B').is_some() {
        block_size_label(unit)
    } else {
        "1K-blocks".to_string()
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let header = |out: &mut dyn Write| -> io::Result<()> {
        // Busybox layout (measured): `%-20s%10s %9s %9s %4s %s`
        // by default; `-h`/`-i` use `%-24s%6s …`; `-T` inserts a
        // ` %-10s` type column after the filesystem.
        if show_type {
            writeln!(
                out,
                "{:<fs_w$} {:<10}{:>num_w$} {:>9} {:>9} {:>4} {}",
                "Filesystem",
                "Type",
                blocks_label,
                "Used",
                "Available",
                "Use%",
                "Mounted on",
                fs_w = fs_w,
                num_w = num_w
            )
        } else {
            writeln!(
                out,
                "{:<fs_w$}{:>num_w$} {:>9} {:>9} {:>4} {}",
                "Filesystem",
                blocks_label,
                "Used",
                "Available",
                "Use%",
                "Mounted on",
                fs_w = fs_w,
                num_w = num_w
            )
        }
    };
    if header(&mut out).is_err() {
        return 1;
    }
    let mut tot_blocks = 0u64;
    let mut tot_used = 0u64;
    let mut tot_avail = 0u64;
    for (device, point, fstype, v) in &rows {
        let (total_n, used_n, avail_n) = if inodes {
            (v.f_files, v.f_files - v.f_ffree, v.f_favail)
        } else {
            (
                round_div(v.f_blocks * v.f_frsize, unit),
                round_div((v.f_blocks - v.f_bfree) * v.f_frsize, unit),
                round_div(v.f_bavail * v.f_frsize, unit),
            )
        };
        let pct = if used_n + avail_n == 0 {
            "-".to_string()
        } else {
            let p = (used_n * 100 + (used_n + avail_n) / 2) / (used_n + avail_n);
            format!("{p}%")
        };
        tot_blocks += total_n;
        tot_used += used_n;
        tot_avail += avail_n;
        let (total_s, used_s, avail_s) = if human && !inodes {
            (
                human_size(total_n * unit),
                human_size(used_n * unit),
                human_size(avail_n * unit),
            )
        } else {
            (total_n.to_string(), used_n.to_string(), avail_n.to_string())
        };
        let line = if show_type {
            format!(
                "{:<fs_w$} {:<10}{:>num_w$} {:>9} {:>9} {:>4} {}",
                device,
                fstype,
                total_s,
                used_s,
                avail_s,
                pct,
                point,
                fs_w = fs_w,
                num_w = num_w
            )
        } else {
            format!(
                "{:<fs_w$}{:>num_w$} {:>9} {:>9} {:>4} {}",
                device,
                total_s,
                used_s,
                avail_s,
                pct,
                point,
                fs_w = fs_w,
                num_w = num_w
            )
        };
        if writeln!(out, "{line}").is_err() {
            return 1;
        }
    }
    if total {
        let pct = if tot_used + tot_avail == 0 {
            "-".to_string()
        } else {
            let p = (tot_used * 100 + (tot_used + tot_avail) / 2) / (tot_used + tot_avail);
            format!("{p}%")
        };
        let (total_s, used_s, avail_s) = if human && !inodes {
            (
                human_size(tot_blocks * unit),
                human_size(tot_used * unit),
                human_size(tot_avail * unit),
            )
        } else {
            (
                tot_blocks.to_string(),
                tot_used.to_string(),
                tot_avail.to_string(),
            )
        };
        let line = if show_type {
            format!(
                "{:<fs_w$} {:<10}{:>num_w$} {:>9} {:>9} {:>4} {}",
                "total",
                "-",
                total_s,
                used_s,
                avail_s,
                pct,
                "-",
                fs_w = fs_w,
                num_w = num_w
            )
        } else {
            format!(
                "{:<fs_w$}{:>num_w$} {:>9} {:>9} {:>4} {}",
                "total",
                total_s,
                used_s,
                avail_s,
                pct,
                "-",
                fs_w = fs_w,
                num_w = num_w
            )
        };
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();
    rc
}

// ----------------------------------------------------------------- du ---

struct DuOpts {
    all: bool,
    summarize: bool,
    human: bool,
    total: bool,
    max_depth: Option<usize>,
    bytes: bool,
    megabytes: bool,
    one_fs: bool,
    apparent: bool,
    nul: bool,
}

struct DuWalk {
    seen: HashSet<(u64, u64)>,
    rc: i32,
}

impl DuWalk {
    /// (blocks-1K, apparent-bytes) for `path`; prints entries
    /// (post-order) as they are visited.
    fn walk(
        &mut self,
        path: &Path,
        display: &str,
        depth: usize,
        opts: &DuOpts,
        out: &mut dyn Write,
        root_dev: u64,
    ) -> (u64, u64) {
        let md = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) => {
                self.rc = io_err("du", display, &e);
                return (0, 0);
            }
        };
        let dev = md.dev();
        if opts.one_fs && dev != root_dev {
            return (0, 0);
        }
        // Hard links are counted once (GNU rule): the printed size of
        // a repeat is still its own size, but it adds nothing to the
        // parent total.
        let key = (dev, md.ino());
        let counted = self.seen.insert(key);
        let own_blocks = if counted { blocks_1k(md.blocks()) } else { 0 };
        let own_bytes = if counted { md.len() } else { 0 };
        if !md.is_dir() {
            let (units, bytes) = du_display(own_blocks, own_bytes, opts);
            if opts.all || depth == 0 {
                self.print(units, bytes, display, opts, out);
            }
            return (own_blocks, own_bytes);
        }
        let mut sum_blocks = own_blocks;
        let mut sum_bytes = own_bytes;
        let rd = match fs::read_dir(path) {
            Ok(r) => r,
            Err(e) => {
                self.rc = io_err("du", display, &e);
                // Unreadable dir: its own blocks still count.
                let (units, bytes) = du_display(own_blocks, own_bytes, opts);
                if self.printable(depth, opts) {
                    self.print(units, bytes, display, opts, out);
                }
                return (own_blocks, own_bytes);
            }
        };
        for entry in rd.flatten() {
            let child = entry.path();
            let name = child.to_string_lossy().into_owned();
            let (b, s) = self.walk(&child, &name, depth + 1, opts, out, root_dev);
            sum_blocks += b;
            sum_bytes += s;
        }
        let (units, bytes) = du_display(sum_blocks, sum_bytes, opts);
        if self.printable(depth, opts) {
            self.print(units, bytes, display, opts, out);
        }
        (sum_blocks, sum_bytes)
    }

    /// Should this depth be printed (summarize / max-depth rules)?
    fn printable(&self, depth: usize, opts: &DuOpts) -> bool {
        if opts.summarize {
            depth == 0
        } else {
            match opts.max_depth {
                Some(d) => depth <= d,
                None => true,
            }
        }
    }

    fn print(&self, units: u64, bytes: u64, display: &str, opts: &DuOpts, out: &mut dyn Write) {
        if opts.human {
            let _ = write!(out, "{}\t{display}", human_size(bytes));
        } else {
            let _ = write!(out, "{units}\t{display}");
        }
        if opts.nul {
            let _ = write!(out, "\0");
        } else {
            let _ = writeln!(out);
        }
    }
}

/// The number `du` prints for a path (units) and the byte count the
/// human form is derived from: `-b` prints apparent bytes, `-m`
/// MiB, `--apparent-size` apparent KiB, otherwise disk blocks.
fn du_display(blocks: u64, apparent: u64, opts: &DuOpts) -> (u64, u64) {
    let bytes = if opts.bytes || opts.apparent {
        apparent
    } else {
        blocks * 1024
    };
    let units = if opts.bytes {
        apparent
    } else if opts.apparent {
        apparent.div_ceil(1024)
    } else if opts.megabytes {
        // Whole megabytes, rounded up (GNU/busybox: any non-empty
        // directory is at least 1M).
        blocks.div_ceil(1024)
    } else {
        blocks
    };
    (units, bytes)
}

pub fn du(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "d:",
        &[
            ("all", 'a'),
            ("summarize", 's'),
            ("human-readable", 'h'),
            ("total", 'c'),
            ("max-depth", 'd'),
            ("bytes", 'b'),
            ("block-size", 'k'),
            ("megabytes", 'm'),
            ("one-file-system", 'x'),
            ("apparent-size", 'A'),
            ("null", '0'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("du", &e);
            return EXIT_USAGE;
        }
    };
    let max_depth = match args.val('d') {
        Some(v) => match v.parse::<usize>() {
            Ok(n) => Some(n),
            Err(_) => {
                err("du", &format!("invalid maximum depth '{v}'"));
                return EXIT_USAGE;
            }
        },
        None => None,
    };
    let opts = DuOpts {
        all: args.has('a'),
        summarize: args.has('s'),
        human: args.has('h'),
        total: args.has('c'),
        max_depth,
        bytes: args.has('b'),
        megabytes: args.has('m'),
        one_fs: args.has('x'),
        apparent: args.has('A'),
        nul: args.has('0'),
    };
    let operands: Vec<String> = if args.args.is_empty() {
        vec![".".to_string()]
    } else {
        args.args.clone()
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut walk = DuWalk {
        seen: HashSet::new(),
        rc: 0,
    };
    let mut grand_blocks = 0u64;
    let mut grand_bytes = 0u64;
    for operand in &operands {
        let path = Path::new(operand);
        let root_dev = fs::symlink_metadata(path).map(|m| m.dev()).unwrap_or(0);
        let (b, s) = walk.walk(path, operand, 0, &opts, &mut out, root_dev);
        grand_blocks += b;
        grand_bytes += s;
    }
    if opts.total {
        let (units, bytes) = du_display(grand_blocks, grand_bytes, &opts);
        walk.print(units, bytes, "total", &opts, &mut out);
    }
    let _ = out.flush();
    walk.rc
}

// --------------------------------------------------------------- free ---

fn meminfo() -> HashMap<String, u64> {
    let mut map = HashMap::new();
    if let Ok(text) = fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            if let (Some(key), Some(val)) = (parts.next(), parts.next()) {
                if let Ok(n) = val.parse::<u64>() {
                    map.insert(key.trim_end_matches(':').to_string(), n);
                }
            }
        }
    }
    map
}

pub fn free(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("bytes", 'b'),
            ("kibi", 'k'),
            ("mebi", 'm'),
            ("gibi", 'g'),
            ("human", 'h'),
            ("total", 't'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("free", &e);
            return EXIT_USAGE;
        }
    };
    let human = args.has('h');
    // Unit in KiB (1 for -b, which prints bytes).
    let div: u64 = if args.has('b') {
        1
    } else if args.has('m') {
        1024
    } else if args.has('g') {
        1024 * 1024
    } else {
        1
    };
    let mi = meminfo();
    let total = mi.get("MemTotal").copied().unwrap_or(0);
    let free_k = mi.get("MemFree").copied().unwrap_or(0);
    let available = mi.get("MemAvailable").copied().unwrap_or(0);
    let shared = mi.get("Shmem").copied().unwrap_or(0);
    // GNU/busybox buff/cache: Buffers + Cached + SReclaimable.
    let buffcache = mi.get("Buffers").copied().unwrap_or(0)
        + mi.get("Cached").copied().unwrap_or(0)
        + mi.get("SReclaimable").copied().unwrap_or(0);
    let used = total.saturating_sub(free_k).saturating_sub(buffcache);
    let swap_total = mi.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = mi.get("SwapFree").copied().unwrap_or(0);
    let swap_used = swap_total.saturating_sub(swap_free);

    let fmt = |kib: u64| -> String {
        if human {
            human_size(kib * 1024)
        } else if args.has('b') {
            format!("{}", kib * 1024)
        } else {
            format!("{}", round_div(kib, div))
        }
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let _ = writeln!(
        out,
        "{:<7}{:>12}{:>12}{:>12}{:>12}{:>12}{:>12}",
        "", "total", "used", "free", "shared", "buff/cache", "available"
    );
    let _ = writeln!(
        out,
        "{:<7}{:>12}{:>12}{:>12}{:>12}{:>12}{:>12}",
        "Mem:",
        fmt(total),
        fmt(used),
        fmt(free_k),
        fmt(shared),
        fmt(buffcache),
        fmt(available)
    );
    let _ = writeln!(
        out,
        "{:<7}{:>12}{:>12}{:>12}",
        "Swap:",
        fmt(swap_total),
        fmt(swap_used),
        fmt(swap_free)
    );
    if args.has('t') {
        let _ = writeln!(
            out,
            "{:<7}{:>12}{:>12}{:>12}",
            "Total:",
            fmt(total + swap_total),
            fmt(used + swap_used),
            fmt(free_k + swap_free)
        );
    }
    let _ = out.flush();
    0
}

// ----------------------------------------------------------------- ps ---

struct ProcInfo {
    pid: u32,
    ppid: u32,
    pgrp: u32,
    session: u32,
    tty_nr: u64,
    tpgid: i64,
    state: char,
    utime_ticks: u64,
    stime_ticks: u64,
    nice: i64,
    num_threads: u64,
    start_ticks: u64,
    vsize: u64,
    rss_pages: i64,
    comm: String,
    cmdline: String,
    uid: u32,
    euid: u32,
    gid: u32,
    egid: u32,
}

fn parse_stat(text: &str) -> Option<ProcInfo> {
    // `pid (comm) state ppid pgrp session tty_nr tpgid flags …`
    // — comm may contain spaces and parens, so split on the last ')'.
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let pid: u32 = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 2..].split_whitespace().collect();
    if rest.len() < 22 {
        return None;
    }
    let n = |i: usize| rest.get(i).and_then(|s| s.parse::<i64>().ok());
    let u = |i: usize| rest.get(i).and_then(|s| s.parse::<u64>().ok());
    Some(ProcInfo {
        pid,
        ppid: n(1)? as u32,
        pgrp: n(2)? as u32,
        session: n(3)? as u32,
        tty_nr: u(4)?,
        tpgid: n(5)?,
        state: rest[0].chars().next().unwrap_or('?'),
        utime_ticks: u(11)?,
        stime_ticks: u(12)?,
        nice: n(16)?,
        num_threads: u(17)?,
        start_ticks: u(19)?,
        vsize: u(20)?,
        rss_pages: n(21)?,
        comm,
        cmdline: String::new(),
        uid: 0,
        euid: 0,
        gid: 0,
        egid: 0,
    })
}

fn read_procs() -> Vec<ProcInfo> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/proc") else {
        return out;
    };
    let mut pids: Vec<u32> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    pids.sort_unstable();
    for pid in pids {
        let base = format!("/proc/{pid}");
        let Ok(stat) = fs::read_to_string(format!("{base}/stat")) else {
            continue;
        };
        let Some(mut p) = parse_stat(&stat) else {
            continue;
        };
        // Command line; empty for kernel threads.
        if let Ok(cmd) = fs::read(format!("{base}/cmdline")) {
            let parts: Vec<String> = cmd
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect();
            p.cmdline = parts.join(" ");
        }
        if p.cmdline.is_empty() {
            p.cmdline = format!("[{}]", p.comm);
        }
        // Owner + real/effective ids.
        if let Ok(md) = fs::metadata(&base) {
            p.uid = md.uid();
            p.euid = md.uid();
            p.gid = md.gid();
            p.egid = md.gid();
        }
        if let Ok(status) = fs::read_to_string(format!("{base}/status")) {
            for line in status.lines() {
                if let Some(v) = line.strip_prefix("Uid:") {
                    let ids: Vec<u32> = v
                        .split_whitespace()
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if ids.len() >= 2 {
                        p.uid = ids[0];
                        p.euid = ids[1];
                    }
                }
                if let Some(v) = line.strip_prefix("Gid:") {
                    let ids: Vec<u32> = v
                        .split_whitespace()
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if ids.len() >= 2 {
                        p.gid = ids[0];
                        p.egid = ids[1];
                    }
                }
            }
        }
        out.push(p);
    }
    out
}

/// Boot time (seconds since the epoch) from /proc/stat.
fn boot_time() -> u64 {
    if let Ok(text) = fs::read_to_string("/proc/stat") {
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("btime ") {
                if let Ok(n) = v.trim().parse() {
                    return n;
                }
            }
        }
    }
    0
}

/// `ps` TIME column: total CPU seconds as `MM:SS`.
fn cpu_time(p: &ProcInfo) -> String {
    let secs = (p.utime_ticks + p.stime_ticks) / 100;
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Elapsed time since the process started: `MM:SS`, `HH:MM:SS`,
/// or `Nd` for a day or more (busybox form).
fn elapsed(p: &ProcInfo, now: u64, btime: u64) -> String {
    let start = btime + p.start_ticks / 100;
    let e = now.saturating_sub(start);
    if e >= 86400 {
        format!("{}d", e / 86400)
    } else if e >= 3600 {
        format!("{:02}:{:02}:{:02}", e / 3600, (e % 3600) / 60, e % 60)
    } else {
        format!("{:02}:{:02}", e / 60, e % 60)
    }
}

/// Controlling terminal name from the `tty_nr` dev_t, or `?`.
fn tty_name_of(nr: u64) -> String {
    if nr == 0 {
        return "?".to_string();
    }
    let major = ((nr >> 8) & 0xfff) | ((nr >> 32) & !0xfff);
    let minor = (nr & 0xff) | ((nr >> 12) & !0xff);
    match (major, minor) {
        (136, m) => format!("pts/{m}"),
        (4, m) if m < 64 => format!("tty{m}"),
        (4, m) => format!("ttyS{}", m - 64),
        (5, 0) => "tty".to_string(),
        (5, 1) => "console".to_string(),
        _ => "?".to_string(),
    }
}

/// `ps` STAT letters: state + `s` (session leader) + `+`
/// (foreground) + `l` (multi-threaded) + `N`/`\<` (nice) + `W`
/// (no memory — kernel threads).
fn stat_letters(p: &ProcInfo) -> String {
    let mut s = String::new();
    s.push(p.state);
    if p.pid == p.session {
        s.push('s');
    }
    if p.tpgid > 0 && p.pid as i64 == p.tpgid {
        s.push('+');
    }
    if p.num_threads > 1 {
        s.push('l');
    }
    if p.nice > 0 {
        s.push('N');
    } else if p.nice < 0 {
        s.push('<');
    }
    if p.vsize == 0 {
        s.push('W');
    }
    s
}

/// VSZ column: plain KiB below 10240 KiB, else a human value with
/// one decimal under 10 and none at or above (`17m`, `2.0g`).
fn vsz_str(p: &ProcInfo) -> String {
    let kib = p.vsize / 1024;
    if kib < 10240 {
        return format!("{kib}");
    }
    let mut v = kib as f64 / 1024.0;
    let mut unit = 'm';
    if v >= 1024.0 {
        v /= 1024.0;
        unit = 'g';
    }
    if v < 10.0 {
        format!("{v:.1}{unit}")
    } else {
        format!("{v:.0}{unit}")
    }
}

const PS_FIELDS: &[(&str, usize, bool)] = &[
    ("pid", 5, true),
    ("ppid", 5, true),
    ("pgid", 5, true),
    ("sid", 5, true),
    ("user", 8, false),
    ("ruser", 8, false),
    ("group", 8, false),
    ("rgroup", 8, false),
    ("vsz", 4, true),
    ("rss", 4, true),
    ("stat", 4, false),
    ("time", 5, true),
    ("tty", 6, false),
    ("etime", 7, true),
    ("nice", 3, true),
    // `comm` / `args` take the rest of the line.
    ("comm", 0, false),
    ("args", 0, false),
];

const PS_USAGE: &str =
    "user,group,comm,args,pid,ppid,pgid,etime,nice,rgroup,ruser,time,tty,vsz,sid,stat,rss";

fn ps_field_value(p: &ProcInfo, name: &str, now: u64, btime: u64) -> String {
    match name {
        "pid" => p.pid.to_string(),
        "ppid" => p.ppid.to_string(),
        "pgid" => p.pgrp.to_string(),
        "sid" => p.session.to_string(),
        "user" => user_name(p.euid),
        "ruser" => user_name(p.uid),
        "group" => group_name(p.egid),
        "rgroup" => group_name(p.gid),
        "vsz" => vsz_str(p),
        "rss" => format!("{}", p.rss_pages * 4),
        "stat" => stat_letters(p),
        "time" => cpu_time(p),
        "tty" => tty_name_of(p.tty_nr),
        "etime" => elapsed(p, now, btime),
        "nice" => p.nice.to_string(),
        "comm" => p.comm.clone(),
        "args" => p.cmdline.clone(),
        _ => String::new(),
    }
}

pub fn ps(argv: &[String]) -> i32 {
    // Manual scan: `-o` takes a value; `-e`/`-a` are accepted no-ops
    // (busybox lists every process by default).
    let mut fields: Option<Vec<String>> = None;
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if a == "-o" {
            i += 1;
            let Some(v) = argv.get(i) else {
                err("ps", "option requires an argument -- 'o'");
                return EXIT_USAGE;
            };
            fields = Some(v.split(',').map(|s| s.trim().to_string()).collect());
        } else if let Some(v) = a.strip_prefix("-o") {
            fields = Some(v.split(',').map(|s| s.trim().to_string()).collect());
        } else if a == "-e" || a == "-a" || a == "--all" {
            // No-op: all processes are listed anyway.
        } else if a.starts_with('-') && a.len() > 1 {
            err("ps", &format!("invalid option -- '{}'", &a[1..]));
            return EXIT_USAGE;
        } else {
            err("ps", &format!("invalid argument '{a}'"));
            return EXIT_USAGE;
        }
        i += 1;
    }
    let fields: Vec<String> = fields.unwrap_or_else(|| {
        ["pid", "user", "time", "args"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    });
    // Validate the field list (busybox error text, exact).
    for f in &fields {
        if !PS_FIELDS.iter().any(|(n, _, _)| n == f) {
            eprintln!("ps: bad -o argument '{f}', supported arguments: {PS_USAGE}");
            return 1;
        }
    }
    let procs = read_procs();
    let now = sys::now_timespec().tv_sec as u64;
    let btime = boot_time();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    // Header: field names, left-justified to the column width.
    // busybox prints COMMAND for both `comm` and `args`, and its own
    // short names for tty/etime/nice (TT/ELAPSED/NI).
    let mut header = String::new();
    for (idx, f) in fields.iter().enumerate() {
        let (_, w, _) = PS_FIELDS.iter().find(|(n, _, _)| n == f).unwrap();
        let name = match f.as_str() {
            "comm" | "args" => "COMMAND".to_string(),
            "tty" => "TT".to_string(),
            "etime" => "ELAPSED".to_string(),
            "nice" => "NI".to_string(),
            _ => f.to_uppercase(),
        };
        if *w == 0 {
            header.push_str(&name);
        } else if idx + 1 == fields.len() {
            header.push_str(&name);
        } else {
            header.push_str(&format!("{name:<w$} ", w = *w));
        }
    }
    let _ = writeln!(out, "{header}");
    for p in &procs {
        let mut line = String::new();
        for (idx, f) in fields.iter().enumerate() {
            let (_, w, right) = PS_FIELDS.iter().find(|(n, _, _)| n == f).unwrap();
            let val = ps_field_value(p, f, now, btime);
            if *w == 0 || idx + 1 == fields.len() {
                line.push_str(&val);
            } else if *right {
                line.push_str(&format!("{val:>w$} ", w = *w));
            } else {
                line.push_str(&format!("{val:<w$} ", w = *w));
            }
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();
    0
}

// --------------------------------------------------------------- sync ---

pub fn sync_cmd(argv: &[String]) -> i32 {
    let args = match parse_args(argv, "", &[("file-system", 'f')]) {
        Ok(a) => a,
        Err(e) => {
            err("sync", &e);
            return EXIT_USAGE;
        }
    };
    let _ = args.has('f');
    if args.args.is_empty() {
        sys::sync_all();
        return 0;
    }
    let mut rc = 0;
    for name in &args.args {
        match fs::File::open(name) {
            Ok(f) => {
                use std::os::unix::io::AsRawFd;
                if sys::syncfs_fd(f.as_raw_fd()) != 0 {
                    rc = io_err("sync", name, &io::Error::last_os_error());
                }
            }
            Err(e) => rc = io_err("sync", name, &e),
        }
    }
    rc
}

// -------------------------------------------------------------- clear ---

pub fn clear(_argv: &[String]) -> i32 {
    // busybox clear prints the sequence unconditionally (even with
    // TERM unset).
    let _ = io::stdout().write_all(b"\x1b[H\x1b[J");
    let _ = io::stdout().flush();
    0
}

// ---------------------------------------------------------------- tty ---

pub fn tty(argv: &[String]) -> i32 {
    let args = match parse_args(argv, "", &[("silent", 's'), ("quiet", 'q')]) {
        Ok(a) => a,
        Err(e) => {
            err("tty", &e);
            return EXIT_USAGE;
        }
    };
    let silent = args.has('s') || args.has('q');
    if sys::is_tty(0) {
        match sys::tty_name(0) {
            Some(name) => {
                if !silent {
                    println!("{name}");
                }
                0
            }
            None => {
                if !silent {
                    println!("not a tty");
                }
                1
            }
        }
    } else {
        if !silent {
            println!("not a tty");
        }
        1
    }
}

// ------------------------------------------------------------- mktemp ---

const MKTEMP_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Fill the trailing run of `X`s in `template` with random
/// alphanumerics (from /dev/urandom). Returns None when the template
/// does not end in at least six `X`s.
fn randomize_template(template: &str) -> Option<String> {
    let bytes = template.as_bytes();
    let mut xrun = 0;
    for &b in bytes.iter().rev() {
        if b == b'X' {
            xrun += 1;
        } else {
            break;
        }
    }
    if xrun < 6 {
        return None;
    }
    let mut rand = [0u8; 64];
    let n = {
        let mut f = fs::File::open("/dev/urandom").ok()?;
        use io::Read as _;
        f.read_exact(&mut rand).ok()?;
        rand
    };
    let mut out = template.as_bytes().to_vec();
    let start = bytes.len() - xrun;
    for (i, slot) in out[start..].iter_mut().enumerate() {
        *slot = MKTEMP_CHARS[(n[i % n.len()] as usize) % MKTEMP_CHARS.len()];
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

pub fn mktemp(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "p:",
        &[
            ("directory", 'd'),
            ("dry-run", 'u'),
            ("tmpdir", 'p'),
            ("tmpdir", 't'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("mktemp", &e);
            return EXIT_USAGE;
        }
    };
    let make_dir = args.has('d');
    let dry_run = args.has('u');
    let tmpdir_opt = args.val('p').map(|s| s.to_string());
    let in_tmpdir = args.has('t');
    if args.args.len() > 1 {
        err("mktemp", "too many templates");
        return EXIT_USAGE;
    }
    let tmpdir = tmpdir_opt
        .unwrap_or_else(|| std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string()));
    let template = match args.args.first() {
        Some(t) => {
            if in_tmpdir && !t.starts_with('/') {
                format!("{tmpdir}/{t}")
            } else {
                t.clone()
            }
        }
        None => format!("{tmpdir}/tmp.XXXXXX"),
    };
    for _ in 0..100 {
        let Some(name) = randomize_template(&template) else {
            // busybox: a template without XXXXXX is EINVAL.
            err("mktemp", "Invalid argument");
            return 1;
        };
        if dry_run {
            println!("{name}");
            return 0;
        }
        if make_dir {
            match fs::create_dir(&name) {
                Ok(()) => {
                    let _ = fs::set_permissions(&name, fs::Permissions::from_mode(0o700));
                    println!("{name}");
                    return 0;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return io_err("mktemp", &name, &e),
            }
        } else {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&name)
            {
                Ok(_) => {
                    println!("{name}");
                    return 0;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return io_err("mktemp", &name, &e),
            }
        }
    }
    err("mktemp", "too many temporary files");
    1
}

// ----------------------------------------------------------- readlink ---

pub fn readlink(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("canonicalize", 'f'),
            ("no-newline", 'n'),
            ("verbose", 'v'),
            ("quiet", 'q'),
            ("silent", 's'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("readlink", &e);
            return EXIT_USAGE;
        }
    };
    let canonical = args.has('f');
    let no_newline = args.has('n');
    let verbose = args.has('v');
    if args.args.is_empty() {
        err("readlink", "missing operand");
        return EXIT_USAGE;
    }
    let mut rc = 0;
    let mut lines: Vec<String> = Vec::new();
    for name in &args.args {
        let result: io::Result<String> = if canonical {
            // busybox -f: every component but the last must exist.
            canonicalize_path(Path::new(name), true, false)
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            fs::read_link(name).map(|p| p.to_string_lossy().into_owned())
        };
        match result {
            Ok(target) => lines.push(target),
            Err(e) => {
                rc = 1;
                if verbose {
                    let _ = io_err("readlink", name, &e);
                }
            }
        }
    }
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for (i, line) in lines.iter().enumerate() {
        if i + 1 == lines.len() && no_newline {
            let _ = write!(out, "{line}");
        } else {
            let _ = writeln!(out, "{line}");
        }
    }
    let _ = out.flush();
    rc
}

// ----------------------------------------------------------- realpath ---

pub fn realpath(argv: &[String]) -> i32 {
    let mut relative_to_opt: Option<String> = None;
    let mut relative_base_opt: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    let mut no_more = false;
    let mut bad: Option<String> = None;
    while i < argv.len() {
        let a = &argv[i];
        if no_more {
            rest.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "--" => no_more = true,
            "-e" | "--canonicalize-existing" => rest.push("-e".to_string()),
            "-m" | "--canonicalize-missing" => rest.push("-m".to_string()),
            "-s" | "--strip" | "--no-symlinks" => rest.push("-s".to_string()),
            "-q" | "--quiet" => rest.push("-q".to_string()),
            _ if a.starts_with("--relative-to=") => relative_to_opt = Some(a[14..].to_string()),
            _ if a.starts_with("--relative-base=") => relative_base_opt = Some(a[16..].to_string()),
            _ if a.starts_with("--relative-to") => {
                i += 1;
                match argv.get(i) {
                    Some(v) => relative_to_opt = Some(v.clone()),
                    None => {
                        bad = Some("option '--relative-to' requires an argument".to_string());
                        break;
                    }
                }
            }
            _ if a.starts_with("--relative-base") => {
                i += 1;
                match argv.get(i) {
                    Some(v) => relative_base_opt = Some(v.clone()),
                    None => {
                        bad = Some("option '--relative-base' requires an argument".to_string());
                        break;
                    }
                }
            }
            _ if a.starts_with('-') && a.len() > 1 && a != "-" => {
                // Clustered short flags (only -e/-m/-s/-q exist).
                for c in a[1..].chars() {
                    match c {
                        'e' | 'm' | 's' | 'q' => rest.push(format!("-{c}")),
                        _ => {
                            bad = Some(format!("invalid option -- '{c}'"));
                            break;
                        }
                    }
                }
                if bad.is_some() {
                    break;
                }
            }
            _ => rest.push(a.clone()),
        }
        i += 1;
    }
    if let Some(e) = bad {
        err("realpath", &e);
        return EXIT_USAGE;
    }
    let mut must_exist = false;
    let mut missing_ok = false;
    let mut strip = false;
    let mut quiet = false;
    let mut operands: Vec<String> = Vec::new();
    for a in &rest {
        match a.as_str() {
            "-e" => must_exist = true,
            "-m" => missing_ok = true,
            "-s" => strip = true,
            "-q" => quiet = true,
            _ => operands.push(a.clone()),
        }
    }
    if operands.is_empty() {
        err("realpath", "missing operand");
        return EXIT_USAGE;
    }
    // --relative-base implies --relative-to (GNU rule).
    if relative_to_opt.is_none() {
        relative_to_opt = relative_base_opt.clone();
    }
    let base = relative_to_opt
        .as_deref()
        .map(|b| canonicalize_path(Path::new(b), true, false).unwrap_or_else(|_| PathBuf::from(b)));
    let mut rc = 0;
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for name in &operands {
        let resolved: io::Result<PathBuf> = if strip {
            // Lexical only: absolute + resolve . and ..
            let abs: io::Result<PathBuf> = if Path::new(name).is_absolute() {
                Ok(PathBuf::from(name))
            } else {
                std::env::current_dir().map(|cwd| cwd.join(name))
            };
            match abs {
                Ok(abs) => {
                    let mut out_p = PathBuf::from("/");
                    for comp in abs.components() {
                        match comp {
                            Component::ParentDir => {
                                out_p.pop();
                            }
                            Component::Normal(c) => out_p.push(c),
                            _ => {}
                        }
                    }
                    Ok(out_p)
                }
                Err(e) => Err(e),
            }
        } else if missing_ok {
            canonicalize_path(Path::new(name), true, true)
        } else {
            // busybox default: every component but the last must
            // exist; -e requires all of them to exist.
            canonicalize_path(Path::new(name), !must_exist, false)
        };
        match resolved {
            Ok(mut p) => {
                if let Some(base) = &base {
                    let rel = relative_to(&p, base);
                    let under_base = match &relative_base_opt {
                        Some(rb) => {
                            let rb_c = canonicalize_path(Path::new(rb), true, false)
                                .unwrap_or_else(|_| PathBuf::from(rb));
                            p.starts_with(&rb_c)
                        }
                        None => true,
                    };
                    if under_base {
                        p = rel;
                    }
                }
                let _ = writeln!(out, "{}", p.display());
            }
            Err(e) => {
                rc = 1;
                if !quiet {
                    let _ = io_err("realpath", name, &e);
                }
            }
        }
    }
    let _ = out.flush();
    rc
}
