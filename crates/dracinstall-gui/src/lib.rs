//! `dracinstall-gui` — the dracOS graphical installer
//! (Phase 14 M1 skeleton + M2 user step and live client).
//!
//! Offscreen render first (design D4, the greeter/lock/settings
//! pattern): the installer window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: the edition list is the engine's own
//! [`Edition`] (`min_root_mib()` per edition), the disk list
//! comes from the engine's read-only probe model
//! ([`load_disks`]), and the summary step assembles a real
//! [`InstallPlan`] and runs the engine's [`validate`] on it —
//! validation errors render on the summary frame and block
//! Install. The Installing step maps the engine's
//! [`ProgressEvent`]s (via [`InstallRunner`]'s worker thread,
//! or via [`Installer::feed_event`] for scripted tests) to a
//! phase, a capped detail log, and done/failed.
//!
//! Deliberate omissions (M2 scope): Alongside/Manual layouts
//! stay CLI-only (design D10 — erase/guided only); the user
//! password and the LUKS passphrase live only in a
//! [`ZeroizingPassphrase`] — never logged, never rendered,
//! zeroed on drop. The engine's [`validate`] has no user
//! password *confirmation* field, so a password/confirm
//! mismatch is checked GUI-side in [`Installer::build_plan`]
//! (the engine and the TUI are untouched). Timezone/locale/
//! keyboard are Phase 9 debt carried forward: the engine
//! validates them and ships working defaults (UTC,
//! `en_GB.UTF-8`, `us`), so the plan is valid without GUI
//! fields for them, and the M2 User-step contract fixes the
//! Tab cycle to the three user fields — adding three more
//! fields would break the compositor test's key sequence.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::thread::JoinHandle;

use dracinstall::engine::{run_install, EngineConfig, InstallOutcome};
use dracinstall::log::InstallLog;
use dracinstall::plan::{validate, Edition, Filesystem, InstallPlan};
use dracinstall::probe::{list_disks, probe_disk, DiskProbe};
use dracinstall::progress::{phase_label, ProgressEvent, ALL_PHASES};
use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
/// Frame height.
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// Title baseline.
pub const TITLE_Y: i32 = 40;
/// Step title baseline.
pub const STEP_Y: i32 = 76;
/// First content row top.
pub const LIST_Y0: u32 = 120;
/// Content row height.
pub const ROW_H: u32 = 32;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;
/// Detail lines kept for the Installing frame (last N only).
pub const DETAIL_CAP: usize = 8;
/// Install progress bar top.
pub const PROGRESS_Y: u32 = 170;
/// Install progress bar height.
pub const PROGRESS_H: u32 = 16;

/// One installer step, in walk order. The first seven are the
/// numbered steps ("Step N of 7"); Done/Failed are terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Edition,
    Disk,
    Layout,
    User,
    Summary,
    Installing,
    Done,
    Failed,
}

impl Step {
    /// 1-based number for the "Step N of 7" indicator, or
    /// `None` for the terminal steps.
    pub fn number(self) -> Option<usize> {
        match self {
            Step::Welcome => Some(1),
            Step::Edition => Some(2),
            Step::Disk => Some(3),
            Step::Layout => Some(4),
            Step::User => Some(5),
            Step::Summary => Some(6),
            Step::Installing => Some(7),
            Step::Done | Step::Failed => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Step::Welcome => "Welcome",
            Step::Edition => "Choose an edition",
            Step::Disk => "Choose a disk",
            Step::Layout => "Layout and hostname",
            Step::User => "Create your user account",
            Step::Summary => "Summary",
            Step::Installing => "Installing",
            Step::Done => "Installation complete",
            Step::Failed => "Installation failed",
        }
    }

    pub fn next(self) -> Option<Step> {
        match self {
            Step::Welcome => Some(Step::Edition),
            Step::Edition => Some(Step::Disk),
            Step::Disk => Some(Step::Layout),
            Step::Layout => Some(Step::User),
            Step::User => Some(Step::Summary),
            Step::Summary => Some(Step::Installing),
            Step::Installing | Step::Done | Step::Failed => None,
        }
    }

    pub fn prev(self) -> Option<Step> {
        match self {
            Step::Welcome => None,
            Step::Edition => Some(Step::Welcome),
            Step::Disk => Some(Step::Edition),
            Step::Layout => Some(Step::Disk),
            Step::User => Some(Step::Layout),
            Step::Summary => Some(Step::User),
            Step::Installing => None,
            Step::Done => None,
            Step::Failed => Some(Step::Summary),
        }
    }
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallerKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    /// Back: go to the previous step — except on the Layout
    /// step, where it deletes the last character of the focused
    /// text field when that field is non-empty (there is no
    /// separate backspace key in this minimal key set).
    Back,
    Tab,
    /// A typed character for the focused text field (hostname
    /// or passphrase).
    Char(char),
}

/// One edition row: the engine edition plus its GUI label and
/// description. The minimum root size comes from the edition
/// itself (`Edition::min_root_mib()`), never from a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditionRow {
    pub edition: Edition,
    pub label: &'static str,
    pub description: &'static str,
}

/// All three editions, in picker order. Default selection is
/// Desktop (index 2).
pub fn edition_rows() -> [EditionRow; 3] {
    [
        EditionRow {
            edition: Edition::Core,
            label: "Core",
            description: "Command-line system — kernel, shell, core tools",
        },
        EditionRow {
            edition: Edition::Tui,
            label: "Core + TUI",
            description: "Adds the text interface suite",
        },
        EditionRow {
            edition: Edition::Desktop,
            label: "Desktop",
            description: "Core + TUI + the full graphical desktop",
        },
    ]
}

/// Filesystem choices offered on the Layout step (ext4 default
/// — the TUI's `FilesystemChoice`, same order and labels).
pub const FILESYSTEM_CHOICES: [Filesystem; 3] =
    [Filesystem::Ext4, Filesystem::Btrfs, Filesystem::Xfs];

/// One candidate target disk, from the engine's probe model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRow {
    pub name: String,
    pub size_bytes: u64,
    /// `"gpt"` / `"mbr"`, or `None` for a blank/unreadable disk
    /// (a blank disk is a valid target, not an error).
    pub table_kind: Option<String>,
    /// Partitions sysfs reports for the disk.
    pub partitions: usize,
}

impl DiskRow {
    pub fn from_probe(probe: &DiskProbe) -> DiskRow {
        DiskRow {
            name: probe.device.name.clone(),
            size_bytes: probe.size_bytes(),
            table_kind: probe.table_kind.clone(),
            partitions: probe.device.partitions.len(),
        }
    }

    pub fn table_label(&self) -> &str {
        self.table_kind.as_deref().unwrap_or("blank")
    }

    /// `vda — 8.0G — mbr — 2 partitions`.
    pub fn summary(&self) -> String {
        format!(
            "{} — {} — {} — {} partition{}",
            self.name,
            human_size(self.size_bytes),
            self.table_label(),
            self.partitions,
            if self.partitions == 1 { "" } else { "s" }
        )
    }
}

/// List every installable disk under a sysfs root, probing
/// each one's table from the device root. Read-only: no disk
/// is touched.
pub fn load_disks(sys_root: &Path, dev_root: &Path) -> Result<Vec<DiskRow>, String> {
    let mut rows = Vec::new();
    for device in list_disks(sys_root)? {
        let probe = probe_disk(sys_root, dev_root, &device.name)?;
        rows.push(DiskRow::from_probe(&probe));
    }
    Ok(rows)
}

