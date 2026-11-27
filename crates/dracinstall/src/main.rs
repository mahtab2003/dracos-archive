//! `dracinstall` — thin CLI over the installer engine library.
//!
//! Phase 9 M2 ships `apply-layout` (partition + format + mount
//! a target tree from a plan file); `install` (M3) and `tui`
//! (M6) are still refused explicitly until then.
//!
//!   dracinstall probe [--sys-root DIR] [--dev-root DIR]
//!   dracinstall detect --root DIR --partition NAME
//!   dracinstall apply-layout --plan FILE [--passphrase-file FILE]
//!       [--target-root DIR] [--dry-run] [--log PATH]
//!       [--sys-root DIR] [--dev-root DIR] [--proc-root DIR] [--tool-dir DIR]
//!   dracinstall --help | --version

use std::path::PathBuf;

use dracinstall::apply::{apply_layout, ApplyConfig};
use dracinstall::dualboot::detect_in_mounted_root;
use dracinstall::log::InstallLog;
use dracinstall::plan_json::load_plan_file;
use dracinstall::probe::{list_disks, probe_disk};

fn usage() -> ! {
    eprintln!("dracinstall — dracOS installer engine (Phase 9)");
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  dracinstall probe [--sys-root DIR] [--dev-root DIR]");
    eprintln!("  dracinstall detect --root DIR --partition NAME");
    eprintln!("  dracinstall apply-layout --plan FILE [--passphrase-file FILE]");
    eprintln!("      [--target-root DIR] [--dry-run] [--log PATH]");
    eprintln!("      [--sys-root DIR] [--dev-root DIR] [--proc-root DIR] [--tool-dir DIR]");
    eprintln!("  dracinstall --help | --version");
    eprintln!();
    eprintln!("probe lists whole disks and their partition tables (read-only).");
    eprintln!("detect classifies the OS on a read-only mounted partition root.");
    eprintln!("apply-layout partitions, formats and mounts a target tree from a plan file.");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "--help" | "-h" => {
            eprintln!("dracinstall — dracOS installer engine (Phase 9)");
            eprintln!("probe | detect | apply-layout | --help | --version");
            std::process::exit(0);
        }
        "--version" => {
            println!("dracinstall {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        "probe" => cmd_probe(&args[1..]),
        "detect" => cmd_detect(&args[1..]),
        "apply-layout" => cmd_apply_layout(&args[1..]),
        "install" | "tui" => {
            eprintln!(
                "dracinstall {} is not implemented yet (Phase 9 M3/M6)",
                args[0]
            );
            std::process::exit(2);
        }
        other => {
            eprintln!("dracinstall: unknown subcommand '{other}'");
            usage();
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn cmd_apply_layout(args: &[String]) {
    let plan_path = match flag_value(args, "--plan") {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!("dracinstall apply-layout: --plan FILE is required");
            std::process::exit(2);
        }
    };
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
    let dry_run = has_flag(args, "--dry-run");

    let mut plan = match load_plan_file(&plan_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracinstall apply-layout: {e}");
            std::process::exit(1);
        }
    };
    // The encryption passphrase never lives in the plan file: it
    // comes from --passphrase-file (one trailing newline stripped).
    if plan.encrypted {
        let pass_path = match flag_value(args, "--passphrase-file") {
            Some(p) => p,
            None => {
                eprintln!("dracinstall apply-layout: encrypted plan needs --passphrase-file FILE");
                std::process::exit(2);
            }
        };
        match std::fs::read_to_string(&pass_path) {
            Ok(text) => {
                let pass = text.trim_end_matches(['\n', '\r']).to_string();
                plan.encryption_passphrase = Some(pass.clone());
                plan.encryption_passphrase_confirm = Some(pass);
            }
            Err(e) => {
                eprintln!("dracinstall apply-layout: read {pass_path}: {e}");
                std::process::exit(1);
            }
        }
    }
    // Probe the disk size when the plan file omits it.
    if plan.disk_size_bytes == 0 {
        match dracdisk::sysfs::find_block_device(&sys_root, &plan.disk) {
            Ok(Some(dev)) => plan.disk_size_bytes = dev.size_bytes(),
            Ok(None) => {
                eprintln!(
                    "dracinstall apply-layout: disk {} not found under {}; give disk_size_bytes in the plan",
                    plan.disk,
                    sys_root.display()
                );
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("dracinstall apply-layout: probe disk size: {e}");
                std::process::exit(1);
            }
        }
    }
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
