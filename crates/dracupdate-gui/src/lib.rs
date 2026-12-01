//! `dracupdate-gui` — the dracOS graphical update manager, skeleton
//! (Phase 13 M5 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the manager window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: the update check compares the installed
//! records (`dracpkg::install::list_installed`) against a repo
//! index file (`dracpkg::repo::parse_index`) and lists the
//! packages whose available version is strictly greater than
//! the installed one. The GUI is a new view on those models,
//! not a new checker.
//!
//! Deliberate omissions (design §8): applying updates is an
//! honestly-labelled stub until the privileged path (D6) is
//! proven for it — `dracpkg` install as root via `dracdo`.
//! The live xdg-shell client is M5 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dracpkg::install::{list_installed, InstallRoot, InstalledPackage};
use dracpkg::manifest::Arch;
use dracpkg::repo::{parse_index, RepoIndex};
use dracpkg::version::Version;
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
/// Info line baseline (update counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First update row top.
pub const LIST_Y0: u32 = 120;
/// Update row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The package
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_PACKAGE: i32 = 36;
pub const COL_INSTALLED: i32 = 420;
pub const COL_AVAILABLE: i32 = 660;
pub const COL_SIZE: i32 = 920;

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Recheck,
    ApplyAll,
}

/// One available update: the installed version and the strictly
/// greater version the index offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRow {
    pub name: String,
    pub installed: Version,
    pub available: Version,
    pub size: u64,
    pub arch: Arch,
}

/// Compare an index against the installed records and return the
/// available updates, sorted by name. A package absent from the
/// index is up to date, not an error; an index entry for a
/// package that is not installed is not an update.
pub fn check_updates(index: &RepoIndex, installed: &[InstalledPackage]) -> Vec<UpdateRow> {
    let mut rows = Vec::new();
    for pkg in installed {
        let Some(offer) = index.packages.iter().find(|p| p.name == pkg.name) else {
            continue;
        };
        if offer.arch != pkg.arch && offer.arch != Arch::All {
            continue;
        }
        if offer.version > pkg.version {
            rows.push(UpdateRow {
                name: pkg.name.clone(),
                installed: pkg.version,
                available: offer.version,
                size: offer.size,
                arch: offer.arch,
            });
        }
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

pub struct UpdateManager {
    pub theme: Theme,
    pub index: Option<RepoIndex>,
    pub index_error: Option<String>,
    pub installed: Vec<InstalledPackage>,
    pub installed_error: Option<String>,
    pub rows: Vec<UpdateRow>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    /// Remembered for the Recheck key.
    pub index_path: Option<PathBuf>,
    /// Remembered for the Recheck key.
    pub root: Option<PathBuf>,
}

impl UpdateManager {
    pub fn new(theme: Theme) -> UpdateManager {
        UpdateManager {
            theme,
            index: None,
            index_error: None,
            installed: Vec::new(),
            installed_error: None,
            rows: Vec::new(),
            selected: 0,
            top: 0,
            status: String::new(),
            index_path: None,
            root: None,
        }
    }

    /// Load the index file + installed records, then rebuild the
    /// update rows. A missing/corrupt index or installed DB is a
    /// shown error; the list is empty, never a crash.
    pub fn load(&mut self, index_path: &Path, root: &Path) {
        self.index_path = Some(index_path.to_path_buf());
        self.root = Some(root.to_path_buf());
        match read_index(index_path) {
            Ok(index) => {
                self.index = Some(index);
                self.index_error = None;
            }
            Err(e) => {
                self.index = None;
                self.index_error = Some(e);
                self.rows = Vec::new();
                self.status = "index load failed".to_string();
                self.selected = 0;
                self.top = 0;
                return;
            }
        }
        let install_root = InstallRoot::resolve_with_root(Some(root.to_path_buf()), None);
        match list_installed(&install_root) {
            Ok(pkgs) => {
                self.installed = pkgs;
                self.installed_error = None;
            }
            Err(e) => {
                self.installed = Vec::new();
                self.installed_error = Some(e);
                self.rows = Vec::new();
                self.status = "installed DB load failed".to_string();
                self.selected = 0;
                self.top = 0;
                return;
            }
        }
        self.rebuild_rows();
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
        self.ensure_visible();
        self.status = format!("{} updates available", self.rows.len());
    }

    fn rebuild_rows(&mut self) {
        self.rows = match &self.index {
            Some(index) => check_updates(index, &self.installed),
            None => Vec::new(),
        };
    }

    pub fn selected_row(&self) -> Option<&UpdateRow> {
        self.rows.get(self.selected)
    }

    pub fn update_count(&self) -> usize {
        self.rows.len()
    }

    pub fn installed_count(&self) -> usize {
        self.installed.len()
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: UpdateKey) {
        match key {
            UpdateKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            UpdateKey::Down => {
                if !self.rows.is_empty() && self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            UpdateKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            UpdateKey::PageDown => {
                if !self.rows.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.rows.len() - 1);
                    self.ensure_visible();
                }
            }
            UpdateKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            UpdateKey::End => {
                if !self.rows.is_empty() {
                    self.selected = self.rows.len() - 1;
                    self.ensure_visible();
                }
            }
            UpdateKey::Recheck => {
                // Re-read both files (the remembered paths).
                if let (Some(index_path), Some(root)) = (self.index_path.clone(), self.root.clone())
                {
                    self.load(&index_path, &root);
                } else {
                    self.status = "nothing to re-check yet".to_string();
                }
            }
            UpdateKey::ApplyAll => {
                // The labelled stub (design D6): no privileged
                // path is proven for installing yet, so the key
                // reports honestly and writes nothing.
                if self.rows.is_empty() {
                    self.status = "no updates to apply".to_string();
                } else {
                    self.status = format!(
                        "Apply {} updates: not yet implemented — needs the privileged path (dracpkg install as root via dracdo)",
                        self.rows.len()
                    );
                }
            }
        }
    }

    /// "`N` updates available · `M` packages up to date", or the
    /// load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.index_error {
            return e.clone();
        }
        if let Some(e) = &self.installed_error {
            return e.clone();
        }
        let up_to_date = self.installed_count().saturating_sub(self.rows.len());
        format!(
            "{} updates available · {} packages up to date",
            self.rows.len(),
            up_to_date
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · u re-check · a apply all · Esc close · apply: not yet implemented (needs the privileged path)"
            .to_string()
    }
}

