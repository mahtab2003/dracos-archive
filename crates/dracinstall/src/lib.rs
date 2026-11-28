//! dracinstall — dracOS installer engine (Phase 9).
//!
//! The installer is a library first and a program second. The
//! install-plan model, its validation, fstab generation, read-only
//! dual-boot detection and the install log are all pure logic:
//! testable on the host with no disk attached. The destructive
//! steps live in [`apply`]: `apply_layout` partitions, formats
//! (LUKS2 included) and mounts a target tree from a validated
//! plan, so the TUI front-end (M6) and the CLI share exactly one
//! implementation. [`install`] installs the system into that
//! target tree, and [`bootloader`] installs GRUB2 (built from
//! source) and generates `grub.cfg`. No step here writes to any
//! disk except through `apply_layout` (or its `--dry-run`
//! preview).
//!
//! Design doc: `docs/PHASE9-DESIGN.md` (decisions 1, 4–8, 10).

pub mod apply;
pub mod bootloader;
pub mod dualboot;
pub mod engine;
pub mod fstab;
pub mod install;
pub mod log;
pub mod plan;
pub mod plan_json;
pub mod probe;
pub mod progress;
pub mod tui;
