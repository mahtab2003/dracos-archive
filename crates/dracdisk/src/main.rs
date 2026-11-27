//! dracdisk — dracOS disk tool (Phase 4, M2 inspection + M3 wrappers
//! + M4 LUKS + M5 snapshots + M6 quotas/zram).
//!
//! Usage:
//!   dracdisk list [--sys-root PATH]
//!   dracdisk info <dev> [--sys-root PATH] [--proc-root PATH]
//!   dracdisk partitions <path> [--sector-size N]
//!   dracdisk mounts [--proc-root PATH]
//!   dracdisk filesystems [--proc-root PATH]
//!   dracdisk mkfs <type> <dev> [--label L] [--force]
//!   dracdisk mount <dev> <dir> [--type T] [--options O]
//!   dracdisk umount <dev|dir>
//!   dracdisk fsck <dev> [--type T] [--repair]
//!   dracdisk resize <dev> [--type T] [--size N]
//!   dracdisk luksFormat <dev> --force [--key-file F] [--cipher C]
//!       [--key-size N] [--hash H] [--pbkdf P] [--pbkdf-memory KiB]
//!       [--pbkdf-parallel N] [--iter-time MS] [--label L]
//!   dracdisk luksOpen <dev> <name> [--key-file F]
//!   dracdisk luksClose <name>
//!   dracdisk luksDump <dev|image>
//!   dracdisk snapshot create <src> <dest> [--readonly]
//!   dracdisk snapshot list <dir>
//!   dracdisk snapshot delete <path> --force
//!   dracdisk snapshot rollback <path> --force [--state-file F]
//!   dracdisk quota on <dev> [--type user|group]
//!   dracdisk quota off <dev> [--type user|group]
//!   dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>
//!       [--inode-soft N --inode-hard N]
//!   dracdisk quota report <dev> [user|group] [name-or-id]
//!   dracdisk zram <size> [--device N]
//!   dracdisk zram off [--device N]
//!   dracdisk zram status [--device N]
//!   dracdisk tui [--sys-root PATH] [--proc-root PATH] [--dev-root PATH]
//!
//! Defaults: `--sys-root /sys --proc-root /proc --sector-size 512`.
//! `partitions` accepts a block device (`/dev/vda`) or an image file.
//! The M3 wrappers are destructive and guarded: the target must be an
//! unmounted block device under `/dev`, and `mkfs` needs `--force`.
//! `--dev-root` / `--tool-dir` are test overrides (see ops.rs); the
//! guest always runs with `/dev` and the tools on `PATH`.
//! `luksFormat`/`luksOpen` take the passphrase from `--key-file` (a
//! 0600 file) or from cryptsetup's stdin prompt; the passphrase never
//! appears in an argv. Argon2id's default memory cost is 1 GiB —
//! `--pbkdf-memory` lowers it for the 512 MB guest.
//! Quota block limits are in 1 KiB units (0 = no limit); the device
//! must be an ext4 filesystem mounted with usrquota/grpquota —
//! `quota on` adds the option and re-enables via a read-only to
//! read-write remount cycle (see quota.rs). `zram` size is bytes,
//! a K/M/G suffix, or a percentage of total RAM (`50%`).

