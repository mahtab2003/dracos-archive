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
//! * The on/off probe is `Q_XGETQSTAT` **plus** the `usrquota` /
//!   `grpquota` mount option. `Q_GETINFO` alone cannot show "off":
//!   it returns `ESRCH` only when the quota file is not *loaded*
//!   (`quota_getinfo` checks `QCI_ACCT_ENABLED`, which
//!   `dquot_get_state` sets for every type whose file is loaded and
//!   not suspended), and `Q_QUOTAOFF` (`dquot_quota_off` =
//!   `dquot_disable(USAGE|LIMITS)`) clears the enabled flags but
//!   leaves the hidden inode loaded — so `Q_GETINFO` keeps
//!   succeeding after `Q_QUOTAOFF` for the hidden-inode store. The
//!   enforcement state *is* exposed, just not by `Q_GETINFO`:
//!   `Q_XGETQSTAT` (`XQM_CMD(5)`, `fs/quota/quota.c`
//!   `quota_getstate`) fills `struct fs_quota_stat`, whose
//!   `qs_flags` carry `FS_QUOTA_UDQ_ENFD` / `FS_QUOTA_GDQ_ENFD`
//!   exactly when `dquot_get_state` sees `QCI_LIMITS_ENFORCED`
//!   (`sb_has_quota_limits_enabled`). The probe is therefore:
//!   option present **and** the type's `ENFD` bit set. It returns
//!   `-ENOSYS` when no quota type is active at all, which the probe
//!   reads as off. `Q_GETQUOTA` is NOT a probe: it reads the stored
//!   record and succeeds even after `Q_QUOTAOFF`.
//! * `quota off` is `Q_QUOTAOFF` alone — no remount. The option bits
//!   cannot be removed while a quota file is loaded:
//!   `ext4_check_quota_consistency` (`fs/ext4/super.c`) returns
//!   `-EINVAL` ("Cannot change quota options when quota turned on")
//!   whenever any quota file is loaded and a remount's option mask
//!   touches a quota flag without keeping all of them set — and the
//!   hidden inode stays loaded after `Q_QUOTAOFF`, so the
//!   `noquota`-remount strategy this code tried before is
//!   impossible for the hidden store (the M6 QEMU run proved it:
//!   the remount failed with exactly that kernel message). The
//!   mount option is therefore left as a mount-time flag; the
//!   `ENFD` probe is the observable off state, for both stores.
//!   (For the external-file store the file *is* unloaded by
//!   `Q_QUOTAOFF`, so `Q_GETINFO` would fail there anyway.)
//! * For ext4 with the `QUOTA` feature (`mkfs.ext4 -O quota`, hidden
//!   quota inodes 3/4), quotas are enabled at mount time when the
//!   `usrquota`/`grpquota` mount option is given (`ext4_enable_quotas`);
//!   `Q_QUOTAON` itself is only for *external* quota files — it
//!   requires the mount option (`test_opt(sb, QUOTA)`) and a file path
//!   on the filesystem root. **The file must be a valid VFS-v1 quota
//!   file** (`fs/quota/quota_v2.c` `v2_read_file_info`): an 8-byte
//!   header (LE magic + LE version) **plus** the 24-byte
//!   `struct v2_disk_dqinfo` at offset 8 (`V2_DQINFOOFF`), and the
//!   file must be at least `dqi_blocks << 10` bytes long. For format
//!   id `QFMT_VFS_V1` (4) the header version must be **1** — V0
//!   requires 0, V1 requires 1 — so the "version 0, as quotacheck
//!   writes them" claim this doc carried before was wrong for V1
//!   (quotacheck writes version 1 for V1 files). A fresh file is the
//!   quotacheck shape: header (version 1) + zero dqinfo with
//!   `dqi_blocks = QT_TREEOFF + 1` (2) + zero padding to 2048
//!   bytes — **two** blocks, not one: `dq_insert_tree`
//!   (`fs/quota/quota_tree.c`) refuses to insert the first dquot
//!   when `dqi_blocks <= QT_TREEOFF` ("Quota tree root isn't
//!   allocated!"), so a 1024-byte file with `dqi_blocks = 1` loads
//!   fine but fails the first write with `-EIO` (the M6 QEMU run
//!   proved it: creating the second quota file failed because
//!   acquiring root's dquot in the first file hit the unallocated
//!   root). Magics are
//!   `V2_INITQMAGICS` in `fs/quota/quotaio_v2.h`: user `0xd9c01f11`,
//!   group `0xd9c01927`; the version cap is `V2_INITQVERSIONS` (≤ 1).
//!   An 8-byte file fails twice over: first the version check
//!   (`-EINVAL`, no kernel message), then the dqinfo read
//!   (`-EIO`, "Can't read info structure"). The M6 QEMU runs proved
//!   each failure mode in turn: the empty file failed
//!   `v2_read_header` (`expected=8 got=0`), the 8-byte version-0
//!   file failed `Q_QUOTAON` with bare `-EINVAL`, and the
//!   1024-byte version-1 file failed the first dquot insert with
//!   `-EIO`.
//! * Grace: `check_bdq` (`fs/quota/dquot.c`) enforces the soft limit
//!   through `dqb_btime`: the first write past the soft limit sets
//!   `btime = now + dqi_bgrace` and is allowed; every later write
//!   with `now >= btime` returns `-EDQUOT`. The kernel has NO default
//!   grace — `v2_read_file_info` copies `dqi_bgrace`/`dqi_igrace`
//!   straight from the file's dqinfo (`fs/quota/quota_v2.c:143-144`)
//!   — so a fresh file with grace 0 sets `btime = now` on the first
//!   over-soft write and the very next write fails: the soft limit
//!   behaves exactly like a hard limit. The M6 QEMU run proved it:
//!   the external-file scenario's 3 MiB write stopped at 1048576
//!   bytes — exactly the 1024 (1K) soft limit — while the
//!   hidden-inode scenario (whose dqinfo e2fsprogs initialises with
//!   the standard grace) ran on to the 2048 hard limit (2096128
//!   bytes). Fresh files therefore carry the standard 7-day grace
//!   (`DEFAULT_GRACE_SECS`, 604800 s — the value `quotacheck` and
//!   e2fsprogs write), and `quota on` normalises a loaded store
//!   whose grace is 0 via `Q_SETINFO` (repairs files the old code
//!   created, without touching any stored quota records).
//! * After `Q_QUOTAOFF`, the hidden-inode store can only be re-enabled
//!   by a remount: `ext4_remount` calls `ext4_enable_quotas` only on a
//!   read-only → read-write transition (`enable_quota = 1` at
//!   `super.c:6720`). A plain read-write remount adding `usrquota`
//!   does NOT enable quotas. So `quota on` re-enables via a
//!   read-only → read-write remount cycle, and falls back to the
//!   external-file `Q_QUOTAON` path for filesystems without the
//!   `QUOTA` feature.
//! * Remounts in 6.18 use the new mount API: `__ext4_remount` applies
//!   the parsed options as a **delta** (`ext4_apply_options` — only
//!   the bits mentioned in the data string change; unmentioned bits
//!   keep their old values). So a remount can never clear an option
//!   by omitting it — and passing `/proc/mounts`' option list
//!   verbatim is wrong twice over: (1) it contains VFS-generic
//!   options the ext4 param parser rejects — the M6 QEMU run showed
//!   `ext4: Unknown parameter 'relatime'` and `-EINVAL` for a
//!   remount carrying `rw,relatime,quota,grpquota`; (2) it contains
//!   `quota`, which sets `EXT4_MOUNT_QUOTA | EXT4_MOUNT_USRQUOTA`,
//!   so it re-adds the very option a `quota off` is removing. All
//!   remounts here therefore pass **only the option(s) being
//!   changed**. (And `quota off` needs no remount at all — see
//!   above: the option bits are frozen while a quota file is
//!   loaded.)
//! * Enforcement is per type: `usrquota` gates user limits,
//!   `grpquota` gates group limits. The probe therefore checks both
//!   the type's `ENFD` bit (via `Q_XGETQSTAT`) *and* the mount
//!   option — either one alone is not enforcement.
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

