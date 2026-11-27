//! `dracdisk tui` — the disk tool front-end (Phase 8 M6).
//!
//! Wraps the `dracdisk` library (never re-implements parsing):
//! device + partition list, mount/unmount, format, quotas +
//! zram status, snapshot list. Every result shown is the
//! library's real result; a failed operation shows the library's
//! error verbatim. Long operations run in a worker thread so the
//! UI keeps animating its progress bar while `mkfs` or `mount`
//! runs.
//!
//! Privilege model (design decision 4): privileged operations
//! refuse cleanly as non-root. The TUI checks the effective uid
//! before starting a mount/unmount/format job; a failed check
//! shows a dialog naming the CLI command to run instead
//! (`dracdisk mount …`, `dracdisk mkfs … --force`). The TUI never
//! embeds a password prompt of its own.
//!
//! Format is deliberately hard to do by accident (design
//! decision 10): after picking a filesystem type the user must
//! type the exact device name (e.g. `vda1`) — a wrong name
//! refuses with a message, it does not proceed.
//!
//! After quitting it prints `DISK-QUIT-OK` so the pty driver can
//! verify the loop from the transcript alone.

use crate::human_size;
use crate::mounts::{read_mounts, Mount};
use crate::ops::{self, OpsConfig};
use crate::quota::{self, QuotaState};
use crate::snapshot::{self, SubvolInfo};
use crate::sysfs::{list_block_devices, BlockDevice};
use crate::zram::{self, ZramStatus};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{
    dialog, progress_bar, render_list, status_bar, text_view, ListItem, ListState, Rect, TextField,
};
use dractui::{KeyReader, Terminal};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

/// Arguments for the TUI: the roots the library reads from.
/// The guest always runs with `/sys`, `/proc`, `/dev`; the
/// `--sys-root` / `--proc-root` / `--dev-root` CLI overrides
/// exist so host tests can point at fabricated trees.
pub struct TuiArgs {
    pub sys_root: PathBuf,
    pub proc_root: PathBuf,
    pub dev_root: PathBuf,
    pub tool_dir: Option<PathBuf>,
}

impl TuiArgs {
    fn ops_config(&self) -> OpsConfig {
        OpsConfig::new(
            self.proc_root.clone(),
            self.dev_root.clone(),
            self.tool_dir.clone(),
        )
    }
}

/// Filesystem types `mkfs` knows (the same list as `cmd_mkfs`).
pub fn valid_fstype(s: &str) -> bool {
    matches!(s, "ext2" | "ext3" | "ext4" | "btrfs" | "vfat" | "xfs")
}

/// True when the effective user id is 0 (root in the guest).
/// stdlib-only: `/proc/self` is owned by the process's euid.
fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Devices,
    Mounts,
    Snapshots,
    Zram,
}

impl View {
    fn title(self) -> &'static str {
        match self {
            View::Devices => "Devices",
            View::Mounts => "Mounts",
            View::Snapshots => "Snapshots",
            View::Zram => "Zram",
        }
    }
}

/// One row of the Devices view: a whole device, or one of its
/// partitions (indented). Only partition rows can be mounted;
/// both kinds can be formatted.
#[derive(Debug, Clone)]
enum DevRow {
    Device {
        name: String,
        size: u64,
        model: Option<String>,
        nparts: usize,
    },
    Partition {
        dev: String,
        name: String,
        size: u64,
    },
}

impl DevRow {
    /// The `/dev/<name>` path this row refers to.
    fn dev_path(&self) -> String {
        match self {
            DevRow::Device { name, .. } => format!("/dev/{name}"),
            DevRow::Partition { dev, .. } => dev.clone(),
        }
    }
    fn label(&self) -> String {
        match self {
            DevRow::Device {
                name,
                size,
                model,
                nparts,
            } => {
                let model = model.clone().unwrap_or_else(|| "-".to_string());
                format!(
                    "{:<10} {:>8}  {}  {} part(s)",
                    name,
                    human_size(*size),
                    model,
                    nparts
                )
            }
            DevRow::Partition { name, size, .. } => {
                format!("  {:<8} {:>8}", name, human_size(*size))
            }
        }
    }
}

enum Job {
    Mount { dev: String, dir: String },
    Umount { target: String },
    Format { dev: String, fstype: String },
}

