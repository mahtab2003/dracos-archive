//! dracdisk — dracOS disk tool (Phase 4, M2: inspection, read-only).
//!
//! Usage:
//!   dracdisk list [--sys-root PATH]
//!   dracdisk info <dev> [--sys-root PATH] [--proc-root PATH]
//!   dracdisk partitions <path> [--sector-size N]
//!   dracdisk mounts [--proc-root PATH]
//!   dracdisk filesystems [--proc-root PATH]
//!
//! Defaults: `--sys-root /sys --proc-root /proc --sector-size 512`.
//! `partitions` accepts a block device (`/dev/vda`) or an image file.
//! Everything here is read-only: no command in this milestone writes.

use dracdisk::gpt::guid_to_string;
use dracdisk::mounts::{read_filesystems, read_mounts};
use dracdisk::sysfs::{find_block_device, list_block_devices};
use dracdisk::{detect_table, human_size, PartitionTable, DEFAULT_SECTOR_SIZE};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!("dracdisk {VERSION} — dracOS disk tool (read-only inspection)");
    println!("Usage:");
    println!("  dracdisk list [--sys-root PATH]");
    println!("  dracdisk info <dev> [--sys-root PATH] [--proc-root PATH]");
    println!("  dracdisk partitions <path> [--sector-size N]");
    println!("  dracdisk mounts [--proc-root PATH]");
    println!("  dracdisk filesystems [--proc-root PATH]");
    println!("Defaults: --sys-root /sys --proc-root /proc --sector-size 512");
}

/// Parse `--name value` / `--name=value` options out of `args`.
/// Returns (positionals, sys_root, proc_root, sector_size).
fn parse_args(args: &[String]) -> (Vec<String>, PathBuf, PathBuf, u64) {
    let mut positionals = Vec::new();
    let mut sys_root = PathBuf::from("/sys");
    let mut proc_root = PathBuf::from("/proc");
    let mut sector_size = DEFAULT_SECTOR_SIZE;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (name, inline_val): (&str, Option<String>) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        let take_value = |i: &mut usize| -> Option<String> {
            if let Some(v) = &inline_val {
                return Some(v.clone());
            }
            *i += 1;
            args.get(*i).cloned()
        };
        match name {
            "--sys-root" => {
                if let Some(v) = take_value(&mut i) {
                    sys_root = PathBuf::from(v);
                }
            }
            "--proc-root" => {
                if let Some(v) = take_value(&mut i) {
                    proc_root = PathBuf::from(v);
                }
            }
            "--sector-size" => {
                if let Some(v) = take_value(&mut i) {
                    sector_size = v.parse().unwrap_or(DEFAULT_SECTOR_SIZE);
                }
            }
            _ => positionals.push(arg.clone()),
        }
        i += 1;
    }
    (positionals, sys_root, proc_root, sector_size)
}

fn cmd_list(sys_root: &Path) -> Result<(), String> {
    let devices = list_block_devices(sys_root)
        .map_err(|e| format!("list block devices under {}: {e}", sys_root.display()))?;
    println!(
        "{:<12} {:>10} {:>4} {:>4}  {}",
        "NAME", "SIZE", "RO", "RM", "MODEL"
    );
    for dev in &devices {
        let ro = match dev.rotational {
            Some(true) => "rot",
            Some(false) => "ssd",
            None => "?",
        };
        let rm = match dev.removable {
            Some(true) => "rem",
            Some(false) => "-",
            None => "?",
        };
        println!(
            "{:<12} {:>10} {:>4} {:>4}  {}",
            dev.name,
            human_size(dev.size_bytes()),
            ro,
            rm,
            dev.model.as_deref().unwrap_or("")
        );
        for part in &dev.partitions {
            println!(
                "  {:<10} {:>10}  start {}",
                part.name,
                human_size(part.size_sectors * 512),
                part.start_sector
            );
        }
    }
    Ok(())
}

