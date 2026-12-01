//! `dracedit-gui --live --file PATH` — the text editor as a real
//! xdg-shell toplevel client (Phase 13 M2, step 2).
//!
//! One `xdg_toplevel` window (`app_id "dracedit-gui"`, title
//! "Text Editor"), no fixed size — so the compositor tiles it like
//! any other application window (a single window fills the work
//! area below the compositor's 8 px ember bar), and it takes
//! keyboard focus on map like every other toplevel. The client
//! renders `render_sized(gui, font, w, h)` into a fresh wl_shm
//! buffer per paint (the greeter lesson: reusing one path made the
//! compositor render a stale buffer) and repaints on every
//! configure and every key.
//!
//! A 0-size first configure paints the lib default 1280x720 so the
//! window maps (the test-client rule: the compositor sends an
//! unsized configure from `new_toplevel`, then the sized layout
//! configure); the sized configure repaints at the layout size.
//!
//! Keyboard drives `EditorGui::apply_key`: printable characters
//! type, Return splits the line, BackSpace/Delete edit, arrows /
//! Home / End / PageUp / PageDown move, Ctrl+S saves through the
//! real `dracedit` model (atomic; refuses a changed-on-disk or
//! read-only file), Ctrl+Z undoes, Escape closes the window. The
//! client tracks Control_L/R press/release itself for the Ctrl
//! chords (no xkb mod query — the state is in the client's own
//! event stream). Markers for the compositor test: `EDIT-READY`
//! (first paint), `EDIT-KEY-RECEIVED key=<evdev> sym=<hex>` per
//! key, `EDIT-STATE line=<l> col=<c> dirty=<bool>
//! text="<cursor line>"` after every handled key (the buffer
//! proof — the test reads it, it never trusts the frame alone for
//! the typed text), `EDIT-CLOSED` on Escape / toplevel close,
//! `EDIT-EXIT` on exit.
//!
//! Pointer clicks are not wired in this step (the Phase 12 clients
//! do not do pointer either).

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

use dracedit_gui::{load_font, render_sized, EditKey, EditorGui, Frame};

