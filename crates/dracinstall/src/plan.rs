//! Install-plan model + validation (Phase 9 M1).
//!
//! An [`InstallPlan`] is everything the installer needs to know
//! before it touches a disk: which disk, which layout, who the
//! user is, which edition. [`validate`] collects *all* problems
//! (not just the first) so the TUI can show them together.
//! [`guided_erase_layout`] builds the guided "erase disk"
//! layout (design decision 4): EFI system partition when the
//! machine boots UEFI, a separate unencrypted `/boot` only when
//! the root is encrypted (decision 5), swap, root takes the
//! rest. No partition shrinking exists anywhere in Phase 9.

use dracaccount::{check_password_policy, validate_name};

/// Minimum disk size the installer accepts at all (2 GiB): below
/// this even a Core install plus its EFI/boot partitions cannot
/// fit with any margin.
pub const MIN_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Minimum root partition for a Core install (plan §1 budget:
/// installed Core ≤ 700 MB; the margin covers the package set
/// plus logs and a small amount of user data).
pub const MIN_ROOT_MIB_CORE: u64 = 1024;

/// Minimum root partition for a Core+TUI install (plan §1
/// budget: Core+TUI ≤ 1.1 GB).
pub const MIN_ROOT_MIB_TUI: u64 = 1536;

/// Minimum root partition for a Core+TUI+GUI install (Phase 14
/// D3: GUI stack over TUI ≈ +500 MiB — compositor, 18 apps,
/// fonts, xkb, zoneinfo, GUI .so closure).
pub const MIN_ROOT_MIB_DESKTOP: u64 = 2048;

/// EFI system partition size (FAT32), per the UEFI spec's
/// practical minimum for a bootloader + kernel(s).
pub const EFI_MIB: u64 = 512;

/// Separate `/boot` size (ext4), only created when the root is
/// encrypted (decision 5): kernels + initramfs images live here
/// unencrypted so GRUB never needs cryptodisk support.
pub const BOOT_MIB: u64 = 1024;

/// Swap size for the guided layout.
pub const SWAP_MIB: u64 = 1024;

/// Minimum LUKS passphrase length (same floor as the account
/// password policy: 8 characters).
pub const MIN_PASSPHRASE_LEN: usize = 8;

/// A username the installer refuses for the first user: the
/// system accounts. (`root` is the administrator, not a user;
/// `nobody` is the kernel's unmapped account.)
pub const RESERVED_USERNAMES: &[&str] = &["root", "nobody", "daemon", "bin", "sys"];

/// Filesystem a partition may be formatted with during install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filesystem {
    Ext4,
    Btrfs,
    Xfs,
    Fat32,
    Swap,
}

impl Filesystem {
    /// The name `mkfs`/`mount`/`fstab` use for this filesystem.
    pub fn name(&self) -> &'static str {
        match self {
            Filesystem::Ext4 => "ext4",
            Filesystem::Btrfs => "btrfs",
            Filesystem::Xfs => "xfs",
            Filesystem::Fat32 => "vfat",
            Filesystem::Swap => "swap",
        }
    }
}

/// Which dracOS edition to install (plan §1: editions are
/// package sets over the identical Core).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    /// Core only: kernel, dracinit, shell, core tools,
    /// networking, dracpkg. No TUI suite.
    Core,
    /// Core + the `drac-tui` package group.
    Tui,
    /// Core + `drac-tui` + the `drac-gui` package group (Phase 14:
    /// the Desktop edition — the full §9 first-party set over the
    /// identical Core).
    Desktop,
}

impl Edition {
    /// The `dracpkg` groups installed for this edition beyond the
    /// Core package set, in install order. Desktop installs the
    /// TUI group too: the §9 parity set includes the TUI tools.
    pub fn extra_groups(&self) -> &[&'static str] {
        match self {
            Edition::Core => &[],
            Edition::Tui => &["drac-tui"],
            Edition::Desktop => &["drac-tui", "drac-gui"],
        }
    }

    /// Minimum root-partition size in MiB for this edition.
    pub fn min_root_mib(&self) -> u64 {
        match self {
            Edition::Core => MIN_ROOT_MIB_CORE,
            Edition::Tui => MIN_ROOT_MIB_TUI,
            Edition::Desktop => MIN_ROOT_MIB_DESKTOP,
        }
    }
}