use dracdisk::gpt::guid_to_string;
use dracdisk::luks::LuksFormatOpts;
use dracdisk::mounts::{read_filesystems, read_mounts};
use dracdisk::ops::OpsConfig;
use dracdisk::sysfs::{find_block_device, list_block_devices};
use dracdisk::{detect_table, human_size, PartitionTable, DEFAULT_SECTOR_SIZE};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!("dracdisk {VERSION} — dracOS disk tool");
    println!("Usage:");
    println!("  dracdisk list [--sys-root PATH]");
    println!("  dracdisk info <dev> [--sys-root PATH] [--proc-root PATH]");
    println!("  dracdisk partitions <path> [--sector-size N]");
    println!("  dracdisk mounts [--proc-root PATH]");
    println!("  dracdisk filesystems [--proc-root PATH]");
    println!("  dracdisk mkfs <type> <dev> [--label L] [--force]");
    println!("  dracdisk mount <dev> <dir> [--type T] [--options O]");
    println!("  dracdisk umount <dev|dir>");
    println!("  dracdisk fsck <dev> [--type T] [--repair]");
    println!("  dracdisk resize <dev> [--type T] [--size N]");
    println!("  dracdisk luksFormat <dev> --force [--key-file F] [--cipher C]");
    println!("      [--key-size N] [--hash H] [--pbkdf P] [--pbkdf-memory KiB]");
    println!("      [--pbkdf-parallel N] [--iter-time MS] [--label L]");
    println!("  dracdisk luksOpen <dev> <name> [--key-file F]");
    println!("  dracdisk luksClose <name>");
    println!("  dracdisk luksDump <dev|image>");
    println!("  dracdisk snapshot create <src> <dest> [--readonly]");
    println!("  dracdisk snapshot list <dir>");
    println!("  dracdisk snapshot delete <path> --force");
    println!("  dracdisk snapshot rollback <path> --force [--state-file F]");
    println!("  dracdisk quota on <dev> [--type user|group]");
    println!("  dracdisk quota off <dev> [--type user|group]");
    println!("  dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>");
    println!("      [--inode-soft N --inode-hard N]");
    println!("  dracdisk quota report <dev> [user|group] [name-or-id]");
    println!("  dracdisk zram <size> [--device N]");
    println!("  dracdisk zram off [--device N]");
    println!("  dracdisk zram status [--device N]");
    println!("Defaults: --sys-root /sys --proc-root /proc --sector-size 512");
    println!("mkfs/mount/fsck/resize are guarded: unmounted block device under /dev;");
    println!("mkfs needs --force. fsck without --repair is a read-only check.");
    println!("luksFormat needs --force; passphrase from --key-file (0600) or stdin.");
    println!("Argon2id default memory is 1 GiB — use --pbkdf-memory on small guests.");
    println!("snapshot delete/rollback need --force; rollback takes effect on next mount.");
    println!("Quota block limits are in 1 KiB units (0 = no limit); ext4 only;");
    println!("the device must be mounted — `quota on` adds usrquota/grpquota.");
    println!("zram size is bytes, a K/M/G suffix, or a percentage of RAM (50%).");
    println!("  dracdisk tui [--sys-root PATH] [--proc-root PATH] [--dev-root PATH]");
}

/// All parsed CLI options.
struct Opts {
    sys_root: PathBuf,
    proc_root: PathBuf,
    dev_root: PathBuf,
    tool_dir: Option<PathBuf>,
    sector_size: u64,
    fstype: Option<String>,
    label: Option<String>,
    options: Option<String>,
    size: Option<String>,
    force: bool,
    repair: bool,
    readonly: bool,
    state_file: Option<PathBuf>,
    key_file: Option<PathBuf>,
    cipher: Option<String>,
    key_size: Option<u32>,
    hash: Option<String>,
    pbkdf: Option<String>,
    pbkdf_memory: Option<u64>,
    pbkdf_parallel: Option<u32>,
    iter_time: Option<u64>,
    device: Option<u32>,
    inode_soft: Option<u64>,
    inode_hard: Option<u64>,
}

