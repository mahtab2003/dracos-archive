//! dracwm-test-client — minimal Wayland test client for the dracwm M2
//! session test.
//!
//! Creates the windows the compositor is told to expect (`--window
//! tile:RRGGBB` or `--window float:RRGGBB`, repeatable), each a solid
//! colour over a wl_shm buffer. Handles xdg configure (ack + resize the
//! buffer to the configured size) and close (destroy the window), and
//! logs keyboard / pointer events to stdout so the compositor test can
//! verify input delivery. Exits after `--exit-after` seconds, or when all
//! its windows have been closed.
//!
//! The client commits its surfaces empty first and only attaches a buffer
//! after the first configure, per the xdg-shell protocol.

use std::env;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::backend::WaylandError;
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tile,
    Float,
}

struct WindowSpec {
    kind: Kind,
    colour: [u8; 3],
}

struct TestWindow {
    kind: Kind,
    colour: [u8; 3],
    surface: WlSurface,
    xdg_surface: XdgSurface,
    width: i32,
    height: i32,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    file: Option<File>,
    closed: bool,
}

struct ClientState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    xdg_wm_base: Option<XdgWmBase>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    windows: Vec<TestWindow>,
    exit_at: Option<Instant>,
}

fn parse_args() -> Result<(Vec<WindowSpec>, Option<Instant>), String> {
    let mut specs = Vec::new();
    let mut exit_after: Option<u64> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--window" => {
                let spec = args.next().ok_or("--window needs a value")?;
                let (kind, hex) = spec
                    .split_once(':')
                    .ok_or(format!("bad --window spec {spec:?}, want kind:RRGGBB"))?;
                let kind = match kind {
                    "tile" => Kind::Tile,
                    "float" => Kind::Float,
                    other => return Err(format!("bad window kind {other:?}")),
                };
                if hex.len() != 6 {
                    return Err(format!("bad colour {hex:?}, want RRGGBB"));
                }
                let mut colour = [0u8; 3];
                for (i, c) in colour.iter_mut().enumerate() {
                    *c = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                        .map_err(|_| format!("bad colour {hex:?}"))?;
                }
                specs.push(WindowSpec { kind, colour });
            }
            "--exit-after" => {
                let secs = args
                    .next()
                    .ok_or("--exit-after needs a value")?
                    .parse::<u64>()
                    .map_err(|_| "--exit-after needs seconds")?;
                exit_after = Some(secs);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if specs.is_empty() {
        return Err("no --window given".to_string());
    }
    Ok((
        specs,
        exit_after.map(|s| Instant::now() + Duration::from_secs(s)),
    ))
}

