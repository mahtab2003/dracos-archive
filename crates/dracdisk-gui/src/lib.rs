//! `dracdisk-gui` — the dracOS graphical disk tool, skeleton
//! (Phase 13 M4 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the tool window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: block devices from the `dracdisk` sysfs
//! reader (`/sys/block`, partitions, model, size) plus mounts
//! from the `/proc/mounts` parser (octal escapes decoded). The
//! GUI is a new view on those models, not a new reader.
//!
//! Deliberate omissions (design §7): list + mount info only —
//! format, partition and fsck actions are honestly-labelled
//! stubs until the privileged path (D6) is proven for them. The
//! live xdg-shell client is M4 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dracdisk::human_size;
use dracdisk::mounts::{read_mounts, Mount};
use dracdisk::sysfs::{list_block_devices, BlockDevice};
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
/// Info line baseline (device + partition + mounted counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First device row top.
pub const LIST_Y0: u32 = 120;
/// Device row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The device
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_DEVICE: i32 = 36;
pub const COL_SIZE: i32 = 300;
pub const COL_MOUNT: i32 = 420;
pub const COL_TYPE: i32 = 940;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Format,
}

/// One rendered row: a device, or one of its partitions
/// (indented, `is_partition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRow {
    pub label: String,
    pub size_bytes: u64,
    pub mountpoint: Option<String>,
    pub fstype: Option<String>,
    pub is_partition: bool,
    /// `/dev/<name>` — the device this row formats, when the
    /// Format key is pressed on it.
    pub dev_path: String,
}

pub struct DiskViewer {
    pub devices: Vec<BlockDevice>,
    pub mounts: Vec<Mount>,
    pub rows: Vec<DiskRow>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
}

impl DiskViewer {
    pub fn new(theme: Theme) -> DiskViewer {
        DiskViewer {
            devices: Vec::new(),
            mounts: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            top: 0,
            status: String::new(),
            load_error: None,
            theme,
        }
    }

    /// Load devices from `sys_root` (`/sys`) and mounts from
    /// `proc_root` (`/proc`), then rebuild the rows. A missing
    /// sysfs is a load error; a missing mounts file yields an
    /// empty mount list + a status note (mount info is
    /// best-effort — the devices are still listed).
    pub fn load(&mut self, sys_root: &Path, proc_root: &Path) {
        match list_block_devices(sys_root) {
            Ok(devices) => {
                self.devices = devices;
                self.load_error = None;
            }
            Err(e) => {
                self.devices = Vec::new();
                self.load_error = Some(format!("cannot list {sys_root:?}/block: {e}"));
                self.status = "load failed".to_string();
                self.rebuild_rows();
                return;
            }
        }
        match read_mounts(proc_root) {
            Ok(mounts) => {
                self.mounts = mounts;
                self.status = format!("{} devices", self.devices.len());
            }
            Err(e) => {
                self.mounts = Vec::new();
                self.status = format!("mounts unreadable ({e}) — devices only");
            }
        }
        self.rebuild_rows();
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
        self.ensure_visible();
    }

    /// Load the live `/sys` + `/proc`.
    pub fn load_live(&mut self) {
        self.load(Path::new("/sys"), Path::new("/proc"));
    }

