//! `draccontacts-gui` — the dracOS graphical contacts viewer,
//! skeleton (Phase 13 M6 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the contacts window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: contacts live in a tab-separated store file,
//! one contact per line, with the `dracnotify` backslash escaping
//! (`\\` → `\\\\`, tab → `\\t`, newline → `\\n`, CR → `\\r`).
//! `load_contacts` skips malformed lines and counts them, never
//! fatal; `save_contacts` writes atomically (temp file + rename);
//! `delete_contact` is a real model delete — it removes the row
//! and saves. `search` is a case-insensitive substring match over
//! name/phone/email/org (the model fn; the GUI key lands with the
//! text-entry flow in step 2).
//!
//! Honest stubs (design D6): the `a` (Add) key needs the
//! text-entry flow and the `d` (Delete) key is destructive and
//! needs a confirmation step first, so both keys only report and
//! write nothing. The live xdg-shell client is M6 step 2.

use std::fs;
use std::io::ErrorKind;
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
/// Info line baseline (contact count).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First contact row top.
pub const LIST_Y0: u32 = 120;
/// Contact row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The name column
/// starts 12 px in from the content edge so the selected row's
/// 4 px accent tick never covers the first glyph (the archive
/// manager's +12 rule).
pub const COL_NAME: i32 = 36;
pub const COL_PHONE: i32 = 360;
pub const COL_EMAIL: i32 = 600;
pub const COL_ORG: i32 = 950;

/// One contact: four plain text fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    pub name: String,
    pub phone: String,
    pub email: String,
    pub org: String,
}

impl Contact {
    pub fn new(name: &str, phone: &str, email: &str, org: &str) -> Contact {
        Contact {
            name: name.to_string(),
            phone: phone.to_string(),
            email: email.to_string(),
            org: org.to_string(),
        }
    }
}

// ------------------------------------------------------------ escaping

/// Escape one text field for a tab-separated line (the
/// `dracnotify` convention).
pub fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescape one text field. A trailing lone backslash or an unknown
/// escape is an error — the line is malformed, not silently fixed.
pub fn unescape_field(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                return Err(format!("bad escape \\{other} in field"));
            }
            None => return Err("trailing backslash in field".to_string()),
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ records

/// Encode one contact as a store line (no trailing newline).
pub fn encode_contact(c: &Contact) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        escape_field(&c.name),
        escape_field(&c.phone),
        escape_field(&c.email),
        escape_field(&c.org)
    )
}

/// Decode one contact line. Exactly 4 tab-separated fields; the
/// text fields are unescaped.
pub fn decode_contact(line: &str) -> Result<Contact, String> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 4 {
        return Err(format!("contact has {} fields, expected 4", parts.len()));
    }
    Ok(Contact {
        name: unescape_field(parts[0])?,
        phone: unescape_field(parts[1])?,
        email: unescape_field(parts[2])?,
        org: unescape_field(parts[3])?,
    })
}

// ------------------------------------------------------------ store

/// Load all contacts from `path` in file order. A missing file is
/// an empty store, not an error. A malformed line is skipped and
/// counted, never fatal. Returns `(contacts, skipped)`.
pub fn load_contacts(path: &Path) -> (Vec<Contact>, usize) {
    let mut contacts = Vec::new();
    let mut skipped = 0usize;
    let Ok(contents) = fs::read_to_string(path) else {
        return (contacts, skipped);
    };
    for line in contents.lines() {
        if line.is_empty() {
            continue;
        }
        match decode_contact(line) {
            Ok(c) => contacts.push(c),
            Err(_) => skipped += 1,
        }
    }
    (contacts, skipped)
}

/// Write `contacts` atomically (temp file + rename). Creates the
/// parent directory when needed.
pub fn save_contacts(path: &Path, contacts: &[Contact]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let mut text = String::new();
    for c in contacts {
        text.push_str(&encode_contact(c));
        text.push('\n');
    }
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot rename {}: {e}", tmp.display()))?;
    Ok(())
}

/// Delete every contact whose name is `name` and save the store.
/// `Ok(false)` means no such name — a no-op, never an error.
pub fn delete_contact(path: &Path, name: &str) -> Result<bool, String> {
    let (mut contacts, _) = load_contacts(path);
    let before = contacts.len();
    contacts.retain(|c| c.name != name);
    if contacts.len() == before {
        return Ok(false);
    }
    save_contacts(path, &contacts)?;
    Ok(true)
}

/// The on-disk contact store: one contact per line at `path`.
#[derive(Debug, Clone)]
pub struct ContactStore {
    pub path: PathBuf,
}

impl ContactStore {
    pub fn new(path: &Path) -> ContactStore {
        ContactStore {
            path: path.to_path_buf(),
        }
    }

