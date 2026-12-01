//! `dracsettings-gui` — the dracOS graphical settings app, skeleton
//! (Phase 11 M6 step 2).
//!
//! Offscreen render first (the greeter/lock step-1 pattern): the
//! settings window is drawn into an owned CPU buffer with fontdue +
//! DejaVu Sans and dumped as a PNG, so the screenshot gate has a
//! settings image before any live Wayland work.
//!
//! Sidebar + pages. REAL pages only where a backend exists:
//! Display (current theme + scale, theme list from
//! `/usr/share/dracos/themes`), Network (read-only link/address list
//! via dracnet), Users (read-only user list via
//! `dracsettings-tui::list_users`). Everything else is an honestly
//! labelled stub page (Sound, Bluetooth, Printers, Updates, About)
//! and the stub list is recorded as debt, not hidden.
//!
//! NOT in this milestone: a live layer-shell client, applying
//! changes (theme switch, hostname, user add), or any write path —
//! every page here is read-only by construction.

use std::fs;
use std::path::{Path, PathBuf};

use dracnet::{Addr, Link};
use dracsettings_tui::{PasswordState, UserRow};
use dractheme::Theme;

/// Default frame size (matches the greeter/lock offscreen frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Sidebar width.
pub const SIDEBAR_W: u32 = 280;
/// Content left edge.
pub const CONTENT_X: u32 = 304;

/// One settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Display,
    Network,
    Users,
    Sound,
    Bluetooth,
    Printers,
    Updates,
    About,
}

impl Page {
    /// All pages, in sidebar order.
    pub const ALL: [Page; 8] = [
        Page::Display,
        Page::Network,
        Page::Users,
        Page::Sound,
        Page::Bluetooth,
        Page::Printers,
        Page::Updates,
        Page::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Display => "Display",
            Page::Network => "Network",
            Page::Users => "Users",
            Page::Sound => "Sound",
            Page::Bluetooth => "Bluetooth",
            Page::Printers => "Printers",
            Page::Updates => "Updates",
            Page::About => "About",
        }
    }

    /// Stub pages have no backend yet and say so on screen.
    pub fn is_stub(self) -> bool {
        !matches!(self, Page::Display | Page::Network | Page::Users)
    }

    /// Why a stub page is a stub (shown on the page itself).
    pub fn stub_reason(self) -> &'static str {
        match self {
            Page::Sound => "No audio backend yet.",
            Page::Bluetooth => "No Bluetooth backend yet.",
            Page::Printers => "No printer backend yet.",
            Page::Updates => "No update backend yet.",
            Page::About => "System information is not wired up yet.",
            _ => "This page is backed by a real data source.",
        }
    }

    /// Footer line for a real page, drawn at a fixed position so a
    /// long list can never push it off the frame (the Users page
    /// with 42 users proved the row-based footer disappears).
    pub fn footer_note(self) -> &'static str {
        match self {
            Page::Display => "Read-only in this milestone: theme switching is not applied yet.",
            Page::Network => "Read-only in this milestone: network changes are not applied here.",
            Page::Users => "Read-only in this milestone: user changes are not applied here.",
            _ => "",
        }
    }

    pub fn from_name(name: &str) -> Option<Page> {
        match name.to_ascii_lowercase().as_str() {
            "display" => Some(Page::Display),
            "network" => Some(Page::Network),
            "users" => Some(Page::Users),
            "sound" => Some(Page::Sound),
            "bluetooth" => Some(Page::Bluetooth),
            "printers" => Some(Page::Printers),
            "updates" => Some(Page::Updates),
            "about" => Some(Page::About),
            _ => None,
        }
    }
}

/// Theme files found in a themes directory. Invalid files are never
/// silently dropped: they are listed in `skipped` with the error.
#[derive(Debug, Clone)]
pub struct ThemeList {
    pub dir: PathBuf,
    /// Set when the directory itself could not be read.
    pub dir_error: Option<String>,
    pub themes: Vec<Theme>,
    /// (file name, parse error) for files that failed to load.
    pub skipped: Vec<(String, String)>,
}