/// Human size: "475 B", "2.0 KB", "300.0 MB", "4.0 GB".
pub fn human_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else if size < 1024 * 1024 * 1024 {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", size as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// A passphrase buffer that is zeroed on drop (design D5).
/// The bytes are never logged and never rendered — the frame
/// shows asterisks only. The zeroing uses volatile writes so
/// the compiler cannot elide it as a dead store.
pub struct ZeroizingPassphrase {
    bytes: Vec<u8>,
}

impl ZeroizingPassphrase {
    pub fn new() -> Self {
        ZeroizingPassphrase { bytes: Vec::new() }
    }

    fn zero(&mut self) {
        for b in self.bytes.iter_mut() {
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
    }

    /// Zero the buffer in place (volatile writes). Called by
    /// [`Drop`], by [`ZeroizingPassphrase::set`] for the old
    /// contents, and directly by tests.
    pub fn zeroize(&mut self) {
        self.zero();
    }

    /// Replace the contents, zeroing the previous bytes first.
    pub fn set(&mut self, text: &str) {
        self.zero();
        self.bytes = text.as_bytes().to_vec();
    }

    pub fn push(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.bytes
            .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }

    pub fn pop(&mut self) {
        // Remove one whole UTF-8 character (the last one).
        if self.bytes.is_empty() {
            return;
        }
        let mut end = self.bytes.len();
        while end > 0 && (self.bytes[end - 1] & 0xC0) == 0x80 {
            end -= 1;
        }
        if end > 0 {
            end -= 1;
        }
        for b in &mut self.bytes[end..] {
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.bytes.truncate(end);
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Asterisks only — the passphrase itself is never shown.
    pub fn masked(&self) -> String {
        let n = String::from_utf8_lossy(&self.bytes).chars().count();
        "*".repeat(n)
    }

    /// Test-only probe of the buffer's address + length, so a
    /// test can prove the bytes are zero after drop. Reading
    /// through it after drop is only valid in that test, where
    /// no allocation happens between the drop and the read.
    #[cfg(test)]
    pub fn probe(&self) -> (*const u8, usize) {
        (self.bytes.as_ptr(), self.bytes.len())
    }
}

impl Default for ZeroizingPassphrase {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ZeroizingPassphrase {
    fn drop(&mut self) {
        self.zero();
    }
}

/// Which Layout-step field has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutField {
    Filesystem,
    Hostname,
    Luks,
    Passphrase,
    PassphraseConfirm,
}

const LAYOUT_FIELDS: [LayoutField; 5] = [
    LayoutField::Filesystem,
    LayoutField::Hostname,
    LayoutField::Luks,
    LayoutField::Passphrase,
    LayoutField::PassphraseConfirm,
];

/// Which User-step field has keyboard focus. Tab cycles
/// Username → Password → Confirm (wrap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserField {
    Username,
    Password,
    PasswordConfirm,
}

const USER_FIELDS: [UserField; 3] = [
    UserField::Username,
    UserField::Password,
    UserField::PasswordConfirm,
];

/// The installer state machine.
pub struct Installer {
    pub theme: Theme,
    pub step: Step,
    /// Index into [`edition_rows`]; Desktop (2) by default.
    pub edition_sel: usize,
    pub disks: Vec<DiskRow>,
    pub disk_sel: usize,
    pub disk_error: Option<String>,
    /// Index into [`FILESYSTEM_CHOICES`]; ext4 (0) by default.
    pub fs_sel: usize,
    pub hostname: String,
    pub luks: bool,
    pub passphrase: ZeroizingPassphrase,
    pub passphrase_confirm: ZeroizingPassphrase,
    pub layout_field: LayoutField,
    /// True when the machine boots via UEFI (an EFI system
    /// partition is then required by the plan).
    pub efi: bool,
    /// Login name of the first user (default `"drac"` — the
    /// engine's own default; shown in plain text on the User
    /// step).
    pub username: String,
    /// First user's password, in a zeroizing guard — never
    /// logged, never rendered (asterisks only). Filled from the
    /// User step; [`Installer::set_user_password`] is the
    /// setter for tests and the selftest.
    pub user_password: ZeroizingPassphrase,
    /// Confirmation of the first user's password, same guard.
    /// Checked GUI-side in [`Installer::build_plan`]: the
    /// engine's [`InstallPlan`] has no confirm field.
    pub user_password_confirm: ZeroizingPassphrase,
    /// Which User-step field has keyboard focus.
    pub user_field: UserField,
    pub status: String,
    /// Phase the engine is currently in (`Started`, not yet
    /// `Finished`), if any.
    pub current_phase: Option<String>,
    /// Phases the engine has finished, in order.
    pub finished_phases: Vec<String>,
    /// Last [`DETAIL_CAP`] detail lines, oldest first.
    pub detail_log: Vec<String>,
    /// The engine's `Failed` reason, verbatim.
    pub failure_reason: Option<String>,
    /// Validation errors from the last [`Installer::build_plan`]
    /// on the Summary step; empty means the plan is valid.
    pub validation_errors: Vec<String>,
}

impl Installer {
    pub fn new(theme: Theme) -> Installer {
        Installer {
            theme,
            step: Step::Welcome,
            edition_sel: 2,
            disks: Vec::new(),
            disk_sel: 0,
            disk_error: None,
            fs_sel: 0,
            hostname: "dracos".to_string(),
            luks: false,
            passphrase: ZeroizingPassphrase::new(),
            passphrase_confirm: ZeroizingPassphrase::new(),
            layout_field: LayoutField::Filesystem,
            efi: true,
            username: "drac".to_string(),
            user_password: ZeroizingPassphrase::new(),
            user_password_confirm: ZeroizingPassphrase::new(),
            user_field: UserField::Username,
            status: String::new(),
            current_phase: None,
            finished_phases: Vec::new(),
            detail_log: Vec::new(),
            failure_reason: None,
            validation_errors: Vec::new(),
        }
    }

    pub fn edition(&self) -> Edition {
        edition_rows()[self.edition_sel].edition
    }

    pub fn selected_edition_row(&self) -> EditionRow {
        edition_rows()[self.edition_sel]
    }

    pub fn filesystem(&self) -> Filesystem {
        FILESYSTEM_CHOICES[self.fs_sel]
    }

    pub fn selected_disk(&self) -> Option<&DiskRow> {
        self.disks.get(self.disk_sel)
    }

    /// Fill the disk list from a sysfs + device root (the live
    /// roots are `/sys` and `/dev`; tests pass a fixture tree).
    pub fn load_disks_into(&mut self, sys_root: &Path, dev_root: &Path) {
        match load_disks(sys_root, dev_root) {
            Ok(disks) => {
                self.disks = disks;
                self.disk_error = None;
                if self.disk_sel >= self.disks.len() {
                    self.disk_sel = self.disks.len().saturating_sub(1);
                }
            }
            Err(e) => {
                self.disks = Vec::new();
                self.disk_error = Some(e);
                self.disk_sel = 0;
            }
        }
    }

    /// The first user's password (fills the zeroizing guard;
    /// the password itself is never logged or rendered).
    pub fn set_user_password(&mut self, password: &str) {
        self.user_password.set(password);
    }

    /// Confirmation of the first user's password (same guard).
    pub fn set_user_password_confirm(&mut self, password: &str) {
        self.user_password_confirm.set(password);
    }

    /// The first user's password as plain text, for the plan
    /// only — never logged, never rendered. The bytes live in
    /// the zeroizing guard and are copied out here for the
    /// engine, which needs a `String`.
    pub fn user_password_text(&self) -> String {
        String::from_utf8_lossy(self.user_password.as_bytes()).into_owned()
    }

    fn user_password_confirm_text(&self) -> String {
        String::from_utf8_lossy(self.user_password_confirm.as_bytes()).into_owned()
    }

    pub fn set_passphrase(&mut self, text: &str) {
        self.passphrase.set(text);
    }

    pub fn set_passphrase_confirm(&mut self, text: &str) {
        self.passphrase_confirm.set(text);
    }

    /// Assemble the real install plan from the GUI state and
    /// run the engine's validation on it. `Err` is the full
    /// list of problems (a missing disk is one of them). The
    /// user password/confirm mismatch is checked here,
    /// GUI-side: the engine's plan has no confirm field, so
    /// [`validate`] cannot see it.
    pub fn build_plan(&self) -> Result<InstallPlan, Vec<String>> {
        let Some(disk) = self.selected_disk() else {
            return Err(vec!["no target disk selected".to_string()]);
        };
        let mut plan = InstallPlan::guided(&disk.name, disk.size_bytes, self.efi);
        plan.edition = self.edition();
        plan.root_fs = self.filesystem();
        plan.hostname = self.hostname.clone();
        plan.encrypted = self.luks;
        if self.luks {
            let pw = String::from_utf8_lossy(self.passphrase.as_bytes()).into_owned();
            let confirm = String::from_utf8_lossy(self.passphrase_confirm.as_bytes()).into_owned();
            plan.encryption_passphrase = Some(pw);
            plan.encryption_passphrase_confirm = Some(confirm);
        }
        plan.username = self.username.clone();
        plan.user_password = self.user_password_text();
        let mut errs = match validate(&plan) {
            Ok(()) => Vec::new(),
            Err(errs) => errs,
        };
        if self.user_password_text() != self.user_password_confirm_text() {
            errs.push("user passwords do not match".to_string());
        }
        if errs.is_empty() {
            Ok(plan)
        } else {
            Err(errs)
        }
    }

    /// Re-run [`Installer::build_plan`] and remember its
    /// errors for the Summary frame.
    pub fn refresh_summary(&mut self) {
        self.validation_errors = match self.build_plan() {
            Ok(_) => Vec::new(),
            Err(errs) => errs,
        };
    }

    /// Move to the Installing step with a validated plan.
    /// On validation failure the installer stays on Summary
    /// with the errors shown.
    pub fn start_install(&mut self) -> Result<(), Vec<String>> {
        match self.build_plan() {
            Ok(_) => {
                self.step = Step::Installing;
                self.current_phase = None;
                self.finished_phases = Vec::new();
                self.detail_log = Vec::new();
                self.failure_reason = None;
                self.status = "installing".to_string();
                Ok(())
            }
            Err(errs) => {
                self.validation_errors = errs.clone();
                self.status = "cannot install: fix the errors above".to_string();
                Err(errs)
            }
        }
    }

    /// Drive the Installing state machine with one engine
    /// event. Tests feed a scripted stream; the live path is
    /// [`InstallRunner::poll`]. `Done`/`Failed` move the step
    /// (the failure reason is kept verbatim).
    pub fn feed_event(&mut self, ev: ProgressEvent) {
        match ev {
            ProgressEvent::Started(phase) => {
                self.current_phase = Some(phase.to_string());
            }
            ProgressEvent::Finished(phase) => {
                if !self.finished_phases.iter().any(|p| p == phase) {
                    self.finished_phases.push(phase.to_string());
                }
                if self.current_phase.as_deref() == Some(phase) {
                    self.current_phase = None;
                }
            }
            ProgressEvent::Detail(line) => {
                self.detail_log.push(line);
                if self.detail_log.len() > DETAIL_CAP {
                    let excess = self.detail_log.len() - DETAIL_CAP;
                    self.detail_log.drain(..excess);
                }
            }
            ProgressEvent::Done => {
                self.current_phase = None;
                self.step = Step::Done;
                self.status = "installation complete".to_string();
            }
            ProgressEvent::Failed(reason) => {
                self.current_phase = None;
                self.failure_reason = Some(reason);
                self.step = Step::Failed;
                self.status = "installation failed".to_string();
            }
        }
    }

    /// Install progress as a fraction of the engine's phases
    /// (finished phases / all phases; 1.0 once Done).
    pub fn progress_fraction(&self) -> f32 {
        if self.step == Step::Done {
            return 1.0;
        }
        self.finished_phases.len() as f32 / ALL_PHASES.len() as f32
    }

    fn go_next(&mut self) {
        match self.step {
            Step::Summary => {
                // Enter on Summary starts the install.
                let _ = self.start_install();
            }
            Step::Layout => {
                self.step = Step::User;
            }
            Step::User => {
                self.step = Step::Summary;
                self.refresh_summary();
            }
            Step::Disk => {
                if self.disks.is_empty() {
                    self.status = "no installable disks found".to_string();
                } else {
                    self.step = Step::Layout;
                }
            }
            Step::Installing | Step::Done | Step::Failed => {}
            _ => {
                if let Some(next) = self.step.next() {
                    self.step = next;
                }
            }
        }
    }

    fn go_back(&mut self) {
        // On Layout, Back deletes a character of the focused
        // text field when it is non-empty (see InstallerKey).
        // The User step behaves the same way: Back deletes a
        // character of the focused field when it is non-empty,
        // and goes back a step once the field is empty.
        if self.step == Step::Layout {
            match self.layout_field {
                LayoutField::Hostname if !self.hostname.is_empty() => {
                    self.hostname.pop();
                    return;
                }
                LayoutField::Passphrase if !self.passphrase.is_empty() => {
                    self.passphrase.pop();
                    return;
                }
                LayoutField::PassphraseConfirm if !self.passphrase_confirm.is_empty() => {
                    self.passphrase_confirm.pop();
                    return;
                }
                _ => {}
            }
        }
        if self.step == Step::User {
            match self.user_field {
                UserField::Username if !self.username.is_empty() => {
                    self.username.pop();
                    return;
                }
                UserField::Password if !self.user_password.is_empty() => {
                    self.user_password.pop();
                    return;
                }
                UserField::PasswordConfirm if !self.user_password_confirm.is_empty() => {
                    self.user_password_confirm.pop();
                    return;
                }
                _ => {}
            }
        }
        if let Some(prev) = self.step.prev() {
            self.step = prev;
            if self.step == Step::Summary {
                self.refresh_summary();
            }
        }
    }

    fn cycle_fs(&mut self, dir: i32) {
        let n = FILESYSTEM_CHOICES.len() as i32;
        self.fs_sel = (self.fs_sel as i32 + dir).rem_euclid(n) as usize;
    }

    pub fn apply_key(&mut self, key: InstallerKey) {
        match self.step {
            Step::Edition => match key {
                InstallerKey::Up => {
                    self.edition_sel = self.edition_sel.saturating_sub(1);
                }
                InstallerKey::Down => {
                    if self.edition_sel + 1 < edition_rows().len() {
                        self.edition_sel += 1;
                    }
                }
                InstallerKey::Enter => self.go_next(),
                InstallerKey::Back => self.go_back(),
                _ => {}
            },
            Step::Disk => match key {
                InstallerKey::Up => {
                    self.disk_sel = self.disk_sel.saturating_sub(1);
                }
                InstallerKey::Down => {
                    if !self.disks.is_empty() && self.disk_sel + 1 < self.disks.len() {
                        self.disk_sel += 1;
                    }
                }
                InstallerKey::Enter => self.go_next(),
                InstallerKey::Back => self.go_back(),
                _ => {}
            },
            Step::Layout => match key {
                InstallerKey::Tab => {
                    let idx = LAYOUT_FIELDS
                        .iter()
                        .position(|f| *f == self.layout_field)
                        .unwrap_or(0);
                    self.layout_field = LAYOUT_FIELDS[(idx + 1) % LAYOUT_FIELDS.len()];
                }
                InstallerKey::Up | InstallerKey::Down => match self.layout_field {
                    LayoutField::Filesystem => {
                        self.cycle_fs(if key == InstallerKey::Up { -1 } else { 1 });
                    }
                    LayoutField::Luks => {
                        self.luks = !self.luks;
                    }
                    _ => {}
                },
                InstallerKey::Left | InstallerKey::Right => match self.layout_field {
                    LayoutField::Filesystem => {
                        self.cycle_fs(if key == InstallerKey::Left { -1 } else { 1 });
                    }
                    LayoutField::Luks => {
                        self.luks = !self.luks;
                    }
                    _ => {}
                },
                InstallerKey::Char(c) => match self.layout_field {
                    LayoutField::Hostname => {
                        if validate_hostname_char(c) {
                            self.hostname.push(c);
                        }
                    }
                    LayoutField::Passphrase => self.passphrase.push(c),
                    LayoutField::PassphraseConfirm => self.passphrase_confirm.push(c),
                    _ => {}
                },
                InstallerKey::Enter => self.go_next(),
                InstallerKey::Back => self.go_back(),
            },
            Step::User => match key {
                InstallerKey::Tab => {
                    let idx = USER_FIELDS
                        .iter()
                        .position(|f| *f == self.user_field)
                        .unwrap_or(0);
                    self.user_field = USER_FIELDS[(idx + 1) % USER_FIELDS.len()];
                }
                InstallerKey::Char(c) => match self.user_field {
                    UserField::Username => {
                        // The engine's validate_name allows
                        // [a-z0-9_-] only (lowercase first); anything
                        // else is rejected at the key, like the
                        // hostname field rejects '_' on Layout.
                        if validate_username_char(c) {
                            self.username.push(c);
                        }
                    }
                    UserField::Password => self.user_password.push(c),
                    UserField::PasswordConfirm => self.user_password_confirm.push(c),
                },
                InstallerKey::Enter => self.go_next(),
                InstallerKey::Back => self.go_back(),
                _ => {}
            },
            Step::Installing | Step::Done => {}
            Step::Welcome | Step::Summary | Step::Failed => match key {
                InstallerKey::Enter => self.go_next(),
                InstallerKey::Back => self.go_back(),
                _ => {}
            },
        }
    }

    pub fn footer_line(&self) -> String {
        match self.step {
            Step::Welcome => "Enter continue · Esc back".to_string(),
            Step::Edition => "↑↓ choose edition · Enter continue · Esc back".to_string(),
            Step::Disk => "↑↓ choose disk · Enter continue · Esc back".to_string(),
            Step::Layout => {
                "Tab next field · ↑↓/←→ change · type to edit · Enter continue · Esc back"
                    .to_string()
            }
            Step::User => "Tab next field · type to edit · Enter continue · Esc back".to_string(),
            Step::Summary => "Enter install · Esc back to User".to_string(),
            Step::Installing => "Installing — do not power off".to_string(),
            Step::Done => "Installation complete — reboot to start dracOS".to_string(),
            Step::Failed => "Esc back to Summary to try again".to_string(),
        }
    }

    /// The Summary frame's plan lines (edition, disk, layout,
    /// filesystem, hostname, user, encryption). Validation
    /// errors are separate ([`Installer::validation_errors`]).
    pub fn summary_lines(&self) -> Vec<String> {
        let disk = self
            .selected_disk()
            .map(|d| d.summary())
            .unwrap_or_else(|| "no disk selected".to_string());
        let row = self.selected_edition_row();
        vec![
            format!(
                "Edition: {} — {} (min root {} MiB)",
                row.label,
                row.description,
                row.edition.min_root_mib()
            ),
            format!("Target disk: {disk}"),
            "Layout: erase disk (guided)".to_string(),
            format!("Root filesystem: {}", self.filesystem().name()),
            format!("Hostname: {}", self.hostname),
            format!("User: {}", self.username),
            format!(
                "Encryption: {}",
                if self.luks { "on (LUKS2)" } else { "off" }
            ),
        ]
    }
}

fn validate_username_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
}

fn validate_hostname_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

/// Runs [`run_install`] in a worker thread and feeds its
/// [`ProgressEvent`]s into the installer. The engine does the
/// installing; this struct only owns the thread + channel.
pub struct InstallRunner {
    rx: Receiver<ProgressEvent>,
    handle: Option<JoinHandle<Result<InstallOutcome, String>>>,
}

impl InstallRunner {
    pub fn start(plan: InstallPlan, engine: EngineConfig, log: InstallLog) -> InstallRunner {
        let (tx, rx) = channel();
        let handle = std::thread::spawn(move || run_install(&plan, &engine, &log, &tx));
        InstallRunner {
            rx,
            handle: Some(handle),
        }
    }

    /// Drain every event the worker has sent so far into the
    /// installer (non-blocking).
    pub fn poll(&mut self, installer: &mut Installer) {
        while let Ok(ev) = self.rx.try_recv() {
            installer.feed_event(ev);
        }
    }

    pub fn finished(&self) -> bool {
        self.handle
            .as_ref()
            .map(|h| h.is_finished())
            .unwrap_or(true)
    }
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Count pixels equal to `colour` inside the given rectangle.
    pub fn count_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) == colour {
                    n += 1;
                }
            }
        }
        n
    }

    /// Count pixels NOT equal to `colour` inside the given
    /// rectangle (antialiased text has few exact-colour pixels
    /// for thin glyphs, so "something was drawn here" is the
    /// robust check).
    pub fn count_not_in(&self, colour: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if self.pixel(x, y) != colour {
                    n += 1;
                }
            }
        }
        n
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.push(((p >> 16) & 0xFF) as u8);
            out.push(((p >> 8) & 0xFF) as u8);
            out.push((p & 0xFF) as u8);
            out.push(((p >> 24) & 0xFF) as u8);
        }
        out
    }
}

