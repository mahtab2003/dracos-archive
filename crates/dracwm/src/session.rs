//! Phase 11 M2: the dracwm session — Wayland event loop, xdg-shell window
//! management (tiling + floating layout, focus, synthetic input) and
//! composited headless rendering.
//!
//! `--session-test` runs the full M2 check headlessly: it starts the
//! compositor, spawns `dracwm-test-client` (2 tiled + 1 floating window),
//! waits for the windows to map and settle at their layout sizes, sends
//! synthetic pointer + keyboard input and checks the client echoes it,
//! renders the composited frame to `frame-m2-composited.png`, closes the
//! floating window via `xdg_toplevel.close`, waits for the unmap, and
//! renders `frame-m2-after-unmap.png`. Exit 0 + `SESSION-TEST-OK` on
//! success.
//!
//! API notes (verified against the vendored Smithay 0.7.0 source):
//! - Clients arrive through `ListeningSocketSource` in the calloop loop;
//!   protocol messages are dispatched by an explicit
//!   `display.dispatch_clients()` + `flush_clients()` each iteration (the
//!   minimal.rs pattern).
//! - A window is floating when its client set a fixed size, i.e. the
//!   `SurfaceCachedState` min_size == max_size and both non-zero.
//! - Unmap is `Space::refresh()` dropping dead elements; the test waits
//!   for the element count to fall.
//! - Rendering reuses the M1 Pixman path but draws each mapped window with
//!   `render_elements_from_surface_tree` at its space location, back to
//!   front (float mapped last, so it draws on top).
//!
//! Phase 11 M5 step 3: the input-activity feed for dracinit's idle
//! lock. Every input the compositor delivers — synthetic in the test
//! path (`send_synthetic_input`), real libinput events in the live
//! path (`handle_libinput_event`, Phase 14 M4a) — touches
//! [`LAST_INPUT_PATH`] (content = unix seconds).
//! dracinit polls the file's mtime: a session with no input for
//! `LOCK_IDLE_SECS` is idle and gets locked. The touch is best
//! effort and never fails a frame: on a system where /run is not
//! writable by the compositor the file simply stays absent and
//! dracinit falls back to the session-start time.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Input-activity feed for dracinit's idle lock (M5 step 3): the
/// compositor touches this file on every delivered input event.
/// dracinit reads its mtime (`dracinit::session::LAST_INPUT_PATH` —
/// the same path, kept in sync by the tests in both crates).
pub const LAST_INPUT_PATH: &str = "/run/dracwm/last-input";

/// Touch the input-activity feed: create the parent directory and
/// write the current unix time. Best effort — any failure is
/// swallowed, the caller must never fail a frame over this file.
pub fn touch_last_input(path: &Path) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format!("{now}\n"));
}

// ---------------------------------------------------------------------------
// Phase 14 M3: the live desktop (`dracwm --live-desktop`).
// ---------------------------------------------------------------------------

/// PNG evidence file for the live desktop: the composited desktop +
/// installer frame, written when the session becomes ready and
/// refreshed every [`LIVE_DESKTOP_FRAME_SECS`] while it runs, so a
/// guest driver can prove the desktop over serial.
pub const LIVE_DESKTOP_FRAME: &str = "frame-live-desktop.png";
/// Seconds between live-desktop frame refreshes (LiveRunning phase).
pub const LIVE_DESKTOP_FRAME_SECS: u64 = 30;
/// Applications directory the live desk shell reads on the live
/// media (the installer launcher entry lives there).
pub const LIVE_DESKTOP_APPS_DIR: &str = "/usr/share/dracos/applications";
/// The live clients' `--exit-after` bound, in seconds (10 years).
/// Both live clients exit on their own `--exit-after` timeout (their
/// defaults are 600 s / 120 s, both test-harness bounds), so the
/// live desktop passes a decade: the session ends by signal, never
/// by a client timing out mid-install.
pub const LIVE_DESKTOP_EXIT_AFTER_SECS: u64 = 315_360_000;

/// Shutdown flag for the live desktop: SIGTERM/SIGINT set it, the
/// tick checks it every 100 ms and ends the run cleanly (children
/// reaped, exit 0). A plain `AtomicBool` store is async-signal-safe;
/// nothing else runs in the handler.
static LIVE_SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn live_shutdown_handler(_sig: libc::c_int) {
    LIVE_SHUTDOWN.store(true, Ordering::SeqCst);
}

/// Install the SIGTERM/SIGINT handler for `--live-desktop`. Called
/// before the DRM backend is built so a signal during startup still
/// ends the run cleanly instead of leaving a half-built session.
pub fn install_live_shutdown_handler() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            live_shutdown_handler as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            live_shutdown_handler as *const () as libc::sighandler_t,
        );
    }
}

/// True once SIGTERM/SIGINT arrived since the handler was installed.
pub fn live_shutdown_requested() -> bool {
    LIVE_SHUTDOWN.load(Ordering::SeqCst)
}

use smithay::backend::drm::{DrmDeviceNotifier, DrmEvent};
use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Device as InputDevice, InputEvent, KeyState,
    KeyboardKeyEvent, PointerButtonEvent, PointerMotionEvent,
};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::utils::{draw_render_elements, on_commit_buffer_handler};
use smithay::backend::renderer::{Bind, Color32F, Frame, Renderer};
use smithay::desktop::space::Space;
use smithay::desktop::{Window, WindowSurfaceType};
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::input::pointer::{ButtonEvent, CursorImageStatus, MotionEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_buffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Logical, Physical, Point, Rectangle, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    with_states, with_surface_tree_downward, CompositorClientState, CompositorHandler,
    CompositorState, SurfaceAttributes, TraversalAction,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceCachedState, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::{
    delegate_compositor, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
};

use crate::drm::DrmBackend;
use crate::{
    centered_rect, pixel_at, tile_layout, work_area, ACCENT_BAR_HEIGHT, COLOR_BACKGROUND,
    COLOR_EMBER, DEFAULT_HEIGHT, DEFAULT_WIDTH,
};

/// Solid colour of tiled window 1 (blue) — must match the test client's
/// `--window tile:2e6fe2` argument.
pub const TILE1_COLOR: [u8; 4] = [0x2e, 0x6f, 0xe2, 0xff];
/// Solid colour of tiled window 2 (ember) — must match `--window tile:e2482e`.
pub const TILE2_COLOR: [u8; 4] = COLOR_EMBER;
/// Solid colour of the floating window (green) — must match `--window float:3fae6a`.
pub const FLOAT_COLOR: [u8; 4] = [0x3f, 0xae, 0x6a, 0xff];
/// Fixed size of the floating test window (a const tuple: `Size::new` is
/// not const in Smithay 0.7.0, so callers convert with `Size::from`).
pub const FLOAT_SIZE: (i32, i32) = (480, 300);
/// Number of windows the session test expects the client to map.
pub const TEST_WINDOW_COUNT: usize = 3;
/// evdev keycode for KEY_A (30) as an xkb keycode (evdev + 8).
pub const KEY_A_XKB: u32 = 38;
/// evdev button code for BTN_LEFT.
pub const BTN_LEFT: u32 = 0x110;
/// evdev keycode for KEY_ENTER (28).
pub const KEY_ENTER_EVDEV: u32 = 28;
/// evdev keycode for KEY_ESC (1).
pub const KEY_ESC_EVDEV: u32 = 1;
/// evdev keycode for KEY_BACKSPACE (14).
pub const KEY_BACKSPACE_EVDEV: u32 = 14;
/// evdev keycode for KEY_UP (103).
pub const KEY_UP_EVDEV: u32 = 103;
/// evdev keycode for KEY_DOWN (108).
pub const KEY_DOWN_EVDEV: u32 = 108;
/// evdev keycodes for KEY_F2 (60) / KEY_F3 (61): the desk-test keys
/// that open the notification centre / quick settings (M2 step 2).
pub const KEY_F2_EVDEV: u32 = 60;
pub const KEY_F3_EVDEV: u32 = 61;
/// evdev keycodes for the fixture password "correct horse battery
/// staple" (a=30 b=48 c=46 e=18 h=35 l=38 o=24 p=25 r=19 s=31 t=20
/// y=21 space=57), typed one per tick in the greeter test.
pub const GREETER_PASSWORD_EVDEV: &[u32] = &[
    46, 24, 19, 19, 18, 46, 20, 57, 35, 24, 19, 31, 18, 57, 48, 30, 20, 20, 18, 19, 21, 57, 31, 20,
    30, 25, 38, 18,
];
/// evdev keycodes for the desk-test query "mark" (m=50 a=30 r=19
/// k=37), typed one per tick in the desk test. The query filters the
/// test apps dir down to the Marker app only.
pub const DESK_QUERY_EVDEV: &[u32] = &[50, 30, 19, 37];
/// evdev keycodes for the fm test: Down, Up, Enter — one per tick.
/// Selection moves to `empty`, back to `docs`, Enter enters `docs`.
pub const FM_KEYS_EVDEV: &[u32] = &[KEY_DOWN_EVDEV, KEY_UP_EVDEV, KEY_ENTER_EVDEV];
/// evdev keycodes for the term test: `echo hello-termtest` +
/// Return, one per tick (e=18 c=46 h=35 o=24 space=57, minus=12,
/// t=20 r=19 m=50 s=31; Return=28). Lowercase only: the test sends
/// single keys with no modifiers, so no Shift+letter is possible.
/// The marker is lowercase for the same reason — the shell prints
/// it back verbatim, so case is irrelevant to the proof.
pub const TERM_KEYS_EVDEV: &[u32] = &[
    18,
    46,
    35,
    24,
    57,
    35,
    18,
    38,
    38,
    24,
    12,
    20,
    18,
    19,
    50,
    20,
    18,
    31,
    20,
    KEY_ENTER_EVDEV,
];
/// evdev keycodes for the term test's exit: `exit` + Return
/// (e=18 x=45 i=23 t=20).
pub const TERM_EXIT_EVDEV: &[u32] = &[18, 45, 23, 20, KEY_ENTER_EVDEV];
/// evdev keycodes for the store test: the query "desk" (d=32 e=18
/// s=31 k=37), typed one per tick. The query filters the 5-package
/// fixture index down to `dracdesk` only — every fixture name
/// contains "drac", so "drac" would match all 5.
pub const STORE_KEYS_EVDEV: &[u32] = &[32, 18, 31, 37];
/// Calc mode (Phase 13 M2 step 2): evdev codes typing `9-4/2=`
/// on the main row — KEY_9 (10), KEY_MINUS (12), KEY_4 (5),
/// KEY_SLASH (53), KEY_2 (3), KEY_EQUAL (13). (Evdev 43 is
/// KEY_BACKSLASH, not slash — the third live-test run proved it:
/// key 43 arrived as sym 0x5c and the client correctly ignored
/// it, so the expression came out `9-42`.) The main row is used
/// deliberately: the first calc live test typed through the keypad
/// and proved the keypad digits arrive as navigation syms while
/// NumLock is off (KP_2 → 0xff99 KP_Down, KP_3 → KP_Next, KP_4 →
/// KP_Left), so a keypad-typed expression is empty. The keypad
/// syms are still mapped in the client (unit-tested) for a real
/// keyboard with NumLock on; the compositor test must not depend
/// on the NumLock state.
pub const CALC_KEYS_EVDEV: &[u32] = &[10, 12, 5, 53, 3, 13];
/// Edit mode (Phase 13 M2 step 2): the counted keys — `H`, `i`,
/// then `s` (the Ctrl+S save, sent while Control is held by the
/// chord phases). Control itself (LEFTCTRL, evdev 29) is sent by
/// the hold pair and produces no EDIT-KEY-RECEIVED line.
pub const EDIT_KEYS_EVDEV: &[u32] = &[35, 23, 31];
/// Edit mode: the keys typed by the TypeEditKeys phase (`H`, `i`)
/// — the `s` is sent separately by the Ctrl+S chord phases.
pub const EDIT_TYPE_EVDEV: &[u32] = &[35, 23];
/// Edit mode: the Control key held for the Ctrl+S chord.
pub const EDIT_CTRL_EVDEV: u32 = 29;
/// Image mode (Phase 13 M3 step 2): evdev codes typing `=` then
/// `]` — KEY_EQUAL (13) zooms in (bare `=` is the unshifted `+`
/// key, so no Shift is needed), KEY_RIGHTBRACKET (27) cycles to
/// the next sibling image. The fixture dir holds `quadrants.png`
/// + `gradient.jpg`, so `]` moves from the PNG to the JPEG.
pub const IMAGE_KEYS_EVDEV: &[u32] = &[13, 27];
/// Archive mode (Phase 13 M3 step 2): evdev codes typing Down
/// then `x` — KEY_DOWN (108) moves the selection to row 1,
/// KEY_X (45) extracts all 4 entries to the test's extract dir.
pub const ARCHIVE_KEYS_EVDEV: &[u32] = &[108, 45];
/// Task mode (Phase 13 M4 step 2): evdev codes typing Down then
/// `s` — KEY_DOWN (108) moves the selection to row 1, KEY_S (31)
/// cycles the sort to memory. No kill key is ever sent: the test
/// must not signal a live process.
pub const TASK_KEYS_EVDEV: &[u32] = &[108, 31];
/// Log mode (Phase 13 M4 step 2): evdev codes typing `3` then
/// Down then `f` — KEY_3 (4) filters to errors only, KEY_DOWN
/// (108) moves the selection to row 1, KEY_F (33) toggles follow
/// (re-reads the fixture).
pub const LOG_KEYS_EVDEV: &[u32] = &[4, 108, 33];
/// Disk mode (Phase 13 M4 step 2): evdev codes typing Down then
/// `f` — KEY_DOWN (108) moves the selection to row 1, KEY_F (33)
/// presses the Format stub (it writes nothing).
pub const DISK_KEYS_EVDEV: &[u32] = &[108, 33];
/// Update mode (Phase 13 M5 step 2): evdev codes typing Down then
/// `u` — KEY_DOWN (108) moves the selection to row 1, KEY_U (22)
/// re-checks (re-reads the fixture index + installed DB). No apply
/// key is ever sent: the test must not attempt an install.
pub const UPDATE_KEYS_EVDEV: &[u32] = &[108, 22];
/// Install mode (Phase 14 M2 step 2): evdev codes driving the
/// installer Welcome → Edition → Disk → Layout → User → Summary
/// by keyboard, then Enter on Summary for the scripted fake
/// install. KEY_ENTER (28) advances each step; the four
/// KEY_BACKSPACE (14) clear the pre-filled username "drac" before
/// it is re-typed (the User step's typing replaces the default —
/// the backspaces make the drive correct whether the client
/// appends or replaces); KEY_TAB (15) cycles Username → Password
/// → Confirm; the password is "correct-horse-battery" (21 keys,
/// typed twice). No real install is ever driven: Summary's Enter
/// runs only the fake-install hook (DRACINSTALL_GUI_FAKE_INSTALL=1),
/// which feeds scripted ProgressEvents instead of partitioning a disk.
pub const INSTALL_KEYS_EVDEV: &[u32] = &[
    // Welcome → Edition → Disk → Layout → User.
    28, 28, 28, 28, // Clear the pre-filled username, then type "drac".
    14, 14, 14, 14, 32, 19, 30, 46, // Tab → Password: "correct-horse-battery".
    15, 46, 24, 19, 19, 18, 46, 20, 12, 35, 24, 19, 31, 18, 12, 48, 30, 20, 20, 18, 19, 21,
    // Tab → Confirm: the same password again.
    15, 46, 24, 19, 19, 18, 46, 20, 12, 35, 24, 19, 31, 18, 12, 48, 30, 20, 20, 18, 19, 21,
    // Enter on User → Summary.
    28,
];
/// Backup mode (Phase 13 M5 step 2): evdev codes typing Down then
/// End — both are navigation no-ops on the empty list (the host
/// dir is not btrfs, so the load honestly fails and the frame shows
/// the real load error). No restore/delete/create key is ever sent:
/// the stubs are pressed only in the offscreen selftests, never live.
pub const BACKUP_KEYS_EVDEV: &[u32] = &[108, 107];
/// Keychain mode (Phase 13 M5 step 2): evdev codes typing `r`
/// then Down — KEY_R (19) refreshes (re-reads the fixture vault
/// with the same key; the refresh resets the selection to 0, so
/// it goes FIRST), KEY_DOWN (108) then moves the selection to
/// row 1, leaving the refreshed status in place. No add/delete key
/// is ever sent: the stubs are pressed only in the offscreen
/// selftests, never live.
pub const KEYCHAIN_KEYS_EVDEV: &[u32] = &[19, 108];
/// Network mode (Phase 13 M5 step 2): evdev codes typing Down
/// then `r` — KEY_DOWN (108) moves the selection to row 1, KEY_R
/// (19) refreshes (re-reads the fixture profile dir). No apply key
/// is ever sent: the stub is pressed only in the offscreen
/// selftests, never live.
pub const NET_KEYS_EVDEV: &[u32] = &[108, 19];
/// Calendar mode (Phase 13 M6 step 2): evdev codes typing Down
/// then `t` — KEY_DOWN (108) moves the selection a week forward
/// (1st -> 8th), KEY_T (20) jumps back to today. No add key is
/// ever sent: the stub is pressed only in the offscreen
/// selftests, never live.
pub const CAL_KEYS_EVDEV: &[u32] = &[108, 20];
/// Contacts mode (Phase 13 M6 step 2): evdev codes typing Down
/// then `d` — KEY_DOWN (108) moves the selection to row 1, KEY_D
/// (32) presses the Delete stub (it writes nothing — deleting
/// needs a confirmation step first). No add key is ever sent.
pub const CONTACTS_KEYS_EVDEV: &[u32] = &[108, 32];
/// Clipboard mode (Phase 13 M6 step 2): evdev codes typing Down
/// then `c` — KEY_DOWN (108) moves the selection to row 1, KEY_C
/// (46) presses the Copy stub (it writes nothing — copying needs
/// the wl_data_device write path). No clear key is ever sent.
pub const CLIP_KEYS_EVDEV: &[u32] = &[108, 46];
/// Font mode (Phase 13 M6 step 2): evdev codes typing `v` then
/// Down then `v` — KEY_V (47) switches from the charmap view the
/// client starts in to the font list (the client starts in
/// charmap: FontViewer::new defaults to Charmap, FONT-START
/// prints view=charmap — a Down first would move the charmap
/// cell, not the font selection), KEY_DOWN (108) moves the
/// selection to row 1 in the list, KEY_V (47) switches back to
/// the charmap. No other key is ever sent.
pub const FONT_KEYS_EVDEV: &[u32] = &[47, 108, 47];
/// Screenshots mode (Phase 13 M6 step 2): evdev codes typing Down
/// then `c` — KEY_DOWN (108) moves the selection to row 1 (the
/// list is newest-first), KEY_C (46) presses the Capture stub (it
/// writes nothing — capture needs the dracwm screenshot
/// protocol). No record key is ever sent.
pub const SHOT_KEYS_EVDEV: &[u32] = &[108, 46];
/// Media mode (Phase 13 M6 step 2): evdev codes typing Down then
/// `p` — KEY_DOWN (108) moves the selection to row 1 (the list
/// is sorted by name), KEY_P (25) presses the Play stub (it
/// plays nothing — there is no audio backend yet). No stop key
/// is ever sent.
pub const MEDIA_KEYS_EVDEV: &[u32] = &[108, 25];
/// PDF mode (Phase 13 M6 step 2): evdev codes typing Down then
/// End — KEY_DOWN (108) moves the selection to line 1, KEY_END
/// (107) jumps to the last extracted line. No letter keys exist
/// in the viewer (arrows only).
pub const PDF_KEYS_EVDEV: &[u32] = &[108, 107];
/// Height of the `dracdesk-panel` layer surface in pixels (ember bar
/// 8 + panel 40 — dracdesk's `BAR_H + PANEL_H`; the compositor cannot
/// depend on the dracdesk crate, so the value is pinned here and the
/// desk test's frame validation fails loudly if it drifts).
pub const DESK_PANEL_HEIGHT: i32 = 48;

fn f32_from_u8(v: u8) -> f32 {
    v as f32 / 255.0
}

/// The wlr-layer-shell layer a surface was created on, from its
/// cached state (set by the client at `get_layer_surface` time).
/// Unknown surfaces read as Top — the compositor only asks about
/// surfaces it bound itself.
fn layer_of_surface(surface: &WlSurface) -> Layer {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<LayerSurfaceCachedState>()
            .current()
            .layer
    })
}

/// Whether a layer surface asked for Exclusive keyboard
/// interactivity (the focus-restoration rule in `layer_destroyed`
/// hands focus to such a surface when the focused one is destroyed).
fn layer_is_exclusive(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<LayerSurfaceCachedState>()
            .current()
            .keyboard_interactivity
    }) == KeyboardInteractivity::Exclusive
}

fn color32f(c: [u8; 4]) -> Color32F {
    Color32F::new(
        f32_from_u8(c[0]),
        f32_from_u8(c[1]),
        f32_from_u8(c[2]),
        f32_from_u8(c[3]),
    )
}

/// Send frame callbacks to every surface in a toplevel's tree (the
/// minimal.rs helper, unchanged).
pub fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

/// The fixed size a toplevel requested, if it set min_size == max_size
/// (both non-zero): such a window floats instead of tiling.
pub fn fixed_size(surface: &WlSurface) -> Option<Size<i32, Logical>> {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let s = cached.current();
        if s.min_size.w > 0 && s.min_size.h > 0 && s.min_size == s.max_size {
            Some(s.min_size)
        } else {
            None
        }
    })
}

/// Which client the session test drives: the M2 xdg test client
/// (`Session`), the M4 layer-shell greeter (`Greeter`), the M5
/// layer-shell lock over a running session (`Lock`), the Phase 12
/// M1 layer-shell shell (`Desk`: panel + launcher, typed query,
/// real app launch), the Phase 12 M3 xdg file manager (`Fm`:
/// one toplevel window, real directory listing + navigation),
/// or the Phase 12 M4 xdg terminal (`Term`: one toplevel window,
/// real dracsh over a PTY, typed input echoed by the shell), the
/// Phase 12 M5 xdg software centre (`Store`: one toplevel window,
/// real repo index + installed records, typed query), or the Phase
/// 13 M2 xdg calculator (`Calc`: one toplevel window, main-row keys
/// typed, `9-4/2=` evaluated) / text editor (`Edit`: one toplevel
/// window, text typed + Ctrl+S saved, file read back after), or the
/// Phase 13 M3 xdg image viewer (`Image`: one toplevel window,
/// `=` zooms in, `]` cycles to the JPEG sibling) / archive manager
/// (`Archive`: one toplevel window, Down selects row 1, `x`
/// extracts all, extract dir read back after), or the Phase 13 M4
/// xdg system apps (`Task`: one toplevel window, Down selects row
/// 1, `s` cycles the sort to memory; `Log`: one toplevel window,
/// `3` filters to errors only, Down selects row 1, `f` toggles
/// follow; `Disk`: one toplevel window, Down selects row 1, `f`
/// presses the Format stub), or the Phase 13 M5 xdg system apps
/// (`Update`: one toplevel window, Down selects row 1, `u`
/// re-checks; `Backup`: one toplevel window, Down then End are
/// navigation no-ops on the empty list; `Keychain`: one toplevel
/// window, `r` refreshes then Down selects row 1; `Net`: one
/// toplevel window, Down selects row 1, `r` refreshes), or the
/// Phase 13 M6 xdg desktop apps (`Cal`: one toplevel window,
/// Down moves a week, `t` jumps to today; `Contacts`: one
/// toplevel window, Down selects row 1, `d` presses the Delete
/// stub; `Clip`: one toplevel window, Down selects row 1, `c`
/// presses the Copy stub; `Font`: one toplevel window, `v`
/// switches to the font list, Down selects row 1, `v` switches
/// back to the charmap; `Shot`: one toplevel window, Down selects
/// row 1, `c` presses the Capture stub; `Media`: one toplevel
/// window, Down selects row 1, `p` presses the Play stub; `Pdf`:
/// one toplevel window, Down selects line 1, End jumps to the
/// last extracted line), or the Phase 14 M2 xdg installer
/// (`Install`: one toplevel window, keyboard drive Welcome →
/// Edition → Disk → Layout → User → Summary, Enter starts the
/// scripted fake install to Done — no real install, no disk
/// write; no Escape-close, the test ends on the Done frame), or
/// the Phase 14 M3 live desktop (`LiveDesktop`: persistent, not a
/// bounded test — dracdesk layer shell + dracinstall-gui toplevel,
/// runs until SIGTERM/SIGINT; see `LIVE_DESKTOP_FRAME`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestMode {
    Session,
    Greeter,
    Lock,
    Desk,
    Fm,
    Term,
    Store,
    Calc,
    Edit,
    Image,
    Archive,
    Task,
    Log,
    Disk,
    Update,
    Backup,
    Keychain,
    Net,
    Cal,
    Contacts,
    Clip,
    Font,
    Shot,
    Media,
    Pdf,
    Install,
    LiveDesktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestPhase {
    WaitMap,
    WaitLayout,
    Input,
    WaitInputEcho,
    RenderFirst,
    /// DRM only: a frame was rendered + queued; wait for the page-flip
    /// event before proceeding (proves the frame really reached scanout).
    WaitFlip,
    WaitUnmap,
    WaitRelayout,
    RenderSecond,
    /// Greeter mode only: wait for the layer surface to map.
    WaitLayerMap,
    /// Greeter mode only: type the fixture password, one key per tick.
    TypePassword,
    /// Greeter mode only: wait for the greeter to echo the last key.
    WaitKeyEcho,
    /// Greeter mode only: let the client's last commits reach the
    /// compositor before rendering (the client's paint + flush lag its
    /// key echo by up to a second; rendering on the echo alone used a
    /// stale buffer — test runs 4/5 showed 5, then 10, dots).
    WaitSettle,
    /// Greeter mode only: send Enter to submit the password.
    SendEnter,
    /// Greeter mode only: wait for GREETER-AUTH-OK.
    WaitAuth,
    /// Greeter mode only (M4 step 3): wait for the session-request
    /// file the greeter writes on auth, then verify it.
    WaitHandoff,
    /// Lock mode only (M5 step 2): ask the run loop to spawn
    /// `draclock --live --fixture` over the running session.
    SpawnLock,
    /// Lock mode only: wait for the lock layer to map + grab.
    WaitLockMap,
    /// Lock mode only: close the floating window while locked and
    /// prove the lock layer survives (the compositor must not drop
    /// it when session windows close).
    CloseFloatLocked,
    /// Lock mode only: send synthetic input while locked; the lock
    /// client must echo the key, the session client must get nothing.
    GrabProof,
    /// Lock mode only: clear the GrabProof key from the password
    /// buffer (BackSpace) before typing the real password.
    ClearLockPassword,
    /// Lock mode only: type the fixture password, one key per tick.
    TypeLockPassword,
    /// Lock mode only: wait for the lock client to echo every typed key.
    WaitLockKeyEcho,
    /// Lock mode only: let the client's last commits reach the
    /// compositor before rendering (same lag rule as the greeter's
    /// WaitSettle).
    WaitLockSettle,
    /// Lock mode only: render the composited lock frame + validate it.
    RenderLockFrame,
    /// Lock mode only: send Enter to submit the password.
    SendLockEnter,
    /// Lock mode only: wait for LOCK-UNLOCK-OK + layer unmap + grab release.
    WaitUnlock,
    /// Lock mode only: send synthetic input again after the unlock.
    InputAgain,
    /// Lock mode only: wait for the session client to echo input again.
    WaitInputEchoAgain,
    /// Desk mode only (Phase 12 M1 step 2): wait for BOTH desk layer
    /// surfaces (panel + launcher) to map.
    WaitDeskMap,
    /// Desk mode only: type the query, one key per tick.
    TypeQuery,
    /// Desk mode only: wait for the desk client to echo every typed key.
    WaitDeskEcho,
    /// Desk mode only: send Enter to launch the first filtered app.
    SendDeskEnter,
    /// Desk mode only: wait for DESK-LAUNCH + the marker file the
    /// launched app writes (the launch is real only when the app ran).
    WaitDeskLaunch,
    /// Desk mode only (Phase 12 M2 step 2): send F2 (notifications,
    /// round 0) or F3 (quick settings, round 1) to open a side panel.
    SendSideKey,
    /// Desk mode only: wait for the side-panel layer surface to map
    /// (3 mapped surfaces: panel + launcher + side).
    WaitSideMap,
    /// Desk mode only: let the side panel's paints settle before
    /// rendering (same lag rule as WaitSettle).
    WaitSideSettle,
    /// Desk mode only: render the composited side-panel frame +
    /// validate it (notifications round 0, quick settings round 1).
    RenderSideFrame,
    /// Desk mode only: send Escape to close the open side panel.
    SendSideEscape,
    /// Desk mode only: wait for the side-panel layer surface to
    /// unmap (back to 2 mapped surfaces) — the focus-restoration
    /// proof is the launcher frame validating + Enter launching
    /// after this, not the count alone.
    WaitSideUnmap,
    /// Fm mode only (Phase 12 M3 step 2): wait for the file-manager
    /// toplevel to map AND sit at its layout rectangle with a
    /// matching buffer (mere existence is not a layout).
    WaitFmMap,
    /// Fm mode only: send Down, Up, Enter, one per tick (selection
    /// to `empty`, back to `docs`, Enter enters `docs`).
    FmKeys,
    /// Fm mode only: wait for all 3 FM-KEY-RECEIVED echoes + an
    /// FM-PATH line ending in `/docs`.
    WaitFmEcho,
    /// Fm mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitFmSettle,
    /// Fm mode only: render the composited docs frame + validate it.
    RenderFmDocsFrame,
    /// Fm mode only: send BackSpace to go to the parent directory.
    SendFmParent,
    /// Fm mode only: wait for an FM-PATH line back at the fixture root.
    WaitFmParentEcho,
    /// Fm mode only: settle after the parent navigation.
    WaitFmSettle2,
    /// Fm mode only: render the composited root frame + validate it.
    RenderFmRootFrame,
    /// Fm mode only: send Escape to close the file-manager window.
    SendFmEscape,
    /// Fm mode only: wait for FM-CLOSED, then Done.
    WaitFmClosed,
    /// Term mode only (Phase 12 M4 step 2): wait for the terminal
    /// toplevel to map AND sit at its layout rectangle with a
    /// matching buffer (mere existence is not a layout).
    WaitTermMap,
    /// Term mode only: type `echo hello-termtest` + Return, one
    /// key per tick.
    TypeEcho,
    /// Term mode only: wait for all keys echoed + a TERM-LINE
    /// containing the marker (the shell really printed it).
    WaitTermEcho,
    /// Term mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitTermSettle,
    /// Term mode only: render the composited terminal frame +
    /// validate it.
    RenderTermFrame,
    /// Term mode only: type `exit` + Return, one key per tick.
    TypeExit,
    /// Term mode only: wait for TERM-CHILD-EXIT, then Done.
    WaitTermExit,
    /// Store mode only (Phase 12 M5 step 2): wait for the store
    /// toplevel to map AND sit at its layout rectangle with a
    /// matching buffer (mere existence is not a layout).
    WaitStoreMap,
    /// Store mode only: type the query "desk", one key per tick.
    TypeStoreQuery,
    /// Store mode only: wait for all keys echoed + a STORE-ROW
    /// naming `dracdesk` (the filter really narrowed the list).
    WaitStoreEcho,
    /// Store mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitStoreSettle,
    /// Store mode only: render the composited store frame +
    /// validate it.
    RenderStoreFrame,
    /// Store mode only: send Escape to close the store window.
    /// The first Escape clears the query (the desk rule — the
    /// query is "desk" at this point), so the close needs a
    /// second Escape; WaitStoreQueryClear waits for the cleared
    /// row line before sending it.
    SendStoreEscape,
    /// Store mode only: wait for a STORE-ROW line with an empty
    /// query (the first Escape cleared it), then send Escape again.
    WaitStoreQueryClear,
    /// Store mode only: wait for STORE-CLOSED, then Done.
    WaitStoreClosed,
    /// Calc mode only (Phase 13 M2 step 2): wait for the
    /// calculator toplevel to map AND sit at its layout rectangle
    /// with a matching buffer (mere existence is not a layout).
    WaitCalcMap,
    /// Calc mode only: type `9-4/2=` on the main row, one key
    /// per tick.
    TypeCalcKeys,
    /// Calc mode only: wait for all keys echoed + a CALC-STATE
    /// with result 7 (the evaluation really happened).
    WaitCalcEcho,
    /// Calc mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitCalcSettle,
    /// Calc mode only: render the composited calculator frame +
    /// validate it.
    RenderCalcFrame,
    /// Calc mode only: send Escape to close the calculator window.
    SendCalcEscape,
    /// Calc mode only: wait for CALC-CLOSED, then Done.
    WaitCalcClosed,
    /// Edit mode only (Phase 13 M2 step 2): wait for the editor
    /// toplevel to map AND sit at its layout rectangle with a
    /// matching buffer.
    WaitEditMap,
    /// Edit mode only: type `hi` at the cursor, one key per tick
    /// (lowercase — the harness sends bare keys with no Shift).
    TypeEditKeys,
    /// Edit mode only: hold the Control key down (one press, no
    /// release — the chord needs the hold; see
    /// `send_key_down_evdev`).
    SendEditCtrlDown,
    /// Edit mode only: press+release `s` while Control is held
    /// (the Ctrl+S save).
    TypeEditSave,
    /// Edit mode only: release the Control key.
    SendEditCtrlUp,
    /// Edit mode only: wait for all keys echoed + an EDIT-STATE
    /// with the typed text and dirty=false after the save.
    WaitEditEcho,
    /// Edit mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitEditSettle,
    /// Edit mode only: render the composited editor frame +
    /// validate it.
    RenderEditFrame,
    /// Edit mode only: send Escape to close the editor window.
    SendEditEscape,
    /// Edit mode only: wait for EDIT-CLOSED, then Done.
    WaitEditClosed,
    /// Image mode only (Phase 13 M3 step 2): wait for the
    /// image-viewer toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitImageMap,
    /// Image mode only: type `=` then `]`, one key per tick
    /// (zoom in, then next sibling).
    TypeImageKeys,
    /// Image mode only: wait for all keys echoed + some
    /// IMAGE-STATE with zoom=100% + the last IMAGE-STATE on
    /// `gradient.jpg`, index 1/2.
    WaitImageEcho,
    /// Image mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitImageSettle,
    /// Image mode only: render the composited image frame +
    /// validate it.
    RenderImageFrame,
    /// Image mode only: send Escape to close the viewer.
    SendImageEscape,
    /// Image mode only: wait for IMAGE-CLOSED, then Done.
    WaitImageClosed,
    /// Archive mode only (Phase 13 M3 step 2): wait for the
    /// archive-manager toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitArchiveMap,
    /// Archive mode only: type Down then `x`, one key per tick
    /// (select row 1, then extract all).
    TypeArchiveKeys,
    /// Archive mode only: wait for all keys echoed + a
    /// ARCHIVE-STATE whose status names "extracted 4 entries".
    WaitArchiveEcho,
    /// Archive mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitArchiveSettle,
    /// Archive mode only: render the composited archive frame +
    /// validate it.
    RenderArchiveFrame,
    /// Archive mode only: send Escape to close the manager.
    SendArchiveEscape,
    /// Archive mode only: wait for ARCHIVE-CLOSED, then Done.
    WaitArchiveClosed,
    /// Task mode only (Phase 13 M4 step 2): wait for the
    /// task-manager toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitTaskMap,
    /// Task mode only: type Down then `s`, one key per tick
    /// (select row 1, then cycle the sort to memory).
    TypeTaskKeys,
    /// Task mode only: wait for all keys echoed + a TASK-STATE
    /// with selected=1 and sort=memory.
    WaitTaskEcho,
    /// Task mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitTaskSettle,
    /// Task mode only: render the composited task-manager frame +
    /// validate it.
    RenderTaskFrame,
    /// Task mode only: send Escape to close the manager.
    SendTaskEscape,
    /// Task mode only: wait for TASK-CLOSED, then Done.
    WaitTaskClosed,
    /// Log mode only (Phase 13 M4 step 2): wait for the
    /// log-viewer toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitLogMap,
    /// Log mode only: type `3` then Down then `f`, one key per
    /// tick (filter to errors, select row 1, toggle follow).
    TypeLogKeys,
    /// Log mode only: wait for all keys echoed + a LOG-STATE
    /// with filter=errors, visible=2, selected=1, follow=true.
    WaitLogEcho,
    /// Log mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitLogSettle,
    /// Log mode only: render the composited log-viewer frame +
    /// validate it.
    RenderLogFrame,
    /// Log mode only: send Escape to close the viewer.
    SendLogEscape,
    /// Log mode only: wait for LOG-CLOSED, then Done.
    WaitLogClosed,
    /// Disk mode only (Phase 13 M4 step 2): wait for the
    /// disk-tool toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitDiskMap,
    /// Disk mode only: type Down then `f`, one key per tick
    /// (select row 1, then press the Format stub).
    TypeDiskKeys,
    /// Disk mode only: wait for all keys echoed + a DISK-STATE
    /// with selected=1 and a status naming "not yet implemented".
    WaitDiskEcho,
    /// Disk mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitDiskSettle,
    /// Disk mode only: render the composited disk-tool frame +
    /// validate it.
    RenderDiskFrame,
    /// Disk mode only: send Escape to close the tool.
    SendDiskEscape,
    /// Disk mode only: wait for DISK-CLOSED, then Done.
    WaitDiskClosed,
    /// Update mode only (Phase 13 M5 step 2): wait for the
    /// update-manager toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitUpdateMap,
    /// Update mode only: type Down then `u`, one key per tick
    /// (select row 1, then re-check).
    TypeUpdateKeys,
    /// Update mode only: wait for all keys echoed + an
    /// UPDATE-STATE with updates=2, selected=1, status "2 updates
    /// available".
    WaitUpdateEcho,
    /// Update mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitUpdateSettle,
    /// Update mode only: render the composited update-manager
    /// frame + validate it.
    RenderUpdateFrame,
    /// Update mode only: send Escape to close the manager.
    SendUpdateEscape,
    /// Update mode only: wait for UPDATE-CLOSED, then Done.
    WaitUpdateClosed,
    /// Backup mode only (Phase 13 M5 step 2): wait for the
    /// backup-tool toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitBackupMap,
    /// Backup mode only: type Down then End, one key per tick
    /// (both navigation no-ops on the empty list — the host dir
    /// is not btrfs, so the load honestly fails).
    TypeBackupKeys,
    /// Backup mode only: wait for all keys echoed + a BACKUP-STATE
    /// with snapshots=0, selected=0, status "load failed".
    WaitBackupEcho,
    /// Backup mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitBackupSettle,
    /// Backup mode only: render the composited backup-tool frame
    /// + validate it.
    RenderBackupFrame,
    /// Backup mode only: send Escape to close the tool.
    SendBackupEscape,
    /// Backup mode only: wait for BACKUP-CLOSED, then Done.
    WaitBackupClosed,
    /// Keychain mode only (Phase 13 M5 step 2): wait for the
    /// keychain toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitKeychainMap,
    /// Keychain mode only: type `r` then Down, one key per tick
    /// (refresh the fixture vault, then select row 1 — the
    /// refresh resets the selection to 0, so it goes first).
    TypeKeychainKeys,
    /// Keychain mode only: wait for all keys echoed + a
    /// KEYCHAIN-STATE with entries=3, selected=1, locked=false,
    /// status "refreshed · 3 entries".
    WaitKeychainEcho,
    /// Keychain mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitKeychainSettle,
    /// Keychain mode only: render the composited keychain frame +
    /// validate it.
    RenderKeychainFrame,
    /// Keychain mode only: send Escape to close the viewer.
    SendKeychainEscape,
    /// Keychain mode only: wait for KEYCHAIN-CLOSED, then Done.
    WaitKeychainClosed,
    /// Network mode only (Phase 13 M5 step 2): wait for the
    /// network front-end toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitNetMap,
    /// Network mode only: type Down then `r`, one key per tick
    /// (select row 1, then refresh the fixture profile dir).
    TypeNetKeys,
    /// Network mode only: wait for all keys echoed + a NET-STATE
    /// with profiles=3, selected=1, status "refreshed · 3
    /// profiles".
    WaitNetEcho,
    /// Network mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitNetSettle,
    /// Network mode only: render the composited network frame +
    /// validate it.
    RenderNetFrame,
    /// Network mode only: send Escape to close the front-end.
    SendNetEscape,
    /// Network mode only: wait for NET-CLOSED, then Done.
    WaitNetClosed,
    /// Calendar mode only (Phase 13 M6 step 2): wait for the
    /// calendar toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitCalMap,
    /// Calendar mode only: type Down then `t`, one key per tick
    /// (a week forward, then jump to today).
    TypeCalKeys,
    /// Calendar mode only: wait for all keys echoed + a
    /// CAL-STATE with selected=today's day, month=today's
    /// YYYY-MM, events=2, status "2 events".
    WaitCalEcho,
    /// Calendar mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitCalSettle,
    /// Calendar mode only: render the composited calendar frame +
    /// validate it.
    RenderCalFrame,
    /// Calendar mode only: send Escape to close the calendar.
    SendCalEscape,
    /// Calendar mode only: wait for CAL-CLOSED, then Done.
    WaitCalClosed,
    /// Contacts mode only (Phase 13 M6 step 2): wait for the
    /// contacts toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitContactsMap,
    /// Contacts mode only: type Down then `d`, one key per tick
    /// (select row 1, then press the Delete stub).
    TypeContactsKeys,
    /// Contacts mode only: wait for all keys echoed + a
    /// CONTACTS-STATE with selected=1, selected_name="Grace
    /// Hopper", count=3, status naming "not yet implemented".
    WaitContactsEcho,
    /// Contacts mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitContactsSettle,
    /// Contacts mode only: render the composited contacts frame +
    /// validate it.
    RenderContactsFrame,
    /// Contacts mode only: send Escape to close the contacts.
    SendContactsEscape,
    /// Contacts mode only: wait for CONTACTS-CLOSED, then Done.
    WaitContactsClosed,
    /// Clipboard mode only (Phase 13 M6 step 2): wait for the
    /// clipboard toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitClipMap,
    /// Clipboard mode only: type Down then `c`, one key per tick
    /// (select row 1, then press the Copy stub).
    TypeClipKeys,
    /// Clipboard mode only: wait for all keys echoed + a
    /// CLIP-STATE with selected=1, count=3, status naming "not
    /// yet implemented".
    WaitClipEcho,
    /// Clipboard mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitClipSettle,
    /// Clipboard mode only: render the composited clipboard frame
    /// + validate it.
    RenderClipFrame,
    /// Clipboard mode only: send Escape to close the clipboard.
    SendClipEscape,
    /// Clipboard mode only: wait for CLIP-CLOSED, then Done.
    WaitClipClosed,
    /// Font mode only (Phase 13 M6 step 2): wait for the font
    /// viewer toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitFontMap,
    /// Font mode only: type `v` then Down then `v`, one key per
    /// tick (list view, select row 1, back to the charmap — the
    /// client starts in charmap view, so the `v` goes first).
    TypeFontKeys,
    /// Font mode only: wait for all keys echoed + a FONT-STATE
    /// with selected=1, selected_name="DejaVuSans",
    /// view=charmap.
    WaitFontEcho,
    /// Font mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitFontSettle,
    /// Font mode only: render the composited font-viewer frame +
    /// validate it.
    RenderFontFrame,
    /// Font mode only: send Escape to close the viewer.
    SendFontEscape,
    /// Font mode only: wait for FONT-CLOSED, then Done.
    WaitFontClosed,
    /// Screenshots mode only (Phase 13 M6 step 2): wait for the
    /// screenshots toplevel to map AND sit at its layout
    /// rectangle with a matching buffer.
    WaitShotMap,
    /// Screenshots mode only: type Down then `c`, one key per
    /// tick (select row 1, then press the Capture stub).
    TypeShotKeys,
    /// Screenshots mode only: wait for all keys echoed + a
    /// SHOT-STATE with selected=1, count=3, status naming "not
    /// yet implemented".
    WaitShotEcho,
    /// Screenshots mode only: let the client's last paints reach
    /// the compositor before rendering (same lag rule as
    /// WaitSettle).
    WaitShotSettle,
    /// Screenshots mode only: render the composited screenshots
    /// frame + validate it.
    RenderShotFrame,
    /// Screenshots mode only: send Escape to close the viewer.
    SendShotEscape,
    /// Screenshots mode only: wait for SHOT-CLOSED, then Done.
    WaitShotClosed,
    /// Media mode only (Phase 13 M6 step 2): wait for the media
    /// player toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitMediaMap,
    /// Media mode only: type Down then `p`, one key per tick
    /// (select row 1, then press the Play stub).
    TypeMediaKeys,
    /// Media mode only: wait for all keys echoed + a MEDIA-STATE
    /// with selected=1, selected_name="b-song.wav", count=4,
    /// status naming "not yet implemented".
    WaitMediaEcho,
    /// Media mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitMediaSettle,
    /// Media mode only: render the composited media-player frame
    /// + validate it.
    RenderMediaFrame,
    /// Media mode only: send Escape to close the player.
    SendMediaEscape,
    /// Media mode only: wait for MEDIA-CLOSED, then Done.
    WaitMediaClosed,
    /// PDF mode only (Phase 13 M6 step 2): wait for the PDF
    /// viewer toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitPdfMap,
    /// PDF mode only: type Down then End, one key per tick
    /// (select line 1, then jump to the last extracted line).
    TypePdfKeys,
    /// PDF mode only: wait for all keys echoed + a PDF-STATE
    /// with selected=7, pages=2, lines=8, status "2 pages · 8
    /// text lines · 1 compressed streams — text not extracted".
    WaitPdfEcho,
    /// PDF mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitPdfSettle,
    /// PDF mode only: render the composited PDF-viewer frame +
    /// validate it.
    RenderPdfFrame,
    /// PDF mode only: send Escape to close the viewer.
    SendPdfEscape,
    /// PDF mode only: wait for PDF-CLOSED, then Done.
    WaitPdfClosed,
    /// Install mode only (Phase 14 M2 step 2): wait for the
    /// installer toplevel to map AND sit at its layout rectangle
    /// with a matching buffer.
    WaitInstallMap,
    /// Install mode only: type the install drive (Enter through
    /// the steps, username + password + confirm on the User
    /// step), one key per tick.
    TypeInstallKeys,
    /// Install mode only: wait for all keys echoed + an
    /// INSTALL-STATE with step=Summary, username="drac",
    /// errors=0 (the plan validated).
    WaitInstallSummary,
    /// Install mode only: let the client's last paints reach the
    /// compositor before rendering (same lag rule as WaitSettle).
    WaitInstallSettle,
    /// Install mode only: render the composited installer
    /// Summary frame + validate it.
    RenderInstallSummaryFrame,
    /// Install mode only: send Enter on Summary to start the
    /// (fake) install.
    SendInstallEnter,
    /// Install mode only: wait for an INSTALL-STATE with
    /// step=Done — the fake-install hook fed its scripted
    /// ProgressEvents through to Done.
    WaitInstallDone,
    /// Install mode only: let the client's last paints reach the
    /// compositor before rendering the Done frame.
    WaitInstallDoneSettle,
    /// Install mode only: render the composited installer Done
    /// frame + validate it. This is the last phase: the client
    /// has NO Escape-close (Escape maps to Back, and on Done it
    /// is a no-op — the live client's own contract), so the test
    /// ends here and the run loop kills the client afterwards,
    /// like every other mode's end.
    RenderInstallDoneFrame,
    /// LiveDesktop mode only (Phase 14 M3): wait for BOTH desk
    /// layer surfaces (panel + launcher) AND the installer
    /// toplevel to map.
    WaitLiveDesktopMap,
    /// LiveDesktop mode only: let the clients' last paints reach
    /// the compositor before rendering (same lag rule as
    /// WaitSettle).
    WaitLiveDesktopSettle,
    /// LiveDesktop mode only: the desktop is up — re-render the
    /// frame every [`LIVE_DESKTOP_FRAME_SECS`] and run until
    /// SIGTERM/SIGINT (checked at the top of every tick).
    LiveRunning,
    Done,
}

#[derive(Debug)]
enum TestOutcome {
    Ok,
    Failed(String),
}

struct TestState {
    mode: TestMode,
    phase: TestPhase,
    /// Phase to enter after a page flip is confirmed (WaitFlip only).
    after_flip: TestPhase,
    /// PNG filenames for the two composited frames (M2 vs M3 names differ).
    frame1_png: &'static str,
    frame2_png: &'static str,
    /// Lock mode: PNG for the composited lock frame (RenderLockFrame).
    lock_frame_png: &'static str,
    /// Lock mode: set by the SpawnLock tick; the run loop spawns the
    /// draclock child (the tick cannot own the Child handle).
    lock_spawn_requested: bool,
    /// Lock mode: true once the run loop spawned the draclock child.
    lock_client_spawned: bool,
    /// Lock mode: LOCK-KEY-RECEIVED count when TypeLockPassword starts
    /// (GrabProof + ClearLockPassword echoes already counted).
    lock_key_baseline: usize,
    /// Lock mode: test-client KEY-RECEIVED / POINTER-MOTION counts when
    /// GrabProof sends input under the lock (must not grow).
    grab_key_baseline: usize,
    grab_ptr_baseline: usize,
    /// Lock mode: when GrabProof sent its input (1 s settle before
    /// judging the drop — the client lines arrive async).
    grab_sent_at: Option<Instant>,
    /// Lock mode: one-shot guards for the close / grab / clear sends.
    float_close_sent: bool,
    grab_sent: bool,
    clear_sent: bool,
    /// Lock mode: test-client echo counts when InputAgain sends input
    /// after the unlock (must grow again).
    input_again_key_baseline: usize,
    input_again_ptr_baseline: usize,
    /// Overall deadline in seconds (Lock mode runs longer: 28-key type
    /// + repaint lag + unlock + re-input).
    deadline_secs: u64,
    /// Greeter mode: evdev keycodes left to type, one per tick.
    greeter_keys: Vec<u32>,
    greeter_key_index: usize,
    /// Desk mode: evdev keycodes of the query, one per tick.
    desk_keys: Vec<u32>,
    desk_key_index: usize,
    /// Desk mode: the marker file the launched app must write.
    desk_marker: Option<std::path::PathBuf>,
    /// Desk mode (Phase 12 M2 step 2): which side-panel round is in
    /// flight — 0 = notifications (F2), 1 = quick settings (F3).
    side_round: u8,
    /// Desk mode: true once both side-panel rounds completed — the
    /// next RenderFirst is the launcher-again frame, and its success
    /// sends Enter (the focus-restoration proof).
    desk_side_done: bool,
    /// Desk mode: PNG filenames for the composited side-panel frames
    /// (round 0 notifications, round 1 quick settings) and the
    /// launcher-again frame after both rounds.
    side_notif_png: &'static str,
    side_qs_png: &'static str,
    desk_after_png: &'static str,
    /// Greeter mode (M4 step 3): the handoff directory the greeter
    /// writes its session request into; verified in WaitHandoff.
    handoff_dir: Option<std::path::PathBuf>,
    /// Fm mode (Phase 12 M3 step 2): evdev keycodes to send, one per
    /// tick (Down, Up, Enter).
    fm_keys: Vec<u32>,
    fm_key_index: usize,
    /// Fm mode: the fixture directory the client lists; the docs
    /// frame must show a path ending in `/docs`, the root frame a
    /// path equal to this directory.
    fm_dir: Option<std::path::PathBuf>,
    /// Fm mode: PNG filenames for the composited docs + root frames.
    fm_frame_docs_png: &'static str,
    fm_frame_root_png: &'static str,
    /// Fm mode: FM-KEY-RECEIVED count when SendFmParent starts (the
    /// parent echo must grow it by exactly one).
    fm_key_baseline: usize,
    /// Term mode (Phase 12 M4 step 2): evdev keycodes to send, one
    /// per tick (`echo hello-termtest` + Return).
    term_keys: Vec<u32>,
    term_key_index: usize,
    /// Term mode: evdev keycodes for `exit` + Return, sent after
    /// the frame validates.
    term_exit_keys: Vec<u32>,
    term_exit_key_index: usize,
    /// Term mode: PNG filename for the composited terminal frame.
    term_frame_png: &'static str,
    /// Store mode (Phase 12 M5 step 2): evdev keycodes to send, one
    /// per tick (the query "desk").
    store_keys: Vec<u32>,
    store_key_index: usize,
    /// Store mode: PNG filename for the composited store frame
    /// (the index file + installed root live in SessionConfig —
    /// the spawn arm reads them from there, and the store frame
    /// must show the filtered `dracdesk` row).
    store_frame_png: &'static str,
    /// Calc mode (Phase 13 M2 step 2): evdev keycodes to send, one
    /// per tick (the main-row keys typing `9-4/2=`).
    calc_keys: Vec<u32>,
    calc_key_index: usize,
    /// Calc mode: PNG filename for the composited calculator frame.
    calc_frame_png: &'static str,
    /// Edit mode (Phase 13 M2 step 2): evdev keycodes to send, one
    /// per tick (`H`, `i` — the `s` of the Ctrl+S chord is sent by
    /// its own phase).
    edit_keys: Vec<u32>,
    edit_key_index: usize,
    /// Edit mode: PNG filename for the composited editor frame.
    edit_frame_png: &'static str,
    /// Image mode (Phase 13 M3 step 2): evdev keycodes to send, one
    /// per tick (`=` zoom in, `]` next sibling).
    image_keys: Vec<u32>,
    image_key_index: usize,
    /// Image mode: PNG filename for the composited image frame.
    image_frame_png: &'static str,
    /// Archive mode (Phase 13 M3 step 2): evdev keycodes to send,
    /// one per tick (Down select, `x` extract all).
    archive_keys: Vec<u32>,
    archive_key_index: usize,
    /// Archive mode: PNG filename for the composited archive frame.
    archive_frame_png: &'static str,
    /// Task mode (Phase 13 M4 step 2): evdev keycodes to send, one
    /// per tick (Down select, `s` sort cycle).
    task_keys: Vec<u32>,
    task_key_index: usize,
    /// Task mode: PNG filename for the composited task-manager frame.
    task_frame_png: &'static str,
    /// Log mode (Phase 13 M4 step 2): evdev keycodes to send, one
    /// per tick (`3` filter errors, Down select, `f` follow).
    log_keys: Vec<u32>,
    log_key_index: usize,
    /// Log mode: PNG filename for the composited log-viewer frame.
    log_frame_png: &'static str,
    /// Disk mode (Phase 13 M4 step 2): evdev keycodes to send, one
    /// per tick (Down select, `f` format stub).
    disk_keys: Vec<u32>,
    disk_key_index: usize,
    /// Disk mode: PNG filename for the composited disk-tool frame.
    disk_frame_png: &'static str,
    /// Update mode (Phase 13 M5 step 2): evdev keycodes to send, one
    /// per tick (Down select, `u` re-check).
    update_keys: Vec<u32>,
    update_key_index: usize,
    /// Update mode: PNG filename for the composited update-manager frame.
    update_frame_png: &'static str,
    /// Backup mode (Phase 13 M5 step 2): evdev keycodes to send, one
    /// per tick (Down, End — navigation no-ops on the empty list).
    backup_keys: Vec<u32>,
    backup_key_index: usize,
    /// Backup mode: PNG filename for the composited backup-tool frame.
    backup_frame_png: &'static str,
    /// Keychain mode (Phase 13 M5 step 2): evdev keycodes to send, one
    /// per tick (Down select, `r` refresh).
    keychain_keys: Vec<u32>,
    keychain_key_index: usize,
    /// Keychain mode: PNG filename for the composited keychain frame.
    keychain_frame_png: &'static str,
    /// Network mode (Phase 13 M5 step 2): evdev keycodes to send, one
    /// per tick (Down select, `r` refresh).
    net_keys: Vec<u32>,
    net_key_index: usize,
    /// Network mode: PNG filename for the composited network frame.
    net_frame_png: &'static str,
    /// Calendar mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (Down select, `t` today).
    cal_keys: Vec<u32>,
    cal_key_index: usize,
    /// Calendar mode: PNG filename for the composited calendar frame.
    cal_frame_png: &'static str,
    /// Contacts mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (Down select, `d` delete stub).
    contacts_keys: Vec<u32>,
    contacts_key_index: usize,
    /// Contacts mode: PNG filename for the composited contacts frame.
    contacts_frame_png: &'static str,
    /// Clipboard mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (Down select, `c` copy stub).
    clip_keys: Vec<u32>,
    clip_key_index: usize,
    /// Clipboard mode: PNG filename for the composited clipboard frame.
    clip_frame_png: &'static str,
    /// Font mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (`v` list view, Down select, `v` charmap view).
    font_keys: Vec<u32>,
    font_key_index: usize,
    /// Font mode: PNG filename for the composited font-viewer frame.
    font_frame_png: &'static str,
    /// Screenshots mode (Phase 13 M6 step 2): evdev keycodes to send,
    /// one per tick (Down select, `c` capture stub).
    shot_keys: Vec<u32>,
    shot_key_index: usize,
    /// Screenshots mode: PNG filename for the composited screenshots
    /// frame.
    shot_frame_png: &'static str,
    /// Media mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (Down select, `p` play stub).
    media_keys: Vec<u32>,
    media_key_index: usize,
    /// Media mode: PNG filename for the composited media-player frame.
    media_frame_png: &'static str,
    /// PDF mode (Phase 13 M6 step 2): evdev keycodes to send, one
    /// per tick (Down select, End last line).
    pdf_keys: Vec<u32>,
    pdf_key_index: usize,
    /// PDF mode: PNG filename for the composited PDF-viewer frame.
    pdf_frame_png: &'static str,
    /// Install mode (Phase 14 M2 step 2): evdev keycodes to send,
    /// one per tick (Enter through the steps, username + password
    /// + confirm on the User step, Enter to Summary).
    install_keys: Vec<u32>,
    install_key_index: usize,
    /// Install mode: PNG filename for the composited installer
    /// Summary frame.
    install_frame_summary_png: &'static str,
    /// Install mode: PNG filename for the composited installer
    /// Done frame.
    install_frame_done_png: &'static str,
    /// LiveDesktop mode only: true once the run loop observed the
    /// primary (dracdesk) child exit — the desktop is gone, so the
    /// tick fails the run. (The installer child exiting is not
    /// fatal: its window just unmaps and the shell keeps running.)
    live_desk_exited: bool,
    /// LiveDesktop mode only: when the last live frame was rendered
    /// (READY frame, then every [`LIVE_DESKTOP_FRAME_SECS`]).
    live_last_frame: Instant,
    started: Instant,
    phase_started: Instant,
    client_lines: Vec<String>,
    lines: Arc<Mutex<Vec<String>>>,
    done: bool,
    outcome: Option<TestOutcome>,
}

/// Per-client data attached to each Wayland connection.
#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// The compositor state (Phase 11 M2).
pub struct DracWm {
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    layer_shell_state: WlrLayerShellState,
    shm_state: ShmState,
    seat_state: SeatState<Self>,
    /// Kept alive for later milestones (xdg-output, DRM); read by M3+.
    pub output_manager_state: OutputManagerState,
    seat: Seat<Self>,
    space: Space<Window>,
    /// Every bound layer surface, in creation order (M4 step 2 had
    /// one — the greeter; Phase 12 M1 step 2 adds the desk's two:
    /// panel, then launcher). The single-surface slot could not hold
    /// a shell with two surfaces; the greeter/lock paths now work
    /// off this list plus the mapped list below.
    layer_surfaces: Vec<LayerSurface>,
    /// The wl_surfaces that committed a buffer (i.e. mapped), in map
    /// order. Greeter/lock tests check non-emptiness; the desk test
    /// needs exactly two (panel + launcher).
    layer_mapped: Vec<WlSurface>,
    /// The lock screen's wl_surface, when an Overlay/draclock layer
    /// surface is bound — the grab proof sends input to this surface
    /// specifically (it cannot pick "the" layer surface any more).
    lock_surface: Option<WlSurface>,
    /// Layer-surface commits with a buffer, counted for the greeter
    /// test (diagnoses stale-buffer vs dispatch-lag failures).
    layer_commits: u32,
    /// True when the mapped layer surface is the lock screen (M5 step
    /// 2): layer Overlay + namespace "draclock" (set in
    /// `new_layer_surface`).
    layer_is_lock: bool,
    /// Grab mode (M5 step 2): true while the lock layer is mapped.
    /// While set, keyboard + pointer focus are pinned to the lock
    /// surface, session windows get no input, the lock layer renders
    /// topmost, and it is cleared only when the lock client exits
    /// (its layer surface is destroyed) after a successful unlock.
    lock_active: bool,
    /// The single virtual output; kept for M3 (DRM) and the gate.
    pub output: Output,
    /// Output size in pixels (headless: 1280x720; DRM: the KMS mode size).
    /// Layout, rendering and frame validation all derive from this, never
    /// from the DEFAULT_* constants, so one state machine serves both paths.
    pub width: u32,
    pub height: u32,
    /// Stored pointer position for the real input backend (M4a):
    /// relative motion accumulates here, absolute motion sets it,
    /// clamped to the output; starts at the output centre. The
    /// synthetic path does not use it (it computes its own centre
    /// per call).
    pointer_pos: Point<f64, Logical>,
    /// Owned by the DRM backend's render path (it renders through the same
    /// renderer the elements are collected with); the CPU path binds it to
    /// the leaked image instead.
    pub(crate) renderer: PixmanRenderer,
    image: pixman::Image<'static, 'static>,
    serial_counter: u32,
    test: TestState,
}

impl BufferHandler for DracWm {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl XdgShellHandler for DracWm {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
        });
        surface.send_configure();
    }

    fn new_popup(&mut self, _surface: PopupSurface, _positioner: PositionerState) {}

    fn grab(
        &mut self,
        _surface: PopupSurface,
        _seat: smithay::reexports::wayland_server::protocol::wl_seat::WlSeat,
        _serial: Serial,
    ) {
    }

    fn reposition_request(
        &mut self,
        _surface: PopupSurface,
        _positioner: PositionerState,
        _token: u32,
    ) {
    }
}

impl WlrLayerShellHandler for DracWm {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        _output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        println!("SESSION-TEST: new layer surface layer={layer:?} namespace={namespace}");
        // The lock screen is the Overlay layer with namespace
        // "draclock" (D5 / §3.5 step 2); the greeter is Background.
        // Recorded here so the grab + render order know which layer
        // they are dealing with; `lock_active` itself is set on map
        // (handle_layer_commit), not on bind.
        let is_lock = layer == Layer::Overlay && namespace == "draclock";
        if is_lock {
            self.layer_is_lock = true;
            self.lock_surface = Some(surface.wl_surface().clone());
        }
        // A layer surface with all anchors and no requested size fills
        // the output: suggest the full output size — except the desk
        // panel, which is a 48 px strip (bar + panel) across the top.
        // The client renders at the size its Configure carries; the
        // suggestion is the compositor's, by namespace, because the
        // client sets its anchors only after this call.
        let size = if namespace == "dracdesk-panel" {
            Size::from((self.width as i32, DESK_PANEL_HEIGHT))
        } else {
            Size::from((self.width as i32, self.height as i32))
        };
        surface.with_pending_state(|state| {
            state.size = Some(size);
        });
        surface.send_configure();
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        let destroyed = surface.wl_surface().clone();
        let known = self
            .layer_surfaces
            .iter()
            .any(|l| l.wl_surface() == &destroyed);
        if !known {
            return;
        }
        self.layer_surfaces.retain(|l| l.wl_surface() != &destroyed);
        self.layer_mapped.retain(|s| s != &destroyed);
        let was_lock = self.lock_surface.as_ref().is_some_and(|s| s == &destroyed);
        if was_lock {
            self.lock_surface = None;
            self.layer_is_lock = false;
        }
        // A destroyed surface must not keep the keyboard focus: the
        // launcher surface is destroyed by the desk client on Escape
        // / launch, and its Exclusive interactivity held the focus.
        // Focus restoration (M2 step 2): the newest remaining mapped
        // Exclusive layer surface takes focus back — the launcher
        // when a side panel closes — instead of leaving the seat
        // focusless. With no such surface the seat goes focusless
        // (the panel has None interactivity, so Escape / launch
        // still clear it). The lock path below overrides this with
        // a session window.
        if let Some(keyboard) = self.seat.get_keyboard() {
            if keyboard.current_focus().as_ref() == Some(&destroyed) {
                let serial = self.next_serial();
                let restore = if !was_lock {
                    self.layer_surfaces.iter().rev().find_map(|l| {
                        let wl = l.wl_surface().clone();
                        if self.layer_mapped.contains(&wl) && layer_is_exclusive(&wl) {
                            Some(wl)
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };
                keyboard.set_focus(self, restore.clone(), serial);
                if restore.is_some() {
                    println!("SESSION-TEST: keyboard focus restored to a layer surface");
                } else {
                    println!("SESSION-TEST: keyboard focus cleared (layer surface destroyed)");
                }
            }
        }
        if was_lock {
            // The lock layer unmaps ONLY via its own client's exit
            // (the compositor has no API to unmap a layer surface):
            // clearing the grab here is the unlock path. Focus
            // returns to the topmost session window, if one is mapped.
            self.lock_active = false;
            println!("SESSION-TEST: lock layer unmapped, grab released");
            if let Some(window) = self.space.elements().last().cloned() {
                if let Some(surface) = window.wl_surface() {
                    if let Some(keyboard) = self.seat.get_keyboard() {
                        let serial = self.next_serial();
                        // Window::wl_surface() returns Option<Cow<_>> (M2):
                        // set_focus wants the owned surface.
                        keyboard.set_focus(self, Some(surface.into_owned()), serial);
                    }
                }
            }
        }
    }
}

impl CompositorHandler for DracWm {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(
        &self,
        client: &'a smithay::reexports::wayland_server::Client,
    ) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.handle_toplevel_commit(surface);
        self.handle_layer_commit(surface);
    }
}

impl ShmHandler for DracWm {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for DracWm {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}
    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}
}

impl OutputHandler for DracWm {}

delegate_xdg_shell!(DracWm);
delegate_layer_shell!(DracWm);
delegate_compositor!(DracWm);
delegate_shm!(DracWm);
delegate_seat!(DracWm);
delegate_output!(DracWm);

impl DracWm {
    fn next_serial(&mut self) -> Serial {
        self.serial_counter += 1;
        Serial::from(self.serial_counter)
    }

    fn is_floating(&self, window: &Window) -> bool {
        window
            .toplevel()
            .and_then(|t| fixed_size(t.wl_surface()))
            .is_some()
    }

    /// The layout every mapped window should currently occupy: tiled
    /// windows split the work area into equal columns, floating windows
    /// sit centred at their fixed size. Tiled first, floating last, so
    /// floating windows draw on top.
    fn expected_layout(&self) -> Vec<(Window, Rectangle<i32, Logical>)> {
        // LiveDesktop only (Phase 14 M3, guest run 2): the desk
        // panel is a layer surface over rows 8..48, so tiled
        // windows must start below it — the plain work area
        // (y=8) puts the installer's ember bar + header title
        // under the panel, invisible. Other modes keep the plain
        // work area (their frames pin it).
        let area = if self.test.mode == TestMode::LiveDesktop {
            Rectangle::new(
                (0, DESK_PANEL_HEIGHT).into(),
                (
                    self.width as i32,
                    self.height.saturating_sub(DESK_PANEL_HEIGHT as u32) as i32,
                )
                    .into(),
            )
        } else {
            work_area(self.width, self.height)
        };
        let mut tiled = Vec::new();
        let mut floating = Vec::new();
        for window in self.space.elements() {
            if self.is_floating(window) {
                floating.push(window.clone());
            } else {
                tiled.push(window.clone());
            }
        }
        let mut out = Vec::new();
        for (window, rect) in tiled.iter().zip(tile_layout(tiled.len(), area)) {
            out.push((window.clone(), rect));
        }
        for window in floating {
            let size = window
                .toplevel()
                .and_then(|t| fixed_size(t.wl_surface()))
                .unwrap_or(Size::from(FLOAT_SIZE));
            out.push((window.clone(), centered_rect(size, area)));
        }
        out
    }

    /// Send each mapped window a configure for its layout rectangle.
    fn layout_windows(&mut self) {
        for (window, rect) in self.expected_layout() {
            self.space.map_element(window.clone(), rect.loc, false);
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some(rect.size);
                });
                toplevel.send_configure();
            }
        }
    }

    /// True when every mapped window sits at its layout location and its
    /// committed buffer is exactly the layout size.
    fn layout_matches(&self) -> bool {
        self.expected_layout().iter().all(|(window, rect)| {
            self.space
                .element_location(window)
                .map(|loc| loc == rect.loc)
                .unwrap_or(false)
                && window.geometry().size == rect.size
        })
    }

    /// Map a layer surface on its first commit with a buffer. A surface
    /// with Exclusive keyboard interactivity (the greeter) takes the
    /// keyboard focus — that is what proves focus delivery in the
    /// greeter test.
    ///
    /// The buffer check MUST use `with_renderer_surface_state`: the
    /// `SurfaceAttributes.current().buffer` is already consumed (taken)
    /// by `on_commit_buffer_handler` by the time this runs — a plain
    /// `buffer.is_some()` check there is always false (proven by the
    /// first greeter-test run: the greeter painted, the compositor
    /// timed out waiting for the layer surface).
    fn handle_layer_commit(&mut self, surface: &WlSurface) {
        if !self
            .layer_surfaces
            .iter()
            .any(|l| l.wl_surface() == surface)
        {
            return;
        }
        let has_buffer =
            smithay::backend::renderer::utils::with_renderer_surface_state(surface, |state| {
                state.buffer().is_some()
            })
            .unwrap_or(false);
        if !has_buffer {
            return;
        }
        // Count every buffered commit (diagnostic for the greeter test:
        // a stale frame with fewer commits than paints proves the
        // compositor did not dispatch the client's commits in time).
        self.layer_commits += 1;
        if self.layer_mapped.contains(surface) {
            return;
        }
        self.layer_mapped.push(surface.clone());
        if self.layer_is_lock {
            // Grab mode engages on map: from here until the lock
            // client exits, input is pinned to the lock surface.
            self.lock_active = true;
            println!("SESSION-TEST: lock layer mapped, grab active");
        } else {
            println!(
                "SESSION-TEST: layer surface mapped ({} mapped)",
                self.layer_mapped.len()
            );
        }
        let interactivity = with_states(surface, |states| {
            states
                .cached_state
                .get::<LayerSurfaceCachedState>()
                .current()
                .keyboard_interactivity
        });
        if interactivity == KeyboardInteractivity::Exclusive {
            if let Some(keyboard) = self.seat.get_keyboard() {
                let serial = self.next_serial();
                keyboard.set_focus(self, Some(surface.clone()), serial);
                println!("SESSION-TEST: keyboard focus -> layer surface");
            }
        }
    }

    /// Send one synthetic key event (evdev code, press or release)
    /// to the currently keyboard-focused surface.
    fn send_key_state(&mut self, evdev: u32, key_state: KeyState) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let time = self.test.started.elapsed().as_millis() as u32;
        let serial = self.next_serial();
        keyboard.input::<(), _>(
            self,
            Keycode::new(evdev + 8),
            key_state,
            serial,
            time,
            |_, _, _| FilterResult::Forward,
        );
    }

    /// Send one synthetic key press + release (evdev code) to the
    /// currently keyboard-focused surface.
    fn send_key_evdev(&mut self, evdev: u32) {
        self.send_key_state(evdev, KeyState::Pressed);
        self.send_key_state(evdev, KeyState::Released);
    }

    /// Send one synthetic key press with no release (evdev code) —
    /// the hold half of a chord (Ctrl+S: press Control, press+release
    /// `s`, release Control). The matching release is
    /// `send_key_up_evdev`.
    fn send_key_down_evdev(&mut self, evdev: u32) {
        self.send_key_state(evdev, KeyState::Pressed);
    }

    /// Send one synthetic key release with no press (evdev code) —
    /// the release half of a chord started by `send_key_down_evdev`.
    fn send_key_up_evdev(&mut self, evdev: u32) {
        self.send_key_state(evdev, KeyState::Released);
    }

    /// Deliver one real libinput event to the seat (Phase 14 M4a).
    /// Keyboard keys reuse `send_key_state` (evdev -> xkb); pointer
    /// motion accumulates into the stored pointer position
    /// (relative) or sets it (absolute), clamped to the output;
    /// buttons go to the seat's pointer at the current position.
    /// Every delivered event touches the idle feed, like the
    /// synthetic path. Device add/remove is logged only. Touch,
    /// gesture, axis and switch events are not mapped yet (M4a
    /// debt) and are ignored.
    fn handle_libinput_event(&mut self, event: InputEvent<LibinputInputBackend>) {
        match event {
            InputEvent::DeviceAdded { device } => {
                println!(
                    "LIBINPUT-DEVICE-ADDED id={} name={}",
                    device.id(),
                    device.name()
                );
            }
            InputEvent::DeviceRemoved { device } => {
                println!(
                    "LIBINPUT-DEVICE-REMOVED id={} name={}",
                    device.id(),
                    device.name()
                );
            }
            InputEvent::Keyboard { event } => {
                let evdev = crate::input_backend::libinput_key_to_evdev(event.key_code());
                let state = event.state();
                println!("LIBINPUT-KEY evdev={evdev} state={state:?}");
                self.send_key_state(evdev, state);
                touch_last_input(Path::new(LAST_INPUT_PATH));
            }
            InputEvent::PointerMotion { event } => {
                let delta = event.delta();
                self.pointer_pos = crate::input_backend::accumulate_pointer(
                    self.pointer_pos,
                    delta,
                    self.width,
                    self.height,
                );
                self.send_real_pointer_motion();
                touch_last_input(Path::new(LAST_INPUT_PATH));
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let pos = Point::<f64, Logical>::from((
                    event.x_transformed(self.width as i32),
                    event.y_transformed(self.height as i32),
                ));
                self.pointer_pos =
                    crate::input_backend::clamp_pointer(pos, self.width, self.height);
                self.send_real_pointer_motion();
                touch_last_input(Path::new(LAST_INPUT_PATH));
            }
            InputEvent::PointerButton { event } => {
                let code = event.button_code();
                let state = event.state();
                println!("LIBINPUT-BUTTON code={code:#x} state={state:?}");
                if let Some(pointer) = self.seat.get_pointer() {
                    let serial = self.next_serial();
                    let time = self.test.started.elapsed().as_millis() as u32;
                    pointer.button(
                        self,
                        &ButtonEvent {
                            button: code,
                            state,
                            serial,
                            time,
                        },
                    );
                }
                touch_last_input(Path::new(LAST_INPUT_PATH));
            }
            _ => {}
        }
    }

    /// Send a pointer motion at the stored pointer position to the
    /// seat (M4a): the surface under the position, or the lock
    /// surface while the lock grab is active (mirrors
    /// `send_input_to_lock`'s motion half — the lock client binds
    /// no wl_pointer, so only the motion matters there).
    fn send_real_pointer_motion(&mut self) {
        let location = self.pointer_pos;
        let time = self.test.started.elapsed().as_millis() as u32;
        if let Some(pointer) = self.seat.get_pointer() {
            let focus = if self.lock_active {
                self.lock_surface
                    .clone()
                    .map(|s| (s, Point::<f64, Logical>::from((0.0, 0.0))))
            } else {
                self.pointer_focus_at(location)
            };
            let serial = self.next_serial();
            pointer.motion(
                self,
                focus,
                &MotionEvent {
                    location,
                    serial,
                    time,
                },
            );
        }
    }

    /// Map a toplevel on its first commit with a buffer, then re-layout.
    fn handle_toplevel_commit(&mut self, surface: &WlSurface) {
        let Some(toplevel) = self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .find(|t| t.wl_surface() == surface)
            .cloned()
        else {
            return;
        };
        let window = match self
            .space
            .elements()
            .find(|w| {
                w.toplevel()
                    .map(|t| t.wl_surface() == surface)
                    .unwrap_or(false)
            })
            .cloned()
        {
            Some(w) => w,
            None => Window::new_wayland_window(toplevel),
        };
        window.on_commit();
        let bbox = window.bbox();
        if bbox.size.w <= 0 || bbox.size.h <= 0 {
            return; // no buffer attached yet
        }
        let already_mapped = self.space.elements().any(|w| w == &window);
        if !already_mapped {
            self.space
                .map_element(window.clone(), (0, ACCENT_BAR_HEIGHT as i32), true);
            self.layout_windows();
            // Grab mode: a toplevel mapping while locked must NOT
            // steal keyboard focus from the lock surface.
            if !self.lock_active {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    let serial = self.next_serial();
                    keyboard.set_focus(self, Some(surface.clone()), serial);
                }
            }
        }
    }

    /// The surface under `point` and that surface's origin in compositor
    /// space (what the pointer focus tuple needs).
    fn pointer_focus_at(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (window, render_loc) = self.space.element_under(point)?;
        let rel = point - render_loc.to_f64();
        let (surface, surf_loc) = window.surface_under(rel, WindowSurfaceType::ALL)?;
        Some((surface, (render_loc + surf_loc).to_f64()))
    }

    /// Synthetic input for the test: move the pointer to the centre of the
    /// topmost window, click, focus it, and press + release KEY_A.
    /// Grab mode (M5 step 2): while the lock is active the same input is
    /// routed to the lock surface instead — session windows receive
    /// nothing, which is the whole point of the grab.
    fn send_synthetic_input(&mut self) {
        // Input-activity feed (M5 step 3): every delivered input
        // updates the file dracinit polls for its idle lock.
        touch_last_input(Path::new(LAST_INPUT_PATH));
        if self.lock_active {
            self.send_input_to_lock();
            return;
        }
        let Some(window) = self.space.elements().last().cloned() else {
            return;
        };
        let Some(loc) = self.space.element_location(&window) else {
            return;
        };
        let geometry = window.geometry();
        let centre = Point::<f64, Logical>::from((
            loc.x as f64 + geometry.size.w as f64 / 2.0,
            loc.y as f64 + geometry.size.h as f64 / 2.0,
        ));
        let time = self.test.started.elapsed().as_millis() as u32;
        if let Some((surface, surface_loc)) = self.pointer_focus_at(centre) {
            if let Some(pointer) = self.seat.get_pointer() {
                let motion_serial = self.next_serial();
                pointer.motion(
                    self,
                    Some((surface.clone(), surface_loc)),
                    &MotionEvent {
                        location: centre,
                        serial: motion_serial,
                        time,
                    },
                );
                // A first motion onto a fresh surface only produces an
                // `enter` in Smithay (PointerInner::motion sends `motion`
                // only when the focus is unchanged), so move 1 px more with
                // the same focus to prove a real motion event is delivered.
                let centre2 = Point::<f64, Logical>::from((centre.x + 1.0, centre.y + 1.0));
                let motion2_serial = self.next_serial();
                pointer.motion(
                    self,
                    Some((surface.clone(), surface_loc)),
                    &MotionEvent {
                        location: centre2,
                        serial: motion2_serial,
                        time,
                    },
                );
                let press_serial = self.next_serial();
                pointer.button(
                    self,
                    &ButtonEvent {
                        button: BTN_LEFT,
                        state: ButtonState::Pressed,
                        serial: press_serial,
                        time,
                    },
                );
                let release_serial = self.next_serial();
                pointer.button(
                    self,
                    &ButtonEvent {
                        button: BTN_LEFT,
                        state: ButtonState::Released,
                        serial: release_serial,
                        time,
                    },
                );
            }
            if let Some(keyboard) = self.seat.get_keyboard() {
                let focus_serial = self.next_serial();
                keyboard.set_focus(self, Some(surface.clone()), focus_serial);
                let press_key_serial = self.next_serial();
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(KEY_A_XKB),
                    KeyState::Pressed,
                    press_key_serial,
                    time,
                    |_, _, _| FilterResult::Forward,
                );
                let release_key_serial = self.next_serial();
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(KEY_A_XKB),
                    KeyState::Released,
                    release_key_serial,
                    time,
                    |_, _, _| FilterResult::Forward,
                );
            }
            println!(
                "SESSION-TEST: synthetic input sent to window at ({}, {})",
                loc.x, loc.y
            );
        }
    }

    /// Grab-mode synthetic input (M5 step 2): the same pointer motion +
    /// click + KEY_A as `send_synthetic_input`, but aimed at the lock
    /// surface. The lock client binds no wl_pointer, so the pointer
    /// events have nowhere to go client-side (Smithay drops them for a
    /// client with no pointer resource); the keyboard events are what
    /// the test proves — the lock client must echo the key, the session
    /// client must stay silent.
    fn send_input_to_lock(&mut self) {
        let Some(surface) = self.lock_surface.clone() else {
            return;
        };
        let centre =
            Point::<f64, Logical>::from((self.width as f64 / 2.0, self.height as f64 / 2.0));
        let time = self.test.started.elapsed().as_millis() as u32;
        if let Some(pointer) = self.seat.get_pointer() {
            let motion_serial = self.next_serial();
            pointer.motion(
                self,
                Some((surface.clone(), (0.0, 0.0).into())),
                &MotionEvent {
                    location: centre,
                    serial: motion_serial,
                    time,
                },
            );
            // Same enter-then-motion rule as the session path: a first
            // motion onto a fresh surface only produces an `enter`.
            let centre2 = Point::<f64, Logical>::from((centre.x + 1.0, centre.y + 1.0));
            let motion2_serial = self.next_serial();
            pointer.motion(
                self,
                Some((surface.clone(), (0.0, 0.0).into())),
                &MotionEvent {
                    location: centre2,
                    serial: motion2_serial,
                    time,
                },
            );
            let press_serial = self.next_serial();
            pointer.button(
                self,
                &ButtonEvent {
                    button: BTN_LEFT,
                    state: ButtonState::Pressed,
                    serial: press_serial,
                    time,
                },
            );
            let release_serial = self.next_serial();
            pointer.button(
                self,
                &ButtonEvent {
                    button: BTN_LEFT,
                    state: ButtonState::Released,
                    serial: release_serial,
                    time,
                },
            );
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            let focus_serial = self.next_serial();
            keyboard.set_focus(self, Some(surface.clone()), focus_serial);
            let press_key_serial = self.next_serial();
            keyboard.input::<(), _>(
                self,
                Keycode::new(KEY_A_XKB),
                KeyState::Pressed,
                press_key_serial,
                time,
                |_, _, _| FilterResult::Forward,
            );
            let release_key_serial = self.next_serial();
            keyboard.input::<(), _>(
                self,
                Keycode::new(KEY_A_XKB),
                KeyState::Released,
                release_key_serial,
                time,
                |_, _, _| FilterResult::Forward,
            );
        }
        println!("SESSION-TEST: synthetic input sent to lock layer (grab)");
    }

    /// Ask the floating window(s) to close via xdg_toplevel.close.
    fn close_float_window(&mut self) {
        let floating: Vec<Window> = self
            .space
            .elements()
            .filter(|w| self.is_floating(w))
            .cloned()
            .collect();
        for window in floating {
            if let Some(toplevel) = window.toplevel() {
                println!("SESSION-TEST: closing float window");
                toplevel.send_close();
            }
        }
    }

    /// Collect the render elements for every mapped window, front to
    /// back (the float is mapped last, so it draws on top) — shared by
    /// the CPU render path below and the DRM backend (`crate::drm`).
    /// Elements are collected BEFORE any frame is created (the minimal.rs
    /// pattern): the frame borrows the renderer mutably, so no second
    /// mutable borrow of it may happen while the frame is alive.
    /// `draw_render_elements` treats the first elements as topmost — it
    /// culls any later element fully covered by the opaque regions of
    /// earlier ones — so back-to-front order would wrongly cull the
    /// floating window under the tiles (proven by the M2 session-7 frame:
    /// 0 green pixels). The layer surface (greeter) is appended LAST:
    /// it is the background, drawn first, under every toplevel.
    pub fn collect_elements(&mut self) -> Vec<WaylandSurfaceRenderElement<PixmanRenderer>> {
        let mut elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> = Vec::new();
        // Render order (draw_render_elements treats the FIRST elements
        // as topmost): non-background layer surfaces newest first
        // (the lock is Overlay, so it stays topmost over the session;
        // the desk launcher is newer than its panel, so it draws over
        // it — the pixels agree either way, the launcher frame already
        // contains the panel), then session windows, then Background
        // layer surfaces last (the greeter is the background, drawn
        // first, under every toplevel). Only mapped surfaces (with a
        // committed buffer) contribute elements.
        for layer in self.layer_surfaces.iter().rev() {
            let wl = layer.wl_surface().clone();
            if !self.layer_mapped.contains(&wl) || layer_of_surface(&wl) == Layer::Background {
                continue;
            }
            elements.extend(render_elements_from_surface_tree(
                &mut self.renderer,
                &wl,
                (0, 0),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        for window in self.space.elements().rev() {
            let loc = self.space.element_location(window).unwrap_or((0, 0).into());
            if let Some(surface) = window.wl_surface() {
                elements.extend(render_elements_from_surface_tree(
                    &mut self.renderer,
                    &surface,
                    (loc.x, loc.y),
                    1.0,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
        for layer in self.layer_surfaces.iter() {
            let wl = layer.wl_surface().clone();
            if !self.layer_mapped.contains(&wl) || layer_of_surface(&wl) != Layer::Background {
                continue;
            }
            elements.extend(render_elements_from_surface_tree(
                &mut self.renderer,
                &wl,
                (0, 0),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        elements
    }

    /// Send frame callbacks to every mapped toplevel (called after a frame
    /// is presented — immediately for the CPU path, on the page-flip event
    /// for the DRM path, which is the correct Wayland semantics). The
    /// layer surface gets one too, so the greeter can repaint per frame.
    pub fn send_frame_callbacks(&mut self) {
        let time = self.test.started.elapsed().as_millis() as u32;
        for surface in self.xdg_shell_state.toplevel_surfaces() {
            send_frames_surface_tree(surface.wl_surface(), time);
        }
        for layer in self.layer_surfaces.clone() {
            send_frames_surface_tree(layer.wl_surface(), time);
        }
    }

    /// Render one composited frame (background + ember bar + every mapped
    /// window, back to front) and return the pixels as RGBA8.
    fn render_frame(&mut self) -> Result<Vec<u8>, String> {
        let width = self.width;
        let height = self.height;
        let size = Size::<i32, Physical>::from((width as i32, height as i32));
        let elements = self.collect_elements();
        let mut target = self
            .renderer
            .bind(&mut self.image)
            .map_err(|e| format!("PixmanRenderer::bind: {e:?}"))?;
        let mut frame = self
            .renderer
            .render(&mut target, size, Transform::Normal)
            .map_err(|e| format!("PixmanRenderer::render: {e:?}"))?;
        frame
            .clear(color32f(COLOR_BACKGROUND), &[Rectangle::from_size(size)])
            .map_err(|e| format!("frame.clear background: {e:?}"))?;
        frame
            .clear(
                color32f(COLOR_EMBER),
                &[Rectangle::new(
                    (0, 0).into(),
                    (width as i32, ACCENT_BAR_HEIGHT as i32).into(),
                )],
            )
            .map_err(|e| format!("frame.clear accent bar: {e:?}"))?;

        let damage = Rectangle::from_size(size);
        draw_render_elements(&mut frame, 1.0, &elements, &[damage])
            .map_err(|e| format!("draw_render_elements: {e:?}"))?;

        let sync = frame.finish().map_err(|e| format!("frame.finish: {e:?}"))?;
        drop(sync);
        drop(target);

        self.send_frame_callbacks();

        let count = (width as usize) * (height as usize);
        let data = unsafe { std::slice::from_raw_parts(self.image.data(), count) };
        let mut rgba = Vec::with_capacity(count * 4);
        for p in data {
            rgba.push(((p >> 16) & 0xff) as u8);
            rgba.push(((p >> 8) & 0xff) as u8);
            rgba.push((p & 0xff) as u8);
            rgba.push(((p >> 24) & 0xff) as u8);
        }
        Ok(rgba)
    }

    fn render_and_save(&mut self, filename: &str) -> Result<Vec<u8>, String> {
        let rgba = self.render_frame()?;
        image::save_buffer(
            filename,
            &rgba,
            self.width,
            self.height,
            image::ColorType::Rgba8,
        )
        .map_err(|e| format!("writing {filename}: {e}"))?;
        println!("FRAME-PNG={filename} {}x{}", self.width, self.height);
        Ok(rgba)
    }

    /// Sample points for frame validation, derived from the output size:
    /// (bar, left tile centre, right tile centre, work-area centre).
    /// The work-area centre is where the floating window sits when mapped.
    fn sample_points(&self) -> ((u32, u32), (u32, u32), (u32, u32), (u32, u32)) {
        let w = self.width;
        let h = self.height;
        (
            (w / 2, 4),
            (w / 4, h / 2),
            (3 * w / 4, h / 2),
            (w / 2, ACCENT_BAR_HEIGHT + (h - ACCENT_BAR_HEIGHT) / 2),
        )
    }

    /// Frame 1: ember bar, two different tile colours at the tile
    /// centres, float colour at the centre of the output.
    fn validate_frame1(&self, rgba: &[u8]) -> Result<(), String> {
        let ((bx, by), (lx, ly), (rx, ry), (cx, cy)) = self.sample_points();
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("ember bar pixel wrong".to_string());
        }
        let left = pixel_at(rgba, self.width, lx, ly);
        let right = pixel_at(rgba, self.width, rx, ry);
        if !([TILE1_COLOR, TILE2_COLOR].contains(&left)) {
            return Err(format!("left tile pixel {left:?} is not a tile colour"));
        }
        if !([TILE1_COLOR, TILE2_COLOR].contains(&right)) {
            return Err(format!("right tile pixel {right:?} is not a tile colour"));
        }
        if left == right {
            return Err("both tiles show the same colour at their centres".to_string());
        }
        let centre = pixel_at(rgba, self.width, cx, cy);
        if centre != FLOAT_COLOR {
            return Err(format!(
                "float window centre pixel {centre:?} is not the float colour"
            ));
        }
        Ok(())
    }

    /// Frame 2: the float window is gone — the centre of the output is a
    /// tile colour now, and both tiles are still present.
    fn validate_frame2(&self, rgba: &[u8]) -> Result<(), String> {
        let ((bx, by), (lx, ly), (rx, ry), (cx, cy)) = self.sample_points();
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("ember bar pixel wrong".to_string());
        }
        let left = pixel_at(rgba, self.width, lx, ly);
        let right = pixel_at(rgba, self.width, rx, ry);
        if !([TILE1_COLOR, TILE2_COLOR].contains(&left)) {
            return Err(format!("left tile pixel {left:?} is not a tile colour"));
        }
        if !([TILE1_COLOR, TILE2_COLOR].contains(&right)) {
            return Err(format!("right tile pixel {right:?} is not a tile colour"));
        }
        if left == right {
            return Err("both tiles show the same colour at their centres".to_string());
        }
        let centre = pixel_at(rgba, self.width, cx, cy);
        if !([TILE1_COLOR, TILE2_COLOR].contains(&centre)) {
            return Err(format!(
                "output centre pixel {centre:?} is not a tile colour (float still visible?)"
            ));
        }
        Ok(())
    }

    /// Greeter frame: ember bar, the card colour at the centre of the
    /// card (between the two user rows), and mask dots in the password
    /// field (the fixture password was typed before this render).
    fn validate_greeter_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("ember bar pixel wrong".to_string());
        }
        let card = pixel_at(rgba, self.width, self.width / 2, 300);
        if card != [0x24, 0x24, 0x24, 0xff] {
            return Err(format!(
                "greeter card pixel {card:?} is not the card colour"
            ));
        }
        // Password field band y 400..444, INSIDE the field rect
        // x 480..800 (the card, x 440..840, must not count): the 28
        // mask dots must be there and must SPAN the field — a count
        // alone passes with 5 dots (test run 4's frame had 280
        // non-bg px from just 5 dots). 28 dots at ~10 px advance
        // span ~270 px; require span >= 150 and count >= 200.
        let field_bg = [0x10, 0x10, 0x10, 0xff];
        let mut dots = 0usize;
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        for y in 400..444 {
            for x in 480..800 {
                if pixel_at(rgba, self.width, x, y) != field_bg {
                    dots += 1;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        if dots <= 200 {
            return Err(format!("greeter password mask dots missing ({dots})"));
        }
        if max_x - min_x < 150 {
            return Err(format!(
                "greeter password dots span too narrow ({} px, want >= 150)",
                max_x - min_x
            ));
        }
        Ok(())
    }

    /// Lock frame: ember bar, the card colour at the centre of the
    /// card, and mask dots in the password field (the fixture password
    /// was typed before this render). Geometry is the same as the
    /// greeter's (same card/field layout, §3.5 step 1); the lock
    /// layer covers the whole output, so the composited frame IS the
    /// lock screen when the grab is active.
    fn validate_lock_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("ember bar pixel wrong".to_string());
        }
        let card = pixel_at(rgba, self.width, self.width / 2, 300);
        if card != [0x24, 0x24, 0x24, 0xff] {
            return Err(format!("lock card pixel {card:?} is not the card colour"));
        }
        // Password field band y 400..444, INSIDE the field rect
        // x 480..800 (same span rule as the greeter: a count alone
        // passes with 5 dots; 28 dots at ~10 px advance span ~270 px).
        let field_bg = [0x10, 0x10, 0x10, 0xff];
        let mut dots = 0usize;
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        for y in 400..444 {
            for x in 480..800 {
                if pixel_at(rgba, self.width, x, y) != field_bg {
                    dots += 1;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        if dots <= 200 {
            return Err(format!("lock password mask dots missing ({dots})"));
        }
        if max_x - min_x < 150 {
            return Err(format!(
                "lock password dots span too narrow ({} px, want >= 150)",
                max_x - min_x
            ));
        }
        Ok(())
    }

    /// Desk frame: ember bar, panel surface, the launcher search
    /// field, the first (only) filtered tile, and a bare second tile
    /// slot — the query "mark" must leave exactly the Marker app.
    /// Geometry mirrors the dracdesk offscreen render (SEARCH_X 340,
    /// SEARCH_Y 160, SEARCH_W 600, GRID_X 340, GRID_Y 220, GRID_DX
    /// 140); the compositor cannot depend on the dracdesk crate, so
    /// the numbers are pinned here and the test fails loudly if the
    /// shell's layout drifts. Colours are the dark theme's
    /// (surface 0xFF242424, field 0xFF101010).
    fn validate_desk_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("ember bar pixel wrong".to_string());
        }
        let surface = [0x24, 0x24, 0x24, 0xff];
        let field = [0x10, 0x10, 0x10, 0xff];
        // Panel strip: bare surface past the clock and the pills
        // (x=1000 sits between the clock band and the tray).
        let panel = pixel_at(rgba, self.width, 1000, 28);
        if panel != surface {
            return Err(format!(
                "desk panel pixel {panel:?} is not the surface colour"
            ));
        }
        // Search field, sampled near the right end (the query text
        // starts at the left — the M6 settings lesson).
        let search = pixel_at(rgba, self.width, 920, 178);
        if search != field {
            return Err(format!(
                "desk search field pixel {search:?} is not the field colour"
            ));
        }
        // Query text is drawn in the field.
        let mut query_px = 0usize;
        for y in 168..188 {
            for x in 352..440 {
                if pixel_at(rgba, self.width, x, y) != field {
                    query_px += 1;
                }
            }
        }
        if query_px == 0 {
            return Err("desk query text missing from the search field".to_string());
        }
        // First tile (Marker) present, second tile slot bare.
        let tile1 = pixel_at(rgba, self.width, 344, 224);
        if tile1 != field {
            return Err(format!(
                "desk first tile pixel {tile1:?} is not the field colour"
            ));
        }
        let tile2 = pixel_at(rgba, self.width, 484, 224);
        if tile2 != surface {
            return Err(format!(
                "desk second tile slot {tile2:?} is not bare surface (filter leaked)"
            ));
        }
        Ok(())
    }

    /// Side-panel frame (notifications, M2 step 2): ember bar,
    /// panel surface, the side panel's own surface, the header text
    /// and the first notification title. Geometry mirrors the
    /// dracdesk offscreen render (SIDE_PANEL_X 880, SIDE_PANEL_Y
    /// 56, NOTIF_HEADER_H 40, NOTIF_ROW_H 84): the header band is
    /// y 64..92, the first row's title band y 126..144.
    fn validate_side_notif_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("side notifications: ember bar pixel wrong".to_string());
        }
        let surface = [0x24, 0x24, 0x24, 0xff];
        if pixel_at(rgba, self.width, 1000, 28) != surface {
            return Err("side notifications: panel pixel wrong".to_string());
        }
        if pixel_at(rgba, self.width, 1260, 60) != surface {
            return Err("side notifications: side panel surface wrong".to_string());
        }
        let mut header_px = 0usize;
        for y in 64..92 {
            for x in 896..1100 {
                if pixel_at(rgba, self.width, x, y) != surface {
                    header_px += 1;
                }
            }
        }
        if header_px == 0 {
            return Err("side notifications: header text missing".to_string());
        }
        let mut title_px = 0usize;
        for y in 126..144 {
            for x in 896..1180 {
                if pixel_at(rgba, self.width, x, y) != surface {
                    title_px += 1;
                }
            }
        }
        if title_px == 0 {
            return Err("side notifications: first title missing".to_string());
        }
        Ok(())
    }

    /// Side-panel frame (quick settings, M2 step 2): ember bar,
    /// panel surface, the side panel's own surface, the header text,
    /// the Wi-Fi On pill (accent), the Bluetooth Unavailable pill
    /// (field), and the brightness fill (accent) + track (field).
    /// The fixture QS is Wi-Fi On, Bluetooth unavailable,
    /// brightness 80%: rows start y=104, 56 px apart; the pill is
    /// 28x28 at x 1220..1248; the brightness track is y 260..268,
    /// fill 896..1126.
    fn validate_side_qs_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("side quicksettings: ember bar pixel wrong".to_string());
        }
        let surface = [0x24, 0x24, 0x24, 0xff];
        let field = [0x10, 0x10, 0x10, 0xff];
        if pixel_at(rgba, self.width, 1000, 28) != surface {
            return Err("side quicksettings: panel pixel wrong".to_string());
        }
        if pixel_at(rgba, self.width, 1260, 60) != surface {
            return Err("side quicksettings: side panel surface wrong".to_string());
        }
        let mut header_px = 0usize;
        for y in 64..92 {
            for x in 896..1100 {
                if pixel_at(rgba, self.width, x, y) != surface {
                    header_px += 1;
                }
            }
        }
        if header_px == 0 {
            return Err("side quicksettings: header text missing".to_string());
        }
        if pixel_at(rgba, self.width, 1222, 120) != COLOR_EMBER {
            return Err("side quicksettings: Wi-Fi On pill wrong".to_string());
        }
        if pixel_at(rgba, self.width, 1222, 176) != field {
            return Err("side quicksettings: Bluetooth pill wrong".to_string());
        }
        if pixel_at(rgba, self.width, 936, 264) != COLOR_EMBER {
            return Err("side quicksettings: brightness fill wrong".to_string());
        }
        if pixel_at(rgba, self.width, 1174, 264) != field {
            return Err("side quicksettings: brightness track wrong".to_string());
        }
        Ok(())
    }

    /// File-manager frame (Phase 12 M3 step 2): the compositor bar,
    /// the window's own ember bar, the title band, the path band,
    /// the first toolbar button (field colour), the column-header
    /// band, the selected-row ember tick, the first-row name text,
    /// and the footer band. Geometry mirrors the dracfm-gui
    /// offscreen render, shifted +8 px by the compositor bar (the
    /// window fills the work area at (0,8), 1280x712): title y
    /// 40..68, path y 80..104, toolbar y 112..140, headers y 162,
    /// rows from y 170 (ROW_DY 30), footer y 676..694. The path
    /// itself is proven by the FM-PATH log lines, not by pixels.
    fn validate_fm_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("fm frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window
        // (window y 4 + compositor bar 8).
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("fm frame: window ember bar pixel wrong".to_string());
        }
        let bg = [0x1a, 0x1a, 0x1a, 0xff];
        let field = [0x10, 0x10, 0x10, 0xff];
        let band = |x0: u32, y0: u32, x1: u32, y1: u32| -> usize {
            let mut n = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    if pixel_at(rgba, self.width, x, y) != bg {
                        n += 1;
                    }
                }
            }
            n
        };
        if band(24, 48, 400, 76) == 0 {
            return Err("fm frame: title text missing".to_string());
        }
        if band(24, 88, 900, 112) == 0 {
            return Err("fm frame: path text missing".to_string());
        }
        // First toolbar button (Copy): field colour sampled near
        // its right end, past the label text — x=40 sits inside
        // the "C" glyph's antialiased edge (the M6 settings lesson:
        // a glyph pixel fails the check while the button is fine).
        // The button spans x 24..96 (label ends ~75); x=88 is bare
        // field, 8 px from the button's right edge.
        if pixel_at(rgba, self.width, 88, 134) != field {
            return Err(format!(
                "fm frame: toolbar button pixel {:?} is not the field colour",
                pixel_at(rgba, self.width, 88, 134)
            ));
        }
        if band(64, 166, 200, 180) == 0 {
            return Err("fm frame: column header text missing".to_string());
        }
        // Selected-row ember tick (x=14, row_y(0)+14 = 184, +8).
        if pixel_at(rgba, self.width, 14, 192) != COLOR_EMBER {
            return Err("fm frame: selected-row tick missing".to_string());
        }
        if band(64, 178, 800, 204) == 0 {
            return Err("fm frame: first row name text missing".to_string());
        }
        if band(24, 684, 1200, 702) == 0 {
            return Err("fm frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// File-manager client echo count (FM-KEY-RECEIVED lines).
    fn fm_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("FM-KEY-RECEIVED"))
            .count()
    }

    /// The last FM-PATH line's path, if any.
    fn fm_last_path(&self) -> Option<String> {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("FM-PATH "))
            .map(|l| {
                l.trim_start_matches("FM-PATH ")
                    .split(" entries=")
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
    }

    /// Validate the composited terminal frame (Phase 12 M4 step 2).
    /// Every band is the offscreen band shifted +8 px by the
    /// compositor's ember bar: the window sits at y=8, so the
    /// terminal's title (baseline 64 -> 72), meta (92 -> 100),
    /// text rows 0-2 (baselines 124/150/176) and footer (690 ->
    /// 698) all move down 8. The window's own 8 px bar is checked
    /// at y=12, below the compositor's bar at y=4.
    fn validate_term_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("term frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("term frame: window ember bar pixel wrong".to_string());
        }
        let bg = [0x1a, 0x1a, 0x1a, 0xff];
        let band = |x0: u32, y0: u32, x1: u32, y1: u32| -> usize {
            let mut n = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    if pixel_at(rgba, self.width, x, y) != bg {
                        n += 1;
                    }
                }
            }
            n
        };
        if band(24, 48, 400, 76) == 0 {
            return Err("term frame: title text missing".to_string());
        }
        if band(24, 88, 900, 112) == 0 {
            return Err("term frame: meta line missing".to_string());
        }
        // Prompt + marker output + fresh prompt (rows 0-2).
        if band(24, 104, 900, 180) == 0 {
            return Err("term frame: terminal text missing".to_string());
        }
        // Cursor block: an accent pixel somewhere on rows 0-2
        // (the cursor sits on the fresh prompt row after the
        // marker output; the band, not one row, is the robust
        // check — the exact row depends on the shell's redraw).
        let mut cursor = false;
        for y in 104..180 {
            for x in 24..1256 {
                if pixel_at(rgba, self.width, x, y) == COLOR_EMBER {
                    cursor = true;
                    break;
                }
            }
            if cursor {
                break;
            }
        }
        if !cursor {
            return Err("term frame: cursor block missing".to_string());
        }
        if band(24, 682, 1200, 702) == 0 {
            return Err("term frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Terminal client echo count (TERM-KEY-RECEIVED lines).
    fn term_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("TERM-KEY-RECEIVED"))
            .count()
    }

    /// True when a TERM-LINE (a completed shell output line)
    /// contains `needle` — the marker proof.
    fn term_has_line(&self, needle: &str) -> bool {
        self.test
            .client_lines
            .iter()
            .any(|l| l.starts_with("TERM-LINE ") && l.contains(needle))
    }

    /// Validate the composited store frame (Phase 12 M5 step 2).
    /// Every band is the offscreen band shifted +8 px by the
    /// compositor's ember bar: the window sits at y=8, so the
    /// store's title (baseline 64 -> 72), repo line (100 -> 108),
    /// search field (112..140 -> 120..148), first row (170..198 ->
    /// 178..206) and footer (690 -> 698) all move down 8. The
    /// window's own 8 px bar is checked at y=12, below the
    /// compositor's bar at y=4.
    fn validate_store_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("store frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("store frame: window ember bar pixel wrong".to_string());
        }
        let bg = [0x1a, 0x1a, 0x1a, 0xff];
        let field = [0x10, 0x10, 0x10, 0xff];
        let band = |x0: u32, y0: u32, x1: u32, y1: u32| -> usize {
            let mut n = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    if pixel_at(rgba, self.width, x, y) != bg {
                        n += 1;
                    }
                }
            }
            n
        };
        if band(24, 48, 400, 76) == 0 {
            return Err("store frame: title text missing".to_string());
        }
        if band(24, 88, 900, 112) == 0 {
            return Err("store frame: repo line missing".to_string());
        }
        // Search field: bare field colour sampled at x=430, past
        // the "desk" query text (drawn from x=36) and inside the
        // field (x 24..444, y 120..148 after the +8 shift).
        if pixel_at(rgba, self.width, 430, 134) != field {
            return Err(format!(
                "store frame: search field pixel {:?} is not the field colour",
                pixel_at(rgba, self.width, 430, 134)
            ));
        }
        // First-row name text (dracdesk, the only match for "desk").
        if band(64, 178, 500, 204) == 0 {
            return Err("store frame: first row name text missing".to_string());
        }
        // Selected-row ember tick (x=14, row_y(0)+15 = 185, +8).
        if pixel_at(rgba, self.width, 14, 193) != COLOR_EMBER {
            return Err("store frame: selected-row tick missing".to_string());
        }
        // Status text on the first row (dracdesk is not installed:
        // "-" in muted text — still drawn pixels).
        if band(860, 178, 1000, 204) == 0 {
            return Err("store frame: first row status text missing".to_string());
        }
        if band(24, 682, 1200, 702) == 0 {
            return Err("store frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Store client echo count (STORE-KEY-RECEIVED lines).
    fn store_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("STORE-KEY-RECEIVED"))
            .count()
    }

    /// True when the last STORE-ROW line carries an empty query —
    /// the first Escape cleared "desk" (the desk rule), so the
    /// window is still open and a second Escape is needed to close.
    fn store_query_cleared(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("STORE-ROW "))
            .map(|l| l.trim_end().ends_with("query="))
            .unwrap_or(false)
    }

    /// The selected package name on the last STORE-ROW line, if any.
    fn store_last_row(&self) -> Option<String> {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("STORE-ROW "))
            .map(|l| {
                l.trim_start_matches("STORE-ROW ")
                    .split(' ')
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
    }

    /// Pixels in a band that are neither the background nor the
    /// field colour — i.e. drawn text (text colour, muted, or
    /// accent). The calc/edit validators use it where a plain
    /// "not background" count would also match the field the text
    /// sits on (the display field, the search field).
    fn text_pixels(&self, rgba: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let bg = [0x1a, 0x1a, 0x1a, 0xff];
        let field = [0x10, 0x10, 0x10, 0xff];
        let mut n = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = pixel_at(rgba, self.width, x, y);
                if p != bg && p != field {
                    n += 1;
                }
            }
        }
        n
    }

    /// Pixels of one colour in a band (the `=` button accent fill).
    fn count_colour(
        &self,
        rgba: &[u8],
        colour: [u8; 4],
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) -> usize {
        let mut n = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                if pixel_at(rgba, self.width, x, y) == colour {
                    n += 1;
                }
            }
        }
        n
    }

    /// Validate the composited calculator frame. Geometry is the
    /// offscreen render +8 px (the single window fills the work
    /// area below the compositor's 8 px ember bar, so it is 1280x712
    /// at y=8): title baseline 40+8, display field 48..128+8,
    /// result line baseline 172+8, `=` button rect (954,596)..(1252,684)+8,
    /// footer baseline 700+8.
    fn validate_calc_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("calc frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("calc frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("calc frame: title text missing".to_string());
        }
        // Display text "9-4/2", right-aligned at 36 px (ends x=1240,
        // baseline 104+8).
        if self.text_pixels(rgba, 900, 88, 1256, 120) == 0 {
            return Err("calc frame: display text missing".to_string());
        }
        // Result line "= 14", right-aligned at 28 px, accent
        // (baseline 172+8).
        if self.text_pixels(rgba, 1000, 156, 1256, 184) == 0 {
            return Err("calc frame: result line missing".to_string());
        }
        // The `=` button is accent-filled (298x88 = 26,224 px; the
        // `=` glyph itself is drawn in the background colour, so
        // the fill must be well over half the rect).
        if self.count_colour(rgba, COLOR_EMBER, 954, 604, 1252, 692) < 10000 {
            return Err("calc frame: = button accent fill missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("calc frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Calc client echo count (CALC-KEY-RECEIVED lines).
    fn calc_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("CALC-KEY-RECEIVED"))
            .count()
    }

    /// True when the last CALC-STATE line reports result 7 — the
    /// `9-4/2=` evaluation really happened (the frame alone cannot
    /// prove the result).
    fn calc_result_is_7(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("CALC-STATE "))
            .map(|l| l.contains("result=7"))
            .unwrap_or(false)
    }

    /// Validate the composited editor frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 64+8, path line baseline 100+8, first text
    /// line baseline 149+8, status line baseline 660+8, footer
    /// baseline 690+8.
    fn validate_edit_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("edit frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("edit frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 48, 300, 76) == 0 {
            return Err("edit frame: title text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 88, 1100, 112) == 0 {
            return Err("edit frame: path line missing".to_string());
        }
        // First text line "hialpha" (baseline 149+8, 20 px).
        if self.text_pixels(rgba, 96, 140, 900, 164) == 0 {
            return Err("edit frame: first text line missing".to_string());
        }
        // Cursor accent block on line 1 (cursor at col 2, over the
        // `a` — a 12x22 accent rect around x=118, y=139..161).
        if self.count_colour(rgba, COLOR_EMBER, 96, 140, 1256, 164) == 0 {
            return Err("edit frame: cursor block missing".to_string());
        }
        if self.text_pixels(rgba, 24, 652, 1200, 672) == 0 {
            return Err("edit frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 682, 900, 702) == 0 {
            return Err("edit frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Edit client echo count (EDIT-KEY-RECEIVED lines).
    fn edit_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("EDIT-KEY-RECEIVED"))
            .count()
    }

    /// True when the last EDIT-STATE line shows the typed text on
    /// the cursor line AND a clean buffer — the `hi` type landed
    /// (lowercase: the harness sends bare keys with no Shift, so
    /// KEY_H types `h`) and the Ctrl+S save wrote it (dirty=false).
    fn edit_state_saved(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("EDIT-STATE "))
            .map(|l| l.contains("text=\"hialpha\"") && l.contains("dirty=false"))
            .unwrap_or(false)
    }

    /// Validate the composited image-viewer frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, path/info baseline 76+8, image area
    /// (24,96)..(1256,680)+8, footer baseline 700+8. The JPEG
    /// gradient at fit spans x 251..1029, y 104..688, centre
    /// (640,396) ≈ (125,125,125) — mid-grey, never bg/field/accent.
    fn validate_image_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("image frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("image frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 32, 400, 56) == 0 {
            return Err("image frame: title text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 68, 1100, 92) == 0 {
            return Err("image frame: path line missing".to_string());
        }
        // Info line, right-aligned ("160x120 · fit · 1/2").
        if self.text_pixels(rgba, 900, 68, 1256, 92) == 0 {
            return Err("image frame: info line missing".to_string());
        }
        // The JPEG really rendered: far more than a border's worth
        // of non-field pixels inside the fitted image rect.
        let field = [0x10, 0x10, 0x10, 0xff];
        let mut image_px = 0usize;
        for y in 104..688 {
            for x in 251..1029 {
                if pixel_at(rgba, self.width, x, y) != field {
                    image_px += 1;
                }
            }
        }
        if image_px < 100000 {
            return Err(format!(
                "image frame: only {image_px} image pixels in the view area"
            ));
        }
        // Centre pixel is the gradient's mid-grey (JPEG is lossy,
        // so a band, not an exact value — and all three channels
        // must agree, so it is grey, not a quadrant colour).
        let centre = pixel_at(rgba, self.width, 640, 396);
        let (r, g, b) = (centre[0] as i32, centre[1] as i32, centre[2] as i32);
        if !(100..=155).contains(&r)
            || !(100..=155).contains(&g)
            || !(100..=155).contains(&b)
            || (r - g).abs() > 12
            || (g - b).abs() > 12
        {
            return Err(format!(
                "image frame: centre pixel {centre:?} is not mid-grey"
            ));
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("image frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Image client echo count (IMAGE-KEY-RECEIVED lines).
    fn image_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("IMAGE-KEY-RECEIVED"))
            .count()
    }

    /// True when some IMAGE-STATE line reports zoom=100% — the
    /// `=` key really zoomed in. Scanned over ALL states, not just
    /// the last: the `]` key reloads the next image and resets the
    /// zoom to Fit, so the last state never shows 100%.
    fn image_zoom_was_100(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.starts_with("IMAGE-STATE "))
            .any(|l| l.contains("zoom=100%"))
    }

    /// True when the last IMAGE-STATE line is on the JPEG sibling
    /// (index 1/2) — the `]` key really cycled to `gradient.jpg`.
    fn image_on_jpeg(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("IMAGE-STATE "))
            .map(|l| l.contains("path=gradient.jpg") && l.contains("index=1/2"))
            .unwrap_or(false)
    }

    /// Validate the composited archive-manager frame. Geometry is
    /// the offscreen render +8 px (same tiled-window rule as the
    /// calc): title baseline 40+8, path/info baseline 76+8, entry
    /// rows at (24,100+row*24)..(1256,124+row*24)+8, status line
    /// baseline 684+8, footer baseline 700+8. After Down + `x` the
    /// selection is row 1 (`docs/a.txt`), field-filled with the
    /// accent tick, and the status names the extract.
    fn validate_archive_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("archive frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("archive frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 32, 400, 56) == 0 {
            return Err("archive frame: title text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 68, 1100, 92) == 0 {
            return Err("archive frame: path line missing".to_string());
        }
        // Info line, right-aligned ("4 entries · 18 B").
        if self.text_pixels(rgba, 1000, 68, 1256, 92) == 0 {
            return Err("archive frame: info line missing".to_string());
        }
        // All four entry rows carry text.
        if self.text_pixels(rgba, 24, 108, 1256, 204) == 0 {
            return Err("archive frame: entry rows missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 132, 1256, 156) < 20000 {
            return Err("archive frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 132, 28, 156) < 50 {
            return Err("archive frame: selected row accent tick missing".to_string());
        }
        // Status line names the extract.
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("archive frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("archive frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Archive client echo count (ARCHIVE-KEY-RECEIVED lines).
    fn archive_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("ARCHIVE-KEY-RECEIVED"))
            .count()
    }

    /// True when the last ARCHIVE-STATE line's status names the
    /// extract of all 4 entries — the `x` key really extracted
    /// (the frame alone cannot prove the files landed; the run
    /// function reads the extract dir back after).
    fn archive_extracted(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("ARCHIVE-STATE "))
            .map(|l| l.contains("extracted 4 entries"))
            .unwrap_or(false)
    }

    /// Validate the composited task-manager frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, header baseline
    /// 108+8, rows from LIST_Y0 120+8 (row 1: 152..176), status
    /// baseline 684+8, footer baseline 700+8.
    fn validate_task_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("task frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("task frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("task frame: title text missing".to_string());
        }
        // Info line, right-aligned ("N processes · CPU … · sorted by memory").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("task frame: info line missing".to_string());
        }
        // Column header ("PID USER %CPU %MEM RSS COMMAND").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("task frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("task frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("task frame: selected row accent tick missing".to_string());
        }
        // Status line names the sort ("sorted by memory").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("task frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("task frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Task client echo count (TASK-KEY-RECEIVED lines).
    fn task_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("TASK-KEY-RECEIVED"))
            .count()
    }

    /// True when the last TASK-STATE line shows selection 1 with
    /// the sort cycled to memory — the Down moved the selection
    /// and the `s` re-sorted (the frame alone cannot prove either).
    fn task_state_sorted(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("TASK-STATE "))
            .map(|l| l.contains("selected=1") && l.contains("sort=memory"))
            .unwrap_or(false)
    }

    /// Validate the composited log-viewer frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, rows from LIST_Y0
    /// 100+8 (row 1: 132..156), footer baseline 700+8. The two
    /// visible rows are the errors (filter=errors), so their
    /// `[ERROR]` level text is accent.
    fn validate_log_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("log frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("log frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("log frame: title text missing".to_string());
        }
        // Info line, right-aligned ("32 records · 1 skipped · filter: errors").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("log frame: info line missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 132, 1256, 156) < 20000 {
            return Err("log frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 132, 28, 156) < 50 {
            return Err("log frame: selected row accent tick missing".to_string());
        }
        // The selected row's `[ERROR]` level text is accent (the
        // tick is at x 24..28, so start past it).
        if self.count_colour(rgba, COLOR_EMBER, 140, 132, 400, 156) == 0 {
            return Err("log frame: error level text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("log frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Log client echo count (LOG-KEY-RECEIVED lines).
    fn log_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("LOG-KEY-RECEIVED"))
            .count()
    }

    /// True when the last LOG-STATE line shows the errors filter
    /// with exactly the 2 error rows visible, selection 1, and
    /// follow on — the `3` filtered, the Down moved the
    /// selection, the `f` re-read (the frame alone cannot prove
    /// any of it).
    fn log_state_filtered(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("LOG-STATE "))
            .map(|l| {
                l.contains("filter=errors")
                    && l.contains("visible=2")
                    && l.contains("selected=1")
                    && l.contains("follow=true")
            })
            .unwrap_or(false)
    }

    /// Validate the composited disk-tool frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, header baseline
    /// 108+8, rows from LIST_Y0 120+8 (row 1: 152..176), status
    /// baseline 684+8, footer baseline 700+8.
    fn validate_disk_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("disk frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("disk frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("disk frame: title text missing".to_string());
        }
        // Info line, right-aligned ("N devices · M partitions · K mounted").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("disk frame: info line missing".to_string());
        }
        // Column header ("DEVICE SIZE MOUNTED AT TYPE").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("disk frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("disk frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("disk frame: selected row accent tick missing".to_string());
        }
        // Status line names the Format stub ("not yet implemented").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("disk frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("disk frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Disk client echo count (DISK-KEY-RECEIVED lines).
    fn disk_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("DISK-KEY-RECEIVED"))
            .count()
    }

    /// True when the last DISK-STATE line shows selection 1 with
    /// the Format stub's status — the Down moved the selection
    /// and the `f` pressed the stub (the frame alone cannot prove
    /// either, and the stub writes nothing).
    fn disk_state_format_stub(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("DISK-STATE "))
            .map(|l| l.contains("selected=1") && l.contains("not yet implemented"))
            .unwrap_or(false)
    }

    /// Validate the composited update-manager frame. Geometry is
    /// the offscreen render +8 px (same tiled-window rule as the
    /// calc): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (row 1: 152..176),
    /// status baseline 684+8, footer baseline 700+8. The fixture
    /// offers 2 updates, so row 1 is the selected dracsh row.
    fn validate_update_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("update frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("update frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("update frame: title text missing".to_string());
        }
        // Info line, right-aligned ("2 updates available · 0 packages up to date").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("update frame: info line missing".to_string());
        }
        // Column header ("PACKAGE INSTALLED AVAILABLE SIZE").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("update frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("update frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("update frame: selected row accent tick missing".to_string());
        }
        // Status line names the re-check ("2 updates available").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("update frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("update frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Update client echo count (UPDATE-KEY-RECEIVED lines).
    fn update_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("UPDATE-KEY-RECEIVED"))
            .count()
    }

    /// True when the last UPDATE-STATE line shows 2 updates with
    /// selection 1 and the re-check status — the Down moved the
    /// selection and the `u` re-read both files (the frame alone
    /// cannot prove either).
    fn update_state_rechecked(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("UPDATE-STATE "))
            .map(|l| {
                l.contains("updates=2")
                    && l.contains("selected=1")
                    && l.contains("status=\"2 updates available\"")
            })
            .unwrap_or(false)
    }

    /// Validate the composited backup-tool frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, footer baseline
    /// 700+8. Default mode: there are no rows (the host dir is not
    /// btrfs), so the info line is the load error, drawn in accent.
    /// Keep-dir mode (DRACWM_BACKUP_TEST_KEEP_DIR=1, btrfs guest):
    /// the info line is the muted "N snapshots" count instead, and
    /// the selected row carries a 4 px accent tick at the content
    /// edge (rows start at LIST_Y0=120, ROW_H=24, +8 px compositor
    /// offset; the tick column x=24..28 is checked over the whole
    /// rows area so any selected row passes).
    fn validate_backup_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("backup frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("backup frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("backup frame: title text missing".to_string());
        }
        // Info line, right-aligned — the load error in accent by
        // default, the muted snapshot count in keep-dir mode.
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("backup frame: info line missing".to_string());
        }
        let keep_dir = std::env::var("DRACWM_BACKUP_TEST_KEEP_DIR").is_ok_and(|v| v == "1");
        if keep_dir {
            if self.count_colour(rgba, COLOR_EMBER, 24, 128, 28, 368) == 0 {
                return Err("backup frame: selected-row accent tick missing".to_string());
            }
        } else if self.count_colour(rgba, COLOR_EMBER, 600, 68, 1256, 92) == 0 {
            return Err("backup frame: load error not in accent".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("backup frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Backup client echo count (BACKUP-KEY-RECEIVED lines).
    fn backup_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("BACKUP-KEY-RECEIVED"))
            .count()
    }

    /// True when the last BACKUP-STATE line shows the empty list
    /// with the honest load failure — the Down + End were
    /// navigation no-ops on 0 rows (the frame alone cannot prove
    /// the state).
    fn backup_state_load_failed(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("BACKUP-STATE "))
            .map(|l| {
                l.contains("snapshots=0")
                    && l.contains("selected=0")
                    && l.contains("status=\"load failed\"")
            })
            .unwrap_or(false)
    }

    /// True when the last BACKUP-STATE line shows a non-empty
    /// snapshot list with the selection in range — the keep-dir
    /// (btrfs guest) case: Down + End navigated real rows.
    fn backup_state_has_snapshots(&self) -> bool {
        let Some(line) = self
            .test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("BACKUP-STATE "))
        else {
            return false;
        };
        let field = |key: &str| {
            line.split_whitespace()
                .find_map(|t| t.strip_prefix(key))
                .and_then(|v| v.parse::<usize>().ok())
        };
        match (field("snapshots="), field("selected=")) {
            (Some(n), Some(sel)) => n >= 1 && sel < n,
            _ => false,
        }
    }

    /// Validate the composited keychain frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, header baseline
    /// 108+8, rows from LIST_Y0 120+8 (row 1: 152..176), status
    /// baseline 684+8, footer baseline 700+8. The fixture vault
    /// holds 3 entries, so row 1 is the selected email row; the
    /// values are never drawn (names + mask only).
    fn validate_keychain_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("keychain frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("keychain frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("keychain frame: title text missing".to_string());
        }
        // Info line, right-aligned ("3 entries").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("keychain frame: info line missing".to_string());
        }
        // Column header ("ENTRY VALUE").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("keychain frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("keychain frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("keychain frame: selected row accent tick missing".to_string());
        }
        // Status line names the refresh ("refreshed · 3 entries").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("keychain frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("keychain frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Keychain client echo count (KEYCHAIN-KEY-RECEIVED lines).
    fn keychain_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("KEYCHAIN-KEY-RECEIVED"))
            .count()
    }

    /// True when the last KEYCHAIN-STATE line shows 3 entries with
    /// selection 1, unlocked, and the refresh status — the Down
    /// moved the selection and the `r` re-read the vault (the
    /// frame alone cannot prove either).
    fn keychain_state_refreshed(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("KEYCHAIN-STATE "))
            .map(|l| {
                l.contains("entries=3")
                    && l.contains("selected=1")
                    && l.contains("locked=false")
                    && l.contains("status=\"refreshed · 3 entries\"")
            })
            .unwrap_or(false)
    }

    /// Validate the composited network frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the calc):
    /// title baseline 40+8, info baseline 76+8, header baseline
    /// 108+8, rows from LIST_Y0 120+8 (row 1: 152..176), status
    /// baseline 684+8, footer baseline 700+8. The fixture dir
    /// holds 3 profiles, so row 1 is the selected row.
    fn validate_net_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("net frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("net frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("net frame: title text missing".to_string());
        }
        // Info line, right-aligned ("3 profiles · N interfaces").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("net frame: info line missing".to_string());
        }
        // Column header ("PROFILE INTERFACE MODE ADDRESS DNS WI-FI").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("net frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("net frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("net frame: selected row accent tick missing".to_string());
        }
        // Status line names the refresh ("refreshed · 3 profiles").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("net frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("net frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Network client echo count (NET-KEY-RECEIVED lines).
    fn net_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("NET-KEY-RECEIVED"))
            .count()
    }

    /// True when the last NET-STATE line shows 3 profiles with
    /// selection 1 and the refresh status — the Down moved the
    /// selection and the `r` re-read the dir (the frame alone
    /// cannot prove either).
    fn net_state_refreshed(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("NET-STATE "))
            .map(|l| {
                l.contains("profiles=3")
                    && l.contains("selected=1")
                    && l.contains("status=\"refreshed · 3 profiles\"")
            })
            .unwrap_or(false)
    }

    /// Validate the composited calendar frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, month header + info baseline
    /// 76+8, weekday header baseline 108+8, grid from GRID_Y0
    /// 120+8 (CELL_H 64), events label baseline 540+8, event rows
    /// from EVENTS_Y0 552+8, status baseline 684+8, footer
    /// baseline 700+8. The fixture has 2 events, so the selected
    /// cell is today's cell (computed from the UTC date).
    fn validate_cal_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("cal frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("cal frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("cal frame: title text missing".to_string());
        }
        // Month/year header, left ("December 2026").
        if self.text_pixels(rgba, 24, 68, 400, 92) == 0 {
            return Err("cal frame: month header missing".to_string());
        }
        // Info line, right-aligned ("2 events").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("cal frame: info line missing".to_string());
        }
        // Weekday header ("Su Mo Tu We Th Fr Sa").
        if self.text_pixels(rgba, 24, 96, 1256, 116) == 0 {
            return Err("cal frame: weekday header missing".to_string());
        }
        // Grid day numbers (the first two rows always hold days).
        if self.text_pixels(rgba, 24, 128, 1256, 256) == 0 {
            return Err("cal frame: grid cells missing".to_string());
        }
        // Selected cell (today) is field-filled (176x64 = 11,264
        // px) with the 4 px accent tick at its left edge. Cell 0
        // is Sunday of the first week, so idx = weekday(1st) +
        // day - 1; x0 = CONTENT_X 24 + col * CELL_W 176, y0 =
        // GRID_Y0 120 + row * CELL_H 64, composited +8 in y.
        let (year, month, day) = cal_today_utc();
        let idx = cal_weekday_of(year, month, 1) as i64 + day as i64 - 1;
        let cell_x0 = 24 + (idx % 7) as u32 * 176;
        let cell_y0 = 128 + (idx / 7) as u32 * 64;
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, cell_x0, cell_y0, cell_x0 + 176, cell_y0 + 64) < 8000 {
            return Err("cal frame: selected cell fill missing".to_string());
        }
        if self.count_colour(
            rgba,
            COLOR_EMBER,
            cell_x0,
            cell_y0,
            cell_x0 + 4,
            cell_y0 + 64,
        ) < 50
        {
            return Err("cal frame: selected cell accent tick missing".to_string());
        }
        // Events label ("Events — <day> <Month> <year>").
        if self.text_pixels(rgba, 24, 528, 900, 552) == 0 {
            return Err("cal frame: events label missing".to_string());
        }
        // The selected day's event row (or "No events on this day").
        if self.text_pixels(rgba, 24, 552, 1256, 580) == 0 {
            return Err("cal frame: event rows missing".to_string());
        }
        // Status line ("2 events").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("cal frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("cal frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Calendar client echo count (CAL-KEY-RECEIVED lines).
    fn cal_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("CAL-KEY-RECEIVED"))
            .count()
    }

    /// True when the last CAL-STATE line shows today's day +
    /// month with 2 events and the load status — the Down moved
    /// a week forward and the `t` jumped back to today (the
    /// frame alone cannot prove either).
    fn cal_state_today(&self) -> bool {
        let (year, month, day) = cal_today_utc();
        let want =
            format!("selected={day} month={year:04}-{month:02} events=2 status=\"2 events\"");
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("CAL-STATE "))
            .map(|l| l.contains(&want))
            .unwrap_or(false)
    }

    /// Validate the composited contacts frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (row 1: 152..176),
    /// status baseline 684+8, footer baseline 700+8. The fixture
    /// has 3 contacts, so row 1 is Grace Hopper.
    fn validate_contacts_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("contacts frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("contacts frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("contacts frame: title text missing".to_string());
        }
        // Info line, right-aligned ("3 contacts").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("contacts frame: info line missing".to_string());
        }
        // Column header ("NAME PHONE EMAIL ORG").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("contacts frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("contacts frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("contacts frame: selected row accent tick missing".to_string());
        }
        // Status line names the Delete stub ("Delete Grace Hopper:
        // not yet implemented ...").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("contacts frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("contacts frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Contacts client echo count (CONTACTS-KEY-RECEIVED lines).
    fn contacts_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("CONTACTS-KEY-RECEIVED"))
            .count()
    }

    /// True when the last CONTACTS-STATE line shows 3 contacts
    /// with selection 1 (Grace Hopper) and the Delete stub's
    /// status — the Down moved the selection and the `d` pressed
    /// the stub (the frame alone cannot prove either).
    fn contacts_state_deleted(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("CONTACTS-STATE "))
            .map(|l| {
                l.contains("selected=1")
                    && l.contains("selected_name=\"Grace Hopper\"")
                    && l.contains("count=3")
                    && l.contains("not yet implemented")
            })
            .unwrap_or(false)
    }

    /// Validate the composited clipboard frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (row 1: 152..176),
    /// status baseline 684+8, footer baseline 700+8. The fixture
    /// has 3 entries, so row 1 is the long "word ..." entry.
    fn validate_clip_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("clip frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("clip frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("clip frame: title text missing".to_string());
        }
        // Info line, right-aligned ("3 entries").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("clip frame: info line missing".to_string());
        }
        // Column header ("TIME TEXT SOURCE").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("clip frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("clip frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("clip frame: selected row accent tick missing".to_string());
        }
        // Status line names the Copy stub ("Copy ...: not yet
        // implemented ...").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("clip frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("clip frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Clipboard client echo count (CLIP-KEY-RECEIVED lines).
    fn clip_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("CLIP-KEY-RECEIVED"))
            .count()
    }

    /// True when the last CLIP-STATE line shows 3 entries with
    /// selection 1 and the Copy stub's status — the Down moved
    /// the selection and the `c` pressed the stub (the frame
    /// alone cannot prove either).
    fn clip_state_copied(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("CLIP-STATE "))
            .map(|l| {
                l.contains("selected=1")
                    && l.contains("count=3")
                    && l.contains("not yet implemented")
            })
            .unwrap_or(false)
    }

    /// Validate the composited font-viewer frame, in the charmap
    /// view the test ends in. Geometry is the offscreen render
    /// +8 px (same tiled-window rule as the update): title
    /// baseline 40+8, block header baseline 108+8, grid from
    /// LIST_Y0 120+8 (16 rows x CELL_H 32), status baseline
    /// 684+8, footer baseline 700+8. The selected cell is cell 0
    /// (Basic Latin U+0000, never moved — the Down went to the
    /// font list, not the grid).
    fn validate_font_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("font frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("font frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("font frame: title text missing".to_string());
        }
        // Block name ("Basic Latin") + range, at HEADER_Y 108+8.
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("font frame: block header missing".to_string());
        }
        // Glyph grid (rows 2+ hold printable glyphs; row 0 is the
        // field-filled selected cell, row 1 the control chars).
        if self.text_pixels(rgba, 24, 128, 1256, 640) == 0 {
            return Err("font frame: glyph grid missing".to_string());
        }
        // Selected cell (row 0) is field-filled across the whole
        // row (1232x32 = 39,424 px) with the 4 px accent tick at
        // its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 128, 1256, 160) < 20000 {
            return Err("font frame: selected cell fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 128, 28, 160) < 50 {
            return Err("font frame: selected cell accent tick missing".to_string());
        }
        // Status line ("U+0000" + the NUL char, which draws
        // nothing — the text is still there).
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("font frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("font frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Font client echo count (FONT-KEY-RECEIVED lines).
    fn font_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("FONT-KEY-RECEIVED"))
            .count()
    }

    /// True when the last FONT-STATE line shows selection 1
    /// (DejaVuSans) back in the charmap view — the first `v`
    /// switched to the list, the Down moved the selection there,
    /// the second `v` switched back (the frame alone cannot prove
    /// any of it; the list selection is proven only by this
    /// line, since the frame shows the charmap).
    fn font_state_charmap(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("FONT-STATE "))
            .map(|l| {
                l.contains("selected=1")
                    && l.contains("selected_name=\"DejaVuSans\"")
                    && l.contains("view=charmap")
            })
            .unwrap_or(false)
    }

    /// Validate the composited screenshots frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (row 1: 152..176),
    /// status baseline 684+8, footer baseline 700+8. The fixture
    /// has 3 shots (newest first), so row 1 is shot-800x600.png.
    fn validate_shot_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("shot frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("shot frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("shot frame: title text missing".to_string());
        }
        // Info line, right-aligned ("3 screenshots").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("shot frame: info line missing".to_string());
        }
        // Column header ("NAME SIZE MODIFIED DIMS").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("shot frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("shot frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("shot frame: selected row accent tick missing".to_string());
        }
        // Status line names the Capture stub ("Capture: not yet
        // implemented ...").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("shot frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("shot frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Screenshots client echo count (SHOT-KEY-RECEIVED lines).
    fn shot_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("SHOT-KEY-RECEIVED"))
            .count()
    }

    /// True when the last SHOT-STATE line shows 3 shots with
    /// selection 1 and the Capture stub's status — the Down moved
    /// the selection and the `c` pressed the stub (the frame
    /// alone cannot prove either).
    fn shot_state_captured(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("SHOT-STATE "))
            .map(|l| {
                l.contains("selected=1")
                    && l.contains("count=3")
                    && l.contains("not yet implemented")
            })
            .unwrap_or(false)
    }

    /// Validate the composited media-player frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (row 1: 152..176),
    /// status baseline 684+8, footer baseline 700+8. The fixture
    /// has 4 files (sorted by name), so row 1 is b-song.wav.
    fn validate_media_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("media frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("media frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("media frame: title text missing".to_string());
        }
        // Info line, right-aligned ("4 media files").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("media frame: info line missing".to_string());
        }
        // Column header ("NAME FORMAT DURATION RATE").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("media frame: column header missing".to_string());
        }
        // Selected row 1 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge.
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 152, 1256, 176) < 20000 {
            return Err("media frame: selected row fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 152, 28, 176) < 50 {
            return Err("media frame: selected row accent tick missing".to_string());
        }
        // Status line names the Play stub ("Play \"b-song.wav\":
        // not yet implemented ...").
        if self.text_pixels(rgba, 24, 676, 1256, 696) == 0 {
            return Err("media frame: status line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("media frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Media client echo count (MEDIA-KEY-RECEIVED lines).
    fn media_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("MEDIA-KEY-RECEIVED"))
            .count()
    }

    /// True when the last MEDIA-STATE line shows 4 files with
    /// selection 1 (b-song.wav) and the Play stub's status — the
    /// Down moved the selection and the `p` pressed the stub (the
    /// frame alone cannot prove either).
    fn media_state_played(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("MEDIA-STATE "))
            .map(|l| {
                l.contains("selected=1")
                    && l.contains("selected_name=\"b-song.wav\"")
                    && l.contains("count=4")
                    && l.contains("not yet implemented")
            })
            .unwrap_or(false)
    }

    /// Validate the composited PDF-viewer frame. Geometry is the
    /// offscreen render +8 px (same tiled-window rule as the
    /// update): title baseline 40+8, info baseline 76+8, header
    /// baseline 108+8, rows from LIST_Y0 120+8 (line 7:
    /// 296..320), footer baseline 700+8. The fixture extracts 8
    /// lines, so End selects line 7. There is no status line:
    /// the PDF viewer draws none (its STATE status is the info
    /// line) — the state proof is the PDF-STATE line, not
    /// pixels, so no status check here.
    fn validate_pdf_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("pdf frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("pdf frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("pdf frame: title text missing".to_string());
        }
        // Info line, right-aligned ("2 pages · 8 text lines · 1
        // compressed streams — text not extracted").
        if self.text_pixels(rgba, 600, 68, 1256, 92) == 0 {
            return Err("pdf frame: info line missing".to_string());
        }
        // Column header ("TEXT").
        if self.text_pixels(rgba, 24, 96, 600, 116) == 0 {
            return Err("pdf frame: column header missing".to_string());
        }
        // Extracted-line rows (8 lines, rows 0..7).
        if self.text_pixels(rgba, 24, 128, 1256, 320) == 0 {
            return Err("pdf frame: text rows missing".to_string());
        }
        // Selected line 7 is field-filled (1232x24 = 29,568 px)
        // with the 4 px accent tick at its left edge (y0 =
        // LIST_Y0 120 + 7 * ROW_H 24 = 288, +8 = 296).
        let field = [0x10, 0x10, 0x10, 0xff];
        if self.count_colour(rgba, field, 24, 296, 1256, 320) < 20000 {
            return Err("pdf frame: selected line fill missing".to_string());
        }
        if self.count_colour(rgba, COLOR_EMBER, 24, 296, 28, 320) < 50 {
            return Err("pdf frame: selected line accent tick missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("pdf frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// PDF client echo count (PDF-KEY-RECEIVED lines).
    fn pdf_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("PDF-KEY-RECEIVED"))
            .count()
    }

    /// True when the last PDF-STATE line shows 2 pages, 8 lines,
    /// selection 7 (the last extracted line) and the info-line
    /// status — the Down moved the selection and the End jumped
    /// to the last line (the frame alone cannot prove either).
    fn pdf_state_end(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("PDF-STATE "))
            .map(|l| {
                l.contains("selected=7")
                    && l.contains("pages=2")
                    && l.contains("lines=8")
                    && l.contains(
                        "status=\"2 pages · 8 text lines · 1 compressed streams — text not extracted\"",
                    )
            })
            .unwrap_or(false)
    }

    /// Install client echo count (INSTALL-KEY-RECEIVED lines).
    fn install_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("INSTALL-KEY-RECEIVED"))
            .count()
    }

    /// True when the last INSTALL-STATE line shows the Summary
    /// step with username "drac" and zero validation errors. The
    /// state line carries no per-value plan fields (no edition /
    /// disk / fs / hostname) — the plan values are proven by
    /// errors=0: the Summary step assembled the real InstallPlan
    /// (Desktop, vda, ext4, hostname dracos) and the engine's
    /// validate() passed on it; the frame proves the seven
    /// summary rows render. The frame alone cannot prove the
    /// step or the username.
    fn install_state_summary_ok(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("INSTALL-STATE "))
            .map(|l| {
                l.contains("step=Summary")
                    && l.contains("username=\"drac\"")
                    && l.contains("errors=0")
            })
            .unwrap_or(false)
    }

    /// True when the last INSTALL-STATE line shows step=Done —
    /// the fake-install hook fed its scripted ProgressEvents
    /// through to Done (no real install ran).
    fn install_state_done(&self) -> bool {
        self.test
            .client_lines
            .iter()
            .rev()
            .find(|l| l.starts_with("INSTALL-STATE "))
            .map(|l| l.contains("step=Done"))
            .unwrap_or(false)
    }

    /// Validate the composited installer Summary frame. Geometry
    /// is the offscreen render +8 px (same tiled-window rule as
    /// the calc): title baseline 40+8, step title baseline 76+8,
    /// summary lines from LIST_Y0 120+8 (seven 32 px rows),
    /// "Ready to install" baseline 382+8, footer baseline 700+8.
    /// The plan values themselves are proven by the INSTALL-STATE
    /// line (errors=0 on the assembled plan), not the frame —
    /// the frame only has to show the rows.
    fn validate_install_summary_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("install summary frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("install summary frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("install summary frame: title text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 60, 700, 86) == 0 {
            return Err("install summary frame: step header missing".to_string());
        }
        // Seven summary rows (edition, disk, layout, filesystem,
        // hostname, user, encryption).
        if self.text_pixels(rgba, 24, 128, 1256, 352) == 0 {
            return Err("install summary frame: summary lines missing".to_string());
        }
        // "Ready to install — press Enter."
        if self.text_pixels(rgba, 24, 368, 700, 392) == 0 {
            return Err("install summary frame: ready line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("install summary frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Validate the composited live-desktop frame (Phase 14 M3):
    /// the ember bar (compositor chrome) plus a non-trivial amount
    /// of non-background content — the desk panel/launcher and the
    /// installer window must actually have painted. The exact
    /// pixels are the desk/installer tests' job (`--desk-test`,
    /// `--install-test`); this gate is "a desktop is up", not "the
    /// desktop is pixel-perfect".
    fn validate_live_desktop_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("live desktop: ember bar pixel wrong".to_string());
        }
        // The installer window's own bar, at the top of its tiled
        // rectangle below the desk panel (Phase 14 M3, guest run
        // 2: the bar was hidden under the panel until the live
        // work area moved below it).
        let (ix, iy) = (self.width / 2, DESK_PANEL_HEIGHT as u32 + 4);
        if pixel_at(rgba, self.width, ix, iy) != COLOR_EMBER {
            return Err("live desktop: installer ember bar pixel wrong".to_string());
        }
        let mut content_px = 0usize;
        for px in rgba.chunks_exact(4) {
            if px != COLOR_BACKGROUND {
                content_px += 1;
            }
        }
        let total = (self.width as usize) * (self.height as usize);
        if content_px * 1000 < total {
            return Err(format!(
                "live desktop: frame is nearly blank ({content_px}/{total} non-background pixels)"
            ));
        }
        Ok(())
    }

    /// Validate the composited installer Done frame. Geometry is
    /// the offscreen render +8 px: the completion line sits at
    /// LIST_Y0 120+8 with baseline 142+8; footer baseline 700+8.
    fn validate_install_done_frame(&self, rgba: &[u8]) -> Result<(), String> {
        let (bx, by) = (self.width / 2, 4);
        if pixel_at(rgba, self.width, bx, by) != COLOR_EMBER {
            return Err("install done frame: ember bar pixel wrong".to_string());
        }
        // The window's own bar, at the top of the tiled window.
        if pixel_at(rgba, self.width, 640, 12) != COLOR_EMBER {
            return Err("install done frame: window ember bar pixel wrong".to_string());
        }
        if self.text_pixels(rgba, 24, 28, 400, 52) == 0 {
            return Err("install done frame: title text missing".to_string());
        }
        if self.text_pixels(rgba, 24, 60, 700, 86) == 0 {
            return Err("install done frame: step header missing".to_string());
        }
        // "dracOS is installed. Remove the install media and reboot."
        if self.text_pixels(rgba, 24, 128, 1256, 172) == 0 {
            return Err("install done frame: completion line missing".to_string());
        }
        if self.text_pixels(rgba, 24, 692, 900, 712) == 0 {
            return Err("install done frame: footer line missing".to_string());
        }
        Ok(())
    }

    /// Test-client (xdg) echo counts, excluding the lock client's own
    /// lines: "LOCK-KEY-RECEIVED" contains "KEY-RECEIVED" as a
    /// substring, so a bare contains() would count lock echoes as
    /// session echoes and the grab proof would be vacuous.
    fn test_client_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("KEY-RECEIVED") && !l.contains("LOCK-KEY-RECEIVED"))
            .count()
    }

    fn test_client_ptr_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("POINTER-MOTION"))
            .count()
    }

    fn lock_key_count(&self) -> usize {
        self.test
            .client_lines
            .iter()
            .filter(|l| l.contains("LOCK-KEY-RECEIVED"))
            .count()
    }

    pub(crate) fn fail(&mut self, reason: String) {
        eprintln!("SESSION-TEST-FAIL: {reason}");
        self.test.phase = TestPhase::Done;
        self.test.outcome = Some(TestOutcome::Failed(reason));
        self.test.done = true;
    }

    fn phase_timeout(&self, secs: u64) -> bool {
        self.test.phase_started.elapsed() > Duration::from_secs(secs)
    }

    /// One step of the session-test state machine (called every 100 ms by
    /// the calloop timer). `drm` is `Some` for the DRM session test: both
    /// frames are then rendered through the DrmCompositor and queued for
    /// scanout, and the test waits for the page-flip event (WaitFlip)
    /// before proceeding.
    fn tick(&mut self, mut drm: Option<&mut DrmBackend>) {
        // LiveDesktop only: SIGTERM/SIGINT ends the run cleanly
        // from any phase (including before READY) — the run loop
        // reaps both children and the process exits 0.
        if self.test.mode == TestMode::LiveDesktop && live_shutdown_requested() && !self.test.done {
            println!("LIVE-DESKTOP-SHUTDOWN (signal)");
            self.test.phase = TestPhase::Done;
            self.test.outcome = Some(TestOutcome::Ok);
            self.test.done = true;
            return;
        }
        let lines = {
            let mut guard = self.test.lines.lock().unwrap();
            std::mem::take(&mut *guard)
        };
        self.test.client_lines.extend(lines);
        self.space.refresh();

        match self.test.phase {
            TestPhase::WaitMap => {
                if self.space.elements().count() == TEST_WINDOW_COUNT {
                    println!("SESSION-TEST: {TEST_WINDOW_COUNT} windows mapped");
                    self.test.phase = TestPhase::WaitLayout;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for {TEST_WINDOW_COUNT} mapped windows (have {})",
                        self.space.elements().count()
                    ));
                }
            }
            TestPhase::WaitLayout => {
                if self.layout_matches() {
                    println!("SESSION-TEST: layout matches (2 tiled + 1 floating)");
                    self.test.phase = TestPhase::Input;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for windows to settle at layout sizes".to_string());
                }
            }
            TestPhase::Input => {
                self.send_synthetic_input();
                self.test.phase = TestPhase::WaitInputEcho;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitInputEcho => {
                let key = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("KEY-RECEIVED"));
                let ptr = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("POINTER-MOTION"));
                if key && ptr {
                    println!("SESSION-TEST: input echo received (key + pointer)");
                    self.test.phase = TestPhase::RenderFirst;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(5) {
                    self.fail(format!(
                        "timeout waiting for input echo (key={key} pointer={ptr})"
                    ));
                }
            }
            TestPhase::RenderFirst => {
                // Desk mode renders twice: the first launcher frame
                // to frame1_png, the launcher-again frame (after the
                // side-panel rounds) to desk_after_png.
                let frame_path = if self.test.mode == TestMode::Desk && self.test.desk_side_done {
                    self.test.desk_after_png
                } else {
                    self.test.frame1_png
                };
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, frame_path),
                    None => self.render_and_save(frame_path),
                };
                match rendered {
                    Ok(rgba) => {
                        let valid = match self.test.mode {
                            TestMode::Session | TestMode::Lock => self.validate_frame1(&rgba),
                            TestMode::Greeter => self.validate_greeter_frame(&rgba),
                            TestMode::Desk => self.validate_desk_frame(&rgba),
                            // Fm never enters RenderFirst (its own
                            // render phases validate); the arm exists
                            // so the match stays exhaustive.
                            TestMode::Fm => self.validate_fm_frame(&rgba),
                            // Term never enters RenderFirst either
                            // (its own RenderTermFrame validates);
                            // same rule as Fm.
                            TestMode::Term => self.validate_term_frame(&rgba),
                            // Store never enters RenderFirst either
                            // (its own RenderStoreFrame validates);
                            // same rule as Fm.
                            TestMode::Store => self.validate_store_frame(&rgba),
                            // Calc never enters RenderFirst either
                            // (its own RenderCalcFrame validates);
                            // same rule as Fm.
                            TestMode::Calc => self.validate_calc_frame(&rgba),
                            // Edit never enters RenderFirst either
                            // (its own RenderEditFrame validates);
                            // same rule as Fm.
                            TestMode::Edit => self.validate_edit_frame(&rgba),
                            // Image never enters RenderFirst either
                            // (its own RenderImageFrame validates);
                            // same rule as Fm.
                            TestMode::Image => self.validate_image_frame(&rgba),
                            // Archive never enters RenderFirst either
                            // (its own RenderArchiveFrame validates);
                            // same rule as Fm.
                            TestMode::Archive => self.validate_archive_frame(&rgba),
                            // Task never enters RenderFirst either
                            // (its own RenderTaskFrame validates);
                            // same rule as Fm.
                            TestMode::Task => self.validate_task_frame(&rgba),
                            // Log never enters RenderFirst either
                            // (its own RenderLogFrame validates);
                            // same rule as Fm.
                            TestMode::Log => self.validate_log_frame(&rgba),
                            // Disk never enters RenderFirst either
                            // (its own RenderDiskFrame validates);
                            // same rule as Fm.
                            TestMode::Disk => self.validate_disk_frame(&rgba),
                            // Update never enters RenderFirst either
                            // (its own RenderUpdateFrame validates);
                            // same rule as Fm.
                            TestMode::Update => self.validate_update_frame(&rgba),
                            // Backup never enters RenderFirst either
                            // (its own RenderBackupFrame validates);
                            // same rule as Fm.
                            TestMode::Backup => self.validate_backup_frame(&rgba),
                            // Keychain never enters RenderFirst either
                            // (its own RenderKeychainFrame validates);
                            // same rule as Fm.
                            TestMode::Keychain => self.validate_keychain_frame(&rgba),
                            // Net never enters RenderFirst either
                            // (its own RenderNetFrame validates);
                            // same rule as Fm.
                            TestMode::Net => self.validate_net_frame(&rgba),
                            // Cal never enters RenderFirst either
                            // (its own RenderCalFrame validates);
                            // same rule as Fm.
                            TestMode::Cal => self.validate_cal_frame(&rgba),
                            // Contacts never enters RenderFirst either
                            // (its own RenderContactsFrame validates);
                            // same rule as Fm.
                            TestMode::Contacts => self.validate_contacts_frame(&rgba),
                            // Clip never enters RenderFirst either
                            // (its own RenderClipFrame validates);
                            // same rule as Fm.
                            TestMode::Clip => self.validate_clip_frame(&rgba),
                            // Font never enters RenderFirst either
                            // (its own RenderFontFrame validates);
                            // same rule as Fm.
                            TestMode::Font => self.validate_font_frame(&rgba),
                            // Shot never enters RenderFirst either
                            // (its own RenderShotFrame validates);
                            // same rule as Fm.
                            TestMode::Shot => self.validate_shot_frame(&rgba),
                            // Media never enters RenderFirst either
                            // (its own RenderMediaFrame validates);
                            // same rule as Fm.
                            TestMode::Media => self.validate_media_frame(&rgba),
                            // Pdf never enters RenderFirst either
                            // (its own RenderPdfFrame validates);
                            // same rule as Fm.
                            TestMode::Pdf => self.validate_pdf_frame(&rgba),
                            // Install never enters RenderFirst either
                            // (its own RenderInstallSummaryFrame /
                            // RenderInstallDoneFrame validate);
                            // same rule as Fm.
                            TestMode::Install => self.validate_install_summary_frame(&rgba),
                            // LiveDesktop enters RenderFirst once,
                            // after both clients mapped + settled.
                            TestMode::LiveDesktop => self.validate_live_desktop_frame(&rgba),
                        };
                        match valid {
                            Ok(()) => {
                                println!("SESSION-TEST: frame 1 validated ({frame_path})");
                                match self.test.mode {
                                    TestMode::Session => {
                                        self.close_float_window();
                                        if drm.is_some() {
                                            // The frame is queued for scanout; prove
                                            // the flip landed before trusting it.
                                            self.test.phase = TestPhase::WaitFlip;
                                            self.test.after_flip = TestPhase::WaitUnmap;
                                        } else {
                                            self.test.phase = TestPhase::WaitUnmap;
                                        }
                                    }
                                    TestMode::Greeter => {
                                        self.test.phase = TestPhase::SendEnter;
                                    }
                                    TestMode::Desk => {
                                        // First render: open the side
                                        // panels next. Second render
                                        // (after both rounds): the
                                        // launcher frame validating
                                        // again IS the focus-restoration
                                        // proof — Enter must reach the
                                        // launcher from here.
                                        if self.test.desk_side_done {
                                            self.test.phase = TestPhase::SendDeskEnter;
                                        } else {
                                            self.test.phase = TestPhase::SendSideKey;
                                        }
                                    }
                                    TestMode::Lock => {
                                        // Session proven (3 windows, input
                                        // echo, frame 1); now lock it.
                                        self.test.phase = TestPhase::SpawnLock;
                                    }
                                    TestMode::Fm => {
                                        // Unreachable: Fm never enters
                                        // RenderFirst (its own render
                                        // phases validate). Fail loudly
                                        // if the state machine ever
                                        // routes it here.
                                        self.fail(
                                            "fm mode reached RenderFirst (unreachable)".to_string(),
                                        );
                                    }
                                    TestMode::Term => {
                                        // Unreachable: Term never enters
                                        // RenderFirst (its own
                                        // RenderTermFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "term mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Store => {
                                        // Unreachable: Store never enters
                                        // RenderFirst (its own
                                        // RenderStoreFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "store mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Calc => {
                                        // Unreachable: Calc never enters
                                        // RenderFirst (its own
                                        // RenderCalcFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "calc mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Edit => {
                                        // Unreachable: Edit never enters
                                        // RenderFirst (its own
                                        // RenderEditFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "edit mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Image => {
                                        // Unreachable: Image never enters
                                        // RenderFirst (its own
                                        // RenderImageFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "image mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Archive => {
                                        // Unreachable: Archive never enters
                                        // RenderFirst (its own
                                        // RenderArchiveFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "archive mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Task => {
                                        // Unreachable: Task never enters
                                        // RenderFirst (its own
                                        // RenderTaskFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "task mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Log => {
                                        // Unreachable: Log never enters
                                        // RenderFirst (its own
                                        // RenderLogFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "log mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Disk => {
                                        // Unreachable: Disk never enters
                                        // RenderFirst (its own
                                        // RenderDiskFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "disk mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Update => {
                                        // Unreachable: Update never enters
                                        // RenderFirst (its own
                                        // RenderUpdateFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "update mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Backup => {
                                        // Unreachable: Backup never enters
                                        // RenderFirst (its own
                                        // RenderBackupFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "backup mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Keychain => {
                                        // Unreachable: Keychain never enters
                                        // RenderFirst (its own
                                        // RenderKeychainFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "keychain mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Net => {
                                        // Unreachable: Net never enters
                                        // RenderFirst (its own
                                        // RenderNetFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "net mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Cal => {
                                        // Unreachable: Cal never enters
                                        // RenderFirst (its own
                                        // RenderCalFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "cal mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Contacts => {
                                        // Unreachable: Contacts never enters
                                        // RenderFirst (its own
                                        // RenderContactsFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "contacts mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Clip => {
                                        // Unreachable: Clip never enters
                                        // RenderFirst (its own
                                        // RenderClipFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "clip mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Font => {
                                        // Unreachable: Font never enters
                                        // RenderFirst (its own
                                        // RenderFontFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "font mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Shot => {
                                        // Unreachable: Shot never enters
                                        // RenderFirst (its own
                                        // RenderShotFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "shot mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Media => {
                                        // Unreachable: Media never enters
                                        // RenderFirst (its own
                                        // RenderMediaFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "media mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Pdf => {
                                        // Unreachable: Pdf never enters
                                        // RenderFirst (its own
                                        // RenderPdfFrame validates).
                                        // Same rule as Fm.
                                        self.fail(
                                            "pdf mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::Install => {
                                        // Unreachable: Install never enters
                                        // RenderFirst (its own
                                        // RenderInstallSummaryFrame /
                                        // RenderInstallDoneFrame validate).
                                        // Same rule as Fm.
                                        self.fail(
                                            "install mode reached RenderFirst (unreachable)"
                                                .to_string(),
                                        );
                                    }
                                    TestMode::LiveDesktop => {
                                        if drm.is_some() {
                                            // The frame is queued for
                                            // scanout; prove the flip
                                            // landed before declaring
                                            // the desktop ready.
                                            self.test.phase = TestPhase::WaitFlip;
                                            self.test.after_flip = TestPhase::LiveRunning;
                                        } else {
                                            // No DRM backend (never the
                                            // live-media path): no flip
                                            // to wait for — the
                                            // composited frame is the
                                            // proof.
                                            println!("LIVE-DESKTOP-READY");
                                            self.test.live_last_frame = Instant::now();
                                            self.test.phase = TestPhase::LiveRunning;
                                        }
                                    }
                                }
                                self.test.phase_started = Instant::now();
                            }
                            Err(e) => self.fail(format!("frame 1 validation: {e}")),
                        }
                    }
                    Err(e) => self.fail(format!("frame 1 render: {e}")),
                }
            }
            TestPhase::WaitFlip => {
                let err = drm.as_ref().and_then(|d| d.error.clone());
                let flipped = drm.as_ref().map(|d| d.flip_received).unwrap_or(false);
                if let Some(e) = err {
                    self.fail(format!("DRM error while waiting for flip: {e}"));
                } else if flipped {
                    println!("SESSION-TEST: page flip confirmed");
                    if let Some(d) = drm.as_mut() {
                        d.flip_received = false;
                    }
                    self.test.phase = self.test.after_flip;
                    self.test.phase_started = Instant::now();
                    if self.test.phase == TestPhase::LiveRunning {
                        // Both clients mapped AND the first frame
                        // flipped to scanout: the desktop is live.
                        println!("LIVE-DESKTOP-READY");
                        self.test.live_last_frame = Instant::now();
                    }
                    if self.test.phase == TestPhase::Done {
                        self.test.outcome = Some(TestOutcome::Ok);
                        self.test.done = true;
                    }
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for DRM page flip".to_string());
                }
            }
            TestPhase::WaitUnmap => {
                if self.space.elements().count() == TEST_WINDOW_COUNT - 1 {
                    println!("SESSION-TEST: float window unmapped (2 windows left)");
                    self.layout_windows();
                    self.test.phase = TestPhase::WaitRelayout;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(5) {
                    self.fail(format!(
                        "timeout waiting for float unmap (have {} windows)",
                        self.space.elements().count()
                    ));
                }
            }
            TestPhase::WaitRelayout => {
                if self.layout_matches() {
                    self.test.phase = TestPhase::RenderSecond;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(5) {
                    self.fail("timeout waiting for re-layout after unmap".to_string());
                }
            }
            TestPhase::RenderSecond => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.frame2_png),
                    None => self.render_and_save(self.test.frame2_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_frame2(&rgba) {
                        Ok(()) => {
                            println!("SESSION-TEST: frame 2 validated (float gone, tiles remain)");
                            if drm.is_some() {
                                self.test.phase = TestPhase::WaitFlip;
                                self.test.after_flip = TestPhase::Done;
                                self.test.phase_started = Instant::now();
                            } else {
                                self.test.phase = TestPhase::Done;
                                self.test.outcome = Some(TestOutcome::Ok);
                                self.test.done = true;
                            }
                        }
                        Err(e) => self.fail(format!("frame 2 validation: {e}")),
                    },
                    Err(e) => self.fail(format!("frame 2 render: {e}")),
                }
            }
            TestPhase::WaitLayerMap => {
                if !self.layer_mapped.is_empty() {
                    println!("SESSION-TEST: greeter layer surface mapped");
                    self.test.phase = TestPhase::TypePassword;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail("timeout waiting for greeter layer surface".to_string());
                }
            }
            TestPhase::TypePassword => {
                if self.test.greeter_key_index < self.test.greeter_keys.len() {
                    let evdev = self.test.greeter_keys[self.test.greeter_key_index];
                    self.send_key_evdev(evdev);
                    self.test.greeter_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: password typed ({} keys)",
                        self.test.greeter_keys.len()
                    );
                    self.test.phase = TestPhase::WaitKeyEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitKeyEcho => {
                // Count echoes, don't match a single key: the greeter
                // repaints (full fontdue re-rasterize) per keystroke,
                // ~500 ms/key on this VM, so it lags the 100 ms tick by
                // seconds — matching one early 'e' moved the test on
                // while the client still had keys queued (proven by
                // test run 3, which failed WaitAuth with the client at
                // key 25 of 28). Wait until every sent key echoed.
                let echoed = self
                    .test
                    .client_lines
                    .iter()
                    .filter(|l| l.contains("GREETER-KEY-RECEIVED"))
                    .count();
                if echoed >= self.test.greeter_keys.len() {
                    println!(
                        "SESSION-TEST: greeter echoed all {} keys (layer commits so far: {})",
                        self.test.greeter_keys.len(),
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::WaitSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for greeter key echo (got {echoed}/{})",
                        self.test.greeter_keys.len()
                    ));
                }
            }
            TestPhase::WaitSettle => {
                // 3 s for the client's last paints to flush + the
                // compositor to dispatch their commits; the render
                // must see the final buffer, not an early paint.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!(
                        "SESSION-TEST: settled (layer commits: {})",
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::RenderFirst;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::SendEnter => {
                self.send_key_evdev(KEY_ENTER_EVDEV);
                println!("SESSION-TEST: Enter sent to greeter");
                self.test.phase = TestPhase::WaitAuth;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitAuth => {
                if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("GREETER-AUTH-OK"))
                {
                    println!("SESSION-TEST: greeter authenticated");
                    // Step 3: the greeter writes the session request
                    // before it exits — verify the file, not just the
                    // auth line.
                    self.test.phase = TestPhase::WaitHandoff;
                    self.test.phase_started = Instant::now();
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("GREETER-AUTH-FAIL"))
                {
                    self.fail("greeter reported auth failure".to_string());
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("GREETER-HANDOFF-FAIL"))
                {
                    self.fail("greeter could not write the session request".to_string());
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for greeter auth result".to_string());
                }
            }
            TestPhase::WaitHandoff => {
                let Some(dir) = self.test.handoff_dir.clone() else {
                    self.fail("greeter test has no handoff directory configured".to_string());
                    return;
                };
                let path = dir.join("session-request");
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        // The request is the wire format dracinit's
                        // reader validates (magic + user + pid + time);
                        // the full validation (owner, mode, freshness,
                        // loginable user) is covered by dracinit's
                        // session unit tests — here the compositor
                        // proves the greeter wrote a well-formed
                        // request for the authenticated user.
                        let mut lines = text.lines();
                        let magic_ok = lines.next() == Some("dracos-session-request 1");
                        let user_ok = text.lines().any(|l| l == "user=alice");
                        let mode_ok = std::fs::metadata(&path)
                            .map(|m| {
                                use std::os::unix::fs::PermissionsExt;
                                m.permissions().mode() & 0o777 == 0o600
                            })
                            .unwrap_or(false);
                        if magic_ok && user_ok && mode_ok {
                            println!(
                                "SESSION-TEST: session request verified ({})",
                                path.display()
                            );
                            self.test.phase = TestPhase::Done;
                            self.test.outcome = Some(TestOutcome::Ok);
                            self.test.done = true;
                        } else {
                            self.fail(format!(
                                "session request malformed (magic={magic_ok} user={user_ok} mode0600={mode_ok}): {text:?}"
                            ));
                        }
                    }
                    Err(_) => {
                        if self.phase_timeout(10) {
                            self.fail(format!(
                                "timeout waiting for session request at {}",
                                path.display()
                            ));
                        }
                    }
                }
            }
            TestPhase::WaitDeskMap => {
                if self.layer_mapped.len() == 2 {
                    println!("SESSION-TEST: desk layer surfaces mapped (panel + launcher)");
                    self.test.phase = TestPhase::TypeQuery;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for desk layer surfaces (mapped={})",
                        self.layer_mapped.len()
                    ));
                }
            }
            TestPhase::TypeQuery => {
                if self.test.desk_key_index < self.test.desk_keys.len() {
                    let evdev = self.test.desk_keys[self.test.desk_key_index];
                    self.send_key_evdev(evdev);
                    self.test.desk_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: query typed ({} keys)",
                        self.test.desk_keys.len()
                    );
                    self.test.phase = TestPhase::WaitDeskEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitDeskEcho => {
                // Same lag rule as the greeter: the desk client
                // repaints (full fontdue re-rasterize) per keystroke,
                // so wait until every sent key echoed.
                let echoed = self
                    .test
                    .client_lines
                    .iter()
                    .filter(|l| l.contains("DESK-KEY-RECEIVED"))
                    .count();
                if echoed >= self.test.desk_keys.len() {
                    println!(
                        "SESSION-TEST: desk echoed all {} keys (layer commits so far: {})",
                        self.test.desk_keys.len(),
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::WaitSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for desk key echo (got {echoed}/{})",
                        self.test.desk_keys.len()
                    ));
                }
            }
            TestPhase::SendDeskEnter => {
                self.send_key_evdev(KEY_ENTER_EVDEV);
                println!("SESSION-TEST: Enter sent to desk launcher");
                self.test.phase = TestPhase::WaitDeskLaunch;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitDeskLaunch => {
                let launched = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("DESK-LAUNCH name=Marker"));
                if launched {
                    // The launch line alone proves the shell chose the
                    // app; the marker file proves the app actually
                    // ran (fork + exec, not a printed claim).
                    let Some(marker) = self.test.desk_marker.clone() else {
                        self.fail("desk test has no marker file configured".to_string());
                        return;
                    };
                    if marker.exists() {
                        println!(
                            "SESSION-TEST: desk launched Marker, marker file exists ({})",
                            marker.display()
                        );
                        self.test.phase = TestPhase::Done;
                        self.test.outcome = Some(TestOutcome::Ok);
                        self.test.done = true;
                    } else if self.phase_timeout(10) {
                        self.fail(format!(
                            "desk launched Marker but the marker file never appeared at {}",
                            marker.display()
                        ));
                    }
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("DESK-LAUNCH-FAIL"))
                {
                    self.fail("desk client reported a launch failure".to_string());
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("DESK-NO-MATCH"))
                {
                    self.fail("desk client found no app for the query".to_string());
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for desk launch".to_string());
                }
            }
            TestPhase::SendSideKey => {
                // Round 0: F2 opens notifications. Round 1: F3 opens
                // quick settings. The key goes to the launcher (it
                // holds Exclusive focus); the side surface takes
                // focus on map.
                let (evdev, name) = if self.test.side_round == 0 {
                    (KEY_F2_EVDEV, "notifications")
                } else {
                    (KEY_F3_EVDEV, "quicksettings")
                };
                self.send_key_evdev(evdev);
                println!(
                    "SESSION-TEST: side key sent (round {}: {name})",
                    self.test.side_round
                );
                self.test.phase = TestPhase::WaitSideMap;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitSideMap => {
                if self.layer_mapped.len() == 3 {
                    println!("SESSION-TEST: side panel mapped (3 surfaces)");
                    self.test.phase = TestPhase::WaitSideSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for side panel map (mapped={})",
                        self.layer_mapped.len()
                    ));
                }
            }
            TestPhase::WaitSideSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the launcher, not the panel.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!(
                        "SESSION-TEST: side settled (layer commits: {})",
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::RenderSideFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderSideFrame => {
                let (path, name) = if self.test.side_round == 0 {
                    (self.test.side_notif_png, "notifications")
                } else {
                    (self.test.side_qs_png, "quicksettings")
                };
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, path),
                    None => self.render_and_save(path),
                };
                match rendered {
                    Ok(rgba) => {
                        let valid = if self.test.side_round == 0 {
                            self.validate_side_notif_frame(&rgba)
                        } else {
                            self.validate_side_qs_frame(&rgba)
                        };
                        match valid {
                            Ok(()) => {
                                println!("SESSION-TEST: side frame validated ({name})");
                                self.test.phase = TestPhase::SendSideEscape;
                                self.test.phase_started = Instant::now();
                            }
                            Err(e) => self.fail(format!("side frame validation ({name}): {e}")),
                        }
                    }
                    Err(e) => self.fail(format!("side frame render: {e}")),
                }
            }
            TestPhase::SendSideEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to side panel");
                self.test.phase = TestPhase::WaitSideUnmap;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitSideUnmap => {
                if self.layer_mapped.len() == 2 {
                    println!("SESSION-TEST: side panel unmapped (2 surfaces)");
                    if self.test.side_round == 0 {
                        self.test.side_round = 1;
                        self.test.phase = TestPhase::SendSideKey;
                    } else {
                        // Both rounds done: settle, then re-render
                        // the launcher frame (RenderFirst, second
                        // pass) — the focus-restoration proof.
                        self.test.desk_side_done = true;
                        self.test.phase = TestPhase::WaitSettle;
                    }
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(10) {
                    self.fail(format!(
                        "timeout waiting for side panel unmap (mapped={})",
                        self.layer_mapped.len()
                    ));
                }
            }
            TestPhase::WaitFmMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (mere existence
                // is not a layout: the first paint is the 1280x720
                // default, the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: fm window mapped at layout size");
                    self.test.phase = TestPhase::FmKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for fm window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::FmKeys => {
                if self.test.fm_key_index < self.test.fm_keys.len() {
                    let evdev = self.test.fm_keys[self.test.fm_key_index];
                    self.send_key_evdev(evdev);
                    self.test.fm_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: fm keys sent ({} keys)",
                        self.test.fm_keys.len()
                    );
                    self.test.phase = TestPhase::WaitFmEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitFmEcho => {
                // All 3 keys echoed AND the path line proves the
                // client entered docs (the frame alone cannot prove
                // the path).
                let echoed = self.fm_key_count();
                let docs_path = self
                    .fm_last_path()
                    .map(|p| p.ends_with("/docs"))
                    .unwrap_or(false);
                if echoed >= self.test.fm_keys.len() && docs_path {
                    println!(
                        "SESSION-TEST: fm echoed all {} keys, path is docs",
                        self.test.fm_keys.len()
                    );
                    self.test.phase = TestPhase::WaitFmSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for fm echo (echoed={}/{} docs_path={docs_path})",
                        echoed,
                        self.test.fm_keys.len()
                    ));
                }
            }
            TestPhase::WaitFmSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the root, not docs.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: fm docs settled");
                    self.test.phase = TestPhase::RenderFmDocsFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderFmDocsFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.fm_frame_docs_png),
                    None => self.render_and_save(self.test.fm_frame_docs_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_fm_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: fm docs frame validated ({})",
                                self.test.fm_frame_docs_png
                            );
                            self.test.phase = TestPhase::SendFmParent;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("fm docs frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("fm docs frame render: {e}")),
                }
            }
            TestPhase::SendFmParent => {
                // Baseline HERE, before the key is sent: the count
                // must grow by exactly one when BackSpace echoes.
                self.test.fm_key_baseline = self.fm_key_count();
                self.send_key_evdev(KEY_BACKSPACE_EVDEV);
                println!("SESSION-TEST: BackSpace sent to fm window");
                self.test.phase = TestPhase::WaitFmParentEcho;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitFmParentEcho => {
                // The BackSpace echo + a path line back at the
                // fixture root.
                let echoed = self.fm_key_count() - self.test.fm_key_baseline;
                let Some(root) = self.test.fm_dir.clone() else {
                    self.fail("fm test has no fixture directory configured".to_string());
                    return;
                };
                let back = self
                    .fm_last_path()
                    .map(|p| p == root.to_string_lossy())
                    .unwrap_or(false);
                if echoed >= 1 && back {
                    println!("SESSION-TEST: fm back at fixture root");
                    self.test.phase = TestPhase::WaitFmSettle2;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(15) {
                    self.fail(format!(
                        "timeout waiting for fm parent echo (echoed={echoed} back={back})"
                    ));
                }
            }
            TestPhase::WaitFmSettle2 => {
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: fm root settled");
                    self.test.phase = TestPhase::RenderFmRootFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderFmRootFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.fm_frame_root_png),
                    None => self.render_and_save(self.test.fm_frame_root_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_fm_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: fm root frame validated ({})",
                                self.test.fm_frame_root_png
                            );
                            self.test.phase = TestPhase::SendFmEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("fm root frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("fm root frame render: {e}")),
                }
            }
            TestPhase::SendFmEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to fm window");
                self.test.phase = TestPhase::WaitFmClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitFmClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("FM-CLOSED"));
                if closed {
                    println!("SESSION-TEST: fm window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for fm window close".to_string());
                }
            }
            TestPhase::WaitTermMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (mere existence
                // is not a layout: the first paint is the 1280x720
                // default, the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: term window mapped at layout size");
                    self.test.phase = TestPhase::TypeEcho;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for term window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeEcho => {
                if self.test.term_key_index < self.test.term_keys.len() {
                    let evdev = self.test.term_keys[self.test.term_key_index];
                    self.send_key_evdev(evdev);
                    self.test.term_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: term echo command typed ({} keys)",
                        self.test.term_keys.len()
                    );
                    self.test.phase = TestPhase::WaitTermEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitTermEcho => {
                // All keys echoed AND a TERM-LINE carrying the
                // marker: the shell really received the text and
                // printed it (the frame alone cannot prove that).
                let echoed = self.term_key_count();
                let marked = self.term_has_line("hello-termtest");
                if echoed >= self.test.term_keys.len() && marked {
                    println!(
                        "SESSION-TEST: term echoed all {} keys, marker line seen",
                        self.test.term_keys.len()
                    );
                    self.test.phase = TestPhase::WaitTermSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for term echo (echoed={}/{} marker={marked})",
                        echoed,
                        self.test.term_keys.len()
                    ));
                }
            }
            TestPhase::WaitTermSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the prompt, not the output.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: term frame settled");
                    self.test.phase = TestPhase::RenderTermFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderTermFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.term_frame_png),
                    None => self.render_and_save(self.test.term_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_term_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: term frame validated ({})",
                                self.test.term_frame_png
                            );
                            self.test.phase = TestPhase::TypeExit;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("term frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("term frame render: {e}")),
                }
            }
            TestPhase::TypeExit => {
                if self.test.term_exit_key_index < self.test.term_exit_keys.len() {
                    let evdev = self.test.term_exit_keys[self.test.term_exit_key_index];
                    self.send_key_evdev(evdev);
                    self.test.term_exit_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: term exit typed ({} keys)",
                        self.test.term_exit_keys.len()
                    );
                    self.test.phase = TestPhase::WaitTermExit;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitTermExit => {
                let exited = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("TERM-CHILD-EXIT"));
                if exited {
                    println!("SESSION-TEST: term shell exited");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(15) {
                    self.fail("timeout waiting for term shell exit".to_string());
                }
            }
            TestPhase::WaitStoreMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (mere existence
                // is not a layout: the first paint is the 1280x720
                // default, the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: store window mapped at layout size");
                    self.test.phase = TestPhase::TypeStoreQuery;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for store window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeStoreQuery => {
                if self.test.store_key_index < self.test.store_keys.len() {
                    let evdev = self.test.store_keys[self.test.store_key_index];
                    self.send_key_evdev(evdev);
                    self.test.store_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: store query typed ({} keys)",
                        self.test.store_keys.len()
                    );
                    self.test.phase = TestPhase::WaitStoreEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitStoreEcho => {
                // All keys echoed AND a STORE-ROW naming dracdesk:
                // the search really narrowed the list to one row
                // (the frame alone cannot prove the selection).
                let echoed = self.store_key_count();
                let desk = self
                    .store_last_row()
                    .map(|n| n == "dracdesk")
                    .unwrap_or(false);
                if echoed >= self.test.store_keys.len() && desk {
                    println!(
                        "SESSION-TEST: store echoed all {} keys, row is dracdesk",
                        self.test.store_keys.len()
                    );
                    self.test.phase = TestPhase::WaitStoreSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for store echo (echoed={}/{} desk={desk})",
                        echoed,
                        self.test.store_keys.len()
                    ));
                }
            }
            TestPhase::WaitStoreSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the unfiltered list.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: store frame settled");
                    self.test.phase = TestPhase::RenderStoreFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderStoreFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.store_frame_png),
                    None => self.render_and_save(self.test.store_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_store_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: store frame validated ({})",
                                self.test.store_frame_png
                            );
                            self.test.phase = TestPhase::SendStoreEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("store frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("store frame render: {e}")),
                }
            }
            TestPhase::SendStoreEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to store window (clears query)");
                self.test.phase = TestPhase::WaitStoreQueryClear;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitStoreQueryClear => {
                // The first Escape cleared the query (STORE-ROW with
                // an empty query, 5 rows again) — the window is still
                // open, so a second Escape closes it.
                if self.store_query_cleared() {
                    println!("SESSION-TEST: store query cleared by Escape");
                    self.send_key_evdev(KEY_ESC_EVDEV);
                    println!("SESSION-TEST: Escape sent again to close store window");
                    self.test.phase = TestPhase::WaitStoreClosed;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for store query to clear".to_string());
                }
            }
            TestPhase::WaitStoreClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("STORE-CLOSED"));
                if closed {
                    println!("SESSION-TEST: store window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for store window close".to_string());
                }
            }
            TestPhase::WaitCalcMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (mere existence
                // is not a layout: the first paint is the 1280x720
                // default, the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: calc window mapped at layout size");
                    self.test.phase = TestPhase::TypeCalcKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for calc window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeCalcKeys => {
                if self.test.calc_key_index < self.test.calc_keys.len() {
                    let evdev = self.test.calc_keys[self.test.calc_key_index];
                    self.send_key_evdev(evdev);
                    self.test.calc_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: calc keys typed ({} keys)",
                        self.test.calc_keys.len()
                    );
                    self.test.phase = TestPhase::WaitCalcEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitCalcEcho => {
                // All keys echoed AND the last CALC-STATE reports
                // result 7: the `9-4/2=` evaluation really happened
                // (the frame alone cannot prove the result).
                let echoed = self.calc_key_count();
                let ok = self.calc_result_is_7();
                if echoed >= self.test.calc_keys.len() && ok {
                    println!(
                        "SESSION-TEST: calc echoed all {} keys, result is 7",
                        self.test.calc_keys.len()
                    );
                    self.test.phase = TestPhase::WaitCalcSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for calc echo (echoed={}/{} result7={ok})",
                        echoed,
                        self.test.calc_keys.len()
                    ));
                }
            }
            TestPhase::WaitCalcSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the unevaluated expression.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: calc frame settled");
                    self.test.phase = TestPhase::RenderCalcFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderCalcFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.calc_frame_png),
                    None => self.render_and_save(self.test.calc_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_calc_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: calc frame validated ({})",
                                self.test.calc_frame_png
                            );
                            self.test.phase = TestPhase::SendCalcEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("calc frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("calc frame render: {e}")),
                }
            }
            TestPhase::SendCalcEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to calc window");
                self.test.phase = TestPhase::WaitCalcClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitCalcClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("CALC-CLOSED"));
                if closed {
                    println!("SESSION-TEST: calc window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for calc window close".to_string());
                }
            }
            TestPhase::WaitEditMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc: the first paint is the 1280x720 default,
                // the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: edit window mapped at layout size");
                    self.test.phase = TestPhase::TypeEditKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for edit window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeEditKeys => {
                if self.test.edit_key_index < self.test.edit_keys.len() {
                    let evdev = self.test.edit_keys[self.test.edit_key_index];
                    self.send_key_evdev(evdev);
                    self.test.edit_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: edit keys typed ({} keys)",
                        self.test.edit_keys.len()
                    );
                    self.test.phase = TestPhase::SendEditCtrlDown;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::SendEditCtrlDown => {
                // Hold Control for the Ctrl+S chord (press only —
                // the release comes after the `s`).
                self.send_key_down_evdev(EDIT_CTRL_EVDEV);
                println!("SESSION-TEST: Control held for Ctrl+S");
                self.test.phase = TestPhase::TypeEditSave;
                self.test.phase_started = Instant::now();
            }
            TestPhase::TypeEditSave => {
                self.send_key_evdev(EDIT_KEYS_EVDEV[2]);
                println!("SESSION-TEST: `s` sent with Control held (Ctrl+S)");
                self.test.phase = TestPhase::SendEditCtrlUp;
                self.test.phase_started = Instant::now();
            }
            TestPhase::SendEditCtrlUp => {
                self.send_key_up_evdev(EDIT_CTRL_EVDEV);
                println!("SESSION-TEST: Control released after Ctrl+S");
                self.test.phase = TestPhase::WaitEditEcho;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitEditEcho => {
                // All keys echoed AND the last EDIT-STATE shows the
                // typed text with a clean buffer: `Hi` landed and
                // the Ctrl+S save wrote it (the frame alone cannot
                // prove either).
                let echoed = self.edit_key_count();
                let saved = self.edit_state_saved();
                if echoed >= EDIT_KEYS_EVDEV.len() && saved {
                    println!(
                        "SESSION-TEST: edit echoed all {} keys, state is hialpha + saved",
                        EDIT_KEYS_EVDEV.len()
                    );
                    self.test.phase = TestPhase::WaitEditSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for edit echo (echoed={}/{} saved={saved})",
                        echoed,
                        EDIT_KEYS_EVDEV.len()
                    ));
                }
            }
            TestPhase::WaitEditSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-save buffer.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: edit frame settled");
                    self.test.phase = TestPhase::RenderEditFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderEditFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.edit_frame_png),
                    None => self.render_and_save(self.test.edit_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_edit_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: edit frame validated ({})",
                                self.test.edit_frame_png
                            );
                            self.test.phase = TestPhase::SendEditEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("edit frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("edit frame render: {e}")),
                }
            }
            TestPhase::SendEditEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to edit window");
                self.test.phase = TestPhase::WaitEditClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitEditClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("EDIT-CLOSED"));
                if closed {
                    println!("SESSION-TEST: edit window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for edit window close".to_string());
                }
            }
            TestPhase::WaitImageMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc: the first paint is the 1280x720 default,
                // the layout configure repaints at 1280x712).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: image window mapped at layout size");
                    self.test.phase = TestPhase::TypeImageKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for image window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeImageKeys => {
                if self.test.image_key_index < self.test.image_keys.len() {
                    let evdev = self.test.image_keys[self.test.image_key_index];
                    self.send_key_evdev(evdev);
                    self.test.image_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: image keys typed ({} keys)",
                        self.test.image_keys.len()
                    );
                    self.test.phase = TestPhase::WaitImageEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitImageEcho => {
                // All keys echoed AND some IMAGE-STATE had zoom=100%
                // (the `=` zoom) AND the last IMAGE-STATE is on the
                // JPEG sibling (the `]` cycle). The frame alone
                // cannot prove either.
                let echoed = self.image_key_count();
                let zoomed = self.image_zoom_was_100();
                let jpeg = self.image_on_jpeg();
                if echoed >= self.test.image_keys.len() && zoomed && jpeg {
                    println!(
                        "SESSION-TEST: image echoed all {} keys, zoomed to 100%, on gradient.jpg",
                        self.test.image_keys.len()
                    );
                    self.test.phase = TestPhase::WaitImageSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for image echo (echoed={}/{} zoom100={zoomed} jpeg={jpeg})",
                        echoed,
                        self.test.image_keys.len()
                    ));
                }
            }
            TestPhase::WaitImageSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-cycle image.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: image frame settled");
                    self.test.phase = TestPhase::RenderImageFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderImageFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.image_frame_png),
                    None => self.render_and_save(self.test.image_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_image_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: image frame validated ({})",
                                self.test.image_frame_png
                            );
                            self.test.phase = TestPhase::SendImageEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("image frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("image frame render: {e}")),
                }
            }
            TestPhase::SendImageEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to image window");
                self.test.phase = TestPhase::WaitImageClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitImageClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("IMAGE-CLOSED"));
                if closed {
                    println!("SESSION-TEST: image window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for image window close".to_string());
                }
            }
            TestPhase::WaitArchiveMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: archive window mapped at layout size");
                    self.test.phase = TestPhase::TypeArchiveKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for archive window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeArchiveKeys => {
                if self.test.archive_key_index < self.test.archive_keys.len() {
                    let evdev = self.test.archive_keys[self.test.archive_key_index];
                    self.send_key_evdev(evdev);
                    self.test.archive_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: archive keys typed ({} keys)",
                        self.test.archive_keys.len()
                    );
                    self.test.phase = TestPhase::WaitArchiveEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitArchiveEcho => {
                // All keys echoed AND the last ARCHIVE-STATE status
                // names the extract of all 4 entries: the Down
                // moved the selection and the `x` extracted (the
                // frame alone cannot prove the files landed — the
                // run function reads the extract dir back after).
                let echoed = self.archive_key_count();
                let extracted = self.archive_extracted();
                if echoed >= self.test.archive_keys.len() && extracted {
                    println!(
                        "SESSION-TEST: archive echoed all {} keys, extracted 4 entries",
                        self.test.archive_keys.len()
                    );
                    self.test.phase = TestPhase::WaitArchiveSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for archive echo (echoed={}/{} extracted={extracted})",
                        echoed,
                        self.test.archive_keys.len()
                    ));
                }
            }
            TestPhase::WaitArchiveSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-extract status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: archive frame settled");
                    self.test.phase = TestPhase::RenderArchiveFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderArchiveFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.archive_frame_png),
                    None => self.render_and_save(self.test.archive_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_archive_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: archive frame validated ({})",
                                self.test.archive_frame_png
                            );
                            self.test.phase = TestPhase::SendArchiveEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("archive frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("archive frame render: {e}")),
                }
            }
            TestPhase::SendArchiveEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to archive window");
                self.test.phase = TestPhase::WaitArchiveClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitArchiveClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("ARCHIVE-CLOSED"));
                if closed {
                    println!("SESSION-TEST: archive window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for archive window close".to_string());
                }
            }

            TestPhase::WaitTaskMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: task window mapped at layout size");
                    self.test.phase = TestPhase::TypeTaskKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for task window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeTaskKeys => {
                if self.test.task_key_index < self.test.task_keys.len() {
                    let evdev = self.test.task_keys[self.test.task_key_index];
                    self.send_key_evdev(evdev);
                    self.test.task_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: task keys typed ({} keys)",
                        self.test.task_keys.len()
                    );
                    self.test.phase = TestPhase::WaitTaskEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitTaskEcho => {
                // All keys echoed AND the last TASK-STATE shows
                // selection 1 with the sort cycled to memory: the
                // Down moved the selection and the `s` re-sorted
                // (the frame alone cannot prove either).
                let echoed = self.task_key_count();
                let sorted = self.task_state_sorted();
                if echoed >= self.test.task_keys.len() && sorted {
                    println!(
                        "SESSION-TEST: task echoed all {} keys, selection 1 + sorted by memory",
                        self.test.task_keys.len()
                    );
                    self.test.phase = TestPhase::WaitTaskSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for task echo (echoed={}/{} sorted={sorted})",
                        echoed,
                        self.test.task_keys.len()
                    ));
                }
            }
            TestPhase::WaitTaskSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-sort selection.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: task frame settled");
                    self.test.phase = TestPhase::RenderTaskFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderTaskFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.task_frame_png),
                    None => self.render_and_save(self.test.task_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_task_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: task frame validated ({})",
                                self.test.task_frame_png
                            );
                            self.test.phase = TestPhase::SendTaskEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("task frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("task frame render: {e}")),
                }
            }
            TestPhase::SendTaskEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to task window");
                self.test.phase = TestPhase::WaitTaskClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitTaskClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("TASK-CLOSED"));
                if closed {
                    println!("SESSION-TEST: task window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for task window close".to_string());
                }
            }
            TestPhase::WaitLogMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: log window mapped at layout size");
                    self.test.phase = TestPhase::TypeLogKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for log window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeLogKeys => {
                if self.test.log_key_index < self.test.log_keys.len() {
                    let evdev = self.test.log_keys[self.test.log_key_index];
                    self.send_key_evdev(evdev);
                    self.test.log_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: log keys typed ({} keys)",
                        self.test.log_keys.len()
                    );
                    self.test.phase = TestPhase::WaitLogEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitLogEcho => {
                // All keys echoed AND the last LOG-STATE shows the
                // errors filter with exactly the 2 error rows
                // visible, selection 1, and follow on: the `3`
                // filtered, the Down moved the selection, the `f`
                // re-read (the frame alone cannot prove any of it).
                let echoed = self.log_key_count();
                let filtered = self.log_state_filtered();
                if echoed >= self.test.log_keys.len() && filtered {
                    println!(
                        "SESSION-TEST: log echoed all {} keys, errors filter + follow on",
                        self.test.log_keys.len()
                    );
                    self.test.phase = TestPhase::WaitLogSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for log echo (echoed={}/{} filtered={filtered})",
                        echoed,
                        self.test.log_keys.len()
                    ));
                }
            }
            TestPhase::WaitLogSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the unfiltered list.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: log frame settled");
                    self.test.phase = TestPhase::RenderLogFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderLogFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.log_frame_png),
                    None => self.render_and_save(self.test.log_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_log_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: log frame validated ({})",
                                self.test.log_frame_png
                            );
                            self.test.phase = TestPhase::SendLogEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("log frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("log frame render: {e}")),
                }
            }
            TestPhase::SendLogEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to log window");
                self.test.phase = TestPhase::WaitLogClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitLogClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("LOG-CLOSED"));
                if closed {
                    println!("SESSION-TEST: log window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for log window close".to_string());
                }
            }
            TestPhase::WaitDiskMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: disk window mapped at layout size");
                    self.test.phase = TestPhase::TypeDiskKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for disk window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeDiskKeys => {
                if self.test.disk_key_index < self.test.disk_keys.len() {
                    let evdev = self.test.disk_keys[self.test.disk_key_index];
                    self.send_key_evdev(evdev);
                    self.test.disk_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: disk keys typed ({} keys)",
                        self.test.disk_keys.len()
                    );
                    self.test.phase = TestPhase::WaitDiskEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitDiskEcho => {
                // All keys echoed AND the last DISK-STATE shows
                // selection 1 with the Format stub's status: the
                // Down moved the selection and the `f` pressed the
                // stub (the frame alone cannot prove either, and
                // the stub writes nothing).
                let echoed = self.disk_key_count();
                let stub = self.disk_state_format_stub();
                if echoed >= self.test.disk_keys.len() && stub {
                    println!(
                        "SESSION-TEST: disk echoed all {} keys, format stub named",
                        self.test.disk_keys.len()
                    );
                    self.test.phase = TestPhase::WaitDiskSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for disk echo (echoed={}/{} stub={stub})",
                        echoed,
                        self.test.disk_keys.len()
                    ));
                }
            }
            TestPhase::WaitDiskSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-format status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: disk frame settled");
                    self.test.phase = TestPhase::RenderDiskFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderDiskFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.disk_frame_png),
                    None => self.render_and_save(self.test.disk_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_disk_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: disk frame validated ({})",
                                self.test.disk_frame_png
                            );
                            self.test.phase = TestPhase::SendDiskEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("disk frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("disk frame render: {e}")),
                }
            }
            TestPhase::SendDiskEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to disk window");
                self.test.phase = TestPhase::WaitDiskClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitDiskClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("DISK-CLOSED"));
                if closed {
                    println!("SESSION-TEST: disk window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for disk window close".to_string());
                }
            }
            TestPhase::WaitUpdateMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: update window mapped at layout size");
                    self.test.phase = TestPhase::TypeUpdateKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for update window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeUpdateKeys => {
                if self.test.update_key_index < self.test.update_keys.len() {
                    let evdev = self.test.update_keys[self.test.update_key_index];
                    self.send_key_evdev(evdev);
                    self.test.update_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: update keys typed ({} keys)",
                        self.test.update_keys.len()
                    );
                    self.test.phase = TestPhase::WaitUpdateEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitUpdateEcho => {
                // All keys echoed AND the last UPDATE-STATE shows
                // 2 updates with selection 1 and the re-check
                // status: the Down moved the selection and the `u`
                // re-read both files (the frame alone cannot prove
                // either).
                let echoed = self.update_key_count();
                let rechecked = self.update_state_rechecked();
                if echoed >= self.test.update_keys.len() && rechecked {
                    println!(
                        "SESSION-TEST: update echoed all {} keys, 2 updates + re-checked",
                        self.test.update_keys.len()
                    );
                    self.test.phase = TestPhase::WaitUpdateSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for update echo (echoed={}/{} rechecked={rechecked})",
                        echoed,
                        self.test.update_keys.len()
                    ));
                }
            }
            TestPhase::WaitUpdateSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-recheck status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: update frame settled");
                    self.test.phase = TestPhase::RenderUpdateFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderUpdateFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.update_frame_png),
                    None => self.render_and_save(self.test.update_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_update_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: update frame validated ({})",
                                self.test.update_frame_png
                            );
                            self.test.phase = TestPhase::SendUpdateEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("update frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("update frame render: {e}")),
                }
            }
            TestPhase::SendUpdateEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to update window");
                self.test.phase = TestPhase::WaitUpdateClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitUpdateClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("UPDATE-CLOSED"));
                if closed {
                    println!("SESSION-TEST: update window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for update window close".to_string());
                }
            }
            TestPhase::WaitBackupMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: backup window mapped at layout size");
                    self.test.phase = TestPhase::TypeBackupKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for backup window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeBackupKeys => {
                if self.test.backup_key_index < self.test.backup_keys.len() {
                    let evdev = self.test.backup_keys[self.test.backup_key_index];
                    self.send_key_evdev(evdev);
                    self.test.backup_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: backup keys typed ({} keys)",
                        self.test.backup_keys.len()
                    );
                    self.test.phase = TestPhase::WaitBackupEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitBackupEcho => {
                // All keys echoed AND the last BACKUP-STATE proves
                // the list state. Default: the empty list with the
                // honest load failure — the Down + End were
                // navigation no-ops on 0 rows (the frame alone
                // cannot prove the state). Keep-dir (btrfs guest):
                // a non-empty list with the selection in range —
                // Down + End navigated real rows.
                let echoed = self.backup_key_count();
                let keep_dir = std::env::var("DRACWM_BACKUP_TEST_KEEP_DIR").is_ok_and(|v| v == "1");
                let state_ok = if keep_dir {
                    self.backup_state_has_snapshots()
                } else {
                    self.backup_state_load_failed()
                };
                if echoed >= self.test.backup_keys.len() && state_ok {
                    println!(
                        "SESSION-TEST: backup echoed all {} keys, state ok (keep_dir={keep_dir})",
                        self.test.backup_keys.len()
                    );
                    self.test.phase = TestPhase::WaitBackupSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for backup echo (echoed={}/{} state_ok={state_ok} keep_dir={keep_dir})",
                        echoed,
                        self.test.backup_keys.len()
                    ));
                }
            }
            TestPhase::WaitBackupSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-key state.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: backup frame settled");
                    self.test.phase = TestPhase::RenderBackupFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderBackupFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.backup_frame_png),
                    None => self.render_and_save(self.test.backup_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_backup_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: backup frame validated ({})",
                                self.test.backup_frame_png
                            );
                            self.test.phase = TestPhase::SendBackupEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("backup frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("backup frame render: {e}")),
                }
            }
            TestPhase::SendBackupEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to backup window");
                self.test.phase = TestPhase::WaitBackupClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitBackupClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("BACKUP-CLOSED"));
                if closed {
                    println!("SESSION-TEST: backup window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for backup window close".to_string());
                }
            }
            TestPhase::WaitKeychainMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: keychain window mapped at layout size");
                    self.test.phase = TestPhase::TypeKeychainKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for keychain window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeKeychainKeys => {
                if self.test.keychain_key_index < self.test.keychain_keys.len() {
                    let evdev = self.test.keychain_keys[self.test.keychain_key_index];
                    self.send_key_evdev(evdev);
                    self.test.keychain_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: keychain keys typed ({} keys)",
                        self.test.keychain_keys.len()
                    );
                    self.test.phase = TestPhase::WaitKeychainEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitKeychainEcho => {
                // All keys echoed AND the last KEYCHAIN-STATE shows
                // 3 entries with selection 1, unlocked, and the
                // refresh status: the `r` re-read the vault (its
                // unlock resets the selection to 0) and the Down
                // then moved the selection to row 1, leaving the
                // refreshed status in place (the frame alone cannot
                // prove either).
                let echoed = self.keychain_key_count();
                let refreshed = self.keychain_state_refreshed();
                if echoed >= self.test.keychain_keys.len() && refreshed {
                    println!(
                        "SESSION-TEST: keychain echoed all {} keys, 3 entries + refreshed",
                        self.test.keychain_keys.len()
                    );
                    self.test.phase = TestPhase::WaitKeychainSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for keychain echo (echoed={}/{} refreshed={refreshed})",
                        echoed,
                        self.test.keychain_keys.len()
                    ));
                }
            }
            TestPhase::WaitKeychainSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-refresh status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: keychain frame settled");
                    self.test.phase = TestPhase::RenderKeychainFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderKeychainFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.keychain_frame_png),
                    None => self.render_and_save(self.test.keychain_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_keychain_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: keychain frame validated ({})",
                                self.test.keychain_frame_png
                            );
                            self.test.phase = TestPhase::SendKeychainEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("keychain frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("keychain frame render: {e}")),
                }
            }
            TestPhase::SendKeychainEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to keychain window");
                self.test.phase = TestPhase::WaitKeychainClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitKeychainClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("KEYCHAIN-CLOSED"));
                if closed {
                    println!("SESSION-TEST: keychain window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for keychain window close".to_string());
                }
            }
            TestPhase::WaitNetMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: net window mapped at layout size");
                    self.test.phase = TestPhase::TypeNetKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for net window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeNetKeys => {
                if self.test.net_key_index < self.test.net_keys.len() {
                    let evdev = self.test.net_keys[self.test.net_key_index];
                    self.send_key_evdev(evdev);
                    self.test.net_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: net keys typed ({} keys)",
                        self.test.net_keys.len()
                    );
                    self.test.phase = TestPhase::WaitNetEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitNetEcho => {
                // All keys echoed AND the last NET-STATE shows
                // 3 profiles with selection 1 and the refresh
                // status: the Down moved the selection and the `r`
                // re-read the dir (the frame alone cannot prove
                // either).
                let echoed = self.net_key_count();
                let refreshed = self.net_state_refreshed();
                if echoed >= self.test.net_keys.len() && refreshed {
                    println!(
                        "SESSION-TEST: net echoed all {} keys, 3 profiles + refreshed",
                        self.test.net_keys.len()
                    );
                    self.test.phase = TestPhase::WaitNetSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for net echo (echoed={}/{} refreshed={refreshed})",
                        echoed,
                        self.test.net_keys.len()
                    ));
                }
            }
            TestPhase::WaitNetSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-refresh status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: net frame settled");
                    self.test.phase = TestPhase::RenderNetFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderNetFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.net_frame_png),
                    None => self.render_and_save(self.test.net_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_net_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: net frame validated ({})",
                                self.test.net_frame_png
                            );
                            self.test.phase = TestPhase::SendNetEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("net frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("net frame render: {e}")),
                }
            }
            TestPhase::SendNetEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to net window");
                self.test.phase = TestPhase::WaitNetClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitNetClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("NET-CLOSED"));
                if closed {
                    println!("SESSION-TEST: net window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for net window close".to_string());
                }
            }
            TestPhase::WaitCalMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: cal window mapped at layout size");
                    self.test.phase = TestPhase::TypeCalKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for cal window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeCalKeys => {
                if self.test.cal_key_index < self.test.cal_keys.len() {
                    let evdev = self.test.cal_keys[self.test.cal_key_index];
                    self.send_key_evdev(evdev);
                    self.test.cal_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: cal keys typed ({} keys)",
                        self.test.cal_keys.len()
                    );
                    self.test.phase = TestPhase::WaitCalEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitCalEcho => {
                // All keys echoed AND the last CAL-STATE shows
                // today's day + month with 2 events: the Down
                // moved a week forward and the `t` jumped back to
                // today (the frame alone cannot prove either).
                let echoed = self.cal_key_count();
                let today = self.cal_state_today();
                if echoed >= self.test.cal_keys.len() && today {
                    println!(
                        "SESSION-TEST: cal echoed all {} keys, selection on today",
                        self.test.cal_keys.len()
                    );
                    self.test.phase = TestPhase::WaitCalSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for cal echo (echoed={}/{} today={today})",
                        echoed,
                        self.test.cal_keys.len()
                    ));
                }
            }
            TestPhase::WaitCalSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-today status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: cal frame settled");
                    self.test.phase = TestPhase::RenderCalFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderCalFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.cal_frame_png),
                    None => self.render_and_save(self.test.cal_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_cal_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: cal frame validated ({})",
                                self.test.cal_frame_png
                            );
                            self.test.phase = TestPhase::SendCalEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("cal frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("cal frame render: {e}")),
                }
            }
            TestPhase::SendCalEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to cal window");
                self.test.phase = TestPhase::WaitCalClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitCalClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("CAL-CLOSED"));
                if closed {
                    println!("SESSION-TEST: cal window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for cal window close".to_string());
                }
            }
            TestPhase::WaitContactsMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: contacts window mapped at layout size");
                    self.test.phase = TestPhase::TypeContactsKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for contacts window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeContactsKeys => {
                if self.test.contacts_key_index < self.test.contacts_keys.len() {
                    let evdev = self.test.contacts_keys[self.test.contacts_key_index];
                    self.send_key_evdev(evdev);
                    self.test.contacts_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: contacts keys typed ({} keys)",
                        self.test.contacts_keys.len()
                    );
                    self.test.phase = TestPhase::WaitContactsEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitContactsEcho => {
                // All keys echoed AND the last CONTACTS-STATE shows
                // selection 1 (Grace Hopper) with the Delete stub's
                // status: the Down moved the selection and the `d`
                // pressed the stub (the frame alone cannot prove
                // either).
                let echoed = self.contacts_key_count();
                let deleted = self.contacts_state_deleted();
                if echoed >= self.test.contacts_keys.len() && deleted {
                    println!(
                        "SESSION-TEST: contacts echoed all {} keys, row 1 + delete stub",
                        self.test.contacts_keys.len()
                    );
                    self.test.phase = TestPhase::WaitContactsSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for contacts echo (echoed={}/{} deleted={deleted})",
                        echoed,
                        self.test.contacts_keys.len()
                    ));
                }
            }
            TestPhase::WaitContactsSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-delete status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: contacts frame settled");
                    self.test.phase = TestPhase::RenderContactsFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderContactsFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.contacts_frame_png),
                    None => self.render_and_save(self.test.contacts_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_contacts_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: contacts frame validated ({})",
                                self.test.contacts_frame_png
                            );
                            self.test.phase = TestPhase::SendContactsEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("contacts frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("contacts frame render: {e}")),
                }
            }
            TestPhase::SendContactsEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to contacts window");
                self.test.phase = TestPhase::WaitContactsClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitContactsClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("CONTACTS-CLOSED"));
                if closed {
                    println!("SESSION-TEST: contacts window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for contacts window close".to_string());
                }
            }
            TestPhase::WaitClipMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: clip window mapped at layout size");
                    self.test.phase = TestPhase::TypeClipKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for clip window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeClipKeys => {
                if self.test.clip_key_index < self.test.clip_keys.len() {
                    let evdev = self.test.clip_keys[self.test.clip_key_index];
                    self.send_key_evdev(evdev);
                    self.test.clip_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: clip keys typed ({} keys)",
                        self.test.clip_keys.len()
                    );
                    self.test.phase = TestPhase::WaitClipEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitClipEcho => {
                // All keys echoed AND the last CLIP-STATE shows
                // selection 1 with the Copy stub's status: the
                // Down moved the selection and the `c` pressed the
                // stub (the frame alone cannot prove either).
                let echoed = self.clip_key_count();
                let copied = self.clip_state_copied();
                if echoed >= self.test.clip_keys.len() && copied {
                    println!(
                        "SESSION-TEST: clip echoed all {} keys, row 1 + copy stub",
                        self.test.clip_keys.len()
                    );
                    self.test.phase = TestPhase::WaitClipSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for clip echo (echoed={}/{} copied={copied})",
                        echoed,
                        self.test.clip_keys.len()
                    ));
                }
            }
            TestPhase::WaitClipSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-copy status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: clip frame settled");
                    self.test.phase = TestPhase::RenderClipFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderClipFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.clip_frame_png),
                    None => self.render_and_save(self.test.clip_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_clip_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: clip frame validated ({})",
                                self.test.clip_frame_png
                            );
                            self.test.phase = TestPhase::SendClipEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("clip frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("clip frame render: {e}")),
                }
            }
            TestPhase::SendClipEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to clip window");
                self.test.phase = TestPhase::WaitClipClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitClipClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("CLIP-CLOSED"));
                if closed {
                    println!("SESSION-TEST: clip window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for clip window close".to_string());
                }
            }
            TestPhase::WaitFontMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: font window mapped at layout size");
                    self.test.phase = TestPhase::TypeFontKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for font window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeFontKeys => {
                if self.test.font_key_index < self.test.font_keys.len() {
                    let evdev = self.test.font_keys[self.test.font_key_index];
                    self.send_key_evdev(evdev);
                    self.test.font_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: font keys typed ({} keys)",
                        self.test.font_keys.len()
                    );
                    self.test.phase = TestPhase::WaitFontEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitFontEcho => {
                // All keys echoed AND the last FONT-STATE shows
                // selection 1 (DejaVuSans) back in the charmap
                // view: the first `v` switched to the list, the
                // Down moved the selection there, the second `v`
                // switched back (the frame alone cannot prove any
                // of it).
                let echoed = self.font_key_count();
                let charmap = self.font_state_charmap();
                if echoed >= self.test.font_keys.len() && charmap {
                    println!(
                        "SESSION-TEST: font echoed all {} keys, row 1 + charmap view",
                        self.test.font_keys.len()
                    );
                    self.test.phase = TestPhase::WaitFontSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for font echo (echoed={}/{} charmap={charmap})",
                        echoed,
                        self.test.font_keys.len()
                    ));
                }
            }
            TestPhase::WaitFontSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-toggle view.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: font frame settled");
                    self.test.phase = TestPhase::RenderFontFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderFontFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.font_frame_png),
                    None => self.render_and_save(self.test.font_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_font_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: font frame validated ({})",
                                self.test.font_frame_png
                            );
                            self.test.phase = TestPhase::SendFontEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("font frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("font frame render: {e}")),
                }
            }
            TestPhase::SendFontEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to font window");
                self.test.phase = TestPhase::WaitFontClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitFontClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("FONT-CLOSED"));
                if closed {
                    println!("SESSION-TEST: font window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for font window close".to_string());
                }
            }
            TestPhase::WaitShotMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: shot window mapped at layout size");
                    self.test.phase = TestPhase::TypeShotKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for shot window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeShotKeys => {
                if self.test.shot_key_index < self.test.shot_keys.len() {
                    let evdev = self.test.shot_keys[self.test.shot_key_index];
                    self.send_key_evdev(evdev);
                    self.test.shot_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: shot keys typed ({} keys)",
                        self.test.shot_keys.len()
                    );
                    self.test.phase = TestPhase::WaitShotEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitShotEcho => {
                // All keys echoed AND the last SHOT-STATE shows
                // selection 1 with the Capture stub's status: the
                // Down moved the selection and the `c` pressed the
                // stub (the frame alone cannot prove either).
                let echoed = self.shot_key_count();
                let captured = self.shot_state_captured();
                if echoed >= self.test.shot_keys.len() && captured {
                    println!(
                        "SESSION-TEST: shot echoed all {} keys, row 1 + capture stub",
                        self.test.shot_keys.len()
                    );
                    self.test.phase = TestPhase::WaitShotSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for shot echo (echoed={}/{} captured={captured})",
                        echoed,
                        self.test.shot_keys.len()
                    ));
                }
            }
            TestPhase::WaitShotSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-capture status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: shot frame settled");
                    self.test.phase = TestPhase::RenderShotFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderShotFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.shot_frame_png),
                    None => self.render_and_save(self.test.shot_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_shot_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: shot frame validated ({})",
                                self.test.shot_frame_png
                            );
                            self.test.phase = TestPhase::SendShotEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("shot frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("shot frame render: {e}")),
                }
            }
            TestPhase::SendShotEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to shot window");
                self.test.phase = TestPhase::WaitShotClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitShotClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("SHOT-CLOSED"));
                if closed {
                    println!("SESSION-TEST: shot window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for shot window close".to_string());
                }
            }
            TestPhase::WaitMediaMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: media window mapped at layout size");
                    self.test.phase = TestPhase::TypeMediaKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for media window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeMediaKeys => {
                if self.test.media_key_index < self.test.media_keys.len() {
                    let evdev = self.test.media_keys[self.test.media_key_index];
                    self.send_key_evdev(evdev);
                    self.test.media_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: media keys typed ({} keys)",
                        self.test.media_keys.len()
                    );
                    self.test.phase = TestPhase::WaitMediaEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitMediaEcho => {
                // All keys echoed AND the last MEDIA-STATE shows
                // selection 1 (b-song.wav) with the Play stub's
                // status: the Down moved the selection and the `p`
                // pressed the stub (the frame alone cannot prove
                // either).
                let echoed = self.media_key_count();
                let played = self.media_state_played();
                if echoed >= self.test.media_keys.len() && played {
                    println!(
                        "SESSION-TEST: media echoed all {} keys, row 1 + play stub",
                        self.test.media_keys.len()
                    );
                    self.test.phase = TestPhase::WaitMediaSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for media echo (echoed={}/{} played={played})",
                        echoed,
                        self.test.media_keys.len()
                    ));
                }
            }
            TestPhase::WaitMediaSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-play status.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: media frame settled");
                    self.test.phase = TestPhase::RenderMediaFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderMediaFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.media_frame_png),
                    None => self.render_and_save(self.test.media_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_media_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: media frame validated ({})",
                                self.test.media_frame_png
                            );
                            self.test.phase = TestPhase::SendMediaEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("media frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("media frame render: {e}")),
                }
            }
            TestPhase::SendMediaEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to media window");
                self.test.phase = TestPhase::WaitMediaClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitMediaClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("MEDIA-CLOSED"));
                if closed {
                    println!("SESSION-TEST: media window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for media window close".to_string());
                }
            }
            TestPhase::WaitPdfMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: pdf window mapped at layout size");
                    self.test.phase = TestPhase::TypePdfKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for pdf window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypePdfKeys => {
                if self.test.pdf_key_index < self.test.pdf_keys.len() {
                    let evdev = self.test.pdf_keys[self.test.pdf_key_index];
                    self.send_key_evdev(evdev);
                    self.test.pdf_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: pdf keys typed ({} keys)",
                        self.test.pdf_keys.len()
                    );
                    self.test.phase = TestPhase::WaitPdfEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitPdfEcho => {
                // All keys echoed AND the last PDF-STATE shows
                // selection 7 (the last extracted line) with 2
                // pages and 8 lines: the Down moved the selection
                // and the End jumped to the last line (the frame
                // alone cannot prove either).
                let echoed = self.pdf_key_count();
                let end = self.pdf_state_end();
                if echoed >= self.test.pdf_keys.len() && end {
                    println!(
                        "SESSION-TEST: pdf echoed all {} keys, line 7 of 8",
                        self.test.pdf_keys.len()
                    );
                    self.test.phase = TestPhase::WaitPdfSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for pdf echo (echoed={}/{} end={end})",
                        echoed,
                        self.test.pdf_keys.len()
                    ));
                }
            }
            TestPhase::WaitPdfSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-End selection.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: pdf frame settled");
                    self.test.phase = TestPhase::RenderPdfFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderPdfFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.pdf_frame_png),
                    None => self.render_and_save(self.test.pdf_frame_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_pdf_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: pdf frame validated ({})",
                                self.test.pdf_frame_png
                            );
                            self.test.phase = TestPhase::SendPdfEscape;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("pdf frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("pdf frame render: {e}")),
                }
            }
            TestPhase::SendPdfEscape => {
                self.send_key_evdev(KEY_ESC_EVDEV);
                println!("SESSION-TEST: Escape sent to pdf window");
                self.test.phase = TestPhase::WaitPdfClosed;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitPdfClosed => {
                let closed = self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("PDF-CLOSED"));
                if closed {
                    println!("SESSION-TEST: pdf window closed");
                    self.test.phase = TestPhase::Done;
                    self.test.outcome = Some(TestOutcome::Ok);
                    self.test.done = true;
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for pdf window close".to_string());
                }
            }
            TestPhase::WaitInstallMap => {
                // One toplevel window, mapped AND at its layout
                // rectangle with a matching buffer (same rule as
                // the calc).
                if self.space.elements().count() == 1 && self.layout_matches() {
                    println!("SESSION-TEST: install window mapped at layout size");
                    self.test.phase = TestPhase::TypeInstallKeys;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for install window at layout (windows={} layout={})",
                        self.space.elements().count(),
                        self.layout_matches()
                    ));
                }
            }
            TestPhase::TypeInstallKeys => {
                if self.test.install_key_index < self.test.install_keys.len() {
                    let evdev = self.test.install_keys[self.test.install_key_index];
                    self.send_key_evdev(evdev);
                    self.test.install_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: install keys typed ({} keys)",
                        self.test.install_keys.len()
                    );
                    self.test.phase = TestPhase::WaitInstallSummary;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitInstallSummary => {
                // All keys echoed AND the last INSTALL-STATE shows
                // the Summary step with username "drac" and zero
                // validation errors: the Enters walked the steps,
                // the typing landed in the User fields, and the
                // assembled plan validated (the frame alone cannot
                // prove any of these).
                let echoed = self.install_key_count();
                let summary = self.install_state_summary_ok();
                if echoed >= self.test.install_keys.len() && summary {
                    println!(
                        "SESSION-TEST: install echoed all {} keys, Summary username drac, 0 errors",
                        self.test.install_keys.len()
                    );
                    self.test.phase = TestPhase::WaitInstallSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for install summary (echoed={}/{} summary={summary})",
                        echoed,
                        self.test.install_keys.len()
                    ));
                }
            }
            TestPhase::WaitInstallSettle => {
                // Same lag rule as WaitSettle: the client's paint +
                // flush lag the key echo, so render on the echo alone
                // and the frame shows the pre-Summary step.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: install summary frame settled");
                    self.test.phase = TestPhase::RenderInstallSummaryFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderInstallSummaryFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.install_frame_summary_png),
                    None => self.render_and_save(self.test.install_frame_summary_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_install_summary_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: install summary frame validated ({})",
                                self.test.install_frame_summary_png
                            );
                            self.test.phase = TestPhase::SendInstallEnter;
                            self.test.phase_started = Instant::now();
                        }
                        Err(e) => self.fail(format!("install summary frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("install summary frame render: {e}")),
                }
            }
            TestPhase::SendInstallEnter => {
                // Enter on Summary starts the fake install (the
                // client feeds scripted ProgressEvents — no disk
                // is touched).
                self.send_key_evdev(KEY_ENTER_EVDEV);
                println!("SESSION-TEST: Enter sent on install Summary (fake install)");
                self.test.phase = TestPhase::WaitInstallDone;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitInstallDone => {
                // The fake-install hook feeds Started → Detail →
                // Finished → Done; the state proof is an
                // INSTALL-STATE with step=Done.
                if self.install_state_done() {
                    println!("SESSION-TEST: install reached Done (fake install)");
                    self.test.phase = TestPhase::WaitInstallDoneSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(60) {
                    self.fail("timeout waiting for install Done".to_string());
                }
            }
            TestPhase::WaitInstallDoneSettle => {
                // Same lag rule as WaitInstallSettle: the client's
                // last paint (the Done frame) lags the state line.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("SESSION-TEST: install done frame settled");
                    self.test.phase = TestPhase::RenderInstallDoneFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderInstallDoneFrame => {
                let rendered = match drm.as_deref_mut() {
                    Some(d) => d.render_frame(self, self.test.install_frame_done_png),
                    None => self.render_and_save(self.test.install_frame_done_png),
                };
                match rendered {
                    Ok(rgba) => match self.validate_install_done_frame(&rgba) {
                        Ok(()) => {
                            println!(
                                "SESSION-TEST: install done frame validated ({})",
                                self.test.install_frame_done_png
                            );
                            // Last phase: the client has no
                            // Escape-close, so the test ends here;
                            // the run loop kills the client after.
                            self.test.phase = TestPhase::Done;
                            self.test.outcome = Some(TestOutcome::Ok);
                            self.test.done = true;
                        }
                        Err(e) => self.fail(format!("install done frame validation: {e}")),
                    },
                    Err(e) => self.fail(format!("install done frame render: {e}")),
                }
            }
            TestPhase::SpawnLock => {
                // The run loop spawns the draclock child when it sees
                // this flag (the tick cannot own the Child handle).
                self.test.lock_spawn_requested = true;
                self.test.phase = TestPhase::WaitLockMap;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitLockMap => {
                if !self.layer_mapped.is_empty() && self.lock_active {
                    println!("SESSION-TEST: lock layer mapped, grab active");
                    self.test.phase = TestPhase::CloseFloatLocked;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(20) {
                    self.fail(format!(
                        "timeout waiting for lock layer (mapped={} grab={})",
                        self.layer_mapped.len(),
                        self.lock_active
                    ));
                }
            }
            TestPhase::CloseFloatLocked => {
                // Refusal proof, part 1: closing a session window must
                // NOT unmap the lock layer.
                if !self.test.float_close_sent {
                    self.close_float_window();
                    self.test.float_close_sent = true;
                    self.test.phase_started = Instant::now();
                } else if self.space.elements().count() == TEST_WINDOW_COUNT - 1 {
                    if self.layer_mapped.is_empty() || !self.lock_active {
                        self.fail("lock layer lost while closing a session window".to_string());
                    } else {
                        println!("SESSION-TEST: float closed while locked, lock layer held");
                        self.layout_windows();
                        self.test.phase = TestPhase::GrabProof;
                        self.test.phase_started = Instant::now();
                    }
                } else if self.phase_timeout(5) {
                    self.fail(format!(
                        "timeout waiting for float unmap while locked (have {} windows)",
                        self.space.elements().count()
                    ));
                }
            }
            TestPhase::GrabProof => {
                if !self.test.grab_sent {
                    // Baselines BEFORE the input: the session client
                    // must not gain a single echo while locked.
                    self.test.grab_key_baseline = self.test_client_key_count();
                    self.test.grab_ptr_baseline = self.test_client_ptr_count();
                    self.send_synthetic_input(); // routes to the lock layer
                    self.test.grab_sent = true;
                    self.test.grab_sent_at = Some(Instant::now());
                    self.test.phase_started = Instant::now();
                } else {
                    let lock_echo = self
                        .test
                        .client_lines
                        .iter()
                        .any(|l| l.contains("LOCK-KEY-RECEIVED key=30"));
                    let settled = self
                        .test
                        .grab_sent_at
                        .map(|t| t.elapsed() > Duration::from_secs(1))
                        .unwrap_or(false);
                    if lock_echo && settled {
                        let keys = self.test_client_key_count();
                        let ptrs = self.test_client_ptr_count();
                        if keys != self.test.grab_key_baseline
                            || ptrs != self.test.grab_ptr_baseline
                        {
                            self.fail(format!(
                                "grab failed: session client echoed input while locked (keys {keys} vs {} ptrs {ptrs} vs {})",
                                self.test.grab_key_baseline, self.test.grab_ptr_baseline
                            ));
                        } else {
                            println!("SESSION-TEST: grab proof passed (lock echoed KEY_A, session silent)");
                            self.test.phase = TestPhase::ClearLockPassword;
                            self.test.phase_started = Instant::now();
                        }
                    } else if self.phase_timeout(10) {
                        self.fail(format!(
                            "timeout waiting for grab proof (lock echo={lock_echo} settled={settled})"
                        ));
                    }
                }
            }
            TestPhase::ClearLockPassword => {
                // GrabProof typed KEY_A ('a') into the password field;
                // clear it before the real password (evdev 14 = BackSpace).
                if !self.test.clear_sent {
                    self.send_key_evdev(14);
                    self.test.clear_sent = true;
                    self.test.phase_started = Instant::now();
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("LOCK-KEY-RECEIVED key=14"))
                {
                    // Baseline HERE, before the first password key is
                    // sent: capturing it when typing ENDS (as run 1
                    // did) already counts the early echoes and makes
                    // WaitLockKeyEcho under-count (21/28 with all 28
                    // actually echoed — a harness bug, not a product
                    // bug). At this point the count is exactly the
                    // GrabProof + BackSpace echoes.
                    self.test.lock_key_baseline = self.lock_key_count();
                    self.test.phase = TestPhase::TypeLockPassword;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for BackSpace echo from lock client".to_string());
                }
            }
            TestPhase::TypeLockPassword => {
                if self.test.greeter_key_index < self.test.greeter_keys.len() {
                    let evdev = self.test.greeter_keys[self.test.greeter_key_index];
                    self.send_key_evdev(evdev);
                    self.test.greeter_key_index += 1;
                } else {
                    println!(
                        "SESSION-TEST: lock password typed ({} keys)",
                        self.test.greeter_keys.len()
                    );
                    // The baseline was captured when typing STARTED
                    // (ClearLockPassword transition), so WaitLockKeyEcho
                    // counts only the password keys — early echoes
                    // arriving mid-type are not lost.
                    self.test.phase = TestPhase::WaitLockKeyEcho;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::WaitLockKeyEcho => {
                // Same lag rule as the greeter: the lock client
                // repaints (full fontdue re-rasterize) per keystroke,
                // ~500 ms/key on this VM, so it lags the 100 ms tick.
                let echoed = self.lock_key_count() - self.test.lock_key_baseline;
                if echoed >= self.test.greeter_keys.len() {
                    println!(
                        "SESSION-TEST: lock echoed all {} keys (layer commits so far: {})",
                        self.test.greeter_keys.len(),
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::WaitLockSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(60) {
                    self.fail(format!(
                        "timeout waiting for lock key echo (got {echoed}/{})",
                        self.test.greeter_keys.len()
                    ));
                }
            }
            TestPhase::WaitLockSettle => {
                // 3 s for the client's last paints to flush + the
                // compositor to dispatch their commits; the render
                // must see the final buffer, not an early paint.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!(
                        "SESSION-TEST: lock settled (layer commits: {})",
                        self.layer_commits
                    );
                    self.test.phase = TestPhase::RenderLockFrame;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::RenderLockFrame => match self.render_and_save(self.test.lock_frame_png) {
                Ok(rgba) => match self.validate_lock_frame(&rgba) {
                    Ok(()) => {
                        println!("SESSION-TEST: lock frame validated");
                        self.test.phase = TestPhase::SendLockEnter;
                        self.test.phase_started = Instant::now();
                    }
                    Err(e) => self.fail(format!("lock frame validation: {e}")),
                },
                Err(e) => self.fail(format!("lock frame render: {e}")),
            },
            TestPhase::SendLockEnter => {
                self.send_key_evdev(KEY_ENTER_EVDEV);
                println!("SESSION-TEST: Enter sent to lock");
                self.test.phase = TestPhase::WaitUnlock;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitUnlock => {
                if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("LOCK-UNLOCK-OK"))
                {
                    // The unlock is real only when the layer unmaps
                    // AND the grab releases — both happen on the lock
                    // client's exit, not on the auth line alone.
                    if self.layer_mapped.is_empty() && !self.lock_active {
                        println!("SESSION-TEST: lock unlocked, layer unmapped, grab released");
                        self.test.phase = TestPhase::InputAgain;
                        self.test.phase_started = Instant::now();
                    } else if self.phase_timeout(10) {
                        self.fail(format!(
                            "lock unlocked but layer did not unmap (mapped={} grab={})",
                            self.layer_mapped.len(),
                            self.lock_active
                        ));
                    }
                } else if self
                    .test
                    .client_lines
                    .iter()
                    .any(|l| l.contains("LOCK-AUTH-FAIL"))
                {
                    self.fail("lock client reported auth failure".to_string());
                } else if self.phase_timeout(10) {
                    self.fail("timeout waiting for lock unlock".to_string());
                }
            }
            TestPhase::InputAgain => {
                self.test.input_again_key_baseline = self.test_client_key_count();
                self.test.input_again_ptr_baseline = self.test_client_ptr_count();
                self.send_synthetic_input();
                self.test.phase = TestPhase::WaitInputEchoAgain;
                self.test.phase_started = Instant::now();
            }
            TestPhase::WaitInputEchoAgain => {
                let key = self.test_client_key_count() > self.test.input_again_key_baseline;
                let ptr = self.test_client_ptr_count() > self.test.input_again_ptr_baseline;
                if key && ptr {
                    println!("SESSION-TEST: input echo received again after unlock");
                    self.test.phase = TestPhase::RenderSecond;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(5) {
                    self.fail(format!(
                        "timeout waiting for input echo after unlock (key={key} pointer={ptr})"
                    ));
                }
            }
            TestPhase::WaitLiveDesktopMap => {
                // The desk shell maps its panel layer surface and
                // prints DESK-READY once panel + launcher are both
                // configured; the installer maps 1 toplevel window.
                // The launcher surface itself is NOT required here:
                // the live desktop starts it closed (--no-launcher),
                // so it never attaches a buffer and never counts as
                // mapped — requiring 2 layers would time out (guest
                // run 1's shape, with the launcher open, is the only
                // case that ever had 2). Counts + the DESK-READY
                // line only — the frame validation after the settle
                // is what proves the content painted.
                let desk_ready = self.test.client_lines.iter().any(|l| l == "DESK-READY");
                if self.layer_mapped.len() >= 1 && self.space.elements().count() == 1 && desk_ready
                {
                    println!("LIVE-DESKTOP: desk layers + installer window mapped");
                    self.test.phase = TestPhase::WaitLiveDesktopSettle;
                    self.test.phase_started = Instant::now();
                } else if self.phase_timeout(30) {
                    self.fail(format!(
                        "timeout waiting for live desktop (layers={} windows={})",
                        self.layer_mapped.len(),
                        self.space.elements().count()
                    ));
                }
            }
            TestPhase::WaitLiveDesktopSettle => {
                // Same lag rule as WaitSettle: the clients' paint +
                // flush lag the map, so render on the map alone and
                // the frame shows a half-painted desktop.
                if self.test.phase_started.elapsed() > Duration::from_secs(3) {
                    println!("LIVE-DESKTOP: settled, rendering first frame");
                    self.test.phase = TestPhase::RenderFirst;
                    self.test.phase_started = Instant::now();
                }
            }
            TestPhase::LiveRunning => {
                // The desk shell IS the session: if it died, the
                // desktop is gone and the run ends as a failure.
                // (The installer closing is not fatal — its window
                // just unmaps and the shell keeps running.)
                if self.test.live_desk_exited {
                    self.fail("live desktop: dracdesk exited".to_string());
                } else if self.test.live_last_frame.elapsed()
                    > Duration::from_secs(LIVE_DESKTOP_FRAME_SECS)
                {
                    let rendered = match drm.as_deref_mut() {
                        Some(d) => d.render_frame(self, LIVE_DESKTOP_FRAME),
                        None => self.render_and_save(LIVE_DESKTOP_FRAME),
                    };
                    match rendered {
                        Ok(_) => {
                            println!("LIVE-DESKTOP-FRAME refreshed ({LIVE_DESKTOP_FRAME})");
                            self.test.live_last_frame = Instant::now();
                        }
                        Err(e) => self.fail(format!("live desktop frame refresh: {e}")),
                    }
                }
            }
            TestPhase::Done => {}
        }

        if !self.test.done
            && self.test.started.elapsed() > Duration::from_secs(self.test.deadline_secs)
        {
            self.fail(format!(
                "overall {}s deadline exceeded",
                self.test.deadline_secs
            ));
        }
    }
}

/// The calloop event-loop data: compositor state plus the Wayland display.
/// `drm` is `Some` for the DRM session test (M3 step 2): the backend
/// renders both frames and the page-flip event source feeds it.
struct LoopData {
    state: DracWm,
    display: Display<DracWm>,
    drm: Option<DrmBackend>,
}

/// Configuration for one session-test run. The headless (M2) and DRM
/// (M3 step 2) runs share the whole state machine; only the output size,
/// the frame filenames and the render backend differ. The greeter run
/// (M4 step 2) shares it too: only the client spawned and the first
/// phases differ.
pub struct SessionConfig {
    /// Output size in pixels (headless 1280x720; DRM = the KMS mode).
    pub width: u32,
    pub height: u32,
    /// The output, already carrying its mode (virtual for headless, the
    /// real KMS mode for DRM — the DrmCompositor reads it at build time).
    pub output: Output,
    /// PNG filenames for the two composited frames.
    pub frame1_png: &'static str,
    pub frame2_png: &'static str,
    /// Lock mode: PNG for the composited lock frame (RenderLockFrame).
    pub lock_frame_png: &'static str,
    /// Test-client lifetime in seconds (must exceed the run's deadline).
    pub client_exit_after: u64,
    /// Lock mode: overall deadline in seconds (longer than Session /
    /// Greeter: 28-key type + repaint lag + unlock + re-input).
    pub deadline_secs: u64,
    /// DRM backend + its page-flip event source, or `None` for headless.
    pub drm: Option<(DrmBackend, DrmDeviceNotifier)>,
    /// Which client the test drives (xdg test client or greeter).
    pub mode: TestMode,
    /// Greeter mode (M4 step 3): the handoff directory passed to the
    /// greeter child and verified after auth; `None` for Session mode.
    pub handoff_dir: Option<std::path::PathBuf>,
    /// Desk mode (Phase 12 M1 step 2): the applications directory
    /// passed to the `dracdesk --live` child; `None` elsewhere.
    pub desk_apps_dir: Option<std::path::PathBuf>,
    /// Desk mode: the marker file the launched app must write;
    /// `None` elsewhere.
    pub desk_marker: Option<std::path::PathBuf>,
    /// Desk mode (Phase 12 M2 step 2): PNG filenames for the
    /// composited side-panel frames (notifications, quick settings)
    /// and the launcher-again frame after both rounds; unused in
    /// other modes (set to a placeholder there).
    pub side_notif_png: &'static str,
    pub side_qs_png: &'static str,
    pub desk_after_png: &'static str,
    /// Fm mode (Phase 12 M3 step 2): the fixture directory passed to
    /// the `dracfm-gui --live` child; `None` elsewhere.
    pub fm_dir: Option<std::path::PathBuf>,
    /// Fm mode: PNG filenames for the composited docs + root frames;
    /// unused in other modes (set to a placeholder there).
    pub fm_frame_docs_png: &'static str,
    pub fm_frame_root_png: &'static str,
    /// Term mode (Phase 12 M4 step 2): PNG filename for the
    /// composited terminal frame; unused in other modes (set to a
    /// placeholder there).
    pub term_frame_png: &'static str,
    /// Store mode (Phase 12 M5 step 2): the index file + installed
    /// root passed to the `dracstore-gui --live` child; PNG
    /// filename for the composited store frame; unused in other
    /// modes (set to placeholders there).
    pub store_index_path: Option<std::path::PathBuf>,
    pub store_root_path: Option<std::path::PathBuf>,
    pub store_frame_png: &'static str,
    /// Calc mode (Phase 13 M2 step 2): PNG filename for the
    /// composited calculator frame; unused in other modes (set to
    /// a placeholder there).
    pub calc_frame_png: &'static str,
    /// Edit mode (Phase 13 M2 step 2): the fixture file passed to
    /// the `dracedit-gui --live` child + PNG filename for the
    /// composited editor frame; unused in other modes (set to
    /// placeholders there).
    pub edit_file_path: Option<std::path::PathBuf>,
    pub edit_frame_png: &'static str,
    /// Image mode (Phase 13 M3 step 2): the fixture image passed to
    /// the `dracimage-gui --live` child + PNG filename for the
    /// composited image frame; unused in other modes (set to
    /// placeholders there).
    pub image_file_path: Option<std::path::PathBuf>,
    pub image_frame_png: &'static str,
    /// Archive mode (Phase 13 M3 step 2): the fixture tar + the
    /// extract dir passed to the `dracarchive-gui --live` child +
    /// PNG filename for the composited archive frame; unused in
    /// other modes (set to placeholders there).
    pub archive_file_path: Option<std::path::PathBuf>,
    pub archive_extract_dir: Option<std::path::PathBuf>,
    pub archive_frame_png: &'static str,
    /// Task mode (Phase 13 M4 step 2): PNG filename for the
    /// composited task-manager frame; unused in other modes (set
    /// to a placeholder there).
    pub task_frame_png: &'static str,
    /// Log mode (Phase 13 M4 step 2): the fixture log passed to
    /// the `draclog-gui --live` child + PNG filename for the
    /// composited log-viewer frame; unused in other modes (set
    /// to placeholders there).
    pub log_file_path: Option<std::path::PathBuf>,
    pub log_frame_png: &'static str,
    /// Disk mode (Phase 13 M4 step 2): PNG filename for the
    /// composited disk-tool frame; unused in other modes (set
    /// to a placeholder there).
    pub disk_frame_png: &'static str,
    /// Update mode (Phase 13 M5 step 2): the index file + installed
    /// root passed to the `dracupdate-gui --live` child + PNG
    /// filename for the composited update-manager frame; unused in
    /// other modes (set to placeholders there).
    pub update_index_path: Option<std::path::PathBuf>,
    pub update_root_path: Option<std::path::PathBuf>,
    pub update_frame_png: &'static str,
    /// Backup mode (Phase 13 M5 step 2): the snapshots dir passed
    /// to the `dracbackup-gui --live` child + PNG filename for the
    /// composited backup-tool frame; unused in other modes (set to
    /// placeholders there).
    pub backup_dir: Option<std::path::PathBuf>,
    pub backup_frame_png: &'static str,
    /// Keychain mode (Phase 13 M5 step 2): the fixture vault passed
    /// to the `drackey-gui --live` child + PNG filename for the
    /// composited keychain frame; unused in other modes (set to
    /// placeholders there).
    pub keychain_vault_path: Option<std::path::PathBuf>,
    pub keychain_frame_png: &'static str,
    /// Network mode (Phase 13 M5 step 2): the fixture profile dir
    /// passed to the `dracnet-gui --live` child + PNG filename for
    /// the composited network frame; unused in other modes (set to
    /// placeholders there).
    pub net_dir: Option<std::path::PathBuf>,
    pub net_frame_png: &'static str,
    /// Calendar mode (Phase 13 M6 step 2): the fixture event store
    /// passed to the `draccal-gui --live` child + PNG filename for
    /// the composited calendar frame; unused in other modes (set to
    /// placeholders there).
    pub cal_events_path: Option<std::path::PathBuf>,
    pub cal_frame_png: &'static str,
    /// Contacts mode (Phase 13 M6 step 2): the fixture contacts
    /// file passed to the `draccontacts-gui --live` child + PNG
    /// filename for the composited contacts frame; unused in other
    /// modes (set to placeholders there).
    pub contacts_path: Option<std::path::PathBuf>,
    pub contacts_frame_png: &'static str,
    /// Clipboard mode (Phase 13 M6 step 2): the fixture history
    /// file passed to the `dracclip-gui --live` child + PNG
    /// filename for the composited clipboard frame; unused in other
    /// modes (set to placeholders there).
    pub clip_history_path: Option<std::path::PathBuf>,
    pub clip_frame_png: &'static str,
    /// Font mode (Phase 13 M6 step 2): the fixture font dir passed
    /// to the `dracfont-gui --live` child + PNG filename for the
    /// composited font-viewer frame; unused in other modes (set to
    /// placeholders there).
    pub font_dir: Option<std::path::PathBuf>,
    pub font_frame_png: &'static str,
    /// Screenshots mode (Phase 13 M6 step 2): the fixture shots
    /// dir passed to the `dracshot-gui --live` child + PNG
    /// filename for the composited screenshots frame; unused in
    /// other modes (set to placeholders there).
    pub shot_dir: Option<std::path::PathBuf>,
    pub shot_frame_png: &'static str,
    /// Media mode (Phase 13 M6 step 2): the fixture media dir
    /// passed to the `dracmedia-gui --live` child + PNG filename
    /// for the composited media-player frame; unused in other
    /// modes (set to placeholders there).
    pub media_dir: Option<std::path::PathBuf>,
    pub media_frame_png: &'static str,
    /// PDF mode (Phase 13 M6 step 2): the fixture PDF passed to
    /// the `dracpdf-gui --live` child + PNG filename for the
    /// composited PDF-viewer frame; unused in other modes (set to
    /// placeholders there).
    pub pdf_file_path: Option<std::path::PathBuf>,
    pub pdf_frame_png: &'static str,
    /// Install mode (Phase 14 M2 step 2): the fixture sysfs +
    /// device roots passed to the `dracinstall-gui --live` child
    /// (via DRACINSTALL_GUI_SYS_ROOT / DRACINSTALL_GUI_DEV_ROOT)
    /// + PNG filenames for the composited installer Summary and
    /// Done frames; unused in other modes (set to placeholders
    /// there).
    pub install_sys_root: Option<std::path::PathBuf>,
    pub install_dev_root: Option<std::path::PathBuf>,
    pub install_frame_summary_png: &'static str,
    pub install_frame_done_png: &'static str,
}

/// Run the session test: compositor + test client + composited
/// screenshots, headless or through the DRM backend. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_session(config: SessionConfig) -> Result<(), String> {
    let display: Display<DracWm> = Display::new().map_err(|e| format!("Display::new: {e:?}"))?;
    let dh = display.handle();

    let compositor_state = CompositorState::new::<DracWm>(&dh);
    let xdg_shell_state = XdgShellState::new::<DracWm>(&dh);
    let layer_shell_state = WlrLayerShellState::new::<DracWm>(&dh);
    let shm_state = ShmState::new::<DracWm>(&dh, vec![]);
    let output_manager_state = OutputManagerState::new();
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(&dh, "seat0");
    let _keyboard = seat
        .add_keyboard(Default::default(), 200, 200)
        .map_err(|e| format!("add_keyboard: {e:?}"))?;
    let _pointer = seat.add_pointer();

    let output = config.output;
    output.create_global::<DracWm>(&dh);

    // Headless render target (same path as the M1 selftest): one leaked
    // buffer + one pixman Image for the whole session; readback goes
    // through Image::data() (see the M1 NOTE in main.rs). The DRM run
    // never binds this image — its frames go through the GBM swapchain —
    // but the buffer is still allocated at the session size.
    let width = config.width;
    let height = config.height;
    let pixels: &'static mut [u32] =
        Box::leak(vec![0u32; (width as usize) * (height as usize)].into_boxed_slice());
    let image = pixman::Image::from_slice_mut(
        pixman::FormatCode::A8R8G8B8,
        width as usize,
        height as usize,
        pixels,
        (width as usize) * 4,
        false,
    )
    .map_err(|_| "pixman Image::from_slice_mut failed".to_string())?;
    let renderer = PixmanRenderer::new().map_err(|e| format!("PixmanRenderer::new: {e:?}"))?;

    let mut space: Space<Window> = Space::default();
    space.map_output(&output, (0, 0));

    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let state = DracWm {
        compositor_state,
        xdg_shell_state,
        layer_shell_state,
        shm_state,
        seat_state,
        output_manager_state,
        seat,
        space,
        layer_surfaces: Vec::new(),
        layer_mapped: Vec::new(),
        lock_surface: None,
        layer_commits: 0,
        layer_is_lock: false,
        lock_active: false,
        output,
        width,
        height,
        pointer_pos: Point::<f64, Logical>::from((width as f64 / 2.0, height as f64 / 2.0)),
        renderer,
        image,
        serial_counter: 0,
        test: TestState {
            mode: config.mode,
            phase: match config.mode {
                TestMode::Session | TestMode::Lock => TestPhase::WaitMap,
                TestMode::Greeter => TestPhase::WaitLayerMap,
                TestMode::Desk => TestPhase::WaitDeskMap,
                TestMode::Fm => TestPhase::WaitFmMap,
                TestMode::Term => TestPhase::WaitTermMap,
                TestMode::Store => TestPhase::WaitStoreMap,
                TestMode::Calc => TestPhase::WaitCalcMap,
                TestMode::Edit => TestPhase::WaitEditMap,
                TestMode::Image => TestPhase::WaitImageMap,
                TestMode::Archive => TestPhase::WaitArchiveMap,
                TestMode::Task => TestPhase::WaitTaskMap,
                TestMode::Log => TestPhase::WaitLogMap,
                TestMode::Disk => TestPhase::WaitDiskMap,
                TestMode::Update => TestPhase::WaitUpdateMap,
                TestMode::Backup => TestPhase::WaitBackupMap,
                TestMode::Keychain => TestPhase::WaitKeychainMap,
                TestMode::Net => TestPhase::WaitNetMap,
                TestMode::Cal => TestPhase::WaitCalMap,
                TestMode::Contacts => TestPhase::WaitContactsMap,
                TestMode::Clip => TestPhase::WaitClipMap,
                TestMode::Font => TestPhase::WaitFontMap,
                TestMode::Shot => TestPhase::WaitShotMap,
                TestMode::Media => TestPhase::WaitMediaMap,
                TestMode::Pdf => TestPhase::WaitPdfMap,
                TestMode::Install => TestPhase::WaitInstallMap,
                TestMode::LiveDesktop => TestPhase::WaitLiveDesktopMap,
            },
            after_flip: TestPhase::WaitUnmap,
            frame1_png: config.frame1_png,
            frame2_png: config.frame2_png,
            lock_frame_png: config.lock_frame_png,
            greeter_keys: match config.mode {
                TestMode::Session
                | TestMode::Desk
                | TestMode::Fm
                | TestMode::Term
                | TestMode::Store
                | TestMode::Calc
                | TestMode::Edit
                | TestMode::Image
                | TestMode::Archive
                | TestMode::Task
                | TestMode::Log
                | TestMode::Disk
                | TestMode::Update
                | TestMode::Backup
                | TestMode::Keychain
                | TestMode::Net
                | TestMode::Cal
                | TestMode::Contacts
                | TestMode::Clip
                | TestMode::Font
                | TestMode::Shot
                | TestMode::Media
                | TestMode::Pdf
                | TestMode::Install
                | TestMode::LiveDesktop => Vec::new(),
                TestMode::Greeter | TestMode::Lock => GREETER_PASSWORD_EVDEV.to_vec(),
            },
            greeter_key_index: 0,
            desk_keys: match config.mode {
                TestMode::Desk => DESK_QUERY_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            desk_key_index: 0,
            desk_marker: config.desk_marker.clone(),
            fm_keys: match config.mode {
                TestMode::Fm => FM_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            fm_key_index: 0,
            fm_dir: config.fm_dir.clone(),
            fm_frame_docs_png: config.fm_frame_docs_png,
            fm_frame_root_png: config.fm_frame_root_png,
            fm_key_baseline: 0,
            term_keys: match config.mode {
                TestMode::Term => TERM_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            term_key_index: 0,
            term_exit_keys: match config.mode {
                TestMode::Term => TERM_EXIT_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            term_exit_key_index: 0,
            term_frame_png: config.term_frame_png,
            store_keys: match config.mode {
                TestMode::Store => STORE_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            store_key_index: 0,
            store_frame_png: config.store_frame_png,
            calc_keys: match config.mode {
                TestMode::Calc => CALC_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            calc_key_index: 0,
            calc_frame_png: config.calc_frame_png,
            edit_keys: match config.mode {
                TestMode::Edit => EDIT_TYPE_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            edit_key_index: 0,
            edit_frame_png: config.edit_frame_png,
            image_keys: match config.mode {
                TestMode::Image => IMAGE_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            image_key_index: 0,
            image_frame_png: config.image_frame_png,
            archive_keys: match config.mode {
                TestMode::Archive => ARCHIVE_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            archive_key_index: 0,
            archive_frame_png: config.archive_frame_png,
            task_keys: match config.mode {
                TestMode::Task => TASK_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            task_key_index: 0,
            task_frame_png: config.task_frame_png,
            log_keys: match config.mode {
                TestMode::Log => LOG_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            log_key_index: 0,
            log_frame_png: config.log_frame_png,
            disk_keys: match config.mode {
                TestMode::Disk => DISK_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            disk_key_index: 0,
            disk_frame_png: config.disk_frame_png,
            update_keys: match config.mode {
                TestMode::Update => UPDATE_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            update_key_index: 0,
            update_frame_png: config.update_frame_png,
            backup_keys: match config.mode {
                TestMode::Backup => BACKUP_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            backup_key_index: 0,
            backup_frame_png: config.backup_frame_png,
            keychain_keys: match config.mode {
                TestMode::Keychain => KEYCHAIN_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            keychain_key_index: 0,
            keychain_frame_png: config.keychain_frame_png,
            net_keys: match config.mode {
                TestMode::Net => NET_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            net_key_index: 0,
            net_frame_png: config.net_frame_png,
            cal_keys: match config.mode {
                TestMode::Cal => CAL_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            cal_key_index: 0,
            cal_frame_png: config.cal_frame_png,
            contacts_keys: match config.mode {
                TestMode::Contacts => CONTACTS_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            contacts_key_index: 0,
            contacts_frame_png: config.contacts_frame_png,
            clip_keys: match config.mode {
                TestMode::Clip => CLIP_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            clip_key_index: 0,
            clip_frame_png: config.clip_frame_png,
            font_keys: match config.mode {
                TestMode::Font => FONT_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            font_key_index: 0,
            font_frame_png: config.font_frame_png,
            shot_keys: match config.mode {
                TestMode::Shot => SHOT_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            shot_key_index: 0,
            shot_frame_png: config.shot_frame_png,
            media_keys: match config.mode {
                TestMode::Media => MEDIA_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            media_key_index: 0,
            media_frame_png: config.media_frame_png,
            pdf_keys: match config.mode {
                TestMode::Pdf => PDF_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            pdf_key_index: 0,
            pdf_frame_png: config.pdf_frame_png,
            install_keys: match config.mode {
                TestMode::Install => INSTALL_KEYS_EVDEV.to_vec(),
                _ => Vec::new(),
            },
            install_key_index: 0,
            install_frame_summary_png: config.install_frame_summary_png,
            install_frame_done_png: config.install_frame_done_png,
            live_desk_exited: false,
            live_last_frame: Instant::now(),
            side_round: 0,
            desk_side_done: false,
            side_notif_png: config.side_notif_png,
            side_qs_png: config.side_qs_png,
            desk_after_png: config.desk_after_png,
            handoff_dir: config.handoff_dir.clone(),
            lock_spawn_requested: false,
            lock_client_spawned: false,
            lock_key_baseline: 0,
            grab_key_baseline: 0,
            grab_ptr_baseline: 0,
            grab_sent_at: None,
            float_close_sent: false,
            grab_sent: false,
            clear_sent: false,
            input_again_key_baseline: 0,
            input_again_ptr_baseline: 0,
            deadline_secs: config.deadline_secs,
            started: Instant::now(),
            phase_started: Instant::now(),
            client_lines: Vec::new(),
            lines: Arc::clone(&lines),
            done: false,
            outcome: None,
        },
    };

    let mut event_loop: EventLoop<LoopData> =
        EventLoop::try_new().map_err(|e| format!("EventLoop::try_new: {e:?}"))?;
    let handle = event_loop.handle();
    handle
        .insert_source(
            ListeningSocketSource::with_name("dracwm-0")
                .map_err(|e| format!("ListeningSocketSource: {e:?}"))?,
            |stream, _, data: &mut LoopData| match data
                .display
                .handle()
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                Ok(_) => println!("SESSION-TEST: client connected"),
                Err(e) => eprintln!("SESSION-TEST: insert_client failed: {e:?}"),
            },
        )
        .map_err(|e| format!("insert ListeningSocketSource: {e:?}"))?;
    handle
        .insert_source(Timer::immediate(), |_, _, data: &mut LoopData| {
            data.state.tick(data.drm.as_mut());
            TimeoutAction::ToDuration(Duration::from_millis(100))
        })
        .map_err(|e| format!("insert timer: {e:?}"))?;

    // DRM run: the page-flip event source drives frame_submitted() on the
    // backend (and through it the frame callbacks), so the state machine's
    // WaitFlip phase can prove the queued frame really reached scanout.
    let mut drm_backend = None;
    if let Some((backend, notifier)) = config.drm {
        drm_backend = Some(backend);
        handle
            .insert_source(notifier, |event, _, data: &mut LoopData| match event {
                DrmEvent::VBlank(crtc) => {
                    println!("DRM-VBLANK crtc={crtc:?}");
                    if let Some(drm) = data.drm.as_mut() {
                        if let Err(e) = drm.on_vblank(&mut data.state) {
                            eprintln!("DRM-VBLANK-FAIL: {e}");
                            data.state.fail(format!("page flip handling: {e}"));
                        }
                    }
                }
                DrmEvent::Error(e) => {
                    eprintln!("DRM-EVENT-ERROR: {e:?}");
                    if let Some(drm) = data.drm.as_mut() {
                        drm.error = Some(format!("{e:?}"));
                    }
                }
            })
            .map_err(|e| format!("insert DrmDeviceNotifier: {e:?}"))?;
    }

    // LiveDesktop only (Phase 14 M4a): the real libinput input
    // backend, over the DRM session's seat. Session tests (headless
    // and DRM) never get it — their input stays synthetic, so no
    // test outcome can change. A backend that cannot be created
    // fails the run here: run_live_desktop reports it as one
    // LIVE-DESKTOP-FAIL line with a non-zero exit.
    if config.mode == TestMode::LiveDesktop {
        let session = drm_backend
            .as_ref()
            .and_then(|d| d.libseat_session())
            .ok_or_else(|| {
                "libinput backend needs a libseat session; the DRM device was opened directly (no seat)"
                    .to_string()
            })?;
        let backend = crate::input_backend::create_libinput_backend(session)?;
        handle
            .insert_source(backend, |event, _, data: &mut LoopData| {
                data.state.handle_libinput_event(event);
            })
            .map_err(|e| format!("insert LibinputInputBackend: {e:?}"))?;
    }

    // Spawn the test client AFTER the socket exists, so its first connect
    // cannot race the bind. Session mode spawns the xdg test client;
    // greeter mode spawns `dracgreeter --live --fixture` (same target
    // dir as this binary; both crates are built by the test command).
    // Desk mode spawns `dracdesk --live --apps-dir <dir>` (the dir
    // holds the test's .desktop files, one of them a marker app).
    // Fm mode spawns `dracfm-gui --live --dir <dir>` (the dir holds
    // the test's fixture tree). Lock mode spawns the xdg test client
    // first and `draclock --live --fixture` mid-run (SpawnLock phase);
    // the greeter test's handoff-dir comment below applies to greeter
    // mode only.
    // Greeter mode also passes `--handoff-dir`: the greeter writes its
    // session request there on auth (M4 step 3), and the test verifies
    // it after GREETER-AUTH-OK.
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut greeter_args = vec![
        "--live".to_string(),
        "--fixture".to_string(),
        "--exit-after".to_string(),
        config.client_exit_after.to_string(),
    ];
    if let Some(dir) = &config.handoff_dir {
        greeter_args.push("--handoff-dir".to_string());
        greeter_args.push(dir.to_string_lossy().into_owned());
    }
    let (client_exe, client_args): (std::path::PathBuf, Vec<String>) = match config.mode {
        TestMode::Session | TestMode::Lock => (
            exe.with_file_name("dracwm-test-client"),
            vec![
                "--window".to_string(),
                "tile:2e6fe2".to_string(),
                "--window".to_string(),
                "tile:e2482e".to_string(),
                "--window".to_string(),
                "float:3fae6a".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::Greeter => (exe.with_file_name("dracgreeter"), greeter_args),
        TestMode::Desk => {
            let apps_dir = config
                .desk_apps_dir
                .clone()
                .ok_or("desk test has no apps directory configured")?;
            (
                exe.with_file_name("dracdesk"),
                vec![
                    "--live".to_string(),
                    "--apps-dir".to_string(),
                    apps_dir.to_string_lossy().into_owned(),
                    "--fixture".to_string(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Fm => {
            let fm_dir = config
                .fm_dir
                .clone()
                .ok_or("fm test has no fixture directory configured")?;
            (
                exe.with_file_name("dracfm-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    fm_dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Term => (
            exe.with_file_name("dracterm"),
            vec![
                "--live".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::Store => {
            let index_path = config
                .store_index_path
                .clone()
                .ok_or("store test has no index file configured")?;
            let root_path = config
                .store_root_path
                .clone()
                .ok_or("store test has no installed root configured")?;
            (
                exe.with_file_name("dracstore-gui"),
                vec![
                    "--live".to_string(),
                    "--index".to_string(),
                    index_path.to_string_lossy().into_owned(),
                    "--installed-root".to_string(),
                    root_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Calc => (
            exe.with_file_name("draccalc-gui"),
            vec![
                "--live".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::Edit => {
            let file_path = config
                .edit_file_path
                .clone()
                .ok_or("edit test has no fixture file configured")?;
            (
                exe.with_file_name("dracedit-gui"),
                vec![
                    "--live".to_string(),
                    "--file".to_string(),
                    file_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Image => {
            let file_path = config
                .image_file_path
                .clone()
                .ok_or("image test has no fixture file configured")?;
            (
                exe.with_file_name("dracimage-gui"),
                vec![
                    "--live".to_string(),
                    "--file".to_string(),
                    file_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Archive => {
            let file_path = config
                .archive_file_path
                .clone()
                .ok_or("archive test has no fixture tar configured")?;
            let extract_dir = config
                .archive_extract_dir
                .clone()
                .ok_or("archive test has no extract dir configured")?;
            (
                exe.with_file_name("dracarchive-gui"),
                vec![
                    "--live".to_string(),
                    "--file".to_string(),
                    file_path.to_string_lossy().into_owned(),
                    "--extract-dir".to_string(),
                    extract_dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Task => (
            exe.with_file_name("dractask-gui"),
            vec![
                "--live".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::Log => {
            let file_path = config
                .log_file_path
                .clone()
                .ok_or("log test has no fixture log configured")?;
            (
                exe.with_file_name("draclog-gui"),
                vec![
                    "--live".to_string(),
                    "--file".to_string(),
                    file_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Disk => (
            exe.with_file_name("dracdisk-gui"),
            vec![
                "--live".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::Update => {
            let index_path = config
                .update_index_path
                .clone()
                .ok_or("update test has no fixture index configured")?;
            let root_path = config
                .update_root_path
                .clone()
                .ok_or("update test has no installed root configured")?;
            (
                exe.with_file_name("dracupdate-gui"),
                vec![
                    "--live".to_string(),
                    "--index".to_string(),
                    index_path.to_string_lossy().into_owned(),
                    "--root".to_string(),
                    root_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Backup => {
            let dir = config
                .backup_dir
                .clone()
                .ok_or("backup test has no snapshots dir configured")?;
            (
                exe.with_file_name("dracbackup-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Keychain => {
            let vault_path = config
                .keychain_vault_path
                .clone()
                .ok_or("keychain test has no fixture vault configured")?;
            (
                exe.with_file_name("drackey-gui"),
                vec![
                    "--live".to_string(),
                    "--vault".to_string(),
                    vault_path.to_string_lossy().into_owned(),
                    "--password".to_string(),
                    "dracos-keychain-test".to_string(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Net => {
            let dir = config
                .net_dir
                .clone()
                .ok_or("net test has no fixture profile dir configured")?;
            (
                exe.with_file_name("dracnet-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Cal => {
            let events_path = config
                .cal_events_path
                .clone()
                .ok_or("cal test has no fixture events file configured")?;
            (
                exe.with_file_name("draccal-gui"),
                vec![
                    "--live".to_string(),
                    "--events".to_string(),
                    events_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Contacts => {
            let contacts_path = config
                .contacts_path
                .clone()
                .ok_or("contacts test has no fixture contacts file configured")?;
            (
                exe.with_file_name("draccontacts-gui"),
                vec![
                    "--live".to_string(),
                    "--contacts".to_string(),
                    contacts_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Clip => {
            let history_path = config
                .clip_history_path
                .clone()
                .ok_or("clip test has no fixture history file configured")?;
            (
                exe.with_file_name("dracclip-gui"),
                vec![
                    "--live".to_string(),
                    "--history".to_string(),
                    history_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Font => {
            let dir = config
                .font_dir
                .clone()
                .ok_or("font test has no fixture font dir configured")?;
            (
                exe.with_file_name("dracfont-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Shot => {
            let dir = config
                .shot_dir
                .clone()
                .ok_or("shot test has no fixture shots dir configured")?;
            (
                exe.with_file_name("dracshot-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Media => {
            let dir = config
                .media_dir
                .clone()
                .ok_or("media test has no fixture media dir configured")?;
            (
                exe.with_file_name("dracmedia-gui"),
                vec![
                    "--live".to_string(),
                    "--dir".to_string(),
                    dir.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Pdf => {
            let file_path = config
                .pdf_file_path
                .clone()
                .ok_or("pdf test has no fixture PDF configured")?;
            (
                exe.with_file_name("dracpdf-gui"),
                vec![
                    "--live".to_string(),
                    "--file".to_string(),
                    file_path.to_string_lossy().into_owned(),
                    "--exit-after".to_string(),
                    config.client_exit_after.to_string(),
                ],
            )
        }
        TestMode::Install => (
            exe.with_file_name("dracinstall-gui"),
            vec![
                "--live".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ],
        ),
        TestMode::LiveDesktop => {
            // The desk shell is the primary client; the installer is
            // spawned separately below (second Child). No --fixture:
            // the live media reads the real applications dir. The
            // --exit-after bound is the decade constant, not
            // client_exit_after (unused in this mode) — the session
            // ends by signal, never by a client timeout.
            // --no-launcher: the installer toplevel is the session's
            // foreground window at boot — a fullscreen launcher
            // surface would hide it (guest run 1 proved exactly
            // that: the READY frame showed the launcher, not the
            // installer).
            let apps_dir = config
                .desk_apps_dir
                .clone()
                .ok_or("live desktop has no apps directory configured")?;
            (
                exe.with_file_name("dracdesk"),
                vec![
                    "--live".to_string(),
                    "--apps-dir".to_string(),
                    apps_dir.to_string_lossy().into_owned(),
                    "--no-launcher".to_string(),
                    "--exit-after".to_string(),
                    LIVE_DESKTOP_EXIT_AFTER_SECS.to_string(),
                ],
            )
        }
    };
    // Install mode only (Phase 14 M2): the fake-install hook +
    // the fixture sysfs/dev roots, as child env — the live client
    // reads them (contract items 3–4); the fixture roots are
    // validated here so a misconfigured run fails before spawn,
    // not at a 20 s map timeout.
    let client_env: Vec<(String, String)> = match config.mode {
        TestMode::Install => {
            let sys_root = config
                .install_sys_root
                .clone()
                .ok_or("install test has no fixture sys root configured")?;
            let dev_root = config
                .install_dev_root
                .clone()
                .ok_or("install test has no fixture dev root configured")?;
            vec![
                ("DRACINSTALL_GUI_FAKE_INSTALL".to_string(), "1".to_string()),
                (
                    "DRACINSTALL_GUI_SYS_ROOT".to_string(),
                    sys_root.to_string_lossy().into_owned(),
                ),
                (
                    "DRACINSTALL_GUI_DEV_ROOT".to_string(),
                    dev_root.to_string_lossy().into_owned(),
                ),
            ]
        }
        _ => Vec::new(),
    };
    let mut child: Child = Command::new(&client_exe)
        .args(&client_args)
        .env("WAYLAND_DISPLAY", "dracwm-0")
        .envs(client_env)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("spawning test client {client_exe:?}: {e}"))?;
    let child_stdout = child.stdout.take().ok_or("test client stdout not piped")?;
    {
        let lines = Arc::clone(&lines);
        std::thread::spawn(move || {
            let reader = BufReader::new(child_stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        println!("CLIENT: {l}");
                        lines.lock().unwrap().push(l);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // LiveDesktop mode only (Phase 14 M3): the installer is a second
    // client — the primary above is the desk shell. Same env
    // (WAYLAND_DISPLAY=dracwm-0, no fake-install hook: the live media
    // runs the real engine path), same stdout capture into the shared
    // lines vec. Spawned here, not mid-run, so both clients map
    // together and WaitLiveDesktopMap can wait on both.
    let mut install_child: Option<Child> = None;
    if config.mode == TestMode::LiveDesktop {
        let install_exe = exe.with_file_name("dracinstall-gui");
        let install_args = vec![
            "--live".to_string(),
            "--exit-after".to_string(),
            LIVE_DESKTOP_EXIT_AFTER_SECS.to_string(),
        ];
        match Command::new(&install_exe)
            .args(&install_args)
            .env("WAYLAND_DISPLAY", "dracwm-0")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        {
            Ok(mut install) => {
                if let Some(stdout) = install.stdout.take() {
                    let lines = Arc::clone(&lines);
                    std::thread::spawn(move || {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines() {
                            match line {
                                Ok(l) => {
                                    println!("CLIENT: {l}");
                                    lines.lock().unwrap().push(l);
                                }
                                Err(_) => break,
                            }
                        }
                    });
                }
                install_child = Some(install);
                println!("SESSION-TEST: dracinstall-gui child spawned");
            }
            Err(e) => {
                return Err(format!("spawning dracinstall-gui {install_exe:?}: {e}"));
            }
        }
    }

    // Lock mode: the draclock child is spawned mid-run, when the tick
    // sets lock_spawn_requested (after the session frame validated).
    // The tick cannot own the Child handle, so the run loop spawns it
    // here and kills it with the test client at the end.
    let mut lock_child: Option<Child> = None;
    let mut loop_data = LoopData {
        state,
        display,
        drm: drm_backend,
    };
    while !loop_data.state.test.done {
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut loop_data)
            .map_err(|e| format!("event_loop.dispatch: {e:?}"))?;
        loop_data
            .display
            .dispatch_clients(&mut loop_data.state)
            .map_err(|e| format!("display.dispatch_clients: {e:?}"))?;
        loop_data
            .display
            .flush_clients()
            .map_err(|e| format!("display.flush_clients: {e:?}"))?;
        // Reap a client that died mid-run: a shell killed while the
        // session is still up must not linger as a zombie until the
        // session ends (Phase 12 M6 break-it case 1). try_wait reaps
        // the child and caches the status, so the final wait() below
        // stays safe (it returns the cached status, never waitpid on
        // a reaped pid).
        let client_exited = child.try_wait().map(|s| s.is_some()).unwrap_or(false);
        if let Some(lock) = lock_child.as_mut() {
            let _ = lock.try_wait();
        }
        if let Some(install) = install_child.as_mut() {
            let _ = install.try_wait();
        }
        // LiveDesktop only: a dead desk shell ends the run (the tick
        // fails on this flag); the installer exiting is not fatal.
        if client_exited && loop_data.state.test.mode == TestMode::LiveDesktop {
            loop_data.state.test.live_desk_exited = true;
        }
        if loop_data.state.test.lock_spawn_requested && !loop_data.state.test.lock_client_spawned {
            loop_data.state.test.lock_client_spawned = true;
            let lock_exe = exe.with_file_name("draclock");
            let lock_args = vec![
                "--live".to_string(),
                "--fixture".to_string(),
                "--exit-after".to_string(),
                config.client_exit_after.to_string(),
            ];
            match Command::new(&lock_exe)
                .args(&lock_args)
                .env("WAYLAND_DISPLAY", "dracwm-0")
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
            {
                Ok(mut lock) => {
                    if let Some(stdout) = lock.stdout.take() {
                        let lines = Arc::clone(&loop_data.state.test.lines);
                        std::thread::spawn(move || {
                            let reader = BufReader::new(stdout);
                            for line in reader.lines() {
                                match line {
                                    Ok(l) => {
                                        println!("CLIENT: {l}");
                                        lines.lock().unwrap().push(l);
                                    }
                                    Err(_) => break,
                                }
                            }
                        });
                    }
                    lock_child = Some(lock);
                    println!("SESSION-TEST: draclock child spawned");
                }
                Err(e) => {
                    loop_data
                        .state
                        .fail(format!("spawning draclock {lock_exe:?}: {e}"));
                }
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    if let Some(mut lock) = lock_child {
        let _ = lock.kill();
        let _ = lock.wait();
    }
    if let Some(mut install) = install_child {
        let _ = install.kill();
        let _ = install.wait();
    }

    match loop_data.state.test.outcome {
        Some(TestOutcome::Ok) => {
            println!("SESSION-TEST-OK");
            Ok(())
        }
        Some(TestOutcome::Failed(reason)) => Err(format!("session test failed: {reason}")),
        None => Err("session test ended without an outcome".to_string()),
    }
}

/// Run the M2 session test: compositor + test client + composited
/// screenshots, headless. Returns Ok on `SESSION-TEST-OK`.
pub fn run_session_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m2-composited.png",
        frame2_png: "frame-m2-after-unmap.png",
        lock_frame_png: "frame-m2-lock-unused.png",
        client_exit_after: 75,
        deadline_secs: 90,
        drm: None,
        mode: TestMode::Session,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the M4 step-2 greeter test: compositor + `dracgreeter --live
/// --fixture` as a layer-shell client — the greeter maps fullscreen,
/// receives keyboard focus, the compositor types the fixture password,
/// the composited greeter frame is validated, Enter is sent, and the
/// greeter must report GREETER-AUTH-OK. Step 3 adds the handoff
/// check: the greeter writes its session request into a scratch
/// directory, and the test verifies the file (magic, user=alice,
/// mode 0600) before declaring success. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_greeter_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name) so the guest
    // driver can find the request file too; cleaned before each run.
    let handoff_dir = std::env::temp_dir().join("dracgreeter-handoff");
    let _ = std::fs::remove_dir_all(&handoff_dir);
    std::fs::create_dir_all(&handoff_dir)
        .map_err(|e| format!("cannot create handoff dir {}: {e}", handoff_dir.display()))?;
    println!("GREETER-HANDOFF-DIR={}", handoff_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m4-greeter-live.png",
        frame2_png: "frame-m4-greeter-live-after.png",
        lock_frame_png: "frame-m4-lock-unused.png",
        client_exit_after: 75,
        deadline_secs: 90,
        drm: None,
        mode: TestMode::Greeter,
        handoff_dir: Some(handoff_dir),
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the M5 step-2 lock test: the full M2 session first (test client,
/// tiling + floating layout, synthetic input, composited frame 1), then
/// `draclock --live --fixture` maps over it on the Overlay layer:
/// the grab pins input to the lock, a session window closes while
/// locked without dropping the lock layer, synthetic input to the
/// session is dropped (lock echoes, session silent), the fixture
/// password unlocks it, the layer unmaps, and the session receives
/// input again (frame 2 proves the windows are back). Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_lock_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5-lock-session.png",
        frame2_png: "frame-m5-lock-after-unlock.png",
        lock_frame_png: "frame-m5-lock-live.png",
        client_exit_after: 140,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Lock,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 12 desk test: compositor + `dracdesk --live
/// --fixture` as a layer-shell client — the panel (48 px strip) and
/// the launcher (fullscreen) map, the compositor types the query
/// "mark", the composited frame is validated (panel + filtered
/// launcher: only the Marker tile). Then the M2 step-2 rounds: F2
/// opens the notification centre (validated composited frame), Escape
/// closes it, F3 opens quick settings (validated), Escape closes it,
/// the launcher frame is validated again (the focus-restoration
/// proof), Enter is sent, and the launch is proven by the marker
/// file the launched app writes — not by the shell's word alone.
/// Returns Ok on `SESSION-TEST-OK`.
pub fn run_desk_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Two apps: Marker (whose Exec writes the marker file)
    // and Settings (which the query must filter OUT — if the filter
    // leaks, Enter launches the wrong app and no marker appears).
    let desk_dir = std::env::temp_dir().join("dracdesk-desk-test");
    let _ = std::fs::remove_dir_all(&desk_dir);
    let apps_dir = desk_dir.join("applications");
    std::fs::create_dir_all(&apps_dir)
        .map_err(|e| format!("cannot create apps dir {}: {e}", apps_dir.display()))?;
    let marker = desk_dir.join("marker-ran");
    let script = desk_dir.join("marker.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display()))
        .map_err(|e| format!("cannot write marker script: {e}"))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot chmod marker script: {e}"))?;
    }
    std::fs::write(
        apps_dir.join("marker.desktop"),
        format!("[Desktop Entry]\nName=Marker\nExec={}\n", script.display()),
    )
    .map_err(|e| format!("cannot write marker.desktop: {e}"))?;
    std::fs::write(
        apps_dir.join("settings.desktop"),
        "[Desktop Entry]\nName=Settings\nExec=dracsettings-gui\n",
    )
    .map_err(|e| format!("cannot write settings.desktop: {e}"))?;
    println!("DESK-TEST-DIR={}", desk_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m1-desk-live.png",
        frame2_png: "frame-m1-desk-live-after.png",
        lock_frame_png: "frame-m1-desk-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Desk,
        handoff_dir: None,
        desk_apps_dir: Some(apps_dir),
        desk_marker: Some(marker),
        side_notif_png: "frame-m2-side-notif.png",
        side_qs_png: "frame-m2-side-qs.png",
        desk_after_png: "frame-m2-side-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 12 M3 step-2 fm test: compositor + `dracfm-gui
/// --live --dir <fixture>` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor sends Down,
/// Up, Enter (selection to `empty`, back to `docs`, Enter enters
/// `docs` — the path is proven by the client's FM-PATH line), the
/// composited docs frame is validated, BackSpace returns to the
/// fixture root (proven by FM-PATH), the composited root frame is
/// validated, Escape closes the window (FM-CLOSED). Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_fm_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same tree as the step-1 selftest fixture: docs/ +
    // src/ + empty/, files of known sizes, a symlink to a directory,
    // a broken symlink, a hidden file (hidden from the default
    // listing). The root listing is 7 visible entries, docs has 2.
    let fm_dir = std::env::temp_dir().join("dracfm-gui-fm-test");
    let _ = std::fs::remove_dir_all(&fm_dir);
    for d in ["docs", "src", "empty"] {
        std::fs::create_dir_all(fm_dir.join(d))
            .map_err(|e| format!("cannot create {}: {e}", fm_dir.join(d).display()))?;
    }
    let write = |rel: &str, bytes: &[u8]| -> Result<(), String> {
        std::fs::write(fm_dir.join(rel), bytes)
            .map_err(|e| format!("cannot write {}: {e}", fm_dir.join(rel).display()))
    };
    write("docs/readme.txt", &vec![b'x'; 1200])?;
    write("docs/notes.md", &vec![b'x'; 300])?;
    write("src/main.rs", &vec![b'x'; 500])?;
    write("photo.png", &vec![0u8; 2048])?;
    write("README", b"hello world\n")?;
    write(".hidden", b"secret\n")?;
    {
        use std::os::unix::fs::symlink;
        symlink("docs", fm_dir.join("link-to-docs"))
            .map_err(|e| format!("cannot symlink link-to-docs: {e}"))?;
        symlink("missing-target", fm_dir.join("broken"))
            .map_err(|e| format!("cannot symlink broken: {e}"))?;
    }
    println!("FM-TEST-DIR={}", fm_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m3-fm-unused1.png",
        frame2_png: "frame-m3-fm-unused2.png",
        lock_frame_png: "frame-m3-fm-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Fm,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: Some(fm_dir),
        fm_frame_docs_png: "frame-m3-fm-live-docs.png",
        fm_frame_root_png: "frame-m3-fm-live.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 12 M4 step-2 term test: compositor +
/// `dracterm --live` as an xdg-shell toplevel client — the window
/// maps at its tiled layout size, the compositor types
/// `echo hello-termtest` + Return (the marker is proven by the
/// client's TERM-LINE, never by the frame alone), the composited
/// terminal frame is validated, `exit` + Return is typed, and the
/// shell's exit (TERM-CHILD-EXIT) ends the test. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_term_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m4-term-unused1.png",
        frame2_png: "frame-m4-term-unused2.png",
        lock_frame_png: "frame-m4-term-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Term,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-m4-term-live.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 12 M5 step-2 store test: compositor +
/// `dracstore-gui --live --index <fixture> --installed-root
/// <fixture>` as an xdg-shell toplevel client — the window maps at
/// its tiled layout size, the compositor types the query "desk"
/// (the row proof is the client's STORE-ROW naming `dracdesk`,
/// never the frame alone), the composited store frame is validated,
/// Escape closes the window (STORE-CLOSED). Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_store_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same 5 packages / 2 installed records as the step-1
    // selftest fixture, built with dracpkg's own renderers so the
    // bytes are repo-real: dracnet is installed older (update),
    // hello-drac is installed at the index version, the rest are
    // not installed.
    let store_dir = std::env::temp_dir().join("dracstore-gui-store-test");
    let _ = std::fs::remove_dir_all(&store_dir);
    let installed_dir = store_dir.join("root").join("var/lib/dracpkg/installed");
    std::fs::create_dir_all(&installed_dir).map_err(|e| {
        format!(
            "cannot create installed dir {}: {e}",
            installed_dir.display()
        )
    })?;
    let pkg = |name: &str, version: &str, size: u64, c: char| dracpkg::repo::IndexPackage {
        name: name.to_string(),
        version: dracpkg::version::Version::parse(version).unwrap(),
        arch: dracpkg::manifest::Arch::X86_64,
        file: format!("pool/{name}_{version}_x86_64.drac"),
        sha256: c.to_string().repeat(64),
        size,
    };
    let index = dracpkg::repo::RepoIndex {
        repo: "dracos".to_string(),
        channel: "stable".to_string(),
        arch: dracpkg::manifest::Arch::X86_64,
        generated: "2026-12-01".to_string(),
        packages: vec![
            pkg("dracdesk", "0.3.0", 1_258_291, 'a'),
            pkg("dracfm-gui", "0.2.0", 2048, 'b'),
            pkg("dracnet", "0.9.1", 475, 'c'),
            pkg("dracsh", "1.0.0", 307_200, 'd'),
            pkg("hello-drac", "0.1.0", 475, 'e'),
        ],
    };
    let index_path = store_dir.join("index.json");
    std::fs::write(&index_path, dracpkg::repo::render_index(&index))
        .map_err(|e| format!("cannot write index {}: {e}", index_path.display()))?;
    let installed = |name: &str, version: &str| dracpkg::install::InstalledPackage {
        name: name.to_string(),
        version: dracpkg::version::Version::parse(version).unwrap(),
        arch: dracpkg::manifest::Arch::X86_64,
        group: None,
        depends: vec![],
        provides: vec![],
        files: vec![],
    };
    for (name, version) in [("dracnet", "0.9.0"), ("hello-drac", "0.1.0")] {
        let path = installed_dir.join(format!("{name}.db"));
        std::fs::write(
            &path,
            dracpkg::install::render_db(&installed(name, version)),
        )
        .map_err(|e| format!("cannot write record {}: {e}", path.display()))?;
    }
    println!("STORE-TEST-DIR={}", store_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5-store-unused1.png",
        frame2_png: "frame-m5-store-unused2.png",
        lock_frame_png: "frame-m5-store-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Store,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: Some(index_path),
        store_root_path: Some(store_dir.join("root")),
        store_frame_png: "frame-m5-store-live.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M2 step-2 calc test: compositor +
/// `draccalc-gui --live` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor types
/// `9-4/2=` on the main row (the state proof is the client's
/// CALC-STATE with result 7, never the frame alone), the
/// composited calculator frame is validated, Escape closes the
/// window (CALC-CLOSED). Returns Ok on `SESSION-TEST-OK`.
pub fn run_calc_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m2a-calc-unused1.png",
        frame2_png: "frame-m2a-calc-unused2.png",
        lock_frame_png: "frame-m2a-calc-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Calc,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-m2a-calc-live.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M2 step-2 edit test: compositor +
/// `dracedit-gui --live --file <fixture>` as an xdg-shell toplevel
/// client — the window maps at its tiled layout size, the
/// compositor types `hi` at the cursor, then the Ctrl+S chord
/// (hold Control, press `s`, release Control), the state proof is
/// the client's EDIT-STATE with text `hialpha` and dirty=false,
/// the composited editor frame is validated, Escape closes the
/// window (EDIT-CLOSED), and this function then reads the fixture
/// file back to prove the save landed on disk. Returns Ok on
/// `SESSION-TEST-OK` + the file check.
pub fn run_edit_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. One 3-line fixture file; the client types `hi` at
    // (0,0) and saves, so the file must read `hialpha` afterwards.
    let edit_dir = std::env::temp_dir().join("dracedit-gui-edit-test");
    let _ = std::fs::remove_dir_all(&edit_dir);
    std::fs::create_dir_all(&edit_dir)
        .map_err(|e| format!("cannot create {}: {e}", edit_dir.display()))?;
    let file_path = edit_dir.join("note.txt");
    std::fs::write(&file_path, b"alpha\nbeta\ngamma\n")
        .map_err(|e| format!("cannot write fixture {}: {e}", file_path.display()))?;
    println!("EDIT-TEST-DIR={}", edit_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m2b-edit-unused1.png",
        frame2_png: "frame-m2b-edit-unused2.png",
        lock_frame_png: "frame-m2b-edit-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Edit,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: Some(file_path.clone()),
        edit_frame_png: "frame-m2b-edit-live.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    // The save proof: the file on disk must carry the typed text.
    // (The session already proved dirty=false in EDIT-STATE; this
    // proves the bytes really landed, through the real dracedit
    // atomic save.)
    let after = std::fs::read(&file_path).map_err(|e| {
        format!(
            "cannot read fixture after test {}: {e}",
            file_path.display()
        )
    })?;
    if after != b"hialpha\nbeta\ngamma\n" {
        return Err(format!(
            "edit save proof failed: fixture is {:?}, expected \"hialpha\\nbeta\\ngamma\\n\"",
            String::from_utf8_lossy(&after)
        ));
    }
    println!("EDIT-TEST: fixture saved as hialpha (save proof)");
    Ok(())
}

/// Run the Phase 13 M3 step-2 image test: compositor +
/// `dracimage-gui --live --file <png>` as an xdg-shell toplevel
/// client — the window maps at its tiled layout size, the
/// compositor types `=` (zoom in to 100%) then `]` (next sibling,
/// the JPEG), the state proof is an IMAGE-STATE with zoom=100%
/// plus a last IMAGE-STATE on `gradient.jpg` index 1/2, the
/// composited image frame is validated (JPEG gradient, mid-grey
/// centre), Escape closes the window (IMAGE-CLOSED). Returns Ok
/// on `SESSION-TEST-OK`.
pub fn run_image_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Two fixtures, the same pair as the step-1 selftest:
    // a 320x240 PNG with four solid quadrants + a 160x120 JPEG
    // gradient — so `]` moves from the PNG to the JPEG.
    let image_dir = std::env::temp_dir().join("dracimage-gui-image-test");
    let _ = std::fs::remove_dir_all(&image_dir);
    std::fs::create_dir_all(&image_dir)
        .map_err(|e| format!("cannot create {}: {e}", image_dir.display()))?;
    let png_path = image_dir.join("quadrants.png");
    let jpg_path = image_dir.join("gradient.jpg");
    let mut png_img = image::RgbaImage::new(320, 240);
    for y in 0..240 {
        for x in 0..320 {
            let px = if x < 160 && y < 120 {
                [255, 0, 0, 255]
            } else if x >= 160 && y < 120 {
                [0, 255, 0, 255]
            } else if x < 160 {
                [0, 0, 255, 255]
            } else {
                [255, 255, 255, 255]
            };
            png_img.put_pixel(x, y, image::Rgba(px));
        }
    }
    png_img
        .save(&png_path)
        .map_err(|e| format!("cannot write fixture {}: {e}", png_path.display()))?;
    let mut jpg_img = image::RgbImage::new(160, 120);
    for y in 0..120 {
        for x in 0..160 {
            let v = (x * 255 / 160) as u8;
            jpg_img.put_pixel(x, y, image::Rgb([v, v, v]));
        }
    }
    let mut jpg_buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut jpg_buf);
    enc.encode(
        &jpg_img.into_raw(),
        160,
        120,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| format!("cannot encode JPEG fixture: {e}"))?;
    std::fs::write(&jpg_path, &jpg_buf)
        .map_err(|e| format!("cannot write fixture {}: {e}", jpg_path.display()))?;
    println!("IMAGE-TEST-DIR={}", image_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m3a-image-unused1.png",
        frame2_png: "frame-m3a-image-unused2.png",
        lock_frame_png: "frame-m3a-image-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Image,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: Some(png_path),
        image_frame_png: "frame-m3a-image-live.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M3 step-2 archive test: compositor +
/// `dracarchive-gui --live --file <tar> --extract-dir <dir>` as an
/// xdg-shell toplevel client — the window maps at its tiled layout
/// size, the compositor types Down (selection to row 1) then `x`
/// (extract all), the state proof is an ARCHIVE-STATE whose status
/// names "extracted 4 entries", the composited archive frame is
/// validated (selected row 1 field-filled with the accent tick),
/// Escape closes the window (ARCHIVE-CLOSED), and this function
/// then reads the extract dir back to prove the extract landed on
/// disk. Returns Ok on `SESSION-TEST-OK` + the extract check.
pub fn run_archive_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. The fixture tar is the step-1 selftest's: a dir, two
    // text files, one symlink — 4 entries, built with dracpkg's own
    // tar writer so the bytes are repo-real.
    let archive_dir = std::env::temp_dir().join("dracarchive-gui-archive-test");
    let _ = std::fs::remove_dir_all(&archive_dir);
    std::fs::create_dir_all(&archive_dir)
        .map_err(|e| format!("cannot create {}: {e}", archive_dir.display()))?;
    let tar_path = archive_dir.join("fixture.tar");
    let extract_dir = archive_dir.join("extracted");
    let file = |path: &str, data: &[u8]| dracpkg::tar::Entry {
        path: path.to_string(),
        kind: dracpkg::tar::EntryKind::File,
        mode: 0o644,
        size: data.len() as u64,
        data: data.to_vec(),
    };
    let entries = vec![
        dracpkg::tar::Entry {
            path: "docs".to_string(),
            kind: dracpkg::tar::EntryKind::Dir,
            mode: 0o755,
            size: 0,
            data: Vec::new(),
        },
        file("docs/a.txt", b"hello archive"),
        file("b.txt", b"world"),
        dracpkg::tar::Entry {
            path: "link".to_string(),
            kind: dracpkg::tar::EntryKind::Symlink,
            mode: 0o777,
            size: 0,
            data: b"b.txt".to_vec(),
        },
    ];
    let tar_bytes = dracpkg::tar::write_tar(&entries).map_err(|e| format!("fixture tar: {e}"))?;
    std::fs::write(&tar_path, &tar_bytes)
        .map_err(|e| format!("cannot write fixture {}: {e}", tar_path.display()))?;
    println!("ARCHIVE-TEST-DIR={}", archive_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m3b-archive-unused1.png",
        frame2_png: "frame-m3b-archive-unused2.png",
        lock_frame_png: "frame-m3b-archive-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Archive,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: Some(tar_path),
        archive_extract_dir: Some(extract_dir.clone()),
        archive_frame_png: "frame-m3b-archive-live.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })?;
    // The extract proof: the files on disk must carry the tar's
    // bytes, and the symlink must point at b.txt. (The session
    // already proved the status line named the extract; this proves
    // the bytes really landed, through the real extract path.)
    let a = std::fs::read(extract_dir.join("docs/a.txt")).map_err(|e| {
        format!(
            "cannot read extracted file {}: {e}",
            extract_dir.join("docs/a.txt").display()
        )
    })?;
    if a != b"hello archive" {
        return Err(format!(
            "archive extract proof failed: docs/a.txt is {a:?}, expected \"hello archive\""
        ));
    }
    let b = std::fs::read(extract_dir.join("b.txt")).map_err(|e| {
        format!(
            "cannot read extracted file {}: {e}",
            extract_dir.join("b.txt").display()
        )
    })?;
    if b != b"world" {
        return Err(format!(
            "archive extract proof failed: b.txt is {b:?}, expected \"world\""
        ));
    }
    let link = std::fs::read_link(extract_dir.join("link")).map_err(|e| {
        format!(
            "cannot read extracted symlink {}: {e}",
            extract_dir.join("link").display()
        )
    })?;
    if link.as_os_str() != "b.txt" {
        return Err(format!(
            "archive extract proof failed: link points at {link:?}, expected \"b.txt\""
        ));
    }
    println!("ARCHIVE-TEST: extracted 4 entries read back (extract proof)");
    Ok(())
}

/// Run the Phase 13 M4 step-2 task test: compositor +
/// `dractask-gui --live` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor types
/// Down (selection to row 1) then `s` (sort cycles to memory),
/// the state proof is a TASK-STATE with selected=1 and
/// sort=memory, the composited task-manager frame is validated
/// (selected row 1 field-filled with the accent tick), Escape
/// closes the window (TASK-CLOSED). No kill key is ever sent, so
/// no live process is signalled. Returns Ok on `SESSION-TEST-OK`.
pub fn run_task_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m4a-task-unused1.png",
        frame2_png: "frame-m4a-task-unused2.png",
        lock_frame_png: "frame-m4a-task-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Task,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-m4a-task-live.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M4 step-2 log test: compositor +
/// `draclog-gui --live --file <fixture>` as an xdg-shell toplevel
/// client — the window maps at its tiled layout size, the
/// compositor types `3` (errors filter) then Down (selection to
/// row 1) then `f` (follow on, re-reads the fixture), the state
/// proof is a LOG-STATE with filter=errors, visible=2,
/// selected=1, follow=true, the composited log-viewer frame is
/// validated (selected row 1 field-filled, `[ERROR]` in accent),
/// Escape closes the window (LOG-CLOSED). Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_log_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. The fixture log is the step-1 selftest's shape in
    // raw lines: 10 info + 10 debug + 10 warn + 2 errors + 1
    // malformed line (skipped=1), so the errors filter shows
    // exactly 2 rows.
    let log_dir = std::env::temp_dir().join("draclog-gui-log-test");
    let _ = std::fs::remove_dir_all(&log_dir);
    std::fs::create_dir_all(&log_dir)
        .map_err(|e| format!("cannot create {}: {e}", log_dir.display()))?;
    let file_path = log_dir.join("fixture.log");
    let mut lines = String::new();
    for i in 1..=10 {
        lines.push_str(&format!(
            "2026-12-01T00:{:02}:{:02}.000000Z [INFO] dracinit: info record {i}\n",
            i / 60,
            i % 60
        ));
    }
    for i in 1..=10 {
        lines.push_str(&format!(
            "2026-12-01T01:{:02}:{:02}.000000Z [DEBUG] dracinit: debug record {i}\n",
            i / 60,
            i % 60
        ));
    }
    for i in 1..=10 {
        lines.push_str(&format!(
            "2026-12-01T02:{:02}:{:02}.000000Z [WARN] dracnet: warn record {i}\n",
            i / 60,
            i % 60
        ));
    }
    lines.push_str("2026-12-01T03:00:01.000000Z [ERROR] dracinit: cannot open /dev/tty1\n");
    lines.push_str("2026-12-01T03:00:02.000000Z [ERROR] dracdisk: mount failed on /dev/sdb1\n");
    lines.push_str("this line is malformed\n");
    std::fs::write(&file_path, &lines)
        .map_err(|e| format!("cannot write fixture {}: {e}", file_path.display()))?;
    println!("LOG-TEST-DIR={}", log_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m4b-log-unused1.png",
        frame2_png: "frame-m4b-log-unused2.png",
        lock_frame_png: "frame-m4b-log-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Log,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: Some(file_path),
        log_frame_png: "frame-m4b-log-live.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M4 step-2 disk test: compositor +
/// `dracdisk-gui --live` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor types
/// Down (selection to row 1) then `f` (the Format stub), the
/// state proof is a DISK-STATE with selected=1 and a status
/// naming "not yet implemented", the composited disk-tool frame
/// is validated (selected row 1 field-filled with the accent
/// tick), Escape closes the window (DISK-CLOSED). The stub
/// writes nothing. Returns Ok on `SESSION-TEST-OK`.
pub fn run_disk_test() -> Result<(), String> {
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m4c-disk-unused1.png",
        frame2_png: "frame-m4c-disk-unused2.png",
        lock_frame_png: "frame-m4c-disk-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Disk,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-m4c-disk-live.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M5 step-2 update test: compositor +
/// `dracupdate-gui --live --index <fixture> --root <fixture>` as
/// an xdg-shell toplevel client — the window maps at its tiled
/// layout size, the compositor types Down (selection to row 1)
/// then `u` (re-check, re-reads both files), the state proof is
/// an UPDATE-STATE with updates=2, selected=1, status "2 updates
/// available", the composited update-manager frame is validated
/// (selected row 1 field-filled with the accent tick), Escape
/// closes the window (UPDATE-CLOSED). No apply key is ever sent,
/// so no install is attempted. Returns Ok on `SESSION-TEST-OK`.
pub fn run_update_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same 2 installed records + 3-package index as the
    // step-1 selftest fixture, except the index also offers dracsh
    // 0.2.0 — so the manager lists exactly 2 updates (hello-drac
    // 0.1.0 → 0.2.0, dracsh 0.1.0 → 0.2.0) and Down can move the
    // selection to row 1. Built with dracpkg's own renderers, so
    // the bytes are repo-real.
    let update_dir = std::env::temp_dir().join("dracupdate-gui-update-test");
    let _ = std::fs::remove_dir_all(&update_dir);
    let root = update_dir.join("root");
    let install_root = dracpkg::install::InstallRoot::resolve_with_root(Some(root.clone()), None);
    for (name, version) in [("hello-drac", "0.1.0"), ("dracsh", "0.1.0")] {
        let pkg = dracpkg::install::InstalledPackage {
            name: name.to_string(),
            version: dracpkg::version::Version::parse(version).unwrap(),
            arch: dracpkg::manifest::Arch::X86_64,
            group: None,
            depends: vec![],
            provides: vec![],
            files: vec![],
        };
        dracpkg::install::save_installed(&install_root, &pkg)
            .map_err(|e| format!("cannot write installed record {name}: {e}"))?;
    }
    // Packages MUST be in canonical (name, version) order:
    // parse_index rejects any other order.
    let index = dracpkg::repo::RepoIndex {
        repo: "dracos".to_string(),
        channel: "stable".to_string(),
        arch: dracpkg::manifest::Arch::X86_64,
        generated: "2026-12-01".to_string(),
        packages: vec![
            dracpkg::repo::IndexPackage {
                name: "dracsh".to_string(),
                version: dracpkg::version::Version::parse("0.2.0").unwrap(),
                arch: dracpkg::manifest::Arch::X86_64,
                file: "pool/dracsh_0.2.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 99_999,
            },
            dracpkg::repo::IndexPackage {
                name: "hello-drac".to_string(),
                version: dracpkg::version::Version::parse("0.2.0").unwrap(),
                arch: dracpkg::manifest::Arch::X86_64,
                file: "pool/hello-drac_0.2.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 12_345,
            },
            dracpkg::repo::IndexPackage {
                name: "newpkg".to_string(),
                version: dracpkg::version::Version::parse("1.0.0").unwrap(),
                arch: dracpkg::manifest::Arch::X86_64,
                file: "pool/newpkg_1.0.0_x86_64.drac".to_string(),
                sha256: "0".repeat(64),
                size: 5_000,
            },
        ],
    };
    let index_path = update_dir.join("index.json");
    std::fs::write(&index_path, dracpkg::repo::render_index(&index))
        .map_err(|e| format!("cannot write index {}: {e}", index_path.display()))?;
    println!("UPDATE-TEST-DIR={}", update_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5a-update-unused1.png",
        frame2_png: "frame-m5a-update-unused2.png",
        lock_frame_png: "frame-m5a-update-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Update,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: Some(index_path),
        update_root_path: Some(root),
        update_frame_png: "frame-m5a-update-live.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 14 M2 step-2 install test: compositor +
/// `dracinstall-gui --live` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor drives
/// Welcome → Edition → Disk → Layout → User → Summary by keyboard
/// (Desktop is the default edition; the fixture offers ONE blank
/// 8 GiB disk, vda, so the Disk step is deterministic; the User
/// step types username "drac" + password "correct-horse-battery"
/// twice), the state proof is an INSTALL-STATE with step=Summary,
/// username="drac", errors=0 (the assembled plan validated), the
/// composited Summary frame is validated, Enter on Summary starts
/// the fake install (DRACINSTALL_GUI_FAKE_INSTALL=1 — the client
/// feeds scripted ProgressEvents instead of spawning run_install,
/// so no disk is ever partitioned inside the compositor test), the
/// state proof is an INSTALL-STATE with step=Done, the composited
/// Done frame is validated, and the test ends there — the client
/// has no Escape-close (Escape maps to Back), so the run loop
/// kills the client after. Returns Ok on `SESSION-TEST-OK`.
pub fn run_install_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Fixture sysfs tree + device root with ONE blank
    // 8 GiB disk (vda, 16,777,216 sectors, all-zero device file —
    // a blank disk is a valid target, not an error), mirroring the
    // M1 selftest fixture. The live client reads the roots from
    // DRACINSTALL_GUI_SYS_ROOT / DRACINSTALL_GUI_DEV_ROOT, so the
    // real /sys + /dev are never probed.
    let install_dir = std::env::temp_dir().join("dracinstall-gui-install-test");
    let _ = std::fs::remove_dir_all(&install_dir);
    let sys_root = install_dir.join("sys");
    let dev_root = install_dir.join("dev");
    let disk_dir = sys_root.join("block").join("vda");
    std::fs::create_dir_all(disk_dir.join("queue"))
        .map_err(|e| format!("cannot create fixture sysfs: {e}"))?;
    std::fs::write(disk_dir.join("size"), "16777216\n")
        .map_err(|e| format!("cannot write fixture size: {e}"))?;
    std::fs::write(disk_dir.join("dev"), "253:0\n")
        .map_err(|e| format!("cannot write fixture dev: {e}"))?;
    std::fs::write(disk_dir.join("queue/rotational"), "0\n")
        .map_err(|e| format!("cannot write fixture rotational: {e}"))?;
    std::fs::create_dir_all(&dev_root)
        .map_err(|e| format!("cannot create fixture dev root: {e}"))?;
    std::fs::write(dev_root.join("vda"), vec![0u8; 512])
        .map_err(|e| format!("cannot write fixture device file: {e}"))?;
    println!("INSTALL-TEST-DIR={}", install_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m2-install-unused1.png",
        frame2_png: "frame-m2-install-unused2.png",
        lock_frame_png: "frame-m2-install-lock-unused.png",
        client_exit_after: 180,
        deadline_secs: 240,
        drm: None,
        mode: TestMode::Install,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: Some(sys_root),
        install_dev_root: Some(dev_root),
        install_frame_summary_png: "frame-m2-install-summary.png",
        install_frame_done_png: "frame-m2-install-done.png",
    })
}

/// Run the Phase 13 M5 step-2 backup test: compositor +
/// `dracbackup-gui --live --dir <temp dir>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then End. Default mode (no env var): both
/// keys are navigation no-ops on the empty list (the temp dir is not
/// btrfs, so the load honestly fails and the frame shows the real
/// load error); the state proof is a BACKUP-STATE with snapshots=0,
/// selected=0, status "load failed", and the composited frame is
/// validated with the error in accent. Keep-dir mode
/// (DRACWM_BACKUP_TEST_KEEP_DIR=1, the M7 gate guest): the temp dir
/// is a mounted btrfs volume with real snapshots, so Down + End
/// navigate real rows; the state proof is a BACKUP-STATE with
/// snapshots>=1 and the selection in range, and the frame is
/// validated with the selected-row accent tick instead of the error.
/// Escape closes the window (BACKUP-CLOSED). No restore/delete/
/// create key is ever sent, so no snapshot is touched. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_backup_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name). By default it
    // is wiped before each run: it exists but is not btrfs, so the
    // load must fail honestly (the M5 step-2 live proof). When
    // DRACWM_BACKUP_TEST_KEEP_DIR=1 the dir is kept as-is — the M7
    // gate guest mounts a real btrfs volume there with snapshots, so
    // the live client proves the real list render instead of the
    // load-failure path.
    let backup_dir = std::env::temp_dir().join("dracbackup-gui-backup-test");
    let keep_dir = std::env::var("DRACWM_BACKUP_TEST_KEEP_DIR").is_ok_and(|v| v == "1");
    if keep_dir {
        println!("BACKUP-TEST-DIR-KEPT={}", backup_dir.display());
    } else {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    std::fs::create_dir_all(&backup_dir)
        .map_err(|e| format!("cannot create {}: {e}", backup_dir.display()))?;
    println!("BACKUP-TEST-DIR={}", backup_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5b-backup-unused1.png",
        frame2_png: "frame-m5b-backup-unused2.png",
        lock_frame_png: "frame-m5b-backup-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Backup,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: Some(backup_dir),
        backup_frame_png: "frame-m5b-backup-live.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M5 step-2 keychain test: compositor +
/// `drackey-gui --live --vault <fixture> --password
/// dracos-keychain-test` as an xdg-shell toplevel client — the
/// window maps at its tiled layout size, the compositor types `r`
/// (refresh, re-reads the fixture vault with the same key) then
/// Down (selection to row 1), the state proof is a KEYCHAIN-STATE
/// with entries=3, selected=1, locked=false, status "refreshed ·
/// 3 entries" (the refresh resets the selection to 0, so it goes
/// first — the Down after it leaves the refreshed status in
/// place), the composited keychain frame is validated
/// (selected row 1 field-filled with the accent tick; the values
/// are never drawn, names + mask only), Escape closes the window
/// (KEYCHAIN-CLOSED). No add/delete key is ever sent. Returns Ok
/// on `SESSION-TEST-OK`.
pub fn run_keychain_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. The fixture vault is the step-1 selftest's recipe —
    // fixed salt/nonce, password `dracos-keychain-test`, 3 entries
    // (wifi-home, email, bank) — built with drackey's own
    // encryptor, so the bytes are vault-real. The password is a
    // test-only fixture secret.
    let key_dir = std::env::temp_dir().join("drackey-gui-key-test");
    let _ = std::fs::remove_dir_all(&key_dir);
    std::fs::create_dir_all(&key_dir)
        .map_err(|e| format!("cannot create {}: {e}", key_dir.display()))?;
    let vault_path = key_dir.join("vault.drackey");
    let salt = [7u8; drackey::SALT_LEN];
    let nonce = [3u8; drackey::NONCE_LEN];
    let key = drackey::derive_key(b"dracos-keychain-test", &salt, drackey::PBKDF2_ITERATIONS);
    let entries = vec![
        drackey::Entry {
            name: "wifi-home".to_string(),
            value: "test-secret-wifi".to_string(),
        },
        drackey::Entry {
            name: "email".to_string(),
            value: "test-secret-mail".to_string(),
        },
        drackey::Entry {
            name: "bank".to_string(),
            value: "test-secret-bank".to_string(),
        },
    ];
    let plain = drackey::serialize_entries(&entries)
        .map_err(|e| format!("cannot serialize fixture entries: {e}"))?;
    let bytes = drackey::encrypt_vault_with(&key, &plain, &salt, &nonce);
    std::fs::write(&vault_path, bytes)
        .map_err(|e| format!("cannot write fixture vault {}: {e}", vault_path.display()))?;
    println!("KEYCHAIN-TEST-DIR={}", key_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5c-keychain-unused1.png",
        frame2_png: "frame-m5c-keychain-unused2.png",
        lock_frame_png: "frame-m5c-keychain-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Keychain,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: Some(vault_path),
        keychain_frame_png: "frame-m5c-keychain-live.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M5 step-2 network test: compositor +
/// `dracnet-gui --live --dir <fixture>` as an xdg-shell toplevel
/// client — the window maps at its tiled layout size, the
/// compositor types Down (selection to row 1) then `r` (refresh,
/// re-reads the fixture profile dir), the state proof is a
/// NET-STATE with profiles=3, selected=1, status "refreshed · 3
/// profiles", the composited network frame is validated (selected
/// row 1 field-filled with the accent tick; the PSK is never
/// drawn, SSID only), Escape closes the window (NET-CLOSED). No
/// apply key is ever sent, so no netlink write is attempted.
/// Returns Ok on `SESSION-TEST-OK`.
pub fn run_net_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same 3 profiles as the step-1 selftest fixture:
    // home-wifi (dhcp + SSID + PSK), office (static +
    // address/gateway/dns), broken (unknown key — a row carrying
    // its parse error, never dropped).
    let net_dir = std::env::temp_dir().join("dracnet-gui-net-test");
    let _ = std::fs::remove_dir_all(&net_dir);
    let dir = net_dir.join("profiles");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    std::fs::write(
        dir.join("home-wifi.conf"),
        "interface=wlan0\nmode=dhcp\nwifi-ssid=HomeNet\nwifi-psk=supersecret123\n",
    )
    .map_err(|e| format!("cannot write fixture home-wifi.conf: {e}"))?;
    std::fs::write(
        dir.join("office.conf"),
        "interface=eth0\nmode=static\naddress=192.168.1.10/24\ngateway=192.168.1.1\ndns=1.1.1.1, 8.8.8.8\n",
    )
    .map_err(|e| format!("cannot write fixture office.conf: {e}"))?;
    std::fs::write(
        dir.join("broken.conf"),
        "interface=eth1\nmode=dhcp\nbogus-key=yes\n",
    )
    .map_err(|e| format!("cannot write fixture broken.conf: {e}"))?;
    println!("NET-TEST-DIR={}", net_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m5d-net-unused1.png",
        frame2_png: "frame-m5d-net-unused2.png",
        lock_frame_png: "frame-m5d-net-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Net,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: Some(dir),
        net_frame_png: "frame-m5d-net-live.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Civil date from an epoch day count — the inverse of
/// `cal_days_from_civil` below. Both are Howard Hinnant's
/// algorithm, copied from `draccal_gui` (which credits
/// `dractime::days_from_civil`); dracwm does not depend on
/// either crate, so the two small functions live here for the
/// calendar test only.
fn cal_civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn cal_days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Weekday of a date, Sun = 0. 1970-01-01 was a Thursday, so the
/// epoch day count is offset by 4 (same rule as draccal-gui).
fn cal_weekday_of(y: i64, m: u32, d: u32) -> u32 {
    (cal_days_from_civil(y, m, d) + 4).rem_euclid(7) as u32
}

/// Today in UTC (the calendar's rule: the clock is UTC-only).
fn cal_today_utc() -> (i64, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    cal_civil_from_days(secs.div_euclid(86_400))
}

/// Run the Phase 13 M6 step-2 calendar test: compositor +
/// `draccal-gui --live --events <temp file>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then `t` (a week forward, then jump to
/// today), the state proof is a CAL-STATE with today's day +
/// month, events=2, status "2 events", the composited calendar
/// frame is validated (today's cell field-filled + accent tick),
/// Escape closes the window (CAL-CLOSED). No add key is ever sent,
/// so no store write is attempted. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_cal_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same shape as the step-1 selftest fixture — one
    // timed event on the 1st + one all-day event on the 15th — but
    // dated in the CURRENT month (the live client shows the current
    // month from the UTC clock, and `t` jumps to today), with no
    // malformed line (status is exactly "2 events").
    let (year, month, _day) = cal_today_utc();
    let cal_dir = std::env::temp_dir().join("draccal-gui-cal-test");
    let _ = std::fs::remove_dir_all(&cal_dir);
    std::fs::create_dir_all(&cal_dir)
        .map_err(|e| format!("cannot create {}: {e}", cal_dir.display()))?;
    let events_path = cal_dir.join("events.tsv");
    std::fs::write(
        &events_path,
        format!("{year}-{month:02}-01\tTeam standup\t09:30\n{year}-{month:02}-15\tRelease day\t\n"),
    )
    .map_err(|e| format!("cannot write {}: {e}", events_path.display()))?;
    println!("CAL-TEST-DIR={}", cal_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6a-cal-unused1.png",
        frame2_png: "frame-m6a-cal-unused2.png",
        lock_frame_png: "frame-m6a-cal-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Cal,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: Some(events_path),
        cal_frame_png: "frame-m6a-cal-live.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M6 step-2 contacts test: compositor +
/// `draccontacts-gui --live --contacts <temp file>` as an
/// xdg-shell toplevel client — the window maps at its tiled
/// layout size, the compositor types Down then `d` (select row 1,
/// then press the Delete stub), the state proof is a
/// CONTACTS-STATE with selected=1, selected_name="Grace Hopper",
/// count=3, status naming "not yet implemented", the composited
/// contacts frame is validated (row 1 field-filled + accent
/// tick), Escape closes the window (CONTACTS-CLOSED). No add key
/// is ever sent, so no store write is attempted. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_contacts_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same 3 contacts as the step-1 selftest fixture (one
    // with an empty org, one with a long name), no malformed line
    // (status is exactly "3 contacts").
    let contacts_dir = std::env::temp_dir().join("draccontacts-gui-contacts-test");
    let _ = std::fs::remove_dir_all(&contacts_dir);
    std::fs::create_dir_all(&contacts_dir)
        .map_err(|e| format!("cannot create {}: {e}", contacts_dir.display()))?;
    let contacts_path = contacts_dir.join("contacts.tsv");
    std::fs::write(
        &contacts_path,
        "Ada Lovelace\t+44 20 7946 0001\tada@example.com\tAnalytical Engines\n\
         Grace Hopper\t+1 202 555 0147\tgrace@example.com\t\n\
         Alexandrina Victoria Windsor-Mountbatten the Third of Her Name\t+44 20 7946 0002\talex@example.com\tRoyal Society\n",
    )
    .map_err(|e| format!("cannot write {}: {e}", contacts_path.display()))?;
    println!("CONTACTS-TEST-DIR={}", contacts_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6b-contacts-unused1.png",
        frame2_png: "frame-m6b-contacts-unused2.png",
        lock_frame_png: "frame-m6b-contacts-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Contacts,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: Some(contacts_path),
        contacts_frame_png: "frame-m6b-contacts-live.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M6 step-2 clipboard test: compositor +
/// `dracclip-gui --live --history <temp file>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then `c` (select row 1, then press the
/// Copy stub), the state proof is a CLIP-STATE with selected=1,
/// count=3, status naming "not yet implemented", the composited
/// clipboard frame is validated (row 1 field-filled + accent
/// tick), Escape closes the window (CLIP-CLOSED). No clear key is
/// ever sent, so no history entry is touched. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_clip_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same 3 entries as the step-1 selftest fixture — one
    // multi-line, one >200 chars, one from "dracwm" — written in
    // the history file's own TSV shape (`received_at<TAB>source
    // <TAB>escaped text`, `\n` in the text as a literal backslash-n
    // per `escape_field`), no malformed line.
    let clip_dir = std::env::temp_dir().join("dracclip-gui-clip-test");
    let _ = std::fs::remove_dir_all(&clip_dir);
    std::fs::create_dir_all(&clip_dir)
        .map_err(|e| format!("cannot create {}: {e}", clip_dir.display()))?;
    let history_path = clip_dir.join("history.tsv");
    let long = "word ".repeat(50); // 250 chars
    std::fs::write(
        &history_path,
        format!(
            "1700000000\tdracterm\thello clipboard\\nsecond line\\nthird line\n\
             1700000100\tdracedit-gui\t{long}\n\
             1700000200\tdracwm\tcopied from the compositor\n"
        ),
    )
    .map_err(|e| format!("cannot write {}: {e}", history_path.display()))?;
    println!("CLIP-TEST-DIR={}", clip_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6c-clip-unused1.png",
        frame2_png: "frame-m6c-clip-unused2.png",
        lock_frame_png: "frame-m6c-clip-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Clip,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: Some(history_path),
        clip_frame_png: "frame-m6c-clip-live.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Run the Phase 13 M6 step-2 font test: compositor +
/// `dracfont-gui --live --dir <temp dir>` as an xdg-shell toplevel
/// client — the window maps at its tiled layout size, the
/// compositor types `v` then Down then `v` (list view, select row
/// 1, back to the charmap — the client starts in charmap view),
/// the state proof is a FONT-STATE with selected=1,
/// selected_name="DejaVuSans", view=charmap, the composited
/// font-viewer frame is validated (cell 0 field-filled + accent
/// tick, glyph grid), Escape closes the window (FONT-CLOSED).
/// Returns Ok on `SESSION-TEST-OK`.
pub fn run_font_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. The fixture is a dir of the system DejaVu fonts
    // the step-1 selftest reads — copied in, not pointed at, so
    // the list is exactly these three files: sorted by path they
    // are DejaVuSans-Bold, DejaVuSans, DejaVuSerif, so row 1 is
    // DejaVuSans. A name whose file is absent from the host dir is
    // filled with a copy of DejaVuSans.ttf under that name (the
    // family is the file stem, so the order + row-1 name stay
    // deterministic either way); DejaVuSans.ttf itself must exist.
    let font_dir = std::env::temp_dir().join("dracfont-gui-font-test");
    let _ = std::fs::remove_dir_all(&font_dir);
    std::fs::create_dir_all(&font_dir)
        .map_err(|e| format!("cannot create {}: {e}", font_dir.display()))?;
    let dejavu_dir = std::path::PathBuf::from("/usr/share/fonts/truetype/dejavu");
    let sans_src = dejavu_dir.join("DejaVuSans.ttf");
    if !sans_src.exists() {
        return Err(format!(
            "font fixture: {} missing — the font selftest needs it too",
            sans_src.display()
        ));
    }
    for name in ["DejaVuSans-Bold.ttf", "DejaVuSans.ttf", "DejaVuSerif.ttf"] {
        let src = dejavu_dir.join(name);
        let src = if src.exists() { src } else { sans_src.clone() };
        std::fs::copy(&src, font_dir.join(name))
            .map_err(|e| format!("cannot copy {} to fixture: {e}", src.display()))?;
    }
    println!("FONT-TEST-DIR={}", font_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6d-font-unused1.png",
        frame2_png: "frame-m6d-font-unused2.png",
        lock_frame_png: "frame-m6d-font-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Font,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: Some(font_dir),
        font_frame_png: "frame-m6d-font-live.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Write one solid-colour PNG at `path` with a pinned mtime
/// (distinct mtimes make the newest-first sort deterministic).
/// Same shape as the step-1 selftest fixture writer.
fn write_shot_fixture_png(
    path: &std::path::Path,
    w: u32,
    h: u32,
    mtime: u64,
) -> Result<(), String> {
    let img: image::ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        image::ImageBuffer::from_pixel(w, h, image::Rgba([200u8, 60, 40, 255]));
    img.save(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let f = std::fs::File::options()
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    f.set_times(std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(mtime)))
        .map_err(|e| format!("cannot set mtime on {}: {e}", path.display()))
}

/// Run the Phase 13 M6 step-2 screenshots test: compositor +
/// `dracshot-gui --live --dir <temp dir>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then `c` (select row 1, then press the
/// Capture stub), the state proof is a SHOT-STATE with selected=1,
/// count=3, status naming "not yet implemented", the composited
/// screenshots frame is validated (row 1 field-filled + accent
/// tick), Escape closes the window (SHOT-CLOSED). No record key is
/// ever sent, so no capture is attempted. Returns Ok on
/// `SESSION-TEST-OK`.
pub fn run_shot_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same fixture as the step-1 selftest: 3 real PNGs
    // (1×1, 800×600, 1920×1080, distinct mtimes so the newest-first
    // sort is shot-1920x1080, shot-800x600, shot-1x1) + 1 non-PNG
    // file (skipped, counted).
    let shot_dir = std::env::temp_dir().join("dracshot-gui-shot-test");
    let _ = std::fs::remove_dir_all(&shot_dir);
    std::fs::create_dir_all(&shot_dir)
        .map_err(|e| format!("cannot create {}: {e}", shot_dir.display()))?;
    write_shot_fixture_png(&shot_dir.join("shot-1x1.png"), 1, 1, 1_700_000_000)?;
    write_shot_fixture_png(&shot_dir.join("shot-800x600.png"), 800, 600, 1_700_000_100)?;
    write_shot_fixture_png(
        &shot_dir.join("shot-1920x1080.png"),
        1920,
        1080,
        1_700_000_200,
    )?;
    std::fs::write(shot_dir.join("notes.txt"), "not a png\n")
        .map_err(|e| format!("cannot write notes.txt: {e}"))?;
    println!("SHOT-TEST-DIR={}", shot_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6e-shot-unused1.png",
        frame2_png: "frame-m6e-shot-unused2.png",
        lock_frame_png: "frame-m6e-shot-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Shot,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: Some(shot_dir),
        shot_frame_png: "frame-m6e-shot-live.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// Build a minimal PCM WAV in memory: a 44-byte header plus
/// `samples` silent frames. Verbatim copy of
/// `dracmedia_gui::build_wav` (the fixture WAVs must be valid RIFF
/// files the media parser accepts; dracwm does not depend on that
/// crate, so the writer lives here too).
fn build_media_wav(channels: u16, sample_rate: u32, bits_per_sample: u16, samples: u64) -> Vec<u8> {
    let block_align = channels as u32 * (bits_per_sample as u32 / 8);
    let data_len = samples as u32 * block_align;
    let byte_rate = sample_rate * block_align;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(44 + data_len as usize, 0);
    out
}

/// Run the Phase 13 M6 step-2 media test: compositor +
/// `dracmedia-gui --live --dir <temp dir>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then `p` (select row 1, then press the
/// Play stub), the state proof is a MEDIA-STATE with selected=1,
/// selected_name="b-song.wav", count=4, status naming "not yet
/// implemented", the composited media-player frame is validated
/// (row 1 field-filled + accent tick), Escape closes the window
/// (MEDIA-CLOSED). No stop key is ever sent, so no playback is
/// attempted. Returns Ok on `SESSION-TEST-OK`.
pub fn run_media_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. Same fixture as the step-1 selftest: 2 WAVs (1 s
    // mono 8000 Hz 16-bit; 2.5 s stereo 44100 Hz 16-bit) + 1 .mp4 (a
    // name only — listed as video/not implemented) + 1 corrupt .wav
    // (truncated header — a row carrying its error). Sorted by name
    // they are a-tone, b-song, c-clip, d-broken, so row 1 is
    // b-song.wav (a valid WAV — the Play stub reports honestly).
    let media_dir = std::env::temp_dir().join("dracmedia-gui-media-test");
    let _ = std::fs::remove_dir_all(&media_dir);
    let dir = media_dir.join("media");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    std::fs::write(dir.join("a-tone.wav"), build_media_wav(1, 8000, 16, 8000))
        .map_err(|e| format!("cannot write fixture a-tone.wav: {e}"))?;
    std::fs::write(
        dir.join("b-song.wav"),
        build_media_wav(2, 44100, 16, 110_250),
    )
    .map_err(|e| format!("cannot write fixture b-song.wav: {e}"))?;
    std::fs::write(dir.join("c-clip.mp4"), b"fake mp4 bytes")
        .map_err(|e| format!("cannot write fixture c-clip.mp4: {e}"))?;
    let mut broken = build_media_wav(1, 8000, 16, 8000);
    broken.truncate(10);
    std::fs::write(dir.join("d-broken.wav"), broken)
        .map_err(|e| format!("cannot write fixture d-broken.wav: {e}"))?;
    println!("MEDIA-TEST-DIR={}", media_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6f-media-unused1.png",
        frame2_png: "frame-m6f-media-unused2.png",
        lock_frame_png: "frame-m6f-media-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Media,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: Some(dir),
        media_frame_png: "frame-m6f-media-live.png",
        pdf_file_path: None,
        pdf_frame_png: "frame-unused-pdf.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

/// The selftest/sample document: a minimal PDF written in-tree
/// (header + 2 pages + content streams carrying `(Hello dracOS)`
/// and `(Page two \(with parens\))` + one `/FlateDecode` stream
/// carrying a literal string that must NOT be extracted). Verbatim
/// copy of `dracpdf_gui::sample_pdf_bytes` (dracwm does not depend
/// on that crate, so the bytes live here too). The fixture needs
/// only the markers the parser looks for — exact xref offsets are
/// not required.
fn sample_pdf_bytes() -> Vec<u8> {
    let pdf = "%PDF-1.4\n\
        1 0 obj\n\
        << /Type /Catalog /Pages 2 0 R >>\n\
        endobj\n\
        2 0 obj\n\
        << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\n\
        endobj\n\
        3 0 obj\n\
        << /Type /Page /Parent 2 0 R /Contents 5 0 R >>\n\
        endobj\n\
        4 0 obj\n\
        << /Type /Page /Parent 2 0 R /Contents 6 0 R >>\n\
        endobj\n\
        5 0 obj\n\
        << /Length 120 >>\n\
        stream\n\
        BT /F1 12 Tf (Hello dracOS) Tj (Welcome to the PDF viewer) Tj (Third extracted line) Tj (Fourth line here) Tj (Fifth line of text) Tj ET\n\
        endstream\n\
        endobj\n\
        6 0 obj\n\
        << /Length 80 >>\n\
        stream\n\
        BT (Page two \\(with parens\\)) Tj (Another line on page two) Tj (Last line of the document) Tj ET\n\
        endstream\n\
        endobj\n\
        7 0 obj\n\
        << /Length 24 /Filter /FlateDecode >>\n\
        stream\n\
        (Hidden compressed words)\n\
        endstream\n\
        endobj\n\
        trailer\n\
        << /Root 1 0 R >>\n\
        %%EOF\n";
    pdf.as_bytes().to_vec()
}

/// Run the Phase 13 M6 step-2 PDF test: compositor +
/// `dracpdf-gui --live --file <temp file>` as an xdg-shell
/// toplevel client — the window maps at its tiled layout size, the
/// compositor types Down then End (select line 1, then jump to the
/// last extracted line), the state proof is a PDF-STATE with
/// selected=7, pages=2, lines=8, status "2 pages · 8 text lines ·
/// 1 compressed streams — text not extracted", the composited
/// PDF-viewer frame is validated (line 7 field-filled + accent
/// tick), Escape closes the window (PDF-CLOSED). The viewer has no
/// letter keys (arrows only). Returns Ok on `SESSION-TEST-OK`.
pub fn run_pdf_test() -> Result<(), String> {
    // Deterministic scratch dir (no pid in the name), cleaned before
    // each run. The same minimal 2-page PDF the step-1 selftest
    // builds (8 extracted lines, 1 compressed stream whose text
    // must NOT be extracted), written to a file.
    let pdf_dir = std::env::temp_dir().join("dracpdf-gui-pdf-test");
    let _ = std::fs::remove_dir_all(&pdf_dir);
    std::fs::create_dir_all(&pdf_dir)
        .map_err(|e| format!("cannot create {}: {e}", pdf_dir.display()))?;
    let pdf_path = pdf_dir.join("sample.pdf");
    std::fs::write(&pdf_path, sample_pdf_bytes())
        .map_err(|e| format!("cannot write {}: {e}", pdf_path.display()))?;
    println!("PDF-TEST-DIR={}", pdf_dir.display());
    let output = Output::new(
        "dracwm-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "dracOS".to_string(),
            model: "dracwm virtual".to_string(),
        },
    );
    let mode = Mode {
        size: (DEFAULT_WIDTH as i32, DEFAULT_HEIGHT as i32).into(),
        refresh: 60000,
    };
    output.set_preferred(mode);
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    run_session(SessionConfig {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        output,
        frame1_png: "frame-m6g-pdf-unused1.png",
        frame2_png: "frame-m6g-pdf-unused2.png",
        lock_frame_png: "frame-m6g-pdf-lock-unused.png",
        client_exit_after: 120,
        deadline_secs: 150,
        drm: None,
        mode: TestMode::Pdf,
        handoff_dir: None,
        desk_apps_dir: None,
        desk_marker: None,
        side_notif_png: "frame-unused-side-notif.png",
        side_qs_png: "frame-unused-side-qs.png",
        desk_after_png: "frame-unused-desk-after.png",
        fm_dir: None,
        fm_frame_docs_png: "frame-unused-fm-docs.png",
        fm_frame_root_png: "frame-unused-fm-root.png",
        term_frame_png: "frame-unused-term.png",
        store_index_path: None,
        store_root_path: None,
        store_frame_png: "frame-unused-store.png",
        calc_frame_png: "frame-unused-calc.png",
        edit_file_path: None,
        edit_frame_png: "frame-unused-edit.png",
        image_file_path: None,
        image_frame_png: "frame-unused-image.png",
        archive_file_path: None,
        archive_extract_dir: None,
        archive_frame_png: "frame-unused-archive.png",
        task_frame_png: "frame-unused-task.png",
        log_file_path: None,
        log_frame_png: "frame-unused-log.png",
        disk_frame_png: "frame-unused-disk.png",
        update_index_path: None,
        update_root_path: None,
        update_frame_png: "frame-unused-update.png",
        backup_dir: None,
        backup_frame_png: "frame-unused-backup.png",
        keychain_vault_path: None,
        keychain_frame_png: "frame-unused-keychain.png",
        net_dir: None,
        net_frame_png: "frame-unused-net.png",
        cal_events_path: None,
        cal_frame_png: "frame-unused-cal.png",
        contacts_path: None,
        contacts_frame_png: "frame-unused-contacts.png",
        clip_history_path: None,
        clip_frame_png: "frame-unused-clip.png",
        font_dir: None,
        font_frame_png: "frame-unused-font.png",
        shot_dir: None,
        shot_frame_png: "frame-unused-shot.png",
        media_dir: None,
        media_frame_png: "frame-unused-media.png",
        pdf_file_path: Some(pdf_path),
        pdf_frame_png: "frame-m6g-pdf-live.png",
        install_sys_root: None,
        install_dev_root: None,
        install_frame_summary_png: "frame-unused-install-summary.png",
        install_frame_done_png: "frame-unused-install-done.png",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_last_input_writes_unix_time() {
        let dir =
            std::env::temp_dir().join(format!("dracwm-last-input-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dracwm").join("last-input");
        touch_last_input(&path);
        let text = std::fs::read_to_string(&path).unwrap();
        let secs: u64 = text.trim().parse().unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(now - secs <= 5, "feed must hold the current time");
        // Second touch: mtime moves forward (the file dracinit polls).
        std::thread::sleep(Duration::from_millis(1100));
        touch_last_input(&path);
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(mtime.duration_since(UNIX_EPOCH).unwrap().as_secs() >= secs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_input_path_spelling_is_pinned() {
        // The feed path is duplicated in dracinit's session module
        // (dracinit cannot depend on dracwm); a drift breaks the
        // idle lock silently, so the spelling is pinned literally
        // in both crates' tests.
        assert_eq!(LAST_INPUT_PATH, "/run/dracwm/last-input");
    }

    #[test]
    fn live_desktop_contract_constants_are_pinned() {
        // The guest driver + the dracinit unit + this doc all name
        // the same frame file, apps dir and refresh cadence; a drift
        // breaks the live-media proof silently, so they are pinned.
        assert_eq!(LIVE_DESKTOP_FRAME, "frame-live-desktop.png");
        assert_eq!(LIVE_DESKTOP_FRAME_SECS, 30);
        assert_eq!(LIVE_DESKTOP_APPS_DIR, "/usr/share/dracos/applications");
        // Ten years in seconds: the live clients' --exit-after bound.
        assert_eq!(LIVE_DESKTOP_EXIT_AFTER_SECS, 315_360_000);
    }

    #[test]
    fn live_shutdown_handler_sets_the_flag() {
        // Installing the handler is idempotent, and raising SIGTERM
        // to this process must set the flag the tick polls — the
        // signal path for --live-desktop shutdown. The flag is
        // never cleared, so no other test may assert it is false.
        install_live_shutdown_handler();
        unsafe {
            libc::raise(libc::SIGTERM);
        }
        assert!(live_shutdown_requested());
    }
}
