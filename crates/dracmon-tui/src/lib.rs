//! `dracmon-tui` — /proc snapshot model for the dracOS system
//! monitor (Phase 8 M4).
//!
//! Reads only `/proc` (plus `/etc/passwd` for uid → name): CPU
//! totals from `/proc/stat`, memory from `/proc/meminfo`, one entry
//! per process from `/proc/[pid]/stat`, `/proc/[pid]/status` and
//! `/proc/[pid]/cmdline`. The `proc_root` and `passwd_path`
//! parameters exist so tests can point the reader at fixture
//! trees instead of the live system.
//!
//! CPU percentages follow the `top` formula: a process's tick
//! delta between two snapshots divided by the wall-clock delta in
//! ticks, times 100 — so one fully-busy CPU reads 100%.
//! `CLK_TCK` and the page size come from `sysconf(3)` with the
//! Linux defaults (100, 4096) as fallback.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Instant;

extern "C" {
    fn sysconf(name: i32) -> i64;
    fn kill(pid: i32, sig: i32) -> i32;
}

/// `sysconf` names (POSIX): `_SC_CLK_TCK` = 2, `_SC_PAGESIZE` = 30.
const SC_CLK_TCK: i32 = 2;
const SC_PAGESIZE: i32 = 30;

/// Linux signal numbers used by the kill menu.
pub const SIGTERM: i32 = 15;
pub const SIGKILL: i32 = 9;

fn clk_tck() -> u64 {
    let v = unsafe { sysconf(SC_CLK_TCK) };
    if v > 0 {
        v as u64
    } else {
        100
    }
}

fn page_size() -> u64 {
    let v = unsafe { sysconf(SC_PAGESIZE) };
    if v > 0 {
        v as u64
    } else {
        4096
    }
}

/// Aggregate CPU time (all CPUs) in ticks, from `/proc/stat`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTotals {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTotals {
    pub fn total(&self) -> u64 {
        self.user
            + self.nice
            + self.system
            + self.idle
            + self.iowait
            + self.irq
            + self.softirq
            + self.steal
    }

    pub fn idle_all(&self) -> u64 {
        self.idle + self.iowait
    }

    /// Overall CPU busy percentage between two totals (0..100).
    /// Returns 0.0 when the totals are equal (no time passed).
    pub fn busy_pct(prev: &CpuTotals, cur: &CpuTotals) -> f32 {
        let total = cur.total().saturating_sub(prev.total());
        if total == 0 {
            return 0.0;
        }
        let idle = cur.idle_all().saturating_sub(prev.idle_all());
        (1.0 - idle as f32 / total as f32) * 100.0
    }
}

/// Memory figures from `/proc/meminfo`, all in KiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total_kb: u64,
    pub free_kb: u64,
    pub available_kb: u64,
    pub buffers_kb: u64,
    pub cached_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
}

impl MemInfo {
    pub fn used_kb(&self) -> u64 {
        self.total_kb.saturating_sub(self.available_kb)
    }

    pub fn used_pct(&self) -> f32 {
        if self.total_kb == 0 {
            0.0
        } else {
            self.used_kb() as f32 / self.total_kb as f32 * 100.0
        }
    }

    pub fn swap_used_kb(&self) -> u64 {
        self.swap_total_kb.saturating_sub(self.swap_free_kb)
    }
}

/// One process. `utime_ticks`/`stime_ticks` are raw tick counts;
/// `cpu_pct` is filled in by [`Snapshot::with_cpu_pct`] once a
/// previous snapshot exists (0.0 on the first snapshot).
#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub user: String,
    pub state: char,
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub rss_kb: u64,
    pub cmd: String,
    pub cpu_pct: f32,
    pub mem_pct: f32,
}

impl Process {
    /// Human-readable RSS: `12.3M` above 1 MiB, `456K` below.
    pub fn rss_display(&self) -> String {
        if self.rss_kb >= 1024 {
            format!("{:.1}M", self.rss_kb as f32 / 1024.0)
        } else {
            format!("{}K", self.rss_kb)
        }
    }

