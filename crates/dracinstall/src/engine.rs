//! The install engine as one call (Phase 9 M6, step 2).
//!
//! [`run_install`] is what a front-end (the TUI, later the
//! GUI) runs in a worker thread: `apply_layout` →
//! `install_system` → `install_bootloader`, in that order,
//! with [`ProgressEvent`]s flowing to the front-end over the
//! channel the caller supplies. The bootloader step stages
//! the live kernel into `<target>/boot` first when the
//! caller set `BootloaderConfig::kernel_dir` (the TUI does:
//! it fuses install + bootloader into one run, so no shell
//! step can stage the kernel between them — M6 verify run
//! 3); the CLI leaves it unset and stages from the shell
//! (the M5 flow). The three engine functions
//! emit their own phase events; the runner only adds the two
//! terminal events — [`ProgressEvent::Done`] on success,
//! [`ProgressEvent::Failed`] naming the step on failure —
//! so a front-end sees exactly one terminal event per run.
//!
//! The runner takes the configs the caller built (the TUI
//! fills them from its flags: repo, dracpkg binary, GRUB
//! trees, target root). Dual-boot entries (`others`) come
//! from the caller too: the TUI passes an empty list for an
//! erase install, and the entries it detected for an
//! alongside install when that lands.

use crate::apply::{apply_layout, ApplyConfig};
use crate::bootloader::{install_bootloader, BootloaderConfig, InstalledBootloader};
use crate::dualboot::DetectedOs;
use crate::install::{install_system, InstallConfig, InstalledSystem};
use crate::log::InstallLog;
use crate::plan::InstallPlan;
use crate::progress::{ProgressEvent, ProgressSender};

/// The three engine configs for one install run, plus the
/// detected other OSes for the boot menu (empty for erase).
pub struct EngineConfig {
    pub apply: ApplyConfig,
    pub install: InstallConfig,
    pub bootloader: BootloaderConfig,
    pub others: Vec<DetectedOs>,
}

/// What [`run_install`] installed.
pub struct InstallOutcome {
    pub installed: InstalledSystem,
    pub bootloader: InstalledBootloader,
}

/// Run the whole install: partition + format + mount, then
/// packages + base config, then the bootloader. Sends
/// [`ProgressEvent::Done`] on success, or
/// [`ProgressEvent::Failed`] (and returns the error) on the
/// first failure. A failure mid-run leaves whatever the
/// engine already wrote in place — re-running the install
/// from the same plan is the recovery (M7 power-cut
/// scenario), and the install log names the failed step.
pub fn run_install(
    plan: &InstallPlan,
    engine: &EngineConfig,
    log: &InstallLog,
    tx: &ProgressSender,
) -> Result<InstallOutcome, String> {
    // The runner's own sends (the engine functions emit their
    // phase events through the configs): a dead receiver means
    // the front-end quit, and the run must still finish or fail
    // on its own terms.
    let send = |event: ProgressEvent| {
        let _ = tx.send(event);
    };
    let layout = apply_layout(plan, &engine.apply, log).map_err(|e| {
        send(ProgressEvent::Failed(e.clone()));
        e
    })?;
    let installed = install_system(plan, &layout, &engine.install, log).map_err(|e| {
        send(ProgressEvent::Failed(e.clone()));
        e
    })?;
    let bootloader = install_bootloader(plan, &layout, &engine.others, &engine.bootloader, log)
        .map_err(|e| {
            send(ProgressEvent::Failed(e.clone()));
            e
        })?;
    send(ProgressEvent::Done);
    Ok(InstallOutcome {
        installed,
        bootloader,
    })
}
