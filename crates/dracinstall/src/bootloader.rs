//! `dracinstall bootloader` (Phase 9 M4): install GRUB2 built
//! from source into the target system and generate `grub.cfg`.
//!
//! Two modes, chosen by the plan + applied layout (they must
//! agree — a GPT layout is UEFI, an MBR layout is BIOS):
//! * BIOS (`i386-pc`): our built `grub-install` writes boot.img
//!   into the MBR and core.img into the post-MBR gap the M2
//!   layout reserves, and installs the modules under
//!   `<target>/boot/grub/i386-pc`.
//! * UEFI (`x86_64-efi`): our built `grub-mkimage` builds
//!   `grubx64.efi` (prefix `/EFI/dracos`) into the EFI system
//!   partition, copied to the fallback `EFI/BOOT/BOOTX64.EFI`
//!   that OVMF boots, with `grub.cfg` in `/EFI/dracos`.
//!
//! The GRUB tools are NEVER the host's Debian binaries (design
//! decision 3): they come from the from-source build
//! (`build/phase9/grub/{pc,efi}`), whose location is a
//! [`BootloaderConfig`] field so tests and the live media can
//! point at it. The defaults are the paths the M5 live media
//! builder installs the built GRUB to.
//!
//! `grub.cfg` generation is pure ([`generate_grub_cfg`]): the
//! dracOS entry first (default), then one chainloader entry per
//! detected other OS that names a bootable EFI file. An OS with
//! no bootable EFI evidence is SKIPPED, never guessed — the
//! skipped entries are returned so the caller can log them.
//! The kernel/initrd are discovered in the target root's
//! `/boot` ([`find_kernel`]). The CLI `bootloader` command
//! still expects the caller to have staged them there first
//! (the M5 CLI flow stages from the shell between `install`
//! and `bootloader`), so a missing kernel is an error naming
//! that staging step, not a silent fallback. The install
//! engine sets [`BootloaderConfig::kernel_dir`] instead:
//! [`install_bootloader`] then stages the pair itself
//! ([`stage_kernel`]) before looking for it — the TUI fuses
//! install + bootloader into one run with no shell step in
//! between, so there is nowhere else for the staging to
//! happen (M6 verify run 3: the fused engine failed at
//! `bootloader-kernel` on an empty `/boot`).
//!
//! GRUB path rules the generator relies on: when `/boot` is a
//! separate partition (the LUKS layout), the kernel is addressed
//! as `/vmlinuz-…` on that partition; otherwise it is
//! `/boot/vmlinuz-…` on the root partition. The entry sets the
//! root with `search --fs-uuid` on the partition that holds
//! `/boot`, so the same config works whether the ESP, `/boot`
//! and `/` are one disk or several.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::apply::{AppliedLayout, TableKind};
use crate::dualboot::DetectedOs;
use crate::log::InstallLog;
use crate::plan::InstallPlan;
use crate::progress::{emit, ProgressEvent, ProgressSender, PHASE_BOOTLOADER, PHASE_BOOT_MENU};

/// Default install path of the built GRUB BIOS tree on the
/// live media (M5 installs the `build/phase9/grub/pc` prefix
/// here).
pub const DEFAULT_GRUB_PC_DIR: &str = "/usr/share/dracos/grub/pc";

/// Default install path of the built GRUB UEFI tree on the
/// live media.
pub const DEFAULT_GRUB_EFI_DIR: &str = "/usr/share/dracos/grub/efi";

/// Modules baked into the UEFI `grubx64.efi` (explicit —
// `grub-mkimage` does no auto-detection). `normal` pulls its
/// own dependencies; the filesystem modules cover every root
/// filesystem the installer can create, and `search_fs_uuid`
/// is what the generated config uses to find `/boot`.
pub const EFI_MODULES: &[&str] = &[
    "part_gpt",
    "part_msdos",
    "fat",
    "ext2",
    "btrfs",
    "xfs",
    "normal",
    "linux",
    "search",
    "search_fs_uuid",
    "configfile",
    "chain",
    "echo",
];

/// Which bootloader mode was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    Bios,
    Uefi,
}

impl BootMode {
    pub fn name(&self) -> &'static str {
        match self {
            BootMode::Bios => "bios",
            BootMode::Uefi => "uefi",
        }
    }
}

/// Runtime configuration for [`install_bootloader`].
#[derive(Debug, Clone)]
pub struct BootloaderConfig {
    /// Directory holding the built GRUB BIOS tree
    /// (`sbin/grub-install`, `lib/grub/i386-pc`).
    pub grub_pc_dir: PathBuf,
    /// Directory holding the built GRUB UEFI tree
    /// (`bin/grub-mkimage`, `lib/grub/x86_64-efi`).
    pub grub_efi_dir: PathBuf,
    /// Directory holding the live kernel + initrd to stage
    /// into `<target>/boot` before the bootloader step
    /// ([`stage_kernel`]). `Some` on the engine path (the TUI
    /// passes the live media's `/boot`, `/mnt/cdrom/boot` by
    /// default); `None` means the caller staged the kernel
    /// already — the CLI `bootloader` command, whose contract
    /// is that the kernel is in `/boot` before it runs.
    pub kernel_dir: Option<PathBuf>,
    /// GRUB menu timeout in seconds (default 5).
    pub timeout_secs: u32,
    /// Where the install engine sends progress events (M6):
    /// `Started`/`Finished` for the bootloader and boot-menu
    /// phases. `None` means "no front-end attached".
    pub progress: Option<ProgressSender>,
    /// Print the steps without installing or writing anything.
    pub dry_run: bool,
}

impl BootloaderConfig {
    pub fn defaults() -> Self {
        BootloaderConfig {
            grub_pc_dir: PathBuf::from(DEFAULT_GRUB_PC_DIR),
            grub_efi_dir: PathBuf::from(DEFAULT_GRUB_EFI_DIR),
            kernel_dir: None,
            timeout_secs: 5,
            progress: None,
            dry_run: false,
        }
    }
}

/// What [`install_bootloader`] installed.
#[derive(Debug, Clone)]
pub struct InstalledBootloader {
    pub mode: BootMode,
    /// Kernel file name as found in the target `/boot`, e.g.
    /// `vmlinuz-6.18.65-dracos`.
    pub kernel: String,
    /// Initrd file name, when one was found.
    pub initrd: Option<String>,
    /// Where `grub.cfg` was written (inside the target root).
    pub cfg_path: PathBuf,
    /// Menu entries written (dracOS + dual-boot).
    pub entries: usize,
    /// Other OSes skipped (no bootable EFI evidence), with the
    /// reason each was skipped.
    pub skipped: Vec<String>,
}

