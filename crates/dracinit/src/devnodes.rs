//! Essential static `/dev` nodes, created by PID 1 at startup (Phase 9 M5).
//!
//! The initramfs ships almost no `/dev` entries (only a 32-byte regular
//! file `urandom`), and the kernel does **not** auto-mount devtmpfs for an
//! initramfs boot — `devtmpfs_mount()` is only called from
//! `prepare_namespace()`, the real-root path, so it never runs here
//! (verified in the 6.18.65 source, `init/do_mounts.c`). The kernel
//! creates `/dev/console` itself for init's stdio, but `/dev/null`,
//! `/dev/zero`, `/dev/full`, `/dev/tty` and the rest do not exist when
//! dracinit starts.
//!
//! That is fatal for `std::process::Command`: `.output()` (and any
//! `.stdin(Stdio::null())` / `.stdout(Stdio::null())` spawn) opens
//! `/dev/null` in the child before `execve`, and the open fails ENOENT —
//! so the spawn reports "No such file or directory" for a binary that
//! plainly exists. Found 2026-11-28, when the Phase 9 M5 verify's
//! reboot-from-installed-disk phase failed on exactly this: dracinit's
//! early-boot `blkid` spawn (and the `dracpkg` sysupgrade check) died
//! with ENOENT while the same binaries ran fine from the shell and from
//! dracinstall — raw `fork`+`execve` never touches `/dev/null`, and
//! dracdev's coldplug creates the nodes later, which is why the same
//! spawns succeed once services have started. Proven with a minimal
//! Rust probe as PID 1 in the guest: `Command` failed ENOENT for
//! `/usr/bin/blkid`, `/sbin/blkid` and `/usr/bin/dracpkg` while raw
//! `fork`+`execve` of the same paths exited 0.
//!
//! dracinit therefore mounts devtmpfs on `/dev` itself at startup
//! (before the `/dev/pts` mount) AND creates the nodes itself,
//! before the first spawn: the same seven world-accessible char
//! devices dracdev's coldplug creates (`dracdev::node_mode`), with
//! the same stale-entry semantics — an existing node with the right
//! type and `dev_t` is left alone (mode fixed if wrong); any other
//! entry at that path (the image's regular `urandom` file, a symlink)
//! is removed first and never followed. The static nodes are the
//! fallback for a failed devtmpfs mount, and they also fix the mode
//! devtmpfs gives the well-known nodes (0600) back to the 0666 the
//! system expects. dracdev's later coldplug sees the correct nodes
//! and leaves them alone, so the two agree by construction.
//!
//! The devtmpfs mount is what the disk boot needs, not just the
//! static nodes: blkid resolves `root=UUID=…` by probing the block
//! devices in `/dev`, and no static table can name them — the
//! kernel populates `/dev/vda*` only once devtmpfs is mounted
//! (found 2026-11-28, verify run 6).

use crate::sys;
use draclog::Logger;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;

/// (name, major, minor) — the classic world-accessible char devices
/// (kernel/udev defaults). `/dev/console` is not listed: the kernel
/// creates it for init's stdio before PID 1 starts.
pub const ESSENTIAL_NODES: &[(&str, u32, u32)] = &[
    ("null", 1, 3),
    ("zero", 1, 5),
    ("full", 1, 7),
    ("random", 1, 8),
    ("urandom", 1, 9),
    ("tty", 5, 0),
    ("ptmx", 5, 2),
];

/// Permission bits for the essential nodes (kernel/udev default).
pub const ESSENTIAL_MODE: u32 = 0o666;

/// What `ensure_one` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOutcome {
    /// A new node was created.
    Created,
    /// A node with the right type and `dev_t` already existed.
    AlreadyPresent,
    /// A stale entry (wrong type, wrong `dev_t`, wrong file type) was
    /// replaced.
    Replaced,
    /// A node with the right type and `dev_t` but the wrong mode was
    /// re-chmodded to the wanted mode.
    ModeFixed,
}

/// Result counts for [`ensure_essential_nodes`].
#[derive(Debug, Default)]
pub struct DevNodesStats {
    pub created: usize,
    pub present: usize,
    pub replaced: usize,
    pub mode_fixed: usize,
    /// One message per node that could not be ensured (never fatal to
    /// the caller — dracdev's coldplug creates the nodes later anyway).
    pub errors: Vec<String>,
}

