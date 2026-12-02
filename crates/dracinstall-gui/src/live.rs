//! `dracinstall-gui --live` — the installer as a real xdg-shell
//! toplevel client (Phase 14 M2).
//!
//! One `xdg_toplevel` window (`app_id "dracinstall-gui"`, title
//! "dracOS Installer"), no fixed size — so the compositor tiles it
//! like any other application window, and it takes keyboard focus
//! on map like every other toplevel. The client renders
//! `render_sized(installer, font, w, h)` into a fresh wl_shm
//! buffer per paint (the greeter lesson: reusing one path made the
//! compositor render a stale buffer) and repaints on every
//! configure and every key.
//!
//! A 0-size first configure paints the lib default 1280x720 so the
//! window maps (the test-client rule: the compositor sends an
//! unsized configure from `new_toplevel`, then the sized layout
//! configure); the sized configure repaints at the layout size.
//!
//! The installer loads the REAL disk list once at start
//! (`Installer::load_disks_into` on the sysfs + device roots).
//! The roots default to `/sys` and `/dev`; the test-only env
//! overrides `DRACINSTALL_GUI_SYS_ROOT` /
//! `DRACINSTALL_GUI_DEV_ROOT` let the compositor test point the
//! client at a fixture sysfs tree (never at the live system).
//! Keyboard drives `Installer::apply_key`: arrows move the
//! selection, Tab cycles the fields, typing edits the focused
//! field, Enter advances, Back (Backspace *and* Escape — the
//! footer says "Esc back") deletes a character of a non-empty
//! field or goes back a step. There is NO Escape-close: the
//! window closes on the compositor's toplevel Close, or the
//! client exits on the `--exit-after` timeout.
//!
//! Starting the install (Enter on Summary with a valid plan)
//! runs the REAL engine in a worker thread
//! ([`InstallRunner`]) — except when the test-only env var
//! `DRACINSTALL_GUI_FAKE_INSTALL=1` is set, in which case the
//! client feeds a SCRIPTED event stream instead (Started
//! "apply_layout" → Detail lines → Finished → Done). A real
//! install inside the compositor test would partition the host
//! disk — never. The fake path is gated strictly on that env
//! var; a normal `--live` run never takes it.
//!
//! Markers for the compositor test: `INSTALL-READY` (first
//! paint), `INSTALL-KEY-RECEIVED key=<evdev> sym=<hex>` per key,
//! `INSTALL-STATE step=<Step> username="<name>"
//! field=<UserField> phase="<phase>" errors=<n>
//! status="<status>"` after every handled key and every fed
//! install event (the state proof — the test reads it, it never
//! trusts the frame alone for the step), `INSTALL-CLOSED` on
//! toplevel close, `INSTALL-EXIT` on exit. The password is
//! never printed, in any marker.
//!
//! Pointer clicks are not wired in this step (the Phase 12/13
//! clients do not do pointer either).

use std::collections::VecDeque;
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

use dracinstall::apply::ApplyConfig;
use dracinstall::bootloader::BootloaderConfig;
use dracinstall::engine::EngineConfig;
use dracinstall::install::InstallConfig;
use dracinstall::log::InstallLog;
use dracinstall::progress::ProgressEvent;
use dracinstall_gui::{
    load_font, render_sized, Frame, InstallRunner, Installer, InstallerKey, Step,
};

/// Map an xkb keysym (+ the utf8 text of the key, if any) to an
/// installer key. Pure function, unit-tested below: the live
/// client's key handling stays testable without Wayland.
///
/// Backspace and Escape both map to [`InstallerKey::Back`]: on a
/// text field Back deletes a character when the field is
/// non-empty, otherwise it goes back a step (the lib rule — the
/// footer says "Esc back").
pub fn key_to_installer_key(sym: u32, utf8: &str) -> Option<InstallerKey> {
    match sym {
        xkb::keysyms::KEY_Up => Some(InstallerKey::Up),
        xkb::keysyms::KEY_Down => Some(InstallerKey::Down),
        xkb::keysyms::KEY_Left => Some(InstallerKey::Left),
        xkb::keysyms::KEY_Right => Some(InstallerKey::Right),
        xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter => Some(InstallerKey::Enter),
        xkb::keysyms::KEY_Tab | xkb::keysyms::KEY_ISO_Left_Tab => Some(InstallerKey::Tab),
        xkb::keysyms::KEY_BackSpace => Some(InstallerKey::Back),
        xkb::keysyms::KEY_Escape => Some(InstallerKey::Back),
        _ => {
            let mut chars = utf8.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_control() => Some(InstallerKey::Char(c)),
                _ => None,
            }
        }
    }
}

