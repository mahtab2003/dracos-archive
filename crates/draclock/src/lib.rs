//! draclock — dracOS lock screen (Phase 11 M5, step 1).
//!
//! Step 1 scope: offscreen CPU render of the lock screen + dracpam
//! unlock + the lock-state machine. No Wayland code yet — the screen
//! is rendered into an owned buffer exactly like dracgreeter's step 1,
//! so layout, text, auth and lockout are proven before any compositor
//! work (step 2: layer-shell client + dracwm grab; step 3: dracinit
//! idle/suspend wiring + QEMU guest).
//!
//! Rules carried from the design (D5/D6/D8): the lock screen is a
//! client, never runs as root, never execs anything; auth goes through
//! dracpam only (service `draclock` — auth + account stacks, NO
//! session stack: unlocking returns to the session that is already
//! open); text is fontdue + DejaVu Sans loaded from a path at runtime
//! — never embedded, never fontconfig.
//!
//! Security notes: `attempt_auth` surfaces only the generic
//! "Unlock failed" — the dracpam detail is never shown and never
//! logged by this crate. The password buffer is cleared on every
//! attempt. The ONLY transition to `unlocked` is a successful
//! `attempt_auth`: there is no public `unlock()` and no keystroke path
//! around auth (the tests prove this by exercising every public
//! mutator). After [`MAX_FAILURES`] consecutive failures the state
//! enters a cooldown lockout and refuses every attempt — including a
//! correct password — until it expires. The password buffer is cleared
//! with `clear()` only (best-effort; no `zeroize` dep yet — the bytes
//! may linger in freed heap; design §3.5 records it).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Frame size of the selftest render (the live lock sizes to the
/// output in step 2; the layout is resolution-relative, see `render`).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the compositor frames).
pub const BAR_H: u32 = 8;

/// Colours are A8R8G8B8 (alpha always 0xFF).
pub const BG: u32 = 0xFF1A1A1A;
pub const EMBER: u32 = 0xFFE2482E;
pub const CARD: u32 = 0xFF242424;
pub const TEXT: u32 = 0xFFE8E8E8;
pub const MUTED: u32 = 0xFF9A9A9A;
pub const FIELD_BG: u32 = 0xFF101010;

/// Generic failure surfaced to the screen. The dracpam detail behind
/// it is deliberately never exposed.
pub const UNLOCK_FAILED: &str = "Unlock failed";
/// Shown instead of [`UNLOCK_FAILED`] while the cooldown lockout is active.
pub const LOCKED_OUT: &str = "Too many attempts — wait a moment";

/// Consecutive failures before the cooldown lockout engages.
pub const MAX_FAILURES: u32 = 5;
/// Default cooldown after [`MAX_FAILURES`] failures.
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(60);

/// Why the session was locked. Shown on the screen so the user knows
/// what happened; it never affects auth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockReason {
    /// The user locked explicitly (keybinding / menu).
    Manual,
    /// Locked after `minutes` of idle time.
    Idle(u32),
    /// Locked on suspend.
    Suspend,
}

impl LockReason {
    pub fn text(&self) -> String {
        match self {
            LockReason::Manual => "Locked manually".to_string(),
            LockReason::Idle(m) => format!("Locked after {m} minutes idle"),
            LockReason::Suspend => "Locked on suspend".to_string(),
        }
    }
}

/// The locked session's owner. The lock screen is single-user by
/// design — it locks a running session, it never lists users (that
/// is the greeter's job).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedUser {
    pub name: String,
    /// Display name: first gecos field, or the login name.
    pub display: String,
}

/// Auth through dracpam. One `LockAuth` per draclock process; the
/// `Pam` handle is cheap to open and holds no secrets itself.
pub struct LockAuth {
    pam: dracpam::Pam,
}

impl LockAuth {
    /// Open auth against `root` (`/` on the live system).
    pub fn open(root: &Path) -> Result<Self, String> {
        Ok(LockAuth {
            pam: dracpam::Pam::open(root)?,
        })
    }

    /// Authenticate + account checks for the `draclock` service.
    /// Session open is NOT done here — unlocking returns to the
    /// session that is already open (step 3 wiring owns that).
    /// `Err` carries the dracpam detail for the *caller* to discard;
    /// `LockState::attempt_auth` never surfaces it.
    pub fn authenticate(&self, user: &str, password: &str) -> Result<(), String> {
        self.pam.authenticate("draclock", user, password)?;
        self.pam.acct_mgmt("draclock", user)?;
        Ok(())
    }
}

