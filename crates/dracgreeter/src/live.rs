//! dracgreeter --live — the greeter as a real layer-shell Wayland client
//! (Phase 11 M4, step 2).
//!
//! Connects to the compositor, creates a `zwlr_layer_surface_v1` on the
//! Background layer (all anchors, exclusive zone 0, Exclusive keyboard
//! interactivity), renders the login screen from the lib's `render_sized`
//! into a wl_shm buffer, and drives `GreeterState` from wl_keyboard
//! events decoded through the xkbcommon keymap the compositor sends.
//! On a successful auth it writes the session request for dracinit
//! (step 3 — the greeter never execs a session itself) and exits 0;
//! if the request cannot be written the login is NOT claimed and the
//! greeter exits 1 (fail closed: no session without a request).
//!
//! `--fixture` builds the same fixture root the lib tests use (alice /
//! "correct horse battery staple") so the compositor's `--greeter-test`
//! can type a known-good password; `--root` selects a real root instead.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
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

use dracgreeter::{load_font, read_users, render_sized, GreeterAuth, GreeterState};

/// Build the fixture root the lib tests use: alice ("correct horse
/// battery staple"), a locked user, and the default dracpam config
/// (which carries the `dracgreeter` service). Lives under /tmp and is
/// the test's own artefact, not a system path.
pub fn build_fixture_root() -> Result<PathBuf, String> {
    let root = std::env::temp_dir().join(format!("dracgreeter-fixture-{}", std::process::id()));
    let etc = root.join("etc");
    std::fs::create_dir_all(&etc).map_err(|e| format!("fixture mkdir: {e}"))?;
    let today = dracaccount::today_days();
    let hash = |pw: &str| -> Result<String, String> {
        dracaccount::hash_password(pw).map_err(|e| e.to_string())
    };
    let passwd = "root:x:0:0:root:/root:/bin/dracsh\nalice:x:1000:1000:Alice Liddell:/home/alice:/bin/dracsh\nlocked:x:1001:1001:Locked:/home/locked:/bin/dracsh\n";
    let shadow = format!(
        "root:{}:{today}:0:99999:7:::\nalice:{}:{today}:0:99999:7:::\nlocked:!:{}:0:99999:7:::\n",
        hash("rootpass99")?,
        hash("correct horse battery staple")?,
        today,
    );
    let group = "root:x:0:\nalice:x:1000:\n";
    std::fs::write(etc.join("passwd"), passwd).map_err(|e| format!("fixture passwd: {e}"))?;
    std::fs::write(etc.join("shadow"), shadow).map_err(|e| format!("fixture shadow: {e}"))?;
    std::fs::write(etc.join("group"), group).map_err(|e| format!("fixture group: {e}"))?;
    std::fs::write(etc.join("dracpam.conf"), dracpam::DEFAULT_CONFIG)
        .map_err(|e| format!("fixture dracpam.conf: {e}"))?;
    Ok(root)
}

struct LiveState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    seat: Option<WlSeat>,
    output: Option<WlOutput>,
    keyboard: Option<WlKeyboard>,
    surface: Option<WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    file: Option<File>,
    /// Paint counter: each paint gets its OWN shm file. Reusing one
    /// path (truncate + rewrite) across repaints made the compositor
    /// render a stale buffer — test run 4's frame showed 5 mask dots
    /// after 28 keys, i.e. the buffer from paint 5, not paint 28.
    /// A fresh file per paint is also what real double-buffering does.
    paint_counter: u64,
    width: i32,
    height: i32,
    configured: bool,
    greeter: GreeterState,
    auth: GreeterAuth,
    font: fontdue::Font,
    /// Where the session request is written on auth (step 3);
    /// `/run/dracgreeter` on the live system (dracinit creates it).
    handoff_dir: PathBuf,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    exit_at: Option<Instant>,
    done: bool,
    authed: bool,
}