/// Parse `--name value` / `--name=value` / `--flag` options out of `args`.
/// Returns (positionals, opts).
fn parse_args(args: &[String]) -> (Vec<String>, Opts) {
    let mut positionals = Vec::new();
    let mut opts = Opts {
        sys_root: PathBuf::from("/sys"),
        proc_root: PathBuf::from("/proc"),
        dev_root: PathBuf::from("/dev"),
        tool_dir: None,
        sector_size: DEFAULT_SECTOR_SIZE,
        fstype: None,
        label: None,
        options: None,
        size: None,
        force: false,
        repair: false,
        readonly: false,
        state_file: None,
        key_file: None,
        cipher: None,
        key_size: None,
        hash: None,
        pbkdf: None,
        pbkdf_memory: None,
        pbkdf_parallel: None,
        iter_time: None,
        device: None,
        inode_soft: None,
        inode_hard: None,
    };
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
                    opts.sys_root = PathBuf::from(v);
                }
            }
            "--proc-root" => {
                if let Some(v) = take_value(&mut i) {
                    opts.proc_root = PathBuf::from(v);
                }
            }
            "--dev-root" => {
                if let Some(v) = take_value(&mut i) {
                    opts.dev_root = PathBuf::from(v);
                }
            }
            "--tool-dir" => {
                if let Some(v) = take_value(&mut i) {
                    opts.tool_dir = Some(PathBuf::from(v));
                }
            }
            "--sector-size" => {
                if let Some(v) = take_value(&mut i) {
                    opts.sector_size = v.parse().unwrap_or(DEFAULT_SECTOR_SIZE);
                }
            }
            "--type" => {
                if let Some(v) = take_value(&mut i) {
                    opts.fstype = Some(v);
                }
            }
            "--label" => {
                if let Some(v) = take_value(&mut i) {
                    opts.label = Some(v);
                }
            }
            "--options" => {
                if let Some(v) = take_value(&mut i) {
                    opts.options = Some(v);
                }
            }
            "--size" => {
                if let Some(v) = take_value(&mut i) {
                    opts.size = Some(v);
                }
            }
            "--force" => opts.force = true,
            "--repair" => opts.repair = true,
            "--readonly" => opts.readonly = true,
            "--state-file" => {
                if let Some(v) = take_value(&mut i) {
                    opts.state_file = Some(PathBuf::from(v));
                }
            }
            "--key-file" => {
                if let Some(v) = take_value(&mut i) {
                    opts.key_file = Some(PathBuf::from(v));
                }
            }
            "--cipher" => {
                if let Some(v) = take_value(&mut i) {
                    opts.cipher = Some(v);
                }
            }
            "--key-size" => {
                if let Some(v) = take_value(&mut i) {
                    opts.key_size = v.parse().ok();
                }
            }
            "--hash" => {
                if let Some(v) = take_value(&mut i) {
                    opts.hash = Some(v);
                }
            }
            "--pbkdf" => {
                if let Some(v) = take_value(&mut i) {
                    opts.pbkdf = Some(v);
                }
            }
            "--pbkdf-memory" => {
                if let Some(v) = take_value(&mut i) {
                    opts.pbkdf_memory = v.parse().ok();
                }
            }
            "--pbkdf-parallel" => {
                if let Some(v) = take_value(&mut i) {
                    opts.pbkdf_parallel = v.parse().ok();
                }
            }
            "--iter-time" => {
                if let Some(v) = take_value(&mut i) {
                    opts.iter_time = v.parse().ok();
                }
            }
            "--device" => {
                if let Some(v) = take_value(&mut i) {
                    opts.device = v.parse().ok();
                }
            }
            "--inode-soft" => {
                if let Some(v) = take_value(&mut i) {
                    opts.inode_soft = v.parse().ok();
                }
            }
            "--inode-hard" => {
                if let Some(v) = take_value(&mut i) {
                    opts.inode_hard = v.parse().ok();
                }
            }
            _ => positionals.push(arg.clone()),
        }
        i += 1;
    }
    (positionals, opts)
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

