//! `dracstore-gui` — the dracOS graphical software centre, skeleton
//! (Phase 12 M5 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the software-centre window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a store image before any live Wayland work.
//!
//! The list is REAL: packages come from a dracpkg repo index, and
//! the installed state comes from dracpkg's installed records —
//! never an invented catalogue. Two index paths exist, labelled
//! honestly on screen: `load_verified` reads the signature-verified
//! cached index through `RepoClient::load_cached` (bad signature,
//! wrong channel/arch, or over-cap index fails closed), while
//! `load_index_file` parses a bare file with
//! `dracpkg::repo::parse_index` only (no signature exists for a
//! bare file — the selftest fixture uses this path). A missing,
//! corrupt, or tampered index is an error line, never a crash,
//! and never yields a partial list. A corrupt installed record is
//! a hard error (the dracpkg rule), surfaced, never silently
//! treated as "not installed".
//!
//! Install / Remove / Update are honestly-labelled stubs in this
//! milestone: the toolbar shows them, the footer says they are not
//! implemented yet, and there is no write path anywhere in this
//! crate. A live xdg-shell client + install via dracpkg is later
//! work, not this milestone.

use std::fs;
use std::path::{Path, PathBuf};

use dracpkg::client::{ClientConfig, RepoClient};
use dracpkg::install::{list_installed, InstallRoot, InstalledPackage};
use dracpkg::repo::{parse_index, IndexPackage, RepoIndex, MAX_INDEX_BYTES};
use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge (no sidebar in this app).
pub const CONTENT_X: u32 = 24;
/// Search field geometry.
pub const SEARCH_X: u32 = 24;
pub const SEARCH_W: u32 = 420;
pub const SEARCH_Y0: u32 = 112;
pub const SEARCH_Y1: u32 = 140;
/// First package row (below title, repo line, search, headers).
pub const ROW_Y0: u32 = 170;
/// Package row height.
pub const ROW_DY: u32 = 30;
/// Rows per frame; further packages are counted, not drawn.
pub const MAX_ROWS: usize = 12;
/// Name column x (letter tile sits left of it).
pub const NAME_X: u32 = 64;
/// Version column x.
pub const VERSION_X: u32 = 560;
/// Size column x.
pub const SIZE_X: u32 = 720;
/// Status column x.
pub const STATUS_X: u32 = 860;

/// Toolbar labels. All three are stubs in this milestone — the
/// footer line says so, and no write path exists behind them.
pub const TOOLBAR: [&str; 3] = ["Install", "Remove", "Update"];

/// Installed state of one index package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PkgStatus {
    /// No installed record for this name.
    NotInstalled,
    /// Installed at exactly the index version.
    Installed,
    /// Installed, but the index carries a newer version:
    /// (installed version, index version), as display strings.
    UpdateAvailable(String, String),
}

/// Software-centre state: one repo index + installed records.
pub struct StoreState {
    pub theme: Theme,
    pub index: Option<RepoIndex>,
    /// Set when the index could not be loaded (missing, corrupt,
    /// tampered, wrong channel/arch). Shown on screen, never a crash.
    pub index_error: Option<String>,
    /// How the index was loaded, shown on the repo line, e.g.
    /// `stable/x86_64 - signature verified` or
    /// `file <path> - parse only, not signature-verified`.
    pub index_label: String,
    pub installed: Vec<InstalledPackage>,
    /// Set when the installed records could not be read (a corrupt
    /// record is a hard error, never silently "not installed").
    pub installed_error: Option<String>,
    pub selected: usize,
    pub search_query: String,
    pub show_installed_only: bool,
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKey {
    Up,
    Down,
    Char(char),
    Backspace,
    ToggleInstalled,
    Escape,
}

impl StoreState {
    /// Empty state: no index, nothing installed.
    pub fn new(theme: Theme) -> StoreState {
        StoreState {
            theme,
            index: None,
            index_error: None,
            index_label: String::new(),
            installed: Vec::new(),
            installed_error: None,
            selected: 0,
            search_query: String::new(),
            show_installed_only: false,
        }
    }