/// Read every `*.toml` theme in `dir`, sorted by file name.
/// A missing/unreadable directory yields an empty list with
/// `dir_error` set — the Display page shows that, not a crash.
pub fn list_themes(dir: &Path) -> ThemeList {
    let mut list = ThemeList {
        dir: dir.to_path_buf(),
        dir_error: None,
        themes: Vec::new(),
        skipped: Vec::new(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            list.dir_error = Some(format!("cannot read {}: {e}", dir.display()));
            return list;
        }
    };
    let mut names: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    names.sort();
    for path in names {
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match Theme::from_file(&path) {
            Ok(t) => list.themes.push(t),
            Err(e) => list.skipped.push((fname, e)),
        }
    }
    list
}

/// Live network state for the Network page (read-only).
#[derive(Debug, Clone)]
pub struct NetworkState {
    pub links: Vec<Link>,
    pub addrs: Vec<Addr>,
}

/// Read links + addresses via dracnet netlink. Works unprivileged
/// (RTM_GETLINK / RTM_GETADDR); any failure is returned so the page
/// can say the network list is unavailable instead of inventing one.
pub fn read_network() -> Result<NetworkState, String> {
    let mut nl = dracnet::Netlink::open().map_err(|e| format!("netlink open: {e}"))?;
    let links = nl.list_links().map_err(|e| format!("list links: {e}"))?;
    let addrs = nl
        .list_addrs(dracnet::sys::AF_UNSPEC)
        .map_err(|e| format!("list addresses: {e}"))?;
    Ok(NetworkState { links, addrs })
}

/// Read the user list via `dracsettings-tui::list_users` (same rows
/// the TUI shows). `root` is the account-database root (`/` live).
pub fn read_users(root: &Path) -> Result<Vec<UserRow>, String> {
    dracsettings_tui::list_users(root)
}

/// Everything the settings window shows, gathered once. Gathering
/// never fails outright: a backend that errors is recorded in the
/// matching field and the page renders the error honestly.
#[derive(Debug, Clone)]
pub struct SettingsState {
    pub selected: Page,
    /// The theme the window itself is drawn with (dark default for
    /// the skeleton; the Display page lists the available themes).
    pub theme: Theme,
    pub current_theme_name: String,
    pub themes: ThemeList,
    pub network: Result<NetworkState, String>,
    pub users: Result<Vec<UserRow>, String>,
}

impl SettingsState {
    /// Gather live data: themes from `themes_dir`, users from `root`.
    pub fn gather(themes_dir: &Path, root: &Path) -> Self {
        let themes = list_themes(themes_dir);
        let current = themes
            .themes
            .first()
            .cloned()
            .unwrap_or_else(Theme::dark_default);
        let current_theme_name = current.name.clone();
        SettingsState {
            selected: Page::Display,
            theme: Theme::dark_default(),
            current_theme_name,
            themes,
            network: read_network(),
            users: read_users(root),
        }
    }

    /// Fixture state for tests / screenshots with canned data.
    pub fn fixture() -> Self {
        SettingsState {
            selected: Page::Display,
            theme: Theme::dark_default(),
            current_theme_name: "dracOS Dark".to_string(),
            themes: ThemeList {
                dir: PathBuf::from("/usr/share/dracos/themes"),
                dir_error: None,
                themes: vec![Theme::dark_default(), Theme::light_default()],
                skipped: Vec::new(),
            },
            network: Ok(NetworkState {
                links: vec![
                    Link {
                        index: 1,
                        name: "lo".to_string(),
                        flags: 0x9, // UP | LOOPBACK
                        mtu: Some(65536),
                        hwaddr: vec![],
                        operstate: Some(0),
                    },
                    Link {
                        index: 2,
                        name: "eth0".to_string(),
                        flags: 0x11043, // UP | BROADCAST | RUNNING | MULTICAST
                        mtu: Some(1500),
                        hwaddr: vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
                        operstate: Some(6),
                    },
                ],
                addrs: vec![
                    Addr {
                        family: 2,
                        prefixlen: 8,
                        index: 1,
                        address: "127.0.0.1".parse().unwrap(),
                        label: None,
                    },
                    Addr {
                        family: 2,
                        prefixlen: 24,
                        index: 2,
                        address: "192.168.1.10".parse().unwrap(),
                        label: None,
                    },
                ],
            }),
            users: Ok(vec![
                UserRow {
                    name: "root".to_string(),
                    uid: 0,
                    gid: 0,
                    gecos: "root".to_string(),
                    home: "/root".to_string(),
                    shell: "/bin/dracsh".to_string(),
                    password_state: PasswordState::Set,
                },
                UserRow {
                    name: "alice".to_string(),
                    uid: 1000,
                    gid: 1000,
                    gecos: "Alice Liddell".to_string(),
                    home: "/home/alice".to_string(),
                    shell: "/bin/dracsh".to_string(),
                    password_state: PasswordState::Set,
                },
            ]),
        }
    }