/// Kernel + initrd found in a target root's `/boot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelFiles {
    /// Kernel file name, e.g. `vmlinuz-6.18.65-dracos`.
    pub kernel: String,
    /// Initrd file name, e.g. `initrd.img-6.18.65-dracos`.
    pub initrd: Option<String>,
}

/// Find the kernel (and matching initrd) in a `/boot`-shaped
/// directory `dir`: the `vmlinuz-*` with the greatest version
/// suffix wins (the live media stages exactly one; a second
/// one means a re-install staged a newer kernel). The initrd
/// must carry the same suffix; a kernel with no matching
/// initrd is reported as kernel-only — the caller decides
/// whether that is acceptable (plain root) or an error (LUKS
/// root, or staging, where the pair must travel together).
pub fn find_kernel_in(dir: &Path) -> Result<KernelFiles, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut kernels: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if name.starts_with("vmlinuz-") && name.len() > "vmlinuz-".len() {
            kernels.push(name);
        }
    }
    kernels.sort();
    let kernel = kernels
        .pop()
        .ok_or_else(|| format!("no vmlinuz-* kernel in {}", dir.display()))?;
    let suffix = &kernel["vmlinuz-".len()..];
    let initrd_name = format!("initrd.img-{suffix}");
    let initrd = if dir.join(&initrd_name).is_file() {
        Some(initrd_name)
    } else {
        None
    };
    Ok(KernelFiles { kernel, initrd })
}

/// Find the kernel (and matching initrd) in `<target>/boot`
/// (see [`find_kernel_in`]). A missing kernel names the
/// staging step the M5 CLI flow performs by hand, so the
/// operator knows what to fix; any other read error is
/// reported as-is.
pub fn find_kernel(target_root: &Path) -> Result<KernelFiles, String> {
    let boot = target_root.join("boot");
    find_kernel_in(&boot).map_err(|e| {
        if e.starts_with("no vmlinuz-* kernel in ") {
            format!(
                "{e} — the live media stages the kernel into /boot before the bootloader step (Phase 9 M5)"
            )
        } else {
            e
        }
    })
}

/// Stage the live kernel + initrd into `<target>/boot`
/// (Phase 9 M6, step 2): copy the pair [`find_kernel_in`]
/// selects from `kernel_dir` (`vmlinuz-*` + the matching
/// `initrd.img-*`) into the target root's `/boot`, creating
/// it. The engine calls this through [`install_bootloader`]
/// when [`BootloaderConfig::kernel_dir`] is set; the CLI
/// `bootloader` command never calls it (its contract is that
/// the caller staged first). A kernel with no matching initrd
/// is an error here — the live media always ships the pair,
/// and a LUKS root cannot boot without the unlock prompt in
/// the initramfs — as is a missing or unreadable kernel dir.
/// A dry run must not copy anything: the caller guards that.
pub fn stage_kernel(
    kernel_dir: &Path,
    target_root: &Path,
    log: &InstallLog,
) -> Result<KernelFiles, String> {
    let fail = |detail: &str| -> String {
        let _ = log.record("stage-kernel", false, detail);
        format!("stage-kernel: {detail}")
    };
    let pair = find_kernel_in(kernel_dir).map_err(|e| fail(&e))?;
    let initrd = pair.initrd.clone().ok_or_else(|| {
        fail(&format!(
            "kernel {} in {} has no matching initrd.img-* — the live media stages the pair",
            pair.kernel,
            kernel_dir.display()
        ))
    })?;
    let boot = target_root.join("boot");
    std::fs::create_dir_all(&boot).map_err(|e| fail(&format!("create {}: {e}", boot.display())))?;
    for name in [&pair.kernel, &initrd] {
        let src = kernel_dir.join(name);
        let dst = boot.join(name);
        let bytes = std::fs::copy(&src, &dst)
            .map_err(|e| fail(&format!("copy {} -> {}: {e}", src.display(), dst.display())))?;
        let _ = log.record(
            "stage-kernel",
            true,
            &format!("staged {name} into /boot ({bytes} bytes)"),
        );
    }
    Ok(pair)
}

/// A GRUB path (kernel, initrd, chainloader target): absolute,
/// under `/boot` or `/EFI`, no whitespace, quotes, backslashes
/// or control characters. Anything else is foreign data and is
/// refused, never quoted into the config.
fn valid_grub_path(path: &str) -> bool {
    if !path.starts_with('/') {
        return false;
    }
    path.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '+' | '='))
}

/// A kernel command line: one line, no control characters, no
/// `#` (which would comment out the rest of the `linux` line
/// in GRUB). The line comes from our own `/etc/dracos/cmdline`,
/// but it is validated here anyway — a hand-edited cmdline
/// must not smuggle a second GRUB command into the config.
fn valid_cmdline(cmdline: &str) -> bool {
    !cmdline.is_empty()
        && cmdline
            .chars()
            .all(|c| !c.is_control() && c != '#' && c != '\n' && c != '\r')
}

/// A menu-entry title: printable, no single quote (titles are
/// single-quoted in the config), no control characters.
fn valid_title(title: &str) -> bool {
    !title.is_empty()
        && title
            .chars()
            .all(|c| !c.is_control() && c != '\'' && c != '\n' && c != '\r')
}

/// The partition that holds `/boot`: a separate `/boot`
/// partition when the layout has one, otherwise the root
/// partition. Returns (partition, grub path prefix): the
/// kernel is `/vmlinuz-…` on a separate `/boot`, and
/// `/boot/vmlinuz-…` on the root partition.
fn boot_partition(
    layout: &AppliedLayout,
) -> Result<(&crate::apply::AppliedPartition, &str), String> {
    let root = layout
        .partitions
        .iter()
        .find(|p| p.spec.mountpoint.as_deref() == Some("/"))
        .ok_or("applied layout has no root partition".to_string())?;
    match layout
        .partitions
        .iter()
        .find(|p| p.spec.mountpoint.as_deref() == Some("/boot"))
    {
        Some(boot) => Ok((boot, "")),
        None => Ok((root, "/boot")),
    }
}

/// The result of [`generate_grub_cfg`]: the config text plus
/// the other OSes that were skipped (and why).
#[derive(Debug, Clone)]
pub struct GeneratedGrubCfg {
    pub text: String,
    pub skipped: Vec<String>,
}