enum JobOutcome {
    Ok(Vec<String>),
    Err(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmKind {
    Umount,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    Mountpoint,
    Fstype,
    FormatName,
}

enum Mode {
    List,
    Prompt {
        kind: PromptKind,
        /// The device the prompt is about (`/dev/vda1`).
        dev: String,
        /// The fstype picked in the previous step (format flow).
        fstype: Option<String>,
        field: TextField,
    },
    Confirm {
        kind: ConfirmKind,
        target: String,
    },
    Result {
        title: String,
        lines: Vec<String>,
        scroll: usize,
    },
    Help,
    Working {
        label: String,
    },
}

struct App {
    args: TuiArgs,
    view: View,
    devices: Vec<BlockDevice>,
    mounts: Vec<Mount>,
    snapshots: Vec<(String, Result<Vec<SubvolInfo>, String>)>,
    snapshots_note: Option<String>,
    zram: Option<ZramStatus>,
    zram_note: Option<String>,
    quotas: Vec<QuotaState>,
    list: ListState,
    zram_scroll: usize,
    mode: Mode,
    flash: Option<String>,
    spinner: usize,
    job_rx: Option<Receiver<JobOutcome>>,
}

impl App {
    fn new(args: TuiArgs) -> App {
        let mut app = App {
            args,
            view: View::Devices,
            devices: Vec::new(),
            mounts: Vec::new(),
            snapshots: Vec::new(),
            snapshots_note: None,
            zram: None,
            zram_note: None,
            quotas: Vec::new(),
            list: ListState::default(),
            zram_scroll: 0,
            mode: Mode::List,
            flash: None,
            spinner: 0,
            job_rx: None,
        };
        app.reload();
        app
    }

    /// Re-read devices, mounts, snapshots, zram and quotas.
    /// Load failures become notes, never a fatal error: a TUI
    /// that cannot list snapshots is still useful for browsing
    /// devices.
    fn reload(&mut self) {
        match list_block_devices(&self.args.sys_root) {
            Ok(devices) => self.devices = devices,
            Err(e) => self.flash = Some(format!("device list failed: {e}")),
        }
        match read_mounts(&self.args.proc_root) {
            Ok(mounts) => self.mounts = mounts,
            Err(e) => self.flash = Some(format!("mount list failed: {e}")),
        }
        // Snapshots: one list per btrfs mount. A mount whose list
        // fails keeps its error as the note for that mount.
        self.snapshots.clear();
        self.snapshots_note = None;
        let mut any_btrfs = false;
        for m in &self.mounts {
            if m.fstype != "btrfs" {
                continue;
            }
            any_btrfs = true;
            let list = snapshot::snapshot_list(Path::new(&m.mountpoint));
            self.snapshots.push((m.mountpoint.clone(), list));
        }
        if !any_btrfs {
            self.snapshots_note = Some("no btrfs mounts — nothing to list".to_string());
        }
        let cfg = self.args.ops_config();
        match zram::status_data(0, &self.args.sys_root, &self.args.proc_root, &cfg) {
            Ok(st) => {
                self.zram = Some(st);
                self.zram_note = None;
            }
            Err(e) => {
                self.zram = None;
                self.zram_note = Some(e);
            }
        }
        self.quotas.clear();
        for m in &self.mounts {
            if m.fstype != "ext4" {
                continue;
            }
            if let Ok(state) = quota::quota_state(Path::new(&m.device), &cfg) {
                self.quotas.push(state);
            }
        }
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        let len = self.row_count();
        if self.list.selected >= len {
            self.list.selected = len.saturating_sub(1);
        }
    }

    fn row_count(&self) -> usize {
        match self.view {
            View::Devices => self.device_rows().len(),
            View::Mounts => self.mounts.len(),
            View::Snapshots => self
                .snapshots
                .iter()
                .map(|(_, r)| r.as_ref().map(|v| v.len()).unwrap_or(0))
                .sum(),
            View::Zram => 0,
        }
    }

    /// Device + partition rows, in sysfs order.
    fn device_rows(&self) -> Vec<DevRow> {
        let mut rows = Vec::new();
        for d in &self.devices {
            rows.push(DevRow::Device {
                name: d.name.clone(),
                size: d.size_bytes(),
                model: d.model.clone(),
                nparts: d.partitions.len(),
            });
            for p in &d.partitions {
                rows.push(DevRow::Partition {
                    dev: format!("/dev/{}", p.name),
                    name: p.name.clone(),
                    size: p.size_sectors.saturating_mul(512),
                });
            }
        }
        rows
    }

    /// Snapshot rows, flattened across btrfs mounts.
    fn snapshot_rows(&self) -> Vec<(String, SubvolInfo)> {
        let mut rows = Vec::new();
        for (mount, r) in &self.snapshots {
            if let Ok(list) = r {
                for s in list {
                    rows.push((mount.clone(), s.clone()));
                }
            }
        }
        rows
    }

    /// Rows for the current view, in display order.
    fn rows(&self) -> Vec<ListItem> {
        match self.view {
            View::Devices => self
                .device_rows()
                .iter()
                .map(|r| ListItem::new(&r.label()))
                .collect(),
            View::Mounts => self
                .mounts
                .iter()
                .map(|m| {
                    ListItem::new(&format!(
                        "{:<12} on {:<20} {} {}",
                        m.device, m.mountpoint, m.fstype, m.options
                    ))
                })
                .collect(),
            View::Snapshots => self
                .snapshot_rows()
                .iter()
                .map(|(mount, s)| ListItem::new(&snapshot_row(mount, s)))
                .collect(),
            View::Zram => Vec::new(),
        }
    }

    /// Empty-view note, if the current view has no rows.
    fn empty_note(&self) -> Option<String> {
        match self.view {
            View::Devices => {
                if self.devices.is_empty() {
                    Some("no block devices found".to_string())
                } else {
                    None
                }
            }
            View::Mounts => {
                if self.mounts.is_empty() {
                    Some("nothing mounted".to_string())
                } else {
                    None
                }
            }
            View::Snapshots => {
                if self.snapshots.iter().all(|(_, r)| r.is_err()) {
                    self.snapshots_note.clone().or_else(|| {
                        Some(
                            self.snapshots
                                .iter()
                                .find_map(|(_, r)| r.as_ref().err().cloned())
                                .unwrap_or_else(|| "no snapshots".to_string()),
                        )
                    })
                } else if self.snapshot_rows().is_empty() {
                    Some("no snapshots on any btrfs mount".to_string())
                } else {
                    None
                }
            }
            View::Zram => None,
        }
    }

    fn selected_dev_row(&self) -> Option<DevRow> {
        self.device_rows().get(self.list.selected).cloned()
    }

    fn selected_mount(&self) -> Option<Mount> {
        self.mounts.get(self.list.selected).cloned()
    }

    /// Mount state for a device path, if it is mounted.
    fn mount_for(&self, dev: &str) -> Option<&Mount> {
        self.mounts.iter().find(|m| m.device == dev)
    }

    fn set_view(&mut self, view: View) {
        self.view = view;
        self.list.selected = 0;
        self.list.offset = 0;
    }

    fn start_job(&mut self, job: Job, label: String) {
        let (tx, rx) = mpsc::channel();
        let cfg = self.args.ops_config();
        std::thread::spawn(move || {
            let outcome = run_job(&cfg, job);
            let _ = tx.send(outcome);
        });
        self.job_rx = Some(rx);
        self.mode = Mode::Working { label };
        self.spinner = 0;
    }

    fn finish_job(&mut self, outcome: JobOutcome) {
        self.reload();
        let (title, lines) = match outcome {
            JobOutcome::Ok(lines) => ("done".to_string(), lines),
            JobOutcome::Err(e) => ("failed".to_string(), vec![e]),
        };
        self.mode = Mode::Result {
            title,
            lines,
            scroll: 0,
        };
    }

    /// Start a privileged job, or show the non-root refusal
    /// naming the CLI command to run instead.
    fn start_privileged(&mut self, job: Job, label: String, what: &str, cli: &str) {
        match privilege_refusal(what, cli) {
            Some(msg) => {
                self.mode = Mode::Result {
                    title: "needs root".to_string(),
                    lines: vec![msg],
                    scroll: 0,
                };
            }
            None => self.start_job(job, label),
        }
    }

    fn status_left(&self) -> String {
        let mut s = String::new();
        if let Some(f) = &self.flash {
            s.push_str(f);
            s.push_str(" · ");
        }
        s.push_str(&format!(
            "{} devices · {} mounts · {} snapshots · zram {}",
            self.devices.len(),
            self.mounts.len(),
            self.snapshot_rows().len(),
            match &self.zram {
                Some(z) => format!("{} bytes", z.disksize),
                None => "absent".to_string(),
            }
        ));
        s
    }

    fn status_right(&self) -> String {
        match self.view {
            View::Devices => "m mount · f format · r refresh · ? help · q quit".to_string(),
            View::Mounts => "u unmount · r refresh · ? help · q quit".to_string(),
            View::Snapshots => "r refresh · ? help · q quit".to_string(),
            View::Zram => "r refresh · ? help · q quit".to_string(),
        }
    }
}

/// One snapshot row: `mount/name gen 42 ro snapshot`.
pub fn snapshot_row(mount: &str, s: &SubvolInfo) -> String {
    format!(
        "{}/{} gen {} {}{}",
        mount.trim_end_matches('/'),
        s.name,
        s.generation,
        if s.readonly { "ro " } else { "" },
        if s.is_snapshot {
            "snapshot"
        } else {
            "subvolume"
        }
    )
}

/// Lines for the Zram view: the zram0 status (or its absence
/// note) plus one quota line per ext4 mount. Pure, so the unit
/// tests and the e2e share the shape.
pub fn zram_view_lines(
    zram: Option<&ZramStatus>,
    zram_note: Option<&str>,
    quotas: &[QuotaState],
) -> Vec<String> {
    let mut lines = Vec::new();
    match zram {
        Some(z) => lines.extend(z.lines()),
        None => lines.push(zram_note.unwrap_or("no zram device").to_string()),
    }
    lines.push(String::new());
    lines.push("quotas:".to_string());
    if quotas.is_empty() {
        lines.push("  no ext4 mounts with quota state".to_string());
    } else {
        for q in quotas {
            lines.push(format!("  {}", q.line()));
        }
    }
    lines
}

/// Default mountpoint for a device name: `/mnt/<name>`.
pub fn mountpoint_default(name: &str) -> String {
    format!("/mnt/{name}")
}

/// The format confirm: the typed text must be exactly the
/// device name (whitespace-trimmed).
pub fn format_name_matches(typed: &str, name: &str) -> bool {
    typed.trim() == name
}

/// Refusal message for a privileged operation, naming the CLI
/// command to run instead — or None when the caller is root.
fn privilege_refusal(what: &str, cli: &str) -> Option<String> {
    if is_root() {
        None
    } else {
        Some(format!(
            "{what} needs root: run `{cli}` as root (or via dracdo) instead"
        ))
    }
}

/// Run one job in the worker thread: every path calls the
/// library and returns its real result (or its error verbatim).
fn run_job(cfg: &OpsConfig, job: Job) -> JobOutcome {
    let result = match &job {
        Job::Mount { dev, dir } => {
            match ops::cmd_mount(Path::new(dev), Path::new(dir), None, None, cfg) {
                Ok(()) => Ok(vec![format!("mounted {dev} on {dir}")]),
                Err(e) => Err(e),
            }
        }
        Job::Umount { target } => match ops::cmd_umount(target, cfg) {
            Ok(()) => Ok(vec![format!("unmounted {target}")]),
            Err(e) => Err(e),
        },
        Job::Format { dev, fstype } => {
            match ops::cmd_mkfs(fstype, Path::new(dev), None, true, cfg) {
                Ok(()) => Ok(vec![format!("mkfs {fstype} on {dev}: done")]),
                Err(e) => Err(e),
            }
        }
    };
    match result {
        Ok(lines) => JobOutcome::Ok(lines),
        Err(e) => JobOutcome::Err(e),
    }
}

/// Word-wrap one line to `width` columns (long words are split).
/// Lines already within the width come back unchanged.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 || line.chars().count() <= width {
        return vec![line.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in line.split(' ') {
        if word.chars().count() > width {
            // A single over-long word: flush the current line,
            // then split the word itself.
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let mut rest: Vec<char> = word.chars().collect();
            while rest.len() > width {
                out.push(rest.drain(..width).collect());
            }
            cur = rest.into_iter().collect();
            continue;
        }
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push_str(word);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Truncate the status-bar left text so it can never run into
/// the right text (the dracmon-tui lesson: a long left string
/// overwrites the right hints at 80 columns).
fn truncate_left(left: &str, width: u16, right: &str) -> String {
    let max = (width as usize).saturating_sub(right.chars().count() + 3);
    left.chars().take(max).collect()
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    buf.write_str_trunc(1, 0, "dracdisk tui — disk tool", w.saturating_sub(2), bar);
    // View tabs on row 1: the active view is drawn reversed.
    let views = [View::Devices, View::Mounts, View::Snapshots, View::Zram];
    let mut x: u16 = 1;
    for (i, v) in views.iter().enumerate() {
        let label = format!("{} {}", i + 1, v.title());
        let cell = if *v == app.view {
            Cell::new(' ', theme.fg, theme.bg).with_reverse()
        } else {
            Cell::new(' ', theme.dim, theme.bg)
        };
        buf.write_str(x, 1, &label, cell);
        x += label.chars().count() as u16 + 3;
    }
    // Main area: rows 2..h-2 are the list (or the zram text),
    // row h-2 is the detail panel for the selected row.
    let list_h = h.saturating_sub(4);
    match app.view {
        View::Zram => {
            let lines = zram_view_lines(app.zram.as_ref(), app.zram_note.as_deref(), &app.quotas);
            let total = text_view(
                buf,
                Rect::new(1, 2, w.saturating_sub(2), list_h),
                &lines,
                app.zram_scroll,
                theme,
            );
            app.zram_scroll = app.zram_scroll.min(total.saturating_sub(1));
            let dim = Cell::new(' ', theme.dim, theme.bg);
            buf.write_str_trunc(
                1,
                h - 2,
                "zram0 + quota state per ext4 mount",
                w.saturating_sub(2),
                dim,
            );
        }
        _ => {
            let rows = app.rows();
            if rows.is_empty() {
                if let Some(note) = app.empty_note() {
                    let dim = Cell::new(' ', theme.dim, theme.bg);
                    buf.write_str_trunc(1, 3, &note, w.saturating_sub(2), dim);
                }
            } else {
                render_list(buf, Rect::new(0, 2, w, list_h), &rows, &mut app.list, theme);
            }
            // Detail panel: mount state for the selected row.
            let dim = Cell::new(' ', theme.dim, theme.bg);
            let detail = match app.view {
                View::Devices => app
                    .selected_dev_row()
                    .map(|row| match app.mount_for(&row.dev_path()) {
                        Some(m) => format!("mounted on {} ({})", m.mountpoint, m.fstype),
                        None => "not mounted".to_string(),
                    })
                    .unwrap_or_default(),
                View::Mounts => app
                    .selected_mount()
                    .map(|m| format!("{} {}", m.fstype, m.options))
                    .unwrap_or_default(),
                View::Snapshots => String::new(),
                View::Zram => String::new(),
            };
            buf.write_str_trunc(1, h - 2, &detail, w.saturating_sub(2), dim);
        }
    }
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &truncate_left(&app.status_left(), w, &app.status_right()),
        &app.status_right(),
        theme,
    );
    // Overlays.
    match &mut app.mode {
        Mode::Prompt {
            kind,
            dev,
            fstype,
            field,
        } => {
            let (title, prompt) = match kind {
                PromptKind::Mountpoint => (
                    "Mount device",
                    format!("Mountpoint for {dev} (must exist):"),
                ),
                PromptKind::Fstype => (
                    "Format device",
                    format!("Filesystem type for {dev} (ext2/ext3/ext4/btrfs/vfat/xfs):"),
                ),
                PromptKind::FormatName => (
                    "Confirm format",
                    format!(
                        "Type the device name ({}) to format {} as {} — this destroys its data:",
                        dev.trim_start_matches("/dev/"),
                        dev,
                        fstype.clone().unwrap_or_default()
                    ),
                ),
            };
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                title,
                &[&prompt, "Enter confirms, Esc cancels."],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::Confirm { kind, target } => {
            let (title, what) = match kind {
                ConfirmKind::Umount => ("Unmount", format!("Unmount {target}?")),
            };
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                title,
                &[&what, "Press y to unmount, any other key cancels."],
                theme,
            );
        }
        Mode::Result {
            title,
            lines,
            scroll,
        } => {
            let title = format!("dracdisk tui — {title}");
            let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
            // Clear the main area first: text_view only writes its
            // own lines, so a short result over a long list would
            // otherwise leave the old content showing through.
            buf.fill_rect(0, 1, w, h - 2, Cell::new(' ', theme.fg, theme.bg));
            buf.fill_rect(0, 0, w, 1, bar);
            buf.write_str_trunc(1, 0, &title, w.saturating_sub(2), bar);
            let width = w.saturating_sub(2) as usize;
            let wrapped: Vec<String> = lines.iter().flat_map(|l| wrap_line(l, width)).collect();
            let total = text_view(
                buf,
                Rect::new(1, 2, w.saturating_sub(2), h.saturating_sub(4)),
                &wrapped,
                *scroll,
                theme,
            );
            *scroll = (*scroll).min(total.saturating_sub(1));
            status_bar(
                buf,
                Rect::new(0, h - 1, w, 1),
                "any key to continue",
                "",
                theme,
            );
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — dracdisk tui",
                &[
                    "1 / 2 / 3 / 4, Tab ......... Devices / Mounts / Snapshots / Zram",
                    "Up/Down, PgUp/PgDn ........ select device, mount or snapshot",
                    "m ......................... mount selected partition",
                    "u ......................... unmount selected mount",
                    "f ......................... format selected device / partition",
                    "r ......................... refresh",
                    "q, Ctrl+Q ................. quit",
                    "? ......................... this help",
                ],
                theme,
            );
        }
        Mode::Working { label } => {
            let frac = ((app.spinner % 20) as f32) / 20.0;
            let inner = dialog(buf, Rect::new(0, 0, w, h), "Working", &[label, ""], theme);
            progress_bar(
                buf,
                Rect::new(inner.x, inner.y + 3, inner.w, 1),
                frac,
                theme,
            );
        }
        Mode::List => {}
    }
}

/// Handle one key. Returns true when the app should quit.
fn handle_key(app: &mut App, key: Key) -> bool {
    // A running job owns the screen: keys are ignored until it
    // completes (quitting mid-format could leave a half-written
    // filesystem behind).
    if matches!(app.mode, Mode::Working { .. }) {
        return false;
    }
    let mode = std::mem::replace(&mut app.mode, Mode::List);
    match mode {
        Mode::List => match key {
            Key::Ctrl('q') | Key::Char('q') => return true,
            Key::Ctrl('h') | Key::Char('?') => app.mode = Mode::Help,
            Key::Tab => {
                let next = match app.view {
                    View::Devices => View::Mounts,
                    View::Mounts => View::Snapshots,
                    View::Snapshots => View::Zram,
                    View::Zram => View::Devices,
                };
                app.set_view(next);
            }
            Key::Char('1') => app.set_view(View::Devices),
            Key::Char('2') => app.set_view(View::Mounts),
            Key::Char('3') => app.set_view(View::Snapshots),
            Key::Char('4') => app.set_view(View::Zram),
            Key::Char('r') => app.reload(),
            Key::Char('m') if app.view == View::Devices => {
                if let Some(row) = app.selected_dev_row() {
                    match row {
                        DevRow::Partition { dev, name, .. } => {
                            app.mode = Mode::Prompt {
                                kind: PromptKind::Mountpoint,
                                dev,
                                fstype: None,
                                field: TextField::new(&mountpoint_default(&name)),
                            };
                        }
                        DevRow::Device { .. } => {
                            app.flash = Some(
                                "select a partition to mount, not the whole device".to_string(),
                            );
                        }
                    }
                }
            }
            Key::Char('u') if app.view == View::Mounts => {
                if let Some(m) = app.selected_mount() {
                    app.mode = Mode::Confirm {
                        kind: ConfirmKind::Umount,
                        target: m.mountpoint.clone(),
                    };
                }
            }
            Key::Char('f') if app.view == View::Devices => {
                if let Some(row) = app.selected_dev_row() {
                    app.mode = Mode::Prompt {
                        kind: PromptKind::Fstype,
                        dev: row.dev_path(),
                        fstype: None,
                        field: TextField::new("ext4"),
                    };
                }
            }
            Key::Up => {
                if app.view == View::Zram {
                    app.zram_scroll = app.zram_scroll.saturating_sub(1);
                } else {
                    app.list.up();
                }
            }
            Key::Down => {
                if app.view == View::Zram {
                    app.zram_scroll += 1;
                } else {
                    app.list.down(app.row_count());
                }
            }
            Key::Home => {
                if app.view == View::Zram {
                    app.zram_scroll = 0;
                } else {
                    app.list.home();
                }
            }
            Key::End => {
                if app.view == View::Zram {
                    app.zram_scroll = usize::MAX;
                } else {
                    app.list.end(app.row_count());
                }
            }
            Key::PageUp => {
                if app.view == View::Zram {
                    app.zram_scroll = app.zram_scroll.saturating_sub(10);
                } else {
                    app.list.page_up(10);
                }
            }
            Key::PageDown => {
                if app.view == View::Zram {
                    app.zram_scroll += 10;
                } else {
                    app.list.page_down(app.row_count(), 10);
                }
            }
            _ => {}
        },
        Mode::Prompt {
            kind,
            dev,
            fstype,
            mut field,
        } => match key {
            Key::Escape => {}
            Key::Enter => {
                let typed = field.text.trim().to_string();
                match kind {
                    PromptKind::Mountpoint => {
                        if typed.is_empty() {
                            app.mode = Mode::Result {
                                title: "refused".to_string(),
                                lines: vec!["mountpoint must not be empty".to_string()],
                                scroll: 0,
                            };
                        } else {
                            let dir = typed.clone();
                            app.start_privileged(
                                Job::Mount {
                                    dev: dev.clone(),
                                    dir: dir.clone(),
                                },
                                format!("mounting {dev} on {dir}…"),
                                "mount",
                                &format!("dracdisk mount {dev} {dir}"),
                            );
                        }
                    }
                    PromptKind::Fstype => {
                        if !valid_fstype(&typed) {
                            app.mode = Mode::Result {
                                title: "refused".to_string(),
                                lines: vec![format!(
                                    "unknown filesystem type {typed:?} (ext2/ext3/ext4/btrfs/vfat/xfs)"
                                )],
                                scroll: 0,
                            };
                        } else {
                            app.mode = Mode::Prompt {
                                kind: PromptKind::FormatName,
                                dev: dev.clone(),
                                fstype: Some(typed),
                                field: TextField::new(""),
                            };
                        }
                    }
                    PromptKind::FormatName => {
                        let name = dev.trim_start_matches("/dev/");
                        let fstype = fstype.clone().unwrap_or_default();
                        if !format_name_matches(&typed, name) {
                            app.mode = Mode::Result {
                                title: "refused".to_string(),
                                lines: vec![format!(
                                    "typed {typed:?} does not match the device name {name:?} — format refused"
                                )],
                                scroll: 0,
                            };
                        } else {
                            app.start_privileged(
                                Job::Format {
                                    dev: dev.clone(),
                                    fstype: fstype.clone(),
                                },
                                format!("formatting {dev} as {fstype}…"),
                                "format",
                                &format!("dracdisk mkfs {fstype} {dev} --force"),
                            );
                        }
                    }
                }
            }
            Key::Backspace => {
                field.backspace();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::Delete => {
                field.delete();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::Left => {
                field.left();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::Right => {
                field.right();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::Home => {
                field.home();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::End => {
                field.end();
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            Key::Char(c) => {
                field.insert(c);
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
            _ => {
                app.mode = Mode::Prompt {
                    kind,
                    dev,
                    fstype,
                    field,
                };
            }
        },
        Mode::Confirm { kind, target } => match key {
            Key::Char('y') | Key::Char('Y') => match kind {
                ConfirmKind::Umount => {
                    app.start_privileged(
                        Job::Umount {
                            target: target.clone(),
                        },
                        format!("unmounting {target}…"),
                        "unmount",
                        &format!("dracdisk umount {target}"),
                    );
                }
            },
            _ => {}
        },
        Mode::Result {
            title,
            lines,
            scroll,
        } => match key {
            Key::Up => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll.saturating_sub(1),
                };
            }
            Key::Down => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll + 1,
                };
            }
            Key::PageUp => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll.saturating_sub(10),
                };
            }
            Key::PageDown => {
                app.mode = Mode::Result {
                    title,
                    lines,
                    scroll: scroll + 10,
                };
            }
            _ => {}
        },
        Mode::Help => {
            app.mode = Mode::List;
        }
        Mode::Working { label } => {
            app.mode = Mode::Working { label };
        }
    }
    false
}

pub fn run(args: TuiArgs) -> i32 {
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever else follows (the dracedit order).
    // `Terminal` restores termios on drop, so a load failure after
    // a successful enter still leaves the terminal clean.
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracdisk tui: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(args);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracdisk tui: {e}");
            return 1;
        }
    };
    let mut prev = Buffer::blank(size.0, size.1);
    loop {
        let (cols, rows) = match term.size() {
            Ok(s) => s,
            Err(_) => size,
        };
        if (cols, rows) != size {
            size = (cols, rows);
            prev = Buffer::blank(cols, rows);
        }
        let mut next = Buffer::new(cols, rows);
        draw(&mut next, &mut app, &theme);
        let mut out = Vec::new();
        if let Err(e) = dractui::render(&mut out, &prev, &next, term.mode, None) {
            eprintln!("dracdisk tui: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("dracdisk tui: write failed: {e}");
            return 1;
        }
        prev = next;
        if matches!(app.mode, Mode::Working { .. }) {
            app.spinner = app.spinner.wrapping_add(1);
            if let Some(rx) = &app.job_rx {
                if let Ok(outcome) = rx.try_recv() {
                    app.job_rx = None;
                    app.finish_job(outcome);
                }
            }
        }
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dracdisk tui: read failed: {e}");
                return 1;
            }
        };
        for key in keys {
            if !matches!(key, Key::Unknown) {
                app.flash = None;
            }
            if handle_key(&mut app, key) {
                term.leave();
                println!("DISK-QUIT-OK");
                return 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::QuotaState;

    fn zram_status() -> ZramStatus {
        ZramStatus {
            index: 0,
            disksize: 268_435_456,
            algorithm: "lz4".to_string(),
            mem_used: 4096,
            orig_data: 8192,
            compr_data: 2048,
            swap_active: true,
        }
    }

    #[test]
    fn dev_row_labels_show_size_and_partitions() {
        let dev = DevRow::Device {
            name: "vda".to_string(),
            size: 10 * 1024 * 1024 * 1024,
            model: None,
            nparts: 2,
        };
        let label = dev.label();
        assert!(label.contains("vda"), "label: {label}");
        assert!(label.contains("10.0G"), "label: {label}");
        assert!(label.contains("2 part(s)"), "label: {label}");
        assert_eq!(dev.dev_path(), "/dev/vda");
        let part = DevRow::Partition {
            dev: "/dev/vda1".to_string(),
            name: "vda1".to_string(),
            size: 512 * 1024 * 1024,
        };
        assert!(part.label().contains("vda1"), "label: {}", part.label());
        assert!(part.label().contains("512M"), "label: {}", part.label());
        assert_eq!(part.dev_path(), "/dev/vda1");
    }

    #[test]
    fn snapshot_row_shows_gen_and_flags() {
        let s = SubvolInfo {
            treeid: 256,
            name: "snap-1".to_string(),
            parent_id: 5,
            generation: 42,
            readonly: true,
            is_snapshot: true,
            uuid: [0u8; 16],
            parent_uuid: [0u8; 16],
        };
        let row = snapshot_row("/data", &s);
        assert!(row.contains("/data/snap-1"), "row: {row}");
        assert!(row.contains("gen 42"), "row: {row}");
        assert!(row.contains("ro"), "row: {row}");
        assert!(row.contains("snapshot"), "row: {row}");
    }

    #[test]
    fn zram_view_lines_cover_status_and_quotas() {
        let st = zram_status();
        let q = QuotaState {
            device: "/dev/vda2".to_string(),
            mountpoint: "/".to_string(),
            fstype: "ext4".to_string(),
            user_on: false,
            group_on: false,
        };
        let lines = zram_view_lines(Some(&st), None, &[q]);
        assert!(lines.iter().any(|l| l.contains("268435456")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("lz4")), "{lines:?}");
        assert!(
            lines.iter().any(|l| l.contains("user quotas off")),
            "{lines:?}"
        );
        // No zram device: the note is shown, not a panic.
        let lines = zram_view_lines(None, Some("no zram device at /sys/block/zram0"), &[]);
        assert!(
            lines.iter().any(|l| l.contains("no zram device")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("no ext4 mounts")),
            "{lines:?}"
        );
    }

    #[test]
    fn valid_fstype_accepts_only_known_types() {
        for t in ["ext2", "ext3", "ext4", "btrfs", "vfat", "xfs"] {
            assert!(valid_fstype(t), "{t}");
        }
        assert!(!valid_fstype("ntfs"));
        assert!(!valid_fstype(""));
        assert!(!valid_fstype("EXT4"));
    }

    #[test]
    fn format_name_matches_is_exact_after_trim() {
        assert!(format_name_matches("vda1", "vda1"));
        assert!(format_name_matches("  vda1  ", "vda1"));
        assert!(!format_name_matches("vda2", "vda1"));
        assert!(!format_name_matches("vda", "vda1"));
        assert!(!format_name_matches("", "vda1"));
    }

    #[test]
    fn mountpoint_default_is_under_mnt() {
        assert_eq!(mountpoint_default("vda1"), "/mnt/vda1");
    }

    #[test]
    fn wrap_line_wraps_on_words_and_splits_long_words() {
        assert_eq!(wrap_line("short", 80), vec!["short"]);
        assert_eq!(
            wrap_line("one two three four", 9),
            vec!["one two", "three", "four"]
        );
        assert_eq!(wrap_line("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn privilege_refusal_matches_uid() {
        // This dev VM runs as root: the refusal must be absent.
        // The non-root branch is exercised by the e2e on the VPS.
        if is_root() {
            assert!(privilege_refusal("mount", "dracdisk mount /dev/vda1 /mnt/vda1").is_none());
        } else {
            let msg = privilege_refusal("mount", "dracdisk mount /dev/vda1 /mnt/vda1").unwrap();
            assert!(msg.contains("needs root"), "msg: {msg}");
            assert!(
                msg.contains("dracdisk mount /dev/vda1 /mnt/vda1"),
                "msg: {msg}"
            );
        }
    }
}
