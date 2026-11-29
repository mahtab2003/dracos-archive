//! dracdev — dracOS device manager (Phase 2, M2).
//!
//! Coldplug: scan `/sys/dev/{char,block}` for `major:minor` entries, read
//! each device's `uevent` file for `DEVNAME`, and `mknod` any missing node
//! under `/dev`. Hotplug: listen on `NETLINK_KOBJECT_UEVENT` for
//! `add`/`remove`/`change` events and create/remove nodes accordingly.
//! After coldplug, the standard `/dev` symlinks (`fd`, `stdin`, `stdout`,
//! `stderr` → `/proc/self/fd…`) are created — they are not devices, so
//! no uevent ever creates them, but shells and tools expect them.
//!
//! No external crates: netlink + `mknod` go through the FFI in [`sys`].
//! All roots are configurable ([`Config`]) so host tests can run against a
//! fabricated sysfs tree and a scratch dev root.
//!
//! Design note: coldplug scans `/sys/dev/{char,block}` only, not
//! `/sys/class`. Every device that has a `dev_t` (and therefore needs a
//! node) appears under `/sys/dev`; `/sys/class` entries without a `dev`
//! file (e.g. network interfaces) need no node, and class entries with one
//! are the same devices `/sys/dev` already lists. Scanning `/sys/class` as
//! well would only duplicate work.

pub mod sys;

use draclog::Logger;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Roots dracdev works under. Defaults are the real `/sys` and `/dev`.
#[derive(Debug, Clone)]
pub struct Config {
    pub sys_root: PathBuf,
    pub dev_root: PathBuf,
}

impl Config {
    pub fn new(sys_root: impl Into<PathBuf>, dev_root: impl Into<PathBuf>) -> Self {
        Config {
            sys_root: sys_root.into(),
            dev_root: dev_root.into(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            sys_root: PathBuf::from("/sys"),
            dev_root: PathBuf::from("/dev"),
        }
    }
}

/// Character vs block device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Char,
    Block,
}

/// One device that needs a node under `/dev`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Node name relative to `/dev`, e.g. `ttyS0` or `snd/controlC0`.
    pub devname: String,
    pub major: u32,
    pub minor: u32,
    pub kind: DeviceKind,
}

/// glibc `makedev`: pack `(major, minor)` into a `dev_t`.
/// Encoding (see `sys/sysmacros.h`): major bits 0–11 go to bits 8–19,
/// major bits 12+ go to bits 32+, minor bits 0–7 go to bits 0–7, minor
/// bits 8+ go to bits 12+.
pub fn makedev(major: u32, minor: u32) -> u64 {
    let major = major as u64;
    let minor = minor as u64;
    ((major & 0xffff_f000) << 32)
        | ((major & 0xfff) << 8)
        | ((minor & 0xffff_ff00) << 12)
        | (minor & 0xff)
}

/// Inverse of [`makedev`] — used by tests to verify the encoding.
pub fn split_dev(dev: u64) -> (u32, u32) {
    let major = (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0xfff)) as u32;
    let minor = (((dev >> 12) & 0xffff_ff00) | (dev & 0xff)) as u32;
    (major, minor)
}

/// Validate a `DEVNAME` before it is joined onto the dev root. A uevent is
/// kernel data, but a crafted one (or a hostile sysfs entry) must never
/// escape `/dev`: reject absolute paths, `..` components and empty
/// components. Subdirectories (`snd/controlC0`, `input/event0`) are fine.
pub fn validate_devname(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty DEVNAME".to_string());
    }
    if name.contains('\0') {
        return Err("DEVNAME contains NUL".to_string());
    }
    if name.starts_with('/') {
        return Err(format!("absolute DEVNAME '{name}'"));
    }
    for component in name.split('/') {
        if component == ".." {
            return Err(format!("DEVNAME '{name}' contains '..'"));
        }
        if component.is_empty() {
            return Err(format!("DEVNAME '{name}' contains an empty component"));
        }
    }
    Ok(())
}

/// Permission bits for a node, by device name. The default (0660,
/// root-only) is the secure choice for most devices (disks, ttys,
/// `/dev/mem`, …), but the classic world-accessible devices must be
/// 0666 or a non-root user cannot do the most basic things: without a
/// writable `/dev/null` every `>/dev/null` redirect fails with EACCES,
/// and without a readable `/dev/urandom` `mktemp` and anything needing
/// randomness fails (found 2026-11-25 in the M4b parity run, where the
/// guest's non-root login shell hit both). This matches the kernel /
/// udev defaults for these names (`/dev/tty` is the controlling
/// terminal alias; `/dev/ptmx` is the pty master multiplexor).
pub fn node_mode(devname: &str) -> u32 {
    match devname {
        "null" | "zero" | "full" | "random" | "urandom" | "tty" | "ptmx" => 0o666,
        _ => sys::NODE_MODE,
    }
}

