//! `dracfont-gui` — the dracOS character map + font viewer,
//! skeleton (Phase 13 M6 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the viewer is drawn into an owned CPU buffer with
//! fontdue + DejaVu Sans and dumped as a PNG, so the screenshot
//! gate has a tool image before any live Wayland work.
//!
//! The data is REAL: `list_fonts` scans one directory for
//! `.ttf` / `.otf` files, and the charmap grid rasterizes the
//! selected font's own glyphs. The family name shown is the
//! file stem — the real name-table parse is later work, and
//! the render and the tests say "file stem" where that is what
//! is shown (design §9 M6d).
//!
//! Glyph presence (verified empirically on this machine with
//! fontdue 0.9.5 + DejaVu Sans, see `glyph_present`): a
//! missing codepoint does NOT rasterize empty — fontdue
//! returns the font's `.notdef` fallback glyph (a hollow
//! box, non-empty coverage) for every unmapped char, so
//! "non-empty coverage" alone would report every missing
//! glyph as present. `glyph_present` therefore requires
//! both `has_glyph` (the char is in the font's cmap) and
//! non-empty coverage (it draws ink — a space has a cmap
//! entry but no ink, and draws as an empty cell, which is
//! visually correct). Absent glyphs draw as an empty cell,
//! never an invented glyph.
//!
//! Deliberate omissions (design §8): no name-table parse
//! yet (file stem as family); no live xdg-shell client
//! (M6 step 2).

use std::fs;
use std::path::{Path, PathBuf};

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
/// Info line baseline (font counts, list view).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First list row top / first charmap grid row top.
pub const LIST_Y0: u32 = 120;
/// List row height.
pub const ROW_H: u32 = 24;
/// Rows per frame (list view).
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Charmap grid: 16 columns × 16 rows of codepoints.
pub const GRID_COLS: usize = 16;
pub const GRID_ROWS: usize = 16;
/// Grid cell size (the grid spans the full content width).
pub const CELL_W: u32 = (WIDTH - 2 * CONTENT_X) / GRID_COLS as u32;
pub const CELL_H: u32 = 32;
/// Glyph raster size inside a cell.
pub const GLYPH_PX: f32 = 24.0;

/// Column x positions (px, from the left edge). The family
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_FAMILY: i32 = 36;
pub const COL_PATH: i32 = 320;

/// The 12 Unicode blocks the charmap shows, in order: name +
/// first codepoint. Each block is a 16×16 grid of codepoints.
pub const BLOCKS: &[(&str, u32)] = &[
    ("Basic Latin", 0x0000),
    ("Latin-1 Supplement", 0x0080),
    ("Latin Extended-A", 0x0100),
    ("General Punctuation", 0x2000),
    ("Currency Symbols", 0x20A0),
    ("Arrows", 0x2190),
    ("Mathematical Operators", 0x2200),
    ("Box Drawing", 0x2500),
    ("Block Elements", 0x2580),
    ("Geometric Shapes", 0x25A0),
    ("Miscellaneous Symbols", 0x2600),
    ("Dingbats", 0x2700),
];

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKey {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    ToggleView,
}

/// Which view the viewer is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontView {
    Charmap,
    FontList,
}

/// One font file found by [`list_fonts`]. `family` is the file
/// stem — honestly labelled, not the name-table family (the
/// name-table parse is later work).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontInfo {
    pub path: PathBuf,
    pub family: String,
}

/// Walk ONE directory (non-recursive) for `.ttf` / `.otf`
/// files (case-insensitive extension) and return one
/// [`FontInfo`] per file, sorted by path. A missing or
/// unreadable directory is an empty list, never a crash.
pub fn list_fonts(dir: &Path) -> Vec<FontInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
            .unwrap_or(false);
        if !ext_ok {
            continue;
        }
        let family = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        out.push(FontInfo { path, family });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// True when the font really has a drawable glyph for `c`.
