//! `dracimage-gui --live --file PATH` — the image viewer as a real
//! xdg-shell toplevel client (Phase 13 M3, step 2).
//!
//! One `xdg_toplevel` window (`app_id "dracimage-gui"`, title
//! "Image Viewer"), no fixed size — so the compositor tiles it like
//! any other application window (a single window fills the work
//! area below the compositor's 8 px ember bar), and it takes
//! keyboard focus on map like every other toplevel. The client
//! renders `render_sized(viewer, font, w, h)` into a fresh wl_shm
//! buffer per paint (the greeter lesson: reusing one path made the
//! compositor render a stale buffer) and repaints on every
//! configure and every key.
//!
//! A 0-size first configure paints the lib default 1280x720 so the
//! window maps (the test-client rule: the compositor sends an
//! unsized configure from `new_toplevel`, then the sized layout
//! configure); the sized configure repaints at the layout size.
//!
//! Keyboard drives `ImageViewer::apply_key`: `+`/`=` zoom in, `-`
//! zooms out, `f` fits, `1` is 100%, `[`/`]` cycle the sibling
//! images, arrows pan, Escape closes the window directly. Markers
//! for the compositor test: `IMAGE-READY` (first paint),
//! `IMAGE-KEY-RECEIVED key=<evdev> sym=<hex>` per key,
//! `IMAGE-STATE path=<file name> zoom=<fit|N%> index=<n/m>
//! status=<status>` after every handled key (the state proof —
//! the test reads it, it never trusts the frame alone for the
//! zoom or the current file), `IMAGE-CLOSED` on Escape / toplevel
//! close, `IMAGE-EXIT` on exit.
//!
//! Pointer clicks are not wired in this step (the Phase 12/13
//! clients do not do pointer either).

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

use dracimage_gui::{load_font, render_sized, Frame, ImageKey, ImageViewer};