    /// Load the signature-verified cached index for `config`
    /// (the `dracpkg update` cache). Fails closed: any error
    /// leaves the list empty and sets `index_error`.
    pub fn load_verified(&mut self, config: &ClientConfig) {
        match RepoClient::new(config.clone()).load_cached() {
            Ok(index) => {
                self.index_label = format!(
                    "{}/{} - signature verified",
                    index.channel,
                    index.arch.as_str()
                );
                self.index = Some(index);
                self.index_error = None;
            }
            Err(e) => {
                self.index = None;
                self.index_error = Some(e);
                self.index_label = "no verified index".to_string();
            }
        }
        self.selected = 0;
    }

    /// Load a bare index file (parse only — no signature exists
    /// for a bare file, and the label says so). Used by the
    /// selftest fixture and by `--index PATH`.
    pub fn load_index_file(&mut self, path: &Path) {
        match load_index_file(path) {
            Ok(index) => {
                self.index_label = format!(
                    "file {} - parse only, not signature-verified",
                    path.display()
                );
                self.index = Some(index);
                self.index_error = None;
            }
            Err(e) => {
                self.index = None;
                self.index_error = Some(e);
                self.index_label = "no index".to_string();
            }
        }
        self.selected = 0;
    }

    /// Load the installed records under `root`
    /// (`<root>/var/lib/dracpkg/installed`). A missing installed
    /// dir means nothing is installed; a corrupt record is a
    /// hard error, surfaced, never swallowed.
    pub fn load_installed(&mut self, root: &Path) {
        let install_root = InstallRoot::resolve_with_root(Some(root.to_path_buf()), None);
        match list_installed(&install_root) {
            Ok(pkgs) => {
                self.installed = pkgs;
                self.installed_error = None;
            }
            Err(e) => {
                self.installed = Vec::new();
                self.installed_error = Some(e);
            }
        }
        self.selected = 0;
    }

    /// All index packages (empty when no index loaded).
    pub fn packages(&self) -> &[IndexPackage] {
        match &self.index {
            Some(index) => &index.packages,
            None => &[],
        }
    }

    /// Installed record for `name`, if any.
    pub fn installed_for(&self, name: &str) -> Option<&InstalledPackage> {
        self.installed.iter().find(|p| p.name == name)
    }

    /// Installed state of one index package.
    pub fn status_of(&self, pkg: &IndexPackage) -> PkgStatus {
        match self.installed_for(&pkg.name) {
            None => PkgStatus::NotInstalled,
            Some(installed) => {
                if installed.version == pkg.version {
                    PkgStatus::Installed
                } else if installed.version < pkg.version {
                    PkgStatus::UpdateAvailable(
                        installed.version.to_string(),
                        pkg.version.to_string(),
                    )
                } else {
                    // Installed is NEWER than the index (a local
                    // build, or a stale index): installed is the
                    // honest state to show.
                    PkgStatus::Installed
                }
            }
        }
    }

    /// Visible packages: search substring (case-insensitive on
    /// the name) plus the installed-only toggle, in index order.
    pub fn filtered(&self) -> Vec<&IndexPackage> {
        let query = self.search_query.to_ascii_lowercase();
        self.packages()
            .iter()
            .filter(|p| {
                (query.is_empty() || p.name.to_ascii_lowercase().contains(&query))
                    && (!self.show_installed_only || self.installed_for(&p.name).is_some())
            })
            .collect()
    }

    pub fn selected_package(&self) -> Option<&IndexPackage> {
        self.filtered().get(self.selected).copied()
    }

    fn clamp_selection(&mut self) {
        let n = self.filtered().len();
        if n == 0 {
            self.selected = 0;
        } else if self.selected >= n {
            self.selected = n - 1;
        }
    }

