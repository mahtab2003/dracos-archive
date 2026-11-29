//! Btrfs snapshots / rollback (Phase 4, M5): `snapshot create/list/
//! delete/rollback`.
//!
//! The create/delete paths use the kernel ioctls directly via own FFI
//! — no shelling out to `btrfs` — following the design doc. The ioctl
//! numbers and struct layouts below were verified against the Linux
//! 6.18 UAPI header (`include/uapi/linux/btrfs.h`, the same header the
//! VPS sysroot installs) with a C probe on 2026-11-25, not copied from
//! memory:
//!
//! ```text
//! BTRFS_IOC_SNAP_CREATE_V2  = 1342215191  (0x50089417)
//! BTRFS_IOC_SNAP_DESTROY_V2 = 1342215231  (0x5008943F)
//! BTRFS_IOC_DEFAULT_SUBVOL  = 1074304019  (0x40089413)
//! BTRFS_IOC_GET_SUBVOL_INFO = 2180551740  (0x81F8943C)
//! BTRFS_IOC_SUBVOL_GETFLAGS = 2148045849  (0x80089419)
//! sizeof(struct btrfs_ioctl_vol_args_v2) = 4096, name at offset 56
//! sizeof(struct btrfs_ioctl_get_subvol_info_args) = 504
//!   treeid at 0, name at 8, parent_id at 264, dirid at 272,
//!   generation at 280, flags at 288, uuid at 296, parent_uuid at 312
//! BTRFS_SUBVOL_RDONLY = 2, BTRFS_FIRST_FREE_OBJECTID = 256,
//! BTRFS_FS_TREE_OBJECTID = 5, BTRFS_VOL_NAME_MAX = 255,
//! BTRFS_SUBVOL_NAME_MAX = 4039
//! ```
//!
//! Semantics (verified against `fs/btrfs/ioctl.c` in the 6.18.65 tree
//! on the VPS, not assumed):
//!
//! * `SNAP_CREATE_V2` is issued on the **destination parent
//!   directory** fd; `vol_args.fd` is the source subvolume's fd and
//!   `vol_args.name` is the new snapshot's **leaf name** (the kernel
//!   only checks the name is NUL-terminated; a `/` in it fails the
//!   lookup, so dracdisk validates single-component names first).
//! * `SNAP_DESTROY_V2` is likewise issued on the parent directory fd
//!   with the subvolume's leaf name (by-name mode, flags = 0).
//! * `DEFAULT_SUBVOL` is issued on any fd of the filesystem with the
//!   target subvolume id; it changes the default subvolume for the
//!   **next mount** — the running mount is unaffected, which is why
//!   rollback records its state and tells the operator to reboot.
//! * `GET_SUBVOL_INFO` is issued on the subvolume directory itself and
//!   returns its id, name, parent id, generation, flags and UUIDs.
//!   A non-zero `parent_uuid` marks a snapshot (a plain subvolume has
//!   an all-zero parent UUID).
//!
//! `snapshot list` finds subvolumes by the `st_ino == 256`
//! (`BTRFS_FIRST_FREE_OBJECTID`) property of a subvolume root
//! directory, then reads each one's info with `GET_SUBVOL_INFO` —
//! no tree search is needed.
//!
//! Guards (same rules as `ops.rs`): `delete` and `rollback` need
//! `--force`; delete refuses the top-level subvolume (id 5) and any
//! subvolume that is currently a mountpoint; rollback refuses id 5.
//! `create` is non-destructive (a snapshot never overwrites data) but
//! refuses a destination that already exists. All four subcommands
//! fail cleanly with `ENOTTY` mapped to "not a btrfs subvolume" when
//! the target is not on btrfs.
//!
//! Ioctl return convention (found 2026-11-25, first QEMU run): the
//! kernel returns a *negative* value (`-errno`) on failure and a
//! non-negative value on success — and `GET_SUBVOL_INFO` can return
//! **1** on success (its handler returns `btrfs_search_slot`'s
//! "key not found, positioned" result unchanged after filling the
//! name). Testing `rc != 0` rejects every non-top-level subvolume
//! with the baffling error "Success (os error 0)". See
//! `ioctl_failed` below.

use crate::mounts::read_mounts;
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_int, c_ulong};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

