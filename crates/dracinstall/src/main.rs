//! `dracinstall` — thin CLI over the installer engine library.
//!
//! Phase 9 M4 ships `bootloader` (GRUB2 from source + grub.cfg)
//! alongside M3's `install` (packages + base config into a
//! target root prepared by `apply-layout`); `tui` (M6) runs the
//! installer front-end over `dractui` (step 1: the flow machine
//! + Welcome/Disk/Layout/Encryption/User/Edition/Summary screens;
//! step 2: the Progress screen runs the engine in a worker
//! thread and shows its live progress events, ending on Done
//! or on a failure the operator can retry from Summary). The disk
//! commands chain through a layout file:
//! `apply-layout --layout-out FILE` writes the applied layout
//! (with the UUIDs read back after formatting), and
//! `install`/`bootloader --layout FILE` read it.
//!
//!   dracinstall probe [--sys-root DIR] [--dev-root DIR]
//!   dracinstall detect --root DIR --partition NAME
//!   dracinstall apply-layout --plan FILE [--passphrase-file FILE]
//!       [--target-root DIR] [--dry-run] [--log PATH] [--layout-out FILE]
//!       [--sys-root DIR] [--dev-root DIR] [--proc-root DIR] [--tool-dir DIR]
//!   dracinstall install --plan FILE --layout FILE --repo URL
//!       [--passphrase-file FILE] [--root-password-file FILE]
//!       [--pubkey FILE] [--dracpkg-bin PATH] [--channel NAME] [--arch ARCH]
//!       [--tool-dir DIR] [--log PATH] [--dry-run]
//!   dracinstall bootloader --plan FILE --layout FILE
//!       [--grub-pc-dir DIR] [--grub-efi-dir DIR] [--timeout N]
//!       [--kernel-dir DIR] [--other PARTITION:DIR]...
//!       [--other-esp PARTITION:DIR]... [--log PATH] [--dry-run]
//!   dracinstall tui [--sys-root DIR] [--dev-root DIR]
//!       --user-password-file FILE [--passphrase-file FILE]
//!       [--root-password-file FILE] [--repo URL] [--dracpkg-bin PATH]
//!       [--grub-pc-dir DIR] [--grub-efi-dir DIR] [--kernel-dir DIR]
//!       [--channel NAME] [--arch ARCH] [--tool-dir DIR]
//!       [--target-root DIR] [--log PATH] [--timeout N]
//!   dracinstall --help | --version

use std::path::PathBuf;

use dracinstall::apply::{apply_layout, AppliedLayout, ApplyConfig};
use dracinstall::dualboot::detect_in_mounted_root;
use dracinstall::engine::{run_install, EngineConfig};
use dracinstall::install::{install_system, InstallConfig};
use dracinstall::log::InstallLog;
use dracinstall::plan::InstallPlan;
use dracinstall::plan_json::load_plan_file;
use dracinstall::probe::{list_disks, probe_disk, DiskProbe};
use dracinstall::progress::ProgressEvent;

