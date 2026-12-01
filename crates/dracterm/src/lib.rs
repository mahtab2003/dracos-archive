//! `dracterm` — the dracOS graphical terminal, skeleton
//! (Phase 12 M4 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the terminal window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans Mono and dumped as a PNG,
//! so the screenshot gate has a terminal image before any live
//! Wayland work.
//!
//! The shell is REAL: `spawn_pty` puts the real `dracsh` on a
//! PTY (libc `openpty` + fork/exec, design D6 — the same
//! mechanism dracinit's getty uses to put a shell on a tty),
//! and `TermState` parses the PTY byte stream into a screen
//! grid + scrollback. Typed input is echoed by the real shell
//! (dracsh's line editor redraws the prompt + line itself in
//! raw mode), and command output is printed by the real shell.
//! A terminal that does not run a real shell is a stub, not a
//! terminal.
//!
//! Debt (recorded, not hidden): SGR colour sequences are parsed
//! and ignored — the render is monochrome text; there is no
//! scrollback key yet (Shift+PageUp is step-2 work); the font
//! is DejaVu Sans Mono from a path, never embedded.

use std::ffi::CString;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};

use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// First text baseline (below the title + meta line).
pub const TEXT_Y0: u32 = 116;
/// Text line height.
pub const LINE_DY: u32 = 26;
/// Last text baseline (the footer sits below it).
pub const TEXT_Y_MAX: u32 = 668;
/// Footer baseline (fixed position, never pushed off).
pub const FOOTER_Y: u32 = 690;
/// Monospace text size.
pub const FONT_PX: f32 = 20.0;
/// PTY / screen grid size. The frame fits 22 text lines, so
/// the screen is 80x22 — every screen row is always visible,
/// never cut by the window.
pub const COLS: usize = 80;
pub const ROWS: usize = 22;
/// Scrollback cap: oldest lines are evicted past this.
pub const SCROLLBACK_CAP: usize = 1000;
/// Visible text lines in a 1280x720 frame.
pub const MAX_LINES: usize = ((TEXT_Y_MAX - TEXT_Y0) / LINE_DY + 1) as usize;

/// Terminal state: one screen grid + scrollback + cursor.
pub struct TermState {
    pub theme: Theme,
    pub cols: usize,
    pub rows: usize,
    pub screen: Vec<Vec<char>>,
    pub scrollback: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    /// The shell program (shown in the meta + footer lines).
    pub shell: String,
    /// Bytes of a UTF-8 character split across `feed_bytes` calls.
    pending: Vec<u8>,
}

impl TermState {
    pub fn new(theme: Theme, shell: &str) -> TermState {
        TermState {
            theme,
            cols: COLS,
            rows: ROWS,
            screen: vec![vec![' '; COLS]; ROWS],
            scrollback: Vec::new(),
            cursor_row: 0,
            cursor_col: 0,
            shell: shell.to_string(),
            pending: Vec::new(),
        }
    }

    /// Scrollback + screen rows, trailing spaces trimmed — the
    /// lines the render draws, oldest first.
    pub fn all_lines(&self) -> Vec<String> {
        let mut out: Vec<String> = self.scrollback.clone();
        for row in &self.screen {
            let s: String = row.iter().collect();
            out.push(s.trim_end().to_string());
        }
        out
    }

    /// Total lines (scrollback + screen).
    pub fn line_count(&self) -> usize {
        self.scrollback.len() + self.screen.len()
    }

    /// True when `needle` appears in any line (the selftest's
    /// marker proof: the shell really printed it).
    pub fn contains(&self, needle: &str) -> bool {
        self.all_lines().iter().any(|l| l.contains(needle))
    }