/// What `create_node` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOutcome {
    /// A new node was created.
    Created,
    /// A node with the right type and `dev_t` already existed.
    AlreadyPresent,
    /// A stale node (wrong type, wrong `dev_t`, wrong file type) was
    /// replaced.
    Replaced,
    /// A node with the right type and `dev_t` but the wrong mode was
    /// re-chmodded to the wanted mode.
    ModeFixed,
}

/// Create `/dev/<devname>` for `device`, creating parent directories as
/// needed. An existing node with the right type and `dev_t` is left alone;
/// any other existing entry at that path (stale node, regular file,
/// symlink) is removed first and never followed.
pub fn create_node(dev_root: &Path, device: &Device) -> io::Result<NodeOutcome> {
    validate_devname(&device.devname)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let path = dev_root.join(&device.devname);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let want_rdev = makedev(device.major, device.minor);
    let want_perm = node_mode(&device.devname);
    let mode = match device.kind {
        DeviceKind::Char => sys::S_IFCHR | want_perm,
        DeviceKind::Block => sys::S_IFBLK | want_perm,
    };
    if let Ok(md) = fs::symlink_metadata(&path) {
        let ft = md.file_type();
        let right_kind = match device.kind {
            DeviceKind::Char => ft.is_char_device(),
            DeviceKind::Block => ft.is_block_device(),
        };
        if right_kind && md.rdev() == want_rdev {
            // Right device, but the mode may be stale (e.g. a node
            // created by an older dracdev, or a rootfs image built
            // with different modes): fix it in place.
            if md.mode() & 0o7777 != want_perm {
                fs::set_permissions(&path, fs::Permissions::from_mode(want_perm))?;
                return Ok(NodeOutcome::ModeFixed);
            }
            return Ok(NodeOutcome::AlreadyPresent);
        }
        // Stale node: remove the entry itself (never follow a symlink)
        // and recreate it below.
        fs::remove_file(&path)?;
        sys::do_mknod(path.to_str().unwrap_or_default(), mode, want_rdev)?;
        // mknod honours the process umask, so set the mode explicitly
        // (see below).
        fs::set_permissions(&path, fs::Permissions::from_mode(want_perm))?;
        return Ok(NodeOutcome::Replaced);
    }
    sys::do_mknod(path.to_str().unwrap_or_default(), mode, want_rdev)?;
    // mknod(2) masks the requested mode with the process umask (0666
    // becomes 0644 under the usual 022), so the mode must be set
    // explicitly afterwards — chmod is not umask-masked. Without this
    // the well-known 0666 devices came out 0644 and the M4b failure
    // persisted (found 2026-11-25 by the live mode test).
    fs::set_permissions(&path, fs::Permissions::from_mode(want_perm))?;
    Ok(NodeOutcome::Created)
}

/// Standard `/dev` symlinks every Linux system provides, created by
/// dracdev after coldplug (they are not devices, so no uevent ever
/// creates them — but programs expect them):
///   /dev/fd     -> /proc/self/fd      (process substitution `<(...)`,
///                                     `>(...)` and anything opening
///                                     `/dev/fd/N` needs this)
///   /dev/stdin  -> /proc/self/fd/0
///   /dev/stdout -> /proc/self/fd/1
///   /dev/stderr -> /proc/self/fd/2
/// The targets are per-process (`self` = whoever opens the link), which
/// is the standard semantics. A static symlink in the rootfs image would
/// be hidden by the devtmpfs mount over `/dev`, so dracdev must create
/// them at boot. Found 2026-11-25: bash 5.3 process substitution failed
/// in the M4c guest (`/dev/fd/63: No such file or directory`) because
/// `/dev/fd` did not exist.
pub const STANDARD_LINKS: [(&str, &str); 4] = [
    ("fd", "/proc/self/fd"),
    ("stdin", "/proc/self/fd/0"),
    ("stdout", "/proc/self/fd/1"),
    ("stderr", "/proc/self/fd/2"),
];

/// What `create_standard_links` did for one link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkOutcome {
    /// A new symlink was created.
    Created,
    /// A symlink with the right target already existed.
    AlreadyPresent,
    /// A stale entry (wrong target, regular file, wrong-type node) was
    /// replaced by the correct symlink.
    Replaced,
}