    /// Y of a sidebar row's top edge (rows are 44 px, first at y=100).
    pub fn sidebar_row_y(page_index: usize) -> u32 {
        100 + page_index as u32 * 44
    }
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock frames.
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

    /// Count pixels NOT equal to `colour` inside the given rectangle
    /// (antialiased text has few exact-colour pixels for thin glyphs,
    /// so "something was drawn here" is the robust check).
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

/// Content rows for a real page: plain lines, drawn top to bottom
/// from y=140, 30 px apart, at most `MAX_ROWS` (then a "+ N more").
const ROW_Y0: u32 = 140;
const ROW_DY: u32 = 30;
const MAX_ROWS: usize = 17;

fn draw_rows(
    frame: &mut Frame,
    font: &fontdue::Font,
    rows: &[String],
    text_colour: u32,
    muted: u32,
) {
    let shown = rows.len().min(MAX_ROWS);
    for (i, row) in rows.iter().take(shown).enumerate() {
        draw_text(
            frame,
            font,
            row,
            20.0,
            CONTENT_X as i32,
            (ROW_Y0 + i as u32 * ROW_DY + 22) as i32,
            text_colour,
        );
    }
    if rows.len() > MAX_ROWS {
        draw_text(
            frame,
            font,
            &format!("... and {} more", rows.len() - MAX_ROWS),
            20.0,
            CONTENT_X as i32,
            (ROW_Y0 + MAX_ROWS as u32 * ROW_DY + 22) as i32,
            muted,
        );
    }
}

fn password_label(state: PasswordState) -> &'static str {
    match state {
        PasswordState::Locked => "locked",
        PasswordState::Passwordless => "no password",
        PasswordState::Set => "password set",
    }
}

/// Rows for the Display page.
pub fn display_rows(state: &SettingsState) -> Vec<String> {
    let t = &state.theme;
    let mut rows = vec![
        format!("Current theme: {} ({})", state.current_theme_name, t.mode),
        format!(
            "Scale: {:.2}, corner radius: {} px",
            t.scale.factor, t.scale.radius
        ),
        format!("Font: {} {} px", t.font.family, t.font.size),
        String::new(),
        "Available themes:".to_string(),
    ];
    if let Some(e) = &state.themes.dir_error {
        rows.push(format!("  (themes directory unreadable: {e})"));
    }
    if state.themes.themes.is_empty() && state.themes.dir_error.is_none() {
        rows.push("  (no themes found)".to_string());
    }
    for theme in &state.themes.themes {
        rows.push(format!("  {} ({})", theme.name, theme.mode));
    }
    for (name, err) in &state.themes.skipped {
        rows.push(format!("  {name}: skipped ({err})"));
    }
    rows
}

/// Rows for the Network page.
pub fn network_rows(state: &SettingsState) -> Vec<String> {
    match &state.network {
        Err(e) => vec![format!("Network list unavailable: {e}")],
        Ok(net) => {
            let mut rows = Vec::new();
            for link in &net.links {
                let mtu = link.mtu.map(|m| format!(", mtu {m}")).unwrap_or_default();
                let state_str = if link.is_up() { "UP" } else { "DOWN" };
                rows.push(format!("{} - {state_str}{mtu}", link.name));
                for addr in net.addrs.iter().filter(|a| a.index == link.index as u32) {
                    rows.push(format!("  {}/{}", addr.address, addr.prefixlen));
                }
            }
            if rows.is_empty() {
                rows.push("(no interfaces found)".to_string());
            }
            rows
        }
    }
}

/// Rows for the Users page.
pub fn users_rows(state: &SettingsState) -> Vec<String> {
    match &state.users {
        Err(e) => vec![format!("User list unavailable: {e}")],
        Ok(users) => {
            let mut rows = Vec::new();
            for u in users {
                let gecos = if u.gecos.is_empty() {
                    String::new()
                } else {
                    format!(" - {}", u.gecos)
                };
                rows.push(format!(
                    "{} (uid {}){} - {}",
                    u.name,
                    u.uid,
                    gecos,
                    password_label(u.password_state)
                ));
            }
            if rows.is_empty() {
                rows.push("(no users found)".to_string());
            }
            rows
        }
    }
}