    /// The lines the render draws for a frame of `height`, plus
    /// the cursor's row inside that window (None when the
    /// cursor is above the window — it cannot be, the window
    /// is bottom-aligned on the screen). The render shows the
    /// SCREEN, bottom-aligned: scrolled-off lines live in
    /// `scrollback` and are not drawn until a scrollback key
    /// exists (step-2 work).
    pub fn visible_lines(&self, height: u32) -> (Vec<String>, Option<usize>) {
        let max_lines = (((height.saturating_sub(48 + TEXT_Y0)) / LINE_DY) + 1) as usize;
        let screen_lines: Vec<String> = self
            .screen
            .iter()
            .map(|row| {
                let s: String = row.iter().collect();
                s.trim_end().to_string()
            })
            .collect();
        let skip = screen_lines.len().saturating_sub(max_lines);
        let lines: Vec<String> = screen_lines.iter().skip(skip).cloned().collect();
        let cursor_row = self.cursor_row.checked_sub(skip);
        (lines, cursor_row)
    }

    /// Feed raw PTY bytes. UTF-8 characters split across calls
    /// are held in `pending` and decoded whole — never replaced
    /// with U+FFFD mid-character.
    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        let mut i = 0;
        let buf = std::mem::take(&mut self.pending);
        while i < buf.len() {
            match std::str::from_utf8(&buf[i..]) {
                Ok(s) => {
                    self.feed_str(s);
                    i = buf.len();
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        // SAFETY: `valid_up_to` is a char boundary.
                        let s = unsafe { std::str::from_utf8_unchecked(&buf[i..i + valid]) };
                        self.feed_str(s);
                        i += valid;
                    }
                    match e.error_len() {
                        Some(len) => {
                            // Invalid byte: show it as U+FFFD and move on.
                            self.put_char('\u{FFFD}');
                            i += len;
                        }
                        None => {
                            // Incomplete character at the end: hold it.
                            self.pending = buf[i..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Feed decoded text through the VT state machine.
    pub fn feed_str(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => {
                    // ESC [ ... final — CSI only; anything else
                    // is swallowed (dracsh emits no other escapes).
                    if chars.peek() == Some(&'[') {
                        chars.next();
                        let mut params = String::new();
                        let mut final_byte = None;
                        for c2 in chars.by_ref() {
                            if ('\x40'..='\x7e').contains(&c2) {
                                final_byte = Some(c2);
                                break;
                            }
                            params.push(c2);
                        }
                        if let Some(f) = final_byte {
                            self.apply_csi(&params, f);
                        }
                    }
                }
                '\r' => self.cursor_col = 0,
                '\n' => self.newline(),
                '\x08' => {
                    self.cursor_col = self.cursor_col.saturating_sub(1);
                }
                '\x07' => {} // BEL: ignored, no bell in this phase.
                '\t' => {
                    let next = (self.cursor_col / 8 + 1) * 8;
                    while self.cursor_col < next.min(self.cols) {
                        self.put_char(' ');
                    }
                }
                _ => self.put_char(c),
            }
        }
    }

    fn apply_csi(&mut self, params: &str, final_byte: char) {
        // Parameters are `;`-separated numbers; a missing number
        // means the default (1 for moves, 0 for erase).
        let nums: Vec<i32> = params
            .split(';')
            .map(|p| p.parse::<i32>().unwrap_or(0))
            .collect();
        let n = |default: i32| -> i32 {
            let v = nums.first().copied().unwrap_or(0);
            if v == 0 {
                default
            } else {
                v
            }
        };
        match final_byte {
            'A' => {
                self.cursor_row = self.cursor_row.saturating_sub(n(1) as usize);
            }
            'B' => {
                self.cursor_row = (self.cursor_row + n(1) as usize).min(self.rows - 1);
            }
            'C' => {
                self.cursor_col = (self.cursor_col + n(1) as usize).min(self.cols - 1);
            }
            'D' => {
                self.cursor_col = self.cursor_col.saturating_sub(n(1) as usize);
            }
            'G' => {
                self.cursor_col = (n(1) as usize).saturating_sub(1).min(self.cols - 1);
            }
            'd' => {
                self.cursor_row = (n(1) as usize).saturating_sub(1).min(self.rows - 1);
            }
            'H' | 'f' => {
                let row = nums.first().copied().unwrap_or(0);
                let col = nums.get(1).copied().unwrap_or(0);
                self.cursor_row = (row.max(1) as usize - 1).min(self.rows - 1);
                self.cursor_col = (col.max(1) as usize - 1).min(self.cols - 1);
            }
            'K' => {
                // Erase in line: 0 = cursor to end (default),
                // 1 = start to cursor, 2 = whole line.
                let mode = nums.first().copied().unwrap_or(0);
                let row = self.cursor_row;
                match mode {
                    1 => {
                        for x in 0..=self.cursor_col.min(self.cols - 1) {
                            self.screen[row][x] = ' ';
                        }
                    }
                    2 => {
                        for x in 0..self.cols {
                            self.screen[row][x] = ' ';
                        }
                    }
                    _ => {
                        for x in self.cursor_col..self.cols {
                            self.screen[row][x] = ' ';
                        }
                    }
                }
            }
            'J' => {
                // Erase in display: 0 = cursor to end (default),
                // 2 = whole screen (scrollback kept).
                let mode = nums.first().copied().unwrap_or(0);
                if mode == 2 {
                    for row in self.screen.iter_mut() {
                        row.fill(' ');
                    }
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                } else if mode == 0 {
                    let (r, c) = (self.cursor_row, self.cursor_col);
                    for x in c..self.cols {
                        self.screen[r][x] = ' ';
                    }
                    for row in self.screen.iter_mut().skip(r + 1) {
                        row.fill(' ');
                    }
                }
            }
            'm' => {}       // SGR: parsed and ignored (no colour yet).
            's' | 'u' => {} // Save/restore cursor: not tracked yet.
            _ => {}         // Unknown CSI: ignored, never an error.
        }
    }

    fn put_char(&mut self, c: char) {
        if self.cursor_col >= self.cols {
            self.newline();
        }
        let (r, col) = (self.cursor_row, self.cursor_col);
        self.screen[r][col] = c;
        self.cursor_col += 1;
    }

    fn newline(&mut self) {
        self.cursor_col = 0;
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            // Scroll: the top row moves to scrollback.
            let top: String = self.screen[0].iter().collect();
            self.scrollback.push(top.trim_end().to_string());
            if self.scrollback.len() > SCROLLBACK_CAP {
                let excess = self.scrollback.len() - SCROLLBACK_CAP;
                self.scrollback.drain(..excess);
            }
            self.screen.remove(0);
            self.screen.push(vec![' '; self.cols]);
        }
    }
}

/// A child process on a PTY: the master fd + the child pid.
pub struct Pty {
    pub master: RawFd,
    pub child: Option<i32>,
}

const TIOCSCTTY: libc::c_ulong = 0x540E;

/// Spawn `program` on a fresh PTY sized `cols` x `rows`,
/// with `envs` set in the child before exec. The parent keeps
/// the master fd (non-blocking); the child gets the slave as
/// its controlling terminal on 0/1/2.
pub fn spawn_pty(
    program: &str,
    args: &[String],
    cols: u16,
    rows: u16,
    envs: &[(&str, &str)],
) -> Result<Pty, String> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &ws,
        )
    };
    if rc != 0 || master < 0 || slave < 0 {
        return Err(format!(
            "openpty failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // Non-blocking master so `drain` never blocks the caller.
    unsafe {
        let flags = libc::fcntl(master, libc::F_GETFL);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
        return Err(format!("fork failed: {}", std::io::Error::last_os_error()));
    }
    if pid == 0 {
        // Child: new session, the slave as controlling tty,
        // stdio onto it, then exec. On failure exit 127 (the
        // parent sees the child die; nothing is printed here
        // because the slave may not be set up yet).
        unsafe {
            libc::setsid();
            libc::ioctl(slave, TIOCSCTTY, 0);
            libc::dup2(slave, 0);
            libc::dup2(slave, 1);
            libc::dup2(slave, 2);
            if slave > 2 {
                libc::close(slave);
            }
            libc::close(master);
            for (k, v) in envs {
                if let (Ok(k), Ok(v)) = (CString::new(*k), CString::new(*v)) {
                    libc::setenv(k.as_ptr(), v.as_ptr(), 1);
                }
            }
            let prog = CString::new(program).unwrap_or_else(|_| CString::new("").unwrap());
            let mut argv: Vec<CString> = vec![prog.clone()];
            for a in args {
                if let Ok(c) = CString::new(a.as_str()) {
                    argv.push(c);
                }
            }
            let mut ptrs: Vec<*const libc::c_char> = argv.iter().map(|c| c.as_ptr()).collect();
            ptrs.push(std::ptr::null());
            libc::execvp(prog.as_ptr(), ptrs.as_ptr());
            libc::_exit(127);
        }
    }
    unsafe {
        libc::close(slave);
    }
    Ok(Pty {
        master,
        child: Some(pid),
    })
}

impl Pty {
    /// Write bytes to the child's stdin (the PTY master).
    pub fn write_all(&self, data: &[u8]) -> Result<(), String> {
        let mut off = 0;
        while off < data.len() {
            let n = unsafe {
                libc::write(
                    self.master,
                    data[off..].as_ptr() as *const libc::c_void,
                    data.len() - off,
                )
            };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(format!("pty write failed: {e}"));
            }
            off += n as usize;
        }
        Ok(())
    }

    /// Drain everything currently readable, waiting at most
    /// `timeout_ms` in total. Returns the bytes read (empty
    /// when nothing arrived — not an error).
    pub fn drain(&self, timeout_ms: u64) -> Vec<u8> {
        let mut out = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        let mut buf = [0u8; 4096];
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let mut pfd = libc::pollfd {
                fd: self.master,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, left.as_millis() as libc::c_int) };
            if rc <= 0 {
                break; // Timeout (0) or error (-1): nothing more.
            }
            let n = unsafe {
                libc::read(
                    self.master,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n > 0 {
                out.extend_from_slice(&buf[..n as usize]);
            } else {
                break; // EOF (EIO when the child exits) or EAGAIN.
            }
        }
        out
    }

    /// `Some(status)` when the child has exited (reaped);
    /// `None` while it is still running.
    pub fn try_wait(&mut self) -> Option<i32> {
        let pid = self.child?;
        let mut status: libc::c_int = 0;
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid {
            self.child = None;
            Some(status)
        } else {
            None
        }
    }

    /// Kill the child (SIGKILL) and reap it. A no-op when the
    /// child already exited.
    pub fn kill(&mut self) {
        if let Some(pid) = self.child {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                let mut status: libc::c_int = 0;
                libc::waitpid(pid, &mut status, 0);
            }
            self.child = None;
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if self.master >= 0 {
            unsafe {
                libc::close(self.master);
            }
            self.master = -1;
        }
        self.kill();
    }
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/
/// settings/file-manager frames.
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

/// Load a fontdue font from a path (DejaVu Sans Mono in this phase).
pub fn load_font(path: &Path) -> Result<fontdue::Font, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("cannot read font {}: {e}", path.display()))?;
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

/// Y of the text baseline for visible row `i` (0-based).
pub fn line_baseline(i: usize) -> u32 {
    TEXT_Y0 + i as u32 * LINE_DY
}

/// Meta line: shell path + grid size + line count.
pub fn meta_line(state: &TermState) -> String {
    format!(
        "{} · {}x{} · {} lines",
        state.shell,
        state.cols,
        state.rows,
        state.line_count()
    )
}

/// Footer line: the shell path + the scrollback count.
pub fn footer_line(state: &TermState) -> String {
    format!(
        "{} · scrollback {} lines (cap {})",
        state.shell,
        state.scrollback.len(),
        SCROLLBACK_CAP
    )
}

pub fn render(state: &TermState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &TermState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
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

    // Title + meta line.
    draw_text(
        &mut frame,
        font,
        "Terminal",
        28.0,
        CONTENT_X as i32,
        64,
        text,
    );
    draw_text(
        &mut frame,
        font,
        &meta_line(state),
        16.0,
        CONTENT_X as i32,
        92,
        muted,
    );

    // Scrollback / screen lines (the last window-full of them).
    let (lines, cursor_row) = state.visible_lines(height);
    for (i, line) in lines.iter().enumerate() {
        let y = line_baseline(i);
        if y > TEXT_Y_MAX {
            break;
        }
        draw_text(
            &mut frame,
            font,
            line,
            FONT_PX,
            CONTENT_X as i32,
            y as i32,
            text,
        );
    }
    // Cursor block: a filled accent rectangle on the cursor
    // cell (mono advance, so it sits on its character).
    if let Some(row) = cursor_row {
        let y = line_baseline(row);
        if y <= TEXT_Y_MAX {
            let cell_w = font.rasterize('M', FONT_PX).0.advance_width as u32;
            let line = lines.get(row).cloned().unwrap_or_default();
            let before: String = line.chars().take(state.cursor_col).collect();
            let cx = CONTENT_X + text_width(font, &before, FONT_PX) as u32;
            fill_rect(&mut frame, cx, y - 20, cx + cell_w.max(8), y + 2, accent);
        }
    }

    // Fixed-position footer: never pushed off by a long scrollback.
    draw_text(
        &mut frame,
        font,
        &footer_line(state),
        16.0,
        CONTENT_X as i32,
        FOOTER_Y as i32,
        muted,
    );
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans Mono).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf")
}

