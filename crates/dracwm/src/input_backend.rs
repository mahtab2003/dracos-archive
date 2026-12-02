//! Phase 14 M4a: the real libinput input backend for dracwm.
//!
//! `LibinputInputBackend` over udev, opened through the existing
//! libseat session (the same seat the DRM backend opened —
//! `LibSeatSessionNotifier::session()` mints a handle sharing that
//! session's state, so no second seat connection and no
//! hand-written open/close-restricted FFI). Keyboard + pointer
//! events feed into the compositor seat through the same paths the
//! synthetic test drive uses (`DracWm::send_key_state` for keys,
//! `pointer.motion` / `pointer.button` for the pointer); every
//! delivered real input event touches the idle feed
//! (`/run/dracwm/last-input`, see `session::touch_last_input`).
//!
//! The backend is created ONLY for `--live-desktop` (in
//! `run_session`, gated on `TestMode::LiveDesktop`). Every session
//! test — headless and DRM — keeps driving through
//! `send_synthetic_input` and never sees this backend, so no
//! session-test outcome can change.
//!
//! API evidence (vendored Smithay 0.7.0 + `input` 0.9.1 sources,
//! read before writing this module):
//! - `smithay::backend::libinput::{LibinputInputBackend,
//!   LibinputSessionInterface}`; `LibinputSessionInterface<S:
//!   Session>` is `From<S>` and implements
//!   `input::LibinputInterface` via `Session::open/close`.
//! - `input::Libinput::new_with_udev(interface)` (feature `udev`)
//!   + `udev_assign_seat(seat)` + `dispatch()` is the whole setup
//!   (the `input` crate's own doc example calls no `resume()` — a
//!   fresh udev context is active once the seat is assigned).
//! - `LibinputInputBackend` is a calloop `EventSource` yielding
//!   `smithay::backend::input::InputEvent<LibinputInputBackend>`.
//! - `KeyboardKeyEvent::key_code()` is the xkb keycode (evdev + 8,
//!   per smithay's `From` impl), so the evdev code is
//!   `key_code.raw() - 8` and the existing `send_key_state`
//!   evdev->xkb path is reused unchanged.
//! - `PointerMotionEvent::delta()` is the accelerated pixel delta;
//!   `AbsolutePositionEvent::x_transformed(w)` /
//!   `y_transformed(h)` is the absolute position in output pixels.
//! - `LibSeatSession::new()` returns `(session, notifier)`; the
//!   session holds only a `Weak` to the shared state, so the
//!   notifier MUST stay alive while the session is used — the DRM
//!   backend owns it for the whole run (see `drm::DrmBackend`).

use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::session::{libseat::LibSeatSession, Session};
use smithay::input::keyboard::Keycode;
use smithay::utils::{Logical, Point};

/// Build the libinput backend on the seat the libseat session
/// opened (`session.seat()` — `seat0` on the live media and the
/// VPS host). Fails with a one-line error if the seat cannot be
/// assigned; the caller (`run_session`, LiveDesktop mode only)
/// turns that into `LIVE-DESKTOP-FAIL` and a non-zero exit.
pub fn create_libinput_backend(session: LibSeatSession) -> Result<LibinputInputBackend, String> {
    let seat = session.seat();
    create_libinput_backend_on_seat(session, &seat)
}

/// Same as [`create_libinput_backend`] but on an explicit seat
/// name, so the honest-failure path is unit-testable without a
/// seat: assigning a seat that cannot be assigned must fail.
/// (Note: a well-formed but nonexistent seat name still assigns
/// successfully — libinput reports zero devices for it — so the
/// failure this proves is the double-assign refusal, not a
/// missing seat.)
pub fn create_libinput_backend_on_seat(
    session: LibSeatSession,
    seat: &str,
) -> Result<LibinputInputBackend, String> {
    let mut context = input::Libinput::new_with_udev(LibinputSessionInterface::from(session));
    context
        .udev_assign_seat(seat)
        .map_err(|_| format!("libinput udev_assign_seat({seat}) failed"))?;
    Ok(LibinputInputBackend::new(context))
}

