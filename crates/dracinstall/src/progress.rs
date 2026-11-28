//! Progress events from the install engine to a front-end
//! (Phase 9 M6, step 2).
//!
//! The engine (`apply_layout`, `install_system`,
//! `install_bootloader`) runs synchronously and blocks for
//! minutes, so a front-end cannot poll it. Instead each engine
//! function takes an optional [`ProgressSender`] in its config
//! and emits [`ProgressEvent`]s at its phase boundaries; the
//! front-end (the TUI's worker thread in `main.rs`, or any
//! future GUI) drains the channel and renders them. The events
//! are plain data — no callbacks, no shared state — so the
//! engine stays testable with `progress: None`.
//!
//! Phase names are stable strings (the TUI maps them to its
//! step list, and tests assert on them). A front-end must
//! treat an unknown phase name as a detail line, never as an
//! error: new engine phases may appear without a TUI change.

use std::sync::mpsc::Sender;

/// One progress event from the install engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    /// A named install phase started.
    Started(&'static str),
    /// A named install phase finished.
    Finished(&'static str),
    /// A free-form detail line for the phase in progress
    /// (e.g. which partition is being formatted, which package
    /// group is being installed). Never contains a secret.
    Detail(String),
    /// The whole install finished successfully.
    Done,
    /// The whole install failed; the string names the step
    /// (the same text the install log records).
    Failed(String),
}

/// Channel end an engine function sends progress events to.
/// `None` in a config means "no front-end attached".
pub type ProgressSender = Sender<ProgressEvent>;

/// Writing the partition table (apply).
pub const PHASE_PARTITION: &str = "partition";
/// Formatting the partitions (apply).
pub const PHASE_FORMAT: &str = "format";
/// Mounting the target tree (apply).
pub const PHASE_MOUNT: &str = "mount";
/// Installing the package groups (install).
pub const PHASE_PACKAGES: &str = "packages";
/// Writing the base configuration (install).
pub const PHASE_CONFIG: &str = "config";
/// Installing GRUB (bootloader).
pub const PHASE_BOOTLOADER: &str = "bootloader";
/// Writing grub.cfg (bootloader).
pub const PHASE_BOOT_MENU: &str = "boot-menu";

/// All phases, in install order, for a front-end's step list.
pub const ALL_PHASES: [&str; 7] = [
    PHASE_PARTITION,
    PHASE_FORMAT,
    PHASE_MOUNT,
    PHASE_PACKAGES,
    PHASE_CONFIG,
    PHASE_BOOTLOADER,
    PHASE_BOOT_MENU,
];

/// Human label for a phase name, for front-ends to display.
/// Unknown names are shown as-is (see the module docs).
pub fn phase_label(phase: &str) -> String {
    match phase {
        PHASE_PARTITION => "Partitioning the disk".to_string(),
        PHASE_FORMAT => "Formatting partitions".to_string(),
        PHASE_MOUNT => "Mounting the target system".to_string(),
        PHASE_PACKAGES => "Installing packages".to_string(),
        PHASE_CONFIG => "Writing system configuration".to_string(),
        PHASE_BOOTLOADER => "Installing the bootloader".to_string(),
        PHASE_BOOT_MENU => "Writing the boot menu".to_string(),
        other => other.to_string(),
    }
}

/// Send one event, ignoring a dead receiver: the front-end
/// may have quit (Ctrl-C), and the engine must keep going —
/// or fail on its own terms — rather than panic on a send.
pub fn emit(tx: &Option<ProgressSender>, event: ProgressEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event);
    }
}