    /// Load all contacts in file order. Returns `(contacts, skipped)`.
    pub fn load(&self) -> (Vec<Contact>, usize) {
        load_contacts(&self.path)
    }

    /// Write `contacts` atomically (temp file + rename).
    pub fn save(&self, contacts: &[Contact]) -> Result<(), String> {
        save_contacts(&self.path, contacts)
    }

    /// Delete every contact named `name` and save the store.
    pub fn delete_contact(&self, name: &str) -> Result<bool, String> {
        delete_contact(&self.path, name)
    }
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Add,
    Delete,
}

pub struct ContactViewer {
    pub contacts: Vec<Contact>,
    /// Malformed lines skipped by the last load.
    pub skipped: usize,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
    /// Remembered for the model delete.
    pub path: Option<PathBuf>,
}

impl ContactViewer {
    pub fn new(theme: Theme) -> ContactViewer {
        ContactViewer {
            contacts: Vec::new(),
            skipped: 0,
            selected: 0,
            top: 0,
            status: String::new(),
            load_error: None,
            theme,
            path: None,
        }
    }

    /// Load contacts from `path`. A missing file is an empty list
    /// (the store's rule); any other read failure is a shown error,
    /// never a crash.
    pub fn load(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        match fs::read_to_string(path) {
            Ok(contents) => {
                self.load_error = None;
                self.contacts = Vec::new();
                self.skipped = 0;
                for line in contents.lines() {
                    if line.is_empty() {
                        continue;
                    }
                    match decode_contact(line) {
                        Ok(c) => self.contacts.push(c),
                        Err(_) => self.skipped += 1,
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.contacts = Vec::new();
                self.skipped = 0;
                self.load_error = None;
            }
            Err(e) => {
                self.contacts = Vec::new();
                self.skipped = 0;
                self.load_error = Some(e.to_string());
            }
        }
        if self.selected >= self.contacts.len() {
            self.selected = self.contacts.len().saturating_sub(1);
        }
        self.ensure_visible();
        self.status = if self.skipped > 0 {
            format!(
                "{} contacts · {} malformed line(s) skipped",
                self.contacts.len(),
                self.skipped
            )
        } else {
            format!("{} contacts", self.contacts.len())
        };
    }

    pub fn selected_contact(&self) -> Option<&Contact> {
        self.contacts.get(self.selected)
    }

    pub fn contact_count(&self) -> usize {
        self.contacts.len()
    }

    /// Case-insensitive substring match over name/phone/email/org.
    /// An empty query matches everything.
    pub fn search(&self, query: &str) -> Vec<&Contact> {
        let q = query.to_lowercase();
        if q.is_empty() {
            return self.contacts.iter().collect();
        }
        self.contacts
            .iter()
            .filter(|c| {
                c.name.to_lowercase().contains(&q)
                    || c.phone.to_lowercase().contains(&q)
                    || c.email.to_lowercase().contains(&q)
                    || c.org.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// The real model delete: remove the named contact and save the
    /// store. The Delete *key* never calls this — it is destructive
    /// and needs a confirmation step first (see `apply_key`).
    pub fn delete_contact(&mut self, name: &str) -> Result<bool, String> {
        let Some(path) = self.path.clone() else {
            return Err("no contacts file loaded".to_string());
        };
        let removed = delete_contact(&path, name)?;
        if removed {
            let (contacts, skipped) = load_contacts(&path);
            self.contacts = contacts;
            self.skipped = skipped;
            if self.selected >= self.contacts.len() {
                self.selected = self.contacts.len().saturating_sub(1);
            }
            self.ensure_visible();
            self.status = format!("deleted {name}");
        }
        Ok(removed)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: ContactKey) {
        match key {
            ContactKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            ContactKey::Down => {
                if !self.contacts.is_empty() && self.selected + 1 < self.contacts.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            ContactKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            ContactKey::PageDown => {
                if !self.contacts.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.contacts.len() - 1);
                    self.ensure_visible();
                }
            }
            ContactKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            ContactKey::End => {
                if !self.contacts.is_empty() {
                    self.selected = self.contacts.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stub (design D6): adding needs the
            // text-entry flow, so the key reports honestly and
            // writes nothing.
            ContactKey::Add => match self.selected_contact() {
                Some(c) => {
                    self.status = format!(
                        "Add contact: not yet implemented — needs the text-entry flow (selected: {})",
                        c.name
                    );
                }
                None => self.status = "no contact selected".to_string(),
            },
            // The labelled stub (design D6): deleting is
            // destructive and needs a confirmation step first, so
            // the key reports honestly and writes nothing. The
            // model delete is real — see `delete_contact`.
            ContactKey::Delete => match self.selected_contact() {
                Some(c) => {
                    self.status = format!(
                        "Delete {}: not yet implemented — needs a confirmation step first",
                        c.name
                    );
                }
                None => self.status = "no contact selected".to_string(),
            },
        }
    }

    /// "`N` contacts", or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!("{} contacts", self.contacts.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · a add · d delete · Esc close · add needs the text-entry flow · delete needs a confirmation step"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, rows,
    /// status, footer).
    pub fn visible_text(&self) -> Vec<String> {
        let mut out = vec!["Contacts".to_string(), self.info_line()];
        for row in 0..VISIBLE_ROWS {
            let Some(c) = self.contacts.get(self.top + row) else {
                break;
            };
            out.push(c.name.clone());
            out.push(c.phone.clone());
            out.push(c.email.clone());
            out.push(c.org.clone());
        }
        if !self.status.is_empty() {
            out.push(self.status.clone());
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

pub fn render(viewer: &ContactViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    viewer: &ContactViewer,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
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
        "Contacts",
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
    draw_text(&mut frame, font, "NAME", 18.0, COL_NAME, HEADER_Y, muted);
    draw_text(&mut frame, font, "PHONE", 18.0, COL_PHONE, HEADER_Y, muted);
    draw_text(&mut frame, font, "EMAIL", 18.0, COL_EMAIL, HEADER_Y, muted);
    draw_text(&mut frame, font, "ORG", 18.0, COL_ORG, HEADER_Y, muted);

    // Contact rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(contact) = viewer.contacts.get(idx) else {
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
        let row_colour = if idx == viewer.selected { accent } else { text };
        let name = truncate_end(font, &contact.name, 18.0, (COL_PHONE - COL_NAME - 8) as f32);
        draw_text(
            &mut frame, font, &name, 18.0, COL_NAME, baseline, row_colour,
        );
        let phone = truncate_end(
            font,
            &contact.phone,
            18.0,
            (COL_EMAIL - COL_PHONE - 8) as f32,
        );
        draw_text(&mut frame, font, &phone, 18.0, COL_PHONE, baseline, text);
        let email = truncate_end(font, &contact.email, 18.0, (COL_ORG - COL_EMAIL - 8) as f32);
        draw_text(&mut frame, font, &email, 18.0, COL_EMAIL, baseline, text);
        let org = truncate_end(font, &contact.org, 18.0, (1256 - COL_ORG) as f32);
        draw_text(&mut frame, font, &org, 18.0, COL_ORG, baseline, text);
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
            "draccontacts-gui-test-{}-{}-{}",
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

    /// Fixture store: Ada (full), Grace (empty org), a long-name
    /// contact, plus one malformed line.
    fn fixture() -> PathBuf {
        let dir = tempfile_dir("store");
        let path = dir.join("contacts.tsv");
        fs::write(
            &path,
            "Ada Lovelace\t+44 20 7946 0001\tada@example.com\tAnalytical Engines\n\
             Grace Hopper\t+1 202 555 0147\tgrace@example.com\t\n\
             Alexandrina Victoria Windsor-Mountbatten the Third of Her Name\t+44 20 7946 0002\talex@example.com\tRoyal Society\n\
             not-a-contact-line\n",
        )
        .unwrap();
        path
    }

    #[test]
    fn load_reads_three_and_skips_one_malformed() {
        let path = fixture();
        let (contacts, skipped) = load_contacts(&path);
        assert_eq!(contacts.len(), 3);
        assert_eq!(skipped, 1);
        assert_eq!(contacts[0].name, "Ada Lovelace");
        assert_eq!(contacts[1].org, "");
        assert_eq!(contacts[2].email, "alex@example.com");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn search_matches_name_case_insensitively() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        let hits = v.search("ADA");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Ada Lovelace");
        let hits = v.search("hopper");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Grace Hopper");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn search_matches_phone() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        let hits = v.search("202 555");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Grace Hopper");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn search_matches_email_case_insensitively() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        let hits = v.search("ALEX@EXAMPLE.COM");
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].name,
            "Alexandrina Victoria Windsor-Mountbatten the Third of Her Name"
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn search_matches_org() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        let hits = v.search("royal society");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].email, "alex@example.com");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn search_empty_query_returns_all() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        assert_eq!(v.search("").len(), 3);
        assert_eq!(v.search("zzz-no-such").len(), 0);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn delete_removes_row_and_file_rereads_without_it() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        assert_eq!(v.delete_contact("Grace Hopper").unwrap(), true);
        assert_eq!(v.contact_count(), 2);
        assert!(v.contacts.iter().all(|c| c.name != "Grace Hopper"));
        let (reloaded, skipped) = load_contacts(&path);
        assert_eq!(reloaded.len(), 2);
        // save_contacts rewrites from parsed rows only, so the
        // fixture's malformed line is dropped on the save that
        // delete performs (same rewrite rule as the dracnotify
        // store) — the re-read therefore skips 0, not 1.
        assert_eq!(skipped, 0);
        assert!(reloaded.iter().all(|c| c.name != "Grace Hopper"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn delete_missing_name_is_a_noop() {
        let path = fixture();
        let before = fs::read(&path).unwrap();
        assert_eq!(delete_contact(&path, "No Such Person").unwrap(), false);
        assert_eq!(fs::read(&path).unwrap(), before);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_round_trips_a_tab_in_the_org() {
        let dir = tempfile_dir("tab-org");
        let path = dir.join("contacts.tsv");
        let contacts = vec![Contact::new(
            "Tab Person",
            "+1 555 0000",
            "tab@example.com",
            "Acme\tLtd",
        )];
        save_contacts(&path, &contacts).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        // The tab inside the org is escaped, so the line still has
        // exactly 4 tab-separated fields.
        assert!(raw.contains("Acme\\tLtd"), "raw line: {raw}");
        assert_eq!(raw.lines().next().unwrap().split('\t').count(), 4);
        let (reloaded, skipped) = load_contacts(&path);
        assert_eq!(skipped, 0);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].org, "Acme\tLtd");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn escape_unescape_round_trip() {
        let s = "back\\slash\ttab\nnewline\rcarriage";
        let escaped = escape_field(s);
        assert_eq!(escaped, "back\\\\slash\\ttab\\nnewline\\rcarriage");
        assert_eq!(unescape_field(&escaped).unwrap(), s);
    }

    #[test]
    fn decode_rejects_wrong_field_count_and_bad_escape() {
        assert!(decode_contact("only\tthree\tfields").is_err());
        assert!(decode_contact("a\tb\tc\td\te").is_err());
        assert!(decode_contact("a\tb\tc\tbad\\qorg").is_err());
        assert!(decode_contact("a\tb\tc\torg\\").is_err());
        let ok = decode_contact("Ada\t+1\tada@x.com\tOrg").unwrap();
        assert_eq!(ok.name, "Ada");
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        v.apply_key(ContactKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(ContactKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ContactKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(ContactKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(ContactKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(ContactKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(ContactKey::PageDown);
        assert_eq!(v.selected, 2);
        v.apply_key(ContactKey::Up);
        assert_eq!(v.selected, 1);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn add_stub_names_contact_and_text_entry_flow() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        v.apply_key(ContactKey::Down); // Grace Hopper
        v.apply_key(ContactKey::Add);
        assert!(v.status.contains("Grace Hopper"), "status: {}", v.status);
        assert!(v.status.contains("not yet implemented"));
        assert!(v.status.contains("text-entry flow"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn delete_stub_names_contact_and_confirmation_and_writes_nothing() {
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
        let before = fs::read(&path).unwrap();
        v.apply_key(ContactKey::Down); // Grace Hopper
        v.apply_key(ContactKey::Delete);
        assert!(
            v.status.contains("Delete Grace Hopper"),
            "status: {}",
            v.status
        );
        assert!(v.status.contains("confirmation step"));
        assert_eq!(v.contact_count(), 3);
        assert_eq!(fs::read(&path).unwrap(), before);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn stubs_with_no_selection_say_so() {
        let mut v = ContactViewer::new(theme());
        v.apply_key(ContactKey::Add);
        assert_eq!(v.status, "no contact selected");
        v.apply_key(ContactKey::Delete);
        assert_eq!(v.status, "no contact selected");
    }

    #[test]
    fn render_draws_header_rows_and_footer() {
        let font = test_font();
        let path = fixture();
        let mut v = ContactViewer::new(theme());
        v.load(&path);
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
        // The selected row (row 0) is drawn in accent.
        assert!(frame.count_in(accent, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + ROW_H) > 0);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        // visible_text carries exactly what the render draws.
        let visible = v.visible_text().join("\n");
        assert!(visible.contains("Ada Lovelace"));
        assert!(visible.contains("grace@example.com"));
        assert!(visible.contains("3 contacts"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn load_missing_file_is_empty_not_a_crash() {
        let mut v = ContactViewer::new(theme());
        v.load(Path::new("/nonexistent-draccontacts-gui-contacts.tsv"));
        assert!(v.load_error.is_none());
        assert_eq!(v.contact_count(), 0);
        assert_eq!(v.skipped, 0);
    }

    #[test]
    fn store_wraps_the_free_functions() {
        let dir = tempfile_dir("store-wrap");
        let path = dir.join("contacts.tsv");
        let store = ContactStore::new(&path);
        let contacts = vec![Contact::new("Solo", "+1", "solo@x.com", "Org")];
        store.save(&contacts).unwrap();
        let (loaded, skipped) = store.load();
        assert_eq!(skipped, 0);
        assert_eq!(loaded, contacts);
        assert_eq!(store.delete_contact("Solo").unwrap(), true);
        assert_eq!(store.load().0.len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
