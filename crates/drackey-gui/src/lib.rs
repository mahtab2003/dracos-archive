//! `drackey-gui` — the dracOS graphical keychain, skeleton
//! (Phase 13 M5 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the keychain window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: entries come from a decrypted `drackey`
//! vault (`read_vault_at` + `decrypt_vault` + `parse_entries`).
//! The GUI is a new view on that model, not a new store.
//!
//! Security rule (design §8): the render NEVER draws a secret
//! value — rows show the entry name + "••••••" only.
//! `visible_text()` returns exactly the strings the render
//! draws, so the no-value rule is unit-testable. A wrong key
//! or a corrupt vault leaves the viewer locked with a shown
//! error, never showing entries.
//!
//! Deliberate omissions (design §8): add/delete are
//! honestly-labelled stubs until the write path + unlock flow
//! (D6) are proven. The live xdg-shell client is M5 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use drackey::{decrypt_vault, parse_entries, read_vault_at, Entry};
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
/// Info line baseline (entry counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First entry row top.
pub const LIST_Y0: u32 = 120;
/// Entry row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The entry
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_ENTRY: i32 = 36;
pub const COL_VALUE: i32 = 460;

/// The mask drawn in place of every secret value. Six bullets,
/// never the value, never its length.
pub const VALUE_MASK: &str = "••••••";

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Refresh,
    Add,
    Delete,
}

pub struct KeychainViewer {
    pub entries: Vec<Entry>,
    /// True until a vault is successfully unlocked.
    pub locked: bool,
    pub path: Option<PathBuf>,
    /// The key that unlocked the vault (kept for Refresh).
    /// Zeroed on lock; never rendered, never logged.
    key: Option<[u8; 32]>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    /// Set when unlock/load failed (wrong key, corrupt vault,
    /// missing file). Shown on screen, never a crash.
    pub load_error: Option<String>,
    pub theme: Theme,
}

impl KeychainViewer {
    pub fn new(theme: Theme) -> KeychainViewer {
        KeychainViewer {
            entries: Vec::new(),
            locked: true,
            path: None,
            key: None,
            selected: 0,
            top: 0,
            status: String::new(),
            load_error: None,
            theme,
        }
    }

    /// A viewer that has never seen a vault: locked, no error.
    pub fn locked_viewer(theme: Theme, path: &Path) -> KeychainViewer {
        let mut v = KeychainViewer::new(theme);
        v.path = Some(path.to_path_buf());
        v.status = "vault locked — unlock to list entries".to_string();
        v
    }

    /// Unlock the vault at `path` with `key`: read the bytes,
    /// decrypt, parse the entries. Any failure leaves the viewer
    /// locked with a shown error and no entries.
    pub fn unlock(&mut self, path: &Path, key: &[u8; 32]) {
        self.path = Some(path.to_path_buf());
        match read_vault_at(path) {
            Ok(Some(bytes)) => match decrypt_vault(key, &bytes) {
                Ok(plain) => match parse_entries(&plain) {
                    Ok(entries) => {
                        self.entries = entries;
                        self.locked = false;
                        self.key = Some(*key);
                        self.load_error = None;
                        self.selected = 0;
                        self.top = 0;
                        self.status = format!("{} entries", self.entries.len());
                    }
                    Err(e) => self.fail_unlock(format!("vault entries unreadable: {e}")),
                },
                Err(e) => self.fail_unlock(e),
            },
            Ok(None) => self.fail_unlock("no vault at this path".to_string()),
            Err(e) => self.fail_unlock(e),
        }
    }

