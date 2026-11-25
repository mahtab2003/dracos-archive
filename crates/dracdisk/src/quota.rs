//! Disk quotas (Phase 4, M6): ext4 quotas via `quotactl(2)` FFI.
//!
//! The kernel semantics here were verified against the 6.18 source this
//! milestone ships (`fs/quota/quota.c`, `fs/ext4/super.c`), not assumed:
//!
//! * `quotactl` takes a `QCMD(cmd, type)` value — `(cmd << 8) | type` —
//!   with `Q_QUOTAON 0x800002`, `Q_QUOTAOFF 0x800003`, `Q_GETQUOTA
//!   0x800007`, `Q_SETQUOTA 0x800008` (from `linux/quota.h`).
//! * `Q_GETQUOTA`/`Q_SETQUOTA` copy a `struct if_dqblk` (8×u64 + u32
//!   `valid`, 72 bytes) — the same layout as glibc's `struct dqblk`.
//!   Block limits are in 1 KiB units (`QIF_DQBLKSIZE_BITS 10`).
//! * The on/off probe is `Q_GETINFO` **plus** the `usrquota`/`grpquota`
//!   mount option — but `Q_GETINFO` alone cannot show "off" for the
//!   hidden-inode store, and the previous milestone's fix (commit
//!   729cb6d) was wrong on this point. The M6 QEMU run proved it: after
//!   `Q_QUOTAOFF` (limits demonstrably off — a 3 MiB write past the
//!   2 MiB hard limit succeeded) the report still printed "user quotas:
//!   on". The reason is in the kernel source: `dquot_get_state`
//!   (`fs/quota/dquot.c`) sets `QCI_ACCT_ENABLED` for every type whose
//!   quota file is *loaded*, and `sb_has_quota_active`
//!   (`include/linux/quotaops.h:160`) is `loaded && !suspended` — it
//!   does not test the enabled flags. `Q_QUOTAOFF` (`ext4_quota_off` →
//!   `dquot_quota_off` → `dquot_disable(USAGE|LIMITS)`) clears the
//!   enabled flags but the hidden inode stays loaded, so `Q_GETINFO`
//!   keeps succeeding. `Q_GETQUOTA` is no better (it reads the stored
//!   record) and `QCI_LIMITS_ENFORCED` is not exposed in `struct
//!   if_dqinfo`. So the observable off state is the mount option:
//!   `quota off` removes the type's option (plain remount) after
//!   `Q_QUOTAOFF`, and the probe is option-present *and* `Q_GETINFO`
//!   succeeds. For the external-file store the file is unloaded by
//!   `Q_QUOTAOFF`, so `Q_GETINFO` fails there anyway — the option
//!   removal keeps both paths uniform.
//! * For ext4 with the `QUOTA` feature (`mkfs.ext4 -O quota`, hidden
//!   quota inodes 3/4), quotas are enabled at mount time when the
//!   `usrquota`/`grpquota` mount option is given (`ext4_enable_quotas`);
//!   `Q_QUOTAON` itself is only for *external* quota files — it
//!   requires the mount option (`test_opt(sb, QUOTA)`) and a file path
//!   on the filesystem root. **The file must contain a valid VFS-v2
//!   header** (`struct v2_disk_dqheader`, 8 bytes: LE magic + LE
//!   version) — an empty file is NOT valid, despite what this doc
//!   claimed before: the M6 QEMU run showed the kernel failing
//!   `Q_QUOTAON` with `v2_read_header: Failed header read: expected=8
//!   got=0` on the empty files `quota on` created. The format id
//!   passed to `Q_QUOTAON` is `QFMT_VFS_V1` (4), and the kernel reads
//!   the file with the v2 reader for that id (the format table in
//!   `include/linux/quota.h` maps `QFMT_VFS_V1` to the v2 on-disk
//!   format; the QEMU run's `v2_read_header` error proves it). Magics
//!   and max versions are `V2_INITQMAGICS` / `V2_INITQVERSIONS` in
//!   `fs/quota/quotaio_v2.h`: user `0xd9c01f11`, group `0xd9c01927`,
//!   version ≤ 1 — new files carry version 0, as `quotacheck -c`
//!   writes them.
//! * After `Q_QUOTAOFF`, the hidden-inode store can only be re-enabled
//!   by a remount: `ext4_remount` calls `ext4_enable_quotas` only on a
//!   read-only → read-write transition (`enable_quota = 1` at
//!   `super.c:6720`). A plain read-write remount adding `usrquota`
//!   does NOT enable quotas. So `quota on` re-enables via a
//!   read-only → read-write remount cycle, and falls back to the
//!   external-file `Q_QUOTAON` path for filesystems without the
//!   `QUOTA` feature.
//! * Enforcement is per type: `usrquota` gates user limits,
//!   `grpquota` gates group limits. The probe therefore checks both
//!   `Q_GETINFO` success *and* the mount option — and `quota off`
//!   removes the option, because `Q_GETINFO` alone cannot show "off"
//!   for the hidden-inode store (see above).
//!
//! Commands: `quota on|off|set|report <dev> ...`. Only ext4 is
//! supported in this milestone (XFS quotas use the `Q_XQUOTAON`
//! family and are out of scope). Everything here runs through
//! `quotactl(2)` — no quota-tools package is built.