fn print_usage() {
    eprintln!("dracinstall — dracOS installer engine (Phase 9)");
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  dracinstall probe [--sys-root DIR] [--dev-root DIR]");
    eprintln!("  dracinstall detect --root DIR --partition NAME");
    eprintln!("  dracinstall apply-layout --plan FILE [--passphrase-file FILE]");
    eprintln!("      [--target-root DIR] [--dry-run] [--log PATH] [--layout-out FILE]");
    eprintln!("      [--sys-root DIR] [--dev-root DIR] [--proc-root DIR] [--tool-dir DIR]");
    eprintln!("  dracinstall install --plan FILE --layout FILE --repo URL");
    eprintln!("      [--passphrase-file FILE] [--root-password-file FILE]");
    eprintln!("      [--pubkey FILE] [--dracpkg-bin PATH] [--channel NAME] [--arch ARCH]");
    eprintln!("      [--tool-dir DIR] [--log PATH] [--dry-run]");
    eprintln!("  dracinstall bootloader --plan FILE --layout FILE");
    eprintln!("      [--grub-pc-dir DIR] [--grub-efi-dir DIR] [--timeout N]");
    eprintln!("      [--kernel-dir DIR] [--other PARTITION:DIR]... [--other-esp PARTITION:DIR]...");
    eprintln!("      [--log PATH] [--dry-run]");
    eprintln!("  dracinstall tui [--sys-root DIR] [--dev-root DIR]");
    eprintln!("      --user-password-file FILE [--passphrase-file FILE]");
    eprintln!("      [--root-password-file FILE] [--repo URL] [--dracpkg-bin PATH]");
    eprintln!("      [--grub-pc-dir DIR] [--grub-efi-dir DIR] [--kernel-dir DIR]");
    eprintln!("      [--channel NAME] [--arch ARCH] [--tool-dir DIR]");
    eprintln!("      [--target-root DIR] [--log PATH] [--timeout N]");
    eprintln!("  dracinstall --help | --version");
    eprintln!();
    eprintln!("probe lists whole disks and their partition tables (read-only).");
    eprintln!("detect classifies the OS on a read-only mounted partition root.");
    eprintln!("apply-layout partitions, formats and mounts a target tree from a plan file.");
    eprintln!("install installs packages + base config into that target tree.");
    eprintln!("bootloader installs GRUB2 (built from source) + grub.cfg into that target tree.");
    eprintln!("tui runs the installer front-end (Phase 9 M6) on this terminal.");
}

fn usage() -> ! {
    print_usage();
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "--help" | "-h" => {
            print_usage();
            std::process::exit(0);
        }
        "--version" => {
            println!("dracinstall {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        "probe" => cmd_probe(&args[1..]),
        "detect" => cmd_detect(&args[1..]),
        "apply-layout" => cmd_apply_layout(&args[1..]),
        "install" => cmd_install(&args[1..]),
        "bootloader" => cmd_bootloader(&args[1..]),
        "tui" => cmd_tui(&args[1..]),
        other => {
            eprintln!("dracinstall: unknown subcommand '{other}'");
            usage();
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

/// All values of a repeatable `--flag VALUE` option, in order.
fn flag_values(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == flag)
        .map(|w| w[1].clone())
        .collect()
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// Read one secret from a file (one trailing newline stripped).
/// Used for the LUKS passphrase and the root password: neither
/// ever lives in the plan file, and neither is ever logged.
fn read_secret_file(path: &str, what: &str) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => text.trim_end_matches(['\n', '\r']).to_string(),
        Err(e) => {
            eprintln!("dracinstall: read {path}: {e} ({what})");
            std::process::exit(1);
        }
    }
}

/// Load the plan file and fill in its secrets from their files.
/// Shared by `apply-layout`, `install` and `bootloader` so the
/// disk commands see the same plan (and the same validation).
/// The LUKS passphrase is loaded only when `need_passphrase`
/// is true (`apply-layout` and `install` take it; `bootloader`
/// never uses it, so it must not demand a `--passphrase-file`
/// for an encrypted plan). The root password is loaded only
/// when `need_root_password` is true (`apply-layout` never sets
/// users, so it must not demand a `--root-password-file` for a
/// plan that sets one).
fn load_plan_with_secrets(
    args: &[String],
    sys_root: &std::path::Path,
    need_root_password: bool,
    need_passphrase: bool,
) -> InstallPlan {
    let plan_path = match flag_value(args, "--plan") {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!("dracinstall: --plan FILE is required");
            std::process::exit(2);
        }
    };
    let mut plan = match load_plan_file(&plan_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracinstall: {e}");
            std::process::exit(1);
        }
    };
    // The encryption passphrase never lives in the plan file: it
    // comes from --passphrase-file (one trailing newline stripped).
    // Only commands that actually use it load it.
    if need_passphrase && plan.encrypted {
        let pass_path = match flag_value(args, "--passphrase-file") {
            Some(p) => p,
            None => {
                eprintln!("dracinstall: encrypted plan needs --passphrase-file FILE");
                std::process::exit(2);
            }
        };
        let pass = read_secret_file(&pass_path, "encryption passphrase");
        plan.encryption_passphrase = Some(pass.clone());
        plan.encryption_passphrase_confirm = Some(pass);
    }
    // The root password, likewise, never lives in the plan file.
    if need_root_password && plan.root_password_set {
        let pass_path = match flag_value(args, "--root-password-file") {
            Some(p) => p,
            None => {
                eprintln!("dracinstall: root_password_set needs --root-password-file FILE");
                std::process::exit(2);
            }
        };
        plan.root_password = Some(read_secret_file(&pass_path, "root password"));
    }
    // Probe the disk size when the plan file omits it.
    if plan.disk_size_bytes == 0 {
        match dracdisk::sysfs::find_block_device(sys_root, &plan.disk) {
            Ok(Some(dev)) => plan.disk_size_bytes = dev.size_bytes(),
            Ok(None) => {
                eprintln!(
                    "dracinstall: disk {} not found under {}; give disk_size_bytes in the plan",
                    plan.disk,
                    sys_root.display()
                );
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("dracinstall: probe disk size: {e}");
                std::process::exit(1);
            }
        }
    }
    plan
}