pub fn render(state: &SettingsState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &SettingsState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let surface = p.surface.to_argb();
    let selected = p.selected.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);

    // Sidebar.
    fill_rect(&mut frame, 0, BAR_H, SIDEBAR_W, height, surface);
    draw_text(&mut frame, font, "Settings", 28.0, 24, 64, text);
    for (i, page) in Page::ALL.iter().enumerate() {
        let y = SettingsState::sidebar_row_y(i);
        if *page == state.selected {
            fill_rect(&mut frame, 12, y, SIDEBAR_W - 12, y + 40, selected);
            fill_rect(&mut frame, 12, y, 16, y + 40, accent);
            draw_text(
                &mut frame,
                font,
                page.label(),
                20.0,
                28,
                (y + 28) as i32,
                text,
            );
        } else {
            draw_text(
                &mut frame,
                font,
                page.label(),
                20.0,
                28,
                (y + 28) as i32,
                muted,
            );
        }
    }

    // Content: page title + subtitle.
    draw_text(
        &mut frame,
        font,
        state.selected.label(),
        32.0,
        CONTENT_X as i32,
        72,
        text,
    );
    if state.selected.is_stub() {
        draw_text(
            &mut frame,
            font,
            "Not yet implemented",
            24.0,
            CONTENT_X as i32,
            160,
            text,
        );
        draw_text(
            &mut frame,
            font,
            state.selected.stub_reason(),
            20.0,
            CONTENT_X as i32,
            200,
            muted,
        );
        draw_text(
            &mut frame,
            font,
            "This page is a placeholder - see the stub list in the Phase 11 report.",
            16.0,
            CONTENT_X as i32,
            240,
            muted,
        );
    } else {
        let rows = match state.selected {
            Page::Display => display_rows(state),
            Page::Network => network_rows(state),
            Page::Users => users_rows(state),
            _ => unreachable!("stub pages handled above"),
        };
        draw_text(
            &mut frame,
            font,
            "Read-only view - changes are not applied in this milestone.",
            16.0,
            CONTENT_X as i32,
            104,
            muted,
        );
        draw_rows(&mut frame, font, &rows, text, muted);
        // Fixed-position footer: never pushed off by a long list.
        draw_text(
            &mut frame,
            font,
            state.selected.footer_note(),
            16.0,
            CONTENT_X as i32,
            690,
            muted,
        );
    }
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