/// Create one standard link under `dev_root`. An existing symlink with
/// the right target is left alone; any other existing entry is removed
/// first (never followed) and replaced. A directory at the path is an
/// error — directories are never removed.
pub fn create_standard_link(dev_root: &Path, name: &str, target: &str) -> io::Result<LinkOutcome> {
    let path = dev_root.join(name);
    match fs::symlink_metadata(&path) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                if let Ok(existing) = fs::read_link(&path) {
                    if existing.as_os_str() == target {
                        return Ok(LinkOutcome::AlreadyPresent);
                    }
                }
            }
            // Stale entry: remove the entry itself (never follow a
            // symlink) and recreate it below. Directories fail here
            // (remove_file errors on them) — that is the safe outcome.
            fs::remove_file(&path)?;
            std::os::unix::fs::symlink(target, &path)?;
            Ok(LinkOutcome::Replaced)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(target, &path)?;
            Ok(LinkOutcome::Created)
        }
        Err(e) => Err(e),
    }
}

/// Result counts for [`create_standard_links`].
#[derive(Debug, Default)]
pub struct StandardLinksStats {
    pub created: usize,
    pub present: usize,
    pub replaced: usize,
    pub errors: usize,
}

/// Create all [`STANDARD_LINKS`] under `dev_root`. Per-link failures are
/// logged and counted, so one bad entry never aborts the rest.
pub fn create_standard_links(dev_root: &Path, log: &Logger) -> StandardLinksStats {
    let mut stats = StandardLinksStats::default();
    if !Path::new("/proc/self/fd").exists() {
        log.warn(
            "dracdev",
            "create_standard_links: /proc/self/fd is not reachable (is /proc mounted?) — links will dangle until it is",
        );
    }
    for (name, target) in STANDARD_LINKS {
        match create_standard_link(dev_root, name, target) {
            Ok(LinkOutcome::Created) => stats.created += 1,
            Ok(LinkOutcome::AlreadyPresent) => stats.present += 1,
            Ok(LinkOutcome::Replaced) => {
                log.warn(
                    "dracdev",
                    &format!("standard link: replaced stale entry /dev/{name}"),
                );
                stats.replaced += 1;
            }
            Err(e) => {
                log.error(
                    "dracdev",
                    &format!("standard link: cannot create /dev/{name}: {e}"),
                );
                stats.errors += 1;
            }
        }
    }
    log.info(
        "dracdev",
        &format!(
            "standard links done: {} created, {} already present, {} replaced, {} errors",
            stats.created, stats.present, stats.replaced, stats.errors
        ),
    );
    stats
}

/// Remove `/dev/<devname>` if it exists. Returns `true` when a node was
/// removed, `false` when nothing was there. Directories are never removed
/// (`remove_file` fails on them, and the error is returned).
pub fn remove_node(dev_root: &Path, devname: &str) -> io::Result<bool> {
    validate_devname(devname).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let path = dev_root.join(devname);
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            fs::remove_file(&path)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Uevent action, from the `ACTION@DEVPATH` first field (or the `ACTION=`
/// key, which the kernel also sends).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Add,
    Remove,
    Change,
    Other(String),
}

/// One parsed kernel uevent.
#[derive(Debug, Clone)]
pub struct Uevent {
    pub action: Action,
    pub devpath: String,
    pub subsystem: String,
    pub devname: Option<String>,
    pub major: Option<u32>,
    pub minor: Option<u32>,
    pub devtype: Option<String>,
}

impl Uevent {
    /// Block devices (`SUBSYSTEM=block`) get block nodes; everything else
    /// gets a character node.
    pub fn kind(&self) -> DeviceKind {
        if self.subsystem == "block" {
            DeviceKind::Block
        } else {
            DeviceKind::Char
        }
    }
}

/// Parse one raw uevent datagram: NUL-separated fields, the first being
/// `ACTION@DEVPATH`, the rest `KEY=VALUE`. Fields without `=` (other than
/// the first) are skipped, so a future kernel field never breaks parsing.
pub fn parse_uevent(data: &[u8]) -> Result<Uevent, String> {
    let fields: Vec<String> = data
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    let Some(first) = fields.first() else {
        return Err("empty uevent".to_string());
    };
    let (action_s, devpath) = first
        .split_once('@')
        .ok_or_else(|| format!("uevent first field has no '@': {first}"))?;
    let mut ue = Uevent {
        action: match action_s {
            "add" => Action::Add,
            "remove" => Action::Remove,
            "change" => Action::Change,
            other => Action::Other(other.to_string()),
        },
        devpath: devpath.to_string(),
        subsystem: String::new(),
        devname: None,
        major: None,
        minor: None,
        devtype: None,
    };
    for field in fields.iter().skip(1) {
        let Some((key, value)) = field.split_once('=') else {
            continue; // tolerate bare fields
        };
        match key {
            "ACTION" => {
                ue.action = match value {
                    "add" => Action::Add,
                    "remove" => Action::Remove,
                    "change" => Action::Change,
                    other => Action::Other(other.to_string()),
                }
            }
            "DEVPATH" => ue.devpath = value.to_string(),
            "SUBSYSTEM" => ue.subsystem = value.to_string(),
            "DEVNAME" => ue.devname = Some(value.to_string()),
            "MAJOR" => {
                ue.major = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("uevent MAJOR not a number: {value}"))?,
                )
            }
            "MINOR" => {
                ue.minor = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("uevent MINOR not a number: {value}"))?,
                )
            }
            "DEVTYPE" => ue.devtype = Some(value.to_string()),
            _ => {}
        }
    }
    Ok(ue)
}

