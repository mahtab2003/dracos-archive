//! `dracterm --live` — the terminal as a real xdg-shell
//! toplevel client (Phase 12 M4, step 2).
//!
//! One `xdg_toplevel` window (`app_id "dracterm"`, title
//! "Terminal"), no fixed size — so the compositor tiles it like
//! any other application window (a single window fills the work
//! area below the compositor's 8 px ember bar), and it takes
//! keyboard focus on map like every other toplevel. The client
//! renders `render_sized(state, font, w, h)` into a fresh wl_shm
//! buffer per paint (the greeter lesson: reusing one path made
//! the compositor render a stale buffer) and repaints on every
//! configure and every PTY output burst.
//!
//! A 0-size first configure paints the lib default 1280x720 so
//! the window maps (the test-client rule: the compositor sends an
//! unsized configure from `new_toplevel`, then the sized layout
//! configure); the sized configure repaints at the layout size.
//!
//! The shell is REAL: `spawn_pty` runs the real `dracsh` on a
//! PTY (design D6), and `TermState` parses its output. Keyboard
//! input is translated to PTY bytes (`key_to_action`, pure and
//! unit-tested): printable keys send their utf8 text, Return
//! sends CR, BackSpace sends DEL (dracsh accepts 0x7f and
//! 0x08), Tab sends TAB, arrows send CSI sequences. Escape
//! closes the window — it is the client's close key, not a byte
//! sent to the shell (dracsh's line editor has no use for a bare
//! Escape; a modifier-based close is later work). Ctrl keys do
//! not work yet: the client does not track modifiers (debt) —
//! the test types plain text and `exit` instead.
//!
//! Markers for the compositor test: `TERM-READY` (first paint),
//! `TERM-KEY-RECEIVED key=<evdev> sym=<hex>` per key,
//! `TERM-LINE <line>` for each newly completed output line (the
//! marker proof — the test reads it, it never trusts the frame
//! alone for what the shell printed), `TERM-CHILD-EXIT` when
//! the shell exits, `TERM-CLOSED` on close, `TERM-EXIT` on exit.
//!
//! `--shell PATH` sets the shell (default: the debug build next
//! to this binary when it exists, else `dracsh` on PATH);
//! `--exit-after N` bounds the run (the test harness kills the
//! client first; a timeout exits 0).

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use xkbcommon::xkb;

use dracterm::{load_font, render_sized, spawn_pty, Frame, Pty, TermState, COLS, ROWS};
use dractheme::Theme;

/// What one pressed key means for the PTY. Pure function,
/// unit-tested below: the live client's key handling stays
/// testable without Wayland.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermKeyAction {
    /// Write these bytes to the PTY master.
    Write(Vec<u8>),
    /// Close the window (Escape).
    Close,
    /// No PTY byte for this key (function keys, modifiers).
    Ignore,
}

/// Map an xkb keysym (+ the utf8 text of the key, if any) to a
/// terminal action.
pub fn key_to_action(sym: u32, utf8: &str) -> TermKeyAction {
    match sym {
        xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter => {
            TermKeyAction::Write(b"\r".to_vec())
        }
        xkb::keysyms::KEY_BackSpace => TermKeyAction::Write(vec![0x7f]),
        xkb::keysyms::KEY_Tab => TermKeyAction::Write(b"\t".to_vec()),
        xkb::keysyms::KEY_Up => TermKeyAction::Write(b"\x1b[A".to_vec()),
        xkb::keysyms::KEY_Down => TermKeyAction::Write(b"\x1b[B".to_vec()),
        xkb::keysyms::KEY_Right => TermKeyAction::Write(b"\x1b[C".to_vec()),
        xkb::keysyms::KEY_Left => TermKeyAction::Write(b"\x1b[D".to_vec()),
        xkb::keysyms::KEY_Escape => TermKeyAction::Close,
        _ => {
            if utf8.is_empty() {
                TermKeyAction::Ignore
            } else {
                TermKeyAction::Write(utf8.as_bytes().to_vec())
            }
        }
    }
}

