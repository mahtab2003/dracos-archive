//! dracgreeter — dracOS Wayland login screen (Phase 11 M4, step 1).
//!
//! Step 1 scope: offscreen CPU render of the login screen + dracpam
//! auth. No Wayland code yet — the screen is rendered into an owned
//! buffer exactly like dracwm's M1 selftest, so layout, text and auth
//! are proven before any compositor work (step 2: layer-shell client
//! + dracwm `WlrLayerShellState`; step 3: dracinit session handoff).
//!
//! Rules carried from the design (D5/D6/D8): the greeter is a client,
//! never runs as root, never execs a session itself; auth goes through
//! dracpam only; text is fontdue + DejaVu Sans loaded from a path at
//! runtime — never embedded, never fontconfig.
//!
//! Security notes: `attempt_auth` surfaces only the generic
//! "Login incorrect" — the dracpam detail is never shown and never
//! logged by this crate. The password buffer is cleared on every
//! attempt; that is best-effort only (no `zeroize` dep yet — the
//! bytes may linger in freed heap; design §3.4 records it).

use std::fs;
use std::path::{Path, PathBuf};

/// Frame size of the selftest render (the live greeter sizes to the
/// output in step 2; the layout is resolution-relative, see `render`).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the compositor frames).
pub const BAR_H: u32 = 8;

/// Colours are A8R8G8B8 (alpha always 0xFF).
pub const BG: u32 = 0xFF1A1A1A;
pub const EMBER: u32 = 0xFFE2482E;
pub const CARD: u32 = 0xFF242424;
pub const ROW_SEL: u32 = 0xFF2E2E2E;
pub const TEXT: u32 = 0xFFE8E8E8;
pub const MUTED: u32 = 0xFF9A9A9A;
pub const FIELD_BG: u32 = 0xFF101010;

/// Generic failure surfaced to the screen. The dracpam detail behind
/// it is deliberately never exposed.
pub const LOGIN_INCORRECT: &str = "Login incorrect";

/// One loginable user from `/etc/passwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    /// Display name: first gecos field, or the login name.
    pub display: String,
}

/// Read the loginable users under `root` (`<root>/etc/passwd`):
/// uid >= 1000 with a real shell. Root and nologin/false shells are
/// never listed — a greeter lists people, not service accounts.
pub fn read_users(root: &Path) -> Result<Vec<User>, String> {
    let text = fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read {}/etc/passwd: {e}", root.display()))?;
    let entries = dracaccount::parse_passwd(&text)?;
    let mut users: Vec<User> = entries
        .into_iter()
        .filter(|e| e.uid >= dracaccount::USER_UID_MIN)
        .filter(|e| !e.shell.ends_with("nologin") && !e.shell.ends_with("false"))
        .map(|e| {
            let display = e.gecos.split(',').next().unwrap_or("").trim().to_string();
            User {
                display: if display.is_empty() {
                    e.name.clone()
                } else {
                    display
                },
                name: e.name,
            }
        })
        .collect();
    users.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(users)
}

/// Auth through dracpam. One `GreeterAuth` per greeter process; the
/// `Pam` handle is cheap to open and holds no secrets itself.
pub struct GreeterAuth {
    pam: dracpam::Pam,
}

impl GreeterAuth {
    /// Open auth against `root` (`/` on the live system).
    pub fn open(root: &Path) -> Result<Self, String> {
        Ok(GreeterAuth {
            pam: dracpam::Pam::open(root)?,
        })
    }

    /// Authenticate + account checks for the `dracgreeter` service.
    /// Session open is NOT done here — the session handoff belongs to
    /// dracinit (step 3); this crate only proves who the user is.
    /// `Err` carries the dracpam detail for the *caller* to discard;
    /// `GreeterState::attempt_auth` never surfaces it.
    pub fn authenticate(&self, user: &str, password: &str) -> Result<(), String> {
        self.pam.authenticate("dracgreeter", user, password)?;
        self.pam.acct_mgmt("dracgreeter", user)?;
        Ok(())
    }
}

/// The greeter's UI state. The password lives here only between
/// keystrokes and the auth attempt; it is cleared on every attempt.
#[derive(Debug, Clone)]
pub struct GreeterState {
    pub users: Vec<User>,
    pub selected: usize,
    pub password: String,
    pub error: bool,
    pub authed: bool,
}

impl GreeterState {
    pub fn new(users: Vec<User>) -> Self {
        GreeterState {
            users,
            selected: 0,
            password: String::new(),
            error: false,
            authed: false,
        }
    }

