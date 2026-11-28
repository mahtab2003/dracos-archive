//! Destructive storage wrappers (Phase 4, M3): `mkfs`, `mount`, `umount`,
//! `fsck`, `resize`.
//!
//! dracdisk never implements a filesystem itself: it drives the upstream
//! tools built in M3 (e2fsprogs, util-linux, btrfs-progs, dosfstools,
//! xfsprogs) and adds one safety guard in front of every destructive
//! operation:
//!
//! * the target must be an absolute path under `--dev-root` (`/dev` in
//!   the guest — a test override only exists so host tests can use a
//!   scratch tree under `/tmp`);
//! * the target must not be mounted (`/proc/mounts` under `--proc-root`);
//! * a real block device must not be read-only (`BLKROGET` ioctl);
//! * `mkfs` additionally requires an explicit `--force` (the underlying
//!   tools get `-F`/`-f` only then).
//!
//! `fsck` without `--repair` is a read-only check and is allowed on a
//! mounted filesystem; with `--repair` the mounted guard applies
//! (except xfs, where `xfs_repair` refuses mounted devices itself, so
//! the guard applies either way). `resize` for btrfs/xfs is an online
//! grow and therefore *requires* the filesystem to be mounted, resolving
//! the mountpoint from `/proc/mounts`; ext4 resize is offline in
//! dracdisk (conservative guard) even though resize2fs can grow online.

use crate::mounts::{read_mounts, Mount};
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_int, c_ulong};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

mod ffi {
    use std::os::raw::{c_char, c_int, c_ulong};
    extern "C" {
        // glibc `open` is variadic (mode is only read for O_CREAT);
        // declare it variadic so the signature matches the runtime's.
        pub fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }
}

/// `BLKROGET` — read-only flag of a block device (`linux/fs.h`).
const BLKROGET: c_ulong = 0x125E;
/// `O_RDONLY`.
const O_RDONLY: c_int = 0;

/// Runtime roots for the wrappers. `--dev-root` and `--tool-dir` are
/// test overrides; the guest always runs with `/dev` and the tools on
/// `PATH`.
#[derive(Debug, Clone)]
pub struct OpsConfig {
    pub proc_root: PathBuf,
    pub dev_root: PathBuf,
    pub tool_dir: Option<PathBuf>,
}

impl OpsConfig {
    pub fn new(proc_root: PathBuf, dev_root: PathBuf, tool_dir: Option<PathBuf>) -> Self {
        OpsConfig {
            proc_root,
            dev_root,
            tool_dir,
        }
    }

    /// True only when the dev root is the real `/dev` — i.e. the guest.
    /// Under a test dev-root, regular files stand in for block devices
    /// and the block-device checks are skipped.
    fn real_dev_root(&self) -> bool {
        self.dev_root == Path::new("/dev")
    }
}