/// The scripted event stream the fake-install path feeds, one
/// event per loop iteration. The disk name comes from the
/// selected disk so the Detail lines name the real target.
fn fake_install_events(disk: &str) -> VecDeque<ProgressEvent> {
    VecDeque::from([
        ProgressEvent::Started("apply_layout"),
        ProgressEvent::Detail(format!("Writing partition table on /dev/{disk}")),
        ProgressEvent::Detail("Formatting root ext4".to_string()),
        ProgressEvent::Finished("apply_layout"),
        ProgressEvent::Started("packages"),
        ProgressEvent::Detail("Installing drac-core".to_string()),
        ProgressEvent::Finished("packages"),
        ProgressEvent::Done,
    ])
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
    installer: Installer,
    font: fontdue::Font,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    exit_at: Option<Instant>,
    done: bool,
    /// Test-only: feed the scripted install stream instead of
    /// running the real engine. Set only from
    /// `DRACINSTALL_GUI_FAKE_INSTALL=1` (see `run_live`).
    fake_install: bool,
    /// Scripted events still to feed (fake path only).
    fake_events: VecDeque<ProgressEvent>,
    /// The real engine worker (real path only).
    runner: Option<InstallRunner>,
    /// True once an install has been started (either path), so a
    /// later key can never re-queue the fake stream or respawn
    /// the worker.
    install_started: bool,
    /// Engine inputs for the real path.
    repo: String,
    target_root: PathBuf,
    kernel_dir: PathBuf,
    log_path: PathBuf,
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
            &self.installer,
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
            "/tmp/dracinstall-gui-live-{}-{}.shm",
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
                eprintln!("INSTALL-ERROR: creating shm file: {e}");
                return;
            }
        };
        if file.set_len(size as u64).is_err() || file.write_all(&pixels).is_err() {
            eprintln!("INSTALL-ERROR: writing shm file");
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
            println!("INSTALL-READY {}x{}", self.width, self.height);
            let _ = std::io::stdout().flush();
        }
        println!("INSTALL-PAINTED {}x{}", self.width, self.height);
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
        println!("INSTALL-CLOSED");
        let _ = std::io::stdout().flush();
    }

    /// The state proof: step + username + focused field + phase +
    /// validation-error count + status, printed after every
    /// handled key and every fed install event (and once at
    /// start). The password is never printed.
    fn print_state(&self) {
        println!(
            "INSTALL-STATE step={:?} username=\"{}\" field={:?} phase=\"{}\" errors={} status=\"{}\"",
            self.installer.step,
            self.installer.username,
            self.installer.user_field,
            self.installer.current_phase.as_deref().unwrap_or("-"),
            self.installer.validation_errors.len(),
            self.installer.status,
        );
        let _ = std::io::stdout().flush();
    }

    /// Start the install worker now that the state machine has
    /// moved to Installing (Enter on Summary with a valid plan).
    /// Fake path: queue the scripted events. Real path: build
    /// the plan again (it just validated) and spawn the engine
    /// worker; a failure to start feeds `Failed` honestly.
    fn maybe_start_install(&mut self) {
        if self.installer.step != Step::Installing || self.install_started {
            return;
        }
        self.install_started = true;
        if self.fake_install {
            let disk = self
                .installer
                .selected_disk()
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "-".to_string());
            self.fake_events = fake_install_events(&disk);
            return;
        }
        match self.installer.build_plan() {
            Ok(plan) => {
                let engine_cfg = EngineConfig {
                    apply: ApplyConfig::live(self.target_root.clone(), false),
                    install: InstallConfig::live(self.repo.clone()),
                    bootloader: BootloaderConfig {
                        kernel_dir: Some(self.kernel_dir.clone()),
                        ..BootloaderConfig::defaults()
                    },
                    others: Vec::new(),
                };
                match InstallLog::open_path(&self.log_path) {
                    Ok(log) => {
                        self.runner = Some(InstallRunner::start(plan, engine_cfg, log));
                    }
                    Err(e) => {
                        self.installer.feed_event(ProgressEvent::Failed(format!(
                            "open log {}: {e}",
                            self.log_path.display()
                        )));
                    }
                }
            }
            Err(errs) => {
                self.installer.feed_event(ProgressEvent::Failed(format!(
                    "plan failed validation after start: {}",
                    errs.join("; ")
                )));
            }
        }
    }

    /// One pressed key (xkb keycode, i.e. evdev + 8).
    fn handle_key(&mut self, key: u32, qh: &QueueHandle<Self>) {
        let Some(xkb_state) = &mut self.xkb_state else {
            eprintln!("INSTALL-ERROR: key before keymap (key={key})");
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
        println!("INSTALL-KEY-RECEIVED key={key} sym={sym_raw:#x} utf8={utf8:?}");
        let _ = std::io::stdout().flush();
        let Some(installer_key) = key_to_installer_key(sym_raw, &utf8) else {
            return;
        };
        self.installer.apply_key(installer_key);
        self.maybe_start_install();
        self.print_state();
        self.paint(qh);
    }

    /// Feed one pending install event per loop iteration (fake
    /// path: the scripted stream; real path: the worker's
    /// channel), repainting after each so the Installing frame
    /// shows the progress as it arrives.
    fn poll_install(&mut self, qh: &QueueHandle<Self>) {
        if self.installer.step != Step::Installing {
            return;
        }
        if let Some(ev) = self.fake_events.pop_front() {
            self.installer.feed_event(ev);
            self.print_state();
            self.paint(qh);
            return;
        }
        if let Some(runner) = &mut self.runner {
            let before_step = self.installer.step;
            let before_finished = self.installer.finished_phases.len();
            let before_details = self.installer.detail_log.len();
            let before_phase = self.installer.current_phase.clone();
            runner.poll(&mut self.installer);
            if self.installer.step != before_step
                || self.installer.finished_phases.len() != before_finished
                || self.installer.detail_log.len() != before_details
                || self.installer.current_phase != before_phase
            {
                self.print_state();
                self.paint(qh);
            }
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
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                let Ok(format) = format.into_result() else {
                    eprintln!("INSTALL-ERROR: unknown keymap format {format:?}");
                    return;
                };
                if format != KeymapFormat::XkbV1 {
                    eprintln!("INSTALL-ERROR: unsupported keymap format {format:?}");
                    return;
                }
                // Positioned read at offset 0 for exactly `size`
                // bytes: the keymap fd arrives over SCM_RIGHTS, so
                // every client shares one open file description —
                // a plain read starts wherever the last reader left
                // the offset, and a second client binding mid-read
                // can rewind it (live guest run 1: the installer
                // read a duplicated prefix and failed to parse the
                // same keymap the desk shell parsed). `read_exact_at`
                // never moves the shared offset, so each client
                // reads the keymap cleanly whatever the others do.
                // `size` is the compositor's own byte count; cap it
                // so a corrupt size cannot ask for a huge buffer.
                if size > 1_048_576 {
                    eprintln!("INSTALL-ERROR: keymap size {size} over cap");
                    return;
                }
                let file = File::from(fd);
                let mut bytes = vec![0u8; size as usize];
                if file.read_exact_at(&mut bytes, 0).is_err() {
                    eprintln!("INSTALL-ERROR: reading keymap fd");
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
                        println!("INSTALL-KEYMAP-OK size={size}");
                    }
                    None => eprintln!("INSTALL-ERROR: keymap did not parse"),
                }
                let _ = std::io::stdout().flush();
            }
            wl_keyboard::Event::Enter { .. } => {
                println!("INSTALL-FOCUS-ENTER");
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
                    (
                        dracinstall_gui::WIDTH as i32,
                        dracinstall_gui::HEIGHT as i32,
                    )
                };
                if w != state.width || h != state.height {
                    println!("INSTALL-CONFIGURE {w}x{h}");
                    let _ = std::io::stdout().flush();
                    state.width = w;
                    state.height = h;
                    state.paint(qh);
                }
            }
            xdg_toplevel::Event::Close => {
                // The server asked us to close: destroy the window
                // and exit (the test's Escape path goes back a step
                // instead — both end here only via the server).
                let _ = proxy;
                state.close();
            }
            _ => {}
        }
    }
}