/// Handle one parsed uevent: `add` creates the node, `remove` deletes it,
/// `change` is logged only, anything else is ignored. Never panics on
/// malformed events — a bad event is a warning, not a daemon crash.
pub fn handle_uevent(cfg: &Config, ue: &Uevent, log: &Logger) {
    match &ue.action {
        Action::Add => match (ue.devname.clone(), ue.major, ue.minor) {
            (Some(name), Some(major), Some(minor)) => {
                let dev = Device {
                    devname: name.clone(),
                    major,
                    minor,
                    kind: ue.kind(),
                };
                match create_node(&cfg.dev_root, &dev) {
                    Ok(NodeOutcome::Created) => log.info(
                        "dracdev",
                        &format!(
                            "uevent add: created /dev/{name} ({}:{}, {:?})",
                            major, minor, dev.kind
                        ),
                    ),
                    Ok(NodeOutcome::AlreadyPresent) => log.debug(
                        "dracdev",
                        &format!("uevent add: /dev/{name} already present"),
                    ),
                    Ok(NodeOutcome::Replaced) => log.warn(
                        "dracdev",
                        &format!("uevent add: replaced stale node /dev/{name}"),
                    ),
                    Ok(NodeOutcome::ModeFixed) => {
                        log.info("dracdev", &format!("uevent add: fixed mode of /dev/{name}"))
                    }
                    Err(e) => log.error(
                        "dracdev",
                        &format!("uevent add: cannot create /dev/{name}: {e}"),
                    ),
                }
            }
            _ => log.warn(
                "dracdev",
                &format!(
                    "uevent add: {} missing DEVNAME/MAJOR/MINOR — ignored",
                    ue.devpath
                ),
            ),
        },
        Action::Remove => match &ue.devname {
            Some(name) => match remove_node(&cfg.dev_root, name) {
                Ok(true) => log.info("dracdev", &format!("uevent remove: removed /dev/{name}")),
                Ok(false) => log.debug(
                    "dracdev",
                    &format!("uevent remove: /dev/{name} already gone"),
                ),
                Err(e) => log.error(
                    "dracdev",
                    &format!("uevent remove: cannot remove /dev/{name}: {e}"),
                ),
            },
            None => log.debug(
                "dracdev",
                &format!("uevent remove: {} has no DEVNAME — ignored", ue.devpath),
            ),
        },
        Action::Change => log.debug(
            "dracdev",
            &format!("uevent change: {} — logged only", ue.devpath),
        ),
        Action::Other(a) => log.debug("dracdev", &format!("uevent {a}: {} — ignored", ue.devpath)),
    }
}

/// Coldplug result counts.
#[derive(Debug, Default)]
pub struct ColdplugStats {
    pub created: usize,
    pub present: usize,
    pub replaced: usize,
    pub mode_fixed: usize,
    pub skipped: usize,
    pub errors: usize,
    /// Standard `/dev` symlinks (`fd`, `stdin`, `stdout`, `stderr`).
    pub links_created: usize,
    pub links_present: usize,
    pub links_replaced: usize,
    pub links_errors: usize,
}