/// Generate `grub.cfg` for an installed system. Pure — no disk
/// is touched.
///
/// * The dracOS entry is first (`set default=0`), with
///   `search --fs-uuid` for the partition holding `/boot`,
///   then `linux <kernel> <cmdline>` and `initrd` when one
///   was found.
/// * One chainloader entry per detected other OS that names a
///   bootable EFI file in its evidence
///   (`EFI/Microsoft/Boot/bootmgfw.efi`,
///   `EFI/<vendor>/grubx64.efi`): `search --file` finds the
///   partition holding it, then `chainloader` runs it.
/// * An OS with no bootable EFI evidence is skipped, never
///   guessed, and listed in `skipped`.
pub fn generate_grub_cfg(
    cmdline: &str,
    kernel: &KernelFiles,
    layout: &AppliedLayout,
    others: &[DetectedOs],
    timeout_secs: u32,
) -> Result<GeneratedGrubCfg, String> {
    let cmdline = cmdline.trim();
    if !valid_cmdline(cmdline) {
        return Err(
            "kernel command line is empty or contains a control character or '#'".to_string(),
        );
    }
    let kernel_path = format!("/boot/{}", kernel.kernel);
    if !valid_grub_path(&kernel_path) {
        return Err(format!("unsafe kernel path: {}", kernel.kernel));
    }
    if let Some(initrd) = &kernel.initrd {
        let initrd_path = format!("/boot/{initrd}");
        if !valid_grub_path(&initrd_path) {
            return Err(format!("unsafe initrd path: {initrd}"));
        }
    }
    let (boot_part, boot_prefix) = boot_partition(layout)?;
    let search_uuid = boot_part.uuid.as_deref().ok_or(
        "the partition holding /boot has no filesystem UUID (apply_layout did not read it back)"
            .to_string(),
    )?;
    if search_uuid.contains(char::is_whitespace) || search_uuid.contains('\'') {
        return Err("unsafe filesystem UUID for /boot".to_string());
    }
    let kernel_grub_path = format!("{boot_prefix}/{}", kernel.kernel);
    let initrd_grub_path = kernel.initrd.as_ref().map(|i| format!("{boot_prefix}/{i}"));

    let mut out = String::new();
    out.push_str("# Generated by dracinstall — do not edit by hand.\n");
    out.push_str("# Re-run `dracinstall bootloader` to regenerate.\n");
    out.push_str(&format!("set timeout={timeout_secs}\n"));
    out.push_str("set default=0\n");
    out.push('\n');
    out.push_str("menuentry 'dracOS' {\n");
    out.push_str(&format!(
        "    search --no-floppy --fs-uuid --set=root {search_uuid}\n"
    ));
    out.push_str(&format!("    linux {kernel_grub_path} {cmdline}\n"));
    if let Some(initrd) = &initrd_grub_path {
        out.push_str(&format!("    initrd {initrd}\n"));
    }
    out.push_str("}\n");

    let mut skipped = Vec::new();
    for os in others {
        // The chainloader target is the first EFI evidence path
        // that names a .efi file under EFI/ (the detector only
        // records such paths as boot evidence).
        let target = os.evidence.iter().find(|e| {
            let lower = e.to_ascii_lowercase();
            lower.starts_with("efi/") && lower.ends_with(".efi")
        });
        let Some(target) = target else {
            skipped.push(format!(
                "{} on {}: no bootable EFI file in its evidence",
                os.name, os.partition
            ));
            continue;
        };
        let chain_path = format!("/{target}");
        if !valid_grub_path(&chain_path) {
            skipped.push(format!(
                "{} on {}: unsafe EFI path {}",
                os.name, os.partition, target
            ));
            continue;
        }
        let title = format!("{} (on {})", os.name, os.partition);
        if !valid_title(&title) {
            skipped.push(format!(
                "{} on {}: unsafe menu title",
                os.name, os.partition
            ));
            continue;
        }
        out.push('\n');
        out.push_str(&format!("menuentry '{title}' {{\n"));
        out.push_str(&format!(
            "    search --no-floppy --file --set=root {chain_path}\n"
        ));
        out.push_str("    chainloader ");
        out.push_str(&chain_path);
        out.push('\n');
        out.push_str("}\n");
    }
    Ok(GeneratedGrubCfg { text: out, skipped })
}

/// Run one GRUB tool, capturing its output. The command line
/// is logged (it contains no secrets); on failure the error
/// carries the tool's stderr tail.
/// Arguments for the BIOS `grub-install` call. The `--directory`
/// flag is load-bearing: grub-install resolves its module directory
/// from the prefix baked in at GRUB build time, so without it the
/// tool looks for modinfo.sh under the build host path and fails
/// whenever the trees were staged elsewhere (live media, M5 run 4).
fn bios_grub_install_args(cfg: &BootloaderConfig, boot_dir: &Path, disk_dev: &str) -> Vec<String> {
    vec![
        "--target=i386-pc".to_string(),
        format!(
            "--directory={}",
            cfg.grub_pc_dir.join("lib/grub/i386-pc").display()
        ),
        format!("--boot-directory={}", boot_dir.display()),
        disk_dev.to_string(),
    ]
}

fn run_grub_tool(
    bin: &Path,
    args: &[String],
    log: &InstallLog,
    step: &str,
) -> Result<String, String> {
    let fail = |detail: &str| -> String {
        let _ = log.record(step, false, detail);
        format!("{step}: {detail}")
    };
    let out = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail(&format!("run {}: {e}", bin.display())))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    if out.status.success() {
        let _ = log.record(step, true, text.trim());
        Ok(text)
    } else {
        let tail: String = text.lines().rev().take(5).collect::<Vec<_>>().join("\n");
        Err(fail(&format!(
            "{} exited {}: {tail}",
            args.join(" "),
            out.status
        )))
    }
}

/// Write `text` to `path` (creating parent directories),
/// recording the step in the install log.
fn write_file(path: &Path, text: &str, log: &InstallLog, step: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("{step}: create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{step}: write {}: {e}", path.display()))?;
    let _ = log.record(step, true, &format!("wrote {}", path.display()));
    Ok(())
}

/// The EFI system partition as mounted in the target root:
/// the layout's `/boot/efi` partition, mounted at
/// `<target>/boot/efi` by `apply_layout`.
fn esp_dir(layout: &AppliedLayout) -> Result<PathBuf, String> {
    let esp = layout
        .partitions
        .iter()
        .find(|p| p.spec.mountpoint.as_deref() == Some("/boot/efi"));
    match esp {
        Some(_) => Ok(layout.target_root.join("boot/efi")),
        None => {
            Err("UEFI install needs an EFI system partition (/boot/efi) in the layout".to_string())
        }
    }
}