struct LiveState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    xdg_wm_base: Option<XdgWmBase>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    surface: Option<WlSurface>,
    xdg_surface: Option<XdgSurface>,
    toplevel: Option<XdgToplevel>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    file: Option<File>,
    paint_counter: u64,
    width: i32,
    height: i32,
    configured: bool,
    pty: Pty,
    term: TermState,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    /// `all_lines` entries already printed as TERM-LINE: the
    /// scrollback + the screen rows above the cursor row (the
    /// cursor's own row is still being edited, so it is never
    /// printed until a newline moves past it).
    printed_lines: usize,
    /// Scratch HOME for the child shell (dracsh writes its
    /// history there, never into the real home); removed on close.
    home: PathBuf,
    exit_at: Option<Instant>,
    done: bool,
}

impl LiveState {
    /// Render the current state into a fresh shm buffer and commit it.
    fn paint(&mut self, qh: &QueueHandle<Self>) {
        let Some(surface) = &self.surface else {
            return;
        };
        if self.width <= 0 || self.height <= 0 {
            return;
        }
        let Some(shm) = &self.shm else {
            return;
        };
        let frame: Frame = render_sized(
            &self.term,
            &self.font,
            self.width as u32,
            self.height as u32,
        );
        let stride = self.width * 4;
        let size = (stride * self.height) as usize;
        let rgba = frame.to_rgba8();
        // wl_shm Argb8888 wants BGRA byte order in memory
        // (little-endian 0xAARRGGBB), so swap R and B back.
        let mut pixels = vec![0u8; size];
        for (dst, src) in pixels.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        let path = format!(
            "/tmp/dracterm-live-{}-{}.shm",
            std::process::id(),
            self.paint_counter
        );
        self.paint_counter += 1;
        let mut file = match File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => {
                eprintln!("TERM-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("TERM-ERROR: writing shm file");
            return;
        }
        let _ = std::fs::remove_file(&path);
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer =
            pool.create_buffer(0, self.width, self.height, stride, Format::Argb8888, qh, ());
        if let Some(old) = self.buffer.take() {
            old.destroy();
        }
        if let Some(old) = self.pool.take() {
            old.destroy();
        }
        self.pool = Some(pool);
        self.buffer = Some(buffer.clone());
        self.file = Some(file);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, self.width, self.height);
        surface.commit();
        if !self.configured {
            self.configured = true;
            println!("TERM-READY {}x{}", self.width, self.height);
            let _ = std::io::stdout().flush();
        }
        println!("TERM-PAINTED {}x{}", self.width, self.height);
        let _ = std::io::stdout().flush();
    }

