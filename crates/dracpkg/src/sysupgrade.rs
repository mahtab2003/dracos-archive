//! Atomic system upgrade + rollback (Phase 6, M5).
//!
//! `dracpkg sysupgrade` upgrades every installed package that has a
//! newer version in the repo index, as **one transaction**:
//!
//! ```text
//!   1. plan (the M4 solver, roots `name (> installed)`)
//!   2. back up every file the plan will touch + the old DB records
//!      — durably: atomic writes + fsync (file and parent dir), so a
//!      power cut can never leave a torn backup behind the marker
//!      (M6 QEMU found the pre-fix bug: 0-byte `.newdb`/`.db` after
//!      a mid-apply cut, rollback refused "backup new-record is
//!      corrupt" and the system stuck half-upgraded)
//!   3. write the pending marker (`in-progress`) — a power cut from
//!      here on leaves a marker that says the upgrade never finished
//!   4. try a btrfs snapshot of the install root via `dracdisk`
//!      (best effort; the file-level backup below is the rollback
//!      path that always exists, the snapshot is the disaster net)
//!   5. apply the plan (M4 `apply_plan`, per-item backup+rollback)
//!   6. on failure: restore the file-level backup, drop the marker,
//!      report the failure — the system is back where it started
//!   7. on success: marker becomes `applied`, boots = 0
//! ```
//!
//! Boot-counted rollback (design doc decision, M5): the marker stays
//! until the boot is confirmed. `dracinit` runs
//! `dracpkg sysupgrade --boot-check` early in every boot and
//! `dracpkg sysupgrade --confirm-boot` once it reaches multi-user:
//!
//! * no marker — nothing to do;
//! * `in-progress` — the upgrade was cut off mid-apply: restore the
//!   backup in place, drop the marker, boot the old system;
//! * `applied` — this boot counts: `boots += 1`. Past
//!   [`MAX_UNCONFIRMED_BOOTS`] boots without a confirm, the backup
//!   is restored (the upgrade is presumed bad). A boot that reaches
//!   multi-user confirms, which deletes the marker and the backup.
//!
//! The confirm point is "init reached multi-user", not "a user
//! logged in" — a package that breaks getty/login but not service
//! startup would still confirm. That is a known v1 limitation,
//! recorded as debt for Phase 8 (login-success confirm).
//!
//! `--rollback` (operator-invoked) restores the file-level backup
//! in place — no reboot needed. The btrfs snapshot is NOT consumed
//! by `--rollback`: it stays as the boot-level safety net for a
//! system that cannot run dracpkg at all, restorable by the
//! operator (or rescue) with `dracdisk snapshot rollback` + reboot.
//! `--confirm-boot` deletes the snapshot best-effort via dracdisk.
//!
//! The ext4 image-slot path from the design doc is M5 stretch and
//! did NOT land: a slot switch needs bootloader integration (Phase
//! 9 installer / Phase 20). Recorded as debt, not silently dropped.
//!
//! Marker format (`<state>/sysupgrade.pending`, strict — unknown
//! keys, duplicate keys, bad versions or bad names are hard errors):
//!
//! ```text
//! status = "applied"
//! snapshot = "none" | "/var/lib/dracpkg/snapshots/sysupgrade-123"
//! boots = 0
//! started = 1793423456
//! package appfoo 1.0.0 2.0.0
//! package libfoo - 3.0.0        # "-" = newly installed (no old version)
//! ```
//!
//! Backup layout (`<state>/sysupgrade-backup/`):
//!
//! ```text
//! <name>.db          the old DB record (upgrades only)
//! <name>.newdb       the NEW version's DB record (upgrades and new
//!                    installs alike) — its per-file sha256 /
//!                    symlink targets prove which files the upgrade
//!                    actually placed, so the restore deletes only
//!                    those (see `restore_backup`)
//! files/<name>/<rel> copies of the old version's regular files
//! ```
//!
//! `newdb` is what makes a mid-apply power cut restorable: the
//! old DB record does not list files the new version added, so the
//! restore deletes the union of the current record's files and the
//! new version's file list before putting the old files back. A
//! new-version file is deleted only when the bytes on disk match
//! the new record (hash for files, target for symlinks): a file
//! the new package merely *claims* — because preflight refused
//! to place it over a file another package or the user owns —
//! must never be deleted by the rollback. Deleting it would
//! destroy data the upgrade never touched (found by the VPS
//! run of `sysupgrade_failed_new_dep_rolls_back`, 2026-11-26).

use crate::crypto::{sha256, to_hex};
use crate::install::{
    apply_plan, drop_installed, escape_field, installed_from_verified, list_installed,
    load_installed, parse_db, render_db, save_installed, solve, InstallRoot, InstalledPackage,
    OwnedFile, OwnedKind, PackageSource, Plan,
};
use crate::manifest::Arch;
use crate::version::{Constraint, Op, Version};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Boots an `applied` upgrade may survive unconfirmed before the
/// boot check rolls it back.
pub const MAX_UNCONFIRMED_BOOTS: u32 = 3;

/// Marker file name inside the state dir.
pub const MARKER_FILE: &str = "sysupgrade.pending";
/// Transaction backup dir name inside the state dir.
pub const BACKUP_DIR: &str = "sysupgrade-backup";
/// Btrfs snapshot dir name inside the state dir.
pub const SNAPSHOT_DIR: &str = "snapshots";

/// Btrfs filesystem magic (`linux/magic.h`), same value dracdisk
/// uses (Phase 4 M5).
const BTRFS_SUPER_MAGIC: i64 = 0x9123683E;

// ---------------------------------------------------------------------------
// Marker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerStatus {
    InProgress,
    Applied,
}

impl MarkerStatus {
    fn as_str(&self) -> &'static str {
        match self {
            MarkerStatus::InProgress => "in-progress",
            MarkerStatus::Applied => "applied",
        }
    }

    fn parse(s: &str) -> Result<MarkerStatus, String> {
        match s {
            "in-progress" => Ok(MarkerStatus::InProgress),
            "applied" => Ok(MarkerStatus::Applied),
            other => Err(format!("bad sysupgrade status {other:?}")),
        }
    }
}

/// One package in a sysupgrade transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerPackage {
    pub name: String,
    /// `None` when the package was newly installed by the upgrade.
    pub old: Option<Version>,
    pub new: Version,
}

/// The pending-sysupgrade marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub status: MarkerStatus,
    /// Absolute path of the pre-upgrade btrfs snapshot, or `None`.
    pub snapshot: Option<String>,
    /// Boots survived unconfirmed since the upgrade applied.
    pub boots: u32,
    /// Unix seconds when the upgrade started.
    pub started: u64,
    pub packages: Vec<MarkerPackage>,
}

pub fn marker_path(root: &InstallRoot) -> PathBuf {
    root.state_dir.join(MARKER_FILE)
}

pub fn backup_path(root: &InstallRoot) -> PathBuf {
    root.state_dir.join(BACKUP_DIR)
}

pub fn render_marker(m: &Marker) -> String {
    let mut out = String::new();
    out.push_str(&format!("status = \"{}\"\n", m.status.as_str()));
    out.push_str(&format!(
        "snapshot = \"{}\"\n",
        escape_field(m.snapshot.as_deref().unwrap_or("none"))
    ));
    out.push_str(&format!("boots = {}\n", m.boots));
    out.push_str(&format!("started = {}\n", m.started));
    for p in &m.packages {
        let old = p
            .old
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!("package {} {} {}\n", p.name, old, p.new));
    }
    out
}