mod ffi {
    use std::os::raw::{c_char, c_int, c_ulong};
    extern "C" {
        // glibc `open` is variadic (mode is only read for O_CREAT);
        // declare it variadic so the signature matches the runtime's.
        pub fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn statfs(path: *const c_char, buf: *mut super::StatFs) -> c_int;
    }
}

/// `struct statfs` (120 bytes on x86_64); only `f_type` (offset 0) is
/// read, the rest is opaque padding.
#[repr(C)]
struct StatFs {
    f_type: i64,
    _rest: [u8; 112],
}

/// BTRFS filesystem magic (`linux/magic.h`).
const BTRFS_SUPER_MAGIC: i64 = 0x9123683E;

/// `BTRFS_IOC_SNAP_CREATE_V2` — `_IOW(0x94, 23, vol_args_v2)`.
/// Verified by C probe against the 6.18 UAPI header, 2026-11-25.
const BTRFS_IOC_SNAP_CREATE_V2: c_ulong = 1342215191;
/// `BTRFS_IOC_SNAP_DESTROY_V2` — `_IOW(0x94, 63, vol_args_v2)`.
const BTRFS_IOC_SNAP_DESTROY_V2: c_ulong = 1342215231;
/// `BTRFS_IOC_DEFAULT_SUBVOL` — `_IOW(0x94, 19, __u64)`.
const BTRFS_IOC_DEFAULT_SUBVOL: c_ulong = 1074304019;
/// `BTRFS_IOC_GET_SUBVOL_INFO` — `_IOR(0x94, 60, get_subvol_info_args)`.
const BTRFS_IOC_GET_SUBVOL_INFO: c_ulong = 2180551740;
/// `BTRFS_SUBVOL_RDONLY` — snapshot created read-only. This is the
/// bit for the *vol_args* flags (`SNAP_CREATE_V2`, `SUBVOL_SETFLAGS`).
const BTRFS_SUBVOL_RDONLY: u64 = 2;
/// `BTRFS_ROOT_SUBVOL_RDONLY` — read-only bit in a *root item's*
/// flags, which is what `GET_SUBVOL_INFO` returns in its `flags`
/// field (`include/uapi/linux/btrfs_tree.h`). It is bit 0, NOT bit 1:
/// using `BTRFS_SUBVOL_RDONLY` here reports every read-only snapshot
/// as writable (found 2026-11-25: the first QEMU run printed
/// `read-only: false` for a `--readonly` snapshot — the create had
/// worked, only the report bit was wrong).
const BTRFS_ROOT_SUBVOL_RDONLY: u64 = 1;
/// `BTRFS_FIRST_FREE_OBJECTID` — inode number of a subvolume root.
const BTRFS_FIRST_FREE_OBJECTID: u64 = 256;
/// `BTRFS_FS_TREE_OBJECTID` — the top-level subvolume id (never
/// deletable, never a rollback target).
const BTRFS_FS_TREE_OBJECTID: u64 = 5;
/// `BTRFS_SUBVOL_NAME_MAX` — longest snapshot/subvolume leaf name.
const BTRFS_SUBVOL_NAME_MAX: usize = 4039;

/// `O_RDONLY`.
const O_RDONLY: c_int = 0;
/// `O_DIRECTORY` — fail unless the path is a directory.
/// Arch-dependent: on AArch64 (and 32-bit ARM) this is 040000, not
/// the asm-generic 00200000 — see dracaccount/src/sys.rs. The
/// asm-generic value is read by the aarch64 kernel as O_DIRECT and
/// `open()` on a directory fails EINVAL.
#[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
const O_DIRECTORY: c_int = 0o40000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
const O_DIRECTORY: c_int = 0o200000;

/// Default rollback state file (guest). Records which snapshot the
/// next boot mounts as the default subvolume.
pub const DEFAULT_STATE_FILE: &str = "/etc/dracos/snapshot-state";

/// `struct btrfs_ioctl_vol_args_v2` (4096 bytes, name at offset 56).
/// Only the fields dracdisk uses are named; the `size` /
/// `qgroup_inherit` union is a fixed 32-byte slot (never used — no
/// qgroup inheritance), and the trailing `name` union is the 4040-byte
/// name field.
#[repr(C)]
struct VolArgsV2 {
    fd: i64,
    transid: u64,
    flags: u64,
    _size_or_unused: [u64; 4],
    name: [u8; BTRFS_SUBVOL_NAME_MAX + 1],
}