/// Coldplug scan: for each of `/sys/dev/char` and `/sys/dev/block`, every
/// `major:minor` entry's `uevent` file gives `DEVNAME` (and `MAJOR`/`MINOR`
/// as a cross-check against the directory name). Malformed entries are
/// skipped with a warning; per-device failures are logged and counted, so
/// one bad device never aborts the scan.
pub fn coldplug(cfg: &Config, log: &Logger) -> ColdplugStats {
    let mut stats = ColdplugStats::default();
    for (kind, sub) in [
        (DeviceKind::Char, "dev/char"),
        (DeviceKind::Block, "dev/block"),
    ] {
        let dir = cfg.sys_root.join(sub);
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                log.error(
                    "dracdev",
                    &format!("coldplug: cannot list {}: {e}", dir.display()),
                );
                stats.errors += 1;
                continue;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some((major_s, minor_s)) = name.split_once(':') else {
                log.warn(
                    "dracdev",
                    &format!("coldplug: skipping malformed entry {sub}/{name}"),
                );
                stats.skipped += 1;
                continue;
            };
            let (mut major, mut minor) = match (major_s.parse::<u32>(), minor_s.parse::<u32>()) {
                (Ok(a), Ok(b)) => (a, b),
                _ => {
                    log.warn(
                        "dracdev",
                        &format!("coldplug: skipping malformed entry {sub}/{name}"),
                    );
                    stats.skipped += 1;
                    continue;
                }
            };
            // The uevent file in the device directory carries DEVNAME
            // (and MAJOR/MINOR, which must agree with the directory name).
            let uevent_path = entry.path().join("uevent");
            let text = match fs::read_to_string(&uevent_path) {
                Ok(t) => t,
                Err(e) => {
                    log.warn(
                        "dracdev",
                        &format!("coldplug: no uevent file for {sub}/{name}: {e} — skipped"),
                    );
                    stats.skipped += 1;
                    continue;
                }
            };
            let mut devname: Option<String> = None;
            for line in text.lines() {
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                match k {
                    "DEVNAME" => devname = Some(v.to_string()),
                    "MAJOR" => {
                        if let Ok(m) = v.parse::<u32>() {
                            if m != major {
                                log.warn(
                                    "dracdev",
                                    &format!(
                                        "coldplug: {sub}/{name} uevent MAJOR {m} != directory major {major} — using uevent value"
                                    ),
                                );
                            }
                            major = m;
                        }
                    }
                    "MINOR" => {
                        if let Ok(m) = v.parse::<u32>() {
                            if m != minor {
                                log.warn(
                                    "dracdev",
                                    &format!(
                                        "coldplug: {sub}/{name} uevent MINOR {m} != directory minor {minor} — using uevent value"
                                    ),
                                );
                            }
                            minor = m;
                        }
                    }
                    _ => {}
                }
            }
            let Some(devname) = devname else {
                log.warn(
                    "dracdev",
                    &format!("coldplug: {sub}/{name} has no DEVNAME — skipped"),
                );
                stats.skipped += 1;
                continue;
            };
            let device = Device {
                devname,
                major,
                minor,
                kind,
            };
            match create_node(&cfg.dev_root, &device) {
                Ok(NodeOutcome::Created) => stats.created += 1,
                Ok(NodeOutcome::AlreadyPresent) => stats.present += 1,
                Ok(NodeOutcome::Replaced) => {
                    log.warn(
                        "dracdev",
                        &format!("coldplug: replaced stale node /dev/{}", device.devname),
                    );
                    stats.replaced += 1;
                }
                Ok(NodeOutcome::ModeFixed) => {
                    log.info(
                        "dracdev",
                        &format!("coldplug: fixed mode of /dev/{}", device.devname),
                    );
                    stats.mode_fixed += 1;
                }
                Err(e) => {
                    log.error(
                        "dracdev",
                        &format!("coldplug: cannot create /dev/{}: {e}", device.devname),
                    );
                    stats.errors += 1;
                }
            }
        }
    }
    log.info(
        "dracdev",
        &format!(
            "coldplug done: {} created, {} already present, {} replaced, {} modes fixed, {} skipped, {} errors",
            stats.created, stats.present, stats.replaced, stats.mode_fixed, stats.skipped, stats.errors
        ),
    );
    // Standard /dev symlinks (fd/stdin/stdout/stderr) are not devices —
    // no uevent creates them — so coldplug creates them explicitly.
    // They must exist before any login shell starts: bash process
    // substitution `<(...)` opens /dev/fd/N (M4c).
    let links = create_standard_links(&cfg.dev_root, log);
    stats.links_created = links.created;
    stats.links_present = links.present;
    stats.links_replaced = links.replaced;
    stats.links_errors = links.errors;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn raw_uevent(s: &str) -> Vec<u8> {
        // Fields joined by NUL, like the kernel sends.
        let mut v = s.replace('|', "\0").into_bytes();
        v.push(0);
        v
    }

    #[test]
    fn parse_add_uevent() {
        let data = raw_uevent(
            "add@/devices/pci0000:00/0000:00:05.0/virtio1/block/vda|ACTION=add|DEVPATH=/devices/pci0000:00/0000:00:05.0/virtio1/block/vda|SUBSYSTEM=block|DEVNAME=vda|DEVTYPE=disk|MAJOR=254|MINOR=0",
        );
        let ue = parse_uevent(&data).unwrap();
        assert_eq!(ue.action, Action::Add);
        assert_eq!(
            ue.devpath,
            "/devices/pci0000:00/0000:00:05.0/virtio1/block/vda"
        );
        assert_eq!(ue.subsystem, "block");
        assert_eq!(ue.devname.as_deref(), Some("vda"));
        assert_eq!(ue.major, Some(254));
        assert_eq!(ue.minor, Some(0));
        assert_eq!(ue.devtype.as_deref(), Some("disk"));
        assert_eq!(ue.kind(), DeviceKind::Block);
    }

    #[test]
    fn parse_char_uevent_subsystem_not_block() {
        let data = raw_uevent(
            "add@/devices/virtual/tty/ttyS0|ACTION=add|DEVPATH=/devices/virtual/tty/ttyS0|SUBSYSTEM=tty|DEVNAME=ttyS0|MAJOR=4|MINOR=64",
        );
        let ue = parse_uevent(&data).unwrap();
        assert_eq!(ue.kind(), DeviceKind::Char);
        assert_eq!(ue.devname.as_deref(), Some("ttyS0"));
    }

    #[test]
    fn parse_remove_and_change() {
        let rm = parse_uevent(&raw_uevent(
            "remove@/devices/virtual/misc/kvm|ACTION=remove|DEVPATH=/devices/virtual/misc/kvm|SUBSYSTEM=misc|DEVNAME=kvm|MAJOR=10|MINOR=232",
        ))
        .unwrap();
        assert_eq!(rm.action, Action::Remove);
        let ch = parse_uevent(&raw_uevent(
            "change@/devices/pci0000:00/0000:00:02.0|ACTION=change|DEVPATH=/devices/pci0000:00/0000:00:02.0|SUBSYSTEM=pci",
        ))
        .unwrap();
        assert_eq!(ch.action, Action::Change);
        assert_eq!(ch.devname, None);
        assert_eq!(ch.major, None);
    }

    #[test]
    fn parse_malformed_rejected() {
        assert!(parse_uevent(b"").is_err());
        assert!(parse_uevent(b"no-at-sign-here\0").is_err());
        assert!(parse_uevent(&raw_uevent("add@/x|ACTION=add|MAJOR=notanumber|MINOR=0")).is_err());
        // Bare fields without '=' are tolerated, not fatal.
        let ue = parse_uevent(&raw_uevent(
            "add@/x|BAREFIELD|ACTION=add|DEVNAME=foo|MAJOR=1|MINOR=3",
        ))
        .unwrap();
        assert_eq!(ue.devname.as_deref(), Some("foo"));
    }

    #[test]
    fn parse_action_from_first_field_when_key_missing() {
        // Kernel always sends ACTION=, but the first field alone is enough.
        let ue = parse_uevent(&raw_uevent("add@/x|DEVNAME=foo|MAJOR=1|MINOR=3")).unwrap();
        assert_eq!(ue.action, Action::Add);
    }

    #[test]
    fn makedev_split_dev_round_trip() {
        for (major, minor) in [
            (1u32, 3u32),
            (1, 5),
            (4, 64),
            (8, 0),
            (8, 16),
            (254, 0),
            (259, 0),
            (259, 15),
            (10, 232),
            (511, 4095),
            (0, 0),
        ] {
            let dev = makedev(major, minor);
            assert_eq!(split_dev(dev), (major, minor), "round-trip {major}:{minor}");
        }
        // Spot-check the classic encoding: 1:3 (null) is dev_t 0x103.
        assert_eq!(makedev(1, 3), 0x103);
        assert_eq!(makedev(4, 64), 0x440);
    }

    #[test]
    fn node_mode_world_accessible_devices() {
        // The classic world-accessible devices (kernel/udev defaults).
        for name in ["null", "zero", "full", "random", "urandom", "tty", "ptmx"] {
            assert_eq!(node_mode(name), 0o666, "{name} must be world-accessible");
        }
        // Everything else keeps the secure 0660 default.
        for name in [
            "ttyS0", "tty1", "console", "kmsg", "mem", "sda", "vda", "kvm",
        ] {
            assert_eq!(node_mode(name), sys::NODE_MODE, "{name} keeps the default");
        }
        // Nested names never match the well-known list.
        assert_eq!(node_mode("pts/0"), sys::NODE_MODE);
        assert_eq!(node_mode("snd/controlC0"), sys::NODE_MODE);
    }

    #[test]
    fn devname_validation() {
        assert!(validate_devname("ttyS0").is_ok());
        assert!(validate_devname("snd/controlC0").is_ok());
        assert!(validate_devname("input/event0").is_ok());
        assert!(validate_devname("mapper/control").is_ok());
        assert!(validate_devname("").is_err());
        assert!(validate_devname("/etc/passwd").is_err());
        assert!(validate_devname("../etc/passwd").is_err());
        assert!(validate_devname("snd/../etc/passwd").is_err());
        assert!(validate_devname("a//b").is_err());
        assert!(validate_devname("a/").is_err());
        assert!(validate_devname("a\0b").is_err());
    }

    /// Coldplug against a fabricated sysfs tree that contains only
    /// malformed entries: no mknod is attempted, so this runs unprivileged.
    /// Real node creation is covered by the (ignored) live tests.
    #[test]
    fn coldplug_skips_malformed_entries_without_mknod() {
        let base = std::env::temp_dir().join("dracdev-coldplug-skip-test");
        let _ = fs::remove_dir_all(&base);
        let sys = base.join("sys");
        let dev = base.join("dev");
        fs::create_dir_all(sys.join("dev/char")).unwrap();
        fs::create_dir_all(sys.join("dev/block")).unwrap();
        fs::create_dir_all(&dev).unwrap();
        // Entry with a bad name (no colon).
        fs::create_dir_all(sys.join("dev/char/notadevice")).unwrap();
        // Entry with a good name but no uevent file.
        fs::create_dir_all(sys.join("dev/char/1:3")).unwrap();
        // Entry with a uevent file but no DEVNAME.
        let d = sys.join("dev/block/8:0");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("uevent"), "MAJOR=8\nMINOR=0\nDEVTYPE=disk\n").unwrap();
        let log = Logger::console_only(draclog::Level::Error);
        let cfg = Config::new(sys, dev.clone());
        let stats = coldplug(&cfg, &log);
        assert_eq!(stats.skipped, 3);
        assert_eq!(stats.created, 0);
        assert_eq!(stats.errors, 0);
        // No device node was created — but the standard /dev symlinks
        // (fd/stdin/stdout/stderr) are created by every coldplug, even
        // one that finds no devices (M4c).
        let mut entries: Vec<String> = fs::read_dir(&dev)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, ["fd", "stderr", "stdin", "stdout"]);
        assert_eq!(stats.links_created, 4);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn coldplug_missing_sys_root_is_error_not_panic() {
        let base = std::env::temp_dir().join("dracdev-coldplug-missing-test");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let log = Logger::console_only(draclog::Level::Error);
        let cfg = Config::new(base.join("nosuchsys"), base.join("dev"));
        let stats = coldplug(&cfg, &log);
        assert_eq!(stats.errors, 2); // char + block listings both fail
        assert_eq!(stats.created, 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn standard_links_created_and_idempotent() {
        let base = std::env::temp_dir().join("dracdev-stdlinks-test");
        let _ = fs::remove_dir_all(&base);
        let dev = base.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let log = Logger::console_only(draclog::Level::Error);
        let stats = create_standard_links(&dev, &log);
        assert_eq!(stats.errors, 0);
        assert_eq!(stats.created, 4);
        assert_eq!(stats.present, 0);
        for (name, target) in STANDARD_LINKS {
            let p = dev.join(name);
            assert!(
                fs::symlink_metadata(&p).unwrap().file_type().is_symlink(),
                "/dev/{name} is not a symlink"
            );
            assert_eq!(
                fs::read_link(&p).unwrap().to_str().unwrap(),
                target,
                "/dev/{name} wrong target"
            );
        }
        // Second run: all already present, nothing recreated.
        let stats2 = create_standard_links(&dev, &log);
        assert_eq!(stats2.errors, 0);
        assert_eq!(stats2.created, 0);
        assert_eq!(stats2.present, 4);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn standard_links_replace_stale_entries() {
        let base = std::env::temp_dir().join("dracdev-stdlinks-stale-test");
        let _ = fs::remove_dir_all(&base);
        let dev = base.join("dev");
        fs::create_dir_all(&dev).unwrap();
        // A regular file where the fd link belongs.
        fs::write(dev.join("fd"), "not a link").unwrap();
        // A symlink with the wrong target where stdin belongs.
        std::os::unix::fs::symlink("/etc/passwd", dev.join("stdin")).unwrap();
        // A directory where stdout belongs: must NOT be removed.
        fs::create_dir_all(dev.join("stdout")).unwrap();
        let log = Logger::console_only(draclog::Level::Error);
        let stats = create_standard_links(&dev, &log);
        assert_eq!(stats.created, 1); // stderr only
        assert_eq!(stats.replaced, 2); // fd + stdin
        assert_eq!(stats.errors, 1); // stdout is a directory
        assert_eq!(
            fs::read_link(dev.join("fd")).unwrap().to_str().unwrap(),
            "/proc/self/fd"
        );
        assert_eq!(
            fs::read_link(dev.join("stdin")).unwrap().to_str().unwrap(),
            "/proc/self/fd/0"
        );
        assert!(dev.join("stdout").is_dir(), "directory was removed?!");
        assert_eq!(
            fs::read_link(dev.join("stderr")).unwrap().to_str().unwrap(),
            "/proc/self/fd/2"
        );
        let _ = fs::remove_dir_all(&base);
    }

    // Keep the HashMap import used (uevent-file parsing is exercised via
    // coldplug above); this also documents the KEY=VALUE shape.
    #[test]
    fn uevent_file_shape() {
        let mut m = HashMap::new();
        for line in "DEVNAME=null\nMAJOR=1\nMINOR=3\n".lines() {
            let (k, v) = line.split_once('=').unwrap();
            m.insert(k, v);
        }
        assert_eq!(m["DEVNAME"], "null");
        assert_eq!(m["MAJOR"], "1");
    }

    /// Regression test for the armv7 `poll` ABI bug (2026-11-29): the
    /// FFI declared `nfds: u64`, which on 32-bit ARM shifts the AAPCS
    /// registers so the kernel sees a garbage `nfds` and a 1 ms timeout —
    /// the kernel then writes `revents` past the one `pollfd` supplied,
    /// clobbering the stack, and dracdev died with SIGSEGV ~2 s after
    /// "listening for kernel uevents" (armv7 boot run 1: 51/55; reproduced
    /// under qemu-arm-static on the VPS host, exit 139). The timeout half
    /// of this test fails on the buggy declaration (a 200 ms wait returns
    /// after ~1 ms); the wakeup half proves a readable fd wakes the poll.
    /// (Netlink injection is not used here: sending a uevent needs
    /// CAP_NET_ADMIN, so it cannot run in the unprivileged test suite.)
    #[test]
    fn poll_readable_timeout_and_wakeup() {
        use std::io::Write;
        use std::os::unix::io::AsRawFd;
        use std::os::unix::net::UnixStream;
        let fd = sys::open_uevent_socket().expect("open uevent socket");
        // Drain any stray kernel uevent queued before the test, so the
        // timing half measures the timeout, not a pending datagram.
        let mut buf = vec![0u8; 65536];
        for _ in 0..8 {
            if sys::poll_readable(fd, 0).expect("drain poll") {
                let _ = sys::recv_uevent(fd, &mut buf);
            } else {
                break;
            }
        }
        // Nothing queued: a 200 ms wait must actually wait (~200 ms,
        // not ~1 ms) and report not-ready.
        let start = std::time::Instant::now();
        assert_eq!(sys::poll_readable(fd, 200).expect("poll"), false);
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(150),
            "poll returned after {:?}, not ~200 ms — timeout arg lost?",
            start.elapsed()
        );
        sys::do_close(fd);
        // Wakeup half on a socketpair (no privileges needed): poll must
        // report ready once a byte is written.
        let (a, mut b) = UnixStream::pair().expect("socketpair");
        assert_eq!(
            sys::poll_readable(a.as_raw_fd(), 0).expect("poll idle"),
            false
        );
        b.write_all(b"x").expect("write wakeup byte");
        assert_eq!(
            sys::poll_readable(a.as_raw_fd(), 500).expect("poll ready"),
            true
        );
        drop(a);
        drop(b);
    }
}
