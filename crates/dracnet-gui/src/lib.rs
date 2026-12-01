//! `dracnet-gui` — the dracOS graphical network front-end,
//! skeleton (Phase 13 M5 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the network window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: profiles come from the `dracnet` profile
//! model (`load_dir` on a profile dir) and the interface column
//! comes from live netlink `list_links` (read-only,
//! unprivileged). The GUI is a new view on those models, not a
//! new reader.
//!
//! Security rule (design §8): the Wi-Fi PSK is NEVER rendered
//! or logged — rows show the SSID only. `visible_text()`
//! returns exactly the strings the render draws, so the
//! no-PSK rule is unit-testable. A profile file that fails to
//! parse is a row carrying its error, never silently dropped.
//!
//! Deliberate omissions (design §8): applying a profile is an
//! honestly-labelled stub until the privileged path (D6) is
//! proven — netlink writes need root. The live xdg-shell
//! client is M5 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dracnet::profile::{load_dir, Mode, Profile, PROFILE_DIR};
use dracnet::{Link, Netlink};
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
/// Info line baseline (profile counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First profile row top.
pub const LIST_Y0: u32 = 120;
/// Profile row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Column x positions (px, from the left edge). The profile
/// column starts 12 px in from the content edge so the selected
/// row's 4 px accent tick never covers the first glyph (the
/// archive manager's +12 rule).
pub const COL_PROFILE: i32 = 36;
pub const COL_INTERFACE: i32 = 300;
pub const COL_MODE: i32 = 440;
pub const COL_ADDRESS: i32 = 560;
pub const COL_DNS: i32 = 820;
pub const COL_WIFI: i32 = 940;

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Apply,
    Refresh,
}

/// One profile row: the parsed profile, or the parse error for
/// a broken file (never dropped silently).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetRow {
    pub name: String,
    pub interface: String,
    pub mode: Option<Mode>,
    pub address: Option<String>,
    pub dns_count: usize,
    pub wifi_ssid: Option<String>,
    /// Set when the profile file failed to parse.
    pub error: Option<String>,
}

impl NetRow {
    fn from_loaded(name: String, result: std::io::Result<Profile>) -> NetRow {
        match result {
            Ok(p) => NetRow {
                name,
                interface: p.interface,
                mode: Some(p.mode),
                address: p.address.map(|(ip, prefix)| format!("{ip}/{prefix}")),
                dns_count: p.dns.len(),
                wifi_ssid: p.wifi_ssid,
                error: None,
            },
            Err(e) => NetRow {
                name,
                interface: String::new(),
                mode: None,
                address: None,
                dns_count: 0,
                wifi_ssid: None,
                error: Some(e.to_string()),
            },
        }
    }
}

pub fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Dhcp => "dhcp",
        Mode::Static => "static",
        Mode::Off => "off",
    }
}

pub struct NetworkViewer {
    pub rows: Vec<NetRow>,
    /// Live interfaces (best-effort; empty when netlink is
    /// unavailable).
    pub links: Vec<Link>,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
    /// Remembered for the Refresh key.
    pub dir: Option<PathBuf>,
}

impl NetworkViewer {
    pub fn new(theme: Theme) -> NetworkViewer {
        NetworkViewer {
            rows: Vec::new(),
            links: Vec::new(),
            selected: 0,
            top: 0,
            status: String::new(),
            load_error: None,
            theme,
            dir: None,
        }
    }

    /// Load profiles from `dir` (the `*.conf` files). A missing
    /// dir is an empty list (the model's rule); any other read
    /// failure is a shown error, never a crash.
    pub fn load(&mut self, dir: &Path) {
        self.dir = Some(dir.to_path_buf());
        match load_dir(dir) {
            Ok(loaded) => {
                self.load_error = None;
                self.rows = loaded
                    .into_iter()
                    .map(|(name, result)| NetRow::from_loaded(name, result))
                    .collect();
                if self.selected >= self.rows.len() {
                    self.selected = self.rows.len().saturating_sub(1);
                }
                self.ensure_visible();
                self.status = format!("{} profiles", self.rows.len());
            }
            Err(e) => {
                self.rows = Vec::new();
                self.load_error = Some(e.to_string());
                self.status = "load failed".to_string();
                self.selected = 0;
                self.top = 0;
            }
        }
    }