fn cmd_install(args: &[String]) {
    let layout_path = match flag_value(args, "--layout") {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!(
                "dracinstall install: --layout FILE is required (from apply-layout --layout-out)"
            );
            std::process::exit(2);
        }
    };
    let repo = match flag_value(args, "--repo") {
        Some(r) => r,
        None => {
            eprintln!("dracinstall install: --repo URL is required (file:///repo on the live media, or an https:// URL)");
            std::process::exit(2);
        }
    };
    let log_path = flag_value(args, "--log")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/log/dracinstall.log"));
    let dry_run = has_flag(args, "--dry-run");
    let sys_root = flag_value(args, "--sys-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys"));

    let plan = load_plan_with_secrets(args, &sys_root, true, true);
    let layout_text = match std::fs::read_to_string(&layout_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracinstall install: read {}: {e}", layout_path.display());
            std::process::exit(1);
        }
    };
    let layout = match AppliedLayout::from_json(&layout_text) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinstall install: {e}");
            std::process::exit(1);
        }
    };
    if layout.disk != plan.disk {
        eprintln!(
            "dracinstall install: layout is for disk {} but the plan targets {}",
            layout.disk, plan.disk
        );
        std::process::exit(1);
    }
    let log = match InstallLog::open_path(&log_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinstall install: {e}");
            std::process::exit(1);
        }
    };
    let cfg = InstallConfig {
        repo,
        pubkey: flag_value(args, "--pubkey").map(PathBuf::from),
        dracpkg_bin: flag_value(args, "--dracpkg-bin")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/dracpkg")),
        channel: flag_value(args, "--channel").unwrap_or_else(|| "stable".to_string()),
        arch: flag_value(args, "--arch").unwrap_or_else(|| "x86_64".to_string()),
        tool_dir: flag_value(args, "--tool-dir").map(PathBuf::from),
        progress: None,
        dry_run,
    };
    match install_system(&plan, &layout, &cfg, &log) {
        Ok(installed) => {
            println!(
                "INSTALLED {} -> {}",
                installed.groups.join("+"),
                installed.target_root.display()
            );
            println!(
                "CMDLINE {installed_cmdline}",
                installed_cmdline = installed.cmdline
            );
            if dry_run {
                println!("DRY-RUN: no packages installed, no files written");
            }
        }
        Err(e) => {
            eprintln!("dracinstall install: {e}");
            std::process::exit(1);
        }
    }
}