/// Default shell: the debug build next to this binary when it
/// exists (the compositor runs its tests from `build/phase12`,
/// so a cwd-relative path would miss it), else the workspace
/// debug build, else `dracsh` on PATH (the guest's /bin/dracsh).
/// Shared by the selftest and the live client.
pub fn default_shell_path() -> String {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("dracsh");
        if sibling.exists() {
            return sibling.to_string_lossy().into_owned();
        }
    }
    let debug = PathBuf::from("target/debug/dracsh");
    if debug.exists() {
        return debug.to_string_lossy().into_owned();
    }
    "dracsh".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans Mono must exist on the VPS")
    }

    fn seeded() -> TermState {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("dracos$ echo hello\nhello\ndracos$ ");
        s
    }

    #[test]
    fn pty_spawn_cat_echoes_input() {
        // The lib-test PTY proof uses /bin/cat, never dracsh:
        // the lib tests must not depend on dracsh being built.
        let mut pty = spawn_pty("/bin/cat", &[], 80, 24, &[]).expect("spawn /bin/cat");
        pty.write_all(b"hello-pty\n").expect("write");
        let mut got = Vec::new();
        for _ in 0..50 {
            got.extend_from_slice(&pty.drain(100));
            if got.windows(9).any(|w| w == b"hello-pty") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            got.windows(9).any(|w| w == b"hello-pty"),
            "cat did not echo: {got:?}"
        );
        assert!(pty.try_wait().is_none(), "cat must still run");
        pty.kill();
        assert!(pty.child.is_none(), "kill must reap the child");
    }

    #[test]
    fn pty_spawn_missing_program_errors() {
        let r = spawn_pty("/nonexistent-dracterm-prog", &[], 80, 24, &[]);
        // openpty succeeds; the child exits 127 on exec failure.
        // Either an error here or a quick exit is acceptable proof
        // that the failure is visible, never a hang.
        match r {
            Err(_) => {}
            Ok(mut pty) => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = pty.drain(100);
                assert!(
                    pty.try_wait().is_some(),
                    "missing program must exit, not run"
                );
            }
        }
    }

    #[test]
    fn feed_crlf_creates_lines() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("one\r\ntwo\nthree");
        let lines = s.all_lines();
        assert_eq!(lines[0], "one");
        assert_eq!(lines[1], "two");
        assert_eq!(lines[2], "three");
        assert_eq!((s.cursor_row, s.cursor_col), (2, 5));
    }

    #[test]
    fn feed_backspace_moves_cursor_and_overwrites() {
        // BS moves the cursor left; it does not erase. The
        // next character overwrites what was there.
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("abc\x08\x08X");
        assert_eq!(s.all_lines()[0], "aXc");
        assert_eq!(s.cursor_col, 2);
    }

    #[test]
    fn feed_tab_expands_to_multiple_of_8() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("ab\tX");
        assert_eq!(s.all_lines()[0], "ab      X");
        assert_eq!(s.cursor_col, 9);
    }

    #[test]
    fn feed_csi_erase_line_rewrites_row() {
        // The dracsh redraw pattern: prompt + line, then CR +
        // erase + prompt + longer line. The row must hold the
        // longer line, never both.
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("dracos$ ec");
        s.feed_str("\r\x1b[Kdracos$ echo hi\n");
        assert_eq!(s.all_lines()[0], "dracos$ echo hi");
        assert_eq!(s.cursor_row, 1);
    }

    #[test]
    fn feed_csi_cursor_moves_reposition() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("abcd\x1b[2DX");
        assert_eq!(s.all_lines()[0], "abXd");
        s.feed_str("\x1b[A");
        assert_eq!(s.cursor_row, 0);
        s.feed_str("\x1b[1;5H");
        assert_eq!((s.cursor_row, s.cursor_col), (0, 4));
    }

    #[test]
    fn feed_sgr_is_ignored_not_an_error() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("\x1b[1;32mgreen\x1b[0m plain");
        assert_eq!(s.all_lines()[0], "green plain");
    }

    #[test]
    fn feed_clear_screen_keeps_scrollback() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\nline11\nline12\nline13\nline14\nline15\nline16\nline17\nline18\nline19\nline20\nline21\nline22\nline23\nline24\nline25\n");
        assert!(!s.scrollback.is_empty(), "25 lines must scroll");
        let before = s.scrollback.len();
        s.feed_str("\x1b[2J\x1b[Hafter");
        assert_eq!(s.scrollback.len(), before, "clear keeps scrollback");
        assert_eq!(s.all_lines()[0], "line1");
        assert!(s.contains("after"));
    }

    #[test]
    fn feed_long_line_wraps_at_cols() {
        let mut s = TermState::new(theme(), "dracsh");
        let long = "x".repeat(100);
        s.feed_str(&long);
        let lines = s.all_lines();
        assert_eq!(lines[0].len(), COLS);
        assert_eq!(lines[1].len(), 20);
        assert_eq!(s.cursor_row, 1);
        assert_eq!(s.cursor_col, 20);
    }

    #[test]
    fn feed_scrollback_cap_evicts_oldest() {
        let mut s = TermState::new(theme(), "dracsh");
        for i in 0..(SCROLLBACK_CAP + ROWS + 10) {
            s.feed_str(&format!("line {i:04}\n"));
        }
        assert_eq!(s.scrollback.len(), SCROLLBACK_CAP);
        assert!(!s.contains("line 0000"), "the oldest line must be evicted");
        assert!(s.contains(&format!("line {:04}", SCROLLBACK_CAP + ROWS + 9)));
    }

    #[test]
    fn flood_ten_thousand_lines_in_one_chunk_caps_scrollback() {
        // Break-it (Phase 12 M6): a flood — 10,000 lines arriving in
        // one feed, the shape a runaway program produces — must cap
        // the scrollback at SCROLLBACK_CAP, evict the oldest lines,
        // and still render (no unbounded growth, no panic).
        let mut s = TermState::new(theme(), "dracsh");
        let mut flood = String::with_capacity(10_000 * 13);
        for i in 0..10_000 {
            flood.push_str(&format!("flood {i:04}\n"));
        }
        s.feed_bytes(flood.as_bytes());
        assert_eq!(s.scrollback.len(), SCROLLBACK_CAP);
        assert!(
            !s.contains("flood 0000"),
            "the oldest flood line must be evicted"
        );
        assert!(s.contains("flood 9999"));
        let frame = render(&s, &test_font());
        assert_eq!(frame.pixels.len(), 1280 * 720);
    }

    #[test]
    fn feed_bytes_holds_split_utf8() {
        let mut s = TermState::new(theme(), "dracsh");
        let snowman = "☃".as_bytes(); // 3 bytes: E2 98 83
        s.feed_bytes(&snowman[..1]);
        assert_eq!(s.all_lines()[0], "", "split char must not render yet");
        s.feed_bytes(&snowman[1..]);
        assert_eq!(s.all_lines()[0], "☃");
    }

    #[test]
    fn feed_cursor_position_after_prompt() {
        let s = seeded();
        // "dracos$ " is 8 characters.
        assert_eq!((s.cursor_row, s.cursor_col), (2, 8));
        assert!(s.contains("hello"));
    }

    #[test]
    fn completed_lines_are_scrollback_plus_rows_above_cursor() {
        // The live client's TERM-LINE proof relies on this: a
        // line is complete once the cursor has moved past it.
        // Before Return, nothing is complete (the command is
        // still on the cursor's row); after the output + fresh
        // prompt, the command row and the output row are.
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str("dracos$ echo hi");
        assert_eq!(s.scrollback.len() + s.cursor_row, 0);
        s.feed_str("\r\nhi\r\ndracos$ ");
        assert_eq!(s.scrollback.len() + s.cursor_row, 2);
        let lines = s.all_lines();
        assert_eq!(lines[0], "dracos$ echo hi");
        assert_eq!(lines[1], "hi");
        // A clear resets the cursor to row 0: the completed
        // count drops back to 0 (the client's re-sync case).
        s.feed_str("\x1b[2J\x1b[H");
        assert_eq!(s.scrollback.len() + s.cursor_row, 0);
    }

    #[test]
    fn frame_pixels_bar_title_cursor_footer() {
        let s = seeded();
        let font = test_font();
        let frame = render(&s, &font);
        let p = &s.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 40, 400, 68) > 0,
            "title text"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 80, 900, 96) > 0,
            "meta line"
        );
        // The prompt line + the echoed output are drawn: the
        // screen is 22 rows and the frame fits 22 lines, so
        // screen row 0 is visible row 0.
        assert!(
            frame.count_not_in(bg, CONTENT_X, TEXT_Y0 - 20, 600, TEXT_Y0 + 30) > 0,
            "first text line"
        );
        // Cursor block: accent pixels somewhere on the
        // prompt's row band (the exact x depends on the
        // trailing space the line trim removes — the band
        // check is the robust one).
        let y = line_baseline(2);
        assert!(
            frame.count_in(accent, CONTENT_X, y - 20, 600, y + 2) > 50,
            "cursor block"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, FOOTER_Y - 16, 1200, FOOTER_Y + 4) > 0,
            "footer line"
        );
    }

    #[test]
    fn frame_seeded_wrap_renders_two_rows() {
        let mut s = TermState::new(theme(), "dracsh");
        s.feed_str(&"x".repeat(100));
        let font = test_font();
        let frame = render(&s, &font);
        let bg = s.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                line_baseline(0) - 20,
                1256,
                line_baseline(0) + 2
            ) > 100,
            "wrapped row 0"
        );
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                line_baseline(1) - 20,
                400,
                line_baseline(1) + 2
            ) > 0,
            "wrapped row 1"
        );
    }

    #[test]
    fn render_at_guest_size_completes() {
        let s = seeded();
        let font = test_font();
        let frame = render_sized(&s, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = s.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }

    #[test]
    fn meta_and_footer_lines_carry_shell_and_counts() {
        let s = seeded();
        assert!(meta_line(&s).contains("dracsh"));
        assert!(meta_line(&s).contains("80x22"));
        assert!(footer_line(&s).contains("scrollback 0 lines"));
    }

    #[test]
    fn max_lines_fits_the_frame() {
        assert_eq!(MAX_LINES, 22);
        assert!(line_baseline(MAX_LINES - 1) <= TEXT_Y_MAX);
        assert!(line_baseline(MAX_LINES) > TEXT_Y_MAX);
    }
}
