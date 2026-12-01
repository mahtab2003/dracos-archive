//! draclock --live — the lock screen as a real layer-shell Wayland client
//! (Phase 11 M5, step 2).
//!
//! Connects to the compositor, creates a `zwlr_layer_surface_v1` on the
//! Overlay layer (all anchors, exclusive zone 0, Exclusive keyboard
//! interactivity), renders the lock screen from the lib's `render_sized`
//! into a wl_shm buffer, and drives `LockState` from wl_keyboard events
//! decoded through the xkbcommon keymap the compositor sends. On a
//! successful auth it prints `LOCK-UNLOCK-OK` and exits 0 — the
//! compositor sees the client exit and drops the grab, which is what
//! returns input to the session. On a failed auth it prints
//! `LOCK-AUTH-FAIL`, repaints the error frame and stays locked: there
//! is no exit path except a successful unlock (or the `--exit-after`
//! timeout, which is a test escape hatch, not an unlock).
//!
//! `--fixture` builds the same fixture root the lib tests use (alice /
//! "correct horse battery staple") so the compositor's `--lock-test`
//! can type a known-good password; `--root` + `--user` select a real
//! root and locked user instead (step 3 wiring passes both).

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

use draclock::{load_font, render_sized, LockAuth, LockReason, LockState, LockedUser};

/// Build the fixture root the lib tests use: alice ("correct horse
/// battery staple"), a locked user, and the default dracpam config
/// (which carries the `draclock` service). Lives under /tmp and is the
/// test's own artefact, not a system path.
pub fn build_fixture_root() -> Result<PathBuf, String> {
    let root = std::env::temp_dir().join(format!("draclock-fixture-{}", std::process::id()));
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

/// Read the locked user's display name from `<root>/etc/passwd`
/// (first gecos field, or the login name). The fixture user is
/// hard-coded in the caller; this is the real-root path.
fn locked_user(root: &PathBuf, name: &str) -> Result<LockedUser, String> {
    let passwd = std::fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read {}/etc/passwd: {e}", root.display()))?;
    for line in passwd.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() >= 5 && fields[0] == name {
            let display = fields[4].split(',').next().unwrap_or("");
            return Ok(LockedUser {
                name: name.to_string(),
                display: if display.is_empty() {
                    name.to_string()
                } else {
                    display.to_string()
                },
            });
        }
    }
    Err(format!("user {name} not found under {}", root.display()))
}

/// Parse a lock reason: `manual`, `idle:N`, `suspend`.
pub fn parse_reason(text: &str) -> Result<LockReason, String> {
    match text {
        "manual" => Ok(LockReason::Manual),
        "suspend" => Ok(LockReason::Suspend),
        _ => {
            if let Some(n) = text.strip_prefix("idle:") {
                let minutes: u32 = n
                    .parse()
                    .map_err(|_| format!("bad idle minutes in --reason {text}"))?;
                Ok(LockReason::Idle(minutes))
            } else {
                Err(format!(
                    "bad --reason {text} (want manual | idle:N | suspend)"
                ))
            }
        }
    }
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
    /// render a stale buffer — the greeter proved this in M4 step 2
    /// (test run 4's frame showed 5 mask dots after 28 keys).
    paint_counter: u64,
    width: i32,
    height: i32,
    configured: bool,
    lock: LockState,
    auth: LockAuth,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    exit_at: Option<Instant>,
    done: bool,
    unlocked: bool,
}

