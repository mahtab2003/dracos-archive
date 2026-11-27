//! zram swap devices (Phase 4, M6): `dracdisk zram <size>`,
//! `dracdisk zram off`, `dracdisk zram status`.
//!
//! The kernel only provides the device (`ZRAM=y`, M1); policy lives
//! here. Setup is: write the size in bytes to
//! `/sys/block/zram<N>/disksize`, then `mkswap` + `swapon` on the
//! device node (both util-linux tools, staged in M3). Teardown is
//! `swapoff` + writing `1` to `/sys/block/zram<N>/reset`.
//!
//! The size argument is bytes, a `K`/`M`/`G` suffix (1024-based), or
//! a percentage of total RAM (`50%`, read from `/proc/meminfo`).
//! The default device is `zram0`; the dracinit unit `zram.service`
//! runs `dracdisk zram 50%` at boot (50% of RAM on a ≤1 GB box, per
//! the Phase 4 design). The device node (`/dev/zram0`) is created by
//! dracdev, so setup waits for it briefly after writing `disksize`
//! instead of assuming it already exists.

use crate::ops::OpsConfig;
use std::fs;
use std::path::{Path, PathBuf};

/// Default zram device index.
pub const DEFAULT_ZRAM_INDEX: u32 = 0;

/// Parse a size: plain bytes (`268435456`), a `K`/`M`/`G` suffix
/// (`256M`, 1024-based), or a percentage of total RAM (`50%`).
/// `mem_total_bytes` is only consulted for the percentage form.
pub fn parse_size(s: &str, mem_total_bytes: u64) -> Result<u64, String> {
    let s = s.trim();
    if let Some(pct) = s.strip_suffix('%') {
        let n: u64 = pct
            .trim()
            .parse()
            .map_err(|_| format!("bad zram size {s:?} (expected like 256M or 50%)"))?;
        if n == 0 || n > 100 {
            return Err(format!("zram percentage out of range: {s} (1–100%)"));
        }
        return Ok(mem_total_bytes * n / 100);
    }
    let (num, mult) = match s.chars().last() {
        Some('K') | Some('k') => (&s[..s.len() - 1], 1024u64),
        Some('M') | Some('m') => (&s[..s.len() - 1], 1024u64 * 1024),
        Some('G') | Some('g') => (&s[..s.len() - 1], 1024u64 * 1024 * 1024),
        Some('B') | Some('b') => (&s[..s.len() - 1], 1u64),
        _ => (s, 1u64),
    };
    let n: u64 = num
        .trim()
        .parse()
        .map_err(|_| format!("bad zram size {s:?} (expected like 256M or 50%)"))?;
    n.checked_mul(mult)
        .ok_or_else(|| format!("zram size overflows: {s}"))
}

/// `MemTotal` from `/proc/meminfo` (kB) as bytes.
pub fn mem_total_bytes(proc_root: &Path) -> Result<u64, String> {
    let text = fs::read_to_string(proc_root.join("meminfo"))
        .map_err(|e| format!("read {}: {e}", proc_root.join("meminfo").display()))?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let num: u64 = rest
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .map_err(|_| format!("bad MemTotal line: {line}"))?;
            return Ok(num * 1024);
        }
    }
    Err(format!(
        "no MemTotal in {}",
        proc_root.join("meminfo").display()
    ))
}

/// Paths for one zram device.
pub struct ZramPaths {
    pub sys_dir: PathBuf,
    pub dev_node: PathBuf,
}

pub fn zram_paths(sys_root: &Path, dev_root: &Path, index: u32) -> ZramPaths {
    ZramPaths {
        sys_dir: sys_root.join("block").join(format!("zram{index}")),
        dev_node: dev_root.join(format!("zram{index}")),
    }
}

fn read_attr(dir: &Path, name: &str) -> Result<String, String> {
    let p = dir.join(name);
    fs::read_to_string(&p)
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("read {}: {e}", p.display()))
}

fn write_attr(dir: &Path, name: &str, value: &str) -> Result<(), String> {
    let p = dir.join(name);
    fs::write(&p, value).map_err(|e| format!("write {}: {e}", p.display()))
}

fn read_attr_u64(dir: &Path, name: &str) -> Result<u64, String> {
    let s = read_attr(dir, name)?;
    s.parse::<u64>()
        .map_err(|_| format!("bad {} in {}: {s:?}", name, dir.join(name).display()))
}