impl LiveState {
    /// (Re)render the login screen into a fresh shm buffer and commit it.
    /// The file MUST be opened read+write: the compositor mmaps the pool
    /// fd PROT_READ|PROT_WRITE, and a write-only fd fails with EACCES
    /// (proven by the dracwm test client in M2).
    fn paint(&mut self, qh: &QueueHandle<Self>) {
        let (Some(shm), Some(surface)) = (&self.shm, &self.surface) else {
            return;
        };
        if self.width <= 0 || self.height <= 0 {
            return;
        }
        let frame = render_sized(
            &self.greeter,
            &self.font,
            self.width as u32,
            self.height as u32,
        );
        let stride = self.width * 4;
        let size = (stride * self.height) as usize;
        let rgba = frame.to_rgba8();
        // The rendered frame is A8R8G8B8 u32s converted to RGBA8 bytes;
        // wl_shm Argb8888 wants BGRA byte order in memory (little-endian
        // 0xAARRGGBB), so swap R and B back.
        let mut pixels = vec![0u8; size];
        for (dst, src) in pixels.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        let path = format!(
            "/tmp/dracgreeter-live-{}-{}.shm",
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
                eprintln!("GREETER-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("GREETER-ERROR: writing shm file");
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
        println!("GREETER-PAINTED {}x{}", self.width, self.height);
        let _ = std::io::stdout().flush();
    }

    fn create_layer_surface(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(layer_shell)) = (&self.compositor, &self.layer_shell) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            self.output.as_ref(),
            zwlr_layer_shell_v1::Layer::Background,
            "dracgreeter".to_string(),
            qh,
            (),
        );
        layer_surface.set_anchor(
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
        );
        layer_surface.set_exclusive_zone(0);
        layer_surface
            .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        // Empty first commit: the buffer follows the first configure,
        // the same rule as xdg toplevels.
        surface.commit();
        self.surface = Some(surface);
        self.layer_surface = Some(layer_surface);
        println!("GREETER-LAYER-CREATED");
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8). Returns true when
    /// the greeter just authenticated successfully.
    fn handle_key(&mut self, key: u32) -> bool {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("GREETER-ERROR: key before keymap (key={key})");
            return false;
        };
        // Get the syms BEFORE updating the key state, so the syms
        // reported for this event are not affected by the event itself
        // (the conventional xkb order, per the xkbcommon docs).
        // The wl_keyboard `key` is an EVDEV code on the wire (Smithay
        // sends Keycode::new(evdev + 8) as evdev — proven by M2, where
        // KEY_A arrived as key=30); xkbcommon wants the xkb keycode,
        // evdev + 8. xkbcommon's Keycode is a newtype (xkeysym::KeyCode):
        // u32 converts into it; Keysym is a tuple struct over u32, so
        // the match below runs on the converted u32.
        let keycode: xkb::Keycode = (key + 8).into();
        let syms = xkb_state.key_get_syms(keycode).to_vec();
        let utf8 = xkb_state.key_get_utf8(keycode);
        xkb_state.update_key(keycode, xkb::KeyDirection::Down);
        let sym = syms.first().copied().unwrap_or(xkb::Keysym::from(0u32));
        // Keysym's inner u32 is private; convert out for logging + matching.
        let sym_raw: u32 = sym.into();
        println!("GREETER-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        match sym_raw {
            xkb::keysyms::KEY_Return => {
                let ok = self.greeter.attempt_auth(&self.auth);
                if ok {
                    let user = self
                        .greeter
                        .selected_user()
                        .map(|u| u.name.clone())
                        .unwrap_or_default();
                    println!("GREETER-AUTH-OK user={user}");
                    let _ = std::io::stdout().flush();
                    // Step 3 — session handoff: write the request for
                    // dracinit before exiting. A failed write fails
                    // the login outright (fail closed).
                    match dracinit::session::write_session_request(&self.handoff_dir, &user) {
                        Ok(path) => {
                            println!("GREETER-HANDOFF user={user} request={}", path.display());
                            let _ = std::io::stdout().flush();
                            self.authed = true;
                            self.done = true;
                            return true;
                        }
                        Err(e) => {
                            eprintln!("GREETER-HANDOFF-FAIL: {e}");
                            self.authed = false;
                            self.done = true;
                            return false;
                        }
                    }
                }
                println!("GREETER-AUTH-FAIL");
                let _ = std::io::stdout().flush();
            }
            xkb::keysyms::KEY_BackSpace => self.greeter.backspace(),
            xkb::keysyms::KEY_Up => self.greeter.select_prev(),
            xkb::keysyms::KEY_Down => self.greeter.select_next(),
            _ => {
                // Printable text into the password field (one char per
                // key; modifiers and dead keys produce no utf8 here).
                if utf8.chars().count() == 1 {
                    if let Some(c) = utf8.chars().next() {
                        self.greeter.push_char(c);
                    }
                }
            }
        }
        false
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
                // Enum event args arrive as WEnum: unwrap known values.
                let Ok(format) = format.into_result() else {
                    eprintln!("GREETER-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("GREETER-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                // Read the fd into a String (the keymap is NUL-terminated;
                // CString rejects interior NULs, so trim them first).
                let mut file = File::from(fd);
                let mut text = String::new();
                if file.read_to_string(&mut text).is_err() {
                    eprintln!("GREETER-ERROR: reading keymap fd");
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
                        println!("GREETER-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("GREETER-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("GREETER-FOCUS-ENTER");
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                // Enum event args arrive as WEnum: unwrap known values.
                let pressed = matches!(key_state.into_result(), Ok(wl_keyboard::KeyState::Pressed));
                if pressed {
                    let authed = state.handle_key(key);
                    state.paint(qh);
                    if authed {
                        // The auth-OK line is already printed; the loop
                        // exits after this dispatch round.
                    }
                } else if let Some(xkb_state) = &mut state.xkb_state {
                    // Release: same evdev -> xkb conversion as the press.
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
                // The client event carries u32 sizes; the state keeps i32.
                state.width = width as i32;
                state.height = height as i32;
                state.configured = true;
                println!("GREETER-CONFIGURE {width}x{height}");
                let _ = std::io::stdout().flush();
                state.paint(qh);
                println!("GREETER-READY {width}x{height}");
                let _ = std::io::stdout().flush();
            }
            zwlr_layer_surface_v1::Event::Closed => {
                println!("GREETER-CLOSED");
                state.done = true;
            }
            _ => {}
        }
    }
}

pub struct LiveArgs {
    pub root: PathBuf,
    pub font_path: PathBuf,
    pub fixture: bool,
    pub exit_after: u64,
    /// Handoff directory for the session request (default
    /// `/run/dracgreeter`); the test harness passes a scratch dir.
    pub handoff_dir: PathBuf,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    let root = if args.fixture {
        build_fixture_root()?
    } else {
        args.root
    };
    let users = read_users(&root)?;
    if users.is_empty() {
        return Err(format!("no loginable users under {}", root.display()));
    }
    let auth = GreeterAuth::open(&root)?;
    let font = load_font(&args.font_path)?;
    println!(
        "GREETER-USERS {}",
        users
            .iter()
            .map(|u| u.name.clone())
            .collect::<Vec<_>>()
            .join(",")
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
        surface: None,
        layer_surface: None,
        pool: None,
        buffer: None,
        file: None,
        paint_counter: 0,
        width: 0,
        height: 0,
        configured: false,
        greeter: GreeterState::new(users),
        auth,
        font,
        handoff_dir: args.handoff_dir,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        exit_at: Some(Instant::now() + Duration::from_secs(args.exit_after)),
        done: false,
        authed: false,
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

    state.create_layer_surface(&qh);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("GREETER-STARTED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            if state.authed {
                println!("GREETER-LOGGED-IN");
                return Ok(());
            }
            return Err("greeter closed before login".to_string());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("GREETER-EXIT timeout");
                return Err("live greeter timed out without a login".to_string());
            }
        }
        // Wait up to 50 ms for the compositor to send something, then
        // loop (dispatch_pending alone never reads the socket — the
        // same rule as the dracwm test client in M2).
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