    /// One fixed-width table row: PID USER %CPU %MEM RSS COMMAND.
    pub fn row(&self) -> String {
        format!(
            "{:>6} {:<8.8} {:>5.1} {:>5.1} {:>7} {}",
            self.pid,
            self.user,
            self.cpu_pct,
            self.mem_pct,
            self.rss_display(),
            self.cmd
        )
    }
}

/// How the process table is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Pid,
}

/// Sort in place. CPU and memory sort descending (busiest first);
/// PID sorts ascending. `descending` flips the order.
pub fn sort_processes(procs: &mut [Process], key: SortKey, descending: bool) {
    match key {
        SortKey::Cpu => procs.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.pid.cmp(&a.pid))
        }),
        SortKey::Mem => procs.sort_by(|a, b| b.rss_kb.cmp(&a.rss_kb).then(b.pid.cmp(&a.pid))),
        SortKey::Pid => procs.sort_by_key(|p| p.pid),
    }
    if (key == SortKey::Cpu || key == SortKey::Mem) == descending {
        // CPU/Mem sort descending and PID ascending above; the
        // requested direction already matches — nothing to do.
    } else {
        procs.reverse();
    }
}

/// A full `/proc` snapshot: totals, memory, and every process.
/// `taken` marks when the snapshot was read (for CPU deltas).
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub cpu: CpuTotals,
    pub mem: MemInfo,
    pub procs: Vec<Process>,
    pub taken: Instant,
    pub clk_tck: u64,
}

impl Snapshot {
    /// Read a snapshot from the live `/proc` and `/etc/passwd`.
    pub fn read_live() -> io::Result<Snapshot> {
        Self::read(Path::new("/proc"), Path::new("/etc/passwd"))
    }

    /// Read a snapshot from `proc_root` (a `/proc` tree) and
    /// `passwd_path`. Missing `/proc/stat` or `/proc/meminfo`
    /// is an error; a single unreadable process is skipped.
    pub fn read(proc_root: &Path, passwd_path: &Path) -> io::Result<Snapshot> {
        let stat_text = fs::read_to_string(proc_root.join("stat"))?;
        let cpu = parse_stat(&stat_text)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cannot parse /proc/stat"))?;
        let mem_text = fs::read_to_string(proc_root.join("meminfo"))?;
        let mem = parse_meminfo(&mem_text);
        let users = load_passwd(passwd_path);
        let page = page_size();
        let mut procs = Vec::new();
        let entries = fs::read_dir(proc_root)?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if let Some(p) = read_process(proc_root, pid, page, &users) {
                procs.push(p);
            }
        }
        let total_kb = mem.total_kb;
        for p in procs.iter_mut() {
            p.mem_pct = if total_kb == 0 {
                0.0
            } else {
                p.rss_kb as f32 / total_kb as f32 * 100.0
            };
        }
        Ok(Snapshot {
            cpu,
            mem,
            procs,
            taken: Instant::now(),
            clk_tck: clk_tck(),
        })
    }

    /// Fill in per-process CPU percentages from the delta against
    /// `prev`. Callers must re-sort afterwards (the order changes).
    pub fn with_cpu_pct(mut self, prev: &Snapshot) -> Snapshot {
        let wall_ticks = self.taken.duration_since(prev.taken).as_secs_f64() * self.clk_tck as f64;
        if wall_ticks > 0.0 {
            let prev_map: HashMap<u32, (u64, u64)> = prev
                .procs
                .iter()
                .map(|p| (p.pid, (p.utime_ticks, p.stime_ticks)))
                .collect();
            for p in self.procs.iter_mut() {
                if let Some((pu, ps)) = prev_map.get(&p.pid) {
                    let delta = (p.utime_ticks + p.stime_ticks).saturating_sub(pu + ps) as f64;
                    p.cpu_pct = (delta / wall_ticks * 100.0) as f32;
                }
            }
        }
        self
    }
}