impl VolArgsV2 {
    fn new(fd: i64, flags: u64, name: &str) -> Result<Self, String> {
        let mut args = VolArgsV2 {
            fd,
            transid: 0,
            flags,
            _size_or_unused: [0; 4],
            name: [0; BTRFS_SUBVOL_NAME_MAX + 1],
        };
        let bytes = name.as_bytes();
        if bytes.len() > BTRFS_SUBVOL_NAME_MAX {
            return Err(format!(
                "snapshot name too long: {} bytes (max {})",
                bytes.len(),
                BTRFS_SUBVOL_NAME_MAX
            ));
        }
        args.name[..bytes.len()].copy_from_slice(bytes);
        Ok(args)
    }
}

/// `struct btrfs_ioctl_get_subvol_info_args` (504 bytes). Only the
/// fields dracdisk reads are named; the tail (received uuid, transaction
/// ids, timestamps, reserved) is opaque padding.
#[repr(C)]
struct GetSubvolInfoArgs {
    treeid: u64,
    name: [u8; 256],
    parent_id: u64,
    dirid: u64,
    generation: u64,
    flags: u64,
    uuid: [u8; 16],
    parent_uuid: [u8; 16],
    _rest: [u8; 504 - 328],
}

impl GetSubvolInfoArgs {
    fn new() -> Self {
        GetSubvolInfoArgs {
            treeid: 0,
            name: [0; 256],
            parent_id: 0,
            dirid: 0,
            generation: 0,
            flags: 0,
            uuid: [0; 16],
            parent_uuid: [0; 16],
            _rest: [0; 504 - 328],
        }
    }
}