/// One partition in a layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSpec {
    /// Mount point, e.g. `/`, `/boot`, `/home`. `None` for swap.
    pub mountpoint: Option<String>,
    /// Filesystem to create on the partition.
    pub fs: Filesystem,
    /// Size in MiB. `None` means "all remaining space" — exactly
    /// one partition in a layout may use it, and it must be last.
    pub size_mib: Option<u64>,
    /// Whether this partition is a LUKS2-encrypted volume
    /// (only meaningful for the root partition in Phase 9).
    pub encrypted: bool,
    /// GPT partition name (e.g. `EFI`, `dracos-root`).
    pub label: Option<String>,
}

/// How the target disk's space is divided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutKind {
    /// Erase the whole disk and install the guided layout
    /// ([`guided_erase_layout`]).
    EraseDisk,
    /// Install alongside a detected OS into existing free space
    /// or an empty partition. No shrinking (decision 4): the
    /// free region must already exist and be large enough.
    Alongside {
        /// First free sector of the region to use.
        free_start_sector: u64,
        /// Length of the free region in sectors.
        free_sectors: u64,
    },
    /// The user picked every partition by hand in the TUI.
    Manual { partitions: Vec<PartitionSpec> },
}

/// Everything the installer needs before it touches a disk.
///
/// The passphrase fields are `Option<String>`: `None` means "no
/// encryption". When encryption is requested, both must be
/// present and equal; validation enforces that. The plan never
/// serialises the passphrase into the install log.
#[derive(Debug, Clone)]
pub struct InstallPlan {
    /// Target disk device name, e.g. `vda`, `sda`, `nvme0n1`
    /// (no `/dev/` prefix, no partition suffix).
    pub disk: String,
    /// Size of the target disk in bytes, as probed.
    pub disk_size_bytes: u64,
    /// True when the machine boots via UEFI (an EFI system
    /// partition is then required).
    pub efi: bool,
    /// How the disk is laid out.
    pub layout: LayoutKind,
    /// Root filesystem for the install.
    pub root_fs: Filesystem,
    /// Whether the root partition is LUKS2-encrypted.
    pub encrypted: bool,
    /// LUKS passphrase, when `encrypted`. Never logged.
    pub encryption_passphrase: Option<String>,
    /// Confirmation of the LUKS passphrase.
    pub encryption_passphrase_confirm: Option<String>,
    /// Machine hostname (RFC 1034 shape).
    pub hostname: String,
    /// Timezone name, e.g. `Asia/Karachi`, `UTC`.
    pub timezone: String,
    /// Locale, e.g. `en_GB.UTF-8`.
    pub locale: String,
    /// Keyboard layout, e.g. `us`, `gb`.
    pub keyboard: String,
    /// Login name of the first (non-root) user.
    pub username: String,
    /// Display name of the first user, if given.
    pub user_full_name: Option<String>,
    /// Password for the first user.
    pub user_password: String,
    /// Whether a root password is set (otherwise root login is
    /// locked and the first user administers via `dracdo`).
    pub root_password_set: bool,
    /// Root password, when `root_password_set`. Like the LUKS
    /// passphrase it never lives in the plan file: the CLI fills
    /// it from `--root-password-file`, and it is never logged.
    pub root_password: Option<String>,
    /// Edition to install.
    pub edition: Edition,
}

impl InstallPlan {
    /// A plan with safe defaults for a guided erase install of
    /// the TUI edition on the named disk. Callers fill in the
    /// user-facing fields, then [`validate`] the result.
    pub fn guided(disk: &str, disk_size_bytes: u64, efi: bool) -> Self {
        InstallPlan {
            disk: disk.to_string(),
            disk_size_bytes,
            efi,
            layout: LayoutKind::EraseDisk,
            root_fs: Filesystem::Ext4,
            encrypted: false,
            encryption_passphrase: None,
            encryption_passphrase_confirm: None,
            hostname: "dracos".to_string(),
            timezone: "UTC".to_string(),
            locale: "en_GB.UTF-8".to_string(),
            keyboard: "us".to_string(),
            username: "drac".to_string(),
            user_full_name: None,
            user_password: String::new(),
            root_password_set: false,
            root_password: None,
            edition: Edition::Tui,
        }
    }