impl ClientState {
    /// (Re)create the window's shm buffer at `width` x `height`, filled
    /// with the window's solid colour, and attach + commit it.
    fn paint(&mut self, index: usize, qh: &QueueHandle<Self>, width: i32, height: i32) {
        let Some(window) = self.windows.get_mut(index) else {
            return;
        };
        let Some(shm) = &self.shm else {
            return;
        };
        let stride = width * 4;
        let size = (stride * height) as usize;
        let mut pixels = vec![0u8; size];
        let argb: u32 = 0xff000000
            | ((window.colour[0] as u32) << 16)
            | ((window.colour[1] as u32) << 8)
            | (window.colour[2] as u32);
        for px in pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&argb.to_le_bytes());
        }
        // File-backed shm pool. The file MUST be opened read+write: the
        // compositor mmaps the pool fd PROT_READ|PROT_WRITE (Smithay
        // MemMap::new), and a File::create fd is write-only, so the
        // server's mmap fails with EACCES and it posts wl_shm InvalidFd.
        let path = format!("/tmp/dracwm-test-client-{}.shm", std::process::id());
        let mut file = match File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => {
                eprintln!("CLIENT-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("CLIENT-ERROR: writing shm file");
            return;
        }
        let _ = std::fs::remove_file(&path);
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, Format::Argb8888, qh, ());
        if let Some(old) = window.buffer.take() {
            old.destroy();
        }
        if let Some(old) = window.pool.take() {
            old.destroy();
        }
        window.pool = Some(pool);
        window.buffer = Some(buffer.clone());
        window.file = Some(file);
        window.width = width;
        window.height = height;
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        println!("CLIENT-PAINTED {index} {width}x{height}");
    }

    fn create_windows(&mut self, specs: &[WindowSpec], qh: &QueueHandle<Self>) {
        let Some(compositor) = &self.compositor else {
            return;
        };
        let Some(xdg_wm_base) = &self.xdg_wm_base else {
            return;
        };
        for (index, spec) in specs.iter().enumerate() {
            let surface = compositor.create_surface(qh, ());
            let xdg_surface = xdg_wm_base.get_xdg_surface(&surface, qh, index);
            let toplevel = xdg_surface.get_toplevel(qh, index);
            toplevel.set_title(format!("dracwm test window {index}"));
            toplevel.set_app_id(match spec.kind {
                Kind::Tile => "dracwm-test-tile".to_string(),
                Kind::Float => "dracwm-test-float".to_string(),
            });
            if spec.kind == Kind::Float {
                // Fixed size: this is what makes the compositor float it.
                toplevel.set_min_size(480, 300);
                toplevel.set_max_size(480, 300);
            }
            // Empty first commit: the buffer follows the first configure.
            surface.commit();
            self.windows.push(TestWindow {
                kind: spec.kind,
                colour: spec.colour,
                surface,
                xdg_surface,
                width: 0,
                height: 0,
                pool: None,
                buffer: None,
                file: None,
                closed: false,
            });
            println!("CLIENT-WINDOW {index} {:?}", spec.kind);
        }
    }
}