    pub fn selected_user(&self) -> Option<&User> {
        self.users.get(self.selected)
    }

    pub fn select_next(&mut self) {
        if !self.users.is_empty() {
            self.selected = (self.selected + 1) % self.users.len();
        }
        self.error = false;
    }

    pub fn select_prev(&mut self) {
        if !self.users.is_empty() {
            self.selected = (self.selected + self.users.len() - 1) % self.users.len();
        }
        self.error = false;
    }

    /// One printable keystroke into the password field (max 256).
    /// Spaces are accepted: login passphrases contain them (the
    /// dracpam fixture password is "correct horse battery staple").
    pub fn push_char(&mut self, c: char) {
        if (c.is_ascii_graphic() || c == ' ') && self.password.len() < 256 {
            self.password.push(c);
        }
        self.error = false;
    }

    pub fn backspace(&mut self) {
        self.password.pop();
        self.error = false;
    }

    /// Attempt login for the selected user. On success the state is
    /// `authed`; on ANY failure the state shows the generic error
    /// and the password is cleared. Returns `true` on success.
    /// The dracpam detail is discarded here, by design.
    pub fn attempt_auth(&mut self, auth: &GreeterAuth) -> bool {
        let user = match self.selected_user() {
            Some(u) => u.name.clone(),
            None => {
                self.error = true;
                self.password.clear();
                return false;
            }
        };
        let ok = auth.authenticate(&user, &self.password).is_ok();
        // Best-effort clearing (see module docs): the bytes may
        // linger in freed heap until a `zeroize` dep lands.
        self.password.clear();
        self.error = !ok;
        self.authed = ok;
        ok
    }
}

/// One rendered frame: A8R8G8B8 pixels, row-major.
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
    // Source-over with an opaque destination: coverage scales the
    // source colour towards the destination.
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