    /// The layout this plan will actually apply: the guided
    /// layout for `EraseDisk`/`Alongside`, the user's list for
    /// `Manual`. `Alongside` uses the guided partition *shape*
    /// sized to its free region (the region must fit it —
    /// checked by [`validate`]).
    pub fn partitions(&self) -> Vec<PartitionSpec> {
        match &self.layout {
            LayoutKind::Manual { partitions } => partitions.clone(),
            LayoutKind::EraseDisk => {
                guided_erase_layout(self.disk_size_bytes, self.efi, self.encrypted, self.root_fs)
            }
            LayoutKind::Alongside { .. } => {
                guided_erase_layout(self.disk_size_bytes, self.efi, self.encrypted, self.root_fs)
            }
        }
    }
}

/// Build the guided "erase disk" layout for a disk of
/// `disk_size_bytes`.
///
/// Order on disk: EFI system partition (UEFI only), `/boot`
/// (encrypted root only), swap, root (rest of the disk). The
/// root partition is the single `None`-sized (fill) entry and
/// is last. Sizes are fixed except root; a disk too small for
/// the fixed partitions plus the edition's minimum root yields
/// a layout `validate` rejects.
pub fn guided_erase_layout(
    disk_size_bytes: u64,
    efi: bool,
    encrypted: bool,
    root_fs: Filesystem,
) -> Vec<PartitionSpec> {
    let _ = disk_size_bytes;
    let mut parts = Vec::new();
    if efi {
        parts.push(PartitionSpec {
            mountpoint: Some("/boot/efi".to_string()),
            fs: Filesystem::Fat32,
            size_mib: Some(EFI_MIB),
            encrypted: false,
            label: Some("EFI".to_string()),
        });
    }
    if encrypted {
        parts.push(PartitionSpec {
            mountpoint: Some("/boot".to_string()),
            fs: Filesystem::Ext4,
            size_mib: Some(BOOT_MIB),
            encrypted: false,
            label: Some("dracos-boot".to_string()),
        });
    }
    parts.push(PartitionSpec {
        mountpoint: None,
        fs: Filesystem::Swap,
        size_mib: Some(SWAP_MIB),
        encrypted: false,
        label: Some("dracos-swap".to_string()),
    });
    parts.push(PartitionSpec {
        mountpoint: Some("/".to_string()),
        fs: root_fs,
        size_mib: None,
        encrypted,
        label: Some("dracos-root".to_string()),
    });
    parts
}

/// Validate a disk device name: a bare kernel device name such
/// as `vda`, `sda`, `nvme0n1`, `mmcblk0` — no path, no partition
/// suffix, no `..`, no whitespace. The installer builds
/// `/dev/<name>` from it, so anything else is refused.
pub fn validate_disk_name(disk: &str) -> Result<(), String> {
    if disk.is_empty() {
        return Err("no target disk selected".to_string());
    }
    if disk.contains('/') || disk.contains('.') || disk.contains(' ') {
        return Err(format!("disk name '{disk}' is not a bare device name"));
    }
    if !disk
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "disk name '{disk}' may only contain lowercase letters and digits"
        ));
    }
    // A partition suffix (`vda1`, `sda2`, `nvme0n1p1`) targets a
    // partition, not a disk: refuse, the guided layout writes a
    // whole-disk table.
    if disk.ends_with(|c: char| c.is_ascii_digit())
        && (disk.starts_with("sd")
            || disk.starts_with("vd")
            || disk.starts_with("hd")
            || disk.starts_with("xvd"))
    {
        return Err(format!(
            "disk name '{disk}' looks like a partition, not a disk"
        ));
    }
    Ok(())
}

/// RFC 1034/1123 hostname shape, same rules as
/// `dracsettings-tui::validate_hostname`: 1–63 characters,
/// letters, digits and hyphens, never leading or trailing
/// with a hyphen. (Re-implemented here so the installer
/// library does not depend on the TUI crate.)
pub fn validate_hostname(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 63 {
        return Err("hostname must be 1-63 characters".to_string());
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("hostname must not start or end with '-'".to_string());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("hostname may only contain letters, digits and '-'".to_string());
    }
    Ok(())
}