/// Map an xkb keysym (+ the utf8 text of the key, if any) to an
/// image-viewer key. Pure function, unit-tested below: the live
/// client's key handling stays testable without Wayland.
pub fn key_to_image_key(sym: u32, utf8: &str) -> Option<ImageKey> {
    match sym {
        xkb::keysyms::KEY_Up => Some(ImageKey::PanUp),
        xkb::keysyms::KEY_Down => Some(ImageKey::PanDown),
        xkb::keysyms::KEY_Left => Some(ImageKey::PanLeft),
        xkb::keysyms::KEY_Right => Some(ImageKey::PanRight),
        xkb::keysyms::KEY_Escape => None,
        _ => {
            let mut chars = utf8.chars();
            match (chars.next(), chars.next()) {
                // One printable character: `+`/`=` zoom in (bare
                // `=` is the unshifted `+` key, so the compositor
                // test types it without Shift), `-` zooms out, `f`
                // fits, `1` is 100%, `[`/`]` cycle siblings.
                // Anything else (control keys, dead keys,
                // multi-char sequences) is ignored.
                (Some(c), None) => match c {
                    '+' | '=' => Some(ImageKey::ZoomIn),
                    '-' => Some(ImageKey::ZoomOut),
                    'f' | 'F' => Some(ImageKey::ZoomFit),
                    '1' => Some(ImageKey::Zoom100),
                    '[' => Some(ImageKey::Prev),
                    ']' => Some(ImageKey::Next),
                    _ => None,
                },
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
    viewer: ImageViewer,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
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
            &self.viewer,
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
            "/tmp/dracimage-gui-live-{}-{}.shm",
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
                eprintln!("IMAGE-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("IMAGE-ERROR: writing shm file");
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
            println!("IMAGE-READY {}x{}", self.width, self.height);
            let _ = std::io::stdout().flush();
        }
        println!("IMAGE-PAINTED {}x{}", self.width, self.height);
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
        println!("IMAGE-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// The state proof: current file + zoom + sibling position +
    /// status, printed after every handled key (and once at start).
    fn print_state(&self) {
        let name = self
            .viewer
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let zoom = match self.viewer.zoom {
            dracimage_gui::Zoom::Fit => "fit".to_string(),
            dracimage_gui::Zoom::Percent(p) => format!("{p}%"),
        };
        let index = if self.viewer.siblings.is_empty() {
            "-".to_string()
        } else {
            format!("{}/{}", self.viewer.index + 1, self.viewer.siblings.len())
        };
        println!(
            "IMAGE-STATE path={name} zoom={zoom} index={index} status={}",
            self.viewer.status,
        );
        let _ = std::io::stdout().flush();
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8).
    fn handle_key(&mut self, key: u32, qh: &QueueHandle<Self>) {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("IMAGE-ERROR: key before keymap (key={key})");
            return;
        };
        // Syms before the state update, so the syms reported for
        // this event are not affected by the event itself (the
        // conventional xkb order, per the xkbcommon docs — same as
        // the greeter).
        let keycode: xkb::Keycode = (key + 8).into();
        let syms = xkb_state.key_get_syms(keycode).to_vec();
        let utf8 = xkb_state.key_get_utf8(keycode);
        xkb_state.update_key(keycode, xkb::KeyDirection::Down);
        let sym = syms.first().copied().unwrap_or(xkb::Keysym::from(0u32));
        let sym_raw: u32 = sym.into();
        println!("IMAGE-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        if sym_raw == xkb::keysyms::KEY_Escape {
            self.close();
            return;
        }
        let Some(image_key) = key_to_image_key(sym_raw, &utf8) else {
            return;
        };
        self.viewer.apply_key(image_key);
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
                    eprintln!("IMAGE-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("IMAGE-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                let mut file = File::from(fd);
                let mut text = String::new();
                if file.read_to_string(&mut text).is_err() {
                    eprintln!("IMAGE-ERROR: reading keymap fd");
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
                        println!("IMAGE-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("IMAGE-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("IMAGE-FOCUS-ENTER");
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let pressed = matches!(key_state.into_result(), Ok(wl_keyboard::KeyState::Pressed));
                if pressed {
                    state.handle_key(key, qh);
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
                    (dracimage_gui::WIDTH as i32, dracimage_gui::HEIGHT as i32)
                };
                if w != state.width || h != state.height {
                    println!("IMAGE-CONFIGURE {w}x{h}");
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
    let viewer = ImageViewer::open(&args.file_path, dractheme::Theme::dark_default());
    println!(
        "IMAGE-START path={} zoom=fit status={}",
        viewer
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        viewer.status,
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
        viewer,
        font,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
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
    toplevel.set_title("Image Viewer".to_string());
    toplevel.set_app_id("dracimage-gui".to_string());
    surface.commit();
    state.surface = Some(surface);
    state.xdg_surface = Some(xdg_surface);
    state.toplevel = Some(toplevel);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("IMAGE-WINDOW-CREATED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            println!("IMAGE-EXIT closed");
            return Ok(());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("IMAGE-EXIT timeout");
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
    fn key_map_zoom_keys() {
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_plus, "+"),
            Some(ImageKey::ZoomIn)
        );
        // Bare `=` is the unshifted `+` key: the compositor test
        // types it without Shift and it must still zoom in.
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_equal, "="),
            Some(ImageKey::ZoomIn)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_minus, "-"),
            Some(ImageKey::ZoomOut)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_f, "f"),
            Some(ImageKey::ZoomFit)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_1, "1"),
            Some(ImageKey::Zoom100)
        );
    }

    #[test]
    fn key_map_brackets_cycle_siblings() {
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_bracketright, "]"),
            Some(ImageKey::Next)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_bracketleft, "["),
            Some(ImageKey::Prev)
        );
    }

    #[test]
    fn key_map_arrows_pan() {
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_Up, ""),
            Some(ImageKey::PanUp)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_Down, ""),
            Some(ImageKey::PanDown)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_Left, ""),
            Some(ImageKey::PanLeft)
        );
        assert_eq!(
            key_to_image_key(xkb::keysyms::KEY_Right, ""),
            Some(ImageKey::PanRight)
        );
    }

    #[test]
    fn key_map_escape_is_close_not_a_key() {
        // Escape is handled by the caller (close), not the state
        // machine — the mapping must NOT return a key.
        assert_eq!(key_to_image_key(xkb::keysyms::KEY_Escape, ""), None);
    }

    #[test]
    fn key_map_other_keys_are_ignored() {
        assert_eq!(key_to_image_key(xkb::keysyms::KEY_a, "a"), None);
        assert_eq!(key_to_image_key(xkb::keysyms::KEY_Return, ""), None);
        assert_eq!(key_to_image_key(xkb::keysyms::KEY_Tab, ""), None);
        assert_eq!(key_to_image_key(xkb::keysyms::KEY_F1, ""), None);
    }
}