/// A btrfs subvolume, as reported by `GET_SUBVOL_INFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubvolInfo {
    pub treeid: u64,
    pub name: String,
    pub parent_id: u64,
    pub generation: u64,
    pub readonly: bool,
    /// True when `parent_uuid` is non-zero — i.e. this subvolume was
    /// created as a snapshot of another subvolume.
    pub is_snapshot: bool,
    pub uuid: [u8; 16],
    pub parent_uuid: [u8; 16],
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Open a directory read-only. Returns the fd (caller closes it).
fn open_dir(path: &Path) -> Result<c_int, String> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("invalid path {}", path.display()))?;
    let fd = unsafe { ffi::open(cpath.as_ptr(), O_RDONLY | O_DIRECTORY) };
    if fd < 0 {
        return Err(format!(
            "open {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(fd)
}

fn close_fd(fd: c_int) {
    unsafe {
        ffi::close(fd);
    }
}

/// Map an ioctl errno to a readable error. `ENOTTY` (25) means the fd
/// is not on a btrfs filesystem — the most common failure for a wrong
/// target, so it gets a plain-English message instead of the errno.
fn ioctl_err(what: &str, path: &Path, errno: i32) -> String {
    if errno == 25 {
        format!(
            "{what} on {}: not a btrfs subvolume (ENOTTY)",
            path.display()
        )
    } else {
        format!(
            "{what} on {}: {}",
            path.display(),
            std::io::Error::from_raw_os_error(errno)
        )
    }
}

/// True when `path` is on a btrfs filesystem, via `statfs(2)`.
/// This is the deterministic non-btrfs check: the ioctl itself returns
/// different errnos on different filesystems (ENOTTY on a plain ext4
/// mount, EPERM on the overlayfs used by this VM's test host), so the
/// ioctl error alone cannot be relied on for the message.
fn is_btrfs(path: &Path) -> Result<bool, String> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("invalid path {}", path.display()))?;
    let mut buf = StatFs {
        f_type: 0,
        _rest: [0; 112],
    };
    let rc = unsafe { ffi::statfs(cpath.as_ptr(), &mut buf as *mut StatFs) };
    if rc != 0 {
        return Err(format!(
            "statfs {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(buf.f_type == BTRFS_SUPER_MAGIC)
}

/// Kernel ioctl return convention: a negative return is `-errno`,
/// a non-negative return is success — which for `GET_SUBVOL_INFO`
/// can be **1**, not 0. Its handler (`fs/btrfs/ioctl.c`,
/// `btrfs_ioctl_get_subvol_info`) searches the root tree for the
/// subvolume's backref with `btrfs_search_slot`, which returns 1 when
/// the exact key is not found (the search key has offset 0, but a real
/// backref's offset is the parent id, so the exact key never matches);
/// on a successful name fill the handler returns that 1 unchanged,
/// with errno untouched (0). Testing `rc != 0` therefore rejects every
/// non-top-level subvolume with the baffling "Success (os error 0)" —
/// found 2026-11-25 in the first QEMU run. All ioctl checks in this
/// file use `rc < 0`.
fn ioctl_failed(rc: c_int) -> bool {
    rc < 0
}

/// `GET_SUBVOL_INFO` on `path`. Errors when the path is not a btrfs
/// subvolume root (or not a directory at all).
pub fn get_subvol_info(path: &Path) -> Result<SubvolInfo, String> {
    if !is_btrfs(path)? {
        return Err(format!("{}: not a btrfs filesystem", path.display()));
    }
    let fd = open_dir(path)?;
    let mut args = GetSubvolInfoArgs::new();
    let rc = unsafe {
        ffi::ioctl(
            fd,
            BTRFS_IOC_GET_SUBVOL_INFO,
            &mut args as *mut GetSubvolInfoArgs,
        )
    };
    let errno = std::io::Error::last_os_error().raw_os_error();
    close_fd(fd);
    if ioctl_failed(rc) {
        return Err(ioctl_err("GET_SUBVOL_INFO", path, errno.unwrap_or(0)));
    }
    Ok(SubvolInfo {
        treeid: args.treeid,
        name: cstr(&args.name),
        parent_id: args.parent_id,
        generation: args.generation,
        // NOTE: GET_SUBVOL_INFO reports the root-item flags, where
        // read-only is BTRFS_ROOT_SUBVOL_RDONLY (bit 0) — see above.
        readonly: args.flags & BTRFS_ROOT_SUBVOL_RDONLY != 0,
        is_snapshot: args.parent_uuid.iter().any(|&b| b != 0),
        uuid: args.uuid,
        parent_uuid: args.parent_uuid,
    })
}

/// A snapshot/subvolume leaf name must be one path component: no `/`,
/// not `.` or `..`, non-empty, within `BTRFS_SUBVOL_NAME_MAX` bytes.
pub fn validate_snapshot_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("snapshot name must not be empty".to_string());
    }
    if name.len() > BTRFS_SUBVOL_NAME_MAX {
        return Err(format!(
            "snapshot name too long: {} bytes (max {})",
            name.len(),
            BTRFS_SUBVOL_NAME_MAX
        ));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(format!(
            "snapshot name {name:?} must be a single path component (no '/')"
        ));
    }
    if name == "." || name == ".." {
        return Err(format!("snapshot name {name:?} is not allowed"));
    }
    Ok(())
}

/// Split `dest` into (parent dir, leaf name), validating both parts.
/// The parent must be an existing directory; the leaf must pass
/// `validate_snapshot_name`.
fn split_dest(dest: &Path) -> Result<(PathBuf, String), String> {
    if !dest.is_absolute() {
        return Err(format!(
            "{}: snapshot destination must be an absolute path",
            dest.display()
        ));
    }
    let leaf = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: no snapshot name", dest.display()))?;
    validate_snapshot_name(&leaf)?;
    let parent = dest
        .parent()
        .ok_or_else(|| format!("{}: no parent directory", dest.display()))?;
    if parent
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!(
            "{}: '..' is not allowed in a snapshot path",
            dest.display()
        ));
    }
    Ok((parent.to_path_buf(), leaf))
}