fn cmd_tui(raw: &[String], positionals: &[String], opts: &Opts) -> i32 {
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracdisk tui {VERSION} — dracOS disk tool front-end");
        println!("usage: dracdisk tui [--sys-root PATH] [--proc-root PATH] [--dev-root PATH]");
        println!("  Devices / Mounts / Snapshots / Zram views. m mounts a partition, u unmounts, f formats (type the device name to confirm), q quits.");
        return 0;
    }
    if raw.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracdisk tui {VERSION}");
        return 0;
    }
    // Terminal first: refuse a non-tty before any load, so nothing
    // (device listing, snapshot probing) can shadow the refusal
    // (the M5 sysroot smoke failure class).
    if let Err(e) = dractui::Terminal::check_tty() {
        eprintln!("dracdisk tui: {e}");
        return 1;
    }
    if !positionals.is_empty() {
        eprintln!("dracdisk tui: unexpected argument '{}'", positionals[0]);
        return 2;
    }
    dracdisk::tui::run(dracdisk::tui::TuiArgs {
        sys_root: opts.sys_root.clone(),
        proc_root: opts.proc_root.clone(),
        dev_root: opts.dev_root.clone(),
        tool_dir: opts.tool_dir.clone(),
    })
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        usage();
        return Ok(());
    }
    let (positionals, opts) = parse_args(&args[1..]);
    let ops_cfg = OpsConfig::new(
        opts.proc_root.clone(),
        opts.dev_root.clone(),
        opts.tool_dir.clone(),
    );
    match args[0].as_str() {
        "tui" => {
            std::process::exit(cmd_tui(&args[1..], &positionals, &opts));
        }
        "list" => cmd_list(&opts.sys_root),
        "info" => {
            let dev = positionals.first().ok_or("usage: dracdisk info <dev>")?;
            cmd_info(dev, &opts.sys_root, &opts.proc_root)
        }
        "partitions" => {
            let path = positionals
                .first()
                .ok_or("usage: dracdisk partitions <path>")?;
            cmd_partitions(Path::new(path), opts.sector_size)
        }
        "mounts" => cmd_mounts(&opts.proc_root),
        "filesystems" => cmd_filesystems(&opts.proc_root),
        "mkfs" => {
            let fstype = positionals
                .first()
                .ok_or("usage: dracdisk mkfs <type> <dev> [--label L] [--force]")?;
            let dev = positionals
                .get(1)
                .ok_or("usage: dracdisk mkfs <type> <dev> [--label L] [--force]")?;
            dracdisk::ops::cmd_mkfs(
                fstype,
                Path::new(dev),
                opts.label.as_deref(),
                opts.force,
                &ops_cfg,
            )
        }
        "mount" => {
            let dev = positionals
                .first()
                .ok_or("usage: dracdisk mount <dev> <dir> [--type T] [--options O]")?;
            let dir = positionals
                .get(1)
                .ok_or("usage: dracdisk mount <dev> <dir> [--type T] [--options O]")?;
            dracdisk::ops::cmd_mount(
                Path::new(dev),
                Path::new(dir),
                opts.fstype.as_deref(),
                opts.options.as_deref(),
                &ops_cfg,
            )
        }
        "umount" => {
            let target = positionals
                .first()
                .ok_or("usage: dracdisk umount <dev|dir>")?;
            dracdisk::ops::cmd_umount(target, &ops_cfg)
        }
        "fsck" => {
            let dev = positionals
                .first()
                .ok_or("usage: dracdisk fsck <dev> [--type T] [--repair]")?;
            dracdisk::ops::cmd_fsck(
                Path::new(dev),
                opts.fstype.as_deref(),
                opts.repair,
                &ops_cfg,
            )
        }
        "resize" => {
            let dev = positionals
                .first()
                .ok_or("usage: dracdisk resize <dev> [--type T] [--size N]")?;
            dracdisk::ops::cmd_resize(
                Path::new(dev),
                opts.fstype.as_deref(),
                opts.size.as_deref(),
                &ops_cfg,
            )
        }
        "luksFormat" => {
            let dev = positionals
                .first()
                .ok_or("usage: dracdisk luksFormat <dev> --force [--key-file F]")?;
            dracdisk::luks::cmd_luks_format(
                Path::new(dev),
                opts.force,
                &LuksFormatOpts {
                    cipher: opts.cipher,
                    key_size: opts.key_size,
                    hash: opts.hash,
                    pbkdf: opts.pbkdf,
                    pbkdf_memory: opts.pbkdf_memory,
                    pbkdf_parallel: opts.pbkdf_parallel,
                    iter_time: opts.iter_time,
                    label: opts.label,
                    key_file: opts.key_file,
                },
                &ops_cfg,
            )
        }
        "luksOpen" => {
            let dev = positionals
                .first()
                .ok_or("usage: dracdisk luksOpen <dev> <name> [--key-file F]")?;
            let name = positionals
                .get(1)
                .ok_or("usage: dracdisk luksOpen <dev> <name> [--key-file F]")?;
            dracdisk::luks::cmd_luks_open(Path::new(dev), name, opts.key_file.as_deref(), &ops_cfg)
        }
        "luksClose" => {
            let name = positionals
                .first()
                .ok_or("usage: dracdisk luksClose <name>")?;
            dracdisk::luks::cmd_luks_close(name, &ops_cfg)
        }
        "luksDump" => {
            let path = positionals
                .first()
                .ok_or("usage: dracdisk luksDump <dev|image>")?;
            dracdisk::luks::cmd_luks_dump(Path::new(path))
        }
        "snapshot" => {
            let sub = positionals
                .first()
                .ok_or("usage: dracdisk snapshot create|list|delete|rollback ...")?;
            match sub.as_str() {
                "create" => {
                    let src = positionals
                        .get(1)
                        .ok_or("usage: dracdisk snapshot create <src> <dest> [--readonly]")?;
                    let dest = positionals
                        .get(2)
                        .ok_or("usage: dracdisk snapshot create <src> <dest> [--readonly]")?;
                    dracdisk::snapshot::cmd_snapshot_create(
                        Path::new(src),
                        Path::new(dest),
                        opts.readonly,
                    )
                }
                "list" => {
                    let dir = positionals
                        .get(1)
                        .ok_or("usage: dracdisk snapshot list <dir>")?;
                    dracdisk::snapshot::cmd_snapshot_list(Path::new(dir))
                }
                "delete" => {
                    let path = positionals
                        .get(1)
                        .ok_or("usage: dracdisk snapshot delete <path> --force")?;
                    dracdisk::snapshot::cmd_snapshot_delete(Path::new(path), opts.force)
                }
                "rollback" => {
                    let path = positionals
                        .get(1)
                        .ok_or("usage: dracdisk snapshot rollback <path> --force")?;
                    let state_file = opts
                        .state_file
                        .unwrap_or_else(|| PathBuf::from(dracdisk::snapshot::DEFAULT_STATE_FILE));
                    dracdisk::snapshot::cmd_snapshot_rollback(
                        Path::new(path),
                        &state_file,
                        opts.force,
                    )
                }
                other => Err(format!("unknown snapshot subcommand {other}")),
            }
        }
        "quota" => {
            let sub = positionals
                .first()
                .ok_or("usage: dracdisk quota on|off|set|report ...")?;
            match sub.as_str() {
                "on" => {
                    let dev = positionals
                        .get(1)
                        .ok_or("usage: dracdisk quota on <dev> [--type user|group]")?;
                    let qtypes = dracdisk::quota::parse_quota_types(opts.fstype.as_deref())?;
                    dracdisk::quota::cmd_quota_on(Path::new(dev), &qtypes, &ops_cfg)
                }
                "off" => {
                    let dev = positionals
                        .get(1)
                        .ok_or("usage: dracdisk quota off <dev> [--type user|group]")?;
                    let qtypes = dracdisk::quota::parse_quota_types(opts.fstype.as_deref())?;
                    dracdisk::quota::cmd_quota_off(Path::new(dev), &qtypes, &ops_cfg)
                }
                "set" => {
                    let dev = positionals.get(1).ok_or(
                        "usage: dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>",
                    )?;
                    let kind = positionals.get(2).ok_or(
                        "usage: dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>",
                    )?;
                    let qtype = dracdisk::quota::parse_quota_type(kind)?;
                    let name_or_id = positionals.get(3).ok_or(
                        "usage: dracdisk quota set <dev> <user|group> <name-or-id> <soft> <hard>",
                    )?;
                    let soft: u64 = positionals
                        .get(4)
                        .and_then(|s| s.parse().ok())
                        .ok_or("quota set: <soft> must be a number of 1K blocks")?;
                    let hard: u64 = positionals
                        .get(5)
                        .and_then(|s| s.parse().ok())
                        .ok_or("quota set: <hard> must be a number of 1K blocks")?;
                    if opts.inode_soft.is_some() != opts.inode_hard.is_some() {
                        return Err(
                            "--inode-soft and --inode-hard must be given together".to_string()
                        );
                    }
                    dracdisk::quota::cmd_quota_set(
                        Path::new(dev),
                        qtype,
                        name_or_id,
                        &dracdisk::quota::QuotaSetOpts {
                            block_soft: soft,
                            block_hard: hard,
                            inode_soft: opts.inode_soft,
                            inode_hard: opts.inode_hard,
                        },
                        Path::new("/"),
                        &ops_cfg,
                    )
                }
                "report" => {
                    let dev = positionals
                        .get(1)
                        .ok_or("usage: dracdisk quota report <dev> [user|group] [name-or-id]")?;
                    let qtype = match positionals.get(2) {
                        Some(t) => dracdisk::quota::parse_quota_type(t)?,
                        None => dracdisk::quota::QuotaType::User,
                    };
                    let id = positionals.get(3).map(|s| s.as_str());
                    dracdisk::quota::cmd_quota_report(
                        Path::new(dev),
                        qtype,
                        id,
                        Path::new("/"),
                        &ops_cfg,
                    )
                }
                other => Err(format!("unknown quota subcommand {other}")),
            }
        }
        "zram" => {
            let index = opts.device.unwrap_or(dracdisk::zram::DEFAULT_ZRAM_INDEX);
            let sub = positionals.first().map(|s| s.as_str());
            match sub {
                None => Err("usage: dracdisk zram <size>|off|status [--device N]".to_string()),
                Some("off") => {
                    dracdisk::zram::cmd_zram_off(index, &opts.sys_root, &opts.proc_root, &ops_cfg)
                }
                Some("status") => dracdisk::zram::cmd_zram_status(
                    index,
                    &opts.sys_root,
                    &opts.proc_root,
                    &ops_cfg,
                ),
                Some(size) => {
                    dracdisk::zram::cmd_zram(size, index, &opts.sys_root, &opts.proc_root, &ops_cfg)
                }
            }
        }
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