fn cmd_info(dev_name: &str, sys_root: &Path, proc_root: &Path) -> Result<(), String> {
    let name = dev_name.trim_start_matches("/dev/");
    let dev = find_block_device(sys_root, name)
        .map_err(|e| format!("read {}: {e}", sys_root.join("block").join(name).display()))?
        .ok_or_else(|| format!("no block device {name} under {}", sys_root.display()))?;
    println!("{:<12} {}", "device", format!("/dev/{}", dev.name));
    println!(
        "{:<12} {} ({})",
        "size",
        human_size(dev.size_bytes()),
        dev.size_sectors
    );
    println!("{:<12} {}:{}", "major:minor", dev.major, dev.minor);
    println!(
        "{:<12} {}",
        "rotational",
        match dev.rotational {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        }
    );
    println!(
        "{:<12} {}",
        "removable",
        match dev.removable {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        }
    );
    if let Some(model) = &dev.model {
        println!("{:<12} {model}", "model");
    }
    for part in &dev.partitions {
        println!(
            "{:<12} {} {} sectors @ {}",
            "partition", part.name, part.size_sectors, part.start_sector
        );
    }
    if let Ok(mounts) = read_mounts(proc_root) {
        for m in mounts.iter().filter(|m| {
            m.device == format!("/dev/{}", dev.name)
                || dev
                    .partitions
                    .iter()
                    .any(|p| m.device == format!("/dev/{}", p.name))
        }) {
            println!(
                "{:<12} {} on {} ({})",
                "mounted", m.device, m.mountpoint, m.fstype
            );
        }
    }
    Ok(())
}

fn cmd_partitions(path: &Path, sector_size: u64) -> Result<(), String> {
    match detect_table(path, sector_size)? {
        PartitionTable::Mbr(table) => {
            println!("MBR partition table on {}", path.display());
            println!(
                "{:<4} {:<6} {:>12} {:>12} {:>10}  {}",
                "#", "BOOT", "START", "END", "SECTORS", "TYPE"
            );
            for (i, e) in table.entries.iter().enumerate() {
                let end = e.first_lba + e.sectors - 1;
                println!(
                    "{:<4} {:<6} {:>12} {:>12} {:>10}  {}",
                    i + 1,
                    if e.bootable { "*" } else { "" },
                    e.first_lba,
                    end,
                    e.sectors,
                    e.type_name().unwrap_or("Unknown")
                );
            }
            if table.entries.is_empty() {
                println!("(no partitions)");
            }
        }
        PartitionTable::Gpt(table) => {
            let h = &table.header;
            println!("GPT partition table on {}", path.display());
            println!("disk GUID     {}", guid_to_string(&h.disk_guid));
            println!("revision      {:#x}", h.revision);
            println!("usable LBAs   {}–{}", h.first_usable_lba, h.last_usable_lba);
            println!(
                "entries       {} × {} bytes @ LBA {}",
                h.entries_count, h.entry_size, h.entries_lba
            );
            println!(
                "{:<4} {:<12} {:>12} {:>12} {:>10}  {}",
                "#", "NAME", "START", "END", "SECTORS", "TYPE"
            );
            for (i, e) in table.entries.iter().enumerate() {
                println!(
                    "{:<4} {:<12} {:>12} {:>12} {:>10}  {}",
                    i + 1,
                    e.name,
                    e.first_lba,
                    e.last_lba,
                    e.sectors(),
                    e.type_name().unwrap_or("Unknown")
                );
                println!("     type GUID {}", guid_to_string(&e.type_guid));
            }
            if table.entries.is_empty() {
                println!("(no partitions)");
            }
        }
    }
    Ok(())
}

fn cmd_mounts(proc_root: &Path) -> Result<(), String> {
    let mounts = read_mounts(proc_root)
        .map_err(|e| format!("read {}: {e}", proc_root.join("mounts").display()))?;
    for m in &mounts {
        println!(
            "{} on {} type {} ({})",
            m.device, m.mountpoint, m.fstype, m.options
        );
    }
    Ok(())
}

fn cmd_filesystems(proc_root: &Path) -> Result<(), String> {
    let filesystems = read_filesystems(proc_root)
        .map_err(|e| format!("read {}: {e}", proc_root.join("filesystems").display()))?;
    for f in &filesystems {
        println!("{}{}", if f.nodev { "nodev " } else { "" }, f.name);
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        usage();
        return Ok(());
    }
    let (positionals, sys_root, proc_root, sector_size) = parse_args(&args[1..]);
    match args[0].as_str() {
        "list" => cmd_list(&sys_root),
        "info" => {
            let dev = positionals.first().ok_or("usage: dracdisk info <dev>")?;
            cmd_info(dev, &sys_root, &proc_root)
        }
        "partitions" => {
            let path = positionals
                .first()
                .ok_or("usage: dracdisk partitions <path>")?;
            cmd_partitions(Path::new(path), sector_size)
        }
        "mounts" => cmd_mounts(&proc_root),
        "filesystems" => cmd_filesystems(&proc_root),
        other => Err(format!("unknown subcommand {other} (see dracdisk --help)")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dracdisk: {e}");
            ExitCode::FAILURE
        }
    }
}