/// Timezone shape: `UTC`, or `Area/Zone` (optionally
/// `Area/Sub/Zone`) with no leading slash, no `..`, no empty
/// component, letters/digits/`_`/`-`/`+` only. The installer
/// does not ship a tzdata database, so it validates the shape
/// and lets the live system check the name exists.
pub fn validate_timezone(tz: &str) -> Result<(), String> {
    if tz.is_empty() {
        return Err("timezone must not be empty".to_string());
    }
    if tz.starts_with('/') || tz.contains("..") {
        return Err(format!("timezone '{tz}' is not a zone name"));
    }
    let parts: Vec<&str> = tz.split('/').collect();
    if parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
        return Err(format!("timezone '{tz}' is not a zone name"));
    }
    if !tz
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '_' || c == '-' || c == '+')
    {
        return Err(format!("timezone '{tz}' contains invalid characters"));
    }
    Ok(())
}

/// Locale shape: `ll_CC.UTF-8` (language + country, optional
/// `.codeset`, optional `@variant`). Only the shape is checked;
/// the installed system decides whether the locale exists.
pub fn validate_locale(locale: &str) -> Result<(), String> {
    let (base, _variant) = match locale.split_once('@') {
        Some((b, v)) if !v.is_empty() => (b, Some(v)),
        Some(_) => return Err(format!("locale '{locale}' has an empty variant")),
        None => (locale, None),
    };
    let lang_country = base.split('.').next().unwrap_or("");
    let mut it = lang_country.split('_');
    let lang = it.next().unwrap_or("");
    let country = it.next();
    if it.next().is_some() {
        return Err(format!("locale '{locale}' has too many '_' parts"));
    }
    if !(lang.len() == 2 || lang.len() == 3) || !lang.chars().all(|c| c.is_ascii_lowercase()) {
        return Err(format!(
            "locale '{locale}' must start with a 2-3 letter language"
        ));
    }
    if let Some(c) = country {
        if !(c.len() == 2 || c.len() == 3) || !c.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(format!("locale '{locale}' must have a 2-3 letter country"));
        }
    }
    Ok(())
}

/// Validate a whole plan, collecting every problem. Returns
/// `Ok(())` only when the plan is safe to apply. The checks,
/// in order: disk, size, layout shape, filesystem choice,
/// encryption, hostname, timezone, locale, keyboard, user.
pub fn validate(plan: &InstallPlan) -> Result<(), Vec<String>> {
    validate_inner(plan, true)
}

/// Validate a plan for `apply-layout` only: the same checks as
/// [`validate`] except the root password, which `apply-layout`
/// never sets — a plan that sets a root password is layout-valid
/// without `--root-password-file`; `install` still demands the
/// file (see `load_plan_with_secrets` in main.rs).
pub fn validate_layout(plan: &InstallPlan) -> Result<(), Vec<String>> {
    validate_inner(plan, false)
}