fn cmd_bootloader(args: &[String]) {
    // `bootloader --help` prints the usage and exits 0 (M4 gate).
    // Without this it fell through to the --layout error below
    // (exit 2) — the same class of bug the M3 run fixed for the
    // top-level --help. The other subcommands still rely on the
    // top-level --help (M3 decision); bootloader is the one the
    // gate exercises directly.
    if has_flag(args, "--help") || has_flag(args, "-h") {
        print_usage();
        std::process::exit(0);
    }
    let layout_path = match flag_value(args, "--layout") {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!(
                "dracinstall bootloader: --layout FILE is required (from apply-layout --layout-out)"
            );
            std::process::exit(2);
        }
    };
    let log_path = flag_value(args, "--log")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/log/dracinstall.log"));
    let dry_run = has_flag(args, "--dry-run");
    let sys_root = flag_value(args, "--sys-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys"));
    let timeout_secs = match flag_value(args, "--timeout") {
        Some(t) => match t.parse::<u32>() {
            Ok(n) => n,
            Err(_) => {
                eprintln!("dracinstall bootloader: --timeout must be a number of seconds");
                std::process::exit(2);
            }
        },
        None => 5,
    };

    // The bootloader never uses the LUKS passphrase or the root
    // password, so neither file is demanded for an encrypted
    // plan or a plan that sets a root password.
    let plan = load_plan_with_secrets(args, &sys_root, false, false);
    let layout_text = match std::fs::read_to_string(&layout_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "dracinstall bootloader: read {}: {e}",
                layout_path.display()
            );
            std::process::exit(1);
        }
    };
    let layout = match AppliedLayout::from_json(&layout_text) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinstall bootloader: {e}");
            std::process::exit(1);
        }
    };
    if layout.disk != plan.disk {
        eprintln!(
            "dracinstall bootloader: layout is for disk {} but the plan targets {}",
            layout.disk, plan.disk
        );
        std::process::exit(1);
    }
    // Dual-boot entries: the caller (M6 TUI, or the operator)
    // mounted each other OS read-only and hands us the mount
    // point; detection itself is the M1 read-only code.
    let mut others = Vec::new();
    for spec in flag_values(args, "--other") {
        let Some((partition, dir)) = spec.split_once(':') else {
            eprintln!("dracinstall bootloader: --other needs PARTITION:DIR (got '{spec}')");
            std::process::exit(2);
        };
        match dracinstall::dualboot::detect_in_mounted_root(partition, std::path::Path::new(dir)) {
            Ok(Some(os)) => {
                println!("DETECTED {}: {:?} {}", os.partition, os.kind, os.name);
                others.push(os);
            }
            Ok(None) => println!("{partition}: no operating system detected"),
            Err(e) => {
                eprintln!("dracinstall bootloader: detect {partition}: {e}");
                std::process::exit(1);
            }
        }
    }
    for spec in flag_values(args, "--other-esp") {
        let Some((partition, dir)) = spec.split_once(':') else {
            eprintln!("dracinstall bootloader: --other-esp needs PARTITION:DIR (got '{spec}')");
            std::process::exit(2);
        };
        match dracinstall::dualboot::detect_in_mounted_esp(partition, std::path::Path::new(dir)) {
            Ok(Some(os)) => {
                println!("DETECTED {}: {:?} {}", os.partition, os.kind, os.name);
                others.push(os);
            }
            Ok(None) => println!("{partition}: no operating system detected"),
            Err(e) => {
                eprintln!("dracinstall bootloader: detect {partition}: {e}");
                std::process::exit(1);
            }
        }
    }
    let log = match InstallLog::open_path(&log_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinstall bootloader: {e}");
            std::process::exit(1);
        }
    };
    let cfg = dracinstall::bootloader::BootloaderConfig {
        grub_pc_dir: flag_value(args, "--grub-pc-dir")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(dracinstall::bootloader::DEFAULT_GRUB_PC_DIR)),
        grub_efi_dir: flag_value(args, "--grub-efi-dir")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(dracinstall::bootloader::DEFAULT_GRUB_EFI_DIR)),
        // The CLI stages from the shell by default (M5 flow);
        // --kernel-dir stages inside the bootloader step.
        kernel_dir: flag_value(args, "--kernel-dir").map(PathBuf::from),
        timeout_secs,
        progress: None,
        dry_run,
    };
    match dracinstall::bootloader::install_bootloader(&plan, &layout, &others, &cfg, &log) {
        Ok(installed) => {
            println!(
                "BOOTLOADER {} -> {}",
                installed.mode.name(),
                installed.cfg_path.display()
            );
            println!(
                "KERNEL {} initrd {}",
                installed.kernel,
                installed.initrd.as_deref().unwrap_or("(none)")
            );
            println!("ENTRIES {}", installed.entries);
            for s in &installed.skipped {
                println!("SKIPPED {s}");
            }
            if dry_run {
                println!("DRY-RUN: no bootloader installed, no files written");
            }
        }
        Err(e) => {
            eprintln!("dracinstall bootloader: {e}");
            std::process::exit(1);
        }
    }
}