/// `Q_XGETQSTAT` — `XQM_CMD(5)` (`include/uapi/linux/dqblk_xfs.h`):
/// `('X' << 8) + 5 = 0x5805`. Called as `QCMD(0x5805, type)`;
/// returns `struct fs_quota_stat`.
const Q_XGETQSTAT: u32 = 0x5805;

/// `FS_QUOTA_*_ENFD` bits of `fs_quota_stat.qs_flags`
/// (`include/uapi/linux/dqblk_xfs.h`): set exactly when the type's
/// limits are enforced (`QCI_LIMITS_ENFORCED` in `dquot_get_state`).
/// The `ACCT` bits are the accounting half of the same flags.
#[allow(dead_code)] // UAPI set; only the ENFD bits are read by the probe.
const FS_QUOTA_UDQ_ACCT: u16 = 1 << 0;
const FS_QUOTA_UDQ_ENFD: u16 = 1 << 1;
#[allow(dead_code)] // UAPI set; see above.
const FS_QUOTA_GDQ_ACCT: u16 = 1 << 2;
const FS_QUOTA_GDQ_ENFD: u16 = 1 << 3;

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

/// `IIF_*` valid bits for `struct if_dqinfo` (`Q_SETINFO`,
/// `include/uapi/linux/quota.h`).
const IIF_BGRACE: u32 = 1;
const IIF_IGRACE: u32 = 2;