    /// Load the live profile dir + live links.
    pub fn load_live(&mut self) {
        self.load(Path::new(PROFILE_DIR));
        match Netlink::open().and_then(|mut nl| nl.list_links()) {
            Ok(links) => {
                self.links = links;
            }
            Err(e) => {
                self.links = Vec::new();
                self.status = format!("{} profiles · links unreadable ({e})", self.rows.len());
            }
        }
    }

    pub fn selected_row(&self) -> Option<&NetRow> {
        self.rows.get(self.selected)
    }

    pub fn profile_count(&self) -> usize {
        self.rows.len()
    }

    pub fn link_count(&self) -> usize {
        self.links.len()
    }

    /// Live link state for a profile's interface, if known.
    pub fn link_state(&self, interface: &str) -> Option<&str> {
        self.links
            .iter()
            .find(|l| l.name == interface)
            .map(|l| if l.is_up() { "up" } else { "down" })
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: NetKey) {
        match key {
            NetKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            NetKey::Down => {
                if !self.rows.is_empty() && self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            NetKey::PageUp => {
                self.selected = self.selected.saturating_sub(VISIBLE_ROWS);
                self.ensure_visible();
            }
            NetKey::PageDown => {
                if !self.rows.is_empty() {
                    self.selected = (self.selected + VISIBLE_ROWS).min(self.rows.len() - 1);
                    self.ensure_visible();
                }
            }
            NetKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            NetKey::End => {
                if !self.rows.is_empty() {
                    self.selected = self.rows.len() - 1;
                    self.ensure_visible();
                }
            }
            // The labelled stub (design D6): netlink writes need
            // root, so the key reports honestly and writes nothing.
            NetKey::Apply => match self.selected_row() {
                Some(row) => {
                    self.status = format!(
                        "Apply {}: not yet implemented — needs the privileged path (dracnet apply as root)",
                        row.name
                    );
                }
                None => self.status = "no profile selected".to_string(),
            },
            NetKey::Refresh => {
                if let Some(dir) = self.dir.clone() {
                    self.load(&dir);
                    if self.load_error.is_none() {
                        self.status = format!("refreshed · {} profiles", self.rows.len());
                    }
                } else {
                    self.status = "nothing to refresh yet".to_string();
                }
            }
        }
    }

    /// "`N` profiles · `M` interfaces", or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!(
            "{} profiles · {} interfaces",
            self.rows.len(),
            self.links.len()
        )
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · a apply · r refresh · Esc close · apply: not yet implemented (needs the privileged path)"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, rows,
    /// status, footer). The no-PSK rule is tested against this:
    /// no Wi-Fi pre-shared key may appear here.
    pub fn visible_text(&self) -> Vec<String> {
        let mut out = vec!["Network".to_string(), self.info_line()];
        for row in 0..VISIBLE_ROWS {
            let Some(r) = self.rows.get(self.top + row) else {
                break;
            };
            out.push(r.name.clone());
            out.push(r.interface.clone());
            if let Some(mode) = r.mode {
                out.push(mode_label(mode).to_string());
            }
            if let Some(addr) = &r.address {
                out.push(addr.clone());
            }
            if let Some(ssid) = &r.wifi_ssid {
                out.push(ssid.clone());
            }
            if let Some(e) = &r.error {
                out.push(e.clone());
            }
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

pub fn render(viewer: &NetworkViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    viewer: &NetworkViewer,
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
        "Network",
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
        &mut frame,
        font,
        "PROFILE",
        18.0,
        COL_PROFILE,
        HEADER_Y,
        muted,
    );
    draw_text(
        &mut frame,
        font,
        "INTERFACE",
        18.0,
        COL_INTERFACE,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "MODE", 18.0, COL_MODE, HEADER_Y, muted);
    draw_text(
        &mut frame,
        font,
        "ADDRESS",
        18.0,
        COL_ADDRESS,
        HEADER_Y,
        muted,
    );
    draw_text(&mut frame, font, "DNS", 18.0, COL_DNS, HEADER_Y, muted);
    draw_text(&mut frame, font, "WI-FI", 18.0, COL_WIFI, HEADER_Y, muted);

    // Profile rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(nrow) = viewer.rows.get(idx) else {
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
        let row_colour = if nrow.error.is_some() {
            accent
        } else if idx == viewer.selected {
            accent
        } else {
            text
        };
        let name = truncate_end(
            font,
            &nrow.name,
            18.0,
            (COL_INTERFACE - COL_PROFILE - 8) as f32,
        );
        draw_text(
            &mut frame,
            font,
            &name,
            18.0,
            COL_PROFILE,
            baseline,
            row_colour,
        );
        if let Some(e) = &nrow.error {
            // A broken profile: the error replaces the columns.
            let shown = truncate_end(font, e, 18.0, (1256 - COL_INTERFACE) as f32);
            draw_text(
                &mut frame,
                font,
                &shown,
                18.0,
                COL_INTERFACE,
                baseline,
                accent,
            );
            continue;
        }
        draw_text(
            &mut frame,
            font,
            &nrow.interface,
            18.0,
            COL_INTERFACE,
            baseline,
            text,
        );
        if let Some(mode) = nrow.mode {
            draw_text(
                &mut frame,
                font,
                mode_label(mode),
                18.0,
                COL_MODE,
                baseline,
                text,
            );
        }
        if let Some(addr) = &nrow.address {
            draw_text(&mut frame, font, addr, 18.0, COL_ADDRESS, baseline, text);
        }
        draw_text(
            &mut frame,
            font,
            &nrow.dns_count.to_string(),
            18.0,
            COL_DNS,
            baseline,
            text,
        );
        if let Some(ssid) = &nrow.wifi_ssid {
            let shown = truncate_end(font, ssid, 18.0, (1256 - COL_WIFI) as f32);
            draw_text(&mut frame, font, &shown, 18.0, COL_WIFI, baseline, text);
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
            "dracnet-gui-test-{}-{}-{}",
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

    /// Fixture profile dir: home-wifi (dhcp + SSID + PSK),
    /// office (static + address/gateway/dns), broken (unknown key).
    fn fixture() -> PathBuf {
        let dir = tempfile_dir("profiles");
        fs::write(
            dir.join("home-wifi.conf"),
            "interface=wlan0\nmode=dhcp\nwifi-ssid=HomeNet\nwifi-psk=supersecret123\n",
        )
        .unwrap();
        fs::write(
            dir.join("office.conf"),
            "interface=eth0\nmode=static\naddress=192.168.1.10/24\ngateway=192.168.1.1\ndns=1.1.1.1, 8.8.8.8\n",
        )
        .unwrap();
        fs::write(
            dir.join("broken.conf"),
            "interface=eth1\nmode=dhcp\nbogus-key=yes\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn load_reads_all_three_profiles_including_the_broken_one() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        assert!(v.load_error.is_none(), "{:?}", v.load_error);
        assert_eq!(v.profile_count(), 3);
        // Sorted by path: broken, home-wifi, office.
        assert_eq!(v.rows[0].name, "broken");
        assert_eq!(v.rows[1].name, "home-wifi");
        assert_eq!(v.rows[2].name, "office");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_profile_row_carries_its_error() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        let row = &v.rows[0];
        assert!(row.error.is_some());
        assert!(row
            .error
            .as_ref()
            .unwrap()
            .contains("unknown key 'bogus-key'"));
        assert_eq!(row.mode, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mode_labels_are_dhcp_static_off() {
        assert_eq!(mode_label(Mode::Dhcp), "dhcp");
        assert_eq!(mode_label(Mode::Static), "static");
        assert_eq!(mode_label(Mode::Off), "off");
    }

    #[test]
    fn static_profile_shows_its_address_and_dns_count() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        let row = v.rows.iter().find(|r| r.name == "office").unwrap();
        assert_eq!(row.mode, Some(Mode::Static));
        assert_eq!(row.address.as_deref(), Some("192.168.1.10/24"));
        assert_eq!(row.dns_count, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wifi_ssid_shown_and_psk_never_in_visible_text() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        let row = v.rows.iter().find(|r| r.name == "home-wifi").unwrap();
        assert_eq!(row.wifi_ssid.as_deref(), Some("HomeNet"));
        let visible = v.visible_text().join("\n");
        assert!(visible.contains("HomeNet"));
        assert!(
            !visible.contains("supersecret123"),
            "PSK leaked into visible text"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        v.apply_key(NetKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(NetKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(NetKey::Down);
        assert_eq!(v.selected, 2);
        v.apply_key(NetKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(NetKey::End);
        assert_eq!(v.selected, 2);
        v.apply_key(NetKey::PageUp);
        assert_eq!(v.selected, 0);
        v.apply_key(NetKey::Up);
        assert_eq!(v.selected, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_stub_names_the_profile_and_the_privileged_path() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        v.apply_key(NetKey::Down); // home-wifi
        v.apply_key(NetKey::Apply);
        assert!(v.status.contains("Apply home-wifi: not yet implemented"));
        assert!(v.status.contains("dracnet apply as root"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_with_no_selection_says_so() {
        let mut v = NetworkViewer::new(theme());
        v.apply_key(NetKey::Apply);
        assert_eq!(v.status, "no profile selected");
    }

    #[test]
    fn refresh_re_reads_after_a_fixture_change() {
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
        assert_eq!(v.profile_count(), 3);
        fs::write(dir.join("guest.conf"), "interface=wlan1\nmode=off\n").unwrap();
        v.apply_key(NetKey::Refresh);
        assert_eq!(v.profile_count(), 4);
        assert!(v.status.contains("refreshed"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_without_a_dir_reports_it() {
        let mut v = NetworkViewer::new(theme());
        v.apply_key(NetKey::Refresh);
        assert_eq!(v.status, "nothing to refresh yet");
    }

    #[test]
    fn missing_dir_is_an_empty_list_not_a_crash() {
        let mut v = NetworkViewer::new(theme());
        v.load(Path::new("/nonexistent-dracnet-gui-profiles"));
        assert!(v.load_error.is_none());
        assert_eq!(v.profile_count(), 0);
    }

    #[test]
    fn link_state_reads_live_links() {
        let mut v = NetworkViewer::new(theme());
        v.links = vec![
            Link {
                index: 1,
                name: "lo".to_string(),
                flags: 0x1, // IFF_UP
                mtu: Some(65536),
                hwaddr: Vec::new(),
                operstate: None,
            },
            Link {
                index: 2,
                name: "eth0".to_string(),
                flags: 0x0,
                mtu: Some(1500),
                hwaddr: Vec::new(),
                operstate: None,
            },
        ];
        assert_eq!(v.link_state("lo"), Some("up"));
        assert_eq!(v.link_state("eth0"), Some("down"));
        assert_eq!(v.link_state("wlan0"), None);
    }

    #[test]
    fn render_draws_title_header_rows_and_footer() {
        let font = test_font();
        let dir = fixture();
        let mut v = NetworkViewer::new(theme());
        v.load(&dir);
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
        // The broken row (row 0) is drawn in accent.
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
        let _ = fs::remove_dir_all(&dir);
    }
}