use crate::mounts::{read_mounts, Mount};
use crate::ops::OpsConfig;
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

mod ffi {
    use super::*;
    extern "C" {
        // glibc: int quotactl(int cmd, const char *special, int id,
        // caddr_t addr). The kernel takes `unsigned int cmd`; the
        // QCMD-encoded value has bit 31 set, so it is passed as u32.
        pub fn quotactl(cmd: c_uint, special: *const c_char, id: c_int, addr: *mut c_void)
            -> c_int;
        // int mount(const char *source, const char *target,
        //           const char *filesystemtype, unsigned long mountflags,
        //           const void *data);
        pub fn mount(
            source: *const c_char,
            target: *const c_char,
            filesystemtype: *const c_char,
            mountflags: c_ulong,
            data: *const c_void,
        ) -> c_int;
    }
}

/// `QCMD` encoding: `(cmd << SUBCMDSHIFT) | type` (`linux/quota.h`).
const SUBCMDSHIFT: u32 = 8;
const Q_SYNC: u32 = 0x800001;
const Q_QUOTAON: u32 = 0x800002;
const Q_QUOTAOFF: u32 = 0x800003;
const Q_SETINFO: u32 = 0x800005;
const Q_GETINFO: u32 = 0x800006;
const Q_GETQUOTA: u32 = 0x800007;
const Q_SETQUOTA: u32 = 0x800008;

/// `QFMT_VFS_V1` — the on-disk format ext4 uses (`linux/quota.h`).
const QFMT_VFS_V1: u32 = 4;

/// Quota types (`linux/quota.h`).
const USRQUOTA: u32 = 0;
const GRPQUOTA: u32 = 1;

/// `QIF_*` valid bits for `struct if_dqblk` (`linux/quota.h`).
const QIF_BLIMITS: u32 = 1 << 0;
#[allow(dead_code)] // UAPI set; only BLIMITS/ILIMITS are set by `quota set`.
const QIF_SPACE: u32 = 1 << 1;
const QIF_ILIMITS: u32 = 1 << 2;
#[allow(dead_code)] // UAPI set; see QIF_SPACE.
const QIF_INODES: u32 = 1 << 3;
#[allow(dead_code)] // UAPI set; see QIF_SPACE.
const QIF_BTIME: u32 = 1 << 4;
#[allow(dead_code)] // UAPI set; see QIF_SPACE.
const QIF_ITIME: u32 = 1 << 5;

/// `MS_RDONLY` / `MS_REMOUNT` (`linux/fs.h`).
const MS_RDONLY: c_ulong = 1;
const MS_REMOUNT: c_ulong = 32;

fn qcmd(cmd: u32, qtype: u32) -> c_uint {
    ((cmd << SUBCMDSHIFT) | (qtype & 0xff)) as c_uint
}

/// `struct if_dqblk` (`include/uapi/linux/quota.h`): the exact layout
/// `Q_GETQUOTA`/`Q_SETQUOTA` copy to/from userspace. 8×u64 + u32 =
/// 72 bytes with tail padding.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct DqBlk {
    pub dqb_bhardlimit: u64,
    pub dqb_bsoftlimit: u64,
    pub dqb_curspace: u64,
    pub dqb_ihardlimit: u64,
    pub dqb_isoftlimit: u64,
    pub dqb_curinodes: u64,
    pub dqb_btime: u64,
    pub dqb_itime: u64,
    pub dqb_valid: u32,
}

/// `struct if_dqinfo` (`include/uapi/linux/quota.h`): 2×u64 + 2×u32
/// = 24 bytes. Used by `Q_GETINFO` (grace times, flags).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct DqInfo {
    pub dqi_bgrace: u64,
    pub dqi_igrace: u64,
    pub dqi_flags: u32,
    pub dqi_valid: u32,
}