fn cmd_apply_layout(args: &[String]) {
    let sys_root = flag_value(args, "--sys-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys"));
    let dev_root = flag_value(args, "--dev-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/dev"));
    let proc_root = flag_value(args, "--proc-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/proc"));
    let tool_dir = flag_value(args, "--tool-dir").map(PathBuf::from);
    let target_root = flag_value(args, "--target-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/dracos-install"));
    let log_path = flag_value(args, "--log")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/log/dracinstall.log"));
    let layout_out = flag_value(args, "--layout-out").map(PathBuf::from);
    let dry_run = has_flag(args, "--dry-run");

    let plan = load_plan_with_secrets(args, &sys_root, false, true);
    let log = match InstallLog::open_path(&log_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinstall apply-layout: {e}");
            std::process::exit(1);
        }
    };
    let cfg = ApplyConfig {
        sys_root,
        dev_root,
        proc_root,
        tool_dir,
        target_root,
        progress: None,
        dry_run,
    };
    match apply_layout(&plan, &cfg, &log) {
        Ok(applied) => {
            println!(
                "APPLIED {} {} -> {}",
                applied.table_kind.name(),
                format!("/dev/{}", applied.disk),
                applied.target_root.display()
            );
            for p in &applied.partitions {
                println!(
                    "PART {} uuid={} part-uuid={} {}..{} {} {}",
                    p.device,
                    p.uuid.as_deref().unwrap_or("-"),
                    p.part_uuid.as_deref().unwrap_or("-"),
                    p.first_lba,
                    p.last_lba,
                    p.spec.fs.name(),
                    p.spec
                        .mountpoint
                        .clone()
                        .unwrap_or_else(|| "(swap)".to_string()),
                );
            }
            if let Some(out_path) = layout_out {
                if let Err(e) = std::fs::write(&out_path, applied.to_json()) {
                    eprintln!(
                        "dracinstall apply-layout: write {}: {e}",
                        out_path.display()
                    );
                    std::process::exit(1);
                }
                println!("LAYOUT {}", out_path.display());
            }
            if dry_run {
                println!("DRY-RUN: no disk was touched");
            }
        }
        Err(e) => {
            eprintln!("dracinstall apply-layout: {e}");
            std::process::exit(1);
        }
    }
}

fn cmd_probe(args: &[String]) {
    let sys_root = flag_value(args, "--sys-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys"));
    let dev_root = flag_value(args, "--dev-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/dev"));
    match list_disks(&sys_root) {
        Ok(disks) => {
            if disks.is_empty() {
                println!("no disks found under {}", sys_root.display());
                return;
            }
            for disk in disks {
                match probe_disk(&sys_root, &dev_root, &disk.name) {
                    Ok(p) => println!("{}", p.summary()),
                    Err(e) => println!("{} — probe failed: {e}", disk.name),
                }
            }
        }
        Err(e) => {
            eprintln!("dracinstall probe: {e}");
            std::process::exit(1);
        }
    }
}