/// `BLKROGET` on `path`: `Ok(true)` if the device is read-only.
/// Only called for real block devices; an `ENOTTY` here is an error
/// (a block device must answer this ioctl).
fn is_read_only_block(path: &Path) -> Result<bool, String> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("invalid device path {}", path.display()))?;
    unsafe {
        let fd = ffi::open(cpath.as_ptr(), O_RDONLY);
        if fd < 0 {
            return Err(format!(
                "open {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        let mut ro: c_int = 0;
        let rc = ffi::ioctl(fd, BLKROGET, &mut ro as *mut c_int);
        let errno = std::io::Error::last_os_error().raw_os_error();
        ffi::close(fd);
        if rc != 0 {
            return Err(format!(
                "BLKROGET on {} failed: {}",
                path.display(),
                std::io::Error::from_raw_os_error(errno.unwrap_or(0))
            ));
        }
        Ok(ro != 0)
    }
}

/// The lexical part of the guard: absolute path, no `..`, under the
/// dev root. Used by every subcommand that takes a device.
pub fn check_device_path(path: &Path, dev_root: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "{}: target must be an absolute path under {}",
            path.display(),
            dev_root.display()
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "{}: '..' is not allowed in a device path",
            path.display()
        ));
    }
    if !path.starts_with(dev_root) {
        return Err(format!(
            "refusing target outside {}: {}",
            dev_root.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Full destructive-operation guard: path check + not mounted +
/// (for real block devices) not read-only. Returns the mount the
/// device is on, if it is mounted — callers use that for the error.
/// Full destructive-operation guard: path check + not mounted +
/// (for real block devices) not read-only. Returns the mount the
/// device is on, if it is mounted — callers use that for the error.
/// Shared with the LUKS wrappers in `luks.rs`.
pub(crate) fn guard_device(path: &Path, cfg: &OpsConfig) -> Result<(), String> {
    check_device_path(path, &cfg.dev_root)?;
    let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
    if let Some(m) = mounts
        .iter()
        .find(|m| m.device == path.display().to_string())
    {
        return Err(format!(
            "{} is mounted on {} ({}); unmount it first",
            path.display(),
            m.mountpoint,
            m.fstype
        ));
    }
    let md = fs::metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if md.file_type().is_block_device() {
        if is_read_only_block(path)? {
            return Err(format!("{} is read-only", path.display()));
        }
    } else if cfg.real_dev_root() {
        return Err(format!("{} is not a block device", path.display()));
    }
    // Test dev-root: a regular file stands in for the device; the
    // BLKROGET check has nothing to query.
    Ok(())
}

/// Find the mount whose device is `device` (exact string match, as
/// `/proc/mounts` records it).
fn mount_for_device<'a>(mounts: &'a [Mount], device: &str) -> Option<&'a Mount> {
    mounts.iter().find(|m| m.device == device)
}

/// Locate a tool: `--tool-dir` first (test override), then `PATH`.
/// System tool directories searched after `PATH`. dracinit services
/// run with no `PATH` at all (PID 1 inherits the kernel's empty
/// environment and passes it on), so a tool lookup that only trusts
/// `PATH` fails at boot — the M6 QEMU run showed `zram.service`
/// failing because `mkswap` could not be found, while the same
/// command worked from an interactive shell whose `PATH` included
/// `/sbin`. A system tool must find its helpers in the standard
/// places regardless of the caller's environment.
const FALLBACK_TOOL_DIRS: &[&str] = &["/sbin", "/usr/sbin", "/bin", "/usr/bin"];

/// Search `dirs` in order for an executable file named `tool`.
fn find_tool_in<'a, I>(dirs: I, tool: &str) -> Option<PathBuf>
where
    I: Iterator<Item = &'a Path>,
{
    for dir in dirs {
        let p = dir.join(tool);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_tool(tool: &str, tool_dir: &Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = tool_dir {
        let p = dir.join(tool);
        if p.is_file() {
            return Ok(p);
        }
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let path_dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    let fallback_dirs: Vec<PathBuf> = FALLBACK_TOOL_DIRS.iter().map(PathBuf::from).collect();
    // PATH first (caller override), then the fixed system dirs;
    // skip a fallback dir already covered by PATH.
    let dirs = path_dirs
        .iter()
        .chain(fallback_dirs.iter().filter(|d| !path_dirs.contains(d)))
        .map(|d| d.as_path());
    find_tool_in(dirs, tool).ok_or_else(|| format!("tool not found: {tool}"))
}

/// Run a tool, capturing output. `ok_codes` are the exit codes that
/// count as success for this invocation. On failure the error carries
/// the tool's stderr (trimmed). Shared with the LUKS wrappers in
/// `luks.rs`.
pub(crate) fn run_tool(
    tool: &str,
    args: &[String],
    ok_codes: &[i32],
    cfg: &OpsConfig,
) -> Result<String, String> {
    run_tool_with_env(tool, args, ok_codes, cfg, &[])
}

/// `run_tool` with extra environment variables for the child
/// (e.g. `BLKID_FILE` for the blkid cache). The variables are
/// added to the inherited environment, not replacing it.
pub(crate) fn run_tool_with_env(
    tool: &str,
    args: &[String],
    ok_codes: &[i32],
    cfg: &OpsConfig,
    envs: &[(&str, &str)],
) -> Result<String, String> {
    let path = find_tool(tool, &cfg.tool_dir)?;
    let out = Command::new(&path)
        .args(args)
        .envs(envs.iter().copied())
        .output()
        .map_err(|e| format!("run {}: {e}", path.display()))?;
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if ok_codes.contains(&code) {
        Ok(stdout)
    } else {
        let tail: String = stderr
            .trim()
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        Err(format!(
            "{tool} exited {code}: {}",
            if tail.is_empty() {
                stdout.trim().to_string()
            } else {
                tail
            }
        ))
    }
}

/// The filesystem types the wrappers know how to make / check / grow.
fn known_fstype(t: &str) -> bool {
    matches!(t, "ext2" | "ext3" | "ext4" | "btrfs" | "vfat" | "xfs")
}

/// Detect a filesystem type with `blkid -o value -s TYPE <dev>`.
/// Empty output means "no recognised signature" — but blkid prints
/// nothing in TWO different situations, and they must not be
/// conflated:
///
/// * the device has no signature at all, or
/// * it has MORE THAN ONE signature — the safe probe refuses
///   ambiguous devices (util-linux `superblocks_safeprobe`: more than
///   one non-tolerant filesystem => AMBIGUOUS, no output, exit 2),
///   e.g. a stale ext4 superblock surviving under a live btrfs after
///   `mkfs.btrfs -f` (the M7 gate hit exactly this: `dracdisk resize`
///   on a mounted btrfs reported "no filesystem signature").
///
/// The two are told apart with `wipefs --no-act`, which lists every
/// signature. Ambiguity is refused, but with an actionable error
/// naming the signatures instead of the misleading "no signature".
/// `wipefs` missing => fall through to the old empty result.
fn detect_fstype(dev: &Path, cfg: &OpsConfig) -> Result<String, String> {
    let out = run_tool(
        "blkid",
        &[
            "-o".to_string(),
            "value".to_string(),
            "-s".to_string(),
            "TYPE".to_string(),
            dev.display().to_string(),
        ],
        &[0, 2],
        cfg,
    )?;
    let t = out.trim().to_string();
    if !t.is_empty() {
        return Ok(t);
    }
    let found = wipefs_types(dev, cfg).unwrap_or_default();
    if found.len() > 1 {
        return Err(format!(
            "multiple filesystem signatures on {} ({}); wipe stale signatures with `wipefs -a` or pass --type",
            dev.display(),
            found.join(", ")
        ));
    }
    Ok(String::new())
}

/// Signature types `wipefs --no-act` reports on `dev` (empty when
/// there are none). `wipefs` exits 1 with no output on a clean device.
fn wipefs_types(dev: &Path, cfg: &OpsConfig) -> Result<Vec<String>, String> {
    let out = run_tool(
        "wipefs",
        &["--no-act".to_string(), dev.display().to_string()],
        &[0, 1],
        cfg,
    )?;
    let mut types = Vec::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 3 && fields[0] != "DEVICE" {
            types.push(fields[2].to_string());
        }
    }
    Ok(types)
}

/// `dracdisk mkfs <type> <dev> [--label L] [--force]`
pub fn cmd_mkfs(
    fstype: &str,
    dev: &Path,
    label: Option<&str>,
    force: bool,
    cfg: &OpsConfig,
) -> Result<(), String> {
    if !known_fstype(fstype) {
        return Err(format!(
            "unknown filesystem type {fstype} (ext2/ext3/ext4/btrfs/vfat/xfs)"
        ));
    }
    if !force {
        return Err(format!(
            "mkfs {fstype} on {} needs --force (this destroys any data on the device)",
            dev.display()
        ));
    }
    guard_device(dev, cfg)?;
    let dev_s = dev.display().to_string();
    let (tool, args): (String, Vec<String>) = match fstype {
        "ext2" | "ext3" | "ext4" => {
            let mut a = vec![];
            if let Some(l) = label {
                a.push("-L".to_string());
                a.push(l.to_string());
            }
            a.push("-F".to_string());
            a.push(dev_s.clone());
            (format!("mkfs.{fstype}"), a)
        }
        "btrfs" => {
            let mut a = vec![];
            if let Some(l) = label {
                a.push("-L".to_string());
                a.push(l.to_string());
            }
            a.push("-f".to_string());
            a.push(dev_s.clone());
            ("mkfs.btrfs".to_string(), a)
        }
        "vfat" => {
            let mut a = vec![];
            if let Some(l) = label {
                a.push("-n".to_string());
                a.push(l.to_string());
            }
            // -I: allow formatting a whole-disk device (the guard has
            // already checked it is unmounted and under /dev).
            a.push("-I".to_string());
            a.push(dev_s.clone());
            ("mkfs.vfat".to_string(), a)
        }
        "xfs" => {
            let mut a = vec![];
            if let Some(l) = label {
                a.push("-L".to_string());
                a.push(l.to_string());
            }
            a.push("-f".to_string());
            a.push(dev_s.clone());
            ("mkfs.xfs".to_string(), a)
        }
        _ => unreachable!(),
    };
    // `mkfs.ext2/3/4` are symlinks to the same mke2fs binary; the tool
    // name above is the real staged name either way.
    let _ = run_tool(&tool, &args, &[0], cfg)?;
    println!("mkfs {fstype} on {}: done", dev.display());
    Ok(())
}

/// `dracdisk mount <dev> <dir> [--type T] [--options O]`
pub fn cmd_mount(
    dev: &Path,
    dir: &Path,
    fstype: Option<&str>,
    options: Option<&str>,
    cfg: &OpsConfig,
) -> Result<(), String> {
    check_device_path(dev, &cfg.dev_root)?;
    let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
    if let Some(m) = mount_for_device(&mounts, &dev.display().to_string()) {
        return Err(format!(
            "{} is already mounted on {}",
            dev.display(),
            m.mountpoint
        ));
    }
    let md = fs::metadata(dir).map_err(|e| format!("mountpoint {}: {e}", dir.display()))?;
    if !md.is_dir() {
        return Err(format!("mountpoint {} is not a directory", dir.display()));
    }
    if mounts.iter().any(|m| Path::new(&m.mountpoint) == dir) {
        return Err(format!("{} is already a mountpoint", dir.display()));
    }
    let mut args: Vec<String> = vec![];
    if let Some(t) = fstype {
        args.push("-t".to_string());
        args.push(t.to_string());
    }
    if let Some(o) = options {
        args.push("-o".to_string());
        args.push(o.to_string());
    }
    args.push(dev.display().to_string());
    args.push(dir.display().to_string());
    let _ = run_tool("mount", &args, &[0], cfg)?;
    println!("mounted {} on {}", dev.display(), dir.display());
    Ok(())
}

/// `dracdisk umount <dev|dir>`
pub fn cmd_umount(target: &str, cfg: &OpsConfig) -> Result<(), String> {
    let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
    let is_dev = Path::new(target).starts_with(&cfg.dev_root);
    let found = if is_dev {
        mount_for_device(&mounts, target).is_some()
    } else {
        mounts
            .iter()
            .any(|m| Path::new(&m.mountpoint) == Path::new(target))
    };
    if !found {
        return Err(format!("{target} is not mounted"));
    }
    let _ = run_tool("umount", &[target.to_string()], &[0], cfg)?;
    println!("unmounted {target}");
    Ok(())
}

/// `mkswap` on a partition (Phase 9 M2: the installer's swap
/// partition). Same destructive guard as `mkfs`; the caller
/// (the installer) does not `swapon` — the installed system
/// activates swap from its fstab at boot.
pub fn cmd_mkswap(dev: &Path, label: Option<&str>, cfg: &OpsConfig) -> Result<(), String> {
    guard_device(dev, cfg)?;
    let mut args: Vec<String> = Vec::new();
    if let Some(l) = label {
        args.push("-L".to_string());
        args.push(l.to_string());
    }
    args.push(dev.display().to_string());
    let _ = run_tool("mkswap", &args, &[0], cfg)?;
    // Self-check: the device must now report a swap signature.
    let got = run_tool(
        "blkid",
        &[
            "-o".to_string(),
            "value".to_string(),
            "-s".to_string(),
            "TYPE".to_string(),
            dev.display().to_string(),
        ],
        &[0],
        cfg,
    )?;
    if got.trim() != "swap" {
        return Err(format!(
            "mkswap on {} finished but blkid reports type {:?}, not swap",
            dev.display(),
            got.trim()
        ));
    }
    println!("mkswap on {}: done", dev.display());
    Ok(())
}

/// Filesystem UUID of `dev` from `blkid` (`None` when the device
/// has no UUID — e.g. a swap partition before `mkswap`, or an
/// unformatted partition). `blkid` exit 2 means "no such tag".
pub fn blkid_uuid(dev: &Path, cfg: &OpsConfig) -> Result<Option<String>, String> {
    let out = run_tool(
        "blkid",
        &[
            "-s".to_string(),
            "UUID".to_string(),
            "-o".to_string(),
            "value".to_string(),
            dev.display().to_string(),
        ],
        &[0, 2],
        cfg,
    )?;
    let uuid = out.trim().to_string();
    Ok(if uuid.is_empty() { None } else { Some(uuid) })
}

/// Populate a blkid cache file by probing `devices` as root.
///
/// WHY THIS EXISTS (Phase 9 M5 verify runs 11–12): block devices are
/// 0660 root-only by design (`dracdev::node_mode` — the secure
/// default for disks), and the installed system has no `disk`
/// group, so an unprivileged `blkid -t UUID=… -o device` cannot
/// open any block device and prints nothing. That is standard
/// Unix — and on a real Linux it still resolves UUIDs, because
/// `blkid` consults the world-readable cache a root-populated
/// run keeps filled (proven with the shipped util-linux 2.42.4:
/// a cache entry written by root resolves the UUID for uid 1000
/// with the device itself 0600). The installed root carries no
/// such cache — nothing ever ran blkid as root on it — so the
/// installer writes it: the target root is mounted read-write
/// during the install.
///
/// WHERE (run 12 corrected run 11): the cache does NOT live at
/// `<target>/run/blkid/blkid.tab` — dracinit mounts a tmpfs over
/// `/run` at every PID 1 start (initramfs AND after the root
/// switch), so anything the installer leaves under `/run` is
/// hidden at boot; that is why run 12 failed the same check
/// although the live phase proved the file was written. The
/// persistent location is `<target>/etc/blkid.tab`, and the
/// installer also writes `<target>/etc/blkid.conf` with
/// `CACHE_FILE=/etc/blkid.tab`: blkid's default cache path is
/// `/run/blkid/blkid.tab` and `/etc/blkid.tab` is never
/// consulted unless the config says so (proven: with the conf
/// the uid-1001 lookup prints the device and the default cache
/// stays absent; without the conf it prints nothing, rc 2).
/// This function takes the path as an argument and stays
/// location-agnostic; the caller owns the location + config.
///
/// One `blkid` call probes every device (exit 2 for a device
/// with no signature is allowed, as in `blkid_uuid`). The cache
/// file is forced to 0644 so the unprivileged lookup can read
/// it. The caller must verify the entry it needs is actually in
/// the file — a silent empty cache is worse than a loud failure.
///
/// CAVEAT: a cache entry is only as good as its device number.
/// Virtio partition nodes (`/dev/vda2`, major 253) are stable
/// across boots in the same VM, but a device-mapper node
/// (`/dev/mapper/dracos-root`) gets a fresh number on every boot,
/// so a LUKS root's filesystem-UUID entry goes stale and will
/// not resolve until something re-probes it as root. The raw
/// (LUKS) UUID entry stays valid. Recorded as debt, not a gate
/// failure: M5 installs unencrypted ext4.
pub fn populate_blkid_cache(
    devices: &[&Path],
    cache_file: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    if let Some(parent) = cache_file.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("blkid cache: create {}: {e}", parent.display()))?;
    }
    let args: Vec<String> = devices.iter().map(|d| d.display().to_string()).collect();
    let cache_arg = cache_file.display().to_string();
    run_tool_with_env(
        "blkid",
        &args,
        &[0, 2],
        cfg,
        &[("BLKID_FILE", cache_arg.as_str())],
    )?;
    if !cache_file.is_file() {
        return Err(format!(
            "blkid cache: blkid wrote no cache file at {}",
            cache_file.display()
        ));
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(cache_file, fs::Permissions::from_mode(0o644))
        .map_err(|e| format!("blkid cache: chmod {}: {e}", cache_file.display()))?;
    Ok(())
}

/// Ask the kernel to re-read a disk's partition table after the
/// installer rewrote it: `partprobe` first, `blockdev --rereadpt`
/// as the fallback. Fails when neither tool can do it — the
/// installer must not format partitions the kernel cannot see.
pub fn reread_partition_table(dev: &Path, cfg: &OpsConfig) -> Result<(), String> {
    let dev_s = dev.display().to_string();
    if run_tool("partprobe", &[dev_s.clone()], &[0], cfg).is_ok() {
        return Ok(());
    }
    run_tool(
        "blockdev",
        &["--rereadpt".to_string(), dev_s],
        &[0],
        cfg,
    )
    .map(|_| ())
    .map_err(|e| format!("partition table re-read failed (partprobe and blockdev --rereadpt both failed; last error: {e})"))
}

/// `dracdisk fsck <dev> [--type T] [--repair]`
pub fn cmd_fsck(
    dev: &Path,
    fstype_opt: Option<&str>,
    repair: bool,
    cfg: &OpsConfig,
) -> Result<(), String> {
    check_device_path(dev, &cfg.dev_root)?;
    let fstype = match fstype_opt {
        Some(t) => t.to_string(),
        None => detect_fstype(dev, cfg)?,
    };
    if fstype.is_empty() {
        return Err(format!(
            "no filesystem signature on {}; pass --type",
            dev.display()
        ));
    }
    if !known_fstype(&fstype) {
        return Err(format!("fsck: unsupported filesystem type {fstype}"));
    }
    let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
    let mounted = mount_for_device(&mounts, &dev.display().to_string());
    if let Some(m) = mounted {
        // Read-only checks may run on a mounted fs; repairs may not.
        // xfs_repair refuses mounted devices itself, so it is always
        // guarded here.
        if repair || fstype == "xfs" {
            return Err(format!(
                "{} is mounted on {}; unmount it first",
                dev.display(),
                m.mountpoint
            ));
        }
    }
    let dev_s = dev.display().to_string();
    let (tool, args, ok): (&str, Vec<String>, &[i32]) = match fstype.as_str() {
        "ext2" | "ext3" | "ext4" => {
            // -n: read-only check; -fy: repair non-interactively.
            // e2fsck exits 1 when it corrected errors.
            let a = if repair {
                vec!["-fy".to_string(), dev_s]
            } else {
                vec!["-n".to_string(), dev_s]
            };
            ("e2fsck", a, if repair { &[0, 1][..] } else { &[0][..] })
        }
        "vfat" => {
            let a = if repair {
                vec!["-a".to_string(), dev_s]
            } else {
                vec!["-n".to_string(), dev_s]
            };
            ("fsck.vfat", a, &[0][..])
        }
        "btrfs" => {
            let mut a = vec!["check".to_string()];
            if repair {
                a.push("--repair".to_string());
            }
            a.push(dev_s);
            ("btrfs", a, &[0][..])
        }
        "xfs" => {
            let mut a = vec![];
            if !repair {
                a.push("-n".to_string());
            }
            a.push(dev_s);
            ("xfs_repair", a, &[0][..])
        }
        _ => unreachable!(),
    };
    let _ = run_tool(tool, &args, ok, cfg)?;
    println!(
        "fsck {} on {}: {}",
        fstype,
        dev.display(),
        if repair {
            "checked and repaired"
        } else {
            "clean"
        }
    );
    Ok(())
}

/// `dracdisk resize <dev> [--type T] [--size N]`
///
/// ext4 grows offline (`resize2fs`); btrfs/xfs grow online, so the
/// filesystem must be mounted and the mountpoint is resolved from
/// `/proc/mounts`. `--size` is blocks for resize2fs/xfs_growfs `-D`,
/// and a btrfs size (`max`, `+10G`, …).
pub fn cmd_resize(
    dev: &Path,
    fstype_opt: Option<&str>,
    size: Option<&str>,
    cfg: &OpsConfig,
) -> Result<(), String> {
    check_device_path(dev, &cfg.dev_root)?;
    let fstype = match fstype_opt {
        Some(t) => t.to_string(),
        None => detect_fstype(dev, cfg)?,
    };
    if fstype.is_empty() {
        return Err(format!(
            "no filesystem signature on {}; pass --type",
            dev.display()
        ));
    }
    let dev_s = dev.display().to_string();
    match fstype.as_str() {
        "ext2" | "ext3" | "ext4" => {
            guard_device(dev, cfg)?;
            let mut args = vec![dev_s];
            if let Some(s) = size {
                args.push(s.to_string());
            }
            let _ = run_tool("resize2fs", &args, &[0], cfg)?;
            println!("resized {} on {}", fstype, dev.display());
            Ok(())
        }
        "btrfs" => {
            let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
            let m = mount_for_device(&mounts, &dev_s).ok_or_else(|| {
                format!("btrfs resize needs {} mounted (online grow)", dev.display())
            })?;
            let target = size.unwrap_or("max").to_string();
            let _ = run_tool(
                "btrfs",
                &[
                    "filesystem".to_string(),
                    "resize".to_string(),
                    target,
                    m.mountpoint.clone(),
                ],
                &[0],
                cfg,
            )?;
            println!("resized btrfs on {} ({})", dev.display(), m.mountpoint);
            Ok(())
        }
        "xfs" => {
            let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
            let m = mount_for_device(&mounts, &dev_s).ok_or_else(|| {
                format!("xfs resize needs {} mounted (online grow)", dev.display())
            })?;
            let mut args: Vec<String> = vec![];
            if let Some(s) = size {
                args.push("-D".to_string());
                args.push(s.to_string());
            }
            args.push(m.mountpoint.clone());
            let _ = run_tool("xfs_growfs", &args, &[0], cfg)?;
            println!("resized xfs on {} ({})", dev.display(), m.mountpoint);
            Ok(())
        }
        other => Err(format!("resize: unsupported filesystem type {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg(proc_text: &str) -> (OpsConfig, TempfileDirGuard) {
        // Fabricated /proc + /dev trees under /tmp (never the real ones).
        // A process-wide counter makes each test's tree unique: cargo
        // runs the tests in parallel threads of one process.
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("dracdisk-ops-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("proc")).unwrap();
        fs::create_dir_all(base.join("dev")).unwrap();
        fs::write(base.join("proc/mounts"), proc_text).unwrap();
        let cfg = OpsConfig::new(base.join("proc"), base.join("dev"), None);
        (cfg, TempfileDirGuard(base))
    }

    /// RAII cleanup for the scratch tree.
    struct TempfileDirGuard(PathBuf);
    impl Drop for TempfileDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn guard_rejects_outside_dev_root() {
        let (cfg, _g) = test_cfg("");
        let err = guard_device(Path::new("/tmp/evil.img"), &cfg).unwrap_err();
        assert!(err.contains("outside"), "{err}");
    }

    #[test]
    fn guard_rejects_dotdot_escape() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("..").join("etc/passwd");
        let err = guard_device(&dev, &cfg).unwrap_err();
        assert!(err.contains(".."), "{err}");
    }

    #[test]
    fn guard_rejects_relative_path() {
        let (cfg, _g) = test_cfg("");
        let err = guard_device(Path::new("vda"), &cfg).unwrap_err();
        assert!(err.contains("absolute"), "{err}");
    }

    #[test]
    fn guard_rejects_mounted_device() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("vda");
        fs::write(&dev, b"").unwrap();
        // The fabricated mounts file must name the fabricated device.
        fs::write(
            cfg.proc_root.join("mounts"),
            format!("{} /mnt ext4 rw 0 0\n", dev.display()),
        )
        .unwrap();
        let err = guard_device(&dev, &cfg).unwrap_err();
        assert!(err.contains("mounted on /mnt"), "{err}");
    }

    #[test]
    fn guard_accepts_unmounted_regular_file_under_test_dev_root() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("vda");
        fs::write(&dev, b"").unwrap();
        guard_device(&dev, &cfg).unwrap();
    }

    #[test]
    fn guard_rejects_non_block_under_real_dev_root() {
        let cfg = OpsConfig::new(PathBuf::from("/proc"), PathBuf::from("/dev"), None);
        // /dev/null exists on every host but is a character device.
        let err = guard_device(Path::new("/dev/null"), &cfg).unwrap_err();
        assert!(err.contains("not a block device"), "{err}");
    }

    #[test]
    fn mount_for_device_finds_exact_match() {
        let mounts = vec![
            Mount {
                device: "/dev/vda".to_string(),
                mountpoint: "/mnt".to_string(),
                fstype: "ext4".to_string(),
                options: "rw".to_string(),
            },
            Mount {
                device: "/dev/vda1".to_string(),
                mountpoint: "/boot".to_string(),
                fstype: "ext4".to_string(),
                options: "rw".to_string(),
            },
        ];
        assert_eq!(
            mount_for_device(&mounts, "/dev/vda").unwrap().mountpoint,
            "/mnt"
        );
        assert!(mount_for_device(&mounts, "/dev/vda2").is_none());
    }

    #[test]
    fn mkfs_requires_force() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("vda");
        fs::write(&dev, b"").unwrap();
        let err = cmd_mkfs("ext4", &dev, None, false, &cfg).unwrap_err();
        assert!(err.contains("--force"), "{err}");
    }

    #[test]
    fn mkfs_rejects_unknown_type() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("vda");
        let err = cmd_mkfs("zfs", &dev, None, true, &cfg).unwrap_err();
        assert!(err.contains("unknown filesystem"), "{err}");
    }

    #[test]
    fn fsck_rejects_repair_on_mounted() {
        let (cfg, _g) = test_cfg("");
        let dev = cfg.dev_root.join("vda");
        fs::write(&dev, b"").unwrap();
        fs::write(
            cfg.proc_root.join("mounts"),
            format!("{} /mnt ext4 rw 0 0\n", dev.display()),
        )
        .unwrap();
        let err = cmd_fsck(&dev, Some("ext4"), true, &cfg).unwrap_err();
        assert!(err.contains("mounted on /mnt"), "{err}");
    }

    #[test]
    fn umount_rejects_not_mounted() {
        let (cfg, _g) = test_cfg("");
        let err = cmd_umount("/dev/vda", &cfg).unwrap_err();
        assert!(err.contains("not mounted"), "{err}");
    }

    #[test]
    fn check_device_path_allows_dev_root_itself() {
        // /dev itself is under /dev; the block-device check (not this
        // function) rejects it as not a block device in the guest.
        check_device_path(Path::new("/dev"), Path::new("/dev")).unwrap();
    }

    #[test]
    fn find_tool_searches_given_dirs_in_order() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!(
            "dracdisk-find-tool-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let first = base.join("first");
        let second = base.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(second.join("mkswap"), b"#!/bin/sh\n").unwrap();
        // Found in the second dir; nothing in the first.
        let found = find_tool_in([first.as_path(), second.as_path()].into_iter(), "mkswap")
            .expect("mkswap must be found in the second dir");
        assert_eq!(found, second.join("mkswap"));
        // Absent everywhere.
        assert!(find_tool_in([first.as_path()].into_iter(), "mkswap").is_none());
        // First dir wins when both hold the tool.
        fs::write(first.join("mkswap"), b"#!/bin/sh\n").unwrap();
        let found = find_tool_in([first.as_path(), second.as_path()].into_iter(), "mkswap")
            .expect("mkswap must be found in the first dir");
        assert_eq!(found, first.join("mkswap"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fallback_tool_dirs_are_the_fhs_system_dirs() {
        // The boot-time fix: services run with no PATH, so these are
        // what find_tool falls back to.
        assert_eq!(
            FALLBACK_TOOL_DIRS,
            ["/sbin", "/usr/sbin", "/bin", "/usr/bin"]
        );
    }

    /// A fake `blkid` for the cache tests: appends one cache line
    /// per device arg to `$BLKID_FILE`, UUID derived from the
    /// device basename so the test can predict the entries.
    fn fake_blkid_tools(exit_code: i32) -> (PathBuf, TempfileDirGuard) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("dracdisk-blkid-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let tools = base.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let script: String = if exit_code == 0 {
            "#!/bin/sh\nfor dev in \"$@\"; do printf '<device DEVNO=\"0x0803\" TIME=\"1700000000.000000\" UUID=\"TEST-UUID-%s\" TYPE=\"ext4\">%s</device>\\n' \"$(basename \"$dev\")\" \"$dev\" >> \"$BLKID_FILE\"; done\nexit 0\n"
                .to_string()
        } else {
            // A blkid that finds nothing (exit 2) or fails hard
            // (any other non-zero exit) writes no cache file.
            format!("#!/bin/sh\nexit {exit_code}\n")
        };
        fs::write(tools.join("blkid"), script).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tools.join("blkid"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        (base.clone(), TempfileDirGuard(base))
    }

    #[test]
    fn populate_blkid_cache_writes_world_readable_cache() {
        use std::os::unix::fs::PermissionsExt;
        let (base, _g) = fake_blkid_tools(0);
        let tools = base.join("tools");
        let cfg = OpsConfig::new(base.join("proc"), base.join("dev"), Some(tools));
        // Parent dir does not exist yet: populate must create it.
        let cache = base.join("run/blkid/blkid.tab");
        populate_blkid_cache(
            &[Path::new("/dev/vda2"), Path::new("/dev/vda1")],
            &cache,
            &cfg,
        )
        .expect("cache population must succeed");
        let text = fs::read_to_string(&cache).unwrap();
        assert!(
            text.contains("UUID=\"TEST-UUID-vda2\""),
            "root entry missing: {text}"
        );
        assert!(
            text.contains("UUID=\"TEST-UUID-vda1\""),
            "second entry missing: {text}"
        );
        assert!(text.contains(">/dev/vda2</device>"), "{text}");
        // The whole point: an unprivileged blkid must be able to
        // read the file the installer leaves behind.
        let mode = fs::metadata(&cache).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "cache must be world-readable");
    }

    #[test]
    fn populate_blkid_cache_propagates_a_hard_blkid_failure() {
        // A blkid that fails outright (exit 1) must fail the
        // population with the tool's own error, not silently
        // produce an empty cache. (A missing blkid is covered by
        // find_tool's own tests — `find_tool` falls back to PATH,
        // so a host blkid would be found here.)
        let (base, _g) = fake_blkid_tools(1);
        let tools = base.join("tools");
        let cfg = OpsConfig::new(base.join("proc"), base.join("dev"), Some(tools));
        let cache = base.join("run/blkid/blkid.tab");
        let err = populate_blkid_cache(&[Path::new("/dev/vda2")], &cache, &cfg).unwrap_err();
        assert!(err.contains("blkid exited 1"), "{err}");
    }

    #[test]
    fn populate_blkid_cache_errors_when_nothing_was_cached() {
        // blkid exit 2 (no signature on any device) writes no
        // cache file: that is a loud failure, not a silent empty
        // cache — the caller verifies the entry it needs anyway,
        // but a missing file must never pass as success.
        let (base, _g) = fake_blkid_tools(2);
        let tools = base.join("tools");
        let cfg = OpsConfig::new(base.join("proc"), base.join("dev"), Some(tools));
        let cache = base.join("run/blkid/blkid.tab");
        let err = populate_blkid_cache(&[Path::new("/dev/vda2")], &cache, &cfg).unwrap_err();
        assert!(err.contains("wrote no cache file"), "{err}");
    }
}