/// Which quota type a command addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaType {
    User,
    Group,
}

impl QuotaType {
    fn code(self) -> u32 {
        match self {
            QuotaType::User => USRQUOTA,
            QuotaType::Group => GRPQUOTA,
        }
    }

    /// The mount option that gates enforcement for this type.
    fn mount_option(self) -> &'static str {
        match self {
            QuotaType::User => "usrquota",
            QuotaType::Group => "grpquota",
        }
    }

    /// The external quota-file name for this type (filesystem root).
    fn quota_file_name(self) -> &'static str {
        match self {
            QuotaType::User => "aquota.user",
            QuotaType::Group => "aquota.group",
        }
    }

    fn label(self) -> &'static str {
        match self {
            QuotaType::User => "user",
            QuotaType::Group => "group",
        }
    }
}

pub fn parse_quota_type(s: &str) -> Result<QuotaType, String> {
    match s {
        "user" | "usr" | "u" => Ok(QuotaType::User),
        "group" | "grp" | "g" => Ok(QuotaType::Group),
        other => Err(format!("unknown quota type {other} (user|group)")),
    }
}

/// Parse the type list for `quota on/off`: `--type user|group`, or
/// both when the option is absent.
pub fn parse_quota_types(opt: Option<&str>) -> Result<Vec<QuotaType>, String> {
    match opt {
        Some(t) => Ok(vec![parse_quota_type(t)?]),
        None => Ok(vec![QuotaType::User, QuotaType::Group]),
    }
}

/// Raw `quotactl` call. Returns the errno on failure.
fn quotactl_raw(cmd: c_uint, special: &Path, id: u32, addr: *mut c_void) -> Result<(), i32> {
    let cpath = CString::new(special.as_os_str().as_bytes()).map_err(|_| -22 /* EINVAL */)?;
    let rc = unsafe { ffi::quotactl(cmd, cpath.as_ptr(), id as c_int, addr) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1))
    }
}

/// `Q_GETQUOTA` for `id`: fills `blk` on success.
fn get_quota(dev: &Path, qtype: QuotaType, id: u32) -> Result<DqBlk, i32> {
    let mut blk = DqBlk::default();
    quotactl_raw(
        qcmd(Q_GETQUOTA, qtype.code()),
        dev,
        id,
        &mut blk as *mut DqBlk as *mut c_void,
    )?;
    Ok(blk)
}

/// Find the mount for `dev` (exact device match in `/proc/mounts`).
fn mount_for(dev: &Path, cfg: &OpsConfig) -> Result<Mount, String> {
    let mounts = read_mounts(&cfg.proc_root).unwrap_or_default();
    let dev_s = dev.display().to_string();
    mounts
        .into_iter()
        .find(|m| m.device == dev_s)
        .ok_or_else(|| {
            format!(
                "{} is not mounted (quota needs a mounted filesystem)",
                dev_s
            )
        })
}

/// Does the mount's option list contain `opt` (comma-separated)?
fn mount_has_option(mount: &Mount, opt: &str) -> bool {
    mount.options.split(',').any(|o| o == opt)
}

/// Quotas are enforced for `qtype` when accounting is active
/// (`Q_GETINFO` succeeds — it returns `ESRCH` when accounting is off)
/// *and* the mount option is present (usage tracking alone is not
/// enforcement — see the module docs). `Q_GETQUOTA` is NOT a probe:
/// it reads the stored record and succeeds even after `Q_QUOTAOFF`.
fn quota_is_on(dev: &Path, qtype: QuotaType, mount: &Mount) -> bool {
    mount_has_option(mount, qtype.mount_option()) && get_info(dev, qtype).is_ok()
}

/// Resolve a user/group name or numeric id against the passwd/group
/// file under `etc_root` (`/` in the guest). Returns the numeric id.
pub fn resolve_id(name_or_id: &str, qtype: QuotaType, etc_root: &Path) -> Result<u32, String> {
    if let Ok(n) = name_or_id.parse::<u32>() {
        return Ok(n);
    }
    let (file, field) = match qtype {
        QuotaType::User => ("passwd", 2),
        QuotaType::Group => ("group", 2),
    };
    let path = etc_root.join("etc").join(file);
    let text = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() > field && parts[0] == name_or_id {
            return parts[field]
                .parse::<u32>()
                .map_err(|_| format!("bad id in {}: {line}", path.display()));
        }
    }
    Err(format!(
        "no such {} {name_or_id} in {}",
        qtype.label(),
        path.display()
    ))
}