/// Map an xkb keysym (+ the utf8 text of the key, if any, + whether
/// Control is held) to an editor key. Pure function, unit-tested
/// below: the live client's key handling stays testable without
/// Wayland.
pub fn key_to_edit_key(sym: u32, utf8: &str, ctrl: bool) -> Option<EditKey> {
    if ctrl {
        // Ctrl chords first: with Control held the utf8 text of a
        // letter is a control character, so the printable branch
        // below would reject it — and `s` / `z` must mean Save /
        // Undo, not the letters.
        return match sym {
            xkb::keysyms::KEY_s | xkb::keysyms::KEY_S => Some(EditKey::Save),
            xkb::keysyms::KEY_z | xkb::keysyms::KEY_Z => Some(EditKey::Undo),
            _ => None,
        };
    }
    match sym {
        xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter => Some(EditKey::Enter),
        xkb::keysyms::KEY_BackSpace => Some(EditKey::Backspace),
        xkb::keysyms::KEY_Delete | xkb::keysyms::KEY_KP_Delete => Some(EditKey::Delete),
        xkb::keysyms::KEY_Left | xkb::keysyms::KEY_KP_Left => Some(EditKey::Left),
        xkb::keysyms::KEY_Right | xkb::keysyms::KEY_KP_Right => Some(EditKey::Right),
        xkb::keysyms::KEY_Up | xkb::keysyms::KEY_KP_Up => Some(EditKey::Up),
        xkb::keysyms::KEY_Down | xkb::keysyms::KEY_KP_Down => Some(EditKey::Down),
        xkb::keysyms::KEY_Home | xkb::keysyms::KEY_KP_Home => Some(EditKey::Home),
        xkb::keysyms::KEY_End | xkb::keysyms::KEY_KP_End => Some(EditKey::End),
        xkb::keysyms::KEY_Page_Up | xkb::keysyms::KEY_KP_Prior => Some(EditKey::PageUp),
        xkb::keysyms::KEY_Page_Down | xkb::keysyms::KEY_KP_Next => Some(EditKey::PageDown),
        xkb::keysyms::KEY_Escape => None,
        _ => {
            let mut chars = utf8.chars();
            match (chars.next(), chars.next()) {
                // One printable character types into the buffer;
                // anything else (control keys, dead keys, multi-char
                // sequences) is ignored.
                (Some(c), None) if !c.is_control() => Some(EditKey::Char(c)),
                _ => None,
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
    gui: EditorGui,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    /// True while Control_L or Control_R is held (tracked from the
    /// client's own press/release events — the Ctrl+S / Ctrl+Z
    /// chords need it, and the xkb state alone is not consulted).
    ctrl_held: bool,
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
        let frame: Frame =
            render_sized(&self.gui, &self.font, self.width as u32, self.height as u32);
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
            "/tmp/dracedit-gui-live-{}-{}.shm",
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
                eprintln!("EDIT-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("EDIT-ERROR: writing shm file");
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
            println!("EDIT-READY {}x{}", self.width, self.height);
            let _ = std::io::stdout().flush();
        }
        println!("EDIT-PAINTED {}x{}", self.width, self.height);
        let _ = std::io::stdout().flush();
    }

    /// Close the window: the toplevel is destroyed first, then the
    /// surface — a paint can never run against a dead surface (the
    /// same order the desk client uses for its layer surfaces).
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
        self.done = true;
        println!("EDIT-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// The state proof: cursor position + dirty flag + the text of
    /// the cursor's line, printed after every handled key (and once
    /// at start).
    fn print_state(&self) {
        let line_text = self
            .gui
            .editor
            .lines
            .get(self.gui.editor.line)
            .map(|s| s.as_str())
            .unwrap_or("");
        println!(
            "EDIT-STATE line={} col={} dirty={} text={line_text:?}",
            self.gui.editor.line + 1,
            self.gui.editor.col + 1,
            self.gui.editor.dirty,
        );
        let _ = std::io::stdout().flush();
    }

    /// One key event (xkb keycode, i.e. evdev + 8), press or release.
    /// Control_L/R press/release only flips `ctrl_held` (no marker);
    /// every other press is mapped, applied, and echoed.
    fn handle_key(&mut self, key: u32, pressed: bool, qh: &QueueHandle<Self>) {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("EDIT-ERROR: key before keymap (key={key})");
            return;
        };
        // Syms before the state update, so the syms reported for
        // this event are not affected by the event itself (the
        // conventional xkb order, per the xkbcommon docs — same as
        // the greeter).
        let keycode: xkb::Keycode = (key + 8).into();
        let syms = xkb_state.key_get_syms(keycode).to_vec();
        let utf8 = xkb_state.key_get_utf8(keycode);
        xkb_state.update_key(
            keycode,
            if pressed {
                xkb::KeyDirection::Down
            } else {
                xkb::KeyDirection::Up
            },
        );
        let sym = syms.first().copied().unwrap_or(xkb::Keysym::from(0u32));
        let sym_raw: u32 = sym.into();
        if sym_raw == xkb::keysyms::KEY_Control_L || sym_raw == xkb::keysyms::KEY_Control_R {
            self.ctrl_held = pressed;
            return;
        }
        if !pressed {
            return;
        }
        println!("EDIT-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        if sym_raw == xkb::keysyms::KEY_Escape {
            self.close();
            return;
        }
        let Some(edit_key) = key_to_edit_key(sym_raw, &utf8, self.ctrl_held) else {
            return;
        };
        self.gui.apply_key(edit_key);
        self.print_state();
        self.paint(qh);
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
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                let Ok(format) = format.into_result() else {
                    eprintln!("EDIT-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("EDIT-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                let mut file = File::from(fd);
                let mut text = String::new();
                if file.read_to_string(&mut text).is_err() {
                    eprintln!("EDIT-ERROR: reading keymap fd");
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
                        println!("EDIT-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("EDIT-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("EDIT-FOCUS-ENTER");
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let pressed = matches!(key_state.into_result(), Ok(wl_keyboard::KeyState::Pressed));
                state.handle_key(key, pressed, qh);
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
                    (dracedit_gui::WIDTH as i32, dracedit_gui::HEIGHT as i32)
                };
                if w != state.width || h != state.height {
                    println!("EDIT-CONFIGURE {w}x{h}");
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
    pub file_path: PathBuf,
    pub font_path: PathBuf,
    pub exit_after: u64,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    let gui = EditorGui::open(dractheme::Theme::dark_default(), &args.file_path);
    println!(
        "EDIT-START file={} load_error={:?}",
        args.file_path.display(),
        gui.load_error
    );
    let font = load_font(&args.font_path)?;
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
        gui,
        font,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        ctrl_held: false,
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
    toplevel.set_title("Text Editor".to_string());
    toplevel.set_app_id("dracedit-gui".to_string());
    surface.commit();
    state.surface = Some(surface);
    state.xdg_surface = Some(xdg_surface);
    state.toplevel = Some(toplevel);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("EDIT-WINDOW-CREATED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            println!("EDIT-EXIT closed");
            return Ok(());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("EDIT-EXIT timeout");
                return Ok(());
            }
        }
        // Wait up to 50 ms for the compositor to send something, then
        // loop (dispatch_pending alone never reads the socket — the
        // same rule as the greeter and the dracwm test client).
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
    fn key_map_printable_chars_type() {
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_h, "h", false),
            Some(EditKey::Char('h'))
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_i, "i", false),
            Some(EditKey::Char('i'))
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_space, " ", false),
            Some(EditKey::Char(' '))
        );
    }

    #[test]
    fn key_map_enter_and_navigation() {
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Return, "", false),
            Some(EditKey::Enter)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_BackSpace, "", false),
            Some(EditKey::Backspace)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Delete, "", false),
            Some(EditKey::Delete)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Left, "", false),
            Some(EditKey::Left)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Down, "", false),
            Some(EditKey::Down)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Home, "", false),
            Some(EditKey::Home)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_Page_Down, "", false),
            Some(EditKey::PageDown)
        );
    }

    #[test]
    fn key_map_ctrl_s_saves_and_ctrl_z_undoes() {
        // With Control held the utf8 of `s` is a control character
        // (\x13) — the chord must still map to Save.
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_s, "\u{13}", true),
            Some(EditKey::Save)
        );
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_z, "\u{1a}", true),
            Some(EditKey::Undo)
        );
    }

    #[test]
    fn key_map_ctrl_other_letters_are_ignored() {
        assert_eq!(key_to_edit_key(xkb::keysyms::KEY_a, "\u{1}", true), None);
        // Without Control, `s` is just the letter — it types.
        assert_eq!(
            key_to_edit_key(xkb::keysyms::KEY_s, "s", false),
            Some(EditKey::Char('s'))
        );
    }

    #[test]
    fn key_map_escape_is_close_not_a_key() {
        // Escape is handled by the caller (close), not the state
        // machine — the mapping must NOT return a key.
        assert_eq!(key_to_edit_key(xkb::keysyms::KEY_Escape, "", false), None);
    }

    #[test]
    fn key_map_other_keys_are_ignored() {
        assert_eq!(key_to_edit_key(xkb::keysyms::KEY_F1, "", false), None);
        assert_eq!(key_to_edit_key(xkb::keysyms::KEY_Tab, "", false), None);
        // A control character without Control held (e.g. a stray
        // key) never types into the buffer.
        assert_eq!(key_to_edit_key(xkb::keysyms::KEY_a, "\u{1}", false), None);
    }
}