/// Parse a marker. Strict: unknown keys, duplicate scalar keys,
/// bad values and bad package lines are all hard errors, and the
/// parser never panics on hostile input (fuzzed, see
/// `tests/fuzz_sysupgrade.rs`).
pub fn parse_marker(text: &str) -> Result<Marker, String> {
    let mut status: Option<MarkerStatus> = None;
    let mut snapshot: Option<Option<String>> = None;
    let mut boots: Option<u32> = None;
    let mut started: Option<u64> = None;
    let mut packages: Vec<MarkerPackage> = Vec::new();
    let mut seen_names: Vec<String> = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("package ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() != 3 {
                return Err(format!(
                    "sysupgrade marker line {}: package line must be `package <name> <old|-> <new>`",
                    lineno + 1
                ));
            }
            let name = parts[0];
            if !crate::manifest::valid_name(name) {
                return Err(format!(
                    "sysupgrade marker line {}: bad package name {name:?}",
                    lineno + 1
                ));
            }
            if seen_names.iter().any(|n| n == name) {
                return Err(format!(
                    "sysupgrade marker line {}: duplicate package {name:?}",
                    lineno + 1
                ));
            }
            seen_names.push(name.to_string());
            let old = if parts[1] == "-" {
                None
            } else {
                Some(
                    Version::parse(parts[1])
                        .map_err(|e| format!("sysupgrade marker line {}: {e}", lineno + 1))?,
                )
            };
            let new = Version::parse(parts[2])
                .map_err(|e| format!("sysupgrade marker line {}: {e}", lineno + 1))?;
            packages.push(MarkerPackage {
                name: name.to_string(),
                old,
                new,
            });
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            format!(
                "sysupgrade marker line {}: expected `key = value`",
                lineno + 1
            )
        })?;
        let key = key.trim();
        let value = value.trim();
        let unquoted = |v: &str| -> Result<String, String> {
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .ok_or_else(|| {
                    format!(
                        "sysupgrade marker line {}: string value must be quoted",
                        lineno + 1
                    )
                })?;
            // Values are written with `escape_field`; unescape the
            // same sequences it can produce (space, backslash,
            // newline, carriage return, tab — the `split_escaped`
            // set), so render/parse round-trips.
            let mut out = String::new();
            let mut chars = v.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some(' ') => out.push(' '),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some(other) => {
                            return Err(format!(
                                "sysupgrade marker line {}: bad escape `\\{other}`",
                                lineno + 1
                            ))
                        }
                        None => {
                            return Err(format!(
                                "sysupgrade marker line {}: trailing backslash",
                                lineno + 1
                            ))
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            Ok(out)
        };
        match key {
            "status" => {
                if status.is_some() {
                    return Err(format!(
                        "sysupgrade marker line {}: duplicate key `status`",
                        lineno + 1
                    ));
                }
                status = Some(
                    MarkerStatus::parse(&unquoted(value)?)
                        .map_err(|e| format!("sysupgrade marker line {}: {e}", lineno + 1))?,
                );
            }
            "snapshot" => {
                if snapshot.is_some() {
                    return Err(format!(
                        "sysupgrade marker line {}: duplicate key `snapshot`",
                        lineno + 1
                    ));
                }
                let v = unquoted(value)?;
                if v == "none" {
                    snapshot = Some(None);
                } else {
                    // An absolute path under the install root, no
                    // `..` — a crafted marker must not point the
                    // snapshot delete at an arbitrary path.
                    if !v.starts_with('/') || v.split('/').any(|c| c == "..") {
                        return Err(format!(
                            "sysupgrade marker line {}: bad snapshot path {v:?}",
                            lineno + 1
                        ));
                    }
                    snapshot = Some(Some(v));
                }
            }
            "boots" => {
                if boots.is_some() {
                    return Err(format!(
                        "sysupgrade marker line {}: duplicate key `boots`",
                        lineno + 1
                    ));
                }
                boots = Some(value.parse::<u32>().map_err(|_| {
                    format!(
                        "sysupgrade marker line {}: boots must be a non-negative integer",
                        lineno + 1
                    )
                })?);
            }
            "started" => {
                if started.is_some() {
                    return Err(format!(
                        "sysupgrade marker line {}: duplicate key `started`",
                        lineno + 1
                    ));
                }
                started = Some(value.parse::<u64>().map_err(|_| {
                    format!(
                        "sysupgrade marker line {}: started must be a non-negative integer",
                        lineno + 1
                    )
                })?);
            }
            other => {
                return Err(format!(
                    "sysupgrade marker line {}: unknown key {other:?}",
                    lineno + 1
                ))
            }
        }
    }
    let Some(status) = status else {
        return Err("sysupgrade marker: missing `status`".to_string());
    };
    let Some(snapshot) = snapshot else {
        return Err("sysupgrade marker: missing `snapshot`".to_string());
    };
    let Some(boots) = boots else {
        return Err("sysupgrade marker: missing `boots`".to_string());
    };
    let Some(started) = started else {
        return Err("sysupgrade marker: missing `started`".to_string());
    };
    if packages.is_empty() {
        return Err("sysupgrade marker: no packages listed".to_string());
    }
    Ok(Marker {
        status,
        snapshot,
        boots,
        started,
        packages,
    })
}

/// Read the pending marker, if one exists. A corrupt marker is a
/// hard error — never silently treated as "no upgrade pending".
/// The recorded snapshot path is also validated here: it must be a
/// direct child of `<state>/snapshots/` — a crafted marker must
/// not point `confirm-boot`'s snapshot delete at an arbitrary
/// subvolume.
pub fn load_marker(root: &InstallRoot) -> Result<Option<Marker>, String> {
    let path = marker_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read sysupgrade marker {path:?}: {e}")),
    };
    let marker = parse_marker(&text)?;
    if let Some(snap) = &marker.snapshot {
        let allowed = root.state_dir.join(SNAPSHOT_DIR);
        let snap_path = Path::new(snap);
        let under = snap_path.parent() == Some(allowed.as_path())
            && snap_path
                .file_name()
                .is_some_and(|n| !n.is_empty() && n != ".." && n != ".");
        if !under {
            return Err(format!(
                "sysupgrade marker: snapshot path {snap:?} is outside {:?}",
                allowed
            ));
        }
    }
    Ok(Some(marker))
}

fn write_marker(root: &InstallRoot, m: &Marker) -> Result<(), String> {
    write_atomic(&marker_path(root), render_marker(m).as_bytes())
}

/// Atomic file write: temp file in the same dir + rename, fsync
/// the file first and the parent dir after (same pattern as
/// `install::write_atomic` + `install::write_db`'s dir fsync). The
/// rename alone is not durable: without the dir fsync a power cut
/// can lose the rename, and without the file fsync it can leave a
/// 0-byte file behind — both fatal for the transaction backup and
/// the marker, which are the only record of an interrupted upgrade.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("cannot write {path:?}: no parent directory"))?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot create dir {parent:?}: {e}"))?;
    let tmp = parent.join(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("cannot write {tmp:?}: {e}"))?;
    sync_file(&tmp)?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot rename {tmp:?} to {path:?}: {e}"))?;
    fsync_dir(parent);
    Ok(())
}

/// fsync one file's contents to stable storage.
fn sync_file(path: &Path) -> Result<(), String> {
    let f = fs::File::open(path).map_err(|e| format!("cannot re-open {path:?} for fsync: {e}"))?;
    f.sync_all()
        .map_err(|e| format!("cannot fsync {path:?}: {e}"))?;
    Ok(())
}

#[cfg(unix)]
fn fsync_dir(path: &Path) {
    if let Ok(f) = fs::File::open(path) {
        let _ = f.sync_all();
    }
}

#[cfg(not(unix))]
fn fsync_dir(_path: &Path) {}

/// fsync a directory tree (the dir itself, then every subdir): a
/// copied file is durable only once the directory entries naming
/// it are durable too.
fn fsync_tree(dir: &Path) {
    fsync_dir(dir);
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                fsync_tree(&p);
            }
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