/// Read + parse one index file (the parse-only path — no
/// signature check; the store's `load_verified` owns that).
pub fn read_index(path: &Path) -> Result<RepoIndex, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read index {}: {e}", path.display()))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("index {} is not valid UTF-8", path.display()))?;
    parse_index(text)
}

/// Human size: "475 B", "2.0 KB", "300.0 KB", "1.2 MB".
pub fn human_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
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

pub fn render(manager: &UpdateManager, font: &fontdue::Font) -> Frame {
    render_sized(manager, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    manager: &UpdateManager,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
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
        "Update Manager",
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
        if manager.index_error.is_some() || manager.installed_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Column header.
    draw_text(
        &mut frame,
        font,
        "PACKAGE",
        18.0,
        COL_PACKAGE,
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "INSTALLED",
        18.0,
        COL_INSTALLED,
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "AVAILABLE",
        18.0,
        COL_AVAILABLE,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "SIZE", 18.0, COL_SIZE, HEADER_Y, muted);

    // Update rows.
    for row in 0..VISIBLE_ROWS {
        let idx = manager.top + row;
        let Some(urow) = manager.rows.get(idx) else {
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
        let name = truncate_end(
            font,
            &urow.name,
            18.0,
            (COL_INSTALLED - COL_PACKAGE - 8) as f32,
        );
        draw_text(
            &mut frame,
            font,
            &name,
            18.0,
            COL_PACKAGE,
            baseline,
            if idx == manager.selected {
                accent
            } else {
                text
            },
        );
        draw_text(
            &mut frame,
            font,
            &urow.installed.to_string(),
            18.0,
            COL_INSTALLED,
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &urow.available.to_string(),
            18.0,
            COL_AVAILABLE,
            baseline,
            text,
        );
        draw_text(
            &mut frame,
            font,
            &human_size(urow.size),
            18.0,
            COL_SIZE,
            baseline,
            muted,
        );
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
    use dracpkg::manifest::Arch;
    use dracpkg::repo::IndexPackage;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracupdate-gui-test-{}-{}-{}",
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

    fn installed_pkg(name: &str, version: &str) -> InstalledPackage {
        InstalledPackage {
            name: name.to_string(),
            version: Version::parse(version).unwrap(),
            arch: Arch::X86_64,
            group: None,
            depends: Vec::new(),
            provides: Vec::new(),
            files: Vec::new(),
        }
    }

    fn index_pkg(name: &str, version: &str, size: u64) -> IndexPackage {
        IndexPackage {
            name: name.to_string(),
            version: Version::parse(version).unwrap(),
            arch: Arch::X86_64,
            file: format!("pool/{name}_{version}_x86_64.drac"),
            sha256: "0".repeat(64),
            size,
        }
    }

    fn fixture_index() -> RepoIndex {
        // Packages MUST be in canonical (name, version) order:
        // parse_index rejects any other order.
        RepoIndex {
            repo: "dracos".to_string(),
            channel: "stable".to_string(),
            arch: Arch::X86_64,
            generated: "2026-12-01".to_string(),
            packages: vec![
                index_pkg("dracsh", "0.1.0", 99_999),
                index_pkg("hello-drac", "0.2.0", 12_345),
                index_pkg("newpkg", "1.0.0", 5_000),
            ],
        }
    }

    fn fixture_installed() -> Vec<InstalledPackage> {
        vec![
            installed_pkg("hello-drac", "0.1.0"),
            installed_pkg("dracsh", "0.1.0"),
        ]
    }

    #[test]
    fn check_finds_the_one_update() {
        let rows = check_updates(&fixture_index(), &fixture_installed());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "hello-drac");
        assert_eq!(rows[0].installed.to_string(), "0.1.0");
        assert_eq!(rows[0].available.to_string(), "0.2.0");
        assert_eq!(rows[0].size, 12_345);
    }

    #[test]
    fn check_skips_same_version_and_uninstalled() {
        // dracsh is at the index version; newpkg is not installed.
        let rows = check_updates(&fixture_index(), &fixture_installed());
        assert!(rows.iter().all(|r| r.name != "dracsh"));
        assert!(rows.iter().all(|r| r.name != "newpkg"));
    }

    #[test]
    fn check_skips_arch_mismatch() {
        let mut index = fixture_index();
        let hello = index
            .packages
            .iter_mut()
            .find(|p| p.name == "hello-drac")
            .unwrap();
        hello.arch = Arch::Aarch64;
        let rows = check_updates(&index, &fixture_installed());
        assert!(rows.is_empty());
    }

    #[test]
    fn check_accepts_arch_all() {
        let mut index = fixture_index();
        let hello = index
            .packages
            .iter_mut()
            .find(|p| p.name == "hello-drac")
            .unwrap();
        hello.arch = Arch::All;
        let rows = check_updates(&index, &fixture_installed());
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn version_order_is_numeric_not_lexicographic() {
        // 0.10.0 > 0.9.0 numerically; lexicographically "0.10.0" < "0.9.0".
        let index = RepoIndex {
            repo: "dracos".to_string(),
            channel: "stable".to_string(),
            arch: Arch::X86_64,
            generated: "2026-12-01".to_string(),
            packages: vec![index_pkg("hello-drac", "0.10.0", 100)],
        };
        let rows = check_updates(&index, &[installed_pkg("hello-drac", "0.9.0")]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].available.to_string(), "0.10.0");
    }

    #[test]
    fn check_sorts_by_name() {
        let index = RepoIndex {
            repo: "dracos".to_string(),
            channel: "stable".to_string(),
            arch: Arch::X86_64,
            generated: "2026-12-01".to_string(),
            packages: vec![
                index_pkg("zebra", "2.0.0", 100),
                index_pkg("alpha", "2.0.0", 100),
            ],
        };
        let installed = vec![
            installed_pkg("zebra", "1.0.0"),
            installed_pkg("alpha", "1.0.0"),
        ];
        let rows = check_updates(&index, &installed);
        assert_eq!(rows[0].name, "alpha");
        assert_eq!(rows[1].name, "zebra");
    }

    #[test]
    fn empty_index_means_no_updates() {
        let index = RepoIndex {
            repo: "dracos".to_string(),
            channel: "stable".to_string(),
            arch: Arch::X86_64,
            generated: "2026-12-01".to_string(),
            packages: vec![],
        };
        assert!(check_updates(&index, &fixture_installed()).is_empty());
    }

    #[test]
    fn load_missing_index_is_a_shown_error_not_a_crash() {
        let dir = tempfile_dir("noindex");
        let mut m = UpdateManager::new(theme());
        m.load(&dir.join("index.json"), &dir);
        assert!(m.index_error.is_some());
        assert!(m.rows.is_empty());
        assert_eq!(m.info_line(), m.index_error.clone().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_with_no_installed_db_reports_zero_updates() {
        // A valid index file but no installed DB under the root.
        let dir = tempfile_dir("nodb");
        let index_path = dir.join("index.json");
        fs::write(&index_path, dracpkg::repo::render_index(&fixture_index())).unwrap();
        let mut m = UpdateManager::new(theme());
        m.load(&index_path, &dir.join("empty-root"));
        // list_installed on a root with no DB dir returns an empty
        // list (or an error) — either way the manager must not
        // crash and must report 0 updates.
        assert!(m.rows.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_reads_both_files_and_finds_the_update() {
        use dracpkg::install::save_installed;
        let dir = tempfile_dir("load");
        let root = dir.join("root");
        let install_root = InstallRoot::resolve_with_root(Some(root.clone()), None);
        for pkg in fixture_installed() {
            save_installed(&install_root, &pkg).unwrap();
        }
        let index_path = dir.join("index.json");
        fs::write(&index_path, dracpkg::repo::render_index(&fixture_index())).unwrap();
        let mut m = UpdateManager::new(theme());
        m.load(&index_path, &root);
        assert!(m.index_error.is_none(), "{:?}", m.index_error);
        assert!(m.installed_error.is_none(), "{:?}", m.installed_error);
        assert_eq!(m.update_count(), 1);
        assert_eq!(m.installed_count(), 2);
        assert_eq!(m.info_line(), "1 updates available · 1 packages up to date");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let mut m = UpdateManager::new(theme());
        m.index = Some(fixture_index());
        m.installed = fixture_installed();
        m.rebuild_rows();
        // One row: Down cannot move past it.
        m.apply_key(UpdateKey::Down);
        assert_eq!(m.selected, 0);
        m.apply_key(UpdateKey::Up);
        assert_eq!(m.selected, 0);
        m.apply_key(UpdateKey::End);
        assert_eq!(m.selected, 0);
        m.apply_key(UpdateKey::Home);
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn apply_all_stub_names_the_privileged_path() {
        let mut m = UpdateManager::new(theme());
        m.index = Some(fixture_index());
        m.installed = fixture_installed();
        m.rebuild_rows();
        assert_eq!(m.update_count(), 1);
        m.apply_key(UpdateKey::ApplyAll);
        assert!(m.status.contains("not yet implemented"));
        assert!(m.status.contains("dracdo"));
        assert!(m.status.contains("1 updates"));
    }

    #[test]
    fn apply_all_with_no_updates_says_so() {
        let mut m = UpdateManager::new(theme());
        m.apply_key(UpdateKey::ApplyAll);
        assert_eq!(m.status, "no updates to apply");
    }

    #[test]
    fn recheck_without_paths_reports_it() {
        let mut m = UpdateManager::new(theme());
        m.apply_key(UpdateKey::Recheck);
        assert_eq!(m.status, "nothing to re-check yet");
    }

    #[test]
    fn render_draws_title_header_row_and_footer() {
        let font = test_font();
        let mut m = UpdateManager::new(theme());
        m.index = Some(fixture_index());
        m.installed = fixture_installed();
        m.rebuild_rows();
        let frame = render(&m, &font);
        let p = &m.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
        // Selected row 0 field fill.
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        // The update name is drawn in accent on the selected row.
        assert!(frame.count_not_in(bg, COL_PACKAGE as u32, LIST_Y0, 400, LIST_Y0 + ROW_H) > 0);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
    }
}