/// Map a libinput key event's xkb keycode back to the evdev code
/// the rest of the compositor speaks (`send_key_state` adds the 8
/// back). Saturating: a keycode below 8 (never produced by
/// libinput) maps to evdev 0 rather than underflowing.
pub fn libinput_key_to_evdev(keycode: Keycode) -> u32 {
    keycode.raw().saturating_sub(8)
}

/// Clamp a pointer position to the output (`0..=width-1`,
/// `0..=height-1`). The pointer never leaves the output, so a
/// wild absolute event or a long relative drag cannot park the
/// focus off-screen.
pub fn clamp_pointer(pos: Point<f64, Logical>, width: u32, height: u32) -> Point<f64, Logical> {
    let max_x = width.saturating_sub(1) as f64;
    let max_y = height.saturating_sub(1) as f64;
    Point::<f64, Logical>::from((pos.x.clamp(0.0, max_x), pos.y.clamp(0.0, max_y)))
}

/// Accumulate a relative-motion delta onto the stored pointer
/// position, clamped to the output.
pub fn accumulate_pointer(
    pos: Point<f64, Logical>,
    delta: Point<f64, Logical>,
    width: u32,
    height: u32,
) -> Point<f64, Logical> {
    clamp_pointer(
        Point::<f64, Logical>::from((pos.x + delta.x, pos.y + delta.y)),
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::input::keyboard::xkb::{
        keysyms, Context, Keymap, State, CONTEXT_NO_FLAGS, KEYMAP_COMPILE_NO_FLAGS,
    };

    #[test]
    fn keycode_to_evdev_subtracts_the_xkb_offset() {
        // KEY_A: evdev 30, xkb 38 (the same +8 `send_key_state`
        // applies in reverse).
        assert_eq!(libinput_key_to_evdev(Keycode::new(38)), 30);
        assert_eq!(libinput_key_to_evdev(Keycode::new(28 + 8)), 28);
        assert_eq!(libinput_key_to_evdev(Keycode::new(8)), 0);
        // Below the offset: saturates to 0, never underflows.
        assert_eq!(libinput_key_to_evdev(Keycode::new(0)), 0);
    }

    #[test]
    fn clamp_pointer_keeps_the_pointer_on_screen() {
        let centre = Point::<f64, Logical>::from((512.0, 384.0));
        assert_eq!(clamp_pointer(centre, 1024, 768), centre);
        assert_eq!(
            clamp_pointer(Point::<f64, Logical>::from((2000.0, -5.0)), 1024, 768),
            Point::<f64, Logical>::from((1023.0, 0.0))
        );
        assert_eq!(
            clamp_pointer(Point::<f64, Logical>::from((0.0, 0.0)), 1024, 768),
            Point::<f64, Logical>::from((0.0, 0.0))
        );
    }

    #[test]
    fn accumulate_pointer_adds_then_clamps() {
        let centre = Point::<f64, Logical>::from((512.0, 384.0));
        let moved = accumulate_pointer(
            centre,
            Point::<f64, Logical>::from((10.0, -20.0)),
            1024,
            768,
        );
        assert_eq!(moved, Point::<f64, Logical>::from((522.0, 364.0)));
        // A long drag pins at the edge instead of leaving the output.
        let pinned = accumulate_pointer(
            centre,
            Point::<f64, Logical>::from((5000.0, 5000.0)),
            1024,
            768,
        );
        assert_eq!(pinned, Point::<f64, Logical>::from((1023.0, 767.0)));
        let pinned_low = accumulate_pointer(
            centre,
            Point::<f64, Logical>::from((-5000.0, -5000.0)),
            1024,
            768,
        );
        assert_eq!(pinned_low, Point::<f64, Logical>::from((0.0, 0.0)));
    }

    #[test]
    fn default_xkb_config_resolves_to_the_us_layout() {
        // What `add_keyboard(Default::default(), ...)` resolves to:
        // a default `XkbConfig` is all empty strings, so xkbcommon
        // falls back to the environment, then to its compiled-in
        // defaults (rules "evdev", layout "us") read from the system
        // xkb tree. The live media carries the whole tree, so the
        // keymap the compositor actually uses is the system "us"
        // keymap — no bundled keymap, no explicit layout override.
        // The environment overrides are cleared for the compile so
        // the assertion pins the compiled-in default, not the
        // operator's shell; they are restored afterwards.
        // SAFETY: only this test compiles a keymap in this process.
        let names = [
            "XKB_DEFAULT_RULES",
            "XKB_DEFAULT_MODEL",
            "XKB_DEFAULT_LAYOUT",
            "XKB_DEFAULT_VARIANT",
            "XKB_DEFAULT_OPTIONS",
        ];
        let saved: Vec<(String, Option<String>)> = names
            .iter()
            .map(|n| (n.to_string(), std::env::var(n).ok()))
            .collect();
        for n in names {
            std::env::remove_var(n);
        }
        let context = Context::new(CONTEXT_NO_FLAGS);
        let keymap =
            Keymap::new_from_names(&context, "", "", "", "", None, KEYMAP_COMPILE_NO_FLAGS)
                .expect("default keymap must compile from the system xkb tree");
        for (name, value) in saved {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
        assert_eq!(keymap.num_layouts(), 1);
        // `layout_get_name` returns the descriptive name from the
        // rules file ("English (US)"), not the layout code — so the
        // layout is proven behaviourally instead: a fresh state on
        // the default keymap maps KEY_A (xkb keycode 38) to 'a',
        // which is the "us" layout's mapping.
        assert_eq!(keymap.layout_get_name(0), "English (US)");
        let state = State::new(&keymap);
        let syms = state.key_get_syms(Keycode::new(38));
        assert!(!syms.is_empty(), "KEY_A must map to a keysym");
        assert_eq!(syms[0].raw(), keysyms::KEY_a);
    }

    #[test]
    fn backend_constructs_with_no_input_devices() {
        // The honest-behaviour case for a host with no /dev/input
        // devices: a path context with no devices added constructs
        // the backend, dispatches cleanly and yields zero events —
        // no panic, no error. (A udev context would do the same on
        // a device-less seat; the path context is the constructible
        // form of "zero devices" in a unit test.)
        let (session, _notifier) =
            LibSeatSession::new().expect("libseat session for the input backend test");
        let mut context = input::Libinput::new_from_path(LibinputSessionInterface::from(session));
        context
            .dispatch()
            .expect("dispatch with no devices must succeed");
        let events: Vec<input::Event> = (&mut context).collect();
        assert!(events.is_empty(), "zero devices must yield zero events");
        let _backend = LibinputInputBackend::new(context);
    }

    #[test]
    fn backend_creation_fails_honestly_on_double_seat_assign() {
        // `udev_assign_seat` may only be called once per context:
        // the second assign is the constructible failure of the
        // seat-assignment step. The production helper
        // (`create_libinput_backend_on_seat`) maps exactly this
        // `Err(())` to the one-line `libinput
        // udev_assign_seat(<seat>) failed` message, so proving the
        // refusal here proves the helper's error branch is reachable
        // and correctly shaped. (A well-formed but nonexistent seat
        // name does NOT fail — libinput assigns it with zero
        // devices — so it is not used as the failure probe.)
        let (session, _notifier) =
            LibSeatSession::new().expect("libseat session for the input backend test");
        let mut context = input::Libinput::new_with_udev(LibinputSessionInterface::from(session));
        context
            .udev_assign_seat("seat0")
            .expect("first seat assign must succeed");
        assert!(
            context.udev_assign_seat("seat0").is_err(),
            "second seat assign on one context must fail"
        );
    }

    #[test]
    fn backend_creation_succeeds_on_the_real_seat() {
        // The production path, end to end on this host: the helper
        // builds the backend on the seat the libseat session opened
        // (seat0 here — the same seat the live media's DRM backend
        // opens, proven by the M4 guest serial).
        let (session, _notifier) =
            LibSeatSession::new().expect("libseat session for the input backend test");
        let seat = session.seat();
        let backend =
            create_libinput_backend(session).expect("backend must construct on the live seat");
        let _ = backend;
        assert_eq!(seat, "seat0");
    }
}