/// `mount(2)` remount of `dev` on `mp` with `flags` and `data`
/// (the option string; `None` keeps the current options).
fn remount(dev: &Path, mp: &str, flags: c_ulong, data: Option<&str>) -> Result<(), String> {
    let cdev = CString::new(dev.as_os_str().as_bytes())
        .map_err(|_| format!("invalid device path {}", dev.display()))?;
    let cmp = CString::new(mp).map_err(|_| format!("invalid mountpoint {mp}"))?;
    let cdata = data.map(|d| CString::new(d).map_err(|_| format!("invalid mount data {d}")));
    let cdata = match cdata {
        Some(Ok(c)) => Some(c),
        Some(Err(e)) => return Err(e),
        None => None,
    };
    let rc = unsafe {
        ffi::mount(
            cdev.as_ptr(),
            cmp.as_ptr(),
            std::ptr::null(),
            flags,
            cdata
                .as_ref()
                .map(|c| c.as_ptr() as *const c_void)
                .unwrap_or(std::ptr::null()),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!(
            "remount {} on {mp} failed: {}",
            dev.display(),
            std::io::Error::last_os_error()
        ))
    }
}

/// `dracdisk quota on <dev> [--type user|group]`
///
/// 1. Already on (probe)? Done — idempotent.
/// 2. Ensure the mount option is set (plain remount adds it).
/// 3. Read-only → read-write remount cycle: the only way to
///    re-enable the hidden-inode store after a `quota off`
///    (`ext4_remount` calls `ext4_enable_quotas` only on that
///    transition).
/// 4. External-file `Q_QUOTAON` fallback for filesystems without the
///    `QUOTA` feature.
pub fn cmd_quota_on(dev: &Path, qtypes: &[QuotaType], cfg: &OpsConfig) -> Result<(), String> {
    let mount = mount_for(dev, cfg)?;
    if mount.fstype != "ext4" {
        return Err(format!(
            "quota on: unsupported filesystem {} (ext4 only in this milestone)",
            mount.fstype
        ));
    }
    let mut done = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for &qt in qtypes {
        if quota_is_on(dev, qt, &mount) {
            println!("{} quotas on {}: already on", qt.label(), dev.display());
            done.push(qt);
            continue;
        }
        // Step 2: the mount option must be set (it gates both the
        // hidden-inode enable and the external-file Q_QUOTAON).
        let mut mount = mount.clone();
        if !mount_has_option(&mount, qt.mount_option()) {
            let mut opts: Vec<&str> = mount.options.split(',').collect();
            opts.push(qt.mount_option());
            let data = opts.join(",");
            remount(dev, &mount.mountpoint, MS_REMOUNT, Some(&data))?;
            mount.options = data;
            println!(
                "remounted {} on {} with {}",
                dev.display(),
                mount.mountpoint,
                qt.mount_option()
            );
        }
        // Step 3: read-only -> read-write cycle re-enables the
        // hidden-inode store.
        let mut on = false;
        match remount(dev, &mount.mountpoint, MS_REMOUNT | MS_RDONLY, None)
            .and_then(|()| remount(dev, &mount.mountpoint, MS_REMOUNT, Some(qt.mount_option())))
        {
            Ok(()) => {
                on = quota_is_on(dev, qt, &mount);
            }
            Err(e) => {
                // The filesystem may be busy (open files for write)
                // — the read-only remount refuses then. Fall through
                // to the external-file path; the error is reported
                // only if that also fails.
                failed.push(format!("remount cycle: {e}"));
            }
        }
        // Step 4: external quota file, for filesystems without the
        // QUOTA feature.
        if !on {
            match quotaon_file(dev, qt, &mount) {
                Ok(()) => on = quota_is_on(dev, qt, &mount),
                Err(e) => failed.push(format!("Q_QUOTAON {}: {e}", qt.quota_file_name())),
            }
        }
        if on {
            println!("{} quotas on {}: on", qt.label(), dev.display());
            done.push(qt);
        } else {
            failed.push(format!(
                "{} quotas on {}: still off after remount cycle and Q_QUOTAON",
                qt.label(),
                dev.display()
            ));
        }
    }
    if done.is_empty() {
        Err(failed.join("; "))
    } else if !failed.is_empty() {
        // Partial success: report it, but fail so scripts notice.
        Err(format!("partial: {}", failed.join("; ")))
    } else {
        Ok(())
    }
}