    /// Apply one key. Returns `true` when the client should
    /// close: Escape with an empty query. Escape with a query
    /// clears the query first (the desk rule).
    pub fn apply_key(&mut self, key: StoreKey) -> bool {
        match key {
            StoreKey::Up => {
                self.selected = self.selected.saturating_sub(1);
                false
            }
            StoreKey::Down => {
                let n = self.filtered().len();
                if n > 0 && self.selected + 1 < n {
                    self.selected += 1;
                }
                false
            }
            StoreKey::Char(c) => {
                if !c.is_control() {
                    self.search_query.push(c);
                    self.clamp_selection();
                }
                false
            }
            StoreKey::Backspace => {
                self.search_query.pop();
                self.clamp_selection();
                false
            }
            StoreKey::ToggleInstalled => {
                self.show_installed_only = !self.show_installed_only;
                self.clamp_selection();
                false
            }
            StoreKey::Escape => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.clamp_selection();
                    false
                } else {
                    true
                }
            }
        }
    }

    /// "N packages, M installed" (M counts installed records
    /// that match an index package; extra installed records are
    /// not index packages and are not counted here).
    pub fn count_line(&self) -> String {
        let installed = self
            .packages()
            .iter()
            .filter(|p| self.installed_for(&p.name).is_some())
            .count();
        format!(
            "{} packages, {} installed",
            self.packages().len(),
            installed
        )
    }

    /// Footer: count + the stub note, at a fixed position.
    pub fn footer_line(&self) -> String {
        format!(
            "{}. Install / Remove / Update are not implemented yet",
            self.count_line()
        )
    }
}

/// Read + parse one index file (1 MiB cap, UTF-8, real schema).
/// No signature check — callers must label the result as
/// parse-only (see `StoreState::load_index_file`).
pub fn load_index_file(path: &Path) -> Result<RepoIndex, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read index {}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err(format!(
            "index {} is {} bytes, over the {}-byte cap",
            path.display(),
            bytes.len(),
            MAX_INDEX_BYTES
        ));
    }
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

/// Status text for one package row.
pub fn status_text(status: &PkgStatus) -> String {
    match status {
        PkgStatus::NotInstalled => "-".to_string(),
        PkgStatus::Installed => "Installed".to_string(),
        PkgStatus::UpdateAvailable(from, to) => format!("Update {from} -> {to}"),
    }
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/
/// settings frames.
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
/// `max_width` px at `px`. A short string comes back unchanged.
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
        out.push(c);
    }
    format!("{out}{ellipsis}")
}

fn toolbar_button_width(font: &fontdue::Font, label: &str) -> u32 {
    text_width(font, label, 16.0).ceil() as u32 + 32
}

/// Row y for package index `i` (0-based, first row at ROW_Y0).
pub fn row_y(i: usize) -> u32 {
    ROW_Y0 + i as u32 * ROW_DY
}