/// Install the bootloader into a target root prepared by
/// `apply_layout` and populated by `install_system`: read the
/// kernel command line from `<target>/etc/dracos/cmdline`,
/// discover the kernel in `<target>/boot`, generate
/// `grub.cfg`, and install GRUB for the layout's mode
/// (BIOS for MBR, UEFI for GPT).
///
/// The GRUB tools are the from-source build named in `cfg`
/// — never the host's binaries. On failure the error names
/// the step; a half-installed bootloader is re-runnable
/// (install again from the same plan).
/// Read exactly the first 512-byte sector of a device or image
/// file. This is the MBR boot-code proof: it must never read the
/// whole device (see the call site — `fs::read` on a 4 GiB loop
/// image OOM-killed dracinstall in the M4 verify run 2).
fn read_first_sector(path: &Path) -> Result<[u8; 512], String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut sector = [0u8; 512];
    f.read_exact(&mut sector)
        .map_err(|e| format!("read first sector of {}: {e}", path.display()))?;
    Ok(sector)
}

pub fn install_bootloader(
    plan: &InstallPlan,
    layout: &AppliedLayout,
    others: &[DetectedOs],
    cfg: &BootloaderConfig,
    log: &InstallLog,
) -> Result<InstalledBootloader, String> {
    let fail = |step: &str, detail: &str| -> String {
        let _ = log.record(step, false, detail);
        format!("{step}: {detail}")
    };
    if layout.dry_run {
        return Err(fail(
            "bootloader",
            "cannot install a bootloader into a dry-run layout (no target tree was mounted)",
        ));
    }
    if !layout.target_root.is_dir() {
        return Err(fail(
            "bootloader",
            &format!(
                "target root {} is not a directory",
                layout.target_root.display()
            ),
        ));
    }
    // The plan and the layout must agree on firmware: GPT is
    // UEFI, MBR is BIOS. A mismatch means the layout came from
    // a different plan than the one being installed.
    let mode = match (plan.efi, layout.table_kind) {
        (true, TableKind::Gpt) => BootMode::Uefi,
        (false, TableKind::Mbr) => BootMode::Bios,
        (true, TableKind::Mbr) => {
            return Err(fail(
                "bootloader",
                "plan is UEFI but the layout is MBR (GPT expected)",
            ));
        }
        (false, TableKind::Gpt) => {
            return Err(fail(
                "bootloader",
                "plan is BIOS but the layout is GPT (MBR expected)",
            ));
        }
    };
    let _ = log.record(
        "bootloader-mode",
        true,
        &format!(
            "mode {} (plan efi={}, table {})",
            mode.name(),
            plan.efi,
            layout.table_kind.name()
        ),
    );
    // Kernel command line (written by install_system).
    let cmdline_path = layout.target_root.join("etc/dracos/cmdline");
    let cmdline = std::fs::read_to_string(&cmdline_path).map_err(|e| {
        fail(
            "bootloader-cmdline",
            &format!("read {}: {e}", cmdline_path.display()),
        )
    })?;
    let cmdline = cmdline.trim().to_string();
    if cmdline.is_empty() {
        return Err(fail(
            "bootloader-cmdline",
            "/etc/dracos/cmdline is empty (install_system did not run?)",
        ));
    }
    // Stage the live kernel when the engine asked for it
    // (kernel_dir set): the TUI fuses install + bootloader
    // into one run, so nothing stages the kernel between
    // them — without this the step below fails on an empty
    // /boot (M6 verify run 3). The CLI leaves kernel_dir
    // unset and stages from the shell instead; a dry run
    // copies nothing (its fixture stages the kernel itself).
    if let Some(dir) = &cfg.kernel_dir {
        if !cfg.dry_run {
            emit(
                &cfg.progress,
                ProgressEvent::Detail("Staging the kernel".to_string()),
            );
            stage_kernel(dir, &layout.target_root, log)?;
        }
    }
    // Kernel + initrd in the target /boot.
    let kernel = find_kernel(&layout.target_root).map_err(|e| fail("bootloader-kernel", &e))?;
    // An encrypted root cannot boot without an initramfs: the
    // unlock prompt lives in it (design decision 8).
    let root_encrypted = layout
        .partitions
        .iter()
        .any(|p| p.spec.mountpoint.as_deref() == Some("/") && p.spec.encrypted);
    if root_encrypted && kernel.initrd.is_none() {
        return Err(fail(
            "bootloader-kernel",
            "encrypted root needs an initrd in /boot (the LUKS unlock prompt lives in the initramfs)",
        ));
    }
    let generated = generate_grub_cfg(&cmdline, &kernel, layout, others, cfg.timeout_secs)
        .map_err(|e| fail("bootloader-cfg", &e))?;
    let entries = 1 + others.len() - generated.skipped.len();
    if cfg.dry_run {
        let _ = log.record(
            "dry-run",
            true,
            &format!(
                "would install {} bootloader: kernel {}, initrd {}, {} entries, grub.cfg:\n{}",
                mode.name(),
                kernel.kernel,
                kernel.initrd.as_deref().unwrap_or("(none)"),
                entries,
                generated.text
            ),
        );
        return Ok(InstalledBootloader {
            mode,
            kernel: kernel.kernel,
            initrd: kernel.initrd,
            cfg_path: layout.target_root.join("boot/grub/grub.cfg"),
            entries,
            skipped: generated.skipped,
        });
    }
    // grub-install/grub-mkimage runs first, grub.cfg is written
    // inside the match below: the two phases are coarse by
    // design — the TUI shows the bootloader running while both
    // happen, then the boot menu completing with it.
    emit(&cfg.progress, ProgressEvent::Started(PHASE_BOOTLOADER));
    let cfg_path = match mode {
        BootMode::Bios => {
            let boot_dir = layout.target_root.join("boot");
            let grub_install = cfg.grub_pc_dir.join("sbin/grub-install");
            if !grub_install.is_file() {
                return Err(fail(
                    "bootloader-bios",
                    &format!(
                        "built grub-install not found at {} (GRUB was not built, or --grub-pc-dir is wrong)",
                        grub_install.display()
                    ),
                ));
            }
            // grub-install resolves its module directory from the
            // prefix baked in at GRUB build time — on the live
            // media the trees live under --grub-pc-dir instead, so
            // pass --directory explicitly (M5 verify run 4: without
            // it grub-install looked for modinfo.sh under the build
            // host path and failed). Fail fast if the module dir
            // is not there, naming the path.
            let pc_modules = cfg.grub_pc_dir.join("lib/grub/i386-pc");
            let pc_modinfo = pc_modules.join("modinfo.sh");
            if !pc_modinfo.is_file() {
                return Err(fail(
                    "bootloader-bios",
                    &format!(
                        "GRUB i386-pc modules not found at {} (GRUB was not built, or --grub-pc-dir is wrong)",
                        pc_modinfo.display()
                    ),
                ));
            }
            let disk_dev = format!("/dev/{}", layout.disk);
            let args = bios_grub_install_args(cfg, &boot_dir, &disk_dev);
            run_grub_tool(&grub_install, &args, log, "bootloader-bios")?;
            // grub-install does not write grub.cfg: we do.
            let cfg_path = boot_dir.join("grub/grub.cfg");
            write_file(&cfg_path, &generated.text, log, "bootloader-cfg")?;
            // Proof the install landed: core.img exists and the
            // MBR is no longer zeroed. Read ONLY the first sector:
            // reading the whole device (`fs::read` on /dev/<disk>)
            // allocates the entire disk — on the 4 GiB loop image
            // of the M4 verify the OOM-killer took dracinstall
            // (anon-rss 610 MB, total-vm 4.2 GB); on a real disk
            // it would be far worse.
            let core = boot_dir.join("grub/i386-pc/core.img");
            if !core.is_file() {
                return Err(fail(
                    "bootloader-bios",
                    "grub-install succeeded but core.img is missing",
                ));
            }
            let mbr = read_first_sector(&PathBuf::from(format!("/dev/{}", layout.disk)))
                .map_err(|e| fail("bootloader-bios", &e))?;
            if mbr[..446].iter().all(|b| *b == 0) {
                return Err(fail(
                    "bootloader-bios",
                    "grub-install succeeded but the MBR boot code is still zeroed",
                ));
            }
            cfg_path
        }
        BootMode::Uefi => {
            let esp = esp_dir(layout)?;
            if !esp.is_dir() {
                return Err(fail(
                    "bootloader-uefi",
                    &format!("ESP {} is not a mounted directory", esp.display()),
                ));
            }
            let grub_mkimage = cfg.grub_efi_dir.join("bin/grub-mkimage");
            if !grub_mkimage.is_file() {
                return Err(fail(
                    "bootloader-uefi",
                    &format!(
                        "built grub-mkimage not found at {} (GRUB was not built, or --grub-efi-dir is wrong)",
                        grub_mkimage.display()
                    ),
                ));
            }
            let efi_dir = esp.join("EFI/dracos");
            std::fs::create_dir_all(&efi_dir).map_err(|e| {
                fail(
                    "bootloader-uefi",
                    &format!("create {}: {e}", efi_dir.display()),
                )
            })?;
            // grub-mkimage likewise resolves its module directory
            // from the build-time prefix (M5 verify run 4: it looked
            // for moddep.lst under the build host path and failed),
            // so pass -d explicitly.
            let efi_modules = cfg.grub_efi_dir.join("lib/grub/x86_64-efi");
            let efi_moddep = efi_modules.join("moddep.lst");
            if !efi_moddep.is_file() {
                return Err(fail(
                    "bootloader-uefi",
                    &format!(
                        "GRUB x86_64-efi modules not found at {} (GRUB was not built, or --grub-efi-dir is wrong)",
                        efi_moddep.display()
                    ),
                ));
            }
            let efi_bin = efi_dir.join("grubx64.efi");
            let mut args = vec![
                "-O".to_string(),
                "x86_64-efi".to_string(),
                "-d".to_string(),
                efi_modules.display().to_string(),
                "-o".to_string(),
                efi_bin.display().to_string(),
                "-p".to_string(),
                "/EFI/dracos".to_string(),
            ];
            args.extend(EFI_MODULES.iter().map(|m| m.to_string()));
            run_grub_tool(&grub_mkimage, &args, log, "bootloader-uefi")?;
            // The image must be a PE binary (MZ header).
            let head = std::fs::read(&efi_bin).map_err(|e| {
                fail(
                    "bootloader-uefi",
                    &format!("read {}: {e}", efi_bin.display()),
                )
            })?;
            if head.len() < 2 || &head[..2] != b"MZ" {
                return Err(fail(
                    "bootloader-uefi",
                    "grub-mkimage succeeded but grubx64.efi has no MZ header",
                ));
            }
            // Fallback path OVMF boots without an NVRAM entry.
            let fallback_dir = esp.join("EFI/BOOT");
            std::fs::create_dir_all(&fallback_dir).map_err(|e| {
                fail(
                    "bootloader-uefi",
                    &format!("create {}: {e}", fallback_dir.display()),
                )
            })?;
            let fallback = fallback_dir.join("BOOTX64.EFI");
            std::fs::copy(&efi_bin, &fallback).map_err(|e| {
                fail(
                    "bootloader-uefi",
                    &format!("copy fallback {}: {e}", fallback.display()),
                )
            })?;
            let _ = log.record(
                "bootloader-uefi",
                true,
                &format!("fallback {} written", fallback.display()),
            );
            let cfg_path = efi_dir.join("grub.cfg");
            write_file(&cfg_path, &generated.text, log, "bootloader-cfg")?;
            cfg_path
        }
    };
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_BOOTLOADER));
    emit(&cfg.progress, ProgressEvent::Started(PHASE_BOOT_MENU));
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_BOOT_MENU));
    for s in &generated.skipped {
        let _ = log.record("bootloader-skip", true, s);
    }
    Ok(InstalledBootloader {
        mode,
        kernel: kernel.kernel,
        initrd: kernel.initrd,
        cfg_path,
        entries,
        skipped: generated.skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::{AppliedPartition, TableKind};
    use crate::dualboot::{detect_from_efi_listing, OsKind};
    use crate::plan::{Filesystem, PartitionSpec};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn scratch() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("p9m4-boot-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn part(
        mountpoint: Option<&str>,
        fs: Filesystem,
        encrypted: bool,
        uuid: Option<&str>,
    ) -> AppliedPartition {
        AppliedPartition {
            spec: PartitionSpec {
                mountpoint: mountpoint.map(|m| m.to_string()),
                fs,
                size_mib: None,
                encrypted,
                label: None,
            },
            device: "/dev/vda3".to_string(),
            raw_device: "/dev/vda3".to_string(),
            uuid: uuid.map(|u| u.to_string()),
            luks_uuid: None,
            part_uuid: None,
            first_lba: 2048,
            last_lba: 4096,
        }
    }

    fn layout_for(parts: Vec<AppliedPartition>, target: PathBuf, kind: TableKind) -> AppliedLayout {
        AppliedLayout {
            disk: "vda".to_string(),
            table_kind: kind,
            sector_size: 512,
            total_sectors: 16_777_216,
            target_root: target,
            dry_run: false,
            partitions: parts,
        }
    }

    fn uefi_layout(target: PathBuf) -> AppliedLayout {
        layout_for(
            vec![
                part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                ),
                part(Some("/"), Filesystem::Ext4, false, Some("ROOT-UUID")),
            ],
            target,
            TableKind::Gpt,
        )
    }

    fn bios_layout(target: PathBuf) -> AppliedLayout {
        layout_for(
            vec![part(Some("/"), Filesystem::Ext4, false, Some("ROOT-UUID"))],
            target,
            TableKind::Mbr,
        )
    }

    fn luks_layout(target: PathBuf) -> AppliedLayout {
        layout_for(
            vec![
                part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                ),
                part(Some("/boot"), Filesystem::Ext4, false, Some("BOOT-UUID")),
                part(Some("/"), Filesystem::Btrfs, true, Some("FS-UUID")),
            ],
            target,
            TableKind::Gpt,
        )
    }

    fn kernel_files(kernel: &str, initrd: Option<&str>) -> KernelFiles {
        KernelFiles {
            kernel: kernel.to_string(),
            initrd: initrd.map(|s| s.to_string()),
        }
    }

    #[test]
    fn cfg_plain_root_uses_boot_prefix_and_root_uuid() {
        let layout = uefi_layout(PathBuf::from("/mnt/x"));
        let g = generate_grub_cfg(
            "root=UUID=ROOT-UUID ro",
            &kernel_files("vmlinuz-6.18.65-dracos", Some("initrd.img-6.18.65-dracos")),
            &layout,
            &[],
            5,
        )
        .unwrap();
        assert!(g.text.contains("set timeout=5\nset default=0\n"));
        assert!(g.text.contains("menuentry 'dracOS' {"));
        assert!(g
            .text
            .contains("search --no-floppy --fs-uuid --set=root ROOT-UUID"));
        assert!(g
            .text
            .contains("linux /boot/vmlinuz-6.18.65-dracos root=UUID=ROOT-UUID ro"));
        assert!(g.text.contains("initrd /boot/initrd.img-6.18.65-dracos"));
        assert!(g.skipped.is_empty());
    }

    #[test]
    fn cfg_separate_boot_uses_bare_kernel_path_and_boot_uuid() {
        let layout = luks_layout(PathBuf::from("/mnt/x"));
        let g = generate_grub_cfg(
            "root=/dev/mapper/dracos-root dracos.root=UUID=LUKS-UUID ro",
            &kernel_files("vmlinuz-6.18.65-dracos", Some("initrd.img-6.18.65-dracos")),
            &layout,
            &[],
            5,
        )
        .unwrap();
        assert!(g
            .text
            .contains("search --no-floppy --fs-uuid --set=root BOOT-UUID"));
        assert!(g
            .text
            .contains("linux /vmlinuz-6.18.65-dracos root=/dev/mapper/dracos-root"));
        assert!(g.text.contains("initrd /initrd.img-6.18.65-dracos"));
    }

    #[test]
    fn cfg_windows_and_vendor_entries_chainload() {
        let layout = uefi_layout(PathBuf::from("/mnt/x"));
        let win = detect_from_efi_listing(
            "vda1",
            &[
                "EFI/Microsoft/Boot/bootmgfw.efi".to_string(),
                "EFI/BOOT/BOOTX64.EFI".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(win.kind, OsKind::Windows);
        let other =
            detect_from_efi_listing("vda1", &["EFI/ubuntu/grubx64.efi".to_string()]).unwrap();
        let g = generate_grub_cfg(
            "root=UUID=ROOT-UUID ro",
            &kernel_files("vmlinuz-6.18.65-dracos", None),
            &layout,
            &[win, other],
            5,
        )
        .unwrap();
        assert!(g.text.contains("menuentry 'Windows (on vda1)' {"));
        assert!(g
            .text
            .contains("search --no-floppy --file --set=root /EFI/Microsoft/Boot/bootmgfw.efi"));
        assert!(g
            .text
            .contains("chainloader /EFI/Microsoft/Boot/bootmgfw.efi"));
        assert!(g.text.contains("menuentry 'Linux (ubuntu) (on vda1)' {"));
        assert!(g.text.contains("chainloader /EFI/ubuntu/grubx64.efi"));
        assert!(g.skipped.is_empty());
        // dracOS stays the default: it is the first menuentry.
        assert!(
            g.text.find("menuentry 'dracOS'").unwrap() < g.text.find("menuentry 'Windows").unwrap()
        );
    }

    #[test]
    fn cfg_os_without_efi_evidence_is_skipped_not_guessed() {
        let layout = uefi_layout(PathBuf::from("/mnt/x"));
        let os = crate::dualboot::detect_from_root(
            "vda2",
            "NAME=\"Ubuntu\"\nID=ubuntu\nVERSION_ID=\"22.04\"\n",
            &[],
        )
        .unwrap();
        let g = generate_grub_cfg(
            "root=UUID=ROOT-UUID ro",
            &kernel_files("vmlinuz-6.18.65-dracos", None),
            &layout,
            &[os],
            5,
        )
        .unwrap();
        assert!(!g.text.contains("Ubuntu"));
        assert_eq!(g.skipped.len(), 1);
        assert!(g.skipped[0].contains("no bootable EFI file"));
    }

    #[test]
    fn cfg_rejects_cmdline_with_newline_or_comment() {
        let layout = uefi_layout(PathBuf::from("/mnt/x"));
        let k = kernel_files("vmlinuz-6.18.65-dracos", None);
        assert!(generate_grub_cfg("root=UUID=X ro\nset default=9", &k, &layout, &[], 5).is_err());
        assert!(generate_grub_cfg("root=UUID=X ro # comment", &k, &layout, &[], 5).is_err());
        assert!(generate_grub_cfg("", &k, &layout, &[], 5).is_err());
    }

    #[test]
    fn cfg_rejects_unsafe_kernel_path() {
        let layout = uefi_layout(PathBuf::from("/mnt/x"));
        let k = kernel_files("vmlinuz-6.18.65; rm -rf /", None);
        assert!(generate_grub_cfg("root=UUID=X ro", &k, &layout, &[], 5).is_err());
    }

    #[test]
    fn cfg_rejects_missing_boot_uuid() {
        let layout = layout_for(
            vec![part(Some("/"), Filesystem::Ext4, false, None)],
            PathBuf::from("/mnt/x"),
            TableKind::Gpt,
        );
        let k = kernel_files("vmlinuz-6.18.65-dracos", None);
        assert!(generate_grub_cfg("root=UUID=X ro", &k, &layout, &[], 5).is_err());
    }

    #[test]
    fn find_kernel_picks_newest_and_matching_initrd() {
        let dir = scratch();
        let boot = dir.join("target/boot");
        std::fs::create_dir_all(&boot).unwrap();
        std::fs::write(boot.join("vmlinuz-6.18.64-dracos"), b"old").unwrap();
        std::fs::write(boot.join("vmlinuz-6.18.65-dracos"), b"new").unwrap();
        std::fs::write(boot.join("initrd.img-6.18.65-dracos"), b"initrd").unwrap();
        std::fs::write(boot.join("initrd.img-6.18.64-dracos"), b"old-initrd").unwrap();
        let found = find_kernel(&dir.join("target")).unwrap();
        assert_eq!(found.kernel, "vmlinuz-6.18.65-dracos");
        assert_eq!(found.initrd.as_deref(), Some("initrd.img-6.18.65-dracos"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_kernel_without_kernel_is_an_error() {
        let dir = scratch();
        std::fs::create_dir_all(dir.join("target/boot")).unwrap();
        assert!(find_kernel(&dir.join("target")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_kernel_without_initrd_reports_kernel_only() {
        let dir = scratch();
        let boot = dir.join("target/boot");
        std::fs::create_dir_all(&boot).unwrap();
        std::fs::write(boot.join("vmlinuz-6.18.65-dracos"), b"k").unwrap();
        let found = find_kernel(&dir.join("target")).unwrap();
        assert_eq!(found.kernel, "vmlinuz-6.18.65-dracos");
        assert_eq!(found.initrd, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_kernel_copies_the_newest_pair() {
        let dir = scratch();
        let src = dir.join("media/boot");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("vmlinuz-6.18.64-dracos"), b"old").unwrap();
        std::fs::write(src.join("vmlinuz-6.18.65-dracos"), b"new").unwrap();
        std::fs::write(src.join("initrd.img-6.18.64-dracos"), b"old-initrd").unwrap();
        std::fs::write(src.join("initrd.img-6.18.65-dracos"), b"initrd").unwrap();
        let target = dir.join("target");
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let staged = stage_kernel(&src, &target, &log).unwrap();
        assert_eq!(staged.kernel, "vmlinuz-6.18.65-dracos");
        assert_eq!(staged.initrd.as_deref(), Some("initrd.img-6.18.65-dracos"));
        assert_eq!(
            std::fs::read(target.join("boot/vmlinuz-6.18.65-dracos")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(target.join("boot/initrd.img-6.18.65-dracos")).unwrap(),
            b"initrd"
        );
        // The older pair stays on the media, never staged.
        assert!(!target.join("boot/vmlinuz-6.18.64-dracos").exists());
        // And find_kernel now sees the staged pair in the target.
        assert_eq!(find_kernel(&target).unwrap(), staged);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_kernel_missing_dir_is_an_error() {
        let dir = scratch();
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let err = stage_kernel(&dir.join("no-such-media"), &dir.join("target"), &log).unwrap_err();
        assert!(err.starts_with("stage-kernel: "), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_kernel_without_kernel_is_an_error() {
        let dir = scratch();
        let src = dir.join("media/boot");
        std::fs::create_dir_all(&src).unwrap();
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let err = stage_kernel(&src, &dir.join("target"), &log).unwrap_err();
        assert!(err.starts_with("stage-kernel: "), "{err}");
        assert!(err.contains("no vmlinuz-* kernel"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_kernel_without_initrd_is_an_error() {
        let dir = scratch();
        let src = dir.join("media/boot");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("vmlinuz-6.18.65-dracos"), b"k").unwrap();
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let err = stage_kernel(&src, &dir.join("target"), &log).unwrap_err();
        assert!(err.starts_with("stage-kernel: "), "{err}");
        assert!(err.contains("no matching initrd"), "{err}");
        // Nothing was staged on the failure path.
        assert!(!dir.join("target/boot/vmlinuz-6.18.65-dracos").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_uefi_with_fake_mkimage_writes_efi_and_cfg() {
        let dir = scratch();
        let target = dir.join("target");
        let esp = target.join("boot/efi");
        std::fs::create_dir_all(esp.join("EFI")).unwrap();
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"kernel").unwrap();
        std::fs::write(target.join("boot/initrd.img-6.18.65-dracos"), b"initrd").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(
            target.join("etc/dracos/cmdline"),
            "root=UUID=ROOT-UUID ro\n",
        )
        .unwrap();
        // Fake grub-mkimage: writes a PE file (MZ header) to -o.
        let tools = dir.join("tools");
        std::fs::create_dir_all(tools.join("bin")).unwrap();
        // The installer pre-flights the module dir: the fake tree
        // must carry moddep.lst, as the real GRUB tree does.
        std::fs::create_dir_all(tools.join("lib/grub/x86_64-efi")).unwrap();
        std::fs::write(tools.join("lib/grub/x86_64-efi/moddep.lst"), b"").unwrap();
        let mkimage = tools.join("bin/grub-mkimage");
        std::fs::write(
            &mkimage,
            "#!/bin/sh\nout=\"\"; prev=\"\"\nfor a in \"$@\"; do if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi; prev=\"$a\"; done\nprintf 'MZfake-efi' > \"$out\"\necho \"$@\" > \"$out.args\"\nexit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&mkimage, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        plan.user_password = "correct-horse".to_string();
        let layout = uefi_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = BootloaderConfig {
            grub_pc_dir: dir.join("pc"),
            grub_efi_dir: tools.clone(),
            kernel_dir: None,
            timeout_secs: 5,
            progress: None,
            dry_run: false,
        };
        let installed = install_bootloader(&plan, &layout, &[], &cfg, &log).unwrap();
        assert_eq!(installed.mode, BootMode::Uefi);
        assert_eq!(installed.kernel, "vmlinuz-6.18.65-dracos");
        assert_eq!(installed.cfg_path, esp.join("EFI/dracos/grub.cfg"));
        let efi = std::fs::read(esp.join("EFI/dracos/grubx64.efi")).unwrap();
        assert_eq!(&efi[..2], b"MZ");
        assert!(esp.join("EFI/BOOT/BOOTX64.EFI").is_file());
        let cfg_text = std::fs::read_to_string(esp.join("EFI/dracos/grub.cfg")).unwrap();
        assert!(cfg_text.contains("menuentry 'dracOS'"));
        assert!(cfg_text.contains("linux /boot/vmlinuz-6.18.65-dracos root=UUID=ROOT-UUID ro"));
        // The mkimage args carried the prefix, the module dir and
        // the modules.
        let args = std::fs::read_to_string(esp.join("EFI/dracos/grubx64.efi.args")).unwrap();
        assert!(args.contains("-p /EFI/dracos"), "{args}");
        assert!(args.contains("x86_64-efi"), "{args}");
        assert!(args.contains("search_fs_uuid"), "{args}");
        // Regression (M5 verify run 4): grub-mkimage must be told
        // where its modules live — it resolves them from the
        // build-time prefix otherwise and fails off the live media.
        assert!(
            args.contains(&format!(
                "-d {}",
                tools.join("lib/grub/x86_64-efi").display()
            )),
            "{args}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bios_grub_install_args_point_at_the_given_pc_tree() {
        // Regression (M5 verify run 4): grub-install must be told
        // where its modules live — it resolves them from the
        // build-time prefix otherwise and fails off the live media.
        let cfg = BootloaderConfig {
            grub_pc_dir: PathBuf::from("/mnt/cdrom/usr/share/dracos/grub/pc"),
            ..BootloaderConfig::defaults()
        };
        let args = bios_grub_install_args(&cfg, Path::new("/mnt/target/boot"), "/dev/vda");
        assert_eq!(
            args,
            vec![
                "--target=i386-pc",
                "--directory=/mnt/cdrom/usr/share/dracos/grub/pc/lib/grub/i386-pc",
                "--boot-directory=/mnt/target/boot",
                "/dev/vda",
            ]
        );
    }

    #[test]
    fn install_bios_refuses_missing_pc_modules() {
        // Regression (M5 verify run 4): grub-install failed in-guest
        // because it looked for modinfo.sh under the GRUB build host
        // path. The installer must fail fast naming the module dir
        // instead of letting the tool fail cryptically.
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"k").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(target.join("etc/dracos/cmdline"), "root=UUID=X ro\n").unwrap();
        let tools = dir.join("pc");
        std::fs::create_dir_all(tools.join("sbin")).unwrap();
        std::fs::write(tools.join("sbin/grub-install"), b"").unwrap();
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, false);
        plan.user_password = "correct-horse".to_string();
        let layout = bios_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = BootloaderConfig {
            grub_pc_dir: tools,
            ..BootloaderConfig::defaults()
        };
        let err = install_bootloader(&plan, &layout, &[], &cfg, &log).unwrap_err();
        assert!(err.contains("modinfo.sh"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_uefi_refuses_missing_efi_modules() {
        // Mirror of the BIOS case (M5 verify run 4): grub-mkimage
        // failed in-guest looking for moddep.lst under the build
        // host path.
        let dir = scratch();
        let target = dir.join("target");
        let esp = target.join("boot/efi");
        std::fs::create_dir_all(esp.join("EFI")).unwrap();
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"kernel").unwrap();
        std::fs::write(target.join("boot/initrd.img-6.18.65-dracos"), b"initrd").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(
            target.join("etc/dracos/cmdline"),
            "root=UUID=ROOT-UUID ro\n",
        )
        .unwrap();
        let tools = dir.join("tools");
        std::fs::create_dir_all(tools.join("bin")).unwrap();
        std::fs::write(tools.join("bin/grub-mkimage"), b"").unwrap();
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        plan.user_password = "correct-horse".to_string();
        let layout = uefi_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = BootloaderConfig {
            grub_efi_dir: tools,
            ..BootloaderConfig::defaults()
        };
        let err = install_bootloader(&plan, &layout, &[], &cfg, &log).unwrap_err();
        assert!(err.contains("moddep.lst"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_refuses_plan_layout_firmware_mismatch() {
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"k").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(target.join("etc/dracos/cmdline"), "root=UUID=X ro\n").unwrap();
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        plan.user_password = "correct-horse".to_string();
        // UEFI plan, MBR layout: must refuse.
        let layout = bios_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let err = install_bootloader(&plan, &layout, &[], &BootloaderConfig::defaults(), &log)
            .unwrap_err();
        assert!(err.contains("UEFI but the layout is MBR"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_refuses_encrypted_root_without_initrd() {
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"k").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(
            target.join("etc/dracos/cmdline"),
            "root=/dev/mapper/dracos-root dracos.root=UUID=LUKS ro\n",
        )
        .unwrap();
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        plan.user_password = "correct-horse".to_string();
        let layout = luks_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let err = install_bootloader(&plan, &layout, &[], &BootloaderConfig::defaults(), &log)
            .unwrap_err();
        assert!(err.contains("encrypted root needs an initrd"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_dry_run_writes_nothing() {
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("boot")).unwrap();
        std::fs::write(target.join("boot/vmlinuz-6.18.65-dracos"), b"k").unwrap();
        std::fs::create_dir_all(target.join("etc/dracos")).unwrap();
        std::fs::write(target.join("etc/dracos/cmdline"), "root=UUID=X ro\n").unwrap();
        let mut plan = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, false);
        plan.user_password = "correct-horse".to_string();
        let layout = bios_layout(target.clone());
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = BootloaderConfig {
            progress: None,
            dry_run: true,
            ..BootloaderConfig::defaults()
        };
        let installed = install_bootloader(&plan, &layout, &[], &cfg, &log).unwrap();
        assert_eq!(installed.mode, BootMode::Bios);
        assert!(!target.join("boot/grub/grub.cfg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_first_sector_reads_only_512_bytes_of_a_4gib_image() {
        // Regression: the BIOS MBR proof used `fs::read` on the
        // whole device — on the 4 GiB loop image of the M4 verify
        // run 2 the OOM-killer took dracinstall (anon-rss 610 MB,
        // total-vm 4.2 GB). A sparse 4 GiB file must be provable
        // without reading past its first sector.
        use std::io::{Seek, SeekFrom, Write};
        let dir = scratch();
        let img = dir.join("disk.img");
        let mut f = std::fs::File::create(&img).unwrap();
        f.set_len(4 * 1024 * 1024 * 1024).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&[0xAA; 446]).unwrap();
        f.seek(SeekFrom::Start(510)).unwrap();
        f.write_all(&[0x55, 0xAA]).unwrap();
        drop(f);
        let sector = read_first_sector(&img).unwrap();
        assert_eq!(&sector[..446], &[0xAA; 446]);
        assert_eq!(&sector[510..512], &[0x55, 0xAA]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_first_sector_rejects_short_and_missing_files() {
        let dir = scratch();
        let short = dir.join("short.img");
        std::fs::write(&short, [0u8; 100]).unwrap();
        assert!(read_first_sector(&short).is_err());
        assert!(read_first_sector(&dir.join("no-such.img")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