impl LiveState {
    /// (Re)render the lock screen into a fresh shm buffer and commit it.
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
            &self.lock,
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
            "/tmp/draclock-live-{}-{}.shm",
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
                eprintln!("LOCK-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("LOCK-ERROR: writing shm file");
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
        println!("LOCK-PAINTED {}x{}", self.width, self.height);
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
            // Overlay, not Background: the lock must sit above every
            // session window (the greeter is Background; the lock is
            // the topmost layer by design — D5 / §3.5 step 2).
            zwlr_layer_shell_v1::Layer::Overlay,
            "draclock".to_string(),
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
        println!("LOCK-LAYER-CREATED");
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8). Returns true when
    /// the lock just unlocked successfully.
    fn handle_key(&mut self, key: u32) -> bool {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("LOCK-ERROR: key before keymap (key={key})");
            return false;
        };
        // Get the syms BEFORE updating the key state, so the syms
        // reported for this event are not affected by the event itself
        // (the conventional xkb order, per the xkbcommon docs).
        // The wl_keyboard `key` is an EVDEV code on the wire (Smithay
        // sends Keycode::new(evdev + 8) as evdev — proven by M2, where
        // KEY_A arrived as key=30); xkbcommon wants the xkb keycode,
        // evdev + 8.
        let keycode: xkb::Keycode = (key + 8).into();
        let syms = xkb_state.key_get_syms(keycode).to_vec();
        let utf8 = xkb_state.key_get_utf8(keycode);
        xkb_state.update_key(keycode, xkb::KeyDirection::Down);
        let sym = syms.first().copied().unwrap_or(xkb::Keysym::from(0u32));
        // Keysym's inner u32 is private; convert out for logging + matching.
        let sym_raw: u32 = sym.into();
        println!("LOCK-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        match sym_raw {
            xkb::keysyms::KEY_Return => {
                let ok = self.lock.attempt_auth(&self.auth);
                if ok {
                    println!("LOCK-UNLOCK-OK user={}", self.lock.user.name);
                    let _ = std::io::stdout().flush();
                    self.unlocked = true;
                    self.done = true;
                    return true;
                }
                println!("LOCK-AUTH-FAIL");
                let _ = std::io::stdout().flush();
            }
            xkb::keysyms::KEY_BackSpace => self.lock.backspace(),
            _ => {
                // Printable text into the password field (one char per
                // key; modifiers and dead keys produce no utf8 here).
                if utf8.chars().count() == 1 {
                    if let Some(c) = utf8.chars().next() {
                        self.lock.push_char(c);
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
                    eprintln!("LOCK-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("LOCK-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                // Read the fd into a String (the keymap is NUL-terminated;
                // CString rejects interior NULs, so trim them first).
                let mut file = File::from(fd);
                let mut text = String::new();
                if file.read_to_string(&mut text).is_err() {
                    eprintln!("LOCK-ERROR: reading keymap fd");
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
                        println!("LOCK-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("LOCK-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("LOCK-FOCUS-ENTER");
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
                    let unlocked = state.handle_key(key);
                    state.paint(qh);
                    if unlocked {
                        // The unlock line is already printed; the loop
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
                println!("LOCK-CONFIGURE {width}x{height}");
                let _ = std::io::stdout().flush();
                state.paint(qh);
                println!("LOCK-READY {width}x{height}");
                let _ = std::io::stdout().flush();
            }
            zwlr_layer_surface_v1::Event::Closed => {
                println!("LOCK-CLOSED");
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
    /// Locked user login name (fixture implies alice).
    pub user: String,
    pub reason: LockReason,
    pub exit_after: u64,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    let root = if args.fixture {
        build_fixture_root()?
    } else {
        args.root
    };
    let user = if args.fixture {
        LockedUser {
            name: "alice".into(),
            display: "Alice Liddell".into(),
        }
    } else {
        locked_user(&root, &args.user)?
    };
    let reason = if args.fixture {
        LockReason::Idle(10)
    } else {
        args.reason
    };
    let auth = LockAuth::open(&root)?;
    let font = load_font(&args.font_path)?;
    println!("LOCK-USER {}", user.name);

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
        lock: LockState::new(user, reason),
        auth,
        font,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        // `--exit-after 0` disables the timeout: a lock started by
        // dracinit must run until the user unlocks it — a timeout
        // exit destroys the layer surface and drops the compositor
        // grab WITHOUT a password (fail-open), so the production
        // lock trigger always passes 0. The test path passes an
        // explicit number and keeps its deadline.
        exit_at: if args.exit_after == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(args.exit_after))
        },
        done: false,
        unlocked: false,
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
    println!("LOCK-STARTED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            if state.unlocked {
                println!("LOCK-UNLOCKED");
                return Ok(());
            }
            return Err("lock closed before unlock".to_string());
        }
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("LOCK-EXIT timeout");
                return Err("live lock timed out without an unlock".to_string());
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