/// `Q_QUOTAON` with an explicit quota-file path (step 4 of `on`).
///
/// The file must already contain a valid VFS-v2 header (8 bytes: LE
/// magic + LE version 0) — the kernel's `v2_read_header` rejects an
/// empty file with `EIO` (M6 QEMU run: `Failed header read:
/// expected=8 got=0`). A missing or empty file is (re)written with
/// the header; a non-empty file is left alone (it may already hold
/// quota records — never clobber it).
fn quotaon_file(dev: &Path, qtype: QuotaType, mount: &Mount) -> Result<(), String> {
    let path = Path::new(&mount.mountpoint).join(qtype.quota_file_name());
    let need_header = match fs::metadata(&path) {
        Ok(m) => m.len() == 0,
        Err(_) => true,
    };
    if need_header {
        fs::write(&path, v2_header_bytes(qtype))
            .map_err(|e| format!("write {}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("chmod {}: {e}", path.display()))?;
        }
    }
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("invalid quota file path {}", path.display()))?;
    let cdev = CString::new(dev.as_os_str().as_bytes())
        .map_err(|_| format!("invalid device path {}", dev.display()))?;
    let rc = unsafe {
        ffi::quotactl(
            qcmd(Q_QUOTAON, qtype.code()),
            cdev.as_ptr(),
            QFMT_VFS_V1 as c_int,
            cpath.as_ptr() as *mut c_void,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!(
            "quotactl Q_QUOTAON on {}: {}",
            dev.display(),
            std::io::Error::last_os_error()
        ))
    }
}

/// VFS-v2 quota-file header (`struct v2_disk_dqheader` in
/// `fs/quota/quotaio_v2.h`): LE magic + LE version 0. Magics are
/// `V2_INITQMAGICS`: user `0xd9c01f11`, group `0xd9c01927`; the
/// version check is `version <= 1` (`V2_INITQVERSIONS`), and new
/// files carry version 0 (as `quotacheck -c` writes them).
fn v2_header_bytes(qtype: QuotaType) -> [u8; 8] {
    let magic: u32 = match qtype {
        QuotaType::User => 0xd9c0_1f11,
        QuotaType::Group => 0xd9c0_1927,
    };
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&magic.to_le_bytes());
    out[4..8].copy_from_slice(&0u32.to_le_bytes());
    out
}

/// `dracdisk quota off <dev> [--type user|group]`
///
/// `Q_QUOTAOFF` stops enforcement; the mount option is then removed
/// (plain remount) so the probe goes false — for the hidden-inode
/// store `Q_GETINFO` keeps succeeding after `Q_QUOTAOFF` (the quota
/// file stays loaded; see the module docs), so the option is the
/// observable off state.
pub fn cmd_quota_off(dev: &Path, qtypes: &[QuotaType], cfg: &OpsConfig) -> Result<(), String> {
    let mut mount = mount_for(dev, cfg)?;
    if mount.fstype != "ext4" {
        return Err(format!(
            "quota off: unsupported filesystem {} (ext4 only in this milestone)",
            mount.fstype
        ));
    }
    for &qt in qtypes {
        if quota_is_on(dev, qt, &mount) {
            quotactl_raw(qcmd(Q_QUOTAOFF, qt.code()), dev, 0, std::ptr::null_mut()).map_err(
                |e| {
                    format!(
                        "quotactl Q_QUOTAOFF on {}: {}",
                        dev.display(),
                        std::io::Error::from_raw_os_error(e)
                    )
                },
            )?;
            // Re-read the mount: the options are unchanged by
            // Q_QUOTAOFF, but the remount below must start from the
            // current list.
            mount = mount_for(dev, cfg)?;
        } else {
            println!("{} quotas on {}: already off", qt.label(), dev.display());
        }
        // Drop the mount option so the probe (option + Q_GETINFO)
        // reports off. Without this the hidden-inode store still
        // reports on (see the module docs).
        if mount_has_option(&mount, qt.mount_option()) {
            let opts: Vec<&str> = mount
                .options
                .split(',')
                .filter(|o| *o != qt.mount_option())
                .collect();
            let data = opts.join(",");
            remount(dev, &mount.mountpoint, MS_REMOUNT, Some(&data))?;
            mount.options = data;
            println!(
                "remounted {} on {} without {}",
                dev.display(),
                mount.mountpoint,
                qt.mount_option()
            );
        }
        if quota_is_on(dev, qt, &mount) {
            return Err(format!(
                "{} quotas on {}: still on after Q_QUOTAOFF",
                qt.label(),
                dev.display()
            ));
        }
        println!("{} quotas on {}: off", qt.label(), dev.display());
    }
    Ok(())
}