/// Default themes directory on a dracOS install.
pub fn default_themes_dir() -> PathBuf {
    PathBuf::from("/usr/share/dracos/themes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_font() -> fontdue::Font {
        let path = std::env::var("DRACSETTINGS_GUI_TEST_FONT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_font_path());
        load_font(&path).unwrap_or_else(|e| panic!("test font missing ({path:?}): {e}"))
    }

    fn tmp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fixture_root() -> PathBuf {
        let root = tmp_dir("dracsettings-gui-test");
        fs::create_dir_all(root.join("etc")).unwrap();
        let today = dracaccount::today_days();
        let hash = |pw: &str| dracaccount::hash_password(pw).unwrap();
        let passwd = "root:x:0:0:root:/root:/bin/dracsh\nalice:x:1000:1000:Alice Liddell:/home/alice:/bin/dracsh\nlocked:x:1001:1001:Locked:/home/locked:/bin/dracsh\n";
        let shadow = format!(
            "root:{}:{today}:0:99999:7:::\nalice:{}:{today}:0:99999:7:::\nlocked:!:{}:0:99999:7:::\n",
            hash("rootpass99"),
            hash("correct horse battery staple"),
            today,
        );
        let group = "root:x:0:\nalice:x:1000:\n";
        fs::write(root.join("etc/passwd"), passwd).unwrap();
        fs::write(root.join("etc/shadow"), shadow).unwrap();
        fs::write(root.join("etc/group"), group).unwrap();
        root
    }

    #[test]
    fn pages_labels_and_stub_flags() {
        assert_eq!(Page::ALL.len(), 8);
        assert_eq!(Page::Display.label(), "Display");
        assert_eq!(Page::About.label(), "About");
        assert!(!Page::Display.is_stub());
        assert!(!Page::Network.is_stub());
        assert!(!Page::Users.is_stub());
        for p in [
            Page::Sound,
            Page::Bluetooth,
            Page::Printers,
            Page::Updates,
            Page::About,
        ] {
            assert!(p.is_stub(), "{} must be a stub", p.label());
            assert!(!p.stub_reason().is_empty());
        }
        // Every page name round-trips through from_name.
        for p in Page::ALL {
            assert_eq!(Page::from_name(p.label()), Some(p));
        }
        assert_eq!(Page::from_name("nope"), None);
        assert_eq!(Page::from_name("DISPLAY"), Some(Page::Display));
    }

    #[test]
    fn list_themes_valid_invalid_missing() {
        let dir = tmp_dir("dracsettings-gui-themes");
        fs::write(
            dir.join("a-dark.toml"),
            "name = \"A Dark\"\nmode = \"dark\"\n[palette]\nbackground = \"#1a1a1a\"\nsurface = \"#242424\"\nselected = \"#2e2e2e\"\ntext = \"#e8e8e8\"\nmuted = \"#9a9a9a\"\nfield = \"#101010\"\naccent = \"#e2482e\"\n[font]\nfamily = \"DejaVu Sans\"\nsize = 14\n[scale]\nfactor = 1.0\nradius = 10\n",
        )
        .unwrap();
        fs::write(
            dir.join("b-light.toml"),
            "name = \"B Light\"\nmode = \"light\"\n",
        )
        .unwrap();
        fs::write(dir.join("c-bad.toml"), "name = 42\n").unwrap();
        fs::write(
            dir.join("d-bad-colour.toml"),
            "name = \"D\"\nmode = \"dark\"\n[palette]\nbackground = \"red\"\n",
        )
        .unwrap();
        fs::write(dir.join("not-a-theme.txt"), "name = \"Ignored\"\n").unwrap();
        let list = list_themes(&dir);
        assert!(list.dir_error.is_none());
        assert_eq!(list.themes.len(), 2);
        assert_eq!(list.themes[0].name, "A Dark");
        assert_eq!(list.themes[1].name, "B Light");
        assert_eq!(list.skipped.len(), 2);
        assert!(list.skipped.iter().any(|(n, _)| n == "c-bad.toml"));
        assert!(list.skipped.iter().any(|(n, _)| n == "d-bad-colour.toml"));
        // A missing directory is reported, not a panic.
        let missing = list_themes(&dir.join("does-not-exist"));
        assert!(missing.dir_error.is_some());
        assert!(missing.themes.is_empty());
    }

    #[test]
    fn read_users_fixture_root() {
        let root = fixture_root();
        let users = read_users(&root).expect("fixture users must read");
        assert_eq!(users.len(), 3);
        assert_eq!(users[0].name, "root");
        assert_eq!(users[1].name, "alice");
        assert_eq!(users[1].gecos, "Alice Liddell");
        assert_eq!(users[1].password_state, PasswordState::Set);
        assert_eq!(users[2].password_state, PasswordState::Locked);
    }

    #[test]
    fn read_network_has_loopback() {
        let net = read_network().expect("netlink list must work unprivileged");
        assert!(
            net.links.iter().any(|l| l.is_loopback()),
            "loopback link expected"
        );
        assert!(
            net.addrs
                .iter()
                .any(|a| a.address.to_string() == "127.0.0.1"),
            "127.0.0.1 expected"
        );
    }

    #[test]
    fn render_display_frame() {
        let font = test_font();
        let state = SettingsState::fixture();
        let frame = render(&state, &font);
        let p = &state.theme.palette;
        assert_eq!(frame.width, WIDTH);
        assert_eq!(frame.height, HEIGHT);
        // Ember bar across the top.
        assert_eq!(frame.pixel(640, 4), p.accent.to_argb());
        assert_eq!(frame.pixel(0, 0), p.accent.to_argb());
        assert_eq!(frame.pixel(1279, 7), p.accent.to_argb());
        // Sidebar surface below the bar.
        assert_eq!(frame.pixel(140, 400), p.surface.to_argb());
        // Selected Display row highlighted (x=250 is inside the row
        // fill but past the end of the label text, so no glyph pixel
        // can land on the sampled point).
        let y = SettingsState::sidebar_row_y(0);
        assert_eq!(frame.pixel(250, y + 20), p.selected.to_argb());
        assert_eq!(frame.pixel(14, y + 20), p.accent.to_argb());
        // Title text drawn.
        assert!(frame.count_not_in(p.background.to_argb(), CONTENT_X, 40, 700, 76) > 0);
        // First content row (current theme) drawn.
        assert!(
            frame.count_not_in(p.background.to_argb(), CONTENT_X, ROW_Y0, 1100, ROW_Y0 + 26) > 0
        );
        // Row just below the bar is background, not ember.
        assert_eq!(frame.pixel(640, 8), p.background.to_argb());
    }

    #[test]
    fn render_each_page_has_content() {
        let font = test_font();
        let mut state = SettingsState::fixture();
        for page in Page::ALL {
            state.selected = page;
            let frame = render(&state, &font);
            let bg = state.theme.palette.background.to_argb();
            // Title band always drawn.
            assert!(
                frame.count_not_in(bg, CONTENT_X, 40, 700, 76) > 0,
                "{}: title missing",
                page.label()
            );
            if page.is_stub() {
                // "Not yet implemented" band drawn.
                assert!(
                    frame.count_not_in(bg, CONTENT_X, 130, 900, 165) > 0,
                    "{}: stub heading missing",
                    page.label()
                );
                // Reason line drawn.
                assert!(
                    frame.count_not_in(bg, CONTENT_X, 170, 1100, 205) > 0,
                    "{}: stub reason missing",
                    page.label()
                );
            } else {
                // First content row drawn.
                assert!(
                    frame.count_not_in(bg, CONTENT_X, ROW_Y0, 1100, ROW_Y0 + 26) > 0,
                    "{}: first row missing",
                    page.label()
                );
                // Fixed footer drawn at the bottom, even on long lists.
                assert!(
                    frame.count_not_in(bg, CONTENT_X, 668, 1100, 692) > 0,
                    "{}: footer missing",
                    page.label()
                );
                assert!(!page.footer_note().is_empty());
            }
        }
    }

    #[test]
    fn render_network_users_rows_match_data() {
        let font = test_font();
        let mut state = SettingsState::fixture();
        // Network rows name the fixture links.
        state.selected = Page::Network;
        let rows = network_rows(&state);
        assert!(
            rows.iter().any(|r| r.starts_with("lo - ")),
            "lo row: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("eth0 - ")),
            "eth0 row: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.trim() == "127.0.0.1/8"),
            "lo addr: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.trim() == "192.168.1.10/24"),
            "eth0 addr: {rows:?}"
        );
        // Users rows name the fixture users.
        state.selected = Page::Users;
        let rows = users_rows(&state);
        assert!(
            rows.iter().any(|r| r.contains("alice (uid 1000)")),
            "alice row: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("Alice Liddell")),
            "gecos: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("password set")),
            "pw state: {rows:?}"
        );
        // Display rows name the fixture themes.
        state.selected = Page::Display;
        let rows = display_rows(&state);
        assert!(
            rows.iter().any(|r| r.contains("dracOS Dark")),
            "dark theme: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("dracOS Light")),
            "light theme: {rows:?}"
        );
        let _ = render(&state, &font);
    }

    #[test]
    fn render_error_states_are_honest() {
        let font = test_font();
        let mut state = SettingsState::fixture();
        state.network = Err("netlink open: test failure".to_string());
        state.users = Err("cannot open account database: test failure".to_string());
        state.themes = list_themes(&tmp_dir("dracsettings-gui-no-themes").join("missing"));
        state.selected = Page::Network;
        let rows = network_rows(&state);
        assert!(rows[0].contains("Network list unavailable"));
        let frame = render(&state, &font);
        let bg = state.theme.palette.background.to_argb();
        assert!(frame.count_not_in(bg, CONTENT_X, ROW_Y0, 1100, ROW_Y0 + 26) > 0);
        state.selected = Page::Users;
        let rows = users_rows(&state);
        assert!(rows[0].contains("User list unavailable"));
        state.selected = Page::Display;
        let rows = display_rows(&state);
        assert!(rows
            .iter()
            .any(|r| r.contains("themes directory unreadable")));
    }

    #[test]
    fn render_sized_small_frame() {
        let font = test_font();
        let state = SettingsState::fixture();
        let frame = render_sized(&state, &font, 640, 360);
        assert_eq!(frame.width, 640);
        assert_eq!(frame.height, 360);
        assert_eq!(frame.pixel(320, 4), state.theme.palette.accent.to_argb());
    }
}