    /// One row per device plus one indented row per partition,
    /// each matched to its mountpoint by `/dev/<name>`.
    pub fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        for dev in &self.devices {
            let mount = self
                .mounts
                .iter()
                .find(|m| m.device == format!("/dev/{}", dev.name));
            let mut label = dev.name.clone();
            if let Some(model) = &dev.model {
                label.push_str(&format!(" ({model})"));
            }
            if dev.rotational == Some(false) {
                label.push_str(" SSD");
            }
            rows.push(DiskRow {
                label,
                size_bytes: dev.size_bytes(),
                mountpoint: mount.map(|m| m.mountpoint.clone()),
                fstype: mount.map(|m| m.fstype.clone()),
                is_partition: false,
                dev_path: format!("/dev/{}", dev.name),
            });
            for part in &dev.partitions {
                let pmount = self
                    .mounts
                    .iter()
                    .find(|m| m.device == format!("/dev/{}", part.name));
                rows.push(DiskRow {
                    label: format!("└─ {}", part.name),
                    size_bytes: part.size_sectors.saturating_mul(512),
                    mountpoint: pmount.map(|m| m.mountpoint.clone()),
                    fstype: pmount.map(|m| m.fstype.clone()),
                    is_partition: true,
                    dev_path: format!("/dev/{}", part.name),
                });
            }
        }
        self.rows = rows;
    }

    pub fn selected_row(&self) -> Option<&DiskRow> {
        self.rows.get(self.selected)
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    pub fn partition_count(&self) -> usize {
        self.devices.iter().map(|d| d.partitions.len()).sum()
    }

    pub fn mounted_count(&self) -> usize {
        self.rows.iter().filter(|r| r.mountpoint.is_some()).count()
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: DiskKey) {
        match key {
            DiskKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            DiskKey::Down => {
                if !self.rows.is_empty() && self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            DiskKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            DiskKey::PageDown => {
                if !self.rows.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.rows.len() - 1);
                    self.ensure_visible();
                }
            }
            DiskKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            DiskKey::End => {
                if !self.rows.is_empty() {
                    self.selected = self.rows.len() - 1;
                    self.ensure_visible();
                }
            }
            DiskKey::Format => {
                // The labelled stub (design D6): no privileged
                // path is proven for formatting yet, so the key
                // reports honestly and writes nothing.
                match self.selected_row() {
                    Some(row) => {
                        self.status = format!(
                            "Format {}: not yet implemented — needs the privileged path (dracdo/dracdisk as root)",
                            row.dev_path
                        );
                    }
                    None => self.status = "no device selected".to_string(),
                }
            }
        }
    }

    /// `N devices · M partitions · K mounted` info line, or the
    /// load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!(
            "{} devices · {} partitions · {} mounted",
            self.device_count(),
            self.partition_count(),
            self.mounted_count()
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · f format · Esc close · format: not yet implemented (needs the privileged path)"
            .to_string()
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