/// Is this device node listed as swap in `/proc/swaps`?
fn in_swaps(dev_node: &Path, proc_root: &Path) -> bool {
    let Ok(text) = fs::read_to_string(proc_root.join("swaps")) else {
        return false;
    };
    let name = dev_node
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    text.lines().any(|l| {
        let first = l.split_whitespace().next().unwrap_or("");
        first == dev_node.display().to_string()
            || name.as_deref() == Some(first.trim_start_matches("/dev/"))
            || first.ends_with(&format!("/{}", name.clone().unwrap_or_default()))
    })
}

/// Wait up to `timeout_ms` for `path` to appear (dracdev creates
/// the node after the sysfs device exists).
fn wait_for_node(path: &Path, timeout_ms: u64) -> Result<(), String> {
    let step = 100u64;
    let mut waited = 0u64;
    while waited <= timeout_ms {
        if path.exists() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(step));
        waited += step;
    }
    Err(format!(
        "device node {} did not appear within {} ms (is dracdev running?)",
        path.display(),
        timeout_ms
    ))
}

/// `dracdisk zram <size> [--device N]`
pub fn cmd_zram(
    size_str: &str,
    index: u32,
    sys_root: &Path,
    proc_root: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    let paths = zram_paths(sys_root, &cfg.dev_root, index);
    if !paths.sys_dir.is_dir() {
        return Err(format!(
            "no zram device at {} (kernel ZRAM not enabled?)",
            paths.sys_dir.display()
        ));
    }
    let current = read_attr_u64(&paths.sys_dir, "disksize")?;
    if current != 0 {
        return Err(format!(
            "zram{index} already configured (disksize {} bytes); run `dracdisk zram off` first",
            current
        ));
    }
    let mem_total = if size_str.trim_end().ends_with('%') {
        mem_total_bytes(proc_root)?
    } else {
        0
    };
    let size = parse_size(size_str, mem_total)?;
    if size == 0 {
        return Err("zram size must be greater than 0".to_string());
    }
    write_attr(&paths.sys_dir, "disksize", &size.to_string())?;
    // The node appears via dracdev hotplug/coldplug; wait for it
    // before running mkswap/swapon.
    wait_for_node(&paths.dev_node, 10_000)?;
    crate::ops::run_tool("mkswap", &[paths.dev_node.display().to_string()], &[0], cfg)?;
    crate::ops::run_tool("swapon", &[paths.dev_node.display().to_string()], &[0], cfg)?;
    println!(
        "zram{index}: {} bytes swap active on {}",
        size,
        paths.dev_node.display()
    );
    Ok(())
}

/// `dracdisk zram off [--device N]`
pub fn cmd_zram_off(
    index: u32,
    sys_root: &Path,
    proc_root: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    let paths = zram_paths(sys_root, &cfg.dev_root, index);
    if !paths.sys_dir.is_dir() {
        return Err(format!("no zram device at {}", paths.sys_dir.display()));
    }
    if in_swaps(&paths.dev_node, proc_root) {
        crate::ops::run_tool(
            "swapoff",
            &[paths.dev_node.display().to_string()],
            &[0],
            cfg,
        )?;
    }
    let current = read_attr_u64(&paths.sys_dir, "disksize")?;
    if current != 0 {
        write_attr(&paths.sys_dir, "reset", "1")?;
    }
    println!("zram{index}: off");
    Ok(())
}

/// One zram device's status as data (the `dracdisk tui` view reads
/// this; `cmd_zram_status` prints it — one implementation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZramStatus {
    pub index: u32,
    pub disksize: u64,
    pub algorithm: String,
    pub mem_used: u64,
    pub orig_data: u64,
    pub compr_data: u64,
    pub swap_active: bool,
}

impl ZramStatus {
    /// Display lines, in the `zram status` shape.
    pub fn lines(&self) -> Vec<String> {
        vec![
            format!("zram{}:", self.index),
            format!("  disksize      {} bytes", self.disksize),
            format!("  algorithm     {}", self.algorithm),
            format!("  mem_used      {} bytes", self.mem_used),
            format!("  orig_data     {} bytes", self.orig_data),
            format!("  compr_data    {} bytes", self.compr_data),
            format!(
                "  swap active   {}",
                if self.swap_active { "yes" } else { "no" }
            ),
        ]
    }
}

