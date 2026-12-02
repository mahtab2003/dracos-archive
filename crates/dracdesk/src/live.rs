//! `dracdesk --live` — the shell as a real layer-shell Wayland client
//! (Phase 12 M1, step 2).
//!
//! Connects to the compositor and creates TWO `zwlr_layer_surface_v1`
//! surfaces on the Top layer:
//!
//! * the panel (`dracdesk-panel`): anchored Top|Left|Right, exclusive
//!   zone 48 (bar + panel), keyboard interactivity None — it is a
//!   display, it never takes focus. Its height (48) is requested
//!   explicitly with `set_size(0, 48)`: with no bottom anchor a 0
//!   height is a layer-shell protocol error (smithay enforces it at
//!   the first commit); the width stays 0 and stretches.
//! * the launcher (`dracdesk-launcher`): anchored on all four sides
//!   (fullscreen — the launcher window is drawn at its fixed geometry
//!   inside the frame, the M1 offscreen render reused verbatim),
//!   exclusive zone 0, Exclusive keyboard interactivity — it takes
//!   focus on map and receives the typed query.
//!
//! A third surface, the side panel (`dracdesk-side`, M2 step 2),
//! exists only while a notification centre or quick-settings panel
//! is open: fullscreen, Top layer, exclusive zone 0, Exclusive
//! keyboard — it takes focus from the launcher on map, and the
//! compositor returns focus to the launcher when it is destroyed.
//! F2 opens notifications, F3 opens quick settings, Escape closes
//! the open panel first and the launcher second.
//!
//! The compositor suggests each surface's size by namespace (the
//! panel gets the output width x 48, the launcher fullscreen); the
//! client renders at the size its Configure event carries and never
//! assumes one. Keyboard input drives `DeskState::apply_key`: typing
//! filters, Backspace deletes, Escape closes the launcher, Return
//! launches the first filtered app for real (`launch_app` — fork +
//! exec, stdio to /dev/null). A failed spawn is reported
//! (`DESK-LAUNCH-FAIL`) and the launcher stays open; a launch never
//! claims success it did not get.
//!
//! `--exit-after N` bounds the run (the test harness kills the client
//! first; a timeout exits 0 — the shell has no terminal condition of
//! its own in this milestone). After Escape or a launch the panel
//! stays up and the client keeps running: reopening the launcher
//! needs a compositor keybinding or a `dracinit ctl` trigger, which
//! does not exist yet (debt).

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use xkbcommon::xkb;

use dracdesk::{
    launch_app, load_font, render_launcher_sized, render_panel_sized, DeskKey, DeskState, Frame,
};

/// Panel strip height (ember bar + panel) — the compositor suggests
/// this height for the `dracdesk-panel` surface; the client never
/// assumes it, it renders at its Configure size.
pub const PANEL_STRIP_H: u32 = dracdesk::BAR_H + dracdesk::PANEL_H;

/// One layer surface the client owns: its Wayland objects, its last
/// configured size, and its paint state. A fresh shm file per paint
/// (the greeter lesson: reusing one path made the compositor render
/// a stale buffer).
struct LayerClient {
    namespace: &'static str,
    surface: Option<WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    file: Option<File>,
    paint_counter: u64,
    width: i32,
    height: i32,
    configured: bool,
}

impl LayerClient {
    fn new(namespace: &'static str) -> Self {
        LayerClient {
            namespace,
            surface: None,
            layer_surface: None,
            pool: None,
            buffer: None,
            file: None,
            paint_counter: 0,
            width: 0,
            height: 0,
            configured: false,
        }
    }

