//! `dractask-gui` — the dracOS graphical task manager, skeleton
//! (Phase 13 M4 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the manager window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a manager image before any live Wayland work.
//!
//! The process data is REAL: the `dracmon-tui` `/proc` snapshot
//! model (CPU totals, memory, one entry per process, CPU% from
//! the delta between two snapshots, sort, kill with PID-1/self
//! refusals). The GUI is a new view on that model, not a new
//! reader. Kill uses the model's direct `kill(2)` — it can only
//! signal processes the caller may already signal; killing
//! another user's process via the `dracdo` daemon is M4 step-2
//! work, and the footer says so honestly.
//!
//! Deliberate omissions (design §7): no per-process tree view,
//! no CPU graph yet — the table + sort + kill is the M4 step-1
//! scope. The live xdg-shell client is M4 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dracmon_tui::{
    kill_process, sort_processes, CpuTotals, MemInfo, Process, Snapshot, SortKey, SIGKILL, SIGTERM,
};
use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
/// Frame height.
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// Title baseline.
pub const TITLE_Y: i32 = 40;
/// Info line baseline (process count + CPU + memory).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First process row top.
pub const LIST_Y0: u32 = 120;
/// Process row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge).
pub const COL_PID: i32 = 24;
pub const COL_USER: i32 = 104;
pub const COL_CPU: i32 = 216;
pub const COL_MEM: i32 = 296;
pub const COL_RSS: i32 = 376;
pub const COL_CMD: i32 = 472;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    SortCycle,
    KillTerm,
    KillKill,
    Refresh,
}

/// Human size for a KiB figure: "456K", "2.0M", "1.5G".
pub fn human_kb(kb: u64) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.1}G", kb as f64 / (1024.0 * 1024.0))
    } else if kb >= 1024 {
        format!("{:.1}M", kb as f64 / 1024.0)
    } else {
        format!("{kb}K")
    }
}

pub struct TaskManager {
    pub procs: Vec<Process>,
    pub cpu: CpuTotals,
    pub mem: MemInfo,
    /// Overall CPU busy % between the last two snapshots
    /// (0.0 on the first refresh — there is no delta yet).
    pub cpu_busy: f32,
    /// Wall seconds between the last two snapshots, as measured
    /// by the snapshots' own `taken` instants — the interval the
    /// per-process CPU% conversion divides by. 0.0 on the first
    /// refresh. The CPU% proof asserts against this interval,
    /// not against the caller's own wall clock: on a 1-vCPU QEMU
    /// guest the two disagreed by ~0.6 s (M7 guest run 2:
    /// manager interval 1.71 s, test sleep 1.10 s — mechanism
    /// unrecovered), so the proof must use the interval the
    /// conversion itself used.
    pub last_interval_s: f64,
    pub sort: SortKey,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub refresh_error: Option<String>,
    pub proc_root: PathBuf,
    pub passwd_path: PathBuf,
    prev: Option<Snapshot>,
    pub theme: Theme,
}

impl TaskManager {
    pub fn new(theme: Theme) -> TaskManager {
        TaskManager {
            procs: Vec::new(),
            cpu: CpuTotals::default(),
            mem: MemInfo::default(),
            cpu_busy: 0.0,
            last_interval_s: 0.0,
            sort: SortKey::Cpu,
            selected: 0,
            top: 0,
            status: String::new(),
            refresh_error: None,
            proc_root: PathBuf::from("/proc"),
            passwd_path: PathBuf::from("/etc/passwd"),
            prev: None,
            theme,
        }
    }