/// Create a snapshot of the subvolume at `src` at `dest`.
/// `dest` must not exist yet. Returns the new snapshot's info.
pub fn snapshot_create(src: &Path, dest: &Path, readonly: bool) -> Result<SubvolInfo, String> {
    if !src.is_absolute() {
        return Err(format!(
            "{}: snapshot source must be an absolute path",
            src.display()
        ));
    }
    // The source must be a subvolume root — a clean error here beats
    // the kernel's EINVAL from the create ioctl.
    let src_info = get_subvol_info(src)?;
    let (parent, leaf) = split_dest(dest)?;
    if dest.exists() {
        return Err(format!(
            "{}: snapshot destination already exists",
            dest.display()
        ));
    }
    if !parent.is_dir() {
        return Err(format!(
            "{}: snapshot parent is not a directory",
            parent.display()
        ));
    }
    let src_fd = open_dir(src)?;
    let parent_fd = open_dir(&parent)?;
    let flags = if readonly { BTRFS_SUBVOL_RDONLY } else { 0 };
    let args = VolArgsV2::new(src_fd as i64, flags, &leaf)?;
    let rc = unsafe {
        ffi::ioctl(
            parent_fd,
            BTRFS_IOC_SNAP_CREATE_V2,
            &args as *const VolArgsV2,
        )
    };
    let errno = std::io::Error::last_os_error().raw_os_error();
    close_fd(parent_fd);
    close_fd(src_fd);
    if ioctl_failed(rc) {
        return Err(ioctl_err("SNAP_CREATE_V2", dest, errno.unwrap_or(0)));
    }
    // Re-read the new snapshot so the caller gets its real id.
    let info = get_subvol_info(dest)?;
    if info.treeid != src_info.treeid {
        Ok(info)
    } else {
        Err(format!(
            "snapshot created at {} but its id ({}) matches the source — refusing to trust it",
            dest.display(),
            info.treeid
        ))
    }
}

/// Delete the subvolume at `path` (by name, via `SNAP_DESTROY_V2`).
/// `force` is required — deleting a subvolume destroys its data.
/// Refuses the top-level subvolume (id 5) and any subvolume that is
/// currently a mountpoint.
pub fn snapshot_delete(path: &Path, force: bool) -> Result<(), String> {
    if !force {
        return Err(format!(
            "deleting a subvolume destroys its data — re-run with --force: {}",
            path.display()
        ));
    }
    if !path.is_absolute() {
        return Err(format!(
            "{}: subvolume path must be absolute",
            path.display()
        ));
    }
    let info = get_subvol_info(path)?;
    if info.treeid == BTRFS_FS_TREE_OBJECTID {
        return Err(format!(
            "{}: refusing to delete the top-level subvolume (id 5)",
            path.display()
        ));
    }
    if is_mounted_subvol_in(Path::new("/proc"), path, info.treeid)? {
        return Err(format!(
            "{}: refusing to delete a mounted subvolume (id {})",
            path.display(),
            info.treeid
        ));
    }
    let (parent, leaf) = split_dest(path)?;
    let parent_fd = open_dir(&parent)?;
    let args = VolArgsV2::new(-1, 0, &leaf)?;
    let rc = unsafe {
        ffi::ioctl(
            parent_fd,
            BTRFS_IOC_SNAP_DESTROY_V2,
            &args as *const VolArgsV2,
        )
    };
    let errno = std::io::Error::last_os_error().raw_os_error();
    close_fd(parent_fd);
    if ioctl_failed(rc) {
        return Err(ioctl_err("SNAP_DESTROY_V2", path, errno.unwrap_or(0)));
    }
    Ok(())
}