    /// Destroy the surface (client-initiated close, e.g. Escape).
    /// The compositor drops the layer surface; the client's fields
    /// are cleared so no later paint touches a dead object.
    fn destroy(&mut self) {
        if let Some(layer) = self.layer_surface.take() {
            layer.destroy();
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
        self.configured = false;
        self.width = 0;
        self.height = 0;
    }

    /// Render `frame` into a fresh shm buffer and commit it.
    fn paint(&mut self, shm: &WlShm, frame: &Frame, qh: &QueueHandle<LiveState>) {
        let Some(surface) = &self.surface else {
            return;
        };
        if self.width <= 0 || self.height <= 0 {
            return;
        }
        if frame.width != self.width as u32 || frame.height != self.height as u32 {
            eprintln!(
                "DESK-ERROR: {} frame {}x{} does not match surface {}x{}",
                self.namespace, frame.width, frame.height, self.width, self.height
            );
            return;
        }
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
            "/tmp/dracdesk-live-{}-{}-{}.shm",
            self.namespace,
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
                eprintln!("DESK-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("DESK-ERROR: writing shm file");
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
        println!(
            "DESK-PAINTED {} {}x{}",
            self.namespace, self.width, self.height
        );
        let _ = std::io::stdout().flush();
    }
}

struct LiveState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    seat: Option<WlSeat>,
    output: Option<WlOutput>,
    keyboard: Option<WlKeyboard>,
    panel: LayerClient,
    launcher: LayerClient,
    /// The side-panel surface (`dracdesk-side`, M2 step 2): created
    /// on demand when a panel opens, destroyed when it closes — it
    /// never exists while no panel is open, so the compositor's
    /// mapped-surface count is itself the open/close proof.
    side: LayerClient,
    desk: DeskState,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    exit_at: Option<Instant>,
    done: bool,
}

impl LiveState {
    fn create_layer_surface(
        &mut self,
        qh: &QueueHandle<Self>,
        namespace: &'static str,
        layer: zwlr_layer_shell_v1::Layer,
        anchor: zwlr_layer_surface_v1::Anchor,
        exclusive_zone: i32,
        interactivity: zwlr_layer_surface_v1::KeyboardInteractivity,
        // Requested size (0 in a dimension = stretch, which needs
        // both anchors in that dimension — smithay protocol-errors
        // a 0 height without top+bottom anchors, and a 0 width
        // without left+right anchors, at the first commit).
        size: (u32, u32),
    ) -> (WlSurface, ZwlrLayerSurfaceV1) {
        let compositor = self.compositor.as_ref().expect("compositor bound");
        let layer_shell = self.layer_shell.as_ref().expect("layer shell bound");
        let surface = compositor.create_surface(qh, ());
        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            self.output.as_ref(),
            layer,
            namespace.to_string(),
            qh,
            (),
        );
        layer_surface.set_anchor(anchor);
        layer_surface.set_size(size.0, size.1);
        layer_surface.set_exclusive_zone(exclusive_zone);
        layer_surface.set_keyboard_interactivity(interactivity);
        // Empty first commit: the buffer follows the first configure,
        // the same rule as xdg toplevels (and the greeter).
        surface.commit();
        println!("DESK-LAYER-CREATED {namespace}");
        (surface, layer_surface)
    }

    fn create_surfaces(&mut self, qh: &QueueHandle<Self>) {
        let (surface, layer_surface) = self.create_layer_surface(
            qh,
            "dracdesk-panel",
            zwlr_layer_shell_v1::Layer::Top,
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            PANEL_STRIP_H as i32,
            zwlr_layer_surface_v1::KeyboardInteractivity::None,
            // Width 0 (stretches: left+right anchored); height MUST
            // be explicit — no bottom anchor, so a 0 height is a
            // protocol error (proven by the first desk-test run).
            (0, PANEL_STRIP_H),
        );
        self.panel.surface = Some(surface);
        self.panel.layer_surface = Some(layer_surface);
        let (surface, layer_surface) = self.create_layer_surface(
            qh,
            "dracdesk-launcher",
            zwlr_layer_shell_v1::Layer::Top,
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            0,
            zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
            // All four anchors: 0x0 stretches to the full output.
            (0, 0),
        );
        self.launcher.surface = Some(surface);
        self.launcher.layer_surface = Some(layer_surface);
    }

    fn paint_panel(&mut self, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let frame = render_panel_sized(
            &self.desk,
            &self.font,
            self.panel.width as u32,
            self.panel.height as u32,
        );
        self.panel.paint(&shm, &frame, qh);
    }

    fn paint_launcher(&mut self, qh: &QueueHandle<Self>) {
        if !self.desk.launcher_open {
            return;
        }
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let frame = render_launcher_sized(
            &self.desk,
            &self.font,
            self.launcher.width as u32,
            self.launcher.height as u32,
        );
        self.launcher.paint(&shm, &frame, qh);
    }