/// Options for `quota set`.
pub struct QuotaSetOpts {
    pub block_soft: u64,
    pub block_hard: u64,
    pub inode_soft: Option<u64>,
    pub inode_hard: Option<u64>,
}

/// `dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>
/// [--inode-soft N --inode-hard N]`
///
/// Block limits are in 1 KiB units. `0` means no limit.
pub fn cmd_quota_set(
    dev: &Path,
    qtype: QuotaType,
    name_or_id: &str,
    set: &QuotaSetOpts,
    etc_root: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    let mount = mount_for(dev, cfg)?;
    if mount.fstype != "ext4" {
        return Err(format!(
            "quota set: unsupported filesystem {} (ext4 only in this milestone)",
            mount.fstype
        ));
    }
    if !quota_is_on(dev, qtype, &mount) {
        return Err(format!(
            "{} quotas on {} are not on; run `dracdisk quota on {}` first",
            qtype.label(),
            dev.display(),
            dev.display()
        ));
    }
    let id = resolve_id(name_or_id, qtype, etc_root)?;
    let mut blk = DqBlk::default();
    blk.dqb_bsoftlimit = set.block_soft;
    blk.dqb_bhardlimit = set.block_hard;
    blk.dqb_valid = QIF_BLIMITS;
    if let (Some(s), Some(h)) = (set.inode_soft, set.inode_hard) {
        blk.dqb_isoftlimit = s;
        blk.dqb_ihardlimit = h;
        blk.dqb_valid |= QIF_ILIMITS;
    }
    quotactl_raw(
        qcmd(Q_SETQUOTA, qtype.code()),
        dev,
        id,
        &mut blk as *mut DqBlk as *mut c_void,
    )
    .map_err(|e| {
        format!(
            "quotactl Q_SETQUOTA on {}: {}",
            dev.display(),
            std::io::Error::from_raw_os_error(e)
        )
    })?;
    println!(
        "quota set: {} {} (id {id}) on {}: blocks soft {} hard {} (1K units){}",
        qtype.label(),
        name_or_id,
        dev.display(),
        set.block_soft,
        set.block_hard,
        match (set.inode_soft, set.inode_hard) {
            (Some(s), Some(h)) => format!(", inodes soft {s} hard {h}"),
            _ => String::new(),
        }
    );
    Ok(())
}

/// One line of a quota report.
pub struct QuotaReport {
    pub id: u32,
    pub name: Option<String>,
    pub blk: DqBlk,
}

/// `dracdisk quota report <dev> [user|group] [name-or-id]`
///
/// With an id, reports that one record; without, lists every
/// passwd/group entry with a non-zero quota record (limits, usage
/// or inode counts).
pub fn cmd_quota_report(
    dev: &Path,
    qtype: QuotaType,
    id_opt: Option<&str>,
    etc_root: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    let mount = mount_for(dev, cfg)?;
    if mount.fstype != "ext4" {
        return Err(format!(
            "quota report: unsupported filesystem {} (ext4 only in this milestone)",
            mount.fstype
        ));
    }
    println!(
        "{} on {} ({}) mounted on {}",
        dev.display(),
        mount.fstype,
        mount.options,
        mount.mountpoint
    );
    for &qt in &[QuotaType::User, QuotaType::Group] {
        println!(
            "  {} quotas: {}",
            qt.label(),
            if quota_is_on(dev, qt, &mount) {
                "on"
            } else {
                "off"
            }
        );
    }
    let mut rows: Vec<QuotaReport> = Vec::new();
    match id_opt {
        Some(name_or_id) => {
            let id = resolve_id(name_or_id, qtype, etc_root)?;
            let blk = get_quota(dev, qtype, id).map_err(|e| {
                format!(
                    "quotactl Q_GETQUOTA on {}: {}",
                    dev.display(),
                    std::io::Error::from_raw_os_error(e)
                )
            })?;
            rows.push(QuotaReport {
                id,
                name: Some(name_or_id.to_string()),
                blk,
            });
        }
        None => {
            let (file, field) = match qtype {
                QuotaType::User => ("passwd", 2),
                QuotaType::Group => ("group", 2),
            };
            let path = etc_root.join("etc").join(file);
            let text =
                fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            for line in text.lines() {
                if line.starts_with('#') || line.trim().is_empty() {
                    continue;
                }
                let parts: Vec<&str> = line.split(':').collect();
                if parts.len() <= field {
                    continue;
                }
                let Ok(id) = parts[field].parse::<u32>() else {
                    continue;
                };
                let Ok(blk) = get_quota(dev, qtype, id) else {
                    continue;
                };
                // Only list records with something in them.
                if blk.dqb_bhardlimit != 0
                    || blk.dqb_bsoftlimit != 0
                    || blk.dqb_curspace != 0
                    || blk.dqb_ihardlimit != 0
                    || blk.dqb_isoftlimit != 0
                    || blk.dqb_curinodes != 0
                {
                    rows.push(QuotaReport {
                        id,
                        name: Some(parts[0].to_string()),
                        blk,
                    });
                }
            }
        }
    }
    println!(
        "{:<16} {:>6} {:>10} {:>10} {:>10} {:>8} {:>8}",
        "NAME", "ID", "USED(1K)", "SOFT", "HARD", "INODES", "ILIMIT"
    );
    for r in &rows {
        println!(
            "{:<16} {:>6} {:>10} {:>10} {:>10} {:>8} {:>8}",
            r.name.clone().unwrap_or_else(|| r.id.to_string()),
            r.id,
            r.blk.dqb_curspace / 1024,
            r.blk.dqb_bsoftlimit,
            r.blk.dqb_bhardlimit,
            r.blk.dqb_curinodes,
            r.blk.dqb_ihardlimit,
        );
    }
    if rows.is_empty() {
        println!("(no quota records)");
    }
    Ok(())
}