    /// Read a snapshot from `proc_root` / `passwd_path`, fill
    /// per-process CPU% against the previous snapshot, sort, and
    /// store it as the previous snapshot. A read failure sets
    /// `refresh_error` and the status line — never a panic.
    pub fn refresh(&mut self, proc_root: &Path, passwd_path: &Path) {
        self.proc_root = proc_root.to_path_buf();
        self.passwd_path = passwd_path.to_path_buf();
        match Snapshot::read(proc_root, passwd_path) {
            Ok(snap) => {
                let snap = match self.prev.take() {
                    Some(prev) => {
                        self.last_interval_s = snap.taken.duration_since(prev.taken).as_secs_f64();
                        self.cpu_busy = CpuTotals::busy_pct(&prev.cpu, &snap.cpu);
                        snap.with_cpu_pct(&prev)
                    }
                    None => {
                        self.cpu_busy = 0.0;
                        snap
                    }
                };
                // Destructure first: the rows are sorted in place
                // afterwards, so `prev` is rebuilt from the sorted
                // snapshot (same tick values, same read instant).
                let Snapshot {
                    cpu,
                    mem,
                    mut procs,
                    taken,
                    clk_tck,
                } = snap;
                sort_processes(&mut procs, self.sort, self.sort != SortKey::Pid);
                self.cpu = cpu;
                self.mem = mem;
                self.procs = procs;
                self.prev = Some(Snapshot {
                    cpu,
                    mem,
                    procs: self.procs.clone(),
                    taken,
                    clk_tck,
                });
                self.refresh_error = None;
                self.status = format!("{} processes", self.procs.len());
                if self.selected >= self.procs.len() {
                    self.selected = self.procs.len().saturating_sub(1);
                }
                self.ensure_visible();
            }
            Err(e) => {
                self.refresh_error = Some(format!("cannot read {proc_root:?}: {e}"));
                self.status = "refresh failed".to_string();
            }
        }
    }

    /// Re-read from the roots recorded by the last `refresh`.
    pub fn refresh_again(&mut self) {
        let (root, pw) = (self.proc_root.clone(), self.passwd_path.clone());
        self.refresh(&root, &pw);
    }

    /// Read the live `/proc` + `/etc/passwd`.
    pub fn refresh_live(&mut self) {
        self.refresh(Path::new("/proc"), Path::new("/etc/passwd"));
    }

    pub fn selected_process(&self) -> Option<&Process> {
        self.procs.get(self.selected)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    fn resort(&mut self) {
        sort_processes(&mut self.procs, self.sort, self.sort != SortKey::Pid);
        self.ensure_visible();
    }

    pub fn apply_key(&mut self, key: TaskKey) {
        match key {
            TaskKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            TaskKey::Down => {
                if !self.procs.is_empty() && self.selected + 1 < self.procs.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            TaskKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            TaskKey::PageDown => {
                if !self.procs.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.procs.len() - 1);
                    self.ensure_visible();
                }
            }
            TaskKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            TaskKey::End => {
                if !self.procs.is_empty() {
                    self.selected = self.procs.len() - 1;
                    self.ensure_visible();
                }
            }
            TaskKey::SortCycle => {
                self.sort = match self.sort {
                    SortKey::Cpu => SortKey::Mem,
                    SortKey::Mem => SortKey::Pid,
                    SortKey::Pid => SortKey::Cpu,
                };
                self.resort();
                self.status = format!("sorted by {}", self.sort_label());
            }
            TaskKey::KillTerm | TaskKey::KillKill => {
                let sig = if key == TaskKey::KillTerm {
                    SIGTERM
                } else {
                    SIGKILL
                };
                let name = if sig == SIGTERM { "SIGTERM" } else { "SIGKILL" };
                match self.selected_process().cloned() {
                    Some(p) => match kill_process(p.pid, sig) {
                        Ok(()) => {
                            self.status = format!("sent {name} to {} ({})", p.pid, p.cmd);
                        }
                        Err(e) => {
                            self.status = format!("kill {} failed: {e}", p.pid);
                        }
                    },
                    None => self.status = "no process selected".to_string(),
                }
            }
            TaskKey::Refresh => {
                self.refresh_again();
            }
        }
    }