    /// Close the launcher: the state closes first, then the surface
    /// is destroyed — a paint can never run against the dead surface
    /// (the same order the lock client uses for its layer).
    fn close_launcher(&mut self) {
        self.desk.launcher_open = false;
        self.desk.search_query.clear();
        self.launcher.destroy();
        println!("DESK-LAUNCHER-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// Create the side-panel surface, if it does not exist yet
    /// (switching panels reuses it — only the paint changes).
    /// Fullscreen, Top layer, exclusive zone 0, Exclusive keyboard:
    /// while a panel is open it holds the focus, and the compositor
    /// returns focus to the launcher when it is destroyed.
    fn open_side(&mut self, qh: &QueueHandle<Self>) {
        if self.side.surface.is_some() {
            return;
        }
        let (surface, layer_surface) = self.create_layer_surface(
            qh,
            "dracdesk-side",
            zwlr_layer_shell_v1::Layer::Top,
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            0,
            zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
            // All four anchors: 0x0 stretches to the full output.
            (0, 0),
        );
        self.side.surface = Some(surface);
        self.side.layer_surface = Some(layer_surface);
    }

    /// Paint the side panel: the desktop frame at the surface size
    /// (the launcher window is never drawn here — the side surface
    /// is fullscreen and topmost, so a launcher window in its frame
    /// would hide the desktop behind a duplicate launcher).
    fn paint_side(&mut self, qh: &QueueHandle<Self>) {
        if !self.desk.notif_open && !self.desk.qs_open {
            return;
        }
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let frame = dracdesk::render_desktop_sized(
            &self.desk,
            &self.font,
            self.side.width as u32,
            self.side.height as u32,
        );
        self.side.paint(&shm, &frame, qh);
    }

    /// Close the side panel: the state closes first, then the
    /// surface is destroyed (same order as close_launcher).
    fn close_side(&mut self) {
        self.desk.notif_open = false;
        self.desk.qs_open = false;
        self.side.destroy();
        println!("DESK-SIDE-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8).
    fn handle_key(&mut self, key: u32, qh: &QueueHandle<Self>) {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("DESK-ERROR: key before keymap (key={key})");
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
        println!("DESK-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        let desk_key = match sym_raw {
            xkb::keysyms::KEY_Return => Some(DeskKey::Return),
            xkb::keysyms::KEY_Escape => Some(DeskKey::Escape),
            xkb::keysyms::KEY_BackSpace => Some(DeskKey::Backspace),
            xkb::keysyms::KEY_F2 => Some(DeskKey::Notifications),
            xkb::keysyms::KEY_F3 => Some(DeskKey::QuickSettings),
            xkb::keysyms::KEY_1 => Some(DeskKey::Workspace(0)),
            xkb::keysyms::KEY_2 => Some(DeskKey::Workspace(1)),
            xkb::keysyms::KEY_3 => Some(DeskKey::Workspace(2)),
            xkb::keysyms::KEY_4 => Some(DeskKey::Workspace(3)),
            _ => {
                // Printable text into the search field (one char per
                // key; modifiers and dead keys produce no utf8 here).
                if utf8.chars().count() == 1 {
                    utf8.chars().next().map(DeskKey::Char)
                } else {
                    None
                }
            }
        };
        let Some(desk_key) = desk_key else {
            return;
        };
        // Return is the only key with a side effect beyond the state
        // machine: it launches the first filtered app, for real —
        // but only when no side panel is open. With a panel open the
        // launcher is behind it and Return is dropped (apply_key
        // drops it too — this branch must not fire first).
        let side_open = self.desk.notif_open || self.desk.qs_open;
        if desk_key == DeskKey::Return && !side_open {
            if !self.desk.launcher_open {
                return;
            }
            match self.desk.launch_selected() {
                Some(app) => {
                    println!("DESK-LAUNCH name={} exec={}", app.name, app.exec);
                    let _ = std::io::stdout().flush();
                    match launch_app(&app) {
                        Ok(mut child) => {
                            // Detach: the shell does not wait for the
                            // app — a thread reaps it when it exits,
                            // so no zombie is left behind the shell.
                            std::thread::spawn(move || {
                                let _ = child.wait();
                            });
                            println!("DESK-LAUNCHED name={}", app.name);
                            let _ = std::io::stdout().flush();
                            self.close_launcher();
                        }
                        Err(e) => {
                            eprintln!("DESK-LAUNCH-FAIL: {e}");
                            let _ = std::io::stderr().flush();
                        }
                    }
                }
                None => {
                    println!("DESK-NO-MATCH query={}", self.desk.search_query);
                    let _ = std::io::stdout().flush();
                }
            }
            return;
        }
        // Every other key goes through the state machine; the side
        // surface follows the panel flags (open on a toggle-on,
        // destroyed on a toggle-off / Escape), and the launcher
        // surface follows launcher_open.
        let side_before = (self.desk.notif_open, self.desk.qs_open);
        let launcher_before = self.desk.launcher_open;
        self.desk.apply_key(desk_key);
        let side_after = (self.desk.notif_open, self.desk.qs_open);
        if side_after != side_before {
            if side_after == (false, false) {
                self.close_side();
            } else {
                let which = if side_after.0 {
                    "notifications"
                } else {
                    "quicksettings"
                };
                self.open_side(qh);
                self.paint_side(qh);
                println!("DESK-SIDE-OPEN {which}");
                let _ = std::io::stdout().flush();
            }
        }
        if launcher_before && !self.desk.launcher_open {
            // Escape with no side panel open closes the launcher:
            // destroy its surface, do not repaint it.
            self.close_launcher();
            return;
        }
        if self.desk.launcher_open {
            self.paint_launcher(qh);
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
delegate_noop!(LiveState: ZwlrLayerShellV1);
delegate_noop!(LiveState: ignore WlShm);
delegate_noop!(LiveState: ignore WlSurface);
delegate_noop!(LiveState: ignore WlShmPool);
delegate_noop!(LiveState: ignore WlBuffer);
delegate_noop!(LiveState: ignore WlOutput);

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
                    eprintln!("DESK-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("DESK-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                // Positioned read at offset 0 for exactly `size`
                // bytes: the keymap fd arrives over SCM_RIGHTS, so
                // every client shares one open file description —
                // a plain read starts wherever the last reader left
                // the offset, and a second client binding mid-read
                // can rewind it (live guest run 1: the installer
                // read a duplicated prefix and failed to parse the
                // same keymap this client parsed). `read_exact_at`
                // never moves the shared offset, so each client
                // reads the keymap cleanly whatever the others do.
                // `size` is the compositor's own byte count; cap it
                // so a corrupt size cannot ask for a huge buffer.
                if size > 1_048_576 {
                    eprintln!("DESK-ERROR: keymap size {size} over cap");
                    return;
                }
                let file = File::from(fd);
                let mut bytes = vec![0u8; size as usize];
                if file.read_exact_at(&mut bytes, 0).is_err() {
                    eprintln!("DESK-ERROR: reading keymap fd");
                    return;
                }
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .to_string();
                match xkb::Keymap::new_from_string(
                    &state.xkb_context,
                    text,
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                ) {
                    Some(keymap) => {
                        state.xkb_state = Some(xkb::State::new(&keymap));
                        println!("DESK-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("DESK-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("DESK-FOCUS-ENTER");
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for LiveState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                proxy.ack_configure(serial);
                // Three surfaces share this dispatch: tell them apart
                // by proxy identity.
                let is_panel = state
                    .panel
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l == proxy);
                let is_launcher = state
                    .launcher
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l == proxy);
                let is_side = state
                    .side
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l == proxy);
                if is_panel {
                    state.panel.width = width as i32;
                    state.panel.height = height as i32;
                    state.panel.configured = true;
                    println!("DESK-CONFIGURE panel {width}x{height}");
                    let _ = std::io::stdout().flush();
                    state.paint_panel(qh);
                } else if is_launcher {
                    state.launcher.width = width as i32;
                    state.launcher.height = height as i32;
                    state.launcher.configured = true;
                    println!("DESK-CONFIGURE launcher {width}x{height}");
                    let _ = std::io::stdout().flush();
                    state.paint_launcher(qh);
                } else if is_side {
                    state.side.width = width as i32;
                    state.side.height = height as i32;
                    state.side.configured = true;
                    println!("DESK-CONFIGURE side {width}x{height}");
                    let _ = std::io::stdout().flush();
                    state.paint_side(qh);
                } else {
                    eprintln!("DESK-ERROR: configure for unknown layer surface");
                    return;
                }
                if state.panel.configured && state.launcher.configured {
                    println!("DESK-READY");
                    let _ = std::io::stdout().flush();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                // The panel closing ends the shell; the launcher
                // closing (server-initiated) just closes the
                // launcher — the panel stays up. The side panel
                // closing (server-initiated) just closes the panel.
                let is_panel = state
                    .panel
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l == proxy);
                let is_side = state
                    .side
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l == proxy);
                if is_panel {
                    println!("DESK-CLOSED panel");
                    state.done = true;
                } else if is_side {
                    println!("DESK-CLOSED side");
                    state.desk.notif_open = false;
                    state.desk.qs_open = false;
                    state.side.destroy();
                } else {
                    println!("DESK-CLOSED launcher");
                    state.desk.launcher_open = false;
                    state.desk.search_query.clear();
                    state.launcher.destroy();
                }
                let _ = std::io::stdout().flush();
            }
            _ => {}
        }
    }
}

pub struct LiveArgs {
    pub apps_dir: PathBuf,
    pub font_path: PathBuf,
    pub exit_after: u64,
    /// Seed the notification centre + quick settings from the
    /// fixtures (the desk-test path: the real system has no
    /// notification producer yet, so a live run would always show
    /// the empty centre).
    pub fixture: bool,
    /// Start with the launcher closed (the live-desktop path:
    /// the installer toplevel must be visible at boot — the
    /// launcher is a fullscreen layer surface and hides it while
    /// open). Default (false) keeps the old behaviour: the live
    /// shell starts with the launcher open, ready to type.
    pub no_launcher: bool,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    let mut desk = DeskState::gather(&args.apps_dir);
    if args.fixture {
        desk.seed_fixtures();
        println!(
            "DESK-FIXTURE notifications={} wifi={} brightness={:?}",
            desk.notifications.count(),
            desk.qs.wifi_label(),
            desk.qs.brightness,
        );
    }
    // The live shell starts with the launcher open (there is no
    // compositor keybinding to open it yet — debt, see the module
    // docs): the first thing a session shows is the panel plus the
    // launcher, ready to type. The live-desktop path passes
    // --no-launcher instead: the installer toplevel is the session's
    // foreground window at boot, and a fullscreen launcher surface
    // would hide it (live guest run 1 proved exactly that — the
    // frame showed the launcher, not the installer).
    desk.launcher_open = !args.no_launcher;
    let font = load_font(&args.font_path)?;
    println!(
        "DESK-APPS apps={} skipped={} clock={}",
        desk.apps.apps.len(),
        desk.apps.skipped.len(),
        desk.clock,
    );

    let conn = Connection::connect_to_env().map_err(|e| format!("connect_to_env: {e}"))?;
    let (globals, mut eq) =
        registry_queue_init::<LiveState>(&conn).map_err(|e| format!("registry_queue_init: {e}"))?;
    let qh = eq.handle();

    let mut state = LiveState {
        compositor: None,
        shm: None,
        layer_shell: None,
        seat: None,
        output: None,
        keyboard: None,
        panel: LayerClient::new("dracdesk-panel"),
        launcher: LayerClient::new("dracdesk-launcher"),
        side: LayerClient::new("dracdesk-side"),
        desk,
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
    state.layer_shell = Some(
        globals
            .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
            .map_err(|e| format!("bind zwlr_layer_shell_v1: {e}"))?,
    );
    state.output = globals.bind::<WlOutput, _, _>(&qh, 1..=4, ()).ok();
    eq.roundtrip(&mut state)
        .map_err(|e| format!("roundtrip: {e}"))?;
    if state.seat.is_none() {
        state.seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).ok();
    }

    state.create_surfaces(&qh);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("DESK-STARTED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            println!("DESK-EXIT closed");
            return Ok(());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("DESK-EXIT timeout");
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