/// Plan a sysupgrade: one root constraint per installed package
/// that has a newer version in the index (`name (> installed)`),
/// solved by the M4 solver. Packages absent from the index, and
/// packages already at the newest indexed version, are untouched.
/// An empty plan means the system is up to date.
pub fn plan_sysupgrade(
    source: &dyn PackageSource,
    arch: Arch,
    installed: Vec<InstalledPackage>,
    allow_downgrade: bool,
) -> Result<Plan, String> {
    let mut roots: Vec<Constraint> = Vec::new();
    for pkg in &installed {
        let newer = source
            .candidates(&pkg.name, arch)
            .into_iter()
            .any(|c| c.version > pkg.version);
        if newer {
            roots.push(Constraint {
                name: pkg.name.clone(),
                op: Some((Op::Gt, pkg.version)),
            });
        }
    }
    if roots.is_empty() {
        return Ok(Plan::default());
    }
    let plan = solve(source, arch, installed.clone(), &roots, allow_downgrade)?;
    verify_post_upgrade(&installed, &plan)?;
    Ok(plan)
}

/// Check the solved plan against every installed package's
/// dependency constraints — including packages the plan does NOT
/// touch. The solver only accumulates constraints for packages it
/// resolves, so without this an upgrade could break an installed
/// dependent (e.g. `appfoo` needs `libfoo (< 3.0.0)` while the
/// upgrade picks `libfoo 3.0.0`). Fails closed, naming the
/// conflict.
fn verify_post_upgrade(installed: &[InstalledPackage], plan: &Plan) -> Result<(), String> {
    use std::collections::HashMap;
    // Post-upgrade version + provides map (real name and virtual
    // names -> owning package + version).
    let mut versions: HashMap<String, Version> = HashMap::new();
    let mut providers: HashMap<String, String> = HashMap::new();
    for pkg in installed {
        versions.insert(pkg.name.clone(), pkg.version);
        for p in &pkg.provides {
            providers
                .entry(p.clone())
                .or_insert_with(|| pkg.name.clone());
        }
    }
    // The plan's manifests (new versions, new provides, new deps).
    let mut new_depends: HashMap<String, Vec<Constraint>> = HashMap::new();
    for item in &plan.items {
        let m = &item.package.manifest;
        versions.insert(m.name.clone(), m.version);
        for p in &m.provides {
            providers.insert(p.clone(), m.name.clone());
        }
        new_depends.insert(m.name.clone(), m.depends.clone());
    }
    let depends_of = |name: &str| -> Vec<Constraint> {
        if let Some(d) = new_depends.get(name) {
            return d.clone();
        }
        installed
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.depends.clone())
            .unwrap_or_default()
    };
    for pkg in installed {
        for dep in depends_of(&pkg.name) {
            let owner = versions
                .get(&dep.name)
                .map(|v| (dep.name.clone(), *v))
                .or_else(|| {
                    providers
                        .get(&dep.name)
                        .and_then(|o| versions.get(o).map(|v| (o.clone(), *v)))
                });
            let Some((owner, version)) = owner else {
                return Err(format!(
                    "sysupgrade would break {}: {:?} would no longer be provided",
                    pkg.name, dep.name
                ));
            };
            if !dep.satisfied_by(version) {
                return Err(format!(
                    "sysupgrade would break {}: it needs {} but {} would be {}",
                    pkg.name, dep, owner, version
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Btrfs snapshot (best effort)
// ---------------------------------------------------------------------------

mod statfs_ffi {
    use std::os::raw::{c_char, c_int};
    extern "C" {
        pub fn statfs(path: *const c_char, buf: *mut super::StatFs) -> c_int;
    }
}

/// `struct statfs` (120 bytes on x86_64); only `f_type` is read.
#[repr(C)]
struct StatFs {
    f_type: i64,
    _rest: [u8; 112],
}

fn is_btrfs(path: &Path) -> bool {
    let cstr = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut buf = StatFs {
        f_type: 0,
        _rest: [0; 112],
    };
    let rc = unsafe { statfs_ffi::statfs(cstr.as_ptr(), &mut buf as *mut StatFs) };
    rc == 0 && buf.f_type == BTRFS_SUPER_MAGIC
}

/// Locate the `dracdisk` binary that can snapshot the install
/// root: under the root first, then PATH — but PATH only when the
/// root is `/`, so a fake test root never picks up a host binary.
fn find_dracdisk(root: &InstallRoot) -> Option<PathBuf> {
    for cand in ["usr/sbin/dracdisk", "usr/bin/dracdisk", "sbin/dracdisk"] {
        let p = root.root.join(cand);
        if p.is_file() {
            return Some(p);
        }
    }
    if root.root != Path::new("/") {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let p = dir.join("dracdisk");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Try to snapshot the install root (read-only) before the upgrade.
/// Returns the snapshot path on success, `None` when the root is
/// not btrfs, `dracdisk` is unavailable, or the create fails — the
/// file-level backup is the rollback path that always exists, so a
/// missing snapshot never blocks the upgrade.
pub fn try_snapshot(root: &InstallRoot, started: u64) -> Option<String> {
    if !is_btrfs(&root.root) {
        return None;
    }
    let dracdisk = find_dracdisk(root)?;
    let snap_dir = root.state_dir.join(SNAPSHOT_DIR);
    if fs::create_dir_all(&snap_dir).is_err() {
        return None;
    }
    let name = format!("sysupgrade-{started}");
    let dest = snap_dir.join(&name);
    let out = Command::new(&dracdisk)
        .args([
            "snapshot",
            "create",
            &root.root.to_string_lossy(),
            &dest.to_string_lossy(),
            "--readonly",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(dest.to_string_lossy().into_owned())
}

/// Best-effort snapshot delete (confirm-boot cleanup): never an
/// error — a leftover snapshot is harmless and the operator can
/// remove it with `dracdisk snapshot delete`.
fn delete_snapshot_best_effort(root: &InstallRoot, snapshot: &str) {
    let Some(dracdisk) = find_dracdisk(root) else {
        return;
    };
    let _ = Command::new(&dracdisk)
        .args(["snapshot", "delete", snapshot, "--force"])
        .output();
}

// ---------------------------------------------------------------------------
// Transaction backup + restore
// ---------------------------------------------------------------------------

/// Copy every owned regular file of every upgraded package, and
/// record each plan item's new file list, before any file is
/// placed. A missing or unreadable owned file fails the upgrade
/// before anything changes (fail closed).
fn create_backup(
    root: &InstallRoot,
    plan: &Plan,
    installed_before: &[InstalledPackage],
) -> Result<(), String> {
    let backup = backup_path(root);
    let _ = fs::remove_dir_all(&backup);
    let files_dir = backup.join("files");
    fs::create_dir_all(&files_dir)
        .map_err(|e| format!("cannot create backup dir {backup:?}: {e}"))?;
    for item in &plan.items {
        let name = &item.package.manifest.name;
        let new_record = installed_from_verified(&item.package);
        // The new version's record (for the restore's delete set —
        // the old record cannot list files the new version added,
        // and a power cut mid-apply can leave them placed with the
        // old DB still in place). The record carries the per-file
        // sha256 / symlink targets, which is how the restore
        // proves a file was placed by this upgrade before deleting
        // it. Written durably (atomic + fsync): the marker written
        // after this backup is the only record of an interrupted
        // upgrade, and a torn .newdb makes the rollback refuse with
        // "backup new-record is corrupt" (M6 QEMU, pre-fix).
        write_atomic(
            &backup.join(format!("{name}.newdb")),
            render_db(&new_record).as_bytes(),
        )
        .map_err(|e| format!("cannot write backup new-record for {name}: {e}"))?;
        if let Some(old) = installed_before.iter().find(|p| &p.name == name) {
            write_atomic(
                &backup.join(format!("{name}.db")),
                render_db(old).as_bytes(),
            )
            .map_err(|e| format!("cannot write backup DB record for {name}: {e}"))?;
            for f in &old.files {
                if f.kind != OwnedKind::File {
                    continue;
                }
                let src = root.dest(&f.path);
                let dst = files_dir.join(name).join(&f.path);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create backup dir {parent:?}: {e}"))?;
                }
                fs::copy(&src, &dst)
                    .map_err(|e| format!("cannot back up {src:?} (owned by {name}): {e}"))?;
                // A copied-but-unflushed file is a 0-byte file after
                // a power cut — the restore would put back an empty
                // file. fsync each copy.
                sync_file(&dst).map_err(|e| format!("cannot fsync backup copy {dst:?}: {e}"))?;
            }
        }
    }
    // The copies are durable only once every directory entry naming
    // them is durable too.
    fsync_tree(&backup);
    Ok(())
}

/// Delete every path a DB record owns, then prune parent dirs
/// that became empty (stopping at the install root).
fn delete_owned(root: &InstallRoot, pkg: &InstalledPackage) -> Result<(), String> {
    for f in &pkg.files {
        let dest = root.dest(&f.path);
        match fs::symlink_metadata(&dest) {
            Ok(_) => {
                fs::remove_file(&dest).map_err(|e| format!("cannot remove {dest:?}: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot stat {dest:?}: {e}")),
        }
    }
    prune_empty_parents(root, pkg);
    Ok(())
}

fn prune_empty_parents(root: &InstallRoot, pkg: &InstalledPackage) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for f in &pkg.files {
        let dest = root.dest(&f.path);
        if let Some(parent) = dest.parent() {
            if !dirs.iter().any(|d| d == parent) {
                dirs.push(parent.to_path_buf());
            }
        }
    }
    // Deepest first so a parent is pruned only after its children.
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        let mut cur = dir.clone();
        while cur != root.root && cur.starts_with(&root.root) {
            match fs::remove_dir(&cur) {
                Ok(()) => {}
                Err(_) => break, // non-empty or gone: stop climbing.
            }
            match cur.parent() {
                Some(p) => cur = p.to_path_buf(),
                None => break,
            }
        }
    }
}

/// Did this upgrade place the file on disk? A new-version file
/// is deleted on rollback only when the bytes on disk match the
/// new record — the file's sha256, or the symlink's target. A
/// file the new package merely claims (preflight refused to place
/// it over a file another package or the user owns, or it was
/// never reached before a power cut) has different bytes, or is
/// missing, and is left alone. Fail safe: when in doubt, keep the
/// file — the old version's restore overwrites its own paths
/// anyway, and `verify-installed` flags anything left over.
fn placed_by_upgrade(root: &InstallRoot, f: &OwnedFile) -> bool {
    let dest = root.dest(&f.path);
    match f.kind {
        OwnedKind::File => match fs::read(&dest) {
            Ok(bytes) => to_hex(&sha256(&bytes)) == f.sha256,
            Err(_) => false,
        },
        OwnedKind::Symlink => match fs::read_link(&dest) {
            Ok(target) => target == Path::new(&f.target),
            Err(_) => false,
        },
    }
}

/// Restore the pre-upgrade state from the transaction backup.
/// Deletes the union of the current record's files and the new
/// version's files *that the upgrade provably placed* (see
/// `placed_by_upgrade`), then puts the old files back and rewrites
/// the old DB records. The marker and backup are left in place on
/// failure so the operator can retry.
fn restore_backup(root: &InstallRoot, marker: &Marker) -> Result<RestoreReport, String> {
    let backup = backup_path(root);
    if !backup.is_dir() {
        return Err(format!(
            "cannot roll back: transaction backup {backup:?} is missing (snapshot {:?} remains for manual recovery with `dracdisk snapshot rollback`)",
            marker.snapshot.as_deref().unwrap_or("none")
        ));
    }
    // Paths owned by packages OUTSIDE this transaction: the
    // restore must never delete those, even if the new version's
    // record claims the same path (a failed preflight leaves the
    // other package's file in place).
    let in_transaction: std::collections::HashSet<&str> =
        marker.packages.iter().map(|p| p.name.as_str()).collect();
    let mut outsider_owned: std::collections::HashSet<String> = std::collections::HashSet::new();
    for other in list_installed(root)? {
        if in_transaction.contains(other.name.as_str()) {
            continue;
        }
        for f in &other.files {
            outsider_owned.insert(f.path.clone());
        }
    }
    let mut report = RestoreReport::default();
    let mut failures: Vec<String> = Vec::new();
    for pkg in marker.packages.iter().rev() {
        let name = &pkg.name;
        // 1. Delete what the new version owns now: the current DB
        //    record plus the new version's file list (covers the
        //    power-cut case where the DB still describes the old
        //    version but new files are already placed).
        let mut to_delete: Vec<String> = Vec::new();
        // The record currently on disk (if any): a power cut
        // between placement and the DB write leaves the old record
        // in place, so this may be the OLD version — the newdb
        // check below covers what the new version added.
        let current = load_installed(root, name)?;
        if let Some(current) = &current {
            for f in &current.files {
                if !to_delete.contains(&f.path) {
                    to_delete.push(f.path.clone());
                }
            }
        }
        let newdb_text = match fs::read_to_string(backup.join(format!("{name}.newdb"))) {
            Ok(t) => t,
            Err(e) => {
                failures.push(format!("{name}: cannot read backup new-record: {e}"));
                continue;
            }
        };
        let new_record = match parse_db(&newdb_text) {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("{name}: backup new-record is corrupt: {e}"));
                continue;
            }
        };
        for f in &new_record.files {
            if to_delete.contains(&f.path) || outsider_owned.contains(&f.path) {
                continue;
            }
            if placed_by_upgrade(root, f) {
                to_delete.push(f.path.clone());
            }
        }
        let phantom = InstalledPackage {
            name: name.clone(),
            version: pkg.new,
            arch: Arch::X86_64,
            group: None,
            depends: vec![],
            provides: vec![],
            files: to_delete
                .iter()
                .map(|p| OwnedFile {
                    path: p.clone(),
                    kind: OwnedKind::File,
                    mode: 0,
                    sha256: String::new(),
                    target: String::new(),
                })
                .collect(),
        };
        // Symlink entries in the new list are files on disk too;
        // `delete_owned` removes by path regardless of kind.
        if let Err(e) = delete_owned(root, &phantom) {
            failures.push(format!("{name}: {e}"));
            continue;
        }
        match &pkg.old {
            Some(old_version) => {
                // 2. Put the old files back.
                let record_text = match fs::read_to_string(backup.join(format!("{name}.db"))) {
                    Ok(t) => t,
                    Err(e) => {
                        failures.push(format!("{name}: cannot read backup DB record: {e}"));
                        continue;
                    }
                };
                let old_record = match parse_db(&record_text) {
                    Ok(r) => r,
                    Err(e) => {
                        failures.push(format!("{name}: backup DB record is corrupt: {e}"));
                        continue;
                    }
                };
                let mut bad = false;
                for f in &old_record.files {
                    let dest = root.dest(&f.path);
                    match f.kind {
                        OwnedKind::File => {
                            let src = backup.join("files").join(name).join(&f.path);
                            if let Some(parent) = dest.parent() {
                                if let Err(e) = fs::create_dir_all(parent) {
                                    failures.push(format!(
                                        "{name}: cannot recreate dir {parent:?}: {e}"
                                    ));
                                    bad = true;
                                    break;
                                }
                            }
                            if let Err(e) = fs::copy(&src, &dest) {
                                failures.push(format!("{name}: cannot restore {dest:?}: {e}"));
                                bad = true;
                                break;
                            }
                            if let Err(e) =
                                fs::set_permissions(&dest, fs::Permissions::from_mode(f.mode))
                            {
                                failures
                                    .push(format!("{name}: cannot restore mode on {dest:?}: {e}"));
                                bad = true;
                                break;
                            }
                        }
                        OwnedKind::Symlink => {
                            if let Some(parent) = dest.parent() {
                                if let Err(e) = fs::create_dir_all(parent) {
                                    failures.push(format!(
                                        "{name}: cannot recreate dir {parent:?}: {e}"
                                    ));
                                    bad = true;
                                    break;
                                }
                            }
                            let _ = fs::remove_file(&dest);
                            if let Err(e) = std::os::unix::fs::symlink(&f.target, &dest) {
                                failures
                                    .push(format!("{name}: cannot restore symlink {dest:?}: {e}"));
                                bad = true;
                                break;
                            }
                        }
                    }
                }
                if bad {
                    continue;
                }
                if let Err(e) = save_installed(root, &old_record) {
                    failures.push(format!("{name}: cannot restore DB record: {e}"));
                    continue;
                }
                report.restored.push((name.clone(), *old_version));
            }
            None => {
                // Newly installed by the upgrade: files are gone,
                // drop the DB record — but only if one was ever
                // written. A new install that failed before its DB
                // write has no record, and that is not a rollback
                // failure.
                if current.is_some() {
                    if let Err(e) = drop_installed(root, name) {
                        failures.push(format!("{name}: cannot drop DB record: {e}"));
                        continue;
                    }
                }
                report.removed.push(name.clone());
            }
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "rollback incomplete (marker and backup kept for retry): {}",
            failures.join("; ")
        ));
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// The operations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct SysupgradeReport {
    pub installed: Vec<(String, Version)>,
    pub upgraded: Vec<(String, Version, Version)>,
    pub files_placed: usize,
    /// Hooks that failed (the package is still installed).
    pub hook_failures: Vec<String>,
    /// Pre-upgrade btrfs snapshot path, when one was taken.
    pub snapshot: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RestoreReport {
    /// (name, restored old version).
    pub restored: Vec<(String, Version)>,
    /// Packages newly installed by the upgrade, now removed.
    pub removed: Vec<String>,
}

/// Run a sysupgrade transaction: back up, mark `in-progress`,
/// snapshot (best effort), apply, mark `applied`. On any apply
/// failure the backup is restored and the marker dropped, so the
/// system is back where it started. Refuses to run while another
/// sysupgrade is pending.
pub fn apply_sysupgrade(root: &InstallRoot, plan: &Plan) -> Result<SysupgradeReport, String> {
    if load_marker(root)?.is_some() {
        return Err(
            "a sysupgrade is already pending — resolve it first (`dracpkg sysupgrade --rollback` or `--confirm-boot`)"
                .to_string(),
        );
    }
    let mut report = SysupgradeReport::default();
    if plan.is_empty() {
        return Ok(report);
    }
    let installed_before = list_installed(root)?;
    let started = unix_now();
    let mut marker = Marker {
        status: MarkerStatus::InProgress,
        snapshot: None,
        boots: 0,
        started,
        packages: plan
            .items
            .iter()
            .map(|item| MarkerPackage {
                name: item.package.manifest.name.clone(),
                old: installed_before
                    .iter()
                    .find(|p| p.name == item.package.manifest.name)
                    .map(|p| p.version),
                new: item.package.manifest.version,
            })
            .collect(),
    };
    // Back up before anything changes; a failure here aborts with
    // no files touched.
    if let Err(e) = create_backup(root, plan, &installed_before) {
        let _ = fs::remove_dir_all(backup_path(root));
        return Err(e);
    }
    write_marker(root, &marker)?;
    marker.snapshot = try_snapshot(root, started);
    if marker.snapshot.is_some() {
        write_marker(root, &marker)?;
    }
    match apply_plan(root, plan) {
        Ok(rep) => {
            report.installed = rep.installed;
            report.upgraded = rep.upgraded;
            report.files_placed = rep.files_placed;
            report.hook_failures = rep.hook_failures;
            report.snapshot = marker.snapshot.clone();
            marker.status = MarkerStatus::Applied;
            marker.boots = 0;
            write_marker(root, &marker)?;
            Ok(report)
        }
        Err(e) => {
            match restore_backup(root, &marker) {
                Ok(_) => {
                    let _ = fs::remove_file(marker_path(root));
                    let _ = fs::remove_dir_all(backup_path(root));
                    Err(format!("sysupgrade failed: {e} (rolled back to pre-upgrade state)"))
                }
                Err(re) => Err(format!(
                    "sysupgrade failed: {e}; ROLLBACK FAILED: {re} — marker and backup kept, inspect before retrying"
                )),
            }
        }
    }
}

/// Operator rollback of a pending sysupgrade: restore the
/// file-level backup in place, drop the marker and the backup.
/// The btrfs snapshot (if any) is left in place as the boot-level
/// safety net.
pub fn rollback(root: &InstallRoot) -> Result<RestoreReport, String> {
    let marker = load_marker(root)?.ok_or_else(|| "no sysupgrade pending".to_string())?;
    let report = restore_backup(root, &marker)?;
    let _ = fs::remove_file(marker_path(root));
    let _ = fs::remove_dir_all(backup_path(root));
    Ok(report)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootCheck {
    NothingPending,
    /// An `applied` upgrade survived another unconfirmed boot.
    Pending {
        boots: u32,
    },
    /// An upgrade cut off mid-apply was rolled back.
    RolledBackIncomplete {
        restored: Vec<String>,
    },
    /// An upgrade that never confirmed was rolled back.
    RolledBackUnconfirmed {
        restored: Vec<String>,
    },
}

/// The dracinit boot check (Phase 6 M5): an interrupted upgrade is
/// rolled back in place; an applied upgrade counts this boot, and
/// is rolled back past [`MAX_UNCONFIRMED_BOOTS`] unconfirmed boots.
pub fn boot_check(root: &InstallRoot) -> Result<BootCheck, String> {
    let Some(mut marker) = load_marker(root)? else {
        return Ok(BootCheck::NothingPending);
    };
    match marker.status {
        MarkerStatus::InProgress => {
            let report = restore_backup(root, &marker)?;
            let _ = fs::remove_file(marker_path(root));
            let _ = fs::remove_dir_all(backup_path(root));
            Ok(BootCheck::RolledBackIncomplete {
                restored: report
                    .restored
                    .iter()
                    .map(|(n, _)| n.clone())
                    .chain(report.removed.iter().cloned())
                    .collect(),
            })
        }
        MarkerStatus::Applied => {
            marker.boots += 1;
            if marker.boots > MAX_UNCONFIRMED_BOOTS {
                let report = restore_backup(root, &marker)?;
                let _ = fs::remove_file(marker_path(root));
                let _ = fs::remove_dir_all(backup_path(root));
                Ok(BootCheck::RolledBackUnconfirmed {
                    restored: report
                        .restored
                        .iter()
                        .map(|(n, _)| n.clone())
                        .chain(report.removed.iter().cloned())
                        .collect(),
                })
            } else {
                write_marker(root, &marker)?;
                Ok(BootCheck::Pending {
                    boots: marker.boots,
                })
            }
        }
    }
}

/// Mark a pending sysupgrade's boot good: deletes the marker, the
/// transaction backup, and (best effort) the snapshot. Returns
/// `false` when nothing was pending. Refuses an `in-progress`
/// marker — an upgrade that never finished is `boot-check`'s job,
/// not a good boot.
pub fn confirm_boot(root: &InstallRoot) -> Result<bool, String> {
    let Some(marker) = load_marker(root)? else {
        return Ok(false);
    };
    if marker.status == MarkerStatus::InProgress {
        return Err(
            "sysupgrade did not complete (marker is in-progress) — run `dracpkg sysupgrade --boot-check` or `--rollback` first"
                .to_string(),
        );
    }
    if let Some(snap) = &marker.snapshot {
        delete_snapshot_best_effort(root, snap);
    }
    let _ = fs::remove_file(marker_path(root));
    let _ = fs::remove_dir_all(backup_path(root));
    Ok(true)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519;
    use crate::install::{verify_installed, Action, PlanItem};
    use crate::package::{BuildInput, VerifiedPackage};
    use std::collections::HashMap;

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    fn zstd_present() -> bool {
        Command::new("zstd").arg("--version").output().is_ok()
    }

    fn pubkey() -> [u8; 32] {
        ed25519::public_key(&test_seed())
    }

    fn sample_marker() -> Marker {
        Marker {
            status: MarkerStatus::Applied,
            snapshot: Some("/var/lib/dracpkg/snapshots/sysupgrade-123".to_string()),
            boots: 2,
            started: 1793423456,
            packages: vec![
                MarkerPackage {
                    name: "appfoo".to_string(),
                    old: Some(Version::parse("1.0.0").unwrap()),
                    new: Version::parse("2.0.0").unwrap(),
                },
                MarkerPackage {
                    name: "newdep".to_string(),
                    old: None,
                    new: Version::parse("0.5.0").unwrap(),
                },
            ],
        }
    }

    #[test]
    fn marker_roundtrip() {
        let m = sample_marker();
        let text = render_marker(&m);
        let back = parse_marker(&text).unwrap();
        assert_eq!(back, m);
        // The "-" old version survives.
        assert!(text.contains("package newdep - 0.5.0"));
        // No-snapshot renders as "none".
        let mut none = m.clone();
        none.snapshot = None;
        let back = parse_marker(&render_marker(&none)).unwrap();
        assert_eq!(back.snapshot, None);
        assert!(render_marker(&none).contains("snapshot = \"none\""));
    }

    #[test]
    fn marker_rejections() {
        let good = render_marker(&sample_marker());
        // Unknown key.
        assert!(parse_marker(&good.replace("boots =", "bootz =")).is_err());
        // Duplicate scalar key.
        assert!(parse_marker(&format!("{good}boots = 1\n")).is_err());
        // Bad status.
        assert!(parse_marker(&good.replace("applied", "done")).is_err());
        // Snapshot path traversal / relative path.
        assert!(parse_marker(&good.replace(
            "/var/lib/dracpkg/snapshots/sysupgrade-123",
            "/var/lib/../etc/x"
        ))
        .is_err());
        assert!(parse_marker(&good.replace(
            "/var/lib/dracpkg/snapshots/sysupgrade-123",
            "snapshots/sysupgrade-123"
        ))
        .is_err());
        // Duplicate package.
        assert!(parse_marker(&format!("{good}package appfoo 1.0.0 2.0.0\n")).is_err());
        // Bad package line shape / version.
        assert!(parse_marker(&format!("{good}package appfoo 1.0\n")).is_err());
        assert!(parse_marker(&format!("{good}package appfoo 1.0.0\n")).is_err());
        assert!(parse_marker(&format!("{good}package Bad_Name 1.0.0 2.0.0\n")).is_err());
        // Missing required key / no packages / garbage.
        assert!(parse_marker(&good.replace("started = 1793423456\n", "")).is_err());
        assert!(parse_marker(
            "status = \"applied\"\nsnapshot = \"none\"\nboots = 0\nstarted = 1\n"
        )
        .is_err());
        assert!(parse_marker("garbage\n").is_err());
        assert!(parse_marker("").is_err());
        // Unquoted value / trailing backslash.
        assert!(parse_marker(&good.replace("\"applied\"", "applied")).is_err());
        assert!(parse_marker(&good.replace("sysupgrade-123", "sysupgrade-12\\")).is_err());
    }

    // -- Fake source (manifest-only packages, for plan tests) ---------------

    fn fake_pkg(name: &str, version: &str, depends: &[&str], provides: &[&str]) -> VerifiedPackage {
        let mut text = format!(
            "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
        );
        if !depends.is_empty() {
            let items: Vec<String> = depends.iter().map(|d| format!("\"{d}\"")).collect();
            text.push_str(&format!("depends = [{}]\n", items.join(", ")));
        }
        if !provides.is_empty() {
            let items: Vec<String> = provides.iter().map(|p| format!("\"{p}\"")).collect();
            text.push_str(&format!("provides = [{}]\n", items.join(", ")));
        }
        text.push_str(&format!(
            "payload_sha256 = \"{}\"\npayload_size = 0\n",
            "0".repeat(64)
        ));
        let manifest = crate::manifest::parse_manifest(&text, None).unwrap();
        VerifiedPackage {
            manifest,
            entries: vec![],
            framing: crate::package::Framing::Zstd,
            manifest_bytes: vec![],
            signature: [0u8; 64],
        }
    }

    struct MemSource {
        pkgs: HashMap<String, Vec<VerifiedPackage>>,
    }

    impl MemSource {
        fn new(list: Vec<VerifiedPackage>) -> MemSource {
            let mut pkgs: HashMap<String, Vec<VerifiedPackage>> = HashMap::new();
            for p in list {
                pkgs.entry(p.manifest.name.clone()).or_default().push(p);
            }
            MemSource { pkgs }
        }
    }

    impl PackageSource for MemSource {
        fn candidates(&self, name: &str, arch: Arch) -> Vec<crate::repo::IndexPackage> {
            let mut out: Vec<crate::repo::IndexPackage> = self
                .pkgs
                .get(name)
                .map(|v| {
                    v.iter()
                        .filter(|p| p.manifest.arch.matches(arch))
                        .map(|p| crate::repo::IndexPackage {
                            name: p.manifest.name.clone(),
                            version: p.manifest.version,
                            arch: p.manifest.arch,
                            file: format!(
                                "pool/{}_{}_{}.drac",
                                p.manifest.name,
                                p.manifest.version,
                                p.manifest.arch.as_str()
                            ),
                            sha256: "0".repeat(64),
                            size: 0,
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.sort_by(|a, b| b.version.cmp(&a.version));
            out
        }

        fn fetch(&self, name: &str, version: Version) -> Result<VerifiedPackage, String> {
            self.pkgs
                .get(name)
                .and_then(|v| v.iter().find(|p| p.manifest.version == version).cloned())
                .ok_or_else(|| format!("no fixture package {name} {version}"))
        }
    }

    fn installed_fixture(
        name: &str,
        version: &str,
        depends: &[&str],
        provides: &[&str],
    ) -> InstalledPackage {
        InstalledPackage {
            name: name.to_string(),
            version: Version::parse(version).unwrap(),
            arch: Arch::X86_64,
            group: None,
            depends: depends
                .iter()
                .map(|d| Constraint::parse(d).unwrap())
                .collect(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            files: vec![],
        }
    }

    #[test]
    fn plan_picks_newer_only() {
        let source = MemSource::new(vec![
            fake_pkg("libfoo", "2.0.0", &[], &[]),
            fake_pkg("libfoo", "3.0.0", &[], &[]),
            fake_pkg("appfoo", "1.0.0", &["libfoo (>= 1.0.0)"], &[]),
        ]);
        let installed = vec![
            installed_fixture("libfoo", "2.0.0", &[], &[]),
            installed_fixture("appfoo", "1.0.0", &["libfoo (>= 1.0.0)"], &[]),
        ];
        let plan = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].package.manifest.name, "libfoo");
        assert_eq!(plan.items[0].package.manifest.version.to_string(), "3.0.0");
        assert_eq!(plan.items[0].action, Action::Upgrade);
    }

    #[test]
    fn plan_empty_when_current() {
        let source = MemSource::new(vec![fake_pkg("libfoo", "2.0.0", &[], &[])]);
        let installed = vec![installed_fixture("libfoo", "2.0.0", &[], &[])];
        let plan = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap();
        assert!(plan.is_empty());
    }

    #[test]
    fn plan_empty_when_absent_from_index() {
        let source = MemSource::new(vec![]);
        let installed = vec![installed_fixture("localfoo", "1.0.0", &[], &[])];
        let plan = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap();
        assert!(plan.is_empty());
    }

    #[test]
    fn plan_refuses_breaking_dependent() {
        // appfoo needs libfoo (< 3.0.0); the index offers 3.0.0.
        let source = MemSource::new(vec![
            fake_pkg("libfoo", "3.0.0", &[], &[]),
            fake_pkg("appfoo", "1.0.0", &["libfoo (< 3.0.0)"], &[]),
        ]);
        let installed = vec![
            installed_fixture("libfoo", "2.0.0", &[], &[]),
            installed_fixture("appfoo", "1.0.0", &["libfoo (< 3.0.0)"], &[]),
        ];
        let err = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap_err();
        assert!(
            err.contains("would break appfoo"),
            "unexpected error: {err}"
        );
    }

    // -- End-to-end apply / rollback / boot-check (needs zstd) --------------

    fn fixture_pkg_dir(
        tag: &str,
        name: &str,
        version: &str,
        depends: &[&str],
        extra_files: &[(&str, &str)],
    ) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dracpkg-m5-{tag}-{name}-{version}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/bin")).unwrap();
        fs::create_dir_all(dir.join("usr/share/doc").join(name)).unwrap();
        let mut manifest = format!(
            "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"M5 fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
        );
        if !depends.is_empty() {
            let items: Vec<String> = depends.iter().map(|d| format!("\"{d}\"")).collect();
            manifest.push_str(&format!("depends = [{}]\n", items.join(", ")));
        }
        fs::write(dir.join("manifest.toml"), manifest).unwrap();
        fs::write(
            dir.join("usr/bin").join(name),
            format!("{name} {version}\n"),
        )
        .unwrap();
        fs::write(
            dir.join("usr/share/doc").join(name).join("readme.txt"),
            format!("readme {name} {version}\n"),
        )
        .unwrap();
        for (rel, content) in extra_files {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{content}\n")).unwrap();
        }
        dir
    }

    fn build_fixture(
        tag: &str,
        name: &str,
        version: &str,
        depends: &[&str],
        extra_files: &[(&str, &str)],
    ) -> VerifiedPackage {
        let dir = fixture_pkg_dir(tag, name, version, depends, extra_files);
        let bytes = crate::package::build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        let _ = fs::remove_dir_all(&dir);
        let out_dir = std::env::temp_dir().join(format!("dracpkg-m5-{tag}"));
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join(format!("{name}_{version}_x86_64.drac"));
        fs::write(&out, &bytes).unwrap();
        crate::package::verify_package(&out, &pubkey()).unwrap()
    }

    fn fake_root(tag: &str) -> InstallRoot {
        let root = std::env::temp_dir().join(format!("dracpkg-m5-root-{tag}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        InstallRoot {
            root: root.clone(),
            state_dir: root.join("var/lib/dracpkg"),
        }
    }

    /// Install the given verified packages (fresh installs) via the
    /// M4 applier.
    fn install_all(root: &InstallRoot, pkgs: Vec<VerifiedPackage>) {
        let plan = Plan {
            items: pkgs
                .into_iter()
                .map(|p| PlanItem {
                    package: p,
                    action: Action::Install,
                })
                .collect(),
        };
        apply_plan(root, &plan).unwrap();
    }

    fn content(root: &InstallRoot, rel: &str) -> String {
        fs::read_to_string(root.dest(rel)).unwrap()
    }

    fn installed_version(root: &InstallRoot, name: &str) -> String {
        load_installed(root, name)
            .unwrap()
            .map(|p| p.version.to_string())
            .unwrap_or_else(|| "NOT-INSTALLED".to_string())
    }

    /// Set up libfoo 1.0.0 + appfoo 1.0.0 installed, and return a
    /// source offering the v2 set.
    fn setup_v1_v2(tag: &str) -> (InstallRoot, MemSource) {
        let root = fake_root(tag);
        let lib_v1 = build_fixture(tag, "libfoo", "1.0.0", &[], &[]);
        let app_v1 = build_fixture(tag, "appfoo", "1.0.0", &["libfoo (>= 1.0.0)"], &[]);
        install_all(&root, vec![lib_v1, app_v1]);
        let source = MemSource::new(vec![
            build_fixture(tag, "libfoo", "2.0.0", &[], &[]),
            build_fixture(tag, "appfoo", "2.0.0", &["libfoo (>= 1.0.0)"], &[]),
        ]);
        (root, source)
    }

    fn do_upgrade(root: &InstallRoot, source: &MemSource) -> SysupgradeReport {
        let installed = list_installed(root).unwrap();
        let plan = plan_sysupgrade(source, Arch::X86_64, installed, false).unwrap();
        assert_eq!(plan.items.len(), 2, "expected libfoo + appfoo upgrades");
        apply_sysupgrade(root, &plan).unwrap()
    }

    #[test]
    fn sysupgrade_upgrades_and_confirms() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("confirm");
        let rep = do_upgrade(&root, &source);
        assert_eq!(rep.upgraded.len(), 2);
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 2.0.0\n");
        assert_eq!(content(&root, "usr/bin/appfoo"), "appfoo 2.0.0\n");
        // Marker: applied, snapshot none (host root is not btrfs),
        // backup kept until confirm.
        let marker = load_marker(&root).unwrap().expect("marker missing");
        assert_eq!(marker.status, MarkerStatus::Applied);
        assert_eq!(marker.snapshot, None);
        assert_eq!(marker.boots, 0);
        assert!(backup_path(&root).is_dir());
        // One unconfirmed boot counts, does not roll back.
        assert_eq!(boot_check(&root).unwrap(), BootCheck::Pending { boots: 1 });
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 2.0.0\n");
        // Confirm clears marker + backup.
        assert!(confirm_boot(&root).unwrap());
        assert!(load_marker(&root).unwrap().is_none());
        assert!(!backup_path(&root).exists());
        assert!(!confirm_boot(&root).unwrap());
        assert_eq!(installed_version(&root, "libfoo"), "2.0.0");
        assert_eq!(installed_version(&root, "appfoo"), "2.0.0");
        assert!(verify_installed(&root).unwrap().is_empty());
    }

    #[test]
    fn sysupgrade_rollback_restores_old() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("rollback");
        do_upgrade(&root, &source);
        let rep = rollback(&root).unwrap();
        assert_eq!(rep.restored.len(), 2);
        assert!(rep.removed.is_empty());
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 1.0.0\n");
        assert_eq!(content(&root, "usr/bin/appfoo"), "appfoo 1.0.0\n");
        assert_eq!(installed_version(&root, "libfoo"), "1.0.0");
        assert_eq!(installed_version(&root, "appfoo"), "1.0.0");
        assert!(load_marker(&root).unwrap().is_none());
        assert!(!backup_path(&root).exists());
        assert!(verify_installed(&root).unwrap().is_empty());
    }

    #[test]
    fn sysupgrade_failed_apply_rolls_back() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = fake_root("failapply");
        let lib_v1 = build_fixture("failapply", "libfoo", "1.0.0", &[], &[]);
        let app_v1 = build_fixture("failapply", "appfoo", "1.0.0", &["libfoo (>= 1.0.0)"], &[]);
        install_all(&root, vec![lib_v1, app_v1]);
        // libfoo 2.0.0 upgrades fine; appfoo 2.0.0 ships a file
        // libfoo already owns, so its preflight fails AFTER libfoo
        // landed — the transaction must roll libfoo back too.
        let lib_v2 = build_fixture("failapply", "libfoo", "2.0.0", &[], &[]);
        let app_v2 = build_fixture(
            "failapply",
            "appfoo",
            "2.0.0",
            &["libfoo (>= 1.0.0)"],
            &[("usr/bin/libfoo", "appfoo 2.0.0 squats here")],
        );
        let source = MemSource::new(vec![lib_v2, app_v2]);
        let installed = list_installed(&root).unwrap();
        let plan = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap();
        assert_eq!(plan.items.len(), 2);
        let err = apply_sysupgrade(&root, &plan).unwrap_err();
        assert!(err.contains("rolled back"), "unexpected error: {err}");
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 1.0.0\n");
        assert_eq!(content(&root, "usr/bin/appfoo"), "appfoo 1.0.0\n");
        assert_eq!(installed_version(&root, "libfoo"), "1.0.0");
        assert_eq!(installed_version(&root, "appfoo"), "1.0.0");
        assert!(load_marker(&root).unwrap().is_none());
        assert!(!backup_path(&root).exists());
        assert!(verify_installed(&root).unwrap().is_empty());
    }

    #[test]
    fn sysupgrade_failed_new_dep_rolls_back() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = fake_root("failnewdep");
        let bad_v1 = build_fixture("failnewdep", "badpkg", "1.0.0", &[], &[]);
        let other = build_fixture("failnewdep", "other", "1.0.0", &[], &[]);
        install_all(&root, vec![bad_v1, other]);
        // An unowned user file that the new package also claims:
        // the rollback must leave it alone, not delete it as a
        // "new file".
        fs::create_dir_all(root.dest("usr/bin")).unwrap();
        fs::write(root.dest("usr/bin/userfile"), "user data\n").unwrap();
        // badpkg 2.0.0 pulls in newdep 1.0.0 — but newdep ships
        // usr/bin/other, which `other` already owns, and
        // usr/bin/userfile, which nobody owns, so the new install
        // fails preflight BEFORE its DB record is written. The
        // rollback must not trip on the missing record, and must
        // not delete either file it never placed.
        let bad_v2 = build_fixture("failnewdep", "badpkg", "2.0.0", &["newdep (>= 1.0.0)"], &[]);
        let newdep = build_fixture(
            "failnewdep",
            "newdep",
            "1.0.0",
            &[],
            &[
                ("usr/bin/other", "newdep 1.0.0 squats here"),
                ("usr/bin/userfile", "newdep 1.0.0 squats here too"),
            ],
        );
        let source = MemSource::new(vec![bad_v2, newdep]);
        let installed = list_installed(&root).unwrap();
        let plan = plan_sysupgrade(&source, Arch::X86_64, installed, false).unwrap();
        assert_eq!(plan.items.len(), 2);
        let err = apply_sysupgrade(&root, &plan).unwrap_err();
        assert!(err.contains("rolled back"), "unexpected error: {err}");
        assert!(
            !err.contains("ROLLBACK FAILED"),
            "rollback itself failed: {err}"
        );
        assert_eq!(installed_version(&root, "newdep"), "NOT-INSTALLED");
        assert!(!root.dest("usr/bin/newdep").exists());
        assert_eq!(content(&root, "usr/bin/badpkg"), "badpkg 1.0.0\n");
        assert_eq!(content(&root, "usr/bin/other"), "other 1.0.0\n");
        assert_eq!(content(&root, "usr/bin/userfile"), "user data\n");
        assert_eq!(installed_version(&root, "badpkg"), "1.0.0");
        assert!(load_marker(&root).unwrap().is_none());
        assert!(!backup_path(&root).exists());
        assert!(verify_installed(&root).unwrap().is_empty());
    }

    #[test]
    fn boot_check_rolls_back_incomplete() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("incomplete");
        do_upgrade(&root, &source);
        // Simulate a power cut mid-apply: the marker never left
        // in-progress (backup is intact, files are v2).
        let mut marker = load_marker(&root).unwrap().unwrap();
        marker.status = MarkerStatus::InProgress;
        write_marker(&root, &marker).unwrap();
        match boot_check(&root).unwrap() {
            BootCheck::RolledBackIncomplete { restored } => {
                assert_eq!(restored.len(), 2);
            }
            other => panic!("unexpected boot-check outcome: {other:?}"),
        }
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 1.0.0\n");
        assert_eq!(installed_version(&root, "libfoo"), "1.0.0");
        assert!(load_marker(&root).unwrap().is_none());
    }

    #[test]
    fn boot_check_fails_closed_on_torn_backup_newdb() {
        // M6 QEMU regression: a mid-apply power cut left
        // `libfoo.newdb` (and `.db`) at 0 bytes — the backup records
        // were plain fs::write with no fsync, while the marker was
        // written atomically, so the marker survived and the backup
        // did not. boot-check must fail closed (marker + backup
        // kept for retry) instead of restoring from a corrupt
        // record — and the fix (durable backup writes) makes this
        // state unreachable from a power cut; the QEMU re-run proves
        // that part.
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("torn-newdb");
        do_upgrade(&root, &source);
        let mut marker = load_marker(&root).unwrap().unwrap();
        marker.status = MarkerStatus::InProgress;
        write_marker(&root, &marker).unwrap();
        // Simulate the torn backup: the new-record file exists but
        // its contents never reached the disk.
        let newdb = backup_path(&root).join("libfoo.newdb");
        fs::write(&newdb, b"").unwrap();
        let err = boot_check(&root).unwrap_err();
        assert!(
            err.contains("backup new-record is corrupt"),
            "unexpected boot-check error: {err}"
        );
        // Marker + backup kept for retry; the other package still
        // rolled back (per-package fail-closed), the torn one did not.
        assert!(load_marker(&root).unwrap().is_some());
        assert!(backup_path(&root).is_dir());
        assert_eq!(content(&root, "usr/bin/appfoo"), "appfoo 1.0.0\n");
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 2.0.0\n");
    }

    #[test]
    fn write_atomic_round_trips_and_leaves_no_temp() {
        let root = fake_root("write-atomic");
        let dir = root.root.join("w");
        let path = dir.join("record.txt");
        write_atomic(&path, b"hello durable\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello durable\n");
        let temps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(temps.is_empty(), "temp files left behind: {temps:?}");
        // Overwrite round-trips too.
        write_atomic(&path, b"second\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
    }

    #[test]
    fn boot_check_unconfirmed_rolls_back_after_limit() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("unconfirmed");
        do_upgrade(&root, &source);
        for boots in 1..=MAX_UNCONFIRMED_BOOTS {
            assert_eq!(
                boot_check(&root).unwrap(),
                BootCheck::Pending { boots },
                "boot {boots} should still be pending"
            );
            assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 2.0.0\n");
        }
        match boot_check(&root).unwrap() {
            BootCheck::RolledBackUnconfirmed { restored } => {
                assert_eq!(restored.len(), 2);
            }
            other => panic!("unexpected boot-check outcome: {other:?}"),
        }
        assert_eq!(content(&root, "usr/bin/libfoo"), "libfoo 1.0.0\n");
        assert_eq!(installed_version(&root, "libfoo"), "1.0.0");
        assert!(load_marker(&root).unwrap().is_none());
    }

    #[test]
    fn confirm_boot_refuses_incomplete() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("refuse");
        do_upgrade(&root, &source);
        let mut marker = load_marker(&root).unwrap().unwrap();
        marker.status = MarkerStatus::InProgress;
        write_marker(&root, &marker).unwrap();
        assert!(confirm_boot(&root).is_err());
    }

    #[test]
    fn load_marker_rejects_snapshot_outside_snapshots_dir() {
        // The parser accepts any absolute path, but load-time
        // validation confines the snapshot to <state>/snapshots/:
        // a crafted marker must not aim confirm-boot's delete at
        // an arbitrary subvolume.
        let root = fake_root("snapdir");
        let mut m = sample_marker();
        m.snapshot = Some("/etc/passwd".to_string());
        fs::create_dir_all(&root.state_dir).unwrap();
        fs::write(marker_path(&root), render_marker(&m)).unwrap();
        assert!(load_marker(&root).is_err());
        // A snapshot under the snapshots dir loads fine.
        m.snapshot = Some(
            root.state_dir
                .join(SNAPSHOT_DIR)
                .join("sysupgrade-123")
                .to_string_lossy()
                .into_owned(),
        );
        fs::write(marker_path(&root), render_marker(&m)).unwrap();
        assert!(load_marker(&root).unwrap().is_some());
    }

    #[test]
    fn rollback_without_marker_errors() {
        let root = fake_root("nomarker");
        assert!(rollback(&root).is_err());
        assert!(boot_check(&root).unwrap() == BootCheck::NothingPending);
        assert!(!confirm_boot(&root).unwrap());
    }

    #[test]
    fn sysupgrade_refuses_when_pending() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (root, source) = setup_v1_v2("pending");
        do_upgrade(&root, &source);
        let installed = list_installed(&root).unwrap();
        // A second plan (libfoo 3.0.0 offered) must refuse while
        // the first upgrade is still pending.
        let source3 = MemSource::new(vec![build_fixture("pending", "libfoo", "3.0.0", &[], &[])]);
        let plan = plan_sysupgrade(&source3, Arch::X86_64, installed, false).unwrap();
        assert!(!plan.is_empty());
        let err = apply_sysupgrade(&root, &plan).unwrap_err();
        assert!(err.contains("already pending"), "unexpected error: {err}");
    }
}