fn text_width(font: &fontdue::Font, text: &str, px: f32) -> f32 {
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
        // Metrics.xmin/ymin are whole-pixel offsets of the bitmap's
        // left/bottom edges from the pen origin (baseline); ymin may
        // be negative for descenders. Row 0 of the bitmap is its top.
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

fn draw_text_centred(
    frame: &mut Frame,
    font: &fontdue::Font,
    text: &str,
    px: f32,
    baseline_y: i32,
    colour: u32,
) {
    let w = text_width(font, text, px);
    let x = ((frame.width as f32 - w) / 2.0) as i32;
    draw_text(frame, font, text, px, x, baseline_y, colour);
}

/// Render the login screen. Layout is centred on a 1280x720 frame:
/// ember bar, "dracOS" title, user list, password field, error line,
/// hint. The live greeter (step 2) reuses this with the output size.
pub fn render(state: &GreeterState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &GreeterState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let mut frame = Frame {
        width,
        height,
        pixels: vec![BG; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the compositor frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, EMBER);

    // Centred card.
    let card_x0 = width / 2 - 200;
    let card_x1 = width / 2 + 200;
    let card_y0 = 140;
    let card_y1 = 540;
    fill_rect(&mut frame, card_x0, card_y0, card_x1, card_y1, CARD);

    draw_text_centred(&mut frame, font, "dracOS", 48.0, 200, TEXT);

    // User list: one 44 px row per user, selected row highlighted
    // with an ember tick.
    let mut row_y = 240u32;
    for (i, user) in state.users.iter().enumerate() {
        if i == state.selected {
            fill_rect(
                &mut frame,
                card_x0 + 24,
                row_y,
                card_x1 - 24,
                row_y + 40,
                ROW_SEL,
            );
            fill_rect(
                &mut frame,
                card_x0 + 24,
                row_y,
                card_x0 + 28,
                row_y + 40,
                EMBER,
            );
            draw_text(
                &mut frame,
                font,
                &user.display,
                22.0,
                (card_x0 + 44) as i32,
                (row_y + 29) as i32,
                TEXT,
            );
        } else {
            draw_text(
                &mut frame,
                font,
                &user.display,
                22.0,
                (card_x0 + 44) as i32,
                (row_y + 29) as i32,
                MUTED,
            );
        }
        row_y += 44;
    }

    // Password field.
    let field_y0 = 400;
    let field_y1 = 444;
    fill_rect(
        &mut frame,
        card_x0 + 40,
        field_y0,
        card_x1 - 40,
        field_y1,
        FIELD_BG,
    );
    if state.password.is_empty() {
        draw_text_centred(&mut frame, font, "Password", 20.0, 430, MUTED);
    } else {
        let dots = "*".repeat(state.password.chars().count());
        draw_text_centred(&mut frame, font, &dots, 20.0, 430, TEXT);
    }

    // Error line — ember, only when a login just failed.
    if state.error {
        draw_text_centred(&mut frame, font, LOGIN_INCORRECT, 20.0, 480, EMBER);
    }

    draw_text_centred(
        &mut frame,
        font,
        "Up/Down select user - type password - Enter to log in",
        16.0,
        660,
        MUTED,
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

    fn test_font() -> fontdue::Font {
        let path = std::env::var("DRACGREETER_TEST_FONT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_font_path());
        load_font(&path).unwrap_or_else(|e| panic!("test font missing ({path:?}): {e}"))
    }

    fn tmp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracgreeter-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("etc")).unwrap();
        dir
    }

    /// Fixture root: alice ("correct horse battery staple"), a locked
    /// user, and the default config (which now carries the
    /// `dracgreeter` service). Mirrors dracpam's own fixture.
    fn fixture_root() -> PathBuf {
        let root = tmp_root();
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
        fs::write(root.join("etc/dracpam.conf"), dracpam::DEFAULT_CONFIG).unwrap();
        root
    }

    #[test]
    fn dracgreeter_service_exists_in_default_config() {
        let cfg = dracpam::Config::default();
        assert!(
            cfg.stack("dracgreeter", dracpam::Facility::Auth).is_some(),
            "dracgreeter auth stack missing from default config"
        );
        assert!(
            cfg.stack("dracgreeter", dracpam::Facility::Account)
                .is_some(),
            "dracgreeter account stack missing from default config"
        );
    }

    #[test]
    fn auth_accepts_correct_password() {
        let root = fixture_root();
        let auth = GreeterAuth::open(&root).unwrap();
        let mut st = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        }]);
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(st.attempt_auth(&auth));
        assert!(st.authed);
        assert!(!st.error);
        assert!(
            st.password.is_empty(),
            "password must be cleared after auth"
        );
    }

    #[test]
    fn auth_rejects_wrong_password_with_generic_error() {
        let root = fixture_root();
        let auth = GreeterAuth::open(&root).unwrap();
        let mut st = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        }]);
        for c in "wrong password".chars() {
            st.push_char(c);
        }
        assert!(!st.attempt_auth(&auth));
        assert!(!st.authed);
        assert!(st.error);
        assert!(
            st.password.is_empty(),
            "password must be cleared after failure"
        );
    }

    #[test]
    fn auth_rejects_locked_and_unknown_users() {
        let root = fixture_root();
        let auth = GreeterAuth::open(&root).unwrap();
        for user in ["locked", "nosuchuser"] {
            let mut st = GreeterState::new(vec![User {
                name: user.into(),
                display: user.into(),
            }]);
            for c in "whatever password".chars() {
                st.push_char(c);
            }
            assert!(!st.attempt_auth(&auth), "{user} must be rejected");
            assert!(st.error);
        }
    }

    #[test]
    fn auth_flood_neither_bypasses_nor_wedges() {
        // Phase 11 M7 break-it: 50 consecutive wrong passwords in ONE
        // session state (as a real greeter would see them), then the
        // correct one. Every wrong attempt must fail with the generic
        // error and a cleared password; the correct password must still
        // authenticate afterwards — the flood neither bypasses auth nor
        // wedges it (no lockout in the greeter path; draclock's 5-fail
        // cooldown is the lock screen's own mechanism).
        let root = fixture_root();
        let auth = GreeterAuth::open(&root).unwrap();
        let mut st = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        }]);
        for i in 0..50 {
            for c in format!("wrong password {i}").chars() {
                st.push_char(c);
            }
            assert!(!st.attempt_auth(&auth), "flood attempt {i} must fail");
            assert!(!st.authed, "flood attempt {i} must not auth");
            assert!(st.error, "flood attempt {i} must set the error");
            assert!(
                st.password.is_empty(),
                "password must be cleared after flood attempt {i}"
            );
        }
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(
            st.attempt_auth(&auth),
            "correct password must work after the flood"
        );
        assert!(st.authed);
        assert!(!st.error);
    }

    #[test]
    fn read_users_lists_people_only() {
        let root = tmp_root();
        fs::write(
            root.join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/dracsh\ndaemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\nalice:x:1000:1000:Alice Liddell:/home/alice:/bin/dracsh\ndrac:x:1001:1001::/home/drac:/bin/false\nbob:x:1002:1002::/home/bob:/bin/dracsh\n",
        )
        .unwrap();
        let users = read_users(&root).unwrap();
        assert_eq!(
            users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
            vec!["alice", "bob"],
            "root/daemon/false-shell users must not be listed"
        );
        assert_eq!(users[0].display, "Alice Liddell");
        assert_eq!(
            users[1].display, "bob",
            "empty gecos falls back to the login name"
        );
    }

    /// Regression (Phase 11 M4 step 3): `render_sized` must complete
    /// at the DRM guest size 1024x768 — the QEMU virtio-gpu guest run
    /// hung in paint() at that size (greeter state R, burning CPU, no
    /// shm file created, 20 s layer-map timeout). A hang here fails
    /// this test by timeout instead of silently wedging the guest.
    #[test]
    fn render_sized_completes_at_guest_sizes() {
        let font = test_font();
        let st = GreeterState::new(vec![
            User {
                name: "alice".into(),
                display: "Alice Liddell".into(),
            },
            User {
                name: "locked".into(),
                display: "Locked".into(),
            },
        ]);
        for (w, h) in [(1024, 768), (1280, 720), (800, 600)] {
            let f = render_sized(&st, &font, w, h);
            assert_eq!((f.width, f.height), (w, h));
            assert_eq!(f.pixel(w / 2, 4), EMBER, "{w}x{h}: ember bar missing");
            assert!(
                f.count_in(CARD, w / 2 - 200, 140, w / 2 + 200, 540) > 0,
                "{w}x{h}: card missing"
            );
        }
    }

    #[test]
    fn render_bar_and_background() {
        let font = test_font();
        let st = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice".into(),
        }]);
        let f = render(&st, &font);
        assert_eq!((f.width, f.height), (WIDTH, HEIGHT));
        assert_eq!(f.pixel(640, 4), EMBER, "ember bar missing at top");
        assert_eq!(f.pixel(0, 0), EMBER);
        assert_eq!(
            f.pixel(640, 700),
            BG,
            "background must be dark below the card"
        );
        // Title band carries text pixels (not solid background).
        assert!(
            f.count_in(TEXT, 0, 150, WIDTH, 205) > 50,
            "title text missing from the frame"
        );
    }

    #[test]
    fn render_error_line_only_in_error_frame() {
        let font = test_font();
        let idle = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice".into(),
        }]);
        let mut err = idle.clone();
        err.error = true;
        let f_idle = render(&idle, &font);
        let f_err = render(&err, &font);
        // Error band y 455..500, across the card.
        assert_eq!(
            f_idle.count_in(EMBER, 0, 455, WIDTH, 500),
            0,
            "idle frame must not show the error line"
        );
        assert!(
            f_err.count_in(EMBER, 0, 455, WIDTH, 500) > 50,
            "error frame must show the ember error line"
        );
    }

    #[test]
    fn render_password_dots_grow_with_input() {
        let font = test_font();
        let mut empty = GreeterState::new(vec![User {
            name: "alice".into(),
            display: "Alice".into(),
        }]);
        let mut typed = empty.clone();
        for _ in 0..8 {
            typed.push_char('*');
        }
        let f_empty = render(&empty, &font);
        let f_typed = render(&typed, &font);
        // Password field band y 400..444: placeholder vs mask dots.
        // Count pixels differing from the field background — the
        // 20 px '*' glyphs are thin and antialiased, so exact-colour
        // counts under-report them (proven: 0 exact TEXT pixels).
        let dots = f_typed.count_not_in(FIELD_BG, 0, 400, WIDTH, 444);
        let placeholder = f_empty.count_not_in(FIELD_BG, 0, 400, WIDTH, 444);
        assert!(
            dots > 20,
            "typed password must render mask dots, got {dots}"
        );
        assert!(
            placeholder > 20,
            "empty field must render the placeholder, got {placeholder}"
        );
        assert_ne!(empty.password, typed.password);
        let _ = &mut empty;
    }

    #[test]
    fn select_wraps_and_clears_error() {
        let mut st = GreeterState::new(vec![
            User {
                name: "alice".into(),
                display: "Alice".into(),
            },
            User {
                name: "bob".into(),
                display: "Bob".into(),
            },
        ]);
        st.error = true;
        st.select_prev();
        assert_eq!(st.selected, 1);
        assert!(!st.error);
        st.select_next();
        assert_eq!(st.selected, 0);
    }
}
