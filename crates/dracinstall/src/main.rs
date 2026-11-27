//! `dracinstall` — thin CLI over the installer engine library.
//!
//! Phase 9 M1 ships the read-only subcommands; the destructive
//! ones (`install`, `tui`) land in M2/M6 and are refused
//! explicitly until then — a CLI that silently pretends to
//! install would be worse than one that says no.
//!
//!   dracinstall probe [--sys-root DIR] [--dev-root DIR]
//!   dracinstall detect --root DIR --partition NAME
//!   dracinstall --help | --version

use std::path::PathBuf;

use dracinstall::dualboot::detect_in_mounted_root;
use dracinstall::probe::{list_disks, probe_disk};

fn usage() -> ! {
    eprintln!("dracinstall — dracOS installer engine (Phase 9)");
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  dracinstall probe [--sys-root DIR] [--dev-root DIR]");
    eprintln!("  dracinstall detect --root DIR --partition NAME");
    eprintln!("  dracinstall --help | --version");
    eprintln!();
    eprintln!("probe lists whole disks and their partition tables (read-only).");
    eprintln!("detect classifies the OS on a read-only mounted partition root.");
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
            eprintln!("probe | detect | --help | --version");
            std::process::exit(0);
        }
        "--version" => {
            println!("dracinstall {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        "probe" => cmd_probe(&args[1..]),
        "detect" => cmd_detect(&args[1..]),
        "install" | "tui" => {
            eprintln!(
                "dracinstall {} is not implemented yet (Phase 9 M2/M6)",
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