    /// Close the window: the toplevel is destroyed first, then the
    /// surface — a paint can never run against a dead surface (the
    /// same order the file-manager client uses). The shell is
    /// killed if it is still running; the scratch HOME is removed.
    fn close(&mut self) {
        if let Some(toplevel) = self.toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg_surface) = self.xdg_surface.take() {
            xdg_surface.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.file = None;
        self.pty.kill();
        let _ = std::fs::remove_dir_all(&self.home);
        self.done = true;
        println!("TERM-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8). The key's
    /// bytes go to the PTY; the shell's echo comes back through
    /// `drain_pty` and repaints then (no repaint here — the
    /// state only changes when the shell answers).
    fn handle_key(&mut self, key: u32) {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("TERM-ERROR: key before keymap (key={key})");
            return;
        };
        // Syms before the state update, so the syms reported for
        // this event are not affected by the event itself (the
        // conventional xkb order, per the xkbcommon docs — same as
        // the greeter and the file manager).
        let keycode: xkb::Keycode = (key + 8).into();
        let syms = xkb_state.key_get_syms(keycode).to_vec();
        let utf8 = xkb_state.key_get_utf8(keycode);
        xkb_state.update_key(keycode, xkb::KeyDirection::Down);
        let sym = syms.first().copied().unwrap_or(xkb::Keysym::from(0u32));
        let sym_raw: u32 = sym.into();
        println!("TERM-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        match key_to_action(sym_raw, &utf8) {
            TermKeyAction::Close => {
                self.close();
            }
            TermKeyAction::Write(bytes) => {
                if let Err(e) = self.pty.write_all(&bytes) {
                    // The shell is gone (or the PTY broke): the
                    // child-exit check in drain_pty ends the run;
                    // a failed write is never a crash.
                    eprintln!("TERM-ERROR: pty write failed: {e}");
                }
            }
            TermKeyAction::Ignore => {}
        }
    }

    /// Print every newly completed, non-empty output line as
    /// `TERM-LINE <line>` — the compositor test's marker proof.
    /// A line is complete once the cursor has moved past it:
    /// the scrollback plus the screen rows above the cursor row.
    /// The cursor's own row is still being edited (the shell
    /// redraws it in place), so it is held back until a newline
    /// moves past it. (`all_lines` alone cannot define this: it
    /// has a fixed length — scrollback + 22 screen rows — until
    /// the screen scrolls, so a length-based end never advances
    /// while the shell works on one screen. The first version
    /// used that rule and printed one line, then went silent.)
    fn print_new_lines(&mut self) {
        let lines = self.term.all_lines();
        let completed = self.term.scrollback.len() + self.term.cursor_row;
        if completed > self.printed_lines {
            for line in &lines[self.printed_lines..completed] {
                if !line.is_empty() {
                    println!("TERM-LINE {line}");
                }
            }
            let _ = std::io::stdout().flush();
            self.printed_lines = completed;
        } else if completed < self.printed_lines {
            // The cursor jumped back (clear screen, cursor
            // addressing): re-sync so a later advance prints from
            // the new position instead of re-printing stale rows.
            self.printed_lines = completed;
        }
    }

    /// Drain whatever the shell printed (up to 10 ms), feed the
    /// screen, print new lines, repaint when there was output.
    /// When the child has exited, print TERM-CHILD-EXIT and close
    /// (a terminal whose shell died closes — the test ends here
    /// after typing `exit`).
    fn drain_pty(&mut self, qh: &QueueHandle<Self>) {
        let bytes = self.pty.drain(10);
        if !bytes.is_empty() {
            self.term.feed_bytes(&bytes);
            self.print_new_lines();
            self.paint(qh);
        }
        if let Some(status) = self.pty.try_wait() {
            // A final drain: bytes still in flight after the exit.
            let tail = self.pty.drain(100);
            if !tail.is_empty() {
                self.term.feed_bytes(&tail);
                self.print_new_lines();
                self.paint(qh);
            }
            println!("TERM-CHILD-EXIT status={status}");
            let _ = std::io::stdout().flush();
            self.close();
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for LiveState {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(LiveState: WlCompositor);
delegate_noop!(LiveState: ignore WlShm);
delegate_noop!(LiveState: ignore WlSurface);
delegate_noop!(LiveState: ignore WlShmPool);
delegate_noop!(LiveState: ignore WlBuffer);

impl Dispatch<WlSeat, ()> for LiveState {
    fn event(
        state: &mut Self,
        proxy: &WlSeat,
        event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            let Ok(caps) = capabilities.into_result() else {
                return;
            };
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(proxy.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for LiveState {
    fn event(
        state: &mut Self,
        _proxy: &WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                let Ok(format) = format.into_result() else {
                    eprintln!("TERM-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("TERM-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                let mut file = File::from(fd);
                let mut text = String::new();
                if file.read_to_string(&mut text).is_err() {
                    eprintln!("TERM-ERROR: reading keymap fd");
                    return;
                }
                let text = text.trim_end_matches('\0').to_string();
                match xkb::Keymap::new_from_string(
                    &state.xkb_context,
                    text,
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                ) {
                    Some(keymap) => {
                        state.xkb_state = Some(xkb::State::new(&keymap));
                        println!("TERM-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("TERM-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("TERM-FOCUS-ENTER");
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let pressed = matches!(key_state.into_result(), Ok(wl_keyboard::KeyState::Pressed));
                if pressed {
                    state.handle_key(key);
                } else if let Some(xkb_state) = &mut state.xkb_state {
                    xkb_state.update_key((key + 8).into(), xkb::KeyDirection::Up);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for LiveState {
    fn event(
        _state: &mut Self,
        proxy: &XdgWmBase,
        event: xdg_wm_base::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            proxy.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for LiveState {
    fn event(
        _state: &mut Self,
        proxy: &XdgSurface,
        event: xdg_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            // The toplevel configure for this window arrives right
            // after and drives the resize; nothing else to do here.
        }
    }
}

impl Dispatch<XdgToplevel, ()> for LiveState {
    fn event(
        state: &mut Self,
        proxy: &XdgToplevel,
        event: xdg_toplevel::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                let (w, h) = if width > 0 && height > 0 {
                    (width, height)
                } else {
                    // First configure has no size (the compositor
                    // sends an unsized configure from new_toplevel):
                    // paint the lib default so the window maps, and
                    // the sized layout configure repaints (the
                    // test-client rule).
                    (dracterm::WIDTH as i32, dracterm::HEIGHT as i32)
                };
                if w != state.width || h != state.height {
                    println!("TERM-CONFIGURE {w}x{h}");
                    let _ = std::io::stdout().flush();
                    state.width = w;
                    state.height = h;
                    state.paint(qh);
                }
            }
            xdg_toplevel::Event::Close => {
                // The server asked us to close: destroy the window
                // and exit (the test's Escape path closes from our
                // side instead — both end here).
                let _ = proxy;
                state.close();
            }
            _ => {}
        }
    }
}

pub struct LiveArgs {
    pub shell: String,
    pub font_path: PathBuf,
    pub exit_after: u64,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    // Scratch HOME so dracsh writes its history file there,
    // never into the real home (same as the selftest).
    let home = std::env::temp_dir().join(format!("dracterm-live-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|e| format!("cannot create scratch HOME: {e}"))?;
    let home_str = home.to_string_lossy().into_owned();

    let font = load_font(&args.font_path)?;
    let mut pty = match spawn_pty(
        &args.shell,
        &[],
        COLS as u16,
        ROWS as u16,
        &[("HOME", home_str.as_str()), ("TERM", "xterm")],
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&home);
            return Err(format!("spawn {}: {e}", args.shell));
        }
    };
    // A shell that dies at once (bad path): report it now, never
    // run a window with no shell behind it.
    let _ = pty.drain(100);
    if pty.try_wait().is_some() {
        let _ = std::fs::remove_dir_all(&home);
        return Err(format!("shell {} exited at once", args.shell));
    }
    let term = TermState::new(Theme::dark_default(), &args.shell);
    println!("TERM-START shell={} {}x{}", args.shell, COLS, ROWS);
    let _ = std::io::stdout().flush();

    let conn = Connection::connect_to_env().map_err(|e| format!("connect_to_env: {e}"))?;
    let (globals, mut eq) =
        registry_queue_init::<LiveState>(&conn).map_err(|e| format!("registry_queue_init: {e}"))?;
    let qh = eq.handle();

    let mut state = LiveState {
        compositor: None,
        shm: None,
        xdg_wm_base: None,
        seat: None,
        keyboard: None,
        surface: None,
        xdg_surface: None,
        toplevel: None,
        pool: None,
        buffer: None,
        file: None,
        paint_counter: 0,
        width: 0,
        height: 0,
        configured: false,
        pty,
        term,
        font,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        printed_lines: 0,
        home,
        exit_at: Some(Instant::now() + Duration::from_secs(args.exit_after)),
        done: false,
    };
    state.compositor = Some(
        globals
            .bind::<WlCompositor, _, _>(&qh, 1..=6, ())
            .map_err(|e| format!("bind wl_compositor: {e}"))?,
    );
    state.shm = Some(
        globals
            .bind::<WlShm, _, _>(&qh, 1..=1, ())
            .map_err(|e| format!("bind wl_shm: {e}"))?,
    );
    state.xdg_wm_base = Some(
        globals
            .bind::<XdgWmBase, _, _>(&qh, 1..=6, ())
            .map_err(|e| format!("bind xdg_wm_base: {e}"))?,
    );
    eq.roundtrip(&mut state)
        .map_err(|e| format!("roundtrip: {e}"))?;
    if state.seat.is_none() {
        state.seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).ok();
    }

    // One xdg toplevel, no fixed size (so it tiles): empty first
    // commit, the buffer follows the first configure (the
    // test-client rule).
    let compositor = state.compositor.as_ref().expect("compositor bound");
    let xdg_wm_base = state.xdg_wm_base.as_ref().expect("xdg_wm_base bound");
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = xdg_wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("Terminal".to_string());
    toplevel.set_app_id("dracterm".to_string());
    surface.commit();
    state.surface = Some(surface);
    state.xdg_surface = Some(xdg_surface);
    state.toplevel = Some(toplevel);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("TERM-WINDOW-CREATED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        // PTY first, every iteration: the shell's echo is the
        // terminal's content, and the drain also notices the
        // child's exit (which closes the window).
        state.drain_pty(&qh);
        if state.done {
            println!("TERM-EXIT closed");
            return Ok(());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("TERM-EXIT timeout");
                return Ok(());
            }
        }
        // Wait up to 50 ms for the compositor to send something, then
        // loop (dispatch_pending alone never reads the socket — the
        // same rule as the greeter and the file manager).
        if let Some(guard) = eq.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
            if ready > 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("read events: {e}")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_map_return_and_keypad_enter_send_cr() {
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Return, ""),
            TermKeyAction::Write(b"\r".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_KP_Enter, ""),
            TermKeyAction::Write(b"\r".to_vec())
        );
    }

    #[test]
    fn key_map_backspace_sends_del() {
        // dracsh accepts 0x7f (and 0x08); DEL is what a
        // terminal sends.
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_BackSpace, ""),
            TermKeyAction::Write(vec![0x7f])
        );
    }

    #[test]
    fn key_map_tab_sends_tab() {
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Tab, ""),
            TermKeyAction::Write(b"\t".to_vec())
        );
    }

    #[test]
    fn key_map_arrows_send_csi() {
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Up, ""),
            TermKeyAction::Write(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Down, ""),
            TermKeyAction::Write(b"\x1b[B".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Right, ""),
            TermKeyAction::Write(b"\x1b[C".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Left, ""),
            TermKeyAction::Write(b"\x1b[D".to_vec())
        );
    }

    #[test]
    fn key_map_escape_is_close_not_a_byte() {
        // Escape closes the window; it is never sent to the
        // shell (dracsh has no use for a bare Escape).
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Escape, ""),
            TermKeyAction::Close
        );
    }

    #[test]
    fn key_map_printable_sends_utf8() {
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_a, "a"),
            TermKeyAction::Write(b"a".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_space, " "),
            TermKeyAction::Write(b" ".to_vec())
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_minus, "-"),
            TermKeyAction::Write(b"-".to_vec())
        );
    }

    #[test]
    fn key_map_other_keys_are_ignored() {
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_F1, ""),
            TermKeyAction::Ignore
        );
        assert_eq!(
            key_to_action(xkb::keysyms::KEY_Shift_L, ""),
            TermKeyAction::Ignore
        );
    }
}