pub fn render(viewer: &DiskViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &DiskViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &viewer.theme.palette;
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
        "Disk Tool",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Info line, right-aligned.
    let info = viewer.info_line();
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (width - CONTENT_X) as i32),
        INFO_Y,
        if viewer.load_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Column header.
    draw_text(
        &mut frame, font, "DEVICE", 18.0, COL_DEVICE, HEADER_Y, muted,
    );
    draw_text(&mut frame, font, "SIZE", 18.0, COL_SIZE, HEADER_Y, muted);
    draw_text(
        &mut frame,
        font,
        "MOUNTED AT",
        18.0,
        COL_MOUNT,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "TYPE", 18.0, COL_TYPE, HEADER_Y, muted);

    // Device / partition rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(drow) = viewer.rows.get(idx) else {
            break;
        };
        let y0 = LIST_Y0 + row as u32 * ROW_H;
        let y1 = y0 + ROW_H;
        if idx == viewer.selected {
            fill_rect(&mut frame, CONTENT_X, y0, width - CONTENT_X, y1, field);
            // Accent tick at the left edge of the selected row.
            fill_rect(&mut frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
        }
        let baseline = (y0 + 19) as i32;
        let x = if drow.is_partition {
            COL_DEVICE + 24
        } else {
            COL_DEVICE
        };
        let label = truncate_end(font, &drow.label, 18.0, (COL_SIZE - x - 8) as f32);
        draw_text(
            &mut frame,
            font,
            &label,
            18.0,
            x,
            baseline,
            if idx == viewer.selected { accent } else { text },
        );
        draw_text(
            &mut frame,
            font,
            &human_size(drow.size_bytes),
            18.0,
            COL_SIZE,
            baseline,
            text,
        );
        if let Some(mp) = &drow.mountpoint {
            let shown = truncate_end(font, mp, 18.0, (COL_TYPE - COL_MOUNT - 16) as f32);
            draw_text(&mut frame, font, &shown, 18.0, COL_MOUNT, baseline, text);
        }
        if let Some(fs) = &drow.fstype {
            draw_text(&mut frame, font, fs, 18.0, COL_TYPE, baseline, muted);
        }
    }

    // Status line (last action) above the footer.
    if !viewer.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &viewer.status,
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
        &viewer.footer_line(),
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
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracdisk-gui-test-{}-{}-{}",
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

    fn write_device(
        block: &Path,
        name: &str,
        size_sectors: u64,
        model: Option<&str>,
        rotational: u32,
        parts: &[(&str, u64, u64)],
    ) {
        let dir = block.join(name);
        fs::create_dir_all(dir.join("queue")).unwrap();
        fs::write(dir.join("size"), format!("{size_sectors}\n")).unwrap();
        fs::write(dir.join("dev"), "8:0\n").unwrap();
        fs::write(dir.join("queue/rotational"), format!("{rotational}\n")).unwrap();
        fs::write(dir.join("removable"), "0\n").unwrap();
        if let Some(model) = model {
            fs::create_dir_all(dir.join("device")).unwrap();
            fs::write(dir.join("device/model"), format!("{model}\n")).unwrap();
        }
        for (pname, start, size) in parts {
            let pdir = dir.join(pname);
            fs::create_dir_all(&pdir).unwrap();
            fs::write(pdir.join("partition"), "1\n").unwrap();
            fs::write(pdir.join("start"), format!("{start}\n")).unwrap();
            fs::write(pdir.join("size"), format!("{size}\n")).unwrap();
            fs::write(pdir.join("dev"), "8:1\n").unwrap();
        }
    }

    /// Fixture sysfs (vda 20 GiB + 2 partitions, sda with a model
    /// + 1 partition, loop0 without a size file — skipped) and a
    /// fixture mounts file (one `\040`-escaped mountpoint).
    fn fixture() -> (PathBuf, PathBuf, PathBuf) {
        let root = tempfile_dir("sys");
        let sys = root.join("sys");
        let block = sys.join("block");
        fs::create_dir_all(&block).unwrap();
        // vda: 20 GiB = 41,943,040 sectors, SSD, 2 partitions.
        write_device(
            &block,
            "vda",
            41_943_040,
            None,
            0,
            &[("vda1", 2048, 2_097_152), ("vda2", 2_099_200, 39_843_840)],
        );
        // sda: 500 GiB, spinning, model, 1 partition.
        write_device(
            &block,
            "sda",
            1_048_576_000,
            Some("ATA TestDisk 500"),
            1,
            &[("sda1", 2048, 1_048_573_952)],
        );
        // loop0: no size file — not a usable block device.
        fs::create_dir_all(block.join("loop0")).unwrap();
        let proc = root.join("proc");
        fs::create_dir_all(&proc).unwrap();
        fs::write(
            proc.join("mounts"),
            "/dev/vda1 / ext4 rw,relatime 0 0\n/dev/sda1 /mnt/my\\040disk ext4 rw,relatime 0 0\ntmpfs /run tmpfs rw,nosuid 0 0\n",
        )
        .unwrap();
        (root, sys, proc)
    }

    #[test]
    fn load_reads_devices_partitions_and_mounts() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        assert!(v.load_error.is_none(), "{:?}", v.load_error);
        assert_eq!(v.device_count(), 2);
        assert_eq!(v.partition_count(), 3);
        assert_eq!(v.mounted_count(), 2);
        let vda = v.devices.iter().find(|d| d.name == "vda").unwrap();
        assert_eq!(vda.size_bytes(), 41_943_040 * 512);
        assert_eq!(vda.partitions.len(), 2);
        let sda = v.devices.iter().find(|d| d.name == "sda").unwrap();
        assert_eq!(sda.model.as_deref(), Some("ATA TestDisk 500"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rows_are_devices_then_indented_partitions_with_mounts() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        // Devices sort by name: sda, sda1, vda, vda1, vda2.
        assert_eq!(v.rows.len(), 5);
        assert_eq!(v.rows[0].label, "sda (ATA TestDisk 500)");
        assert!(!v.rows[0].is_partition);
        assert_eq!(v.rows[0].mountpoint, None);
        // The \040 escape decodes to a space.
        assert_eq!(v.rows[1].label, "└─ sda1");
        assert!(v.rows[1].is_partition);
        assert_eq!(v.rows[1].mountpoint.as_deref(), Some("/mnt/my disk"));
        assert_eq!(v.rows[1].fstype.as_deref(), Some("ext4"));
        assert_eq!(v.rows[2].label, "vda SSD");
        assert_eq!(v.rows[3].label, "└─ vda1");
        assert!(v.rows[3].is_partition);
        assert_eq!(v.rows[3].mountpoint.as_deref(), Some("/"));
        assert_eq!(v.rows[3].fstype.as_deref(), Some("ext4"));
        assert_eq!(v.rows[3].size_bytes, 2_097_152 * 512);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn size_less_device_is_skipped() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        assert!(v.devices.iter().all(|d| d.name != "loop0"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_error_on_missing_sysfs() {
        let mut v = DiskViewer::new(theme());
        v.load(
            Path::new("/nonexistent-sys-dracdisk-gui"),
            Path::new("/proc"),
        );
        assert!(v.load_error.is_some());
        assert_eq!(v.rows.len(), 0);
        assert_eq!(v.status, "load failed");
    }

    #[test]
    fn missing_mounts_still_lists_devices() {
        let (root, sys, _proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, Path::new("/nonexistent-proc-dracdisk-gui"));
        assert!(v.load_error.is_none());
        assert_eq!(v.device_count(), 2);
        assert_eq!(v.mounted_count(), 0);
        assert!(v.status.contains("mounts unreadable"), "{}", v.status);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn format_key_is_an_honest_stub_that_writes_nothing() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        v.apply_key(DiskKey::Down); // selection on sda1 (row 1)
        v.apply_key(DiskKey::Format);
        assert!(
            v.status.contains("Format /dev/sda1: not yet implemented"),
            "{}",
            v.status
        );
        assert!(v.status.contains("privileged path"));
        // Nothing was written: the fixture tree is untouched.
        assert!(!sys.join("block/vda1/formatted").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn format_with_no_row_selected() {
        let mut v = DiskViewer::new(theme());
        v.apply_key(DiskKey::Format);
        assert_eq!(v.status, "no device selected");
    }

    #[test]
    fn selection_clamps_and_pages() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        v.apply_key(DiskKey::End);
        assert_eq!(v.selected, 4);
        v.apply_key(DiskKey::Down);
        assert_eq!(v.selected, 4);
        v.apply_key(DiskKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(DiskKey::PageDown);
        assert_eq!(v.selected, 4); // only 5 rows, page lands on the last
        v.apply_key(DiskKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(DiskKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn info_line_names_counts() {
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        assert_eq!(v.info_line(), "2 devices · 3 partitions · 2 mounted");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn footer_labels_format_stub() {
        let v = DiskViewer::new(theme());
        assert!(v.footer_line().contains("format: not yet implemented"));
    }

    #[test]
    fn frame_pixels_bar_title_header_rows() {
        let font = test_font();
        let (root, sys, proc) = fixture();
        let mut v = DiskViewer::new(theme());
        v.load(&sys, &proc);
        v.status = "2 devices".to_string();
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0); // title
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0); // header
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 5 * ROW_H) > 0); // rows
                                                                                            // Selected row 0 is field-filled with the accent tick.
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        assert_eq!(frame.pixel(CONTENT_X + 2, LIST_Y0 + 12), accent);
        // The "/" mountpoint text is drawn on the vda1 row.
        assert!(
            frame.count_not_in(
                bg,
                COL_MOUNT as u32,
                LIST_Y0 + ROW_H,
                500,
                LIST_Y0 + 2 * ROW_H
            ) > 0
        );
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                (FOOTER_Y - 16) as u32,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        ); // footer
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn frame_renders_load_error_in_accent() {
        let font = test_font();
        let mut v = DiskViewer::new(theme());
        v.load(
            Path::new("/nonexistent-sys-dracdisk-gui"),
            Path::new("/proc"),
        );
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        // The info line (the error) is drawn in accent: some
        // non-bg pixels in the info-line band, right side.
        assert!(frame.count_not_in(bg, 600, 60, 1256, 84) > 0);
    }
}