/// Create one essential node under `dev_root`. Mirrors
/// `dracdev::create_node` for char devices (same stale-entry handling,
/// same explicit chmod — `mknod(2)` masks the mode with the umask).
fn ensure_one(dev_root: &Path, name: &str, major: u32, minor: u32) -> Result<NodeOutcome, String> {
    let path = dev_root.join(name);
    let want_rdev = sys::makedev(major, minor);
    let mode = sys::S_IFCHR | ESSENTIAL_MODE;
    if let Ok(md) = fs::symlink_metadata(&path) {
        let ft = md.file_type();
        if ft.is_char_device() && md.rdev() == want_rdev {
            if md.mode() & 0o7777 != ESSENTIAL_MODE {
                fs::set_permissions(&path, fs::Permissions::from_mode(ESSENTIAL_MODE))
                    .map_err(|e| format!("chmod /dev/{name}: {e}"))?;
                return Ok(NodeOutcome::ModeFixed);
            }
            return Ok(NodeOutcome::AlreadyPresent);
        }
        // Stale entry: remove the entry itself (never follow a symlink)
        // and recreate it below.
        fs::remove_file(&path).map_err(|e| format!("remove stale /dev/{name}: {e}"))?;
        sys::do_mknod(path.to_str().unwrap_or_default(), mode, want_rdev)
            .map_err(|e| format!("mknod /dev/{name}: {e}"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(ESSENTIAL_MODE))
            .map_err(|e| format!("chmod /dev/{name}: {e}"))?;
        return Ok(NodeOutcome::Replaced);
    }
    sys::do_mknod(path.to_str().unwrap_or_default(), mode, want_rdev)
        .map_err(|e| format!("mknod /dev/{name}: {e}"))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(ESSENTIAL_MODE))
        .map_err(|e| format!("chmod /dev/{name}: {e}"))?;
    Ok(NodeOutcome::Created)
}

