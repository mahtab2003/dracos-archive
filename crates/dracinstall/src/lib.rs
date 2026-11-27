//! dracinstall — dracOS installer engine (Phase 9, M1: engine core).
//!
//! The installer is a library first and a program second. The
//! install-plan model, its validation, fstab generation, read-only
//! dual-boot detection and the install log are all pure logic:
//! testable on the host with no disk attached. The destructive
//! steps (partition, format, mount, install, bootloader — M2–M5)
//! are separate `apply_*` functions that take a *validated* plan,
//! so the TUI front-end (M6) and the CLI share exactly one
//! implementation. No step here writes to any disk.
//!
//! Design doc: `docs/PHASE9-DESIGN.md` (decisions 1, 4–8, 10).

pub mod dualboot;
pub mod fstab;
pub mod log;
pub mod plan;
pub mod probe;