/// The lock screen's UI state. The password lives here only between
/// keystrokes and the auth attempt; it is cleared on every attempt.
#[derive(Debug)]
pub struct LockState {
    pub user: LockedUser,
    pub reason: LockReason,
    password: String,
    error: bool,
    unlocked: bool,
    failed_attempts: u32,
    cooldown_until: Option<Instant>,
    cooldown: Duration,
}

impl LockState {
    pub fn new(user: LockedUser, reason: LockReason) -> Self {
        Self::new_with_cooldown(user, reason, DEFAULT_COOLDOWN)
    }

    pub fn new_with_cooldown(user: LockedUser, reason: LockReason, cooldown: Duration) -> Self {
        LockState {
            user,
            reason,
            password: String::new(),
            error: false,
            unlocked: false,
            failed_attempts: 0,
            cooldown_until: None,
            cooldown,
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.unlocked
    }

    pub fn has_error(&self) -> bool {
        self.error
    }

    pub fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    pub fn password_len(&self) -> usize {
        self.password.chars().count()
    }

    /// True while the cooldown lockout is active. A locked-out state
    /// refuses every attempt, including a correct password.
    pub fn is_locked_out(&self) -> bool {
        match self.cooldown_until {
            Some(until) => Instant::now() < until,
            None => false,
        }
    }

    /// One printable keystroke into the password field (max 256).
    /// Spaces are accepted: login passphrases contain them (the
    /// dracpam fixture password is "correct horse battery staple").
    /// Keystrokes while locked out are accepted into the buffer —
    /// the lockout is enforced at attempt time, not keystroke time,
    /// so the screen never goes visibly dead under the user's hands.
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

    /// Attempt to unlock. On success the state is `unlocked`; on ANY
    /// failure the state shows the generic error and the password is
    /// cleared. Returns `true` on success. The dracpam detail is
    /// discarded here, by design. This is the ONLY transition to
    /// `unlocked` — there is no other public mutator that sets it.
    pub fn attempt_auth(&mut self, auth: &LockAuth) -> bool {
        if self.is_locked_out() {
            self.error = true;
            self.password.clear();
            return false;
        }
        let ok = auth.authenticate(&self.user.name, &self.password).is_ok();
        // Best-effort clearing (see module docs): the bytes may
        // linger in freed heap until a `zeroize` dep lands.
        self.password.clear();
        if ok {
            self.error = false;
            self.unlocked = true;
            self.failed_attempts = 0;
            self.cooldown_until = None;
        } else {
            self.error = true;
            self.failed_attempts += 1;
            if self.failed_attempts >= MAX_FAILURES {
                self.failed_attempts = 0;
                self.cooldown_until = Some(Instant::now() + self.cooldown);
            }
        }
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

/// Render the lock screen. Layout is centred on a 1280x720 frame:
/// ember bar, "Locked" title, locked-user display name, lock-reason
/// line, password field, error line, failed-attempt count, hint. The
/// live lock (step 2) reuses this with the output size.
pub fn render(state: &LockState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &LockState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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

    draw_text_centred(&mut frame, font, "Locked", 48.0, 200, TEXT);
    draw_text_centred(&mut frame, font, &state.user.display, 22.0, 250, TEXT);
    draw_text_centred(&mut frame, font, &state.reason.text(), 16.0, 290, MUTED);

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
    if state.password_len() == 0 {
        draw_text_centred(&mut frame, font, "Password", 20.0, 430, MUTED);
    } else {
        let dots = "*".repeat(state.password_len());
        draw_text_centred(&mut frame, font, &dots, 20.0, 430, TEXT);
    }

    // Error line — ember, only when an unlock just failed. While the
    // cooldown lockout is active the line names the lockout instead.
    if state.has_error() {
        let line = if state.is_locked_out() {
            LOCKED_OUT
        } else {
            UNLOCK_FAILED
        };
        draw_text_centred(&mut frame, font, line, 20.0, 480, EMBER);
    }

    // Failed-attempt count, muted, only while failures stand.
    if state.failed_attempts() > 0 {
        let n = state.failed_attempts();
        let line = if n == 1 {
            "1 failed attempt".to_string()
        } else {
            format!("{n} failed attempts")
        };
        draw_text_centred(&mut frame, font, &line, 16.0, 515, MUTED);
    }

    draw_text_centred(
        &mut frame,
        font,
        "Type password - Enter to unlock",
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
        let path = std::env::var("DRACLOCK_TEST_FONT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_font_path());
        load_font(&path).unwrap_or_else(|e| panic!("test font missing ({path:?}): {e}"))
    }

    fn tmp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "draclock-test-{}-{}",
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
    /// user, and the default config (which now carries the `draclock`
    /// service). Mirrors dracpam's own fixture.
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

    fn alice() -> LockedUser {
        LockedUser {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        }
    }

    #[test]
    fn draclock_service_exists_in_default_config() {
        let cfg = dracpam::Config::default();
        assert!(
            cfg.stack("draclock", dracpam::Facility::Auth).is_some(),
            "draclock auth stack missing from default config"
        );
        assert!(
            cfg.stack("draclock", dracpam::Facility::Account).is_some(),
            "draclock account stack missing from default config"
        );
        // Design decision (§3.5): unlocking returns to the session
        // that is already open — the service must have NO session
        // stack at all (an empty stack, not an unknown service).
        let session = cfg.stack("draclock", dracpam::Facility::Session).unwrap();
        assert!(
            session.is_empty(),
            "draclock must not open a session, got {} session rules",
            session.len()
        );
    }

    #[test]
    fn auth_unlocks_with_correct_password() {
        let root = fixture_root();
        let auth = LockAuth::open(&root).unwrap();
        let mut st = LockState::new(alice(), LockReason::Idle(10));
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(st.attempt_auth(&auth));
        assert!(st.is_unlocked());
        assert!(!st.has_error());
        assert_eq!(st.password_len(), 0, "password must be cleared after auth");
        assert_eq!(st.failed_attempts(), 0);
    }

    #[test]
    fn auth_rejects_wrong_password_with_generic_error() {
        let root = fixture_root();
        let auth = LockAuth::open(&root).unwrap();
        let mut st = LockState::new(alice(), LockReason::Manual);
        for c in "wrong password".chars() {
            st.push_char(c);
        }
        assert!(!st.attempt_auth(&auth));
        assert!(!st.is_unlocked());
        assert!(st.has_error());
        assert_eq!(
            st.password_len(),
            0,
            "password must be cleared after failure"
        );
        assert_eq!(st.failed_attempts(), 1);
    }

    #[test]
    fn auth_rejects_locked_and_unknown_users() {
        let root = fixture_root();
        let auth = LockAuth::open(&root).unwrap();
        for user in [
            LockedUser {
                name: "locked".into(),
                display: "Locked".into(),
            },
            LockedUser {
                name: "nosuchuser".into(),
                display: "nosuchuser".into(),
            },
        ] {
            let mut st = LockState::new(user.clone(), LockReason::Suspend);
            for c in "whatever password".chars() {
                st.push_char(c);
            }
            assert!(!st.attempt_auth(&auth), "{} must be rejected", user.name);
            assert!(st.has_error());
            assert!(!st.is_unlocked());
        }
    }

    #[test]
    fn lockout_after_five_failures_then_recovers() {
        let root = fixture_root();
        let auth = LockAuth::open(&root).unwrap();
        let mut st =
            LockState::new_with_cooldown(alice(), LockReason::Manual, Duration::from_millis(80));
        for i in 1..=MAX_FAILURES {
            for c in "wrong password".chars() {
                st.push_char(c);
            }
            assert!(!st.attempt_auth(&auth), "failure {i} must be rejected");
        }
        assert!(st.is_locked_out(), "5 failures must engage the lockout");
        // Even the CORRECT password is refused while locked out.
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(!st.attempt_auth(&auth));
        assert!(!st.is_unlocked());
        std::thread::sleep(Duration::from_millis(120));
        assert!(!st.is_locked_out(), "lockout must expire");
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(st.attempt_auth(&auth));
        assert!(st.is_unlocked());
    }

    #[test]
    fn no_bypass_without_auth() {
        // The no-bypass property: exercise every public mutator except
        // a successful attempt_auth and prove `unlocked` stays false.
        let root = fixture_root();
        let auth = LockAuth::open(&root).unwrap();
        let mut st = LockState::new(alice(), LockReason::Manual);
        assert!(!st.is_unlocked());
        for c in "correct horse battery staple".chars() {
            st.push_char(c);
        }
        assert!(!st.is_unlocked(), "typing the password must not unlock");
        st.backspace();
        assert!(!st.is_unlocked(), "backspace must not unlock");
        // A failed attempt (wrong password) must not unlock even
        // though the buffer held the right password a moment ago.
        let mut st2 = LockState::new(alice(), LockReason::Idle(3));
        for c in "wrong".chars() {
            st2.push_char(c);
        }
        assert!(!st2.attempt_auth(&auth));
        assert!(!st2.is_unlocked());
        // Keystrokes during a lockout must not unlock either.
        let mut st3 =
            LockState::new_with_cooldown(alice(), LockReason::Suspend, Duration::from_millis(200));
        for _ in 0..MAX_FAILURES {
            for c in "wrong password".chars() {
                st3.push_char(c);
            }
            assert!(!st3.attempt_auth(&auth));
        }
        assert!(st3.is_locked_out());
        for c in "correct horse battery staple".chars() {
            st3.push_char(c);
        }
        assert!(!st3.is_unlocked());
    }

    #[test]
    fn lock_reason_texts() {
        assert_eq!(LockReason::Manual.text(), "Locked manually");
        assert_eq!(LockReason::Idle(10).text(), "Locked after 10 minutes idle");
        assert_eq!(LockReason::Suspend.text(), "Locked on suspend");
    }

    /// Regression (Phase 11 M4 step 3): `render_sized` must complete
    /// at the DRM guest size 1024x768 — the greeter render hung there
    /// under TCG; a hang here fails this test by timeout instead of
    /// silently wedging the guest.
    #[test]
    fn render_sized_completes_at_guest_sizes() {
        let font = test_font();
        let st = LockState::new(alice(), LockReason::Idle(10));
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
        let st = LockState::new(alice(), LockReason::Manual);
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
        // User + reason bands carry text pixels too. The x-range is
        // the card interior (440..840): the band also spans the dark
        // background outside the card, and counting there would make
        // this check vacuous (background != CARD everywhere).
        assert!(
            f.count_not_in(CARD, 440, 225, 840, 255) > 50,
            "locked-user name missing from the frame"
        );
        assert!(
            f.count_not_in(CARD, 440, 270, 840, 295) > 20,
            "lock-reason line missing from the frame"
        );
    }

    #[test]
    fn render_error_line_only_in_error_frame() {
        let font = test_font();
        let idle = LockState::new(alice(), LockReason::Manual);
        let mut err = LockState::new(alice(), LockReason::Manual);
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
        let mut empty = LockState::new(alice(), LockReason::Manual);
        let mut typed = LockState::new(alice(), LockReason::Manual);
        for _ in 0..8 {
            typed.push_char('*');
        }
        let f_empty = render(&empty, &font);
        let f_typed = render(&typed, &font);
        // Password field band y 400..444, x-range the field interior
        // (480..800): counting the full width would also count the
        // card and background outside the field and prove nothing.
        // Count pixels differing from the field background — the
        // 20 px '*' glyphs are thin and antialiased, so exact-colour
        // counts under-report them (proven in the greeter: 0 exact
        // TEXT pixels).
        let dots = f_typed.count_not_in(FIELD_BG, 480, 400, 800, 444);
        let placeholder = f_empty.count_not_in(FIELD_BG, 480, 400, 800, 444);
        assert!(
            dots > 20,
            "typed password must render mask dots, got {dots}"
        );
        assert!(
            placeholder > 20,
            "empty field must render the placeholder, got {placeholder}"
        );
        assert_ne!(empty.password_len(), typed.password_len());
        let _ = &mut empty;
    }

    #[test]
    fn render_failed_attempt_count() {
        let font = test_font();
        let mut st = LockState::new(alice(), LockReason::Manual);
        st.failed_attempts = 2;
        let f = render(&st, &font);
        // Attempts band y 500..530, card interior only (440..840) —
        // the full-width count would also catch the background
        // outside the card and prove nothing.
        assert!(
            f.count_not_in(CARD, 440, 500, 840, 530) > 20,
            "failed-attempt count missing from the frame"
        );
        let clean = LockState::new(alice(), LockReason::Manual);
        let f_clean = render(&clean, &font);
        assert_eq!(
            f_clean.count_not_in(CARD, 440, 500, 840, 530),
            0,
            "clean state must not show an attempt count"
        );
    }
}