/// The grace period a fresh quota store carries: 7 days, the
/// standard default (`edquota`/`quotacheck` and e2fsprogs write the
/// same value into the quota files they create — the kernel itself
/// has no default, the file supplies it; see the module docs).
const DEFAULT_GRACE_SECS: u64 = 7 * 24 * 60 * 60;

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

/// `struct fs_qfilestat` (`include/uapi/linux/dqblk_xfs.h`):
/// u64 ino + u64 nblks + u32 nextents = 20 bytes, 8-byte aligned
/// (24 with tail padding).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct FsQFileStat {
    pub qfs_ino: u64,
    pub qfs_nblks: u64,
    pub qfs_nextents: u32,
}

/// `struct fs_quota_stat` (`include/uapi/linux/dqblk_xfs.h`), as
/// returned by `Q_XGETQSTAT`: i8 version, u16 flags, i8 pad, two
/// `fs_qfilestat`s, u32 incoredqs, three i32 time limits, two u16
/// warn limits = 80 bytes, 8-byte aligned.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct FsQuotaStat {
    pub qs_version: i8,
    pub qs_flags: u16,
    pub qs_pad: i8,
    pub qs_uquota: FsQFileStat,
    pub qs_gquota: FsQFileStat,
    pub qs_incoredqs: u32,
    pub qs_btimelimit: i32,
    pub qs_itimelimit: i32,
    pub qs_rtbtimelimit: i32,
    pub qs_bwarnlimit: u16,
    pub qs_iwarnlimit: u16,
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

    /// The `FS_QUOTA_*DQ_ENFD` bit for this type in
    /// `fs_quota_stat.qs_flags`.
    fn enfd_flag(self) -> u16 {
        match self {
            QuotaType::User => FS_QUOTA_UDQ_ENFD,
            QuotaType::Group => FS_QUOTA_GDQ_ENFD,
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

/// Are this type's limits enforced? `Q_XGETQSTAT` fills
/// `struct fs_quota_stat`; the type's `ENFD` bit is set exactly
/// when `dquot_get_state` sees `QCI_LIMITS_ENFORCED` for it
/// (`fs/quota/dquot.c`). It returns `-ENOSYS` when no quota type
/// is active at all — that is "off". Any other error is also
/// read as "not enforced" (the safe direction for the guards that
/// use this probe: `quota set` refuses, `quota on` re-enables).
fn quota_enforced(dev: &Path, qtype: QuotaType) -> bool {
    let mut stat = FsQuotaStat::default();
    let Ok(()) = quotactl_raw(
        qcmd(Q_XGETQSTAT, qtype.code()),
        dev,
        0,
        &mut stat as *mut FsQuotaStat as *mut c_void,
    ) else {
        return false;
    };
    stat.qs_flags & qtype.enfd_flag() != 0
}

/// Quotas are enforced for `qtype` when the type's limits are
/// enforced (`Q_XGETQSTAT` `ENFD` bit — see the module docs) *and*
/// the mount option is present (the option gates both the enable
/// paths and the probe). `Q_GETINFO` / `Q_GETQUOTA` are NOT probes:
/// they succeed even after `Q_QUOTAOFF` for the hidden-inode store.
fn quota_is_on(dev: &Path, qtype: QuotaType, mount: &Mount) -> bool {
    mount_has_option(mount, qtype.mount_option()) && quota_enforced(dev, qtype)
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
        // Remount with ONLY the option being added: the 6.18
        // reconfigure applies a delta, so unmentioned options are
        // kept — and the /proc/mounts list must never be passed
        // verbatim (it carries `relatime`, which ext4 rejects, and
        // `quota`, which would re-add usrquota on an off).
        let mut mount = mount.clone();
        if !mount_has_option(&mount, qt.mount_option()) {
            remount(dev, &mount.mountpoint, MS_REMOUNT, Some(qt.mount_option()))?;
            mount = mount_for(dev, cfg)?;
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

/// Which grace fields a loaded store needs set, if any: a grace of
/// 0 makes the soft limit behave as a hard limit (see the module
/// docs), so a store whose `dqi_bgrace`/`dqi_igrace` reads back as 0
/// gets the standard 7-day grace. Returns `None` when both are
/// already nonzero. Pure, so host tests can cover it — `quotactl`
/// needs a real quota filesystem and cannot run on the build host.
fn grace_to_set(bgrace: u64, igrace: u64) -> Option<(u64, u64, u32)> {
    let mut valid = 0u32;
    let mut bg = bgrace;
    let mut ig = igrace;
    if bg == 0 {
        bg = DEFAULT_GRACE_SECS;
        valid |= IIF_BGRACE;
    }
    if ig == 0 {
        ig = DEFAULT_GRACE_SECS;
        valid |= IIF_IGRACE;
    }
    if valid == 0 {
        None
    } else {
        Some((bg, ig, valid))
    }
}

/// `Q_QUOTAON` with an explicit quota-file path (step 4 of `on`).
///
/// The file must be a valid VFS-v1 quota file (see the module docs):
/// the 8-byte header (LE magic + LE version **1**) plus the 24-byte
/// `struct v2_disk_dqinfo` at offset 8, padded to 2048 bytes with
/// `dqi_blocks = 2` (header+info block + the zeroed tree-root
/// block — `dq_insert_tree` refuses the first dquot when
/// `dqi_blocks <= QT_TREEOFF`). A missing file, or a file shorter
/// than 2048 bytes (it cannot hold any quota records: the kernel's
/// own sanity check requires `dqi_blocks << 10 <= file size`, and
/// records need `dqi_blocks >= 2`), is (re)written with the
/// initial file; a longer file is left alone (it may already hold
/// quota records — never clobber it).
///
/// After a successful `Q_QUOTAON`, a store whose grace reads back
/// as 0 is normalised to the standard 7-day grace via `Q_SETINFO`
/// (a grace-0 store makes the soft limit behave as a hard limit;
/// this repairs files the pre-fix code created). A failed
/// normalisation is a warning, not a failure — quotas are on, and
/// the limits still enforce; only the soft-limit grace is wrong.
fn quotaon_file(dev: &Path, qtype: QuotaType, mount: &Mount) -> Result<(), String> {
    let path = Path::new(&mount.mountpoint).join(qtype.quota_file_name());
    let need_init = match fs::metadata(&path) {
        Ok(m) => m.len() < 2048,
        Err(_) => true,
    };
    if need_init {
        fs::write(&path, v2_initial_file_bytes(qtype))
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
    if rc != 0 {
        return Err(format!(
            "quotactl Q_QUOTAON on {}: {}",
            dev.display(),
            std::io::Error::last_os_error()
        ));
    }
    if let Ok(info) = get_info(dev, qtype) {
        if let Some((bg, ig, valid)) = grace_to_set(info.dqi_bgrace, info.dqi_igrace) {
            let set = DqInfo {
                dqi_bgrace: bg,
                dqi_igrace: ig,
                dqi_flags: 0,
                dqi_valid: valid,
            };
            if let Err(e) = set_info(dev, qtype, &set) {
                eprintln!(
                    "warning: could not set {} grace on {} ({}); \
                     soft limits will behave as hard limits",
                    qtype.label(),
                    dev.display(),
                    std::io::Error::from_raw_os_error(e)
                );
            }
        }
    }
    Ok(())
}

/// A fresh VFS-v1 quota file (`fs/quota/quotaio_v2.h`,
/// `fs/quota/quota_v2.c` `v2_read_file_info`), the shape `quotacheck
/// -c` writes — 2048 bytes, two quota blocks (`V2_DQBLKSIZE_BITS`
/// 10):
///
/// * bytes 0–3: LE magic (`V2_INITQMAGICS`: user `0xd9c01f11`,
///   group `0xd9c01927`);
/// * bytes 4–7: LE version **1** (`QFMT_VFS_V1` requires version
///   `== 1`; V0 requires `== 0` — the cap `V2_INITQVERSIONS` is 1
///   for both, which is not the same as the required value);
/// * bytes 8–31: `struct v2_disk_dqinfo` at `V2_DQINFOOFF` (8):
///   `dqi_bgrace`/`dqi_igrace` are the standard 7-day grace
///   (`DEFAULT_GRACE_SECS`, u32 LE at offsets 8 and 12 — a grace
///   of 0 would make the soft limit behave as a hard limit, see
///   the module docs), `dqi_flags` 0, `dqi_blocks = QT_TREEOFF +
///   1` (2) at offset 20, `dqi_free_blk`/`dqi_free_entry` 0. The
///   kernel's sanity check requires `dqi_blocks << 10 <= file
///   size`, and `dq_insert_tree` requires `dqi_blocks >
///   QT_TREEOFF` before the first dquot can be written — so the
///   file holds the header+info block plus a zeroed tree-root
///   block, 2048 bytes in all.
fn v2_initial_file_bytes(qtype: QuotaType) -> [u8; 2048] {
    let magic: u32 = match qtype {
        QuotaType::User => 0xd9c0_1f11,
        QuotaType::Group => 0xd9c0_1927,
    };
    let mut out = [0u8; 2048];
    out[0..4].copy_from_slice(&magic.to_le_bytes());
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    // struct v2_disk_dqinfo at offset 8: dqi_bgrace (u32) at 8,
    // dqi_igrace (u32) at 12, dqi_flags at 16, dqi_blocks at 20.
    out[8..12].copy_from_slice(&(DEFAULT_GRACE_SECS as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(DEFAULT_GRACE_SECS as u32).to_le_bytes());
    // dqi_blocks is the 4th u32 of struct v2_disk_dqinfo, which
    // starts at file offset 8: offset 8 + 12 = 20.
    out[20..24].copy_from_slice(&2u32.to_le_bytes());
    out
}

/// `dracdisk quota off <dev> [--type user|group]`
///
/// `Q_QUOTAOFF` stops enforcement — that alone is the off. No
/// remount: the quota option bits cannot be removed while a quota
/// file is loaded (`ext4_check_quota_consistency` refuses it with
/// `-EINVAL`), and the `ENFD` probe (see `quota_is_on`) observes
/// the off without any option change, for both stores.
pub fn cmd_quota_off(dev: &Path, qtypes: &[QuotaType], cfg: &OpsConfig) -> Result<(), String> {
    let mount = mount_for(dev, cfg)?;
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
        } else {
            println!("{} quotas on {}: already off", qt.label(), dev.display());
            continue;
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

/// Quota on/off state for one mounted device, as data (the
/// `dracdisk tui` Zram & Quotas view reads this; `cmd_quota_report`
/// prints the full report — one probe implementation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaState {
    pub device: String,
    pub mountpoint: String,
    pub fstype: String,
    pub user_on: bool,
    pub group_on: bool,
}

impl QuotaState {
    /// One display line: `device on mountpoint (fstype): user quotas on, group quotas off`.
    pub fn line(&self) -> String {
        format!(
            "{} on {} ({}): user quotas {}, group quotas {}",
            self.device,
            self.mountpoint,
            self.fstype,
            if self.user_on { "on" } else { "off" },
            if self.group_on { "on" } else { "off" }
        )
    }
}

/// Probe the quota state of `dev` (must be mounted; the mount is
/// resolved from the mounts table). Quotas are off for a type when
/// the mount option is absent or the kernel reports the type not
/// enforced — a quotactl failure reads as off, never as an error.
/// Only ext4 mounts carry quotas; other filesystems report both
/// types off (the mount is still returned, so the view can say so).
pub fn quota_state(dev: &Path, cfg: &OpsConfig) -> Result<QuotaState, String> {
    let mount = mount_for(dev, cfg)?;
    let (user_on, group_on) = if mount.fstype == "ext4" {
        (
            quota_is_on(dev, QuotaType::User, &mount),
            quota_is_on(dev, QuotaType::Group, &mount),
        )
    } else {
        (false, false)
    };
    Ok(QuotaState {
        device: dev.display().to_string(),
        mountpoint: mount.mountpoint.clone(),
        fstype: mount.fstype.clone(),
        user_on,
        group_on,
    })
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

/// `Q_SETINFO` — set grace times for a type. `dqi_valid` carries
/// the `IIF_BGRACE`/`IIF_IGRACE` bits for the fields being set; the
/// kernel applies only those (`fs/quota/quota.c` `quota_setinfo`).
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
    fn v2_initial_file_matches_kernel() {
        // Magics from V2_INITQMAGICS (fs/quota/quotaio_v2.h), LE;
        // version 1 — QFMT_VFS_V1 requires version == 1
        // (fs/quota/quota_v2.c v2_read_file_info); dqinfo at offset
        // 8 with the standard 7-day grace in dqi_bgrace (offset 8)
        // and dqi_igrace (offset 12) — a grace of 0 would make the
        // soft limit behave as a hard limit (check_bdq sets btime =
        // now + bgrace, so 0 means "already expired"); dqi_blocks =
        // QT_TREEOFF + 1 (2) at offset 20 — the tree root block
        // must exist or dq_insert_tree refuses the first dquot; the
        // file is two 1024-byte quota blocks, the rest zeros.
        for (qt, magic) in [
            (QuotaType::User, [0x11, 0x1f, 0xc0, 0xd9]),
            (QuotaType::Group, [0x27, 0x19, 0xc0, 0xd9]),
        ] {
            let f = v2_initial_file_bytes(qt);
            assert_eq!(f.len(), 2048);
            assert_eq!(&f[0..4], &magic);
            assert_eq!(&f[4..8], &[1, 0, 0, 0]);
            assert_eq!(
                u32::from_le_bytes(f[8..12].try_into().unwrap()),
                DEFAULT_GRACE_SECS as u32
            );
            assert_eq!(
                u32::from_le_bytes(f[12..16].try_into().unwrap()),
                DEFAULT_GRACE_SECS as u32
            );
            assert_eq!(&f[16..20], &[0; 4]);
            assert_eq!(&f[20..24], &[2, 0, 0, 0]);
            assert_eq!(&f[24..], &[0; 2024]);
        }
        assert_eq!(DEFAULT_GRACE_SECS, 604800);
    }

    #[test]
    fn grace_to_set_repairs_zero_grace_only() {
        // Both set: nothing to do.
        assert_eq!(grace_to_set(604800, 604800), None);
        // Both zero: both set, both valid bits.
        assert_eq!(
            grace_to_set(0, 0),
            Some((604800, 604800, IIF_BGRACE | IIF_IGRACE))
        );
        // Only one zero: only that one set, only its valid bit,
        // the other value passed through untouched.
        assert_eq!(grace_to_set(0, 3600), Some((604800, 3600, IIF_BGRACE)));
        assert_eq!(grace_to_set(3600, 0), Some((3600, 604800, IIF_IGRACE)));
    }

    #[test]
    fn fs_quota_stat_layout_matches_uapi() {
        // struct fs_quota_stat (include/uapi/linux/dqblk_xfs.h):
        // i8 + u16 + i8 + 2 x fs_qfilestat (24 each) + u32 + 3 x i32
        // + 2 x u16 = 80 bytes, 8-byte aligned. qs_flags at offset
        // 2, qs_uquota at 8, qs_gquota at 32.
        assert_eq!(std::mem::size_of::<FsQFileStat>(), 24);
        assert_eq!(std::mem::size_of::<FsQuotaStat>(), 80);
        assert_eq!(std::mem::align_of::<FsQuotaStat>(), 8);
        let s = FsQuotaStat {
            qs_version: 1,
            qs_flags: FS_QUOTA_UDQ_ENFD | FS_QUOTA_GDQ_ACCT,
            ..Default::default()
        };
        let raw = unsafe { std::slice::from_raw_parts(&s as *const FsQuotaStat as *const u8, 8) };
        assert_eq!(raw[0], 1);
        assert_eq!(u16::from_le_bytes([raw[2], raw[3]]), (1 << 1) | (1 << 2));
    }

    #[test]
    fn xgetqstat_encoding_matches_kernel() {
        // Q_XGETQSTAT = XQM_CMD(5) = ('X' << 8) + 5 = 0x5805;
        // QCMD(cmd, type) = (cmd << 8) | type.
        assert_eq!(Q_XGETQSTAT, 0x5805);
        assert_eq!(qcmd(Q_XGETQSTAT, USRQUOTA), 0x580500);
        assert_eq!(qcmd(Q_XGETQSTAT, GRPQUOTA), 0x580501);
        assert_eq!(QuotaType::User.enfd_flag(), FS_QUOTA_UDQ_ENFD);
        assert_eq!(QuotaType::Group.enfd_flag(), FS_QUOTA_GDQ_ENFD);
    }

    #[test]
    fn quota_is_on_needs_option_and_enfd() {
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

    #[test]
    fn quota_state_reads_fabricated_mounts() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!(
            "dracdisk-quota-state-test-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let proc = base.join("proc");
        let dev = base.join("dev");
        std::fs::create_dir_all(&proc).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(
            proc.join("mounts"),
            "/dev/vda2 / ext4 rw,relatime,usrquota,grpquota 0 0\n/dev/vda3 /data xfs rw,relatime 0 0\n",
        )
        .unwrap();
        let cfg = OpsConfig::new(proc, dev, None);
        // ext4 with the quota options: the quotactl probe on a fake
        // device fails, so both read off — the mount is still found
        // and reported, which is what the view needs.
        let st = quota_state(Path::new("/dev/vda2"), &cfg).unwrap();
        assert_eq!(st.mountpoint, "/");
        assert_eq!(st.fstype, "ext4");
        assert!(!st.user_on);
        assert!(!st.group_on);
        assert!(st.line().contains("user quotas off"));
        // Non-ext4 mounts report both off without probing.
        let st = quota_state(Path::new("/dev/vda3"), &cfg).unwrap();
        assert_eq!(st.fstype, "xfs");
        assert!(!st.user_on && !st.group_on);
        // An unmounted device is an error, not a silent off.
        assert!(quota_state(Path::new("/dev/vda9"), &cfg).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