    fn fail_unlock(&mut self, e: String) {
        self.entries = Vec::new();
        self.locked = true;
        self.key = None;
        self.load_error = Some(e.clone());
        self.status = "unlock failed".to_string();
        self.selected = 0;
        self.top = 0;
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: KeychainKey) {
        match key {
            KeychainKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            KeychainKey::Down => {
                if !self.entries.is_empty() && self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            KeychainKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            KeychainKey::PageDown => {
                if !self.entries.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.entries.len() - 1);
                    self.ensure_visible();
                }
            }
            KeychainKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            KeychainKey::End => {
                if !self.entries.is_empty() {
                    self.selected = self.entries.len() - 1;
                    self.ensure_visible();
                }
            }
            KeychainKey::Refresh => {
                // Re-read the vault with the same key.
                if self.locked {
                    self.status = "vault locked — unlock to list entries".to_string();
                } else if let (Some(path), Some(k)) = (self.path.clone(), self.key) {
                    self.unlock(&path, &k);
                    if !self.locked {
                        self.status = format!("refreshed · {} entries", self.entries.len());
                    }
                }
            }
            // The labelled stubs (design D6): the write path +
            // unlock flow are not proven yet, so the keys report
            // honestly and write nothing.
            KeychainKey::Add => {
                self.status =
                    "Add entry: not yet implemented — needs the unlock flow + vault write path"
                        .to_string();
            }
            KeychainKey::Delete => match self.selected_entry() {
                Some(entry) => {
                    self.status = format!(
                        "Delete {}: not yet implemented — needs the unlock flow + vault write path",
                        entry.name
                    );
                }
                None => self.status = "no entry selected".to_string(),
            },
        }
    }

    /// "`N` entries", the locked note, or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        if self.locked {
            return "vault locked — unlock to list entries".to_string();
        }
        format!("{} entries", self.entries.len())
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · r refresh · a add · d delete · Esc close · add/delete: not yet implemented (needs the unlock flow + vault write path)"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, rows,
    /// status, footer). The no-secret-value rule is tested
    /// against this: no entry value may appear here.
    pub fn visible_text(&self) -> Vec<String> {
        let mut out = vec!["Keychain".to_string(), self.info_line()];
        for row in 0..VISIBLE_ROWS {
            let Some(entry) = self.entries.get(self.top + row) else {
                break;
            };
            out.push(entry.name.clone());
            out.push(VALUE_MASK.to_string());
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

pub fn render(viewer: &KeychainViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    viewer: &KeychainViewer,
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
        "Keychain",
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
        if viewer.load_error.is_some() || viewer.locked {
            accent
        } else {
            muted
        },
    );

    // Column header (only when unlocked — a locked vault has no rows).
    if !viewer.locked {
        draw_text(&mut frame, font, "ENTRY", 18.0, COL_ENTRY, HEADER_Y, muted);
        draw_text(&mut frame, font, "VALUE", 18.0, COL_VALUE, HEADER_Y, muted);
    }

    // Entry rows: name + the mask, never the value.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(entry) = viewer.entries.get(idx) else {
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
        let name = truncate_end(font, &entry.name, 18.0, (COL_VALUE - COL_ENTRY - 8) as f32);
        draw_text(
            &mut frame,
            font,
            &name,
            18.0,
            COL_ENTRY,
            baseline,
            if idx == viewer.selected { accent } else { text },
        );
        draw_text(
            &mut frame, font, VALUE_MASK, 18.0, COL_VALUE, baseline, muted,
        );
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
    use drackey::{
        derive_key, encrypt_vault_with, serialize_entries, NONCE_LEN, PBKDF2_ITERATIONS, SALT_LEN,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "drackey-gui-test-{}-{}-{}",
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

    /// Deterministic fixture vault: 3 entries, fixed salt/nonce.
    /// Returns (vault bytes, key, entries).
    fn fixture_vault() -> (Vec<u8>, [u8; 32], Vec<Entry>) {
        let salt = [7u8; SALT_LEN];
        let nonce = [3u8; NONCE_LEN];
        let key = derive_key(b"dracos-keychain-test", &salt, PBKDF2_ITERATIONS);
        let entries = vec![
            Entry {
                name: "wifi-home".to_string(),
                value: "correct-horse-battery".to_string(),
            },
            Entry {
                name: "email".to_string(),
                value: "s3cr3t-mail-pass".to_string(),
            },
            Entry {
                name: "bank".to_string(),
                value: "hunter2-bank-pin".to_string(),
            },
        ];
        let plain = serialize_entries(&entries).unwrap();
        let bytes = encrypt_vault_with(&key, &plain, &salt, &nonce);
        (bytes, key, entries)
    }

    fn write_vault(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("vault");
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn unlock_lists_the_entry_names() {
        let dir = tempfile_dir("unlock");
        let (bytes, key, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        assert!(!v.locked);
        assert_eq!(v.entry_count(), 3);
        assert_eq!(v.entries[0].name, "bank");
        assert_eq!(v.entries[1].name, "email");
        assert_eq!(v.entries[2].name, "wifi-home");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn values_never_appear_in_visible_text() {
        let dir = tempfile_dir("novalue");
        let (bytes, key, entries) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        let visible = v.visible_text().join("\n");
        for e in &entries {
            assert!(
                !visible.contains(&e.value),
                "value for {} leaked into visible text",
                e.name
            );
            assert!(visible.contains(&e.name), "name {} missing", e.name);
        }
        assert!(visible.contains(VALUE_MASK));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_key_stays_locked_with_an_error() {
        let dir = tempfile_dir("wrongkey");
        let (bytes, _, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let wrong = [9u8; 32];
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &wrong);
        assert!(v.locked);
        assert_eq!(v.entry_count(), 0);
        assert!(v.load_error.is_some());
        assert!(v
            .load_error
            .as_ref()
            .unwrap()
            .contains("authentication failed"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_vault_stays_locked() {
        let dir = tempfile_dir("corrupt");
        let (mut bytes, key, _) = fixture_vault();
        bytes.truncate(bytes.len() / 2);
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        assert!(v.locked);
        assert_eq!(v.entry_count(), 0);
        assert!(v.load_error.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_vault_file_is_a_shown_error() {
        let dir = tempfile_dir("missing");
        let mut v = KeychainViewer::new(theme());
        v.unlock(&dir.join("no-such-vault"), &[0u8; 32]);
        assert!(v.locked);
        assert!(v.load_error.is_some());
        assert!(v.info_line().contains("no vault at this path"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_viewer_reports_the_locked_note() {
        let v = KeychainViewer::locked_viewer(theme(), Path::new("/nonexistent/vault"));
        assert!(v.locked);
        assert_eq!(v.info_line(), "vault locked — unlock to list entries");
        assert!(v.visible_text().join("\n").contains("vault locked"));
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let dir = tempfile_dir("keys");
        let (bytes, key, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        v.apply_key(KeychainKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(KeychainKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(KeychainKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(KeychainKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(KeychainKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(KeychainKey::PageUp);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_re_reads_after_a_fixture_change() {
        let dir = tempfile_dir("refresh");
        let (bytes, key, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        assert_eq!(v.entry_count(), 3);
        // Rewrite the vault with one entry, refresh, see one row.
        let salt = [7u8; SALT_LEN];
        let nonce = [3u8; NONCE_LEN];
        let one = vec![Entry {
            name: "only".to_string(),
            value: "one-secret".to_string(),
        }];
        let plain = serialize_entries(&one).unwrap();
        let bytes2 = encrypt_vault_with(&key, &plain, &salt, &nonce);
        fs::write(&path, bytes2).unwrap();
        v.apply_key(KeychainKey::Refresh);
        assert_eq!(v.entry_count(), 1);
        assert_eq!(v.entries[0].name, "only");
        assert!(v.status.contains("refreshed"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_on_a_locked_viewer_reports_locked() {
        let mut v = KeychainViewer::new(theme());
        v.apply_key(KeychainKey::Refresh);
        assert_eq!(v.status, "vault locked — unlock to list entries");
    }

    #[test]
    fn add_stub_names_the_write_path() {
        let mut v = KeychainViewer::new(theme());
        v.apply_key(KeychainKey::Add);
        assert!(v.status.contains("Add entry: not yet implemented"));
        assert!(v.status.contains("unlock flow"));
    }

    #[test]
    fn delete_stub_names_the_entry() {
        let dir = tempfile_dir("delete");
        let (bytes, key, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
        v.apply_key(KeychainKey::Delete);
        assert!(v.status.contains("Delete bank: not yet implemented"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_with_no_selection_says_so() {
        let mut v = KeychainViewer::new(theme());
        v.apply_key(KeychainKey::Delete);
        assert_eq!(v.status, "no entry selected");
    }

    #[test]
    fn render_draws_title_header_masked_rows_and_footer() {
        let font = test_font();
        let dir = tempfile_dir("render");
        let (bytes, key, _) = fixture_vault();
        let path = write_vault(&dir, &bytes);
        let mut v = KeychainViewer::new(theme());
        v.unlock(&path, &key);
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
        // The mask column is drawn (bullets at COL_VALUE).
        assert!(frame.count_not_in(bg, COL_VALUE as u32, LIST_Y0, 600, LIST_Y0 + ROW_H) > 0);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_frame_renders_without_rows() {
        let font = test_font();
        let v = KeychainViewer::locked_viewer(theme(), Path::new("/nonexistent/vault"));
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0);
        // The locked note is drawn in accent on the info line.
        assert!(frame.count_in(accent, 700, 56, 1256, 80) > 0);
        let _ = frame;
    }
}