/// Create all [`ESSENTIAL_NODES`] under `dev_root` (normally `/dev`).
/// Per-node failures are logged and counted, so one bad entry never
/// aborts the rest — and never fails the boot: without `/dev/null` the
/// first `Command` spawn fails, but dracdev's coldplug will create the
/// nodes a moment later, so the boot can still proceed to the rescue
/// shell or the services that need them.
pub fn ensure_essential_nodes(dev_root: &Path, log: &Logger) -> DevNodesStats {
    let mut stats = DevNodesStats::default();
    for (name, major, minor) in ESSENTIAL_NODES {
        match ensure_one(dev_root, name, *major, *minor) {
            Ok(NodeOutcome::Created) => {
                log.info(
                    "dracinit",
                    &format!("created /dev/{name} ({major}:{minor})"),
                );
                stats.created += 1;
            }
            Ok(NodeOutcome::AlreadyPresent) => stats.present += 1,
            Ok(NodeOutcome::Replaced) => {
                log.warn("dracinit", &format!("replaced stale entry /dev/{name}"));
                stats.replaced += 1;
            }
            Ok(NodeOutcome::ModeFixed) => {
                log.info("dracinit", &format!("fixed mode of /dev/{name}"));
                stats.mode_fixed += 1;
            }
            Err(e) => {
                log.error("dracinit", &format!("cannot create /dev/{name}: {e}"));
                stats.errors.push(format!("/dev/{name}: {e}"));
            }
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dracinit-devnodes-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn table_matches_kernel_defaults() {
        // The classic majors/minors (see `man 4 null`, `man 4 tty`,
        // `man 4 ptmx`); the mode must stay world-accessible or a
        // non-root user cannot do the most basic things.
        assert_eq!(
            ESSENTIAL_NODES,
            &[
                ("null", 1, 3),
                ("zero", 1, 5),
                ("full", 1, 7),
                ("random", 1, 8),
                ("urandom", 1, 9),
                ("tty", 5, 0),
                ("ptmx", 5, 2),
            ]
        );
        assert_eq!(ESSENTIAL_MODE, 0o666);
        // No duplicates, no nested names, no console (the kernel makes it).
        let mut names: Vec<&str> = ESSENTIAL_NODES.iter().map(|(n, _, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ESSENTIAL_NODES.len());
        assert!(!ESSENTIAL_NODES
            .iter()
            .any(|(n, _, _)| n.contains('/') || *n == "console"));
    }

    #[test]
    fn makedev_round_trip() {
        for (major, minor) in [
            (1, 3),
            (1, 5),
            (1, 7),
            (1, 8),
            (1, 9),
            (5, 0),
            (5, 2),
            (511, 4095),
        ] {
            assert_eq!(sys::split_dev(sys::makedev(major, minor)), (major, minor));
        }
        assert_eq!(sys::makedev(1, 3), 0x103);
        assert_eq!(sys::makedev(5, 2), 0x502);
    }

    #[test]
    fn ensure_in_temp_dir() {
        // mknod needs CAP_MKNOD. Where the capability is missing the
        // nodes all report a permission error instead of crashing — the
        // caller logs and continues, and dracdev creates the nodes later.
        // (euid 0 alone does not imply the capability: this VM runs as
        // uid 0 in a container without CAP_MKNOD, so branch on the
        // outcome, not on the uid.)
        let dir = test_dir("ensure");
        let log = Logger::console_only(draclog::Level::Info);
        let stats = ensure_essential_nodes(&dir, &log);
        if stats.created == ESSENTIAL_NODES.len() {
            assert!(stats.errors.is_empty(), "{stats:?}");
            for (name, major, minor) in ESSENTIAL_NODES {
                let md = fs::symlink_metadata(dir.join(name)).unwrap();
                assert!(md.file_type().is_char_device(), "{name} is a char device");
                assert_eq!(md.rdev(), sys::makedev(*major, *minor), "{name} rdev");
                assert_eq!(md.mode() & 0o7777, ESSENTIAL_MODE, "{name} mode");
            }
            // Second run: everything already present, nothing recreated.
            let stats2 = ensure_essential_nodes(&dir, &log);
            assert_eq!(stats2.present, ESSENTIAL_NODES.len(), "{stats2:?}");
            assert_eq!(stats2.created, 0);
            assert!(stats2.errors.is_empty(), "{stats2:?}");
        } else {
            assert_eq!(stats.errors.len(), ESSENTIAL_NODES.len(), "{stats:?}");
            assert_eq!(stats.created, 0);
            for e in &stats.errors {
                assert!(
                    e.contains("Permission denied") || e.contains("Operation not permitted"),
                    "{e}"
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_replaces_stale_regular_file() {
        // The live image ships /dev/urandom as a 32-byte regular file —
        // the exact stale entry the guest boots with. Needs CAP_MKNOD;
        // skip where the capability is missing.
        let dir = test_dir("stale");
        fs::write(dir.join("urandom"), b"not a device node").unwrap();
        let log = Logger::console_only(draclog::Level::Info);
        let stats = ensure_essential_nodes(&dir, &log);
        if stats.created != ESSENTIAL_NODES.len() {
            assert_eq!(stats.errors.len(), ESSENTIAL_NODES.len(), "{stats:?}");
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        assert_eq!(stats.replaced, 1, "{stats:?}");
        let md = fs::symlink_metadata(dir.join("urandom")).unwrap();
        assert!(md.file_type().is_char_device());
        assert_eq!(md.rdev(), sys::makedev(1, 9));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_fixes_wrong_mode() {
        // A correct node with the wrong mode is re-chmodded, not remade.
        // Needs CAP_MKNOD; skip where the capability is missing.
        let dir = test_dir("mode");
        let log = Logger::console_only(draclog::Level::Info);
        let stats = ensure_essential_nodes(&dir, &log);
        if stats.created != ESSENTIAL_NODES.len() {
            assert_eq!(stats.errors.len(), ESSENTIAL_NODES.len(), "{stats:?}");
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        fs::set_permissions(dir.join("null"), fs::Permissions::from_mode(0o644)).unwrap();
        let stats2 = ensure_essential_nodes(&dir, &log);
        assert_eq!(stats2.mode_fixed, 1, "{stats2:?}");
        assert_eq!(stats2.present, ESSENTIAL_NODES.len() - 1);
        let md = fs::symlink_metadata(dir.join("null")).unwrap();
        assert_eq!(md.mode() & 0o7777, ESSENTIAL_MODE);
        let _ = fs::remove_dir_all(&dir);
    }
}