/// `Q_GETINFO` — grace times and flags for a type. The probe
/// (`quota_is_on`) uses this: it returns `ESRCH` when accounting is
/// off for the type. Note `dqi_flags` carries only `DQF_SYS_FILE` /
/// `DQF_ROOT_SQUASH` — the kernel does not expose `QCI_LIMITS_ENFORCED`
/// through this struct.
pub fn get_info(dev: &Path, qtype: QuotaType) -> Result<DqInfo, i32> {
    let mut info = DqInfo::default();
    quotactl_raw(
        qcmd(Q_GETINFO, qtype.code()),
        dev,
        0,
        &mut info as *mut DqInfo as *mut c_void,
    )?;
    Ok(info)
}

/// `Q_SETINFO` — set grace times for a type (not wired to a CLI
/// subcommand yet).
#[allow(dead_code)]
pub fn set_info(dev: &Path, qtype: QuotaType, info: &DqInfo) -> Result<(), i32> {
    let mut info = *info;
    quotactl_raw(
        qcmd(Q_SETINFO, qtype.code()),
        dev,
        0,
        &mut info as *mut DqInfo as *mut c_void,
    )
}

/// `Q_SYNC` — write all quota data for a type to disk.
#[allow(dead_code)]
pub fn sync_quotas(dev: &Path, qtype: QuotaType) -> Result<(), i32> {
    quotactl_raw(qcmd(Q_SYNC, qtype.code()), dev, 0, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn qcmd_encoding_matches_kernel() {
        // QCMD(cmd, type) = (cmd << 8) | type.
        assert_eq!(qcmd(Q_QUOTAON, USRQUOTA), 0x80000200);
        assert_eq!(qcmd(Q_QUOTAON, GRPQUOTA), 0x80000201);
        assert_eq!(qcmd(Q_GETQUOTA, USRQUOTA), 0x80000700);
        assert_eq!(qcmd(Q_SETQUOTA, GRPQUOTA), 0x80000801);
        assert_eq!(qcmd(Q_QUOTAOFF, USRQUOTA), 0x80000300);
        assert_eq!(qcmd(Q_GETINFO, USRQUOTA), 0x80000600);
        assert_eq!(qcmd(Q_SYNC, USRQUOTA), 0x80000100);
    }

    #[test]
    fn dqblk_layout_matches_uapi() {
        // struct if_dqblk: 8 x u64 + u32, 8-byte aligned => 72 bytes.
        assert_eq!(std::mem::size_of::<DqBlk>(), 72);
        assert_eq!(std::mem::align_of::<DqBlk>(), 8);
        // Field offsets: bhardlimit 0, curspace 16, ihardlimit 24,
        // btime 48, itime 56, valid 64.
        let b = DqBlk {
            dqb_bhardlimit: 1,
            dqb_bsoftlimit: 2,
            dqb_curspace: 3,
            dqb_ihardlimit: 4,
            dqb_isoftlimit: 5,
            dqb_curinodes: 6,
            dqb_btime: 7,
            dqb_itime: 8,
            dqb_valid: 9,
        };
        let raw = unsafe { std::slice::from_raw_parts(&b as *const DqBlk as *const u64, 8) };
        assert_eq!(raw, [1, 2, 3, 4, 5, 6, 7, 8]);
        let valid = unsafe { *(&b as *const DqBlk as *const u8).add(64) as u32 };
        assert_eq!(valid, 9);
    }

    #[test]
    fn dqinfo_layout_matches_uapi() {
        // struct if_dqinfo: 2 x u64 + 2 x u32 => 24 bytes.
        assert_eq!(std::mem::size_of::<DqInfo>(), 24);
    }

    #[test]
    fn parse_quota_type_accepts_forms() {
        assert_eq!(parse_quota_type("user").unwrap(), QuotaType::User);
        assert_eq!(parse_quota_type("usr").unwrap(), QuotaType::User);
        assert_eq!(parse_quota_type("group").unwrap(), QuotaType::Group);
        assert_eq!(parse_quota_type("grp").unwrap(), QuotaType::Group);
        assert!(parse_quota_type("project").is_err());
    }

    #[test]
    fn parse_quota_types_defaults_to_both() {
        assert_eq!(
            parse_quota_types(None).unwrap(),
            vec![QuotaType::User, QuotaType::Group]
        );
        assert_eq!(
            parse_quota_types(Some("group")).unwrap(),
            vec![QuotaType::Group]
        );
    }

    #[test]
    fn mount_has_option_matches_exact() {
        let m = Mount {
            device: "/dev/vda".into(),
            mountpoint: "/mnt".into(),
            fstype: "ext4".into(),
            options: "rw,relatime,usrquota".into(),
        };
        assert!(mount_has_option(&m, "usrquota"));
        assert!(!mount_has_option(&m, "grpquota"));
        // "usrquota" must not match a longer option name.
        let m2 = Mount {
            options: "rw,usrquota2".into(),
            ..m.clone()
        };
        assert!(!mount_has_option(&m2, "usrquota"));
    }

    fn fabricated_etc() -> (PathBuf, TempDirGuard) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("dracdisk-quota-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("etc")).unwrap();
        fs::write(
            base.join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/sh\ndrac:x:1000:1000:drac:/home/drac:/bin/sh\n",
        )
        .unwrap();
        fs::write(
            base.join("etc/group"),
            "root:x:0:\ndrac:x:1000:\nwheel:x:1001:drac\n",
        )
        .unwrap();
        (base.clone(), TempDirGuard(base))
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolve_id_numeric_and_names() {
        let (etc, _g) = fabricated_etc();
        assert_eq!(resolve_id("1000", QuotaType::User, &etc).unwrap(), 1000);
        assert_eq!(resolve_id("drac", QuotaType::User, &etc).unwrap(), 1000);
        assert_eq!(resolve_id("root", QuotaType::User, &etc).unwrap(), 0);
        assert_eq!(resolve_id("wheel", QuotaType::Group, &etc).unwrap(), 1001);
        assert_eq!(resolve_id("drac", QuotaType::Group, &etc).unwrap(), 1000);
        assert!(resolve_id("nobody", QuotaType::User, &etc).is_err());
        assert!(resolve_id("drac", QuotaType::User, Path::new("/nonexistent")).is_err());
    }

    #[test]
    fn v2_header_bytes_match_kernel() {
        // Magics from V2_INITQMAGICS (fs/quota/quotaio_v2.h), LE;
        // version 0 (new files, as quotacheck -c writes them).
        assert_eq!(
            v2_header_bytes(QuotaType::User),
            [0x11, 0x1f, 0xc0, 0xd9, 0, 0, 0, 0]
        );
        assert_eq!(
            v2_header_bytes(QuotaType::Group),
            [0x27, 0x19, 0xc0, 0xd9, 0, 0, 0, 0]
        );
    }

    #[test]
    fn quota_is_on_needs_option_and_getinfo() {
        // On this host /dev/vda is not mounted with usrquota (and
        // likely does not exist), so the probe must be false — never
        // true on a fabricated mount.
        let m = Mount {
            device: "/dev/vda".into(),
            mountpoint: "/mnt".into(),
            fstype: "ext4".into(),
            options: "rw".into(),
        };
        assert!(!quota_is_on(Path::new("/dev/vda"), QuotaType::User, &m));
    }
}