///
/// Empirically (fontdue 0.9.5, DejaVu Sans): `rasterize` on a
/// missing codepoint returns the `.notdef` fallback glyph with
/// non-empty coverage, so coverage alone cannot tell a present
/// glyph from a missing one. This requires both
/// `has_glyph` (in the cmap) and non-empty coverage (draws
/// ink). A space is in the cmap but draws nothing, so it
/// reports false and renders as an empty cell — which is
/// what a space looks like.
pub fn glyph_present(font: &fontdue::Font, c: char) -> bool {
    if !font.has_glyph(c) {
        return false;
    }
    let (_, coverage) = font.rasterize(c, GLYPH_PX);
    coverage.iter().any(|&v| v > 0)
}

pub struct FontViewer {
    pub fonts: Vec<FontInfo>,
    pub selected_font: usize,
    /// The loaded selected font, used for the charmap grid.
    /// `None` until a font loads (or when loading fails).
    pub font: Option<fontdue::Font>,
    pub font_error: Option<String>,
    /// Index into [`BLOCKS`].
    pub block: usize,
    /// Selected cell inside the block (0..=255, row-major,
    /// 16 columns).
    pub cell: usize,
    pub view: FontView,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
}

impl FontViewer {
    pub fn new(theme: Theme) -> FontViewer {
        FontViewer {
            fonts: Vec::new(),
            selected_font: 0,
            font: None,
            font_error: None,
            block: 0,
            cell: 0,
            view: FontView::Charmap,
            status: String::new(),
            load_error: None,
            theme,
        }
    }

    /// Scan `dir` for fonts and load the first one. A missing
    /// dir is an empty list (the `list_fonts` rule); a font
    /// that fails to load is a shown error, never a crash.
    pub fn load_fonts(&mut self, dir: &Path) {
        self.fonts = list_fonts(dir);
        self.selected_font = 0;
        self.load_error = None;
        self.status = format!("{} fonts", self.fonts.len());
        self.load_selected_font();
    }

    /// Select the font at `idx` and load it into `self.font`.
    /// Out of range is a no-op.
    pub fn select_font(&mut self, idx: usize) {
        if idx < self.fonts.len() {
            self.selected_font = idx;
            self.load_selected_font();
        }
    }

    /// (Re)load the font at `selected_font` into `self.font`.
    fn load_selected_font(&mut self) {
        match self.fonts.get(self.selected_font) {
            Some(info) => match load_font(&info.path) {
                Ok(f) => {
                    self.font = Some(f);
                    self.font_error = None;
                }
                Err(e) => {
                    self.font = None;
                    self.font_error = Some(e);
                }
            },
            None => {
                self.font = None;
                self.font_error = None;
            }
        }
    }