/// Send `sig` to `pid` via the `kill(2)` syscall wrapper.
/// Refuses PID 1 and the caller's own pid: a monitor must never
/// kill init or itself by accident. Returns the errno message on
/// failure (EPERM when the caller lacks permission).
pub fn kill_process(pid: u32, sig: i32) -> io::Result<()> {
    if pid == 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to kill PID 1 (init)",
        ));
    }
    if pid == std::process::id() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to kill this monitor itself",
        ));
    }
    if sig != SIGTERM && sig != SIGKILL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported signal (only SIGTERM/SIGKILL)",
        ));
    }
    let rc = unsafe { kill(pid as i32, sig) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Parse the `cpu ...` line of `/proc/stat`.
pub fn parse_stat(text: &str) -> Option<CpuTotals> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("cpu ") {
            let mut it = rest.split_whitespace();
            let n = |it: &mut std::str::SplitWhitespace| it.next().and_then(|v| v.parse().ok());
            return Some(CpuTotals {
                user: n(&mut it)?,
                nice: n(&mut it)?,
                system: n(&mut it)?,
                idle: n(&mut it)?,
                iowait: n(&mut it).unwrap_or(0),
                irq: n(&mut it).unwrap_or(0),
                softirq: n(&mut it).unwrap_or(0),
                steal: n(&mut it).unwrap_or(0),
            });
        }
    }
    None
}

/// Parse `/proc/meminfo` (`Key: <n> kB` lines). Unknown or
/// missing keys read as 0.
pub fn parse_meminfo(text: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value: u64 = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        match key {
            "MemTotal" => m.total_kb = value,
            "MemFree" => m.free_kb = value,
            "MemAvailable" => m.available_kb = value,
            "Buffers" => m.buffers_kb = value,
            "Cached" => m.cached_kb = value,
            "SwapTotal" => m.swap_total_kb = value,
            "SwapFree" => m.swap_free_kb = value,
            _ => {}
        }
    }
    m
}

/// uid → name from a passwd file (`name:x:uid:gid:...`).
/// Unknown uids render as `uid:<n>`.
pub fn load_passwd(path: &Path) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let mut f = line.split(':');
        let (Some(name), Some(_pw), Some(uid)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if let Ok(uid) = uid.parse::<u32>() {
            map.insert(uid, name.to_string());
        }
    }
    map
}

fn username(users: &HashMap<u32, String>, uid: u32) -> String {
    users
        .get(&uid)
        .cloned()
        .unwrap_or_else(|| format!("uid:{uid}"))
}

/// Parse one `/proc/[pid]/stat` line. The comm field is in
/// parentheses and may contain spaces or `)` — split on the LAST
/// `)`. Field numbers below are 1-based after the comm:
/// state=3, ppid=4, utime=14, stime=15, rss=24 (pages).
fn parse_stat_line(line: &str) -> Option<(u32, String, char, u32, u64, u64, i64)> {
    let close = line.rfind(')')?;
    let (head, rest) = line.split_at(close);
    let pid: u32 = head.split_whitespace().next()?.parse().ok()?;
    let comm = head
        .split_once('(')
        .map(|(_, c)| c.to_string())
        .unwrap_or_default();
    let fields: Vec<&str> = rest[1..].split_whitespace().collect();
    // fields[0] is field 3 (state) after the comm.
    let state = fields.first()?.chars().next()?;
    let ppid: u32 = fields.get(1)?.parse().ok()?;
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    let rss_pages: i64 = fields.get(21)?.parse().ok()?;
    Some((pid, comm, state, ppid, utime, stime, rss_pages))
}