    pub fn sort_label(&self) -> &'static str {
        match self.sort {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "memory",
            SortKey::Pid => "PID",
        }
    }

    /// `N processes · CPU x% · Mem used / total` info line, or
    /// the refresh error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.refresh_error {
            return e.clone();
        }
        format!(
            "{} processes · CPU {:.1}% · Mem {} / {} · sorted by {}",
            self.procs.len(),
            self.cpu_busy,
            human_kb(self.mem.used_kb()),
            human_kb(self.mem.total_kb),
            self.sort_label()
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · s sort · r refresh · k terminate · K kill · Esc close · kill: own processes only · other users need dracdo".to_string()
    }
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Count pixels equal to `colour` inside the given rectangle.
    pub fn count_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) == colour {
                    n += 1;
                }
            }
        }
        n
    }

    /// Count pixels NOT equal to `colour` inside the given
    /// rectangle (antialiased text has few exact-colour pixels
    /// for thin glyphs, so "something was drawn here" is the
    /// robust check).
    pub fn count_not_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) != colour {
                    n += 1;
                }
            }
        }
        n
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.push(((p >> 16) & 0xFF) as u8);
            out.push(((p >> 8) & 0xFF) as u8);
            out.push((p & 0xFF) as u8);
            out.push(((p >> 24) & 0xFF) as u8);
        }
        out
    }
}