fn validate_inner(plan: &InstallPlan, check_root_password: bool) -> Result<(), Vec<String>> {
    let mut errs: Vec<String> = Vec::new();

    if let Err(e) = validate_disk_name(&plan.disk) {
        errs.push(e);
    }
    if plan.disk_size_bytes < MIN_DISK_BYTES {
        errs.push(format!(
            "disk is {} bytes; the installer needs at least {} bytes",
            plan.disk_size_bytes, MIN_DISK_BYTES
        ));
    }

    // --- layout shape ---
    let parts = plan.partitions();
    if parts.is_empty() {
        errs.push("layout has no partitions".to_string());
    }
    let fill_count = parts.iter().filter(|p| p.size_mib.is_none()).count();
    if fill_count != 1 {
        errs.push(format!(
            "layout must have exactly one fill-remaining partition, found {fill_count}"
        ));
    }
    if let Some(last) = parts.last() {
        if last.size_mib.is_some() {
            errs.push("the fill-remaining partition must be last".to_string());
        }
    }
    let mut seen_mounts: Vec<&str> = Vec::new();
    let mut has_root = false;
    let mut fixed_mib: u64 = 0;
    for p in &parts {
        if let Some(m) = &p.mountpoint {
            if !m.starts_with('/') {
                errs.push(format!("mount point '{m}' is not absolute"));
            }
            if seen_mounts.contains(&m.as_str()) {
                errs.push(format!("mount point '{m}' appears twice"));
            }
            seen_mounts.push(m.as_str());
            if m == "/" {
                has_root = true;
                if p.fs != plan.root_fs {
                    errs.push(format!(
                        "root partition uses {}, but the plan's root filesystem is {}",
                        p.fs.name(),
                        plan.root_fs.name()
                    ));
                }
                if p.encrypted != plan.encrypted {
                    errs.push("root partition encryption does not match the plan".to_string());
                }
            }
            if m == "/boot/efi" && p.fs != Filesystem::Fat32 {
                errs.push("the EFI system partition must be FAT32".to_string());
            }
        } else if p.fs != Filesystem::Swap {
            errs.push("only swap may have no mount point".to_string());
        }
        if p.fs == Filesystem::Swap && p.mountpoint.is_some() {
            errs.push("swap must not have a mount point".to_string());
        }
        if p.encrypted && p.mountpoint.as_deref() != Some("/") {
            errs.push("only the root partition may be encrypted in Phase 9".to_string());
        }
        if let Some(size) = p.size_mib {
            fixed_mib = fixed_mib.saturating_add(size);
        }
    }
    if !has_root {
        errs.push("layout has no root (/) partition".to_string());
    }
    if plan.efi && !seen_mounts.contains(&"/boot/efi") {
        errs.push("UEFI boot requires an EFI system partition (/boot/efi)".to_string());
    }
    if plan.encrypted && !seen_mounts.contains(&"/boot") {
        errs.push("an encrypted root requires a separate unencrypted /boot".to_string());
    }
    // Root must fit: fixed partitions + edition minimum, in MiB.
    let disk_mib = plan.disk_size_bytes / (1024 * 1024);
    let min_root = plan.edition.min_root_mib();
    if disk_mib < fixed_mib.saturating_add(min_root) {
        errs.push(format!(
            "disk is {disk_mib} MiB; the layout needs at least {} MiB ({} MiB fixed + {} MiB root for {:?})",
            fixed_mib + min_root,
            fixed_mib,
            min_root,
            plan.edition
        ));
    }
    // Root filesystem must be installable.
    match plan.root_fs {
        Filesystem::Ext4 | Filesystem::Btrfs | Filesystem::Xfs => {}
        Filesystem::Fat32 => errs.push("root cannot be FAT32".to_string()),
        Filesystem::Swap => errs.push("root cannot be swap".to_string()),
    }
    // Alongside: the free region must fit the fixed partitions +
    // the edition minimum root, plus 1 MiB of slack for the
    // 1 MiB partition alignment `compute_layout` applies (the
    // region start rounds up to the next boundary).
    if let LayoutKind::Alongside {
        free_start_sector,
        free_sectors,
    } = &plan.layout
    {
        if *free_start_sector == 0 {
            errs.push("alongside free region starts at sector 0".to_string());
        }
        let free_mib = free_sectors.saturating_mul(512) / (1024 * 1024);
        if free_mib < fixed_mib.saturating_add(min_root).saturating_add(1) {
            errs.push(format!(
                "alongside free region is {free_mib} MiB; the install needs at least {} MiB",
                fixed_mib + min_root + 1
            ));
        }
    }

    // --- encryption ---
    if plan.encrypted {
        match (
            &plan.encryption_passphrase,
            &plan.encryption_passphrase_confirm,
        ) {
            (Some(p), Some(c)) => {
                if p != c {
                    errs.push("encryption passphrases do not match".to_string());
                }
                if p.len() < MIN_PASSPHRASE_LEN {
                    errs.push(format!(
                        "encryption passphrase must be at least {MIN_PASSPHRASE_LEN} characters"
                    ));
                }
            }
            _ => errs.push(
                "an encrypted install needs an encryption passphrase (entered twice)".to_string(),
            ),
        }
    } else if plan.encryption_passphrase.is_some() || plan.encryption_passphrase_confirm.is_some() {
        errs.push("encryption passphrase given but encryption is off".to_string());
    }

    // --- identity ---
    if let Err(e) = validate_hostname(&plan.hostname) {
        errs.push(e);
    }
    if let Err(e) = validate_timezone(&plan.timezone) {
        errs.push(e);
    }
    if let Err(e) = validate_locale(&plan.locale) {
        errs.push(e);
    }
    if plan.keyboard.is_empty() || plan.keyboard.len() > 16 {
        errs.push("keyboard layout must be 1-16 characters".to_string());
    }
    if let Err(e) = validate_name(&plan.username) {
        errs.push(format!("username: {e}"));
    }
    if RESERVED_USERNAMES.contains(&plan.username.as_str()) {
        errs.push(format!("username '{}' is reserved", plan.username));
    }
    if let Err(e) = check_password_policy(&plan.user_password, &plan.username) {
        errs.push(format!("user password: {e}"));
    }
    if let Some(full) = &plan.user_full_name {
        if full.is_empty() || full.len() > 64 || full.contains('\n') || full.contains(':') {
            errs.push("full name must be 1-64 characters without ':' or newline".to_string());
        }
    }
    // Root password: present exactly when one is to be set, and
    // it must pass the same policy as the user password. The
    // value itself is never logged (see install.rs). Skipped for
    // layout validation: `apply-layout` never sets users.
    if check_root_password {
        match (plan.root_password_set, &plan.root_password) {
            (true, Some(p)) => {
                if let Err(e) = check_password_policy(p, "root") {
                    errs.push(format!("root password: {e}"));
                }
            }
            (true, None) => errs.push(
                "root_password_set is true but no root password was given (use --root-password-file)"
                    .to_string(),
            ),
            (false, Some(_)) => {
                errs.push("root password given but root_password_set is false".to_string())
            }
            (false, None) => {}
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_plan() -> InstallPlan {
        let mut p = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        p.user_password = "correct-horse".to_string();
        p
    }

    #[test]
    fn guided_defaults_validate() {
        assert!(validate(&good_plan()).is_ok());
    }

    /// Phase 14 M1: the Desktop edition's group list and minimum
    /// root size, and the validation that enforces the minimum
    /// through the disk size (an 8 GiB disk fits; a 2 GiB disk
    /// does not — fixed partitions + 2048 MiB root).
    #[test]
    fn desktop_edition_groups_and_min_root() {
        assert_eq!(Edition::Core.extra_groups(), &[] as &[&str]);
        assert_eq!(Edition::Tui.extra_groups(), &["drac-tui"]);
        assert_eq!(Edition::Desktop.extra_groups(), &["drac-tui", "drac-gui"]);
        assert_eq!(Edition::Core.min_root_mib(), 1024);
        assert_eq!(Edition::Tui.min_root_mib(), 1536);
        assert_eq!(Edition::Desktop.min_root_mib(), 2048);
        let mut desktop = good_plan();
        desktop.edition = Edition::Desktop;
        assert!(validate(&desktop).is_ok());
        let mut small = InstallPlan::guided("vda", 2 * 1024 * 1024 * 1024, true);
        small.edition = Edition::Desktop;
        let errs = validate(&small).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("2048")),
            "expected a 2048 MiB root complaint, got {errs:?}"
        );
    }

    #[test]
    fn guided_layout_shape_bios_plain() {
        let parts = guided_erase_layout(8 * 1024 * 1024 * 1024, false, false, Filesystem::Ext4);
        assert_eq!(parts.len(), 2); // swap + root
        assert_eq!(parts[0].fs, Filesystem::Swap);
        assert_eq!(parts[1].mountpoint.as_deref(), Some("/"));
        assert!(parts[1].size_mib.is_none());
    }

    #[test]
    fn guided_layout_shape_uefi_encrypted() {
        let parts = guided_erase_layout(8 * 1024 * 1024 * 1024, true, true, Filesystem::Btrfs);
        assert_eq!(parts.len(), 4); // efi + boot + swap + root
        assert_eq!(parts[0].mountpoint.as_deref(), Some("/boot/efi"));
        assert_eq!(parts[1].mountpoint.as_deref(), Some("/boot"));
        assert_eq!(parts[1].encrypted, false);
        assert_eq!(parts[3].encrypted, true);
        assert_eq!(parts[3].fs, Filesystem::Btrfs);
    }

    #[test]
    fn disk_name_rejects_partitions_and_paths() {
        assert!(validate_disk_name("vda").is_ok());
        assert!(validate_disk_name("nvme0n1").is_ok());
        assert!(validate_disk_name("vda1").is_err());
        assert!(validate_disk_name("sda2").is_err());
        assert!(validate_disk_name("/dev/vda").is_err());
        assert!(validate_disk_name("").is_err());
        assert!(validate_disk_name("VDA").is_err());
    }

    #[test]
    fn hostname_rules() {
        assert!(validate_hostname("dracos").is_ok());
        assert!(validate_hostname("ok-host-1").is_ok());
        assert!(validate_hostname("").is_err());
        assert!(validate_hostname("-bad").is_err());
        assert!(validate_hostname("bad-").is_err());
        assert!(validate_hostname("bad_host").is_err());
    }

    #[test]
    fn timezone_and_locale_rules() {
        assert!(validate_timezone("Asia/Karachi").is_ok());
        assert!(validate_timezone("UTC").is_ok());
        assert!(validate_timezone("America/Argentina/Buenos_Aires").is_ok());
        assert!(validate_timezone("/etc/passwd").is_err());
        assert!(validate_timezone("A/../../B").is_err());
        assert!(validate_locale("en_GB.UTF-8").is_ok());
        assert!(validate_locale("de_DE").is_ok());
        assert!(validate_locale("english").is_err());
        assert!(validate_locale("en_US.UTF-8@euro").is_ok());
    }

    #[test]
    fn small_disk_rejected() {
        let mut p = good_plan();
        p.disk_size_bytes = 512 * 1024 * 1024;
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("at least")));
    }

    #[test]
    fn encryption_needs_matching_passphrase() {
        let mut p = good_plan();
        p.encrypted = true;
        p.encryption_passphrase = Some("short".to_string());
        p.encryption_passphrase_confirm = Some("short".to_string());
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("at least 8")));
        p.encryption_passphrase = Some("long-enough-pass".to_string());
        p.encryption_passphrase_confirm = Some("different-pass".to_string());
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("do not match")));
        p.encryption_passphrase_confirm = Some("long-enough-pass".to_string());
        assert!(validate(&p).is_ok());
    }

    #[test]
    fn root_password_set_without_password_is_layout_valid_but_not_install_valid() {
        // Phase 9 M3 verify run 2: apply-layout refused a plan
        // with root_password_set and no --root-password-file,
        // although layout never sets users. Layout validation
        // must accept it; full validation (install) must not.
        let mut p = good_plan();
        p.root_password_set = true;
        p.root_password = None;
        assert!(validate_layout(&p).is_ok());
        let errs = validate(&p).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| e.contains("root_password_set is true but no root password")));
        p.root_password = Some("root-secret-1".to_string());
        assert!(validate(&p).is_ok());
        assert!(validate_layout(&p).is_ok());
    }

    #[test]
    fn reserved_username_and_bad_user_password() {
        let mut p = good_plan();
        p.username = "root".to_string();
        assert!(validate(&p).is_err());
        let mut p = good_plan();
        p.username = "Drac".to_string();
        assert!(validate(&p).is_err());
        let mut p = good_plan();
        p.user_password = "drac".to_string(); // == username, too short
        assert!(validate(&p).is_err());
    }

    #[test]
    fn alongside_too_small_is_rejected() {
        let mut p = good_plan();
        p.layout = LayoutKind::Alongside {
            free_start_sector: 2048,
            free_sectors: 1024, // 512 KiB
        };
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("free region")));
    }

    #[test]
    fn manual_layout_must_have_root_and_one_fill() {
        let mut p = good_plan();
        p.layout = LayoutKind::Manual {
            partitions: vec![PartitionSpec {
                mountpoint: Some("/home".to_string()),
                fs: Filesystem::Ext4,
                size_mib: Some(1024),
                encrypted: false,
                label: None,
            }],
        };
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("no root")));
        assert!(errs.iter().any(|e| e.contains("fill-remaining")));
    }

    #[test]
    fn efi_without_efi_partition_is_rejected() {
        let mut p = good_plan();
        p.layout = LayoutKind::Manual {
            partitions: vec![PartitionSpec {
                mountpoint: Some("/".to_string()),
                fs: Filesystem::Ext4,
                size_mib: None,
                encrypted: false,
                label: None,
            }],
        };
        let errs = validate(&p).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("EFI system partition")));
    }
}