fn blend(dst: u32, colour: u32, coverage: u8) -> u32 {
    let a = coverage as u32;
    let inv = 255 - a;
    let mix = |s: u32, d: u32| (s * a + d * inv) / 255;
    let r = mix((colour >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = mix((colour >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = mix(colour & 0xFF, dst & 0xFF);
    0xFF000000 | (r << 16) | (g << 8) | b
}

/// Load a fontdue font from a path (DejaVu Sans in this phase).
pub fn load_font(path: &Path) -> Result<fontdue::Font, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read font {}: {e}", path.display()))?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(|e| format!("cannot parse font {}: {e}", path.display()))
}

/// Advance width of `text` at `px` (fontdue metrics).
pub fn text_width(font: &fontdue::Font, text: &str, px: f32) -> f32 {
    text.chars()
        .map(|c| font.rasterize(c, px).0.advance_width)
        .sum()
}

fn draw_text(
    frame: &mut Frame,
    font: &fontdue::Font,
    text: &str,
    px: f32,
    mut x: i32,
    baseline_y: i32,
    colour: u32,
) {
    for c in text.chars() {
        let (m, cov) = font.rasterize(c, px);
        let ox = x + m.xmin;
        let oy = baseline_y - (m.ymin + m.height as i32);
        for row in 0..m.height {
            for col in 0..m.width {
                let coverage = cov[row * m.width + col];
                if coverage == 0 {
                    continue;
                }
                let px_x = ox + col as i32;
                let px_y = oy + row as i32;
                if px_x < 0 || px_y < 0 || px_x >= frame.width as i32 || px_y >= frame.height as i32
                {
                    continue;
                }
                let idx = (px_y * frame.width as i32 + px_x) as usize;
                frame.pixels[idx] = blend(frame.pixels[idx], colour, coverage);
            }
        }
        x += m.advance_width as i32;
    }
}

fn fill_rect(frame: &mut Frame, x0: u32, y0: u32, x1: u32, y1: u32, colour: u32) {
    for y in y0..y1.min(frame.height) {
        for x in x0..x1.min(frame.width) {
            frame.pixels[(y * frame.width + x) as usize] = colour;
        }
    }
}

/// Truncate `text` (from the end, with an ellipsis) so it fits
/// `max_width` px.
pub fn truncate_end(font: &fontdue::Font, text: &str, px: f32, max_width: f32) -> String {
    if text_width(font, text, px) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_w = text_width(font, ellipsis, px);
    let mut out = String::new();
    for c in text.chars() {
        let next = format!("{out}{c}");
        if text_width(font, &next, px) + ellipsis_w > max_width {
            break;
        }
        out = next;
    }
    format!("{out}{ellipsis}")
}

/// Right-align `text` at `right_x` (its right edge): returns the
/// x to draw at.
fn right_x(font: &fontdue::Font, text: &str, px: f32, right_x: i32) -> i32 {
    right_x - text_width(font, text, px) as i32
}

/// Draw one selectable row: field fill + 4 px accent tick when
/// selected, label in accent when selected, detail in muted.
#[allow(clippy::too_many_arguments)]
fn draw_row(
    frame: &mut Frame,
    font: &fontdue::Font,
    y0: u32,
    selected: bool,
    label: &str,
    detail: &str,
    field: u32,
    accent: u32,
    text: u32,
    muted: u32,
) {
    let y1 = y0 + ROW_H;
    if selected {
        fill_rect(frame, CONTENT_X, y0, frame.width - CONTENT_X, y1, field);
        fill_rect(frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
    }
    let baseline = (y0 + 22) as i32;
    draw_text(
        frame,
        font,
        label,
        18.0,
        CONTENT_X as i32 + 12,
        baseline,
        if selected { accent } else { text },
    );
    if !detail.is_empty() {
        let detail = truncate_end(font, detail, 16.0, (frame.width - CONTENT_X - 420) as f32);
        draw_text(frame, font, &detail, 16.0, 420, baseline, muted);
    }
}

pub fn render(installer: &Installer, font: &fontdue::Font) -> Frame {
    render_sized(installer, font, WIDTH, HEIGHT)
}

pub fn render_sized(installer: &Installer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &installer.theme.palette;
    let bg = p.background.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let field = p.field.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);

    draw_text(
        &mut frame,
        font,
        "dracOS Installer",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Step indicator, right-aligned ("Step N of 7" or the
    // terminal title).
    let indicator = match installer.step.number() {
        Some(n) => format!("Step {n} of 7 — {}", installer.step.title()),
        None => installer.step.title().to_string(),
    };
    draw_text(
        &mut frame,
        font,
        &indicator,
        20.0,
        right_x(font, &indicator, 20.0, (width - CONTENT_X) as i32),
        TITLE_Y,
        muted,
    );

    // Step title as the section header.
    draw_text(
        &mut frame,
        font,
        installer.step.title(),
        22.0,
        CONTENT_X as i32,
        STEP_Y,
        text,
    );

    match installer.step {
        Step::Welcome => {
            let lines = [
                "Welcome to dracOS.",
                "This installer will install dracOS on the disk you choose.",
                "The guided install erases the whole target disk —",
                "back up anything on it you want to keep first.",
                "",
                "Press Enter to choose an edition.",
            ];
            for (i, line) in lines.iter().enumerate() {
                draw_text(
                    &mut frame,
                    font,
                    line,
                    20.0,
                    CONTENT_X as i32,
                    (LIST_Y0 + i as u32 * ROW_H + 22) as i32,
                    if i == 0 { text } else { muted },
                );
            }
        }
        Step::Edition => {
            for (i, row) in edition_rows().iter().enumerate() {
                let y0 = LIST_Y0 + i as u32 * (ROW_H + 8);
                let detail = format!(
                    "{} · min root {} MiB",
                    row.description,
                    row.edition.min_root_mib()
                );
                draw_row(
                    &mut frame,
                    font,
                    y0,
                    i == installer.edition_sel,
                    row.label,
                    &detail,
                    field,
                    accent,
                    text,
                    muted,
                );
            }
        }
        Step::Disk => {
            if let Some(e) = &installer.disk_error {
                draw_text(
                    &mut frame,
                    font,
                    e,
                    18.0,
                    CONTENT_X as i32,
                    (LIST_Y0 + 22) as i32,
                    accent,
                );
            } else if installer.disks.is_empty() {
                draw_text(
                    &mut frame,
                    font,
                    "No installable disks found.",
                    18.0,
                    CONTENT_X as i32,
                    (LIST_Y0 + 22) as i32,
                    accent,
                );
            }
            for (i, disk) in installer.disks.iter().enumerate() {
                let y0 = LIST_Y0 + i as u32 * ROW_H;
                draw_row(
                    &mut frame,
                    font,
                    y0,
                    i == installer.disk_sel,
                    &disk.name,
                    &format!(
                        "{} · {} · {} partition{}",
                        human_size(disk.size_bytes),
                        disk.table_label(),
                        disk.partitions,
                        if disk.partitions == 1 { "" } else { "s" }
                    ),
                    field,
                    accent,
                    text,
                    muted,
                );
            }
        }
        Step::Layout => {
            let fs_label = match installer.filesystem() {
                Filesystem::Ext4 => "ext4 — journaling, default",
                Filesystem::Btrfs => "btrfs — checksums and snapshots",
                Filesystem::Xfs => "xfs — journaling, large files",
                _ => unreachable!("layout offers ext4/btrfs/xfs only"),
            };
            let rows: Vec<(LayoutField, String, String)> = vec![
                (
                    LayoutField::Filesystem,
                    "Filesystem".to_string(),
                    fs_label.to_string(),
                ),
                (
                    LayoutField::Hostname,
                    "Hostname".to_string(),
                    if installer.layout_field == LayoutField::Hostname {
                        format!("{}|", installer.hostname)
                    } else {
                        installer.hostname.clone()
                    },
                ),
                (
                    LayoutField::Luks,
                    "Encrypt root (LUKS)".to_string(),
                    if installer.luks {
                        "on".to_string()
                    } else {
                        "off".to_string()
                    },
                ),
                (
                    LayoutField::Passphrase,
                    "LUKS passphrase".to_string(),
                    if installer.luks {
                        if installer.passphrase.is_empty() {
                            "(not set)".to_string()
                        } else {
                            installer.passphrase.masked()
                        }
                    } else {
                        "—".to_string()
                    },
                ),
                (
                    LayoutField::PassphraseConfirm,
                    "Confirm passphrase".to_string(),
                    if installer.luks {
                        if installer.passphrase_confirm.is_empty() {
                            "(not set)".to_string()
                        } else {
                            installer.passphrase_confirm.masked()
                        }
                    } else {
                        "—".to_string()
                    },
                ),
            ];
            for (i, (fld, label, value)) in rows.iter().enumerate() {
                let y0 = LIST_Y0 + i as u32 * ROW_H;
                draw_row(
                    &mut frame,
                    font,
                    y0,
                    *fld == installer.layout_field,
                    label,
                    value,
                    field,
                    accent,
                    text,
                    muted,
                );
            }
            draw_text(
                &mut frame,
                font,
                "Guided erase install — the whole disk is erased.",
                16.0,
                CONTENT_X as i32,
                (LIST_Y0 + 5 * ROW_H + 24) as i32,
                muted,
            );
        }
        Step::User => {
            // The username is shown in plain text; the two
            // password fields show asterisks only — the secret
            // is never rendered (design D5).
            let rows: Vec<(UserField, String, String)> = vec![
                (
                    UserField::Username,
                    "Username".to_string(),
                    if installer.user_field == UserField::Username {
                        format!("{}|", installer.username)
                    } else {
                        installer.username.clone()
                    },
                ),
                (
                    UserField::Password,
                    "Password".to_string(),
                    if installer.user_password.is_empty() {
                        "(not set)".to_string()
                    } else {
                        installer.user_password.masked()
                    },
                ),
                (
                    UserField::PasswordConfirm,
                    "Confirm password".to_string(),
                    if installer.user_password_confirm.is_empty() {
                        "(not set)".to_string()
                    } else {
                        installer.user_password_confirm.masked()
                    },
                ),
            ];
            for (i, (fld, label, value)) in rows.iter().enumerate() {
                let y0 = LIST_Y0 + i as u32 * ROW_H;
                draw_row(
                    &mut frame,
                    font,
                    y0,
                    *fld == installer.user_field,
                    label,
                    value,
                    field,
                    accent,
                    text,
                    muted,
                );
            }
            draw_text(
                &mut frame,
                font,
                "The first user administers the system via dracdo; root login stays locked.",
                16.0,
                CONTENT_X as i32,
                (LIST_Y0 + 3 * ROW_H + 24) as i32,
                muted,
            );
        }
        Step::Summary => {
            for (i, line) in installer.summary_lines().iter().enumerate() {
                draw_text(
                    &mut frame,
                    font,
                    line,
                    18.0,
                    CONTENT_X as i32,
                    (LIST_Y0 + i as u32 * ROW_H + 22) as i32,
                    text,
                );
            }
            let err_y0 = LIST_Y0 + 7 * ROW_H + 16;
            if installer.validation_errors.is_empty() {
                draw_text(
                    &mut frame,
                    font,
                    "Ready to install — press Enter.",
                    18.0,
                    CONTENT_X as i32,
                    (err_y0 + 22) as i32,
                    muted,
                );
            } else {
                draw_text(
                    &mut frame,
                    font,
                    "Cannot install:",
                    18.0,
                    CONTENT_X as i32,
                    (err_y0 + 22) as i32,
                    accent,
                );
                for (i, err) in installer.validation_errors.iter().enumerate() {
                    let line = truncate_end(font, err, 16.0, (width - 2 * CONTENT_X) as f32);
                    draw_text(
                        &mut frame,
                        font,
                        &line,
                        16.0,
                        CONTENT_X as i32,
                        (err_y0 + 44 + i as u32 * 22) as i32,
                        accent,
                    );
                }
            }
        }
        Step::Installing => {
            let phase = match &installer.current_phase {
                Some(p) => phase_label(p),
                None => "Starting…".to_string(),
            };
            draw_text(
                &mut frame,
                font,
                &format!("Phase: {phase}"),
                20.0,
                CONTENT_X as i32,
                (LIST_Y0 + 22) as i32,
                text,
            );
            // Progress bar: field track, accent fill.
            fill_rect(
                &mut frame,
                CONTENT_X,
                PROGRESS_Y,
                width - CONTENT_X,
                PROGRESS_Y + PROGRESS_H,
                field,
            );
            let fill_w = ((width - 2 * CONTENT_X) as f32 * installer.progress_fraction()) as u32;
            if fill_w > 0 {
                fill_rect(
                    &mut frame,
                    CONTENT_X,
                    PROGRESS_Y,
                    CONTENT_X + fill_w,
                    PROGRESS_Y + PROGRESS_H,
                    accent,
                );
            }
            // Phase checklist.
            for (i, phase_name) in ALL_PHASES.iter().enumerate() {
                let state = if installer.finished_phases.iter().any(|p| p == phase_name) {
                    "done"
                } else if installer.current_phase.as_deref() == Some(phase_name) {
                    "running"
                } else {
                    "pending"
                };
                let mark = match state {
                    "done" => "✓",
                    "running" => "→",
                    _ => "·",
                };
                draw_text(
                    &mut frame,
                    font,
                    &format!("{mark} {}", phase_label(phase_name)),
                    16.0,
                    CONTENT_X as i32,
                    (PROGRESS_Y + PROGRESS_H + 32 + i as u32 * 22) as i32,
                    if state == "running" { text } else { muted },
                );
            }
            // Last detail lines.
            let log_y0 = PROGRESS_Y + PROGRESS_H + 32 + ALL_PHASES.len() as u32 * 22 + 16;
            for (i, line) in installer.detail_log.iter().enumerate() {
                let line = truncate_end(font, line, 16.0, (width - 2 * CONTENT_X) as f32);
                draw_text(
                    &mut frame,
                    font,
                    &line,
                    16.0,
                    CONTENT_X as i32,
                    (log_y0 + i as u32 * 22) as i32,
                    muted,
                );
            }
        }
        Step::Done => {
            draw_text(
                &mut frame,
                font,
                "dracOS is installed. Remove the install media and reboot.",
                20.0,
                CONTENT_X as i32,
                (LIST_Y0 + 22) as i32,
                text,
            );
        }
        Step::Failed => {
            let reason = installer
                .failure_reason
                .clone()
                .unwrap_or_else(|| "unknown error".to_string());
            let reason = truncate_end(font, &reason, 18.0, (width - 2 * CONTENT_X) as f32);
            draw_text(
                &mut frame,
                font,
                &reason,
                18.0,
                CONTENT_X as i32,
                (LIST_Y0 + 22) as i32,
                accent,
            );
            draw_text(
                &mut frame,
                font,
                "Re-running the same plan is the recovery — press Esc for the summary.",
                16.0,
                CONTENT_X as i32,
                (LIST_Y0 + 22 + ROW_H) as i32,
                muted,
            );
        }
    }

    // Fixed-position footer.
    draw_text(
        &mut frame,
        font,
        &installer.footer_line(),
        16.0,
        CONTENT_X as i32,
        FOOTER_Y,
        muted,
    );
    frame
}

/// Default font path on the VPS / sysroot (DejaVu Sans).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dracinstall-gui-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fabricated sysfs tree + device root: sda (4 GiB,
    /// blank) and vda (8 GiB, MBR with 2 partitions, sysfs
    /// vda1/vda2). Mirrors the `dracinstall::probe` fixture.
    fn fixture_sysfs() -> (PathBuf, PathBuf) {
        let base = tempfile_dir("sysfs");
        let sys = base.join("sys");
        let dev = base.join("dev");
        for (disk, sectors, parts) in [
            (
                "vda",
                16_777_216u64,
                vec![
                    ("vda1", 2048u64, 1_048_576u64),
                    ("vda2", 1_050_624, 15_726_592),
                ],
            ),
            ("sda", 8_388_608u64, vec![]),
        ] {
            let d = sys.join("block").join(disk);
            fs::create_dir_all(d.join("queue")).unwrap();
            fs::write(d.join("size"), format!("{sectors}\n")).unwrap();
            fs::write(d.join("dev"), "253:0\n").unwrap();
            fs::write(d.join("queue/rotational"), "0\n").unwrap();
            for (pname, start, size) in parts {
                let p = d.join(pname);
                fs::create_dir_all(&p).unwrap();
                fs::write(p.join("partition"), "1\n").unwrap();
                fs::write(p.join("start"), format!("{start}\n")).unwrap();
                fs::write(p.join("size"), format!("{size}\n")).unwrap();
                fs::write(p.join("dev"), "253:1\n").unwrap();
            }
        }
        // Device files: sda is all zeros (blank); vda carries
        // an MBR sector with two 0x83 entries.
        fs::create_dir_all(&dev).unwrap();
        let sda = dev.join("sda");
        fs::write(&sda, vec![0u8; 4096]).unwrap();
        let mut mbr = vec![0u8; 512];
        for (i, (first, sectors)) in [(2048u32, 1_048_576u32), (1_050_624u32, 15_726_592u32)]
            .iter()
            .enumerate()
        {
            let off = 446 + i * 16;
            mbr[off + 4] = 0x83;
            mbr[off + 8..off + 12].copy_from_slice(&first.to_le_bytes());
            mbr[off + 12..off + 16].copy_from_slice(&sectors.to_le_bytes());
        }
        mbr[510] = 0x55;
        mbr[511] = 0xAA;
        fs::write(dev.join("vda"), mbr).unwrap();
        (sys, dev)
    }

    fn installer_with_disks() -> Installer {
        let (sys, dev) = fixture_sysfs();
        let mut inst = Installer::new(theme());
        inst.load_disks_into(&sys, &dev);
        inst.set_user_password("correct-horse");
        inst.set_user_password_confirm("correct-horse");
        // Select vda (8 GiB): the sorted list is [sda, vda].
        inst.disk_sel = 1;
        inst
    }

    fn walk_to(inst: &mut Installer, step: Step) {
        // Drive forward with Enter until the step is reached
        // (Layout needs no field edits for the default path).
        for _ in 0..8 {
            if inst.step == step {
                return;
            }
            inst.apply_key(InstallerKey::Enter);
        }
        assert_eq!(inst.step, step, "walk stalled at {:?}", inst.step);
    }

    #[test]
    fn edition_list_is_three_with_desktop_default_and_min_sizes() {
        let rows = edition_rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].edition, Edition::Core);
        assert_eq!(rows[1].edition, Edition::Tui);
        assert_eq!(rows[2].edition, Edition::Desktop);
        assert_eq!(rows[0].edition.min_root_mib(), 1024);
        assert_eq!(rows[1].edition.min_root_mib(), 1536);
        assert_eq!(rows[2].edition.min_root_mib(), 2048);
        let inst = Installer::new(theme());
        assert_eq!(inst.edition(), Edition::Desktop);
        assert_eq!(inst.edition_sel, 2);
    }

    #[test]
    fn edition_keys_move_and_clamp() {
        let mut inst = Installer::new(theme());
        inst.step = Step::Edition;
        inst.apply_key(InstallerKey::Up);
        assert_eq!(inst.edition(), Edition::Tui);
        inst.apply_key(InstallerKey::Up);
        assert_eq!(inst.edition(), Edition::Core);
        inst.apply_key(InstallerKey::Up);
        assert_eq!(inst.edition(), Edition::Core);
        inst.apply_key(InstallerKey::Down);
        inst.apply_key(InstallerKey::Down);
        inst.apply_key(InstallerKey::Down);
        assert_eq!(inst.edition(), Edition::Desktop);
    }

    #[test]
    fn step_machine_walks_forward_through_all_steps() {
        let mut inst = installer_with_disks();
        assert_eq!(inst.step, Step::Welcome);
        walk_to(&mut inst, Step::Edition);
        walk_to(&mut inst, Step::Disk);
        walk_to(&mut inst, Step::Layout);
        walk_to(&mut inst, Step::Summary);
        assert!(inst.validation_errors.is_empty());
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::Installing);
    }

    #[test]
    fn step_machine_back_from_summary_to_layout() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Summary);
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::User);
        // Back on User with a non-empty username deletes a
        // character first (the Layout-step rule, kept
        // consistent); four more Backs clear "drac" and the
        // next one steps back to Layout.
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.username, "dra");
        assert_eq!(inst.step, Step::User);
        for _ in 0..3 {
            inst.apply_key(InstallerKey::Back);
        }
        assert_eq!(inst.username, "");
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Layout);
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Disk);
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Edition);
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Welcome);
        // Back on Welcome stays put.
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Welcome);
    }

    #[test]
    fn disk_list_parses_fixture_blank_vs_seeded() {
        let (sys, dev) = fixture_sysfs();
        let disks = load_disks(&sys, &dev).unwrap();
        assert_eq!(disks.len(), 2);
        let sda = &disks[0];
        assert_eq!(sda.name, "sda");
        assert_eq!(sda.size_bytes, 8_388_608 * 512);
        assert_eq!(sda.table_kind, None);
        assert_eq!(sda.table_label(), "blank");
        assert_eq!(sda.partitions, 0);
        let vda = &disks[1];
        assert_eq!(vda.name, "vda");
        assert_eq!(vda.size_bytes, 16_777_216 * 512);
        assert_eq!(vda.table_kind.as_deref(), Some("mbr"));
        assert_eq!(vda.partitions, 2);
        assert!(vda.summary().contains("vda — 8.0 GB — mbr — 2 partitions"));
        assert!(sda
            .summary()
            .contains("sda — 4.0 GB — blank — 0 partitions"));
    }

    #[test]
    fn disk_enter_with_no_disks_stays_and_reports() {
        let mut inst = Installer::new(theme());
        inst.step = Step::Disk;
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::Disk);
        assert_eq!(inst.status, "no installable disks found");
    }

    #[test]
    fn build_plan_validates_green_for_fixture() {
        let inst = installer_with_disks();
        let plan = inst.build_plan().expect("fixture plan must validate");
        assert_eq!(plan.edition, Edition::Desktop);
        assert_eq!(plan.disk, "vda");
        assert_eq!(plan.root_fs, Filesystem::Ext4);
        assert_eq!(plan.hostname, "dracos");
        assert!(!plan.encrypted);
    }

    #[test]
    fn build_plan_rejects_too_small_root() {
        let mut inst = installer_with_disks();
        // Shrink the selected disk to 2 GiB: fixed partitions
        // (1536 MiB) + Desktop minimum (2048 MiB) cannot fit.
        inst.disks[1].size_bytes = 2 * 1024 * 1024 * 1024;
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("2048")),
            "expected a 2048 MiB root complaint, got {errs:?}"
        );
    }

    #[test]
    fn build_plan_rejects_bad_hostname() {
        let mut inst = installer_with_disks();
        inst.hostname = "bad_host".to_string();
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("hostname")),
            "expected a hostname complaint, got {errs:?}"
        );
    }

    #[test]
    fn filesystem_choice_cycles_ext4_btrfs_xfs() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Layout);
        assert_eq!(inst.filesystem(), Filesystem::Ext4);
        inst.apply_key(InstallerKey::Right);
        assert_eq!(inst.filesystem(), Filesystem::Btrfs);
        inst.apply_key(InstallerKey::Right);
        assert_eq!(inst.filesystem(), Filesystem::Xfs);
        inst.apply_key(InstallerKey::Right);
        assert_eq!(inst.filesystem(), Filesystem::Ext4);
        inst.apply_key(InstallerKey::Left);
        assert_eq!(inst.filesystem(), Filesystem::Xfs);
        inst.apply_key(InstallerKey::Down);
        assert_eq!(inst.filesystem(), Filesystem::Ext4);
    }

    #[test]
    fn hostname_field_accepts_chars_and_back_deletes() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Layout);
        inst.apply_key(InstallerKey::Tab); // Filesystem -> Hostname
        assert_eq!(inst.layout_field, LayoutField::Hostname);
        inst.apply_key(InstallerKey::Char('x'));
        assert_eq!(inst.hostname, "dracosx");
        // '_' is not a hostname character: rejected at the key.
        inst.apply_key(InstallerKey::Char('_'));
        assert_eq!(inst.hostname, "dracosx");
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.hostname, "dracos");
    }

    #[test]
    fn tab_cycles_layout_fields() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Layout);
        assert_eq!(inst.layout_field, LayoutField::Filesystem);
        for expected in [
            LayoutField::Hostname,
            LayoutField::Luks,
            LayoutField::Passphrase,
            LayoutField::PassphraseConfirm,
            LayoutField::Filesystem,
        ] {
            inst.apply_key(InstallerKey::Tab);
            assert_eq!(inst.layout_field, expected);
        }
    }

    #[test]
    fn luks_toggle_and_passphrase_are_masked() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Layout);
        // Tab twice: Filesystem -> Hostname -> Luks.
        inst.apply_key(InstallerKey::Tab);
        inst.apply_key(InstallerKey::Tab);
        assert_eq!(inst.layout_field, LayoutField::Luks);
        inst.apply_key(InstallerKey::Right);
        assert!(inst.luks);
        // Tab to the passphrase field and type.
        inst.apply_key(InstallerKey::Tab);
        assert_eq!(inst.layout_field, LayoutField::Passphrase);
        for c in "long-enough-pass".chars() {
            inst.apply_key(InstallerKey::Char(c));
        }
        assert_eq!(inst.passphrase.masked(), "****************");
        // The rendered frame shows asterisks, never the text.
        assert!(!inst.passphrase.masked().contains("long"));
        inst.apply_key(InstallerKey::Tab);
        for c in "long-enough-pass".chars() {
            inst.apply_key(InstallerKey::Char(c));
        }
        let plan = inst.build_plan().expect("LUKS plan must validate");
        assert!(plan.encrypted);
        assert_eq!(
            plan.encryption_passphrase.as_deref(),
            Some("long-enough-pass")
        );
    }

    #[test]
    fn luks_mismatched_confirmation_is_rejected() {
        let mut inst = installer_with_disks();
        inst.luks = true;
        inst.set_passphrase("long-enough-pass");
        inst.set_passphrase_confirm("different-pass");
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("do not match")),
            "expected a mismatch complaint, got {errs:?}"
        );
    }

    #[test]
    fn user_step_defaults() {
        let inst = Installer::new(theme());
        assert_eq!(inst.username, "drac");
        assert!(inst.user_password.is_empty());
        assert!(inst.user_password_confirm.is_empty());
        assert_eq!(inst.user_field, UserField::Username);
        assert_eq!(inst.step, Step::Welcome);
    }

    #[test]
    fn step_order_user_between_layout_and_summary() {
        assert_eq!(Step::Layout.next(), Some(Step::User));
        assert_eq!(Step::User.next(), Some(Step::Summary));
        assert_eq!(Step::Summary.next(), Some(Step::Installing));
        assert_eq!(Step::User.prev(), Some(Step::Layout));
        assert_eq!(Step::Summary.prev(), Some(Step::User));
        assert_eq!(Step::Welcome.number(), Some(1));
        assert_eq!(Step::Edition.number(), Some(2));
        assert_eq!(Step::Disk.number(), Some(3));
        assert_eq!(Step::Layout.number(), Some(4));
        assert_eq!(Step::User.number(), Some(5));
        assert_eq!(Step::Summary.number(), Some(6));
        assert_eq!(Step::Installing.number(), Some(7));
        assert_eq!(Step::User.title(), "Create your user account");
    }

    #[test]
    fn user_step_walk_forward_and_back() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Layout);
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::User);
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::Summary);
        assert!(inst.validation_errors.is_empty());
    }

    #[test]
    fn tab_cycles_user_fields_and_wraps() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::User);
        assert_eq!(inst.user_field, UserField::Username);
        for expected in [
            UserField::Password,
            UserField::PasswordConfirm,
            UserField::Username,
            UserField::Password,
        ] {
            inst.apply_key(InstallerKey::Tab);
            assert_eq!(inst.user_field, expected);
        }
    }

    #[test]
    fn typing_username_appends_and_filters_invalid_chars() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::User);
        inst.apply_key(InstallerKey::Char('x'));
        assert_eq!(inst.username, "dracx");
        // Uppercase is not a valid username character: rejected
        // at the key, like '_' on the hostname field.
        inst.apply_key(InstallerKey::Char('A'));
        assert_eq!(inst.username, "dracx");
        inst.apply_key(InstallerKey::Char('_'));
        inst.apply_key(InstallerKey::Char('2'));
        assert_eq!(inst.username, "dracx_2");
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.username, "dracx_");
    }

    #[test]
    fn typing_password_and_confirm_are_masked() {
        let mut inst = installer_with_disks();
        // Start from a blank password pair so the mask length
        // is exactly what this test types.
        inst.set_user_password("");
        inst.set_user_password_confirm("");
        walk_to(&mut inst, Step::User);
        inst.apply_key(InstallerKey::Tab); // Username -> Password
        assert_eq!(inst.user_field, UserField::Password);
        for c in "correct-horse".chars() {
            inst.apply_key(InstallerKey::Char(c));
        }
        assert_eq!(inst.user_password.masked(), "*************");
        assert!(!inst.user_password.masked().contains("correct"));
        inst.apply_key(InstallerKey::Tab); // Password -> Confirm
        for c in "correct-horse".chars() {
            inst.apply_key(InstallerKey::Char(c));
        }
        assert_eq!(inst.user_password_confirm.masked(), "*************");
        // Backspace deletes one character of the confirm field.
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.user_password_confirm.masked(), "************");
    }

    #[test]
    fn build_plan_sets_username_and_password_from_user_step() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::User);
        // Clear the default "drac" and type a new username.
        for _ in 0..4 {
            inst.apply_key(InstallerKey::Back);
        }
        assert_eq!(inst.username, "");
        for c in "mahtab".chars() {
            inst.apply_key(InstallerKey::Char(c));
        }
        let plan = inst.build_plan().expect("user-step plan must validate");
        assert_eq!(plan.username, "mahtab");
        assert_eq!(plan.user_password, "correct-horse");
    }

    #[test]
    fn build_plan_rejects_bad_username() {
        let mut inst = installer_with_disks();
        inst.username = "Drac".to_string();
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("username")),
            "expected a username complaint, got {errs:?}"
        );
    }

    #[test]
    fn build_plan_rejects_reserved_username() {
        let mut inst = installer_with_disks();
        inst.username = "root".to_string();
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("reserved")),
            "expected a reserved-name complaint, got {errs:?}"
        );
    }

    #[test]
    fn build_plan_rejects_short_user_password() {
        let mut inst = installer_with_disks();
        inst.set_user_password("short");
        inst.set_user_password_confirm("short");
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("at least 8 characters")),
            "expected a password-policy complaint, got {errs:?}"
        );
    }

    #[test]
    fn build_plan_rejects_user_password_mismatch() {
        let mut inst = installer_with_disks();
        inst.set_user_password("correct-horse");
        inst.set_user_password_confirm("correct-moose");
        let errs = inst.build_plan().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("do not match")),
            "expected a mismatch complaint, got {errs:?}"
        );
    }

    #[test]
    fn back_nav_user_to_layout_with_empty_username() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::User);
        inst.username = String::new();
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Layout);
    }

    #[test]
    fn fake_install_scripted_events_reach_done() {
        // The exact scripted stream the live client's
        // DRACINSTALL_GUI_FAKE_INSTALL path feeds (design M2):
        // Started "apply_layout" -> Detail lines -> Finished ->
        // Done. No disk is touched anywhere in this path.
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        inst.feed_event(ProgressEvent::Started("apply_layout"));
        inst.feed_event(ProgressEvent::Detail(
            "Writing partition table on /dev/vda".to_string(),
        ));
        inst.feed_event(ProgressEvent::Detail("Formatting root ext4".to_string()));
        inst.feed_event(ProgressEvent::Finished("apply_layout"));
        assert_eq!(inst.finished_phases, vec!["apply_layout".to_string()]);
        assert_eq!(inst.current_phase, None);
        inst.feed_event(ProgressEvent::Started("packages"));
        inst.feed_event(ProgressEvent::Detail("Installing drac-core".to_string()));
        inst.feed_event(ProgressEvent::Finished("packages"));
        inst.feed_event(ProgressEvent::Done);
        assert_eq!(inst.step, Step::Done);
        assert_eq!(inst.progress_fraction(), 1.0);
    }

    #[test]
    fn user_step_render_shows_username_and_masked_password() {
        let font = test_font();
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::User);
        let frame = render(&inst, &font);
        let p = &inst.theme.palette;
        let bg = p.background.to_argb();
        // Username row (row 0) and both password rows (rows 1-2)
        // are drawn: non-background pixels in each row band.
        for row in 0..3u32 {
            let y0 = LIST_Y0 + row * ROW_H;
            assert!(
                frame.count_not_in(bg, CONTENT_X, y0, 1256, y0 + ROW_H) > 0,
                "user step row {row} is blank"
            );
        }
        // The model proves the secret never reaches the frame:
        // the rendered value is asterisks only.
        assert_eq!(inst.user_password.masked(), "*************");
        assert!(!inst.user_password.masked().contains("correct"));
    }

    #[test]
    fn summary_lines_include_user() {
        let inst = installer_with_disks();
        let lines = inst.summary_lines();
        assert_eq!(lines.len(), 7);
        assert!(
            lines.iter().any(|l| l == "User: drac"),
            "expected a 'User: drac' summary line, got {lines:?}"
        );
    }

    #[test]
    fn feed_event_started_sets_phase() {
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        inst.feed_event(ProgressEvent::Started("packages"));
        assert_eq!(inst.current_phase.as_deref(), Some("packages"));
        assert_eq!(inst.step, Step::Installing);
    }

    #[test]
    fn feed_event_detail_appends_and_caps() {
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        for i in 0..DETAIL_CAP + 3 {
            inst.feed_event(ProgressEvent::Detail(format!("line {i}")));
        }
        assert_eq!(inst.detail_log.len(), DETAIL_CAP);
        assert_eq!(inst.detail_log[0], "line 3");
        assert_eq!(
            inst.detail_log[DETAIL_CAP - 1],
            format!("line {}", DETAIL_CAP + 2)
        );
    }

    #[test]
    fn feed_event_finished_marks_phase_done() {
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        inst.feed_event(ProgressEvent::Started("partition"));
        inst.feed_event(ProgressEvent::Finished("partition"));
        assert_eq!(inst.finished_phases, vec!["partition".to_string()]);
        assert_eq!(inst.current_phase, None);
        assert!(inst.progress_fraction() > 0.0);
    }

    #[test]
    fn feed_event_done_moves_to_done() {
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        inst.feed_event(ProgressEvent::Started("packages"));
        inst.feed_event(ProgressEvent::Done);
        assert_eq!(inst.step, Step::Done);
        assert_eq!(inst.progress_fraction(), 1.0);
    }

    #[test]
    fn feed_event_failed_moves_to_failed_with_reason_verbatim() {
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        let reason = "apply_layout: cannot write partition table on /dev/vda";
        inst.feed_event(ProgressEvent::Failed(reason.to_string()));
        assert_eq!(inst.step, Step::Failed);
        assert_eq!(inst.failure_reason.as_deref(), Some(reason));
    }

    #[test]
    fn failed_back_returns_to_summary() {
        let mut inst = installer_with_disks();
        walk_to(&mut inst, Step::Summary);
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::Installing);
        inst.feed_event(ProgressEvent::Failed("boom".to_string()));
        assert_eq!(inst.step, Step::Failed);
        inst.apply_key(InstallerKey::Back);
        assert_eq!(inst.step, Step::Summary);
    }

    #[test]
    fn start_install_blocked_by_validation_errors() {
        let mut inst = installer_with_disks();
        inst.hostname = "bad_host".to_string();
        walk_to(&mut inst, Step::Summary);
        assert!(!inst.validation_errors.is_empty());
        inst.apply_key(InstallerKey::Enter);
        assert_eq!(inst.step, Step::Summary);
        assert!(inst.status.contains("cannot install"));
    }

    #[test]
    fn passphrase_zeroize_clears_bytes_in_place() {
        let mut p = ZeroizingPassphrase::new();
        p.set("s3cret-passphrase");
        assert_eq!(p.len(), 17);
        p.zeroize();
        assert_eq!(p.len(), 17);
        assert!(p.as_bytes().iter().all(|b| *b == 0));
        // Drop calls the same zeroize(); the drop test below
        // proves it through the freed buffer's tail.
    }

    #[test]
    fn passphrase_buffer_zeroed_on_drop() {
        // A 40-byte passphrase: after drop, glibc's free()
        // overwrites the head of the freed chunk with its own
        // free-list bookkeeping (tcache next / bin fd+ bk —
        // at most the first 16 bytes), so a literal post-drop
        // read of the head can never show zeros. The tail
        // past that bookkeeping is untouched by the allocator:
        // if Drop had not zeroed the buffer, it would still
        // hold passphrase bytes there.
        let secret = "s3cret-passphrase-for-the-drop-test-99";
        assert_eq!(secret.len(), 38);
        let (ptr, len) = {
            let mut p = ZeroizingPassphrase::new();
            p.set(secret);
            p.probe()
        };
        // No allocation happens between the drop above and
        // these reads, so the freed block is not reused.
        for i in 16..len {
            let b = unsafe { std::ptr::read_volatile(ptr.add(i)) };
            assert_eq!(b, 0, "byte {i} was not zeroed after drop");
        }
    }

    #[test]
    fn render_smoke_per_step() {
        let font = test_font();
        let mut inst = installer_with_disks();
        let p = &inst.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        for step in [
            Step::Welcome,
            Step::Edition,
            Step::Disk,
            Step::Layout,
            Step::User,
            Step::Summary,
            Step::Installing,
            Step::Done,
            Step::Failed,
        ] {
            inst.step = step;
            if step == Step::Summary {
                inst.refresh_summary();
            }
            if step == Step::Installing {
                inst.feed_event(ProgressEvent::Started("packages"));
                inst.feed_event(ProgressEvent::Detail("Installing drac-core".to_string()));
            }
            if step == Step::Failed {
                inst.failure_reason = Some("apply_layout: test failure".to_string());
            }
            let frame = render(&inst, &font);
            assert_eq!(frame.width, WIDTH);
            assert_eq!(frame.height, HEIGHT);
            // Ember bar present.
            assert_eq!(frame.pixel(frame.width / 2, 4), accent);
            // Frame is not blank: title + step header drawn.
            assert!(frame.count_not_in(bg, CONTENT_X, 20, 600, 80) > 0);
            // Footer drawn.
            assert!(
                frame.count_not_in(
                    bg,
                    CONTENT_X,
                    (FOOTER_Y - 16) as u32,
                    1256,
                    FOOTER_Y as u32 + 4
                ) > 0
            );
        }
    }

    #[test]
    fn render_summary_shows_validation_error() {
        let font = test_font();
        let mut inst = installer_with_disks();
        inst.disks[1].size_bytes = 2 * 1024 * 1024 * 1024;
        walk_to(&mut inst, Step::Summary);
        assert!(!inst.validation_errors.is_empty());
        let frame = render(&inst, &font);
        let p = &inst.theme.palette;
        let bg = p.background.to_argb();
        // The "Cannot install:" block is drawn below the plan
        // lines — something non-background must be there.
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0 + 7 * ROW_H, 1256, 560) > 0);
    }

    #[test]
    fn render_installing_shows_progress_bar_and_detail() {
        let font = test_font();
        let mut inst = installer_with_disks();
        inst.step = Step::Installing;
        inst.feed_event(ProgressEvent::Started("packages"));
        inst.feed_event(ProgressEvent::Finished("partition"));
        inst.feed_event(ProgressEvent::Detail("Installing drac-core".to_string()));
        let frame = render(&inst, &font);
        let p = &inst.theme.palette;
        let accent = p.accent.to_argb();
        let bg = p.background.to_argb();
        // Progress fill present in the bar row.
        assert!(frame.count_in(accent, CONTENT_X, PROGRESS_Y, 1256, PROGRESS_Y + PROGRESS_H) > 0);
        // Phase checklist + detail line drawn below the bar.
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                PROGRESS_Y + PROGRESS_H,
                1256,
                PROGRESS_Y + PROGRESS_H + 300
            ) > 0
        );
    }

    #[test]
    fn render_selected_edition_and_disk_rows_are_ticked() {
        let font = test_font();
        let mut inst = installer_with_disks();
        let p = &inst.theme.palette;
        let field = p.field.to_argb();
        // Edition step: Desktop is row 2.
        inst.step = Step::Edition;
        let frame = render(&inst, &font);
        let y0 = LIST_Y0 + 2 * (ROW_H + 8);
        assert!(frame.count_in(field, CONTENT_X, y0, 1256, y0 + ROW_H) > 1000);
        // Disk step: vda is row 1.
        inst.step = Step::Disk;
        let frame = render(&inst, &font);
        let y0 = LIST_Y0 + ROW_H;
        assert!(frame.count_in(field, CONTENT_X, y0, 1256, y0 + ROW_H) > 1000);
    }
}