/// True when the subvolume with `treeid` is mounted anywhere in the
/// guest. Two signals: the path itself is a mountpoint, or a btrfs
/// mount's options carry `subvolid=N` for this id (the kernel's btrfs
/// `show_options` prints both `subvolid=` and `subvol=` for every
/// btrfs mount — including a plain mount of the filesystem, whose id
/// is the top-level 5, so a mounted default subvolume is caught too).
fn is_mounted_subvol_in(proc_root: &Path, path: &Path, treeid: u64) -> Result<bool, String> {
    let mounts = read_mounts(proc_root)
        .map_err(|e| format!("read {}: {e}", proc_root.join("mounts").display()))?;
    for m in &mounts {
        if Path::new(&m.mountpoint) == path {
            return Ok(true);
        }
        if m.fstype == "btrfs" {
            for opt in m.options.split(',') {
                if let Some(id) = opt.strip_prefix("subvolid=") {
                    if id.parse::<u64>().ok() == Some(treeid) {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

/// List the subvolumes directly under `dir`. A child directory is a
/// subvolume root when its inode number is 256
/// (`BTRFS_FIRST_FREE_OBJECTID`); each such child is reported with
/// `GET_SUBVOL_INFO`. Errors when `dir` itself is not on btrfs.
pub fn snapshot_list(dir: &Path) -> Result<Vec<SubvolInfo>, String> {
    if !dir.is_absolute() {
        return Err(format!(
            "{}: snapshot list path must be absolute",
            dir.display()
        ));
    }
    // Validates the directory is on btrfs (and is a directory).
    let _self_info = get_subvol_info(dir)?;
    let mut out = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
        let md = entry
            .metadata()
            .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
        if !md.is_dir() || md.ino() != BTRFS_FIRST_FREE_OBJECTID {
            continue;
        }
        out.push(get_subvol_info(&entry.path())?);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Roll back to the snapshot at `snap_path`: set it as the filesystem's
/// default subvolume and record the rollback in `state_file` (default
/// `/etc/dracos/snapshot-state`). The change takes effect on the next
/// mount — the caller must reboot (or remount) for it to apply.
/// `force` is required: rollback changes what the next boot mounts.
pub fn snapshot_rollback(
    snap_path: &Path,
    state_file: &Path,
    force: bool,
) -> Result<SubvolInfo, String> {
    if !force {
        return Err(format!(
            "rollback changes the default subvolume for the next boot — re-run with --force: {}",
            snap_path.display()
        ));
    }
    if !snap_path.is_absolute() {
        return Err(format!(
            "{}: snapshot path must be absolute",
            snap_path.display()
        ));
    }
    let info = get_subvol_info(snap_path)?;
    if info.treeid == BTRFS_FS_TREE_OBJECTID {
        return Err(format!(
            "{}: refusing to roll back to the top-level subvolume (id 5)",
            snap_path.display()
        ));
    }
    if !info.is_snapshot {
        return Err(format!(
            "{}: id {} is a plain subvolume, not a snapshot (no parent UUID) — refusing rollback",
            snap_path.display(),
            info.treeid
        ));
    }
    // DEFAULT_SUBVOL is issued on any fd of the filesystem; the
    // snapshot's parent directory is on the same filesystem.
    let parent = snap_path
        .parent()
        .ok_or_else(|| format!("{}: no parent directory", snap_path.display()))?;
    let parent_fd = open_dir(parent)?;
    let id: u64 = info.treeid;
    let rc = unsafe { ffi::ioctl(parent_fd, BTRFS_IOC_DEFAULT_SUBVOL, &id as *const u64) };
    let errno = std::io::Error::last_os_error().raw_os_error();
    close_fd(parent_fd);
    if ioctl_failed(rc) {
        return Err(ioctl_err("DEFAULT_SUBVOL", snap_path, errno.unwrap_or(0)));
    }
    if let Some(dir) = state_file.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let state = format!(
        "snapshot={}\nsubvolid={}\npath={}\n",
        info.name,
        info.treeid,
        snap_path.display()
    );
    fs::write(state_file, state).map_err(|e| format!("write {}: {e}", state_file.display()))?;
    Ok(info)
}

/// Format a UUID as the usual hex string with dashes.
pub fn uuid_string(uuid: &[u8; 16]) -> String {
    let h = |b: u8| format!("{b:02x}");
    format!(
        "{}{}{}{}-{}{}-{}{}-{}{}-{}{}{}{}{}{}",
        h(uuid[0]),
        h(uuid[1]),
        h(uuid[2]),
        h(uuid[3]),
        h(uuid[4]),
        h(uuid[5]),
        h(uuid[6]),
        h(uuid[7]),
        h(uuid[8]),
        h(uuid[9]),
        h(uuid[10]),
        h(uuid[11]),
        h(uuid[12]),
        h(uuid[13]),
        h(uuid[14]),
        h(uuid[15]),
    )
}

/// `dracdisk snapshot create <src> <dest> [--readonly]`
pub fn cmd_snapshot_create(src: &Path, dest: &Path, readonly: bool) -> Result<(), String> {
    let info = snapshot_create(src, dest, readonly)?;
    println!(
        "snapshot {} created: id {} ({}), read-only: {}",
        dest.display(),
        info.treeid,
        info.name,
        info.readonly
    );
    Ok(())
}

/// `dracdisk snapshot list <dir>`
pub fn cmd_snapshot_list(dir: &Path) -> Result<(), String> {
    let self_info = get_subvol_info(dir)?;
    println!(
        "{}: subvolume id {} ({})",
        dir.display(),
        self_info.treeid,
        self_info.name
    );
    for info in snapshot_list(dir)? {
        println!(
            "  id {}  {}{}  gen {}  uuid {}{}",
            info.treeid,
            info.name,
            if info.readonly { " [readonly]" } else { "" },
            info.generation,
            uuid_string(&info.uuid),
            if info.is_snapshot {
                format!("  (snapshot of {})", uuid_string(&info.parent_uuid))
            } else {
                String::new()
            },
        );
    }
    Ok(())
}

/// `dracdisk snapshot delete <path> --force`
pub fn cmd_snapshot_delete(path: &Path, force: bool) -> Result<(), String> {
    snapshot_delete(path, force)?;
    println!("subvolume {} deleted", path.display());
    Ok(())
}

/// `dracdisk snapshot rollback <path> --force [--state-file F]`
pub fn cmd_snapshot_rollback(path: &Path, state_file: &Path, force: bool) -> Result<(), String> {
    let info = snapshot_rollback(path, state_file, force)?;
    println!(
        "rollback: default subvolume is now id {} ({})",
        info.treeid, info.name
    );
    println!("state recorded in {}", state_file.display());
    println!("reboot (or remount the filesystem) for the rollback to take effect");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// `_IOW(type, nr, size)` encoding, as the kernel computes it.
    fn iow(nr: u64, size: u64) -> u64 {
        (1 << 30) | (size << 16) | (0x94 << 8) | nr
    }

    /// `_IOR(type, nr, size)` encoding.
    fn ior(nr: u64, size: u64) -> u64 {
        (2 << 30) | (size << 16) | (0x94 << 8) | nr
    }

    #[test]
    fn ioctl_numbers_match_kernel_encoding() {
        // Values from the C probe against the 6.18 UAPI header.
        assert_eq!(BTRFS_IOC_SNAP_CREATE_V2, 1342215191);
        assert_eq!(BTRFS_IOC_SNAP_DESTROY_V2, 1342215231);
        assert_eq!(BTRFS_IOC_DEFAULT_SUBVOL, 1074304019);
        assert_eq!(BTRFS_IOC_GET_SUBVOL_INFO, 2180551740);
        // And the encoding itself, so a transcription error in either
        // place is caught. The constants are `c_ulong` (u32 on
        // 32-bit targets, u64 on 64-bit), while `iow`/`ior` return
        // u64 — compare as u64 so this compiles on every arch.
        assert_eq!(u64::from(BTRFS_IOC_SNAP_CREATE_V2), iow(23, 4096));
        assert_eq!(u64::from(BTRFS_IOC_SNAP_DESTROY_V2), iow(63, 4096));
        assert_eq!(u64::from(BTRFS_IOC_DEFAULT_SUBVOL), iow(19, 8));
        assert_eq!(u64::from(BTRFS_IOC_GET_SUBVOL_INFO), ior(60, 504));
    }

    #[test]
    fn vol_args_v2_layout() {
        assert_eq!(size_of::<VolArgsV2>(), 4096);
        assert_eq!(offset_of!(VolArgsV2, fd), 0);
        assert_eq!(offset_of!(VolArgsV2, transid), 8);
        assert_eq!(offset_of!(VolArgsV2, flags), 16);
        assert_eq!(offset_of!(VolArgsV2, name), 56);
    }

    #[test]
    fn get_subvol_info_layout() {
        assert_eq!(size_of::<GetSubvolInfoArgs>(), 504);
        assert_eq!(offset_of!(GetSubvolInfoArgs, treeid), 0);
        assert_eq!(offset_of!(GetSubvolInfoArgs, name), 8);
        assert_eq!(offset_of!(GetSubvolInfoArgs, parent_id), 264);
        assert_eq!(offset_of!(GetSubvolInfoArgs, dirid), 272);
        assert_eq!(offset_of!(GetSubvolInfoArgs, generation), 280);
        assert_eq!(offset_of!(GetSubvolInfoArgs, flags), 288);
        assert_eq!(offset_of!(GetSubvolInfoArgs, uuid), 296);
        assert_eq!(offset_of!(GetSubvolInfoArgs, parent_uuid), 312);
    }

    #[test]
    fn vol_args_v2_name_round_trip() {
        let args = VolArgsV2::new(7, BTRFS_SUBVOL_RDONLY, "snap1").unwrap();
        assert_eq!(args.fd, 7);
        assert_eq!(args.flags, 2);
        assert_eq!(&args.name[..5], b"snap1");
        assert_eq!(args.name[5], 0);
        assert!(VolArgsV2::new(0, 0, &"x".repeat(4040)).is_err());
        assert!(VolArgsV2::new(0, 0, &"x".repeat(4039)).is_ok());
    }

    #[test]
    fn snapshot_name_validation() {
        assert!(validate_snapshot_name("snap1").is_ok());
        assert!(validate_snapshot_name("root-2026-11-25").is_ok());
        assert!(validate_snapshot_name("").is_err());
        assert!(validate_snapshot_name("a/b").is_err());
        assert!(validate_snapshot_name(".").is_err());
        assert!(validate_snapshot_name("..").is_err());
        assert!(validate_snapshot_name("a\0b").is_err());
        assert!(validate_snapshot_name(&"x".repeat(4040)).is_err());
        assert!(validate_snapshot_name(&"x".repeat(4039)).is_ok());
    }

    #[test]
    fn split_dest_validation() {
        let (parent, leaf) = split_dest(Path::new("/mnt/data/snap1")).unwrap();
        assert_eq!(parent, Path::new("/mnt/data"));
        assert_eq!(leaf, "snap1");
        assert!(split_dest(Path::new("relative/snap1")).is_err());
        assert!(split_dest(Path::new("/mnt/data/a/b")).is_ok());
        assert!(split_dest(Path::new("/mnt/../data/snap1")).is_err());
        assert!(split_dest(Path::new("/")).is_err());
    }

    #[test]
    fn get_subvol_info_rejects_non_btrfs() {
        // /tmp is not btrfs on the test host: the statfs pre-check must
        // fail with the plain message, not a panic or a wrong success.
        let err = get_subvol_info(Path::new("/tmp")).unwrap_err();
        assert!(
            err.contains("not a btrfs filesystem"),
            "unexpected error: {err}"
        );
        assert!(!is_btrfs(Path::new("/tmp")).unwrap());
    }

    #[test]
    fn statfs_layout() {
        assert_eq!(size_of::<StatFs>(), 120);
        assert_eq!(offset_of!(StatFs, f_type), 0);
    }

    #[test]
    fn mounted_subvol_guard_reads_subvolid() {
        use std::fs;
        let base = std::env::temp_dir().join(format!(
            "dracdisk-snap-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(base.starts_with("/tmp"));
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("mounts"),
            "/dev/vda /mnt/data btrfs rw,relatime,subvolid=5,subvol=/ 0 0\n\
             /dev/vda /mnt/root2 btrfs rw,relatime,subvolid=257,subvol=/root 0 0\n\
             /dev/vda /mnt/other ext4 rw,relatime 0 0\n",
        )
        .unwrap();
        let root = Path::new("/mnt/data/root");
        // Mounted at /mnt/root2 via subvolid=257.
        assert!(is_mounted_subvol_in(&base, root, 257).unwrap());
        // A different id on the same filesystem is not mounted.
        assert!(!is_mounted_subvol_in(&base, root, 258).unwrap());
        // The top-level (id 5) IS mounted at /mnt/data — a query for
        // id 5 answers "mounted" (delete refuses id 5 before this
        // check anyway, so the pairing never arises in practice).
        assert!(is_mounted_subvol_in(&base, Path::new("/mnt/data"), 5).unwrap());
        // The contract is "is the subvolume with this id mounted
        // anywhere?" — the path only adds the mountpoint-equality
        // case, so id 257 answers true even from an unrelated path,
        // while an id mounted nowhere answers false from a path that
        // is itself not a mountpoint.
        assert!(is_mounted_subvol_in(&base, Path::new("/mnt/other"), 257).unwrap());
        assert!(!is_mounted_subvol_in(&base, Path::new("/mnt/nowhere"), 999).unwrap());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn ioctl_failed_convention() {
        // Negative = -errno (failure); 0 and positive = success.
        // GET_SUBVOL_INFO returns 1 on success for non-top-level
        // subvolumes (see the `ioctl_failed` comment) — it must NOT
        // be treated as a failure.
        assert!(ioctl_failed(-1));
        assert!(ioctl_failed(-2));
        assert!(!ioctl_failed(0));
        assert!(!ioctl_failed(1));
    }

    #[test]
    fn uuid_string_format() {
        let uuid: [u8; 16] = [
            0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
            0x77, 0x88,
        ];
        assert_eq!(uuid_string(&uuid), "12345678-9abc-def0-1122-334455667788");
    }
}