    pub fn selected_font_info(&self) -> Option<&FontInfo> {
        self.fonts.get(self.selected_font)
    }

    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }

    /// The selected codepoint: block base + cell offset.
    pub fn selected_codepoint(&self) -> u32 {
        BLOCKS[self.block].1 + self.cell as u32
    }

    pub fn selected_char(&self) -> Option<char> {
        char::from_u32(self.selected_codepoint())
    }

    /// Block name + `U+XXXX–U+YYYY` range header.
    pub fn block_header(&self) -> (String, String) {
        let (name, base) = BLOCKS[self.block];
        (
            name.to_string(),
            format!("U+{base:04X}–U+{:04X}", base + 255),
        )
    }

    /// `U+0041 A` — the codepoint plus the char itself.
    pub fn status_line(&self) -> String {
        match self.selected_char() {
            Some(c) => format!("U+{:04X} {c}", self.selected_codepoint()),
            None => format!("U+{:04X}", self.selected_codepoint()),
        }
    }

    /// "`N` fonts", or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!("{} fonts", self.fonts.len())
    }

    pub fn footer_line(&self) -> String {
        "Tab switch view · arrows move · PgUp/PgDn block · Home/End first/last block · family shown is the file stem"
            .to_string()
    }

    /// First visible font-list row, following the selection.
    fn list_top(&self) -> usize {
        if self.selected_font < VISIBLE_ROWS {
            0
        } else {
            self.selected_font + 1 - VISIBLE_ROWS
        }
    }

    pub fn apply_key(&mut self, key: FontKey) {
        match self.view {
            FontView::Charmap => self.apply_charmap_key(key),
            FontView::FontList => self.apply_list_key(key),
        }
    }

    fn apply_charmap_key(&mut self, key: FontKey) {
        match key {
            FontKey::Left => {
                if !self.cell.is_multiple_of(GRID_COLS) {
                    self.cell -= 1;
                }
            }
            FontKey::Right => {
                if self.cell % GRID_COLS < GRID_COLS - 1 && self.cell < 255 {
                    self.cell += 1;
                }
            }
            FontKey::Up => {
                if self.cell >= GRID_COLS {
                    self.cell -= GRID_COLS;
                }
            }
            FontKey::Down => {
                if self.cell + GRID_COLS <= 255 {
                    self.cell += GRID_COLS;
                }
            }
            FontKey::PageUp => {
                self.block = self.block.saturating_sub(1);
            }
            FontKey::PageDown => {
                self.block = (self.block + 1).min(BLOCKS.len() - 1);
            }
            FontKey::Home => {
                self.block = 0;
            }
            FontKey::End => {
                self.block = BLOCKS.len() - 1;
            }
            FontKey::ToggleView => {
                self.view = FontView::FontList;
            }
        }
    }

    fn apply_list_key(&mut self, key: FontKey) {
        match key {
            FontKey::Up => {
                if self.selected_font > 0 {
                    self.selected_font -= 1;
                    self.load_selected_font();
                }
            }
            FontKey::Down => {
                if !self.fonts.is_empty() && self.selected_font + 1 < self.fonts.len() {
                    self.selected_font += 1;
                    self.load_selected_font();
                }
            }
            FontKey::PageUp => {
                if self.selected_font > 0 {
                    self.selected_font = self.selected_font.saturating_sub(VISIBLE_ROWS);
                    self.load_selected_font();
                }
            }
            FontKey::PageDown => {
                if !self.fonts.is_empty() {
                    self.selected_font =
                        (self.selected_font + VISIBLE_ROWS).min(self.fonts.len() - 1);
                    self.load_selected_font();
                }
            }
            FontKey::Home => {
                if self.selected_font != 0 {
                    self.selected_font = 0;
                    self.load_selected_font();
                }
            }
            FontKey::End => {
                if !self.fonts.is_empty() {
                    self.selected_font = self.fonts.len() - 1;
                    self.load_selected_font();
                }
            }
            // Left/Right do nothing in the list view.
            FontKey::Left | FontKey::Right => {}
            FontKey::ToggleView => {
                self.view = FontView::Charmap;
            }
        }
    }

    /// Exactly the strings the render draws (title, header,
    /// status, footer; list rows in the list view). The
    /// charmap glyph cells are rasterized glyphs, not text,
    /// so they are not listed here.
    pub fn visible_text(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.view {
            FontView::Charmap => {
                out.push("Characters".to_string());
                let (name, range) = self.block_header();
                out.push(name);
                out.push(range);
                out.push(self.status_line());
            }
            FontView::FontList => {
                out.push("Fonts".to_string());
                out.push(self.info_line());
                let top = self.list_top();
                for row in 0..VISIBLE_ROWS {
                    let Some(info) = self.fonts.get(top + row) else {
                        break;
                    };
                    out.push(info.family.clone());
                    out.push(info.path.display().to_string());
                }
                if !self.status.is_empty() {
                    out.push(self.status.clone());
                }
            }
        }
        if let Some(e) = &self.font_error {
            out.push(e.clone());
        }
        out.push(self.footer_line());
        out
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

/// Rasterize one glyph and blit it centred on (`cx`, `cy`).
/// A glyph the font lacks draws nothing — the cell stays
/// empty, never an invented glyph.
fn draw_glyph(
    frame: &mut Frame,
    font: &fontdue::Font,
    c: char,
    px: f32,
    cx: i32,
    cy: i32,
    colour: u32,
) {
    if !glyph_present(font, c) {
        return;
    }
    let (m, cov) = font.rasterize(c, px);
    if m.width == 0 || m.height == 0 {
        return;
    }
    // Centre the ink bitmap on the cell centre.
    let ox = cx - (m.width as i32) / 2;
    let oy = cy - (m.height as i32) / 2;
    for row in 0..m.height {
        for col in 0..m.width {
            let coverage = cov[row * m.width + col];
            if coverage == 0 {
                continue;
            }
            let px_x = ox + col as i32;
            let px_y = oy + row as i32;
            if px_x < 0 || px_y < 0 || px_x >= frame.width as i32 || px_y >= frame.height as i32 {
                continue;
            }
            let idx = (px_y * frame.width as i32 + px_x) as usize;
            frame.pixels[idx] = blend(frame.pixels[idx], colour, coverage);
        }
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

pub fn render(viewer: &FontViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &FontViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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

    match viewer.view {
        FontView::Charmap => render_charmap(viewer, font, &mut frame, text, muted, field, accent),
        FontView::FontList => render_list(viewer, font, &mut frame, text, muted, field, accent),
    }

    // Status line above the footer: the selected codepoint in
    // the charmap view, the load info in the list view.
    let status = match viewer.view {
        FontView::Charmap => viewer.status_line(),
        FontView::FontList => viewer.status.clone(),
    };
    if !status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &status,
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

fn render_charmap(
    viewer: &FontViewer,
    font: &fontdue::Font,
    frame: &mut Frame,
    text: u32,
    muted: u32,
    field: u32,
    accent: u32,
) {
    draw_text(
        frame,
        font,
        "Characters",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Block name (left) + codepoint range (right).
    let (name, range) = viewer.block_header();
    draw_text(frame, font, &name, 20.0, CONTENT_X as i32, HEADER_Y, muted);
    draw_text(
        frame,
        font,
        &range,
        20.0,
        right_x(font, &range, 20.0, (frame.width - CONTENT_X) as i32),
        HEADER_Y,
        muted,
    );

    // The font the grid is drawn from; fall back to the UI font
    // when no font loaded (the grid is then the UI font's own).
    let grid_font = viewer.font.as_ref().unwrap_or(font);
    let base = BLOCKS[viewer.block].1;
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let idx = row * GRID_COLS + col;
            let x0 = CONTENT_X + col as u32 * CELL_W;
            let y0 = LIST_Y0 + row as u32 * CELL_H;
            let y1 = y0 + CELL_H;
            if idx == viewer.cell {
                fill_rect(frame, CONTENT_X, y0, frame.width - CONTENT_X, y1, field);
                // Accent tick at the left edge of the selected cell.
                fill_rect(frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
            }
            let Some(c) = char::from_u32(base + idx as u32) else {
                continue;
            };
            let cx = (x0 + CELL_W / 2) as i32;
            let cy = (y0 + CELL_H / 2) as i32;
            let colour = if idx == viewer.cell { accent } else { text };
            draw_glyph(frame, grid_font, c, GLYPH_PX, cx, cy, colour);
        }
    }
}

fn render_list(
    viewer: &FontViewer,
    font: &fontdue::Font,
    frame: &mut Frame,
    text: u32,
    muted: u32,
    field: u32,
    accent: u32,
) {
    draw_text(frame, font, "Fonts", 28.0, CONTENT_X as i32, TITLE_Y, text);

    // Info line, right-aligned.
    let info = viewer.info_line();
    draw_text(
        frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (frame.width - CONTENT_X) as i32),
        INFO_Y,
        if viewer.load_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Column header.
    draw_text(frame, font, "FAMILY", 18.0, COL_FAMILY, HEADER_Y, muted);
    draw_text(frame, font, "PATH", 18.0, COL_PATH, HEADER_Y, muted);

    // Font rows.
    let top = viewer.list_top();
    for row in 0..VISIBLE_ROWS {
        let idx = top + row;
        let Some(info) = viewer.fonts.get(idx) else {
            break;
        };
        let y0 = LIST_Y0 + row as u32 * ROW_H;
        let y1 = y0 + ROW_H;
        if idx == viewer.selected_font {
            fill_rect(frame, CONTENT_X, y0, frame.width - CONTENT_X, y1, field);
            // Accent tick at the left edge of the selected row.
            fill_rect(frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
        }
        let baseline = (y0 + 19) as i32;
        let row_colour = if idx == viewer.selected_font {
            accent
        } else {
            text
        };
        let family = truncate_end(font, &info.family, 18.0, (COL_PATH - COL_FAMILY - 8) as f32);
        draw_text(frame, font, &family, 18.0, COL_FAMILY, baseline, row_colour);
        let path = truncate_end(
            font,
            &info.path.display().to_string(),
            18.0,
            (1256 - COL_PATH) as f32,
        );
        draw_text(frame, font, &path, 18.0, COL_PATH, baseline, text);
    }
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

    /// The directory holding DejaVu Sans on this machine.
    fn dejavu_dir() -> PathBuf {
        default_font_path()
            .parent()
            .expect("default font has a parent")
            .to_path_buf()
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracfont-gui-test-{}-{}-{}",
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

    #[test]
    fn glyph_present_true_for_a() {
        let font = test_font();
        assert!(glyph_present(&font, 'A'));
    }

    #[test]
    fn glyph_present_false_for_unassigned_u0378() {
        // Empirically verified on this machine (fontdue 0.9.5):
        // U+0378 is unassigned, DejaVu Sans has no glyph for it
        // (has_glyph false), yet rasterize returns the .notdef
        // fallback box with non-empty coverage — so coverage
        // alone would wrongly report it present.
        let font = test_font();
        assert!(!font.has_glyph('\u{378}'));
        let (_, cov) = font.rasterize('\u{378}', GLYPH_PX);
        assert!(
            cov.iter().any(|&v| v > 0),
            "rasterize must return the .notdef box here"
        );
        assert!(!glyph_present(&font, '\u{378}'));
    }

    #[test]
    fn glyph_present_false_for_private_use_u_e000() {
        let font = test_font();
        assert!(!font.has_glyph('\u{E000}'));
        assert!(!glyph_present(&font, '\u{E000}'));
    }

    #[test]
    fn glyph_present_space_has_no_ink() {
        // Space is in the cmap but draws nothing: the combined
        // rule reports it absent, so it renders as an empty
        // cell — which is what a space looks like.
        let font = test_font();
        assert!(font.has_glyph(' '));
        assert!(!glyph_present(&font, ' '));
    }

    #[test]
    fn blocks_have_12_entries_in_order() {
        assert_eq!(BLOCKS.len(), 12);
        let expected: &[(&str, u32)] = &[
            ("Basic Latin", 0x0000),
            ("Latin-1 Supplement", 0x0080),
            ("Latin Extended-A", 0x0100),
            ("General Punctuation", 0x2000),
            ("Currency Symbols", 0x20A0),
            ("Arrows", 0x2190),
            ("Mathematical Operators", 0x2200),
            ("Box Drawing", 0x2500),
            ("Block Elements", 0x2580),
            ("Geometric Shapes", 0x25A0),
            ("Miscellaneous Symbols", 0x2600),
            ("Dingbats", 0x2700),
        ];
        assert_eq!(BLOCKS, expected);
    }

    #[test]
    fn list_fonts_finds_dejavu_sans() {
        let fonts = list_fonts(&dejavu_dir());
        assert!(fonts.len() >= 2, "expected >= 2 fonts, got {}", fonts.len());
        assert!(fonts.iter().any(|f| f.family == "DejaVuSans"));
        // Sorted by path, deterministic.
        let mut paths: Vec<&PathBuf> = fonts.iter().map(|f| &f.path).collect();
        paths.sort();
        assert_eq!(paths, fonts.iter().map(|f| &f.path).collect::<Vec<_>>());
    }

    #[test]
    fn family_is_the_file_stem_and_scan_is_one_dir() {
        let dir = tempfile_dir("scan");
        fs::write(dir.join("My Font.OTF"), b"not a real font").unwrap();
        fs::write(dir.join("lower.ttf"), b"not a real font").unwrap();
        fs::write(dir.join("notes.txt"), b"ignored").unwrap();
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Nested.ttf"), b"ignored: non-recursive").unwrap();
        let fonts = list_fonts(&dir);
        assert_eq!(fonts.len(), 2);
        // Sorted by path: "My Font.OTF" < "lower.ttf".
        assert_eq!(fonts[0].family, "My Font");
        assert_eq!(fonts[1].family, "lower");
        assert!(fonts[0].path.ends_with("My Font.OTF"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_dir_is_an_empty_list_not_a_crash() {
        assert!(list_fonts(Path::new("/nonexistent-dracfont-gui-dir")).is_empty());
    }

    #[test]
    fn keys_move_and_clamp_in_the_grid() {
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        assert_eq!(v.selected_codepoint(), 0x0000);
        // 'A' is cell 0x41: Right × 1 + Down × 4 from cell 0.
        v.apply_key(FontKey::Right);
        assert_eq!(v.cell, 1);
        for _ in 0..4 {
            v.apply_key(FontKey::Down);
        }
        assert_eq!(v.cell, 0x41);
        assert_eq!(v.selected_codepoint(), 0x0041);
        assert_eq!(v.selected_char(), Some('A'));
        assert_eq!(v.status_line(), "U+0041 A");
        // Left at column 0 clamps; Up at row 0 clamps.
        for _ in 0..2 {
            v.apply_key(FontKey::Left);
        }
        assert_eq!(v.cell, 0x40);
        v.apply_key(FontKey::Left);
        assert_eq!(v.cell, 0x40);
        for _ in 0..5 {
            v.apply_key(FontKey::Up);
        }
        assert_eq!(v.cell, 0x00);
        // Right at the last column of a row does not wrap.
        v.cell = 0x0F;
        v.apply_key(FontKey::Right);
        assert_eq!(v.cell, 0x0F);
        // Down at the last row clamps.
        v.cell = 0xF0;
        v.apply_key(FontKey::Down);
        assert_eq!(v.cell, 0xF0);
    }

    #[test]
    fn page_home_end_keys_change_block_and_clamp() {
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        v.apply_key(FontKey::PageDown);
        assert_eq!(v.block, 1);
        assert_eq!(v.block_header().0, "Latin-1 Supplement");
        assert_eq!(v.block_header().1, "U+0080–U+017F");
        v.apply_key(FontKey::End);
        assert_eq!(v.block, 11);
        assert_eq!(v.block_header().0, "Dingbats");
        v.apply_key(FontKey::PageDown);
        assert_eq!(v.block, 11);
        v.apply_key(FontKey::Home);
        assert_eq!(v.block, 0);
        assert_eq!(v.block_header().0, "Basic Latin");
        v.apply_key(FontKey::PageUp);
        assert_eq!(v.block, 0);
        // The cell survives a block change.
        v.cell = 0x41;
        v.apply_key(FontKey::PageDown);
        assert_eq!(v.selected_codepoint(), 0x00C1);
        assert_eq!(v.selected_char(), Some('Á'));
    }

    #[test]
    fn tab_toggles_the_view() {
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        assert_eq!(v.view, FontView::Charmap);
        v.apply_key(FontKey::ToggleView);
        assert_eq!(v.view, FontView::FontList);
        v.apply_key(FontKey::ToggleView);
        assert_eq!(v.view, FontView::Charmap);
    }

    #[test]
    fn list_view_keys_move_font_selection_and_reload() {
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        assert!(v.font_count() >= 2);
        v.apply_key(FontKey::ToggleView);
        let first = v.selected_font_info().unwrap().family.clone();
        assert!(v.font.is_some(), "first font must load");
        v.apply_key(FontKey::Down);
        assert_eq!(v.selected_font, 1);
        assert!(v.font.is_some(), "second font must load");
        let second = v.selected_font_info().unwrap().family.clone();
        assert_ne!(first, second);
        v.apply_key(FontKey::Home);
        assert_eq!(v.selected_font, 0);
        assert_eq!(v.selected_font_info().unwrap().family, first);
        v.apply_key(FontKey::End);
        assert_eq!(v.selected_font, v.font_count() - 1);
        v.apply_key(FontKey::Down);
        assert_eq!(v.selected_font, v.font_count() - 1);
        v.apply_key(FontKey::Up);
        assert_eq!(v.selected_font, v.font_count() - 2);
        // Left/Right are no-ops in the list view.
        v.apply_key(FontKey::Left);
        assert_eq!(v.selected_font, v.font_count() - 2);
        v.apply_key(FontKey::Right);
        assert_eq!(v.selected_font, v.font_count() - 2);
    }

    #[test]
    fn render_draws_charmap_grid_and_selected_cell() {
        let font = test_font();
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        // Select DejaVuSans + cell 'A'.
        let idx = v
            .fonts
            .iter()
            .position(|f| f.family == "DejaVuSans")
            .expect("DejaVuSans in fixture dir");
        v.select_font(idx);
        v.cell = 0x41;
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        // Ember bar.
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        // Title + block header.
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 400, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 1256, 116) > 0);
        // The grid is drawn: many glyph pixels in the grid area.
        let grid_y1 = LIST_Y0 + GRID_ROWS as u32 * CELL_H;
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, grid_y1) > 5000);
        // Selected cell (row 4, col 1) is field-filled with an
        // accent tick at its left edge.
        let sel_y0 = LIST_Y0 + 4 * CELL_H;
        let sel_x0 = CONTENT_X + CELL_W;
        assert!(frame.count_in(field, sel_x0, sel_y0, sel_x0 + CELL_W, sel_y0 + CELL_H) > 1000);
        assert_eq!(frame.pixel(CONTENT_X + 2, sel_y0 + CELL_H / 2), accent);
        // The selected glyph 'A' is drawn in accent inside its cell.
        assert!(frame.count_in(accent, sel_x0 + 4, sel_y0, sel_x0 + CELL_W, sel_y0 + CELL_H) > 0);
        // U+007F (DEL, row 7 col 15) draws no ink: its cell stays empty.
        let del_x0 = CONTENT_X + 15 * CELL_W;
        let del_y0 = LIST_Y0 + 7 * CELL_H;
        assert_eq!(
            frame.count_not_in(bg, del_x0, del_y0, del_x0 + CELL_W, del_y0 + CELL_H),
            0,
            "no-ink cell U+007F must stay empty"
        );
        // Status line + footer.
        assert!(
            frame.count_not_in(bg, CONTENT_X, (FOOTER_Y - 16) as u32, 600, FOOTER_Y as u32) > 0
        );
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        assert!(v.visible_text().iter().any(|s| s == "U+0041 A"));
    }

    #[test]
    fn render_leaves_missing_glyph_cells_empty() {
        // U+2700 (Dingbats block, cell 0) is unmapped in DejaVu
        // Sans: fontdue would rasterize the .notdef box for it,
        // but the viewer must draw nothing — never an invented
        // glyph. (U+0378, the unit-test codepoint, is not in
        // any of the 12 blocks, so it cannot be a grid cell.)
        let font = test_font();
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        let idx = v
            .fonts
            .iter()
            .position(|f| f.family == "DejaVuSans")
            .expect("DejaVuSans in fixture dir");
        v.select_font(idx);
        v.apply_key(FontKey::End); // Dingbats block
        v.cell = 0x41; // selection elsewhere, so no field fill here
        assert!(!glyph_present(&font, '\u{2700}'));
        let frame = render(&v, &font);
        let bg = v.theme.palette.background.to_argb();
        let x0 = CONTENT_X; // column 0
        let y0 = LIST_Y0; // row 0
        assert_eq!(
            frame.count_not_in(bg, x0, y0, x0 + CELL_W, y0 + CELL_H),
            0,
            "missing-glyph cell must stay empty"
        );
    }

    #[test]
    fn render_draws_font_list() {
        let font = test_font();
        let mut v = FontViewer::new(theme());
        v.load_fonts(&dejavu_dir());
        v.apply_key(FontKey::ToggleView);
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 3 * ROW_H) > 0);
        assert!(frame.count_in(field, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 1000);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        let visible = v.visible_text().join("\n");
        assert!(visible.contains("DejaVuSans"));
        assert!(visible.contains("family shown is the file stem"));
    }

    #[test]
    fn footer_names_the_tab_toggle_and_the_file_stem_label() {
        let v = FontViewer::new(theme());
        assert!(v.footer_line().contains("Tab switch view"));
        assert!(v.footer_line().contains("file stem"));
    }
}