fn blend(dst: u32, colour: u32, coverage: u8) -> u32 {
    let a = coverage as u32;
    let inv = 255 - a;
    let mix = |s: u32, d: u32| (s * a + d * inv) / 255;
    let r = mix((colour >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = mix((colour >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = mix(colour & 0xFF, dst & 0xFF);
    0xFF000000 | (r << 16) | (g << 8) | b
}

/// Load a fontdue font from a path (DejaVu Sans in this phase).
pub fn load_font(path: &Path) -> Result<fontdue::Font, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read font {}: {e}", path.display()))?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(|e| format!("cannot parse font {}: {e}", path.display()))
}

/// Advance width of `text` at `px` (fontdue metrics).
pub fn text_width(font: &fontdue::Font, text: &str, px: f32) -> f32 {
    text.chars()
        .map(|c| font.rasterize(c, px).0.advance_width)
        .sum()
}

fn draw_text(
    frame: &mut Frame,
    font: &fontdue::Font,
    text: &str,
    px: f32,
    mut x: i32,
    baseline_y: i32,
    colour: u32,
) {
    for c in text.chars() {
        let (m, cov) = font.rasterize(c, px);
        let ox = x + m.xmin;
        let oy = baseline_y - (m.ymin + m.height as i32);
        for row in 0..m.height {
            for col in 0..m.width {
                let coverage = cov[row * m.width + col];
                if coverage == 0 {
                    continue;
                }
                let px_x = ox + col as i32;
                let px_y = oy + row as i32;
                if px_x < 0 || px_y < 0 || px_x >= frame.width as i32 || px_y >= frame.height as i32
                {
                    continue;
                }
                let idx = (px_y * frame.width as i32 + px_x) as usize;
                frame.pixels[idx] = blend(frame.pixels[idx], colour, coverage);
            }
        }
        x += m.advance_width as i32;
    }
}

fn fill_rect(frame: &mut Frame, x0: u32, y0: u32, x1: u32, y1: u32, colour: u32) {
    for y in y0..y1.min(frame.height) {
        for x in x0..x1.min(frame.width) {
            frame.pixels[(y * frame.width + x) as usize] = colour;
        }
    }
}

/// Truncate `text` (from the end, with an ellipsis) so it fits
/// `max_width` px.
pub fn truncate_end(font: &fontdue::Font, text: &str, px: f32, max_width: f32) -> String {
    if text_width(font, text, px) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_w = text_width(font, ellipsis, px);
    let mut out = String::new();
    for c in text.chars() {
        let next = format!("{out}{c}");
        if text_width(font, &next, px) + ellipsis_w > max_width {
            break;
        }
        out = next;
    }
    format!("{out}{ellipsis}")
}

/// Right-align `text` at `right_x` (its right edge): returns the
/// x to draw at.
fn right_x(font: &fontdue::Font, text: &str, px: f32, right_x: i32) -> i32 {
    right_x - text_width(font, text, px) as i32
}

pub fn render(manager: &TaskManager, font: &fontdue::Font) -> Frame {
    render_sized(manager, font, WIDTH, HEIGHT)
}

pub fn render_sized(manager: &TaskManager, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &manager.theme.palette;
    let bg = p.background.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let field = p.field.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);

    draw_text(
        &mut frame,
        font,
        "Task Manager",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Info line, right-aligned.
    let info = manager.info_line();
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (width - CONTENT_X) as i32),
        INFO_Y,
        if manager.refresh_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Column header.
    draw_text(
        &mut frame,
        font,
        "PID",
        18.0,
        right_x(font, "    42", 18.0, COL_USER - 8),
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "USER", 18.0, COL_USER, HEADER_Y, muted);
    draw_text(
        &mut frame,
        font,
        "%CPU",
        18.0,
        right_x(font, "100.0", 18.0, COL_MEM - 8),
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "%MEM",
        18.0,
        right_x(font, "100.0", 18.0, COL_RSS - 8),
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "RSS",
        18.0,
        right_x(font, "  2.0M", 18.0, COL_CMD - 8),
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "COMMAND", 18.0, COL_CMD, HEADER_Y, muted);

    // Process rows.
    for row in 0..VISIBLE_ROWS {
        let idx = manager.top + row;
        let Some(proc) = manager.procs.get(idx) else {
            break;
        };
        let y0 = LIST_Y0 + row as u32 * ROW_H;
        let y1 = y0 + ROW_H;
        if idx == manager.selected {
            fill_rect(&mut frame, CONTENT_X, y0, width - CONTENT_X, y1, field);
            // Accent tick at the left edge of the selected row.
            fill_rect(&mut frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
        }
        let baseline = (y0 + 19) as i32;
        let colour = if idx == manager.selected {
            accent
        } else {
            text
        };
        draw_text(
            &mut frame,
            font,
            &format!("{:>6}", proc.pid),
            18.0,
            right_x(font, "999999", 18.0, COL_USER - 8),
            baseline,
            colour,
        );
        draw_text(
            &mut frame,
            font,
            &truncate_end(font, &proc.user, 18.0, (COL_CPU - COL_USER - 8) as f32),
            18.0,
            COL_USER,
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &format!("{:>5.1}", proc.cpu_pct),
            18.0,
            right_x(font, "100.0", 18.0, COL_MEM - 8),
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &format!("{:>5.1}", proc.mem_pct),
            18.0,
            right_x(font, "100.0", 18.0, COL_RSS - 8),
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &proc.rss_display(),
            18.0,
            right_x(font, "  2.0M", 18.0, COL_CMD - 8),
            baseline,
            text,
        );
        let cmd = truncate_end(
            font,
            &proc.cmd,
            18.0,
            (width - CONTENT_X) as f32 - COL_CMD as f32,
        );
        draw_text(&mut frame, font, &cmd, 18.0, COL_CMD, baseline, text);
    }

    // Status line (last action) above the footer.
    if !manager.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &manager.status,
            16.0,
            CONTENT_X as i32,
            FOOTER_Y - 16,
            muted,
        );
    }

    // Fixed-position footer.
    draw_text(
        &mut frame,
        font,
        &manager.footer_line(),
        16.0,
        CONTENT_X as i32,
        FOOTER_Y,
        muted,
    );
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        let path = default_font_path();
        load_font(&path).unwrap_or_else(|_| {
            // Fallback for hosts without the VPS font path: any
            // DejaVu Sans on the system, else skip the test.
            let alt = PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
            load_font(&alt).expect("test font missing")
        })
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dractask-gui-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Fixture /proc tree (the `dracmon-tui` fixture shape): stat,
    /// meminfo, pid 10 (tricky comm, uid 1000, rss 256 pages),
    /// pid 20 (kernel-style, empty cmdline, uid 0).
    fn fixture_proc() -> (PathBuf, PathBuf, PathBuf) {
        let root = tempfile_dir("proc");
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
        let p20 = proc.join("20");
        fs::create_dir_all(&p20).unwrap();
        fs::write(
            p20.join("stat"),
            "20 (kworker) S 2 20 20 0 -1 0 0 0 0 0 100 25 0 0 20 0 1 0 0 0 128 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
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

    fn manager_from_fixture() -> (PathBuf, TaskManager) {
        let (root, proc, passwd) = fixture_proc();
        let mut m = TaskManager::new(theme());
        m.refresh(&proc, &passwd);
        assert!(m.refresh_error.is_none(), "{:?}", m.refresh_error);
        (root, m)
    }

    fn fake_proc(pid: u32, cpu: f32, rss_kb: u64, cmd: &str) -> Process {
        Process {
            pid,
            ppid: 1,
            uid: 1000,
            user: "alice".into(),
            state: 'R',
            utime_ticks: 0,
            stime_ticks: 0,
            rss_kb,
            cmd: cmd.into(),
            cpu_pct: cpu,
            mem_pct: rss_kb as f32 / 1024.0,
        }
    }

    #[test]
    fn refresh_reads_fixture_processes_and_memory() {
        let (root, m) = manager_from_fixture();
        assert_eq!(m.procs.len(), 2);
        assert_eq!(m.mem.total_kb, 102400);
        assert_eq!(m.mem.used_kb(), 25600);
        let p10 = m.procs.iter().find(|p| p.pid == 10).unwrap();
        assert_eq!(p10.user, "alice");
        assert_eq!(p10.cmd, "myproc --flag");
        assert_eq!(p10.rss_kb, 256 * 4);
        let p20 = m.procs.iter().find(|p| p.pid == 20).unwrap();
        assert_eq!(p20.cmd, "[kworker]");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_error_on_missing_proc_root() {
        let mut m = TaskManager::new(theme());
        m.refresh(
            Path::new("/nonexistent-proc-root-dractask"),
            Path::new("/etc/passwd"),
        );
        assert!(m.refresh_error.is_some());
        assert!(m.procs.is_empty());
        assert_eq!(m.status, "refresh failed");
    }

    #[test]
    fn cpu_pct_from_two_snapshots_through_refresh() {
        let (root, proc, passwd) = fixture_proc();
        let mut m = TaskManager::new(theme());
        m.refresh(&proc, &passwd);
        // Same proof as the bin selftest, against the manager's
        // own snapshot interval: pid 10's ticks advance by
        // exactly 55, so at CLK_TCK=100 the honest cpu% is
        // 55 / last_interval_s. The M7 guest run 1 proved the
        // interval stretches to ~1.9 s on a 1-vCPU QEMU guest;
        // run 2 proved the test's own wall clock is NOT the
        // manager's interval there (1.10 s vs 1.71 s, mechanism
        // unrecovered) — so the proof asserts against the
        // interval the conversion divides by, with a promptness
        // guard on that interval.
        std::thread::sleep(Duration::from_millis(1100));
        // Advance pid 10's ticks by 55 (half a CPU-second at
        // CLK_TCK=100 over ~1.1 s wall -> ~50%).
        let p10 = proc.join("10").join("stat");
        let text = fs::read_to_string(&p10)
            .unwrap()
            .replace("200 50", "240 65");
        fs::write(&p10, text).unwrap();
        m.refresh(&proc, &passwd);
        let elapsed = m.last_interval_s;
        assert!(elapsed <= 3.0, "proof interval too long: {elapsed:.2}s");
        assert!(elapsed > 0.0, "proof interval is zero");
        let expected = 55.0 / elapsed;
        let p10 = m.procs.iter().find(|p| p.pid == 10).unwrap();
        assert!(
            (p10.cpu_pct as f64 - expected).abs() < 5.0,
            "cpu%={} expected {expected:.1} over {elapsed:.2}s",
            p10.cpu_pct
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_again_re_reads_after_fixture_change() {
        let (root, proc, passwd) = fixture_proc();
        let mut m = TaskManager::new(theme());
        m.refresh(&proc, &passwd);
        assert_eq!(
            m.procs.iter().find(|p| p.pid == 10).unwrap().cmd,
            "myproc --flag"
        );
        // Rewrite pid 10's cmdline, then refresh via the Refresh
        // key path (which re-reads the stored roots).
        fs::write(proc.join("10").join("cmdline"), b"myproc\0--changed\0\0").unwrap();
        m.apply_key(TaskKey::Refresh);
        assert_eq!(
            m.procs.iter().find(|p| p.pid == 10).unwrap().cmd,
            "myproc --changed"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sort_cycle_orders_cpu_mem_pid() {
        let mut m = TaskManager::new(theme());
        m.procs = vec![
            fake_proc(30, 5.0, 100, "low"),
            fake_proc(10, 40.0, 900, "busy"),
            fake_proc(20, 10.0, 500, "mid"),
        ];
        // Default sort is CPU descending.
        m.resort();
        assert_eq!(m.procs[0].pid, 10);
        m.apply_key(TaskKey::SortCycle);
        assert_eq!(m.sort, SortKey::Mem);
        assert_eq!(m.procs[0].pid, 10); // 900 KiB is biggest
        assert_eq!(m.status, "sorted by memory");
        m.apply_key(TaskKey::SortCycle);
        assert_eq!(m.sort, SortKey::Pid);
        assert_eq!(m.procs[0].pid, 10);
        assert_eq!(m.procs[2].pid, 30);
        m.apply_key(TaskKey::SortCycle);
        assert_eq!(m.sort, SortKey::Cpu);
        assert_eq!(m.procs[0].pid, 10);
    }

    #[test]
    fn selection_clamps_and_pages() {
        let mut m = TaskManager::new(theme());
        for i in 0..30u32 {
            m.procs.push(fake_proc(100 + i, 0.0, 10, "p"));
        }
        m.apply_key(TaskKey::End);
        assert_eq!(m.selected, 29);
        assert_eq!(m.top, 30 - VISIBLE_ROWS);
        m.apply_key(TaskKey::Down);
        assert_eq!(m.selected, 29);
        m.apply_key(TaskKey::Home);
        assert_eq!(m.selected, 0);
        assert_eq!(m.top, 0);
        m.apply_key(TaskKey::PageDown);
        assert_eq!(m.selected, VISIBLE_ROWS);
        m.apply_key(TaskKey::PageUp);
        assert_eq!(m.selected, 0);
        m.apply_key(TaskKey::Up);
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn kill_refusals_reported_in_status() {
        let mut m = TaskManager::new(theme());
        m.procs = vec![fake_proc(1, 0.0, 10, "init")];
        m.apply_key(TaskKey::KillTerm);
        assert!(m.status.contains("kill 1 failed"), "{}", m.status);
        let self_pid = std::process::id();
        m.procs = vec![fake_proc(self_pid, 0.0, 10, "me")];
        m.apply_key(TaskKey::KillKill);
        assert!(m.status.contains("failed"), "{}", m.status);
    }

    #[test]
    fn kill_real_process_sigterm() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut m = TaskManager::new(theme());
        m.procs = vec![fake_proc(pid, 0.0, 10, "sleep 60")];
        m.apply_key(TaskKey::KillTerm);
        assert!(
            m.status.contains(&format!("sent SIGTERM to {pid}")),
            "{}",
            m.status
        );
        let status = child.wait().unwrap();
        assert!(!status.success());
        // Second kill reports ESRCH honestly.
        m.apply_key(TaskKey::KillTerm);
        assert!(m.status.contains("failed"), "{}", m.status);
    }

    #[test]
    fn kill_with_no_process_selected() {
        let mut m = TaskManager::new(theme());
        m.apply_key(TaskKey::KillTerm);
        assert_eq!(m.status, "no process selected");
    }

    #[test]
    fn human_kb_formats() {
        assert_eq!(human_kb(456), "456K");
        assert_eq!(human_kb(2048), "2.0M");
        assert_eq!(human_kb(1024 * 1536), "1.5G");
    }

    #[test]
    fn info_line_names_counts_and_sort() {
        let (root, m) = manager_from_fixture();
        let info = m.info_line();
        assert!(info.starts_with("2 processes"), "{info}");
        assert!(info.contains("Mem 25.0M / 100.0M"), "{info}");
        assert!(info.contains("sorted by CPU"), "{info}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn footer_labels_dracdo_limit() {
        let m = TaskManager::new(theme());
        assert!(m.footer_line().contains("other users need dracdo"));
    }

    #[test]
    fn frame_truncates_long_username_before_cpu_column() {
        // The live task frame proved it: "systemd-timesync" (15
        // chars) ran past COL_CPU and the %CPU value drew over its
        // tail. The USER column is COL_USER..COL_CPU-8 (104 px),
        // so a long name must end with an ellipsis inside it.
        let font = test_font();
        let mut m = TaskManager::new(theme());
        m.procs = vec![fake_proc(
            1034081,
            0.0,
            1024,
            "/lib/systemd/systemd-timesyncd",
        )];
        // The fake_proc user is "alice"; replace it with the long name.
        m.procs[0].user = "systemd-timesync".to_string();
        m.mem.total_kb = 102400;
        m.mem.available_kb = 76800;
        m.status = "1 processes".to_string();
        let frame = render(&m, &font);
        let p = &m.theme.palette;
        let bg = p.background.to_argb();
        // The truncated name fits the column: at most 104 px wide
        // (COL_USER..COL_CPU-8) and ends with an ellipsis.
        let truncated = truncate_end(&font, "systemd-timesync", 18.0, 104.0);
        assert!(truncated.ends_with('…'), "{truncated}");
        assert!(text_width(&font, &truncated, 18.0) <= 104.0, "{truncated}");
        // And the frame's gap between the name column and the %CPU
        // value (right-aligned, starts past x=240) stays empty —
        // counting neither bg nor the selected row's field fill.
        let field = m.theme.palette.field.to_argb();
        let mut leaked = 0;
        for y in LIST_Y0..LIST_Y0 + ROW_H {
            for x in 212..240 {
                let p = frame.pixel(x, y);
                if p != bg && p != field {
                    leaked += 1;
                }
            }
        }
        assert_eq!(leaked, 0, "username text leaks into the %CPU column");
        // And the name is still drawn, truncated with an ellipsis.
        assert!(frame.count_not_in(bg, COL_USER as u32, LIST_Y0, 210, LIST_Y0 + ROW_H) > 0);
    }

    #[test]
    fn frame_pixels_bar_title_header_rows() {
        let font = test_font();
        let mut m = TaskManager::new(theme());
        m.procs = vec![
            fake_proc(10, 40.0, 1024, "myproc --flag"),
            fake_proc(20, 5.0, 512, "[kworker]"),
        ];
        m.mem.total_kb = 102400;
        m.mem.available_kb = 76800;
        m.status = "2 processes".to_string();
        let frame = render(&m, &font);
        let p = &m.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0); // title
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0); // header
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 48) > 0); // rows
                                                                                     // Selected row 0 is field-filled with the accent tick.
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        assert_eq!(frame.pixel(CONTENT_X + 2, LIST_Y0 + 12), accent);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                (FOOTER_Y - 16) as u32,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        ); // footer
    }

    #[test]
    fn frame_renders_refresh_error_in_accent() {
        let font = test_font();
        let mut m = TaskManager::new(theme());
        m.refresh_error = Some("cannot read /proc: missing".to_string());
        m.status = "refresh failed".to_string();
        let frame = render(&m, &font);
        let p = &m.theme.palette;
        let bg = p.background.to_argb();
        // The info line (the error) is drawn in accent: some
        // non-bg pixels in the info-line band, right side.
        assert!(frame.count_not_in(bg, 600, 60, 1256, 84) > 0);
    }
}