pub struct LiveArgs {
    pub font_path: PathBuf,
    pub exit_after: u64,
    pub repo: String,
    pub target_root: PathBuf,
    pub kernel_dir: PathBuf,
    pub log_path: PathBuf,
}

pub fn run_live(args: LiveArgs) -> Result<(), String> {
    // Test-only env overrides for the disk roots (the compositor
    // test points the client at a fixture sysfs tree); the live
    // media runs with the real /sys and /dev.
    let sys_root = std::env::var("DRACINSTALL_GUI_SYS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys"));
    let dev_root = std::env::var("DRACINSTALL_GUI_DEV_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/dev"));
    // Test-only: the compositor test sets this to feed a scripted
    // install stream instead of partitioning a disk. A normal
    // --live run never sets it and always runs the real engine.
    let fake_install = std::env::var("DRACINSTALL_GUI_FAKE_INSTALL")
        .map(|v| v == "1")
        .unwrap_or(false);

    let mut installer = Installer::new(dractheme::Theme::dark_default());
    installer.load_disks_into(&sys_root, &dev_root);
    println!(
        "INSTALL-START disks={} disk_error={:?} fake_install={}",
        installer.disks.len(),
        installer.disk_error,
        fake_install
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
        installer,
        font,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        exit_at: Some(Instant::now() + Duration::from_secs(args.exit_after)),
        done: false,
        fake_install,
        fake_events: VecDeque::new(),
        runner: None,
        install_started: false,
        repo: args.repo,
        target_root: args.target_root,
        kernel_dir: args.kernel_dir,
        log_path: args.log_path,
    };
    state.print_state();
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
    toplevel.set_title("dracOS Installer".to_string());
    toplevel.set_app_id("dracinstall-gui".to_string());
    surface.commit();
    state.surface = Some(surface);
    state.xdg_surface = Some(xdg_surface);
    state.toplevel = Some(toplevel);
    eq.flush().map_err(|e| format!("flush: {e}"))?;
    println!("INSTALL-WINDOW-CREATED");
    let _ = std::io::stdout().flush();

    loop {
        eq.dispatch_pending(&mut state)
            .map_err(|e| format!("dispatch_pending: {e}"))?;
        eq.flush().map_err(|e| format!("flush: {e}"))?;
        if state.done {
            println!("INSTALL-EXIT closed");
            return Ok(());
        }
        state.poll_install(&qh);
        if let Some(exit_at) = state.exit_at {
            if Instant::now() >= exit_at {
                println!("INSTALL-EXIT timeout");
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
    fn key_map_arrows_and_enter_tab() {
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Up, ""),
            Some(InstallerKey::Up)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Down, ""),
            Some(InstallerKey::Down)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Left, ""),
            Some(InstallerKey::Left)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Right, ""),
            Some(InstallerKey::Right)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Return, ""),
            Some(InstallerKey::Enter)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_KP_Enter, ""),
            Some(InstallerKey::Enter)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Tab, ""),
            Some(InstallerKey::Tab)
        );
    }

    #[test]
    fn key_map_backspace_and_escape_are_back() {
        // Both physical keys map to Back: delete a character
        // when the field is non-empty, else go back a step.
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_BackSpace, ""),
            Some(InstallerKey::Back)
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_Escape, ""),
            Some(InstallerKey::Back)
        );
    }

    #[test]
    fn key_map_printable_chars() {
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_a, "a"),
            Some(InstallerKey::Char('a'))
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_5, "5"),
            Some(InstallerKey::Char('5'))
        );
        assert_eq!(
            key_to_installer_key(xkb::keysyms::KEY_minus, "-"),
            Some(InstallerKey::Char('-'))
        );
    }

    #[test]
    fn key_map_other_keys_are_ignored() {
        assert_eq!(key_to_installer_key(xkb::keysyms::KEY_F1, ""), None);
        assert_eq!(key_to_installer_key(xkb::keysyms::KEY_Shift_L, ""), None);
        // A control character via utf8 (e.g. Return's "\r") is
        // ignored — Return is handled by keysym above.
        assert_eq!(key_to_installer_key(0, "\r"), None);
        assert_eq!(key_to_installer_key(0, ""), None);
    }

    #[test]
    fn fake_install_events_end_in_done() {
        let events = fake_install_events("vda");
        assert_eq!(events.len(), 8);
        assert!(matches!(events[0], ProgressEvent::Started(_)));
        assert!(matches!(events[7], ProgressEvent::Done));
        // Feeding the whole stream reaches Done, like the lib test.
        let mut installer = Installer::new(dractheme::Theme::dark_default());
        installer.step = Step::Installing;
        for ev in events {
            installer.feed_event(ev);
        }
        assert_eq!(installer.step, Step::Done);
    }
}