// The registry is owned by the GlobalList (registry_queue_init does its
// own roundtrip). The globals list itself is maintained by wayland-client
// (RegistryState updates GlobalListContents before forwarding events), so
// the app's Dispatch<WlRegistry, GlobalListContents> impl is a no-op —
// this is the pattern the wayland-client globals docs show. There is no
// Dispatch<WlRegistry, GlobalListContents> for GlobalList to delegate to.
impl Dispatch<WlRegistry, GlobalListContents> for ClientState {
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

delegate_noop!(ClientState: WlCompositor);
// wl_shm emits a `format` event per supported format on bind: ignore them.
// (Plain delegate_noop! is unreachable!() — the format events panicked the
// client at startup, before any window mapped.)
delegate_noop!(ClientState: ignore WlShm);
// wl_surface can emit PreferredBufferScale/Transform: ignore them.
delegate_noop!(ClientState: ignore WlSurface);
// wl_shm_pool has no events; wl_buffer emits `release` once the compositor
// is done with a buffer (the test renders frames, so this fires): ignore.
delegate_noop!(ClientState: ignore WlShmPool);
delegate_noop!(ClientState: ignore WlBuffer);

impl Dispatch<WlSeat, ()> for ClientState {
    fn event(
        state: &mut Self,
        proxy: &WlSeat,
        event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            // Capabilities arrive as WEnum<Capability>: unwrap known values.
            let Ok(caps) = capabilities.into_result() else {
                return;
            };
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(proxy.get_keyboard(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(proxy.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for ClientState {
    fn event(
        _state: &mut Self,
        _proxy: &WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { key, state, .. } = event {
            println!("KEY-RECEIVED key={key} state={state:?}");
            use std::io::Write as _;
            let _ = std::io::stdout().flush();
        }
    }
}

impl Dispatch<WlPointer, ()> for ClientState {
    fn event(
        _state: &mut Self,
        _proxy: &WlPointer,
        event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                println!("POINTER-ENTER x={surface_x} y={surface_y}");
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                println!("POINTER-MOTION x={surface_x} y={surface_y}");
            }
            wl_pointer::Event::Button { button, state, .. } => {
                println!("POINTER-BUTTON button={button} state={state:?}");
            }
            _ => {}
        }
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
    }
}

impl Dispatch<XdgWmBase, ()> for ClientState {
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

impl Dispatch<XdgSurface, usize> for ClientState {
    fn event(
        _state: &mut Self,
        proxy: &XdgSurface,
        event: xdg_surface::Event,
        _data: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            // The toplevel configure for this window arrives right after
            // and drives the resize; nothing else to do here.
        }
    }
}

impl Dispatch<XdgToplevel, usize> for ClientState {
    fn event(
        state: &mut Self,
        proxy: &XdgToplevel,
        event: xdg_toplevel::Event,
        data: &usize,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let index = *data;
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                let (kind, cur_w, cur_h) = match state.windows.get(index) {
                    Some(w) => (w.kind, w.width, w.height),
                    None => return,
                };
                let (w, h) = if width > 0 && height > 0 {
                    (width, height)
                } else {
                    // First configure has no size: use the default.
                    match kind {
                        Kind::Tile => (400, 300),
                        Kind::Float => (480, 300),
                    }
                };
                if w != cur_w || h != cur_h {
                    println!("CLIENT-CONFIGURE {index} {w}x{h}");
                    state.paint(index, qh, w, h);
                }
            }
            xdg_toplevel::Event::Close => {
                println!("CLIENT-CLOSED {index}");
                if let Some(window) = state.windows.get_mut(index) {
                    window.closed = true;
                    proxy.destroy();
                    window.xdg_surface.destroy();
                    window.surface.destroy();
                    if let Some(buffer) = window.buffer.take() {
                        buffer.destroy();
                    }
                    if let Some(pool) = window.pool.take() {
                        pool.destroy();
                    }
                }
            }
            _ => {}
        }
    }
}

fn main() -> Result<(), String> {
    let (specs, exit_at) = parse_args()?;
    let conn = Connection::connect_to_env().map_err(|e| format!("connect_to_env: {e}"))?;
    let (globals, mut eq) = registry_queue_init::<ClientState>(&conn)
        .map_err(|e| format!("registry_queue_init: {e}"))?;
    let qh = eq.handle();

    let mut state = ClientState {
        compositor: None,
        shm: None,
        xdg_wm_base: None,
        seat: None,
        keyboard: None,
        pointer: None,
        windows: Vec::new(),
        exit_at,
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
    // The seat is bound from the registry event; roundtrip to receive it.
    eq.roundtrip(&mut state)
        .map_err(|e| format!("roundtrip: {e}"))?;
    // Single-seat test compositor: bind the seat from the global list
    // (registry_queue_init already roundtripped, so it is listed).
    if state.seat.is_none() {
        state.seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).ok();
    }

    state.create_windows(&specs, &qh);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("CLIENT-READY {} windows", specs.len());

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("CLIENT-EXIT timeout");
                return Ok(());
            }
        }
        if !state.windows.is_empty() && state.windows.iter().all(|w| w.closed) {
            println!("CLIENT-EXIT all windows closed");
            return Ok(());
        }
        // Wait up to 50 ms for the compositor to send something, then loop.
        // dispatch_pending() alone never reads the socket — the first
        // version of this loop used it with a sleep, so configure events
        // sat unread in the socket and no window ever mapped.
        if let Some(guard) = eq.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
            if ready > 0 {
                // Poll said readable, but the non-blocking read can still
                // come back WouldBlock (spurious wakeup / already consumed)
                // — the library's own blocking_read treats that as "0
                // events, retry", not a fatal error. A fatal mapping here
                // killed the client mid-test in session run 4.
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("read events: {e}")),
                }
            }
            // ready <= 0: timed out (or interrupted) — the guard is dropped,
            // which cancels the prepared read, and the loop re-checks the
            // exit conditions above.
        }
    }
}