/// Read one zram device's status. Errors when the sysfs device is
/// absent (kernel ZRAM not enabled, or the wrong index).
pub fn status_data(
    index: u32,
    sys_root: &Path,
    proc_root: &Path,
    cfg: &OpsConfig,
) -> Result<ZramStatus, String> {
    let paths = zram_paths(sys_root, &cfg.dev_root, index);
    if !paths.sys_dir.is_dir() {
        return Err(format!(
            "no zram device at {} (kernel ZRAM not enabled?)",
            paths.sys_dir.display()
        ));
    }
    let disksize = read_attr_u64(&paths.sys_dir, "disksize")?;
    let algorithm =
        read_attr(&paths.sys_dir, "comp_algorithm").unwrap_or_else(|_| "(unknown)".to_string());
    let mem_used = read_attr_u64(&paths.sys_dir, "mem_used_total").unwrap_or(0);
    let orig = read_attr_u64(&paths.sys_dir, "orig_data_size").unwrap_or(0);
    let compr = read_attr_u64(&paths.sys_dir, "compr_data_size").unwrap_or(0);
    Ok(ZramStatus {
        index,
        disksize,
        algorithm,
        mem_used,
        orig_data: orig,
        compr_data: compr,
        swap_active: in_swaps(&paths.dev_node, proc_root),
    })
}

/// `dracdisk zram status [--device N]`
pub fn cmd_zram_status(
    index: u32,
    sys_root: &Path,
    proc_root: &Path,
    cfg: &OpsConfig,
) -> Result<(), String> {
    let st = status_data(index, sys_root, proc_root, cfg)?;
    for line in st.lines() {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_plain_and_suffixes() {
        assert_eq!(parse_size("268435456", 0).unwrap(), 268_435_456);
        assert_eq!(parse_size("256K", 0).unwrap(), 256 * 1024);
        assert_eq!(parse_size("256M", 0).unwrap(), 256 * 1024 * 1024);
        assert_eq!(parse_size("1G", 0).unwrap(), 1024 * 1024 * 1024);
        assert_eq!(parse_size("256m", 0).unwrap(), 256 * 1024 * 1024);
        assert_eq!(parse_size("512B", 0).unwrap(), 512);
    }

    #[test]
    fn parse_size_percent_uses_mem_total() {
        // 512 MiB total; 50% = 256 MiB.
        assert_eq!(
            parse_size("50%", 512 * 1024 * 1024).unwrap(),
            256 * 1024 * 1024
        );
        assert_eq!(parse_size("100%", 1024).unwrap(), 1024);
        assert!(parse_size("0%", 1024).is_err());
        assert!(parse_size("101%", 1024).is_err());
        assert!(parse_size("abc", 1024).is_err());
        assert!(parse_size("12X", 1024).is_err());
    }

    #[test]
    fn mem_total_parses_meminfo() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!(
            "dracdisk-zram-meminfo-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("meminfo"),
            "MemTotal:         524288 kB\nMemFree:          123456 kB\n",
        )
        .unwrap();
        assert_eq!(mem_total_bytes(&base).unwrap(), 524_288 * 1024);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn in_swaps_matches_device_forms() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!(
            "dracdisk-zram-swaps-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("swaps"),
            "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n/dev/zram0                              partition\t262140\t0\t-2\n",
        )
        .unwrap();
        assert!(in_swaps(Path::new("/dev/zram0"), &base));
        assert!(!in_swaps(Path::new("/dev/zram1"), &base));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn status_data_reads_fabricated_sysfs() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!(
            "dracdisk-zram-status-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let sys = base.join("sys");
        let proc = base.join("proc");
        let dev = base.join("dev");
        fs::create_dir_all(sys.join("block/zram0")).unwrap();
        fs::create_dir_all(&proc).unwrap();
        fs::create_dir_all(&dev).unwrap();
        fs::write(sys.join("block/zram0/disksize"), "268435456\n").unwrap();
        fs::write(sys.join("block/zram0/comp_algorithm"), "lz4\n").unwrap();
        fs::write(sys.join("block/zram0/mem_used_total"), "4096\n").unwrap();
        fs::write(sys.join("block/zram0/orig_data_size"), "8192\n").unwrap();
        fs::write(sys.join("block/zram0/compr_data_size"), "2048\n").unwrap();
        fs::write(
            proc.join("swaps"),
            "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n/dev/zram0                              partition\t262140\t0\t-2\n",
        )
        .unwrap();
        let cfg = OpsConfig::new(proc.clone(), dev, None);
        let st = status_data(0, &sys, &proc, &cfg).unwrap();
        assert_eq!(st.index, 0);
        assert_eq!(st.disksize, 268_435_456);
        assert_eq!(st.algorithm, "lz4");
        assert_eq!(st.mem_used, 4096);
        assert_eq!(st.orig_data, 8192);
        assert_eq!(st.compr_data, 2048);
        assert!(st.swap_active);
        assert!(st.lines().iter().any(|l| l.contains("268435456")));
        assert!(status_data(1, &sys, &proc, &cfg).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