pub fn render(state: &StoreState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &StoreState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let selected = p.selected.to_argb();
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

    // Title + repo line (index source + verification state).
    draw_text(
        &mut frame,
        font,
        "Software Centre",
        28.0,
        CONTENT_X as i32,
        64,
        text,
    );
    let repo_text = if state.index_label.is_empty() {
        "no index loaded".to_string()
    } else {
        state.index_label.clone()
    };
    draw_text(
        &mut frame,
        font,
        &truncate_end(font, &repo_text, 20.0, (width - 2 * CONTENT_X) as f32),
        20.0,
        CONTENT_X as i32,
        100,
        muted,
    );

    // Search field (left) + stub toolbar (right of it).
    fill_rect(
        &mut frame,
        SEARCH_X,
        SEARCH_Y0,
        SEARCH_X + SEARCH_W,
        SEARCH_Y1,
        field,
    );
    let query_text = if state.search_query.is_empty() {
        "Search packages...".to_string()
    } else {
        state.search_query.clone()
    };
    let query_colour = if state.search_query.is_empty() {
        muted
    } else {
        text
    };
    draw_text(
        &mut frame,
        font,
        &truncate_end(font, &query_text, 16.0, (SEARCH_W - 24) as f32),
        16.0,
        (SEARCH_X + 12) as i32,
        132,
        query_colour,
    );
    let mut bx = SEARCH_X + SEARCH_W + 24;
    for label in TOOLBAR {
        let bw = toolbar_button_width(font, label);
        fill_rect(&mut frame, bx, SEARCH_Y0, bx + bw, SEARCH_Y1, field);
        draw_text(&mut frame, font, label, 16.0, (bx + 16) as i32, 132, muted);
        bx += bw + 12;
    }

    // Column headers.
    draw_text(&mut frame, font, "Name", 16.0, NAME_X as i32, 162, muted);
    draw_text(
        &mut frame,
        font,
        "Version",
        16.0,
        VERSION_X as i32,
        162,
        muted,
    );
    draw_text(&mut frame, font, "Size", 16.0, SIZE_X as i32, 162, muted);
    draw_text(
        &mut frame,
        font,
        "Status",
        16.0,
        STATUS_X as i32,
        162,
        muted,
    );

    // Rows (or the empty / error state).
    if let Some(e) = &state.index_error {
        draw_text(&mut frame, font, e, 20.0, CONTENT_X as i32, 192, text);
    } else if let Some(e) = &state.installed_error {
        draw_text(&mut frame, font, e, 20.0, CONTENT_X as i32, 192, text);
    } else if state.filtered().is_empty() {
        let msg = if state.index.is_none() {
            "(no index loaded)"
        } else if state.search_query.is_empty() && !state.show_installed_only {
            "(no packages in this index)"
        } else {
            "(no packages match)"
        };
        draw_text(&mut frame, font, msg, 20.0, CONTENT_X as i32, 192, muted);
    } else {
        let shown = state.filtered().len().min(MAX_ROWS);
        for (i, pkg) in state.filtered().iter().take(shown).enumerate() {
            let y = row_y(i);
            if i == state.selected {
                fill_rect(&mut frame, 12, y, width - 12, y + ROW_DY - 2, selected);
                fill_rect(&mut frame, 12, y, 16, y + ROW_DY - 2, accent);
            }
            // Letter tile (first letter of the name), accent coloured.
            let letter = pkg
                .name
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            draw_text(&mut frame, font, &letter, 20.0, 28, (y + 22) as i32, accent);
            let name = truncate_end(font, &pkg.name, 20.0, (VERSION_X - NAME_X - 16) as f32);
            draw_text(
                &mut frame,
                font,
                &name,
                20.0,
                NAME_X as i32,
                (y + 22) as i32,
                text,
            );
            draw_text(
                &mut frame,
                font,
                &pkg.version.to_string(),
                20.0,
                VERSION_X as i32,
                (y + 22) as i32,
                text,
            );
            draw_text(
                &mut frame,
                font,
                &human_size(pkg.size),
                20.0,
                SIZE_X as i32,
                (y + 22) as i32,
                muted,
            );
            let status = state.status_of(pkg);
            let status_colour = match status {
                PkgStatus::NotInstalled => muted,
                _ => accent,
            };
            draw_text(
                &mut frame,
                font,
                &status_text(&status),
                20.0,
                STATUS_X as i32,
                (y + 22) as i32,
                status_colour,
            );
        }
        if state.filtered().len() > MAX_ROWS {
            draw_text(
                &mut frame,
                font,
                &format!("... and {} more", state.filtered().len() - MAX_ROWS),
                20.0,
                CONTENT_X as i32,
                (row_y(MAX_ROWS) + 22) as i32,
                muted,
            );
        }
    }

    // Installed-error line above the footer (index errors already
    // drew in the row area; both are honest lines, never silent).
    if state.index_error.is_none() {
        if let Some(e) = &state.installed_error {
            draw_text(
                &mut frame,
                font,
                &truncate_end(font, e, 16.0, (width - 2 * CONTENT_X) as f32),
                16.0,
                CONTENT_X as i32,
                668,
                muted,
            );
        }
    }
    // Fixed-position footer: never pushed off by a long list.
    draw_text(
        &mut frame,
        font,
        &state.footer_line(),
        16.0,
        CONTENT_X as i32,
        690,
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
    use dracpkg::install::{render_db, InstalledPackage, OwnedFile};
    use dracpkg::manifest::Arch;
    use dracpkg::version::Version;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A fresh scratch directory, unique per test, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "dracstore-gui-test-{tag}-{n}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    /// Fixture index JSON: 5 packages in canonical (name, version)
    /// order, real schema, parsed by the real `parse_index`.
    /// sha256 values are 64 lowercase hex chars (fixture data, not
    /// real package hashes — the parser checks format, not the pool).
    fn fixture_index_json() -> String {
        let sha = |c: char| c.to_string().repeat(64);
        let pkg = |name: &str, version: &str, size: u64, c: char| {
            format!(
                "    {{\"name\": \"{name}\", \"version\": \"{version}\", \"arch\": \"x86_64\", \"file\": \"pool/{name}_{version}_x86_64.drac\", \"sha256\": \"{}\", \"size\": {size}}}",
                sha(c)
            )
        };
        format!(
            "{{\n  \"repo\": \"dracos\",\n  \"channel\": \"stable\",\n  \"arch\": \"x86_64\",\n  \"generated\": \"2026-12-01\",\n  \"packages\": [\n{},\n{},\n{},\n{},\n{}\n  ]\n}}\n",
            pkg("dracdesk", "0.3.0", 1_258_291, 'a'),
            pkg("dracfm-gui", "0.2.0", 2048, 'b'),
            pkg("dracnet", "0.9.1", 475, 'c'),
            pkg("dracsh", "1.0.0", 307_200, 'd'),
            pkg("hello-drac", "0.1.0", 475, 'e'),
        )
    }

    fn fixture_state() -> StoreState {
        let mut state = StoreState::new(theme());
        let index = parse_index(&fixture_index_json()).expect("fixture index must parse");
        state.index_label = "stable/x86_64 - signature verified".to_string();
        state.index = Some(index);
        state.installed = vec![
            InstalledPackage {
                name: "dracnet".to_string(),
                version: Version::parse("0.9.0").unwrap(),
                arch: Arch::X86_64,
                group: None,
                depends: vec![],
                provides: vec![],
                files: vec![],
            },
            InstalledPackage {
                name: "hello-drac".to_string(),
                version: Version::parse("0.1.0").unwrap(),
                arch: Arch::X86_64,
                group: None,
                depends: vec![],
                provides: vec![],
                files: vec![],
            },
        ];
        state
    }

    #[test]
    fn fixture_index_parses_with_real_schema() {
        let index = parse_index(&fixture_index_json()).expect("fixture index must parse");
        assert_eq!(index.channel, "stable");
        assert_eq!(index.arch, Arch::X86_64);
        assert_eq!(index.packages.len(), 5);
        let names: Vec<&str> = index.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["dracdesk", "dracfm-gui", "dracnet", "dracsh", "hello-drac"]
        );
    }

    #[test]
    fn bad_index_is_an_error_not_a_partial_list() {
        assert!(parse_index("not json").is_err());
        assert!(parse_index("{\"repo\": \"other\"}").is_err());
        let mut state = StoreState::new(theme());
        state.load_index_file(Path::new("/nonexistent-dracstore-gui-index.json"));
        assert!(state.index_error.is_some());
        assert!(state.index.is_none());
        assert!(state.packages().is_empty());
    }

    #[test]
    fn oversize_index_file_is_rejected() {
        let s = Scratch::new("big");
        let big = vec![b'x'; (MAX_INDEX_BYTES + 1) as usize];
        s.write("index.json", &big);
        assert!(load_index_file(&s.path().join("index.json")).is_err());
    }

    #[test]
    fn status_not_installed() {
        let state = fixture_state();
        let pkg = state
            .packages()
            .iter()
            .find(|p| p.name == "dracsh")
            .unwrap();
        assert_eq!(state.status_of(pkg), PkgStatus::NotInstalled);
    }

    #[test]
    fn status_installed_same_version() {
        let state = fixture_state();
        let pkg = state
            .packages()
            .iter()
            .find(|p| p.name == "hello-drac")
            .unwrap();
        assert_eq!(state.status_of(pkg), PkgStatus::Installed);
    }

    #[test]
    fn status_update_available_when_index_is_newer() {
        let state = fixture_state();
        let pkg = state
            .packages()
            .iter()
            .find(|p| p.name == "dracnet")
            .unwrap();
        assert_eq!(
            state.status_of(pkg),
            PkgStatus::UpdateAvailable("0.9.0".to_string(), "0.9.1".to_string())
        );
        assert_eq!(status_text(&state.status_of(pkg)), "Update 0.9.0 -> 0.9.1");
    }

    #[test]
    fn installed_only_filter_shows_two() {
        let mut state = fixture_state();
        state.apply_key(StoreKey::ToggleInstalled);
        assert!(state.show_installed_only);
        let names: Vec<&str> = state.filtered().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["dracnet", "hello-drac"]);
    }

    #[test]
    fn search_filter_matches_substring() {
        let mut state = fixture_state();
        for c in "drac".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        // Every fixture name contains "drac" (hello-drac included).
        let names: Vec<&str> = state.filtered().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["dracdesk", "dracfm-gui", "dracnet", "dracsh", "hello-drac"]
        );
        // A narrower query narrows the list.
        let mut state = fixture_state();
        for c in "desk".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        let names: Vec<&str> = state.filtered().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["dracdesk"]);
    }

    #[test]
    fn search_filter_is_case_insensitive() {
        let mut state = fixture_state();
        for c in "DRAC".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        assert_eq!(state.filtered().len(), 5);
        let mut state = fixture_state();
        for c in "DESK".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        assert_eq!(state.filtered().len(), 1);
    }

    #[test]
    fn search_no_match_is_empty_with_selection_zero() {
        let mut state = fixture_state();
        state.selected = 3;
        for c in "zzz".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        assert!(state.filtered().is_empty());
        assert_eq!(state.selected, 0);
        assert!(state.selected_package().is_none());
    }

    #[test]
    fn selection_clamps_both_ends() {
        let mut state = fixture_state();
        for _ in 0..20 {
            state.apply_key(StoreKey::Down);
        }
        assert_eq!(state.selected, 4);
        for _ in 0..20 {
            state.apply_key(StoreKey::Up);
        }
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn toggle_installed_clamps_selection() {
        let mut state = fixture_state();
        state.selected = 4;
        state.apply_key(StoreKey::ToggleInstalled);
        assert_eq!(state.selected, 1);
    }

    #[test]
    fn escape_clears_query_first_then_closes() {
        let mut state = fixture_state();
        for c in "drac".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        assert!(!state.apply_key(StoreKey::Escape));
        assert!(state.search_query.is_empty());
        assert!(state.apply_key(StoreKey::Escape));
    }

    #[test]
    fn backspace_edits_query() {
        let mut state = fixture_state();
        for c in "desk".chars() {
            state.apply_key(StoreKey::Char(c));
        }
        assert_eq!(state.filtered().len(), 1);
        state.apply_key(StoreKey::Backspace);
        assert_eq!(state.search_query, "des");
        assert_eq!(state.filtered().len(), 1);
    }

    #[test]
    fn human_size_units() {
        assert_eq!(human_size(475), "475 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(307_200), "300.0 KB");
        assert_eq!(human_size(1_258_291), "1.2 MB");
    }

    #[test]
    fn truncate_end_short_unchanged_long_ellipsised() {
        let font = test_font();
        assert_eq!(truncate_end(&font, "dracsh", 20.0, 500.0), "dracsh");
        let long = "a-very-long-package-name-that-does-not-fit-the-column";
        let got = truncate_end(&font, long, 20.0, 100.0);
        assert!(got.ends_with('…'));
        assert!(text_width(&font, &got, 20.0) <= 100.0);
    }

    #[test]
    fn frame_pixel_checks() {
        let font = test_font();
        let state = fixture_state();
        let frame = render(&state, &font);
        let p = &state.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        // Ember bar.
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        // Title text.
        assert!(frame.count_not_in(bg, CONTENT_X, 40, 400, 68) > 0);
        // Repo line.
        assert!(frame.count_not_in(bg, CONTENT_X, 80, 900, 104) > 0);
        // Search field (field colour inside the box).
        assert!(
            frame.count_in(
                field,
                SEARCH_X + 2,
                SEARCH_Y0 + 2,
                SEARCH_X + SEARCH_W - 2,
                SEARCH_Y1 - 2
            ) > 1000
        );
        // First-row name text (dracdesk, selected row).
        assert!(frame.count_not_in(bg, NAME_X, row_y(0), 500, row_y(0) + 26) > 0);
        // Selected-row ember tick.
        assert_eq!(frame.pixel(14, row_y(0) + 15), accent);
        // Status text on the first row (dracdesk is not installed: "-").
        assert!(frame.count_not_in(bg, STATUS_X, row_y(0), 1000, row_y(0) + 26) > 0);
        // Footer text.
        assert!(frame.count_not_in(bg, CONTENT_X, 676, 1100, 700) > 0);
        // Letter tile on the first row.
        assert!(frame.count_not_in(bg, 24, row_y(0), 48, row_y(0) + 26) > 0);
    }

    #[test]
    fn render_at_guest_size_completes() {
        let font = test_font();
        let state = fixture_state();
        let frame = render_sized(&state, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let p = &state.theme.palette;
        assert_eq!(frame.pixel(frame.width / 2, 4), p.accent.to_argb());
    }

    #[test]
    fn corrupt_installed_record_is_a_hard_error() {
        let s = Scratch::new("corrupt");
        s.write(
            "var/lib/dracpkg/installed/dracsh.db",
            b"this is not a record\n",
        );
        let mut state = StoreState::new(theme());
        state.load_installed(s.path());
        assert!(state.installed_error.is_some());
        assert!(state.installed.is_empty());
    }

    #[test]
    fn installed_records_round_trip_through_render_db() {
        let s = Scratch::new("roundtrip");
        let pkg = InstalledPackage {
            name: "dracsh".to_string(),
            version: Version::parse("1.0.0").unwrap(),
            arch: Arch::X86_64,
            group: None,
            depends: vec![],
            provides: vec![],
            files: vec![OwnedFile {
                // Payload paths are relative (an absolute path is
                // rejected by the record parser — the dracpkg rule).
                path: "bin/dracsh".to_string(),
                kind: dracpkg::install::OwnedKind::File,
                mode: 0o755,
                sha256: "f".repeat(64),
                target: String::new(),
            }],
        };
        s.write(
            "var/lib/dracpkg/installed/dracsh.db",
            render_db(&pkg).as_bytes(),
        );
        let mut state = StoreState::new(theme());
        state.load_installed(s.path());
        assert!(
            state.installed_error.is_none(),
            "installed error: {:?}",
            state.installed_error
        );
        assert_eq!(state.installed.len(), 1);
        assert_eq!(state.installed[0].name, "dracsh");
    }
}