/// Read one process from a `/proc` tree. Returns `None` when the
/// process vanished mid-read or its stat line is malformed.
fn read_process(
    proc_root: &Path,
    pid: u32,
    page_size: u64,
    users: &HashMap<u32, String>,
) -> Option<Process> {
    let dir = proc_root.join(pid.to_string());
    let stat_text = fs::read_to_string(dir.join("stat")).ok()?;
    let (pid2, comm, state, ppid, utime, stime, rss_pages) = parse_stat_line(&stat_text)?;
    if pid2 != pid {
        return None;
    }
    let uid = fs::read_to_string(dir.join("status"))
        .ok()
        .and_then(|s| parse_uid(&s))
        .unwrap_or(0);
    let cmd = fs::read(dir.join("cmdline")).ok().and_then(|b| {
        if b.is_empty() || b.iter().all(|&c| c == 0) {
            None
        } else {
            Some(
                b.split(|&c| c == 0)
                    .filter(|p| !p.is_empty())
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
    });
    let cmd = cmd.unwrap_or_else(|| format!("[{comm}]"));
    let rss_kb = if rss_pages > 0 {
        (rss_pages as u64) * page_size / 1024
    } else {
        0
    };
    Some(Process {
        pid,
        ppid,
        uid,
        user: username(users, uid),
        state,
        utime_ticks: utime,
        stime_ticks: stime,
        rss_kb,
        cmd,
        cpu_pct: 0.0,
        mem_pct: 0.0,
    })
}

/// Parse the real uid from `/proc/[pid]/status` (`Uid: <real> ...`).
fn parse_uid(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Build a fake /proc tree in a temp dir.
    fn fixture() -> (PathBuf, PathBuf, PathBuf) {
        let root = tempfile_dir();
        let proc = root.join("proc");
        fs::create_dir_all(&proc).unwrap();
        fs::write(
            proc.join("stat"),
            "cpu  100 0 50 850 0 0 0 0 0 0\ncpu0 50 0 25 425 0 0 0 0 0 0\n",
        )
        .unwrap();
        fs::write(
            proc.join("meminfo"),
            "MemTotal:        102400 kB\nMemFree:          51200 kB\nMemAvailable:     76800 kB\nBuffers:           1024 kB\nCached:           20480 kB\nSwapTotal:        40960 kB\nSwapFree:         40960 kB\n",
        )
        .unwrap();
        // pid 10: comm with a space and ')', uid 1000, rss 256 pages.
        let p10 = proc.join("10");
        fs::create_dir_all(&p10).unwrap();
        fs::write(
            p10.join("stat"),
            "10 (my proc) R 1 10 10 0 -1 0 0 0 0 0 200 50 0 0 20 0 1 0 0 0 256 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        )
        .unwrap();
        fs::write(
            p10.join("status"),
            "Name:\tmy proc\nUid:\t1000\t1000\t1000\t1000\n",
        )
        .unwrap();
        fs::write(p10.join("cmdline"), b"myproc\0--flag\0\0").unwrap();
        // pid 20: kernel-thread style (empty cmdline), uid 0.
        let p20 = proc.join("20");
        fs::create_dir_all(&p20).unwrap();
        fs::write(
            p20.join("stat"),
            "20 (kworker) S 2 20 20 0 -1 0 0 0 0 0 100 25 0 0 20 0 1 0 0 0 128 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        )
        .unwrap();
        fs::write(p20.join("status"), "Name:\tkworker\nUid:\t0\t0\t0\t0\n").unwrap();
        fs::write(p20.join("cmdline"), b"\0").unwrap();
        let passwd = root.join("passwd");
        fs::write(
            &passwd,
            "root:x:0:0:root:/root:/bin/sh\nalice:x:1000:1000:alice:/home/alice:/bin/sh\n",
        )
        .unwrap();
        (root, proc, passwd)
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracmon-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stat_and_meminfo_parse() {
        let (root, proc, _pw) = fixture();
        let snap = Snapshot::read(&proc, &root.join("passwd")).unwrap();
        assert_eq!(snap.cpu.user, 100);
        assert_eq!(snap.cpu.idle, 850);
        assert_eq!(snap.mem.total_kb, 102400);
        assert_eq!(snap.mem.available_kb, 76800);
        assert_eq!(snap.mem.swap_total_kb, 40960);
        assert_eq!(snap.mem.used_kb(), 25600);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn processes_parse_with_tricky_comm() {
        let (root, proc, _pw) = fixture();
        let snap = Snapshot::read(&proc, &root.join("passwd")).unwrap();
        assert_eq!(snap.procs.len(), 2);
        let p10 = snap.procs.iter().find(|p| p.pid == 10).unwrap();
        assert_eq!(p10.ppid, 1);
        assert_eq!(p10.state, 'R');
        assert_eq!(p10.utime_ticks, 200);
        assert_eq!(p10.stime_ticks, 50);
        assert_eq!(p10.rss_kb, 256 * 4); // 256 pages x 4096 B
        assert_eq!(p10.user, "alice");
        assert_eq!(p10.cmd, "myproc --flag");
        assert!((p10.mem_pct - 1.0).abs() < 0.01); // 1024 KiB / 102400 KiB
        let p20 = snap.procs.iter().find(|p| p.pid == 20).unwrap();
        assert_eq!(p20.cmd, "[kworker]");
        assert_eq!(p20.user, "root");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn busy_pct_math() {
        let a = CpuTotals {
            user: 100,
            idle: 850,
            ..Default::default()
        };
        let b = CpuTotals {
            user: 150,
            idle: 900,
            ..Default::default()
        };
        // total delta 100, idle delta 50 -> 50% busy.
        assert!((CpuTotals::busy_pct(&a, &b) - 50.0).abs() < 0.01);
        assert_eq!(CpuTotals::busy_pct(&a, &a), 0.0);
    }

    #[test]
    fn cpu_pct_from_snapshot_delta() {
        let (root, proc, passwd) = fixture();
        let snap1 = Snapshot::read(&proc, &passwd).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // Advance pid 10's ticks by 55 (half a CPU-second at
        // CLK_TCK=100 over ~1.1 s wall -> ~50%).
        let p10 = proc.join("10").join("stat");
        let text = fs::read_to_string(&p10)
            .unwrap()
            .replace("200 50", "240 65");
        fs::write(&p10, text).unwrap();
        let snap2 = Snapshot::read(&proc, &passwd).unwrap().with_cpu_pct(&snap1);
        let p10 = snap2.procs.iter().find(|p| p.pid == 10).unwrap();
        assert!(
            p10.cpu_pct > 30.0 && p10.cpu_pct < 70.0,
            "cpu%={}",
            p10.cpu_pct
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sorting_orders() {
        let (root, proc, passwd) = fixture();
        let mut snap = Snapshot::read(&proc, &passwd).unwrap();
        // Set CPU% by pid: read_dir order is not pid order.
        for p in snap.procs.iter_mut() {
            p.cpu_pct = if p.pid == 10 { 10.0 } else { 40.0 };
        }
        sort_processes(&mut snap.procs, SortKey::Cpu, true);
        assert_eq!(snap.procs[0].pid, 20);
        sort_processes(&mut snap.procs, SortKey::Pid, false);
        assert_eq!(snap.procs[0].pid, 10);
        sort_processes(&mut snap.procs, SortKey::Mem, true);
        assert_eq!(snap.procs[0].pid, 10); // 1024 KiB > 512 KiB
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kill_refusals_and_real_kill() {
        assert!(kill_process(1, SIGTERM).is_err());
        assert!(kill_process(std::process::id(), SIGKILL).is_err());
        assert!(kill_process(424242, SIGTERM).is_err());
        assert!(kill_process(10, 99).is_err());
        // A real kill: spawn sleep, SIGTERM it, reap it.
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(pid != 1);
        kill_process(pid, SIGTERM).unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success());
        // The wait reaped it; a second kill reports ESRCH.
        assert!(kill_process(pid, SIGTERM).is_err());
    }

    #[test]
    fn rss_display_and_row_format() {
        let p = Process {
            pid: 42,
            ppid: 1,
            uid: 1000,
            user: "alice".into(),
            state: 'R',
            utime_ticks: 0,
            stime_ticks: 0,
            rss_kb: 2048,
            cmd: "myproc --flag".into(),
            cpu_pct: 12.5,
            mem_pct: 2.0,
        };
        assert_eq!(p.rss_display(), "2.0M");
        let row = p.row();
        assert!(row.starts_with("    42 alice"));
        assert!(row.contains("12.5"));
        assert!(row.contains("2.0M"));
        assert!(row.ends_with("myproc --flag"));
    }
}