fn cmd_tui(args: &[String]) {
    if has_flag(args, "--help") || has_flag(args, "-h") {
        print_usage();
        std::process::exit(0);
    }
    let sys_root = flag_value(args, "--sys-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys"));
    let dev_root = flag_value(args, "--dev-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/dev"));
    // Engine overrides (live defaults = the on-media layout
    // the M5 live phase uses: repo + GRUB trees on the CD).
    let repo = flag_value(args, "--repo").unwrap_or_else(|| "file:///mnt/cdrom/repo".to_string());
    let dracpkg_bin = flag_value(args, "--dracpkg-bin")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/bin/dracpkg"));
    let grub_pc_dir = flag_value(args, "--grub-pc-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/cdrom/usr/share/dracos/grub/pc"));
    let grub_efi_dir = flag_value(args, "--grub-efi-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/cdrom/usr/share/dracos/grub/efi"));
    // The engine stages the live kernel itself (M6 verify
    // run 3): the TUI fuses install + bootloader into one
    // run, so no shell step can stage it between them.
    let kernel_dir = flag_value(args, "--kernel-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/cdrom/boot"));
    let channel = flag_value(args, "--channel").unwrap_or_else(|| "stable".to_string());
    let arch = flag_value(args, "--arch").unwrap_or_else(|| "x86_64".to_string());
    let tool_dir = flag_value(args, "--tool-dir").map(PathBuf::from);
    let target_root = flag_value(args, "--target-root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/dracos-install"));
    let log_path = flag_value(args, "--log")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/log/dracinstall.log"));
    let timeout_secs = match flag_value(args, "--timeout") {
        Some(t) => match t.parse::<u32>() {
            Ok(n) => n,
            Err(_) => {
                eprintln!("dracinstall tui: --timeout must be a number of seconds");
                std::process::exit(2);
            }
        },
        None => 5,
    };
    // Secrets (read before the terminal is touched; fail fast
    // when a required file is missing). The user password is
    // required for every install; the LUKS passphrase is only
    // needed when encryption is chosen, so it is optional here
    // and the plan build refuses an encrypted install without
    // it; the root password is optional (absent = root locked).
    // None of them ever enters the TUI state.
    let user_password = match flag_value(args, "--user-password-file") {
        Some(p) => read_secret_file(&p, "user password"),
        None => {
            eprintln!("dracinstall tui: --user-password-file FILE is required (the first user's password)");
            std::process::exit(2);
        }
    };
    let passphrase = flag_value(args, "--passphrase-file")
        .map(|p| read_secret_file(&p, "encryption passphrase"));
    let root_password =
        flag_value(args, "--root-password-file").map(|p| read_secret_file(&p, "root password"));
    // Firmware for the plan: an EFI directory under the sysfs
    // root means the machine boots UEFI (the live system has
    // /sys/firmware/efi; tests point --sys-root at a fixture).
    let efi = sys_root.join("firmware/efi").exists();
    // Probe first (read-only) so the Disk step has data. A probe
    // failure is fatal before the terminal is touched. A disk
    // whose table cannot be read is still listed (blank disk);
    // one that vanished between list and probe is skipped.
    let disks: Vec<DiskProbe> = match list_disks(&sys_root) {
        Ok(disks) => {
            let mut probes = Vec::new();
            for disk in disks {
                match probe_disk(&sys_root, &dev_root, &disk.name) {
                    Ok(p) => probes.push(p),
                    Err(e) => eprintln!("dracinstall tui: probe {}: {e}", disk.name),
                }
            }
            probes
        }
        Err(e) => {
            eprintln!("dracinstall tui: probe: {e}");
            std::process::exit(1);
        }
    };
    // Terminal::enter refuses a non-tty before touching termios
    // (the live media always runs this on a real tty).
    let mut term = match dractui::Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracinstall tui: {e}");
            std::process::exit(1);
        }
    };
    let theme = term.theme;
    let mut state = dracinstall::tui::TuiState::new(disks);
    let mut reader = dractui::KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracinstall tui: {e}");
            std::process::exit(1);
        }
    };
    // The engine runs in a worker thread so the UI stays live:
    // it sends progress events over this channel, and exactly
    // one terminal event (Done or Failed) per run. The loop
    // drains the channel every tick and folds the events into
    // the state machine.
    let (tx, rx) = std::sync::mpsc::channel::<ProgressEvent>();
    let mut engine_running = false;
    let mut terminal_seen = false;
    let mut engine_handle: Option<std::thread::JoinHandle<()>> = None;
    let mut prev = dractui::Buffer::blank(size.0, size.1);
    loop {
        // Drain progress events first: a terminal event must be
        // applied before a retry request is considered, or a
        // second worker could start while the first still runs.
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, ProgressEvent::Done | ProgressEvent::Failed(_)) {
                terminal_seen = true;
                engine_running = false;
            }
            state.apply_progress(ev);
        }
        // A worker that ended without a terminal event (panic)
        // would leave a phase Running forever: report it.
        if engine_running {
            if let Some(h) = &engine_handle {
                if h.is_finished() && !terminal_seen {
                    engine_running = false;
                    state.apply_progress(ProgressEvent::Failed(
                        "installer engine stopped unexpectedly (worker thread ended)".to_string(),
                    ));
                }
            }
        }
        // Enter on Summary starts the install: build the plan
        // from the state, then hand the engine to the worker.
        // A plan that fails validation goes back to Summary
        // with the error (no engine started, retry allowed).
        if state.take_install_request() && !engine_running {
            match state.to_plan(
                efi,
                user_password.clone(),
                passphrase.clone(),
                root_password.clone(),
            ) {
                Ok(plan) => {
                    let log = match InstallLog::open_path(&log_path) {
                        Ok(l) => l,
                        Err(e) => {
                            state.install_refused(vec![format!(
                                "open log {}: {e}",
                                log_path.display()
                            )]);
                            continue;
                        }
                    };
                    let tx2 = tx.clone();
                    let engine_cfg = EngineConfig {
                        apply: ApplyConfig {
                            sys_root: sys_root.clone(),
                            dev_root: dev_root.clone(),
                            proc_root: PathBuf::from("/proc"),
                            tool_dir: tool_dir.clone(),
                            target_root: target_root.clone(),
                            progress: Some(tx2.clone()),
                            dry_run: false,
                        },
                        install: InstallConfig {
                            repo: repo.clone(),
                            pubkey: None,
                            dracpkg_bin: dracpkg_bin.clone(),
                            channel: channel.clone(),
                            arch: arch.clone(),
                            tool_dir: tool_dir.clone(),
                            progress: Some(tx2.clone()),
                            dry_run: false,
                        },
                        bootloader: dracinstall::bootloader::BootloaderConfig {
                            grub_pc_dir: grub_pc_dir.clone(),
                            grub_efi_dir: grub_efi_dir.clone(),
                            kernel_dir: Some(kernel_dir.clone()),
                            timeout_secs,
                            progress: Some(tx2.clone()),
                            dry_run: false,
                        },
                        others: vec![],
                    };
                    engine_running = true;
                    terminal_seen = false;
                    engine_handle = Some(std::thread::spawn(move || {
                        // A panic in the engine must still end
                        // the run with a terminal event, never a
                        // hung Progress screen (the loop's
                        // is_finished guard is the backstop).
                        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run_install(&plan, &engine_cfg, &log, &tx2)
                        }));
                        if ran.is_err() {
                            let _ = tx2.send(ProgressEvent::Failed(
                                "installer engine stopped unexpectedly".to_string(),
                            ));
                        }
                    }));
                }
                Err(errs) => state.install_refused(errs),
            }
        }
        let (cols, rows) = match term.size() {
            Ok(s) => s,
            Err(_) => size,
        };
        if (cols, rows) != size {
            size = (cols, rows);
            prev = dractui::Buffer::blank(cols, rows);
        }
        let mut next = dractui::Buffer::new(cols, rows);
        state.draw(&mut next, &theme);
        let mut out = Vec::new();
        if let Err(e) = dractui::render(&mut out, &prev, &next, term.mode, None) {
            eprintln!("dracinstall tui: render failed: {e}");
            std::process::exit(1);
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracinstall tui: write failed: {e}");
            std::process::exit(1);
        }
        prev = next;
        if state.should_quit() {
            break;
        }
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracinstall tui: read failed: {e}");
                std::process::exit(1);
            }
        };
        for key in keys {
            state.handle_key(key);
        }
    }
    term.leave();
    println!("INSTALLER-QUIT step={:?}", state.step());
    if state.step() == dracinstall::tui::Step::Done {
        println!("INSTALL-COMPLETE");
    } else if let Some(err) = state.last_error() {
        println!("INSTALL-FAILED {err}");
    }
}

fn cmd_detect(args: &[String]) {
    let root = match flag_value(args, "--root") {
        Some(r) => PathBuf::from(r),
        None => {
            eprintln!("dracinstall detect: --root DIR is required");
            std::process::exit(2);
        }
    };
    let partition = match flag_value(args, "--partition") {
        Some(p) => p,
        None => {
            eprintln!("dracinstall detect: --partition NAME is required");
            std::process::exit(2);
        }
    };
    match detect_in_mounted_root(&partition, &root) {
        Ok(Some(os)) => {
            println!(
                "{}: {:?} {} {}",
                os.partition,
                os.kind,
                os.name,
                os.version.as_deref().unwrap_or("")
            );
            for e in &os.evidence {
                println!("  evidence: {e}");
            }
        }
        Ok(None) => println!("{partition}: no operating system detected"),
        Err(e) => {
            eprintln!("dracinstall detect: {e}");
            std::process::exit(1);
        }
    }
}
