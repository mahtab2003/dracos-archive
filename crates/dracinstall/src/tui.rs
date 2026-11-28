//! `dracinstall tui` — the installer front-end (Phase 9 M6).
//!
//! A step machine over the install plan:
//!
//! ```text
//! Welcome → Disk → Layout → Encryption → User → Edition
//!         → Summary → Progress → Done
//! ```
//!
//! The machine itself is pure (no terminal, no disk): [`TuiState::handle_key`]
//! takes a [`dractui::Key`] and moves the state, so the whole flow is
//! unit-testable on the host with no tty attached. Rendering draws the
//! current step into a [`dractui::Buffer`]; the `cmd_tui` loop in
//! `main.rs` owns the terminal (the `dracfm-tui` idiom: `Terminal::enter`
//! → draw → `dractui::render` → `KeyReader::poll`).
//!
//! Step 1 (this file): the machine + Welcome/Disk/Layout/Encryption/
//! User/Edition/Summary screens. Progress is a placeholder screen
//! until the engine is wired in (step 2): it says so plainly and
//! Esc returns to Summary — no fake progress is ever shown.
//!
//! The Layout step collects two choices: the partition layout
//! and the root filesystem (ext4 default, btrfs, xfs). Tab moves
//! the cursor between the two lists; Up/Down moves within the
//! focused list. The M7 gate's btrfs matrix case is driven
//! through the second list.
//!
//! Step 2 (this file): the engine IS wired in. Enter on Summary
//! starts the install in a worker thread (owned by `cmd_tui` in
//! `main.rs`); the engine reports [`ProgressEvent`]s over a
//! channel and [`TuiState::apply_progress`] folds them into the
//! progress model below, which [`TuiState::draw_progress`]
//! renders as a live step list. Success moves the machine to
//! Done; failure stays on Progress with the error shown, and
//! Esc returns to Summary for a retry (re-running the install
//! from the same plan is the documented recovery). While the
//! engine runs, Esc is refused — only Ctrl-C aborts, and that
//! kills the process with the engine thread, exactly like
//! Ctrl-C on the `install` CLI.
//!
//! Key contract (all steps): Ctrl-C quits from anywhere; Esc goes
//! back one step (from Welcome it quits); `q` quits only from
//! Welcome, so a stray keypress mid-flow cannot abandon an install.
//! Secrets (LUKS passphrase, passwords) are never held in this
//! state — the User step collects names only; secrets are read
//! from files by the engine commands, as in M1–M4.

use dractui::widgets::{
    border, dialog, render_list, status_bar, ListItem, ListState, Rect, TextField,
};
use dractui::{Buffer, Cell, Key, Theme};

use crate::plan::{validate, Edition, Filesystem, InstallPlan, LayoutKind};
use crate::probe::DiskProbe;
use crate::progress::{phase_label, ProgressEvent, ALL_PHASES};

/// One screen of the installer flow, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Disk,
    Layout,
    Encryption,
    User,
    Edition,
    Summary,
    Progress,
    Done,
}

impl Step {
    /// All steps, in flow order.
    pub const ALL: [Step; 9] = [
        Step::Welcome,
        Step::Disk,
        Step::Layout,
        Step::Encryption,
        Step::User,
        Step::Edition,
        Step::Summary,
        Step::Progress,
        Step::Done,
    ];

    /// 1-based position in the flow, for the "Step N/9" header.
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0) + 1
    }

    pub fn title(self) -> &'static str {
        match self {
            Step::Welcome => "Welcome",
            Step::Disk => "Choose a disk",
            Step::Layout => "Partition layout",
            Step::Encryption => "Encryption",
            Step::User => "User and hostname",
            Step::Edition => "Edition",
            Step::Summary => "Summary",
            Step::Progress => "Installing",
            Step::Done => "Done",
        }
    }

    fn next(self) -> Step {
        let i = self.index();
        if i >= Self::ALL.len() {
            Step::Done
        } else {
            Self::ALL[i]
        }
    }

    fn prev(self) -> Step {
        let i = self.index();
        if i <= 1 {
            Step::Welcome
        } else {
            Self::ALL[i - 2]
        }
    }
}

/// How the chosen disk is partitioned (design decision 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutChoice {
    /// Erase the whole disk and install (guided default).
    Erase,
    /// Install alongside a detected OS into free space.
    Alongside,
    /// Manual partitioning.
    Manual,
}

impl LayoutChoice {
    pub const ALL: [LayoutChoice; 3] = [
        LayoutChoice::Erase,
        LayoutChoice::Alongside,
        LayoutChoice::Manual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LayoutChoice::Erase => "Erase disk and install dracOS",
            LayoutChoice::Alongside => "Install alongside another OS",
            LayoutChoice::Manual => "Manual partitioning",
        }
    }
}

/// Which list on the Layout step has the cursor: the layout
/// list or the filesystem list. Tab switches (the User step's
/// Tab idiom, applied to lists instead of text fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutFocus {
    Layout,
    Filesystem,
}

/// Which filesystem the root partition is formatted with.
/// Offered on the Layout step, next to the layout choice: the
/// M7 gate's btrfs matrix case is driven through this list,
/// and the engine already formats all three (M2 btrfs/MBR,
/// M3 LUKS btrfs loop e2e). ext4 is the default, so the M6
/// flow (Enter through Layout) installs exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesystemChoice {
    Ext4,
    Btrfs,
    Xfs,
}

impl FilesystemChoice {
    pub const ALL: [FilesystemChoice; 3] = [
        FilesystemChoice::Ext4,
        FilesystemChoice::Btrfs,
        FilesystemChoice::Xfs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FilesystemChoice::Ext4 => "ext4 — journaling, default",
            FilesystemChoice::Btrfs => "btrfs — checksums and snapshots",
            FilesystemChoice::Xfs => "xfs — journaling, large files",
        }
    }

    pub fn fs(self) -> Filesystem {
        match self {
            FilesystemChoice::Ext4 => Filesystem::Ext4,
            FilesystemChoice::Btrfs => Filesystem::Btrfs,
            FilesystemChoice::Xfs => Filesystem::Xfs,
        }
    }
}

/// Which package group set to install (design decision 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditionChoice {
    /// Core only.
    Core,
    /// Core + TUI edition.
    CoreTui,
}

impl EditionChoice {
    pub fn label(self) -> &'static str {
        match self {
            EditionChoice::Core => "Core — command-line system",
            EditionChoice::CoreTui => "Core + TUI — with the text interface",
        }
    }
}

/// Which text field the User step is editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UserField {
    Username,
    Hostname,
}

/// The state of one install phase in the Progress screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseState {
    /// Not started yet.
    Pending,
    /// Running right now.
    Running,
    /// Finished.
    Done,
    /// Failed (the install stopped here).
    Failed,
}

/// The live install progress: one state per engine phase, in
/// install order, plus the current detail line and the failure
/// message, if any. Pure data — the worker thread only sends
/// [`ProgressEvent`]s; this struct is folded by
/// [`TuiState::apply_progress`].
#[derive(Debug, Clone)]
pub struct ProgressState {
    phases: Vec<(&'static str, PhaseState)>,
    detail: Option<String>,
    error: Option<String>,
}

impl ProgressState {
    fn new() -> ProgressState {
        ProgressState {
            phases: ALL_PHASES
                .iter()
                .map(|p| (*p, PhaseState::Pending))
                .collect(),
            detail: None,
            error: None,
        }
    }

    /// Reset to all-pending (a retry after a failure).
    fn reset(&mut self) {
        *self = ProgressState::new();
    }

    /// The phase currently running, if any.
    pub fn running(&self) -> Option<&'static str> {
        self.phases
            .iter()
            .find(|(_, s)| *s == PhaseState::Running)
            .map(|(p, _)| *p)
    }

    /// True once a phase has failed (the install stopped).
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// True when every phase finished.
    pub fn done(&self) -> bool {
        self.phases.iter().all(|(_, s)| *s == PhaseState::Done)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Test-only: the state of one phase, for assertions.
    #[cfg(test)]
    fn state_of(&self, phase: &str) -> Option<PhaseState> {
        self.phases
            .iter()
            .find(|(p, _)| *p == phase)
            .map(|(_, s)| *s)
    }
}

/// The installer TUI state. Pure: no terminal, no disk, no secrets.
#[derive(Debug)]
pub struct TuiState {
    step: Step,
    /// Candidate target disks, probed read-only before the
    /// terminal is touched. The Disk step shows each probe's
    /// summary line; the plan takes the name + size from the
    /// selected probe (never parsed back out of the string).
    disks: Vec<DiskProbe>,
    disk_sel: ListState,
    layout_sel: usize,
    /// Which list on the Layout step has the cursor.
    layout_focus: LayoutFocus,
    /// Filesystem for the root partition (Layout step, second
    /// list). Default ext4.
    fs_sel: usize,
    encrypted: bool,
    user_field: UserField,
    username: TextField,
    hostname: TextField,
    edition_sel: usize,
    /// Live install progress (Progress step).
    progress: ProgressState,
    /// The last install failure, if any. Set on a Failed event
    /// and never cleared by the progress reset: Esc back to
    /// Summary forgets the per-phase states, but the session
    /// still ended in a failed install, and the exit line
    /// reports it. A later successful install clears it (the
    /// Done event is the success).
    last_error: Option<String>,
    /// Set when Enter on Summary confirms the install; the
    /// `cmd_tui` loop takes it once and starts the worker.
    install_requested: bool,
    /// One-line message shown above the status bar (errors, hints).
    message: Option<String>,
    quit: bool,
}

impl TuiState {
    pub fn new(disks: Vec<DiskProbe>) -> TuiState {
        TuiState {
            step: Step::Welcome,
            disks,
            disk_sel: ListState::default(),
            layout_sel: 0,
            layout_focus: LayoutFocus::Layout,
            fs_sel: 0,
            encrypted: false,
            user_field: UserField::Username,
            username: TextField::new(""),
            hostname: TextField::new(""),
            edition_sel: 1,
            progress: ProgressState::new(),
            last_error: None,
            install_requested: false,
            message: None,
            quit: false,
        }
    }

    pub fn step(&self) -> Step {
        self.step
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn selected_disk(&self) -> Option<&DiskProbe> {
        self.disks.get(self.disk_sel.selected)
    }

    /// The live install progress (Progress step).
    pub fn progress(&self) -> &ProgressState {
        &self.progress
    }

    /// The last install failure in this session, if any (see
    /// the `last_error` field: it survives the Esc-reset).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// True once Enter on Summary confirmed the install and
    /// the loop has not taken the request yet.
    pub fn take_install_request(&mut self) -> bool {
        let req = self.install_requested;
        self.install_requested = false;
        req
    }

    /// Build the install plan from this state: the selected
    /// disk (name + probed size), the chosen layout, encryption,
    /// user, hostname and edition. Secrets come from the
    /// caller (read from files by `cmd_tui`, never typed here):
    /// the user password is required, the LUKS passphrase is
    /// required when encryption is on, the root password is
    /// optional (absent means root stays locked). `efi` is the
    /// machine's firmware, detected by the caller from
    /// `/sys/firmware/efi`. Validation errors are returned, not
    /// shown — the caller displays them on Summary.
    ///
    /// Alongside and Manual layouts are refused here: the TUI
    /// collects no free region (alongside) and no partition
    /// list (manual) yet, so there is no honest plan to build
    /// — the CLI covers them until the TUI grows those steps.
    pub fn to_plan(
        &self,
        efi: bool,
        user_password: String,
        passphrase: Option<String>,
        root_password: Option<String>,
    ) -> Result<InstallPlan, Vec<String>> {
        let disk = self
            .selected_disk()
            .ok_or_else(|| vec!["no disk selected".to_string()])?;
        let layout = match self.layout() {
            LayoutChoice::Erase => LayoutKind::EraseDisk,
            LayoutChoice::Alongside => {
                return Err(vec![
                    "install alongside another OS is not in the TUI yet — use `dracinstall apply-layout` with a plan file"
                        .to_string(),
                ]);
            }
            LayoutChoice::Manual => {
                return Err(vec![
                    "manual partitioning is not in the TUI yet — use `dracinstall apply-layout` with a plan file"
                        .to_string(),
                ]);
            }
        };
        let mut plan = InstallPlan::guided(&disk.device.name, disk.size_bytes(), efi);
        plan.layout = layout;
        plan.root_fs = self.filesystem().fs();
        plan.encrypted = self.encrypted();
        plan.encryption_passphrase = passphrase.clone();
        plan.encryption_passphrase_confirm = passphrase;
        plan.hostname = self.hostname();
        plan.username = self.username();
        plan.user_password = user_password;
        plan.root_password_set = root_password.is_some();
        plan.root_password = root_password;
        plan.edition = match self.edition() {
            EditionChoice::Core => Edition::Core,
            EditionChoice::CoreTui => Edition::Tui,
        };
        validate(&plan)?;
        Ok(plan)
    }

    /// Fold one engine progress event into the progress model.
    /// Unknown phase names are ignored (new engine phases may
    /// appear without a TUI change — see `progress.rs`).
    pub fn apply_progress(&mut self, event: ProgressEvent) {
        match event {
            ProgressEvent::Started(phase) => {
                if let Some(entry) = self.progress.phases.iter_mut().find(|(p, _)| *p == phase) {
                    entry.1 = PhaseState::Running;
                }
                self.progress.detail = None;
            }
            ProgressEvent::Finished(phase) => {
                if let Some(entry) = self.progress.phases.iter_mut().find(|(p, _)| *p == phase) {
                    entry.1 = PhaseState::Done;
                }
            }
            ProgressEvent::Detail(line) => {
                self.progress.detail = Some(line);
            }
            ProgressEvent::Done => {
                for (_, state) in self.progress.phases.iter_mut() {
                    *state = PhaseState::Done;
                }
                self.progress.detail = None;
                self.last_error = None;
                self.step = Step::Done;
            }
            ProgressEvent::Failed(msg) => {
                if let Some(entry) = self
                    .progress
                    .phases
                    .iter_mut()
                    .find(|(_, s)| *s == PhaseState::Running)
                {
                    entry.1 = PhaseState::Failed;
                }
                self.progress.error = Some(msg.clone());
                self.last_error = Some(msg);
            }
        }
    }

    pub fn layout(&self) -> LayoutChoice {
        LayoutChoice::ALL[self.layout_sel]
    }

    /// The root filesystem chosen on the Layout step (ext4 by
    /// default; Tab + Up/Down on the second list changes it).
    pub fn filesystem(&self) -> FilesystemChoice {
        FilesystemChoice::ALL[self.fs_sel]
    }

    pub fn encrypted(&self) -> bool {
        self.encrypted
    }

    pub fn username(&self) -> String {
        self.username.text.clone()
    }

    pub fn hostname(&self) -> String {
        self.hostname.text.clone()
    }

    pub fn edition(&self) -> EditionChoice {
        if self.edition_sel == 0 {
            EditionChoice::Core
        } else {
            EditionChoice::CoreTui
        }
    }

    /// Feed one key press into the machine. Unknown keys are
    /// ignored (never an error, never a panic).
    pub fn handle_key(&mut self, key: Key) {
        // Ctrl-C quits from any step.
        if key == Key::Ctrl('c') {
            self.quit = true;
            return;
        }
        match self.step {
            Step::Welcome => match key {
                Key::Enter => self.advance(),
                Key::Char('q') | Key::Escape => self.quit = true,
                _ => {}
            },
            Step::Disk => match key {
                Key::Up | Key::Char('k') => {
                    self.disk_sel.up();
                    self.message = None;
                }
                Key::Down | Key::Char('j') => {
                    self.disk_sel.down(self.disks.len());
                    self.message = None;
                }
                Key::Enter => {
                    if self.disks.is_empty() {
                        self.message = Some("no disks found — cannot continue".to_string());
                    } else {
                        self.advance();
                    }
                }
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Layout => match key {
                Key::Tab => {
                    self.layout_focus = match self.layout_focus {
                        LayoutFocus::Layout => LayoutFocus::Filesystem,
                        LayoutFocus::Filesystem => LayoutFocus::Layout,
                    };
                }
                Key::Up | Key::Char('k') => match self.layout_focus {
                    LayoutFocus::Layout => {
                        self.layout_sel = self.layout_sel.saturating_sub(1);
                    }
                    LayoutFocus::Filesystem => {
                        self.fs_sel = self.fs_sel.saturating_sub(1);
                    }
                },
                Key::Down | Key::Char('j') => match self.layout_focus {
                    LayoutFocus::Layout => {
                        if self.layout_sel + 1 < LayoutChoice::ALL.len() {
                            self.layout_sel += 1;
                        }
                    }
                    LayoutFocus::Filesystem => {
                        if self.fs_sel + 1 < FilesystemChoice::ALL.len() {
                            self.fs_sel += 1;
                        }
                    }
                },
                Key::Enter => self.advance(),
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Encryption => match key {
                Key::Up | Key::Down | Key::Char('k') | Key::Char('j') | Key::Char(' ') => {
                    self.encrypted = !self.encrypted;
                }
                Key::Enter => self.advance(),
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::User => match key {
                Key::Tab | Key::Down => {
                    self.user_field = match self.user_field {
                        UserField::Username => UserField::Hostname,
                        UserField::Hostname => UserField::Username,
                    };
                    self.message = None;
                }
                Key::Up => {
                    self.user_field = match self.user_field {
                        UserField::Username => UserField::Hostname,
                        UserField::Hostname => UserField::Username,
                    };
                    self.message = None;
                }
                Key::Char(c) => {
                    self.active_field_mut().insert(c);
                    self.message = None;
                }
                Key::Backspace => {
                    self.active_field_mut().backspace();
                }
                Key::Enter => {
                    if self.username.text.is_empty() || self.hostname.text.is_empty() {
                        self.message =
                            Some("enter a username and a hostname to continue".to_string());
                    } else {
                        self.advance();
                    }
                }
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Edition => match key {
                Key::Up | Key::Char('k') => {
                    self.edition_sel = 0;
                }
                Key::Down | Key::Char('j') => {
                    self.edition_sel = 1;
                }
                Key::Enter => self.advance(),
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Summary => match key {
                Key::Enter => {
                    // Alongside/Manual have no plan the TUI can
                    // build yet (no free region / partition list
                    // collected): refuse here, on the step that
                    // shows the choice, instead of starting an
                    // engine run that `to_plan` would reject.
                    if self.layout() == LayoutChoice::Erase {
                        self.install_requested = true;
                        self.advance();
                    } else {
                        self.message = Some(
                            "that layout is not in the TUI yet — erase is the only guided path here"
                                .to_string(),
                        );
                    }
                }
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Progress => match key {
                Key::Escape => {
                    if self.progress.running().is_some() {
                        // The engine is mid-install: going back
                        // would abandon it silently. Only Ctrl-C
                        // aborts (and kills the process).
                        self.message = Some("install is running — Ctrl-C aborts".to_string());
                    } else {
                        // Failed (or never started): back to
                        // Summary; the progress resets so a
                        // retry starts clean.
                        self.progress.reset();
                        self.go_back();
                    }
                }
                _ => {}
            },
            Step::Done => match key {
                Key::Enter | Key::Char('q') | Key::Escape => self.quit = true,
                _ => {}
            },
        }
    }

    /// The loop could not build a plan from this state (e.g.
    /// the disk is too small for the layout): back to Summary
    /// with the first error shown, no engine started. The
    /// error is also the session's last_error, so quitting
    /// after the refusal reports INSTALL-FAILED with the
    /// reason the install never started (M7 full-disk: the
    /// exit line used to name only the step).
    pub fn install_refused(&mut self, errs: Vec<String>) {
        self.progress.reset();
        self.install_requested = false;
        self.step = Step::Summary;
        let first = errs
            .into_iter()
            .next()
            .unwrap_or_else(|| "install refused".to_string());
        self.message = Some(first.clone());
        self.last_error = Some(first);
    }

    fn active_field_mut(&mut self) -> &mut TextField {
        match self.user_field {
            UserField::Username => &mut self.username,
            UserField::Hostname => &mut self.hostname,
        }
    }

    fn advance(&mut self) {
        self.message = None;
        self.step = self.step.next();
    }

    fn go_back(&mut self) {
        self.message = None;
        self.step = self.step.prev();
    }

    /// The install plan as the Summary step shows it, one line each.
    pub fn summary_lines(&self) -> Vec<String> {
        vec![
            format!(
                "Disk: {}",
                self.selected_disk()
                    .map(|d| d.summary())
                    .unwrap_or_else(|| "(none)".to_string())
            ),
            format!("Layout: {}", self.layout().label()),
            format!("Filesystem: {}", self.filesystem().fs().name()),
            format!(
                "Encryption: {}",
                if self.encrypted {
                    "LUKS2 on root"
                } else {
                    "off"
                }
            ),
            format!("User: {}", self.username()),
            format!("Hostname: {}", self.hostname()),
            format!("Edition: {}", self.edition().label()),
        ]
    }

    /// Draw the current step into `buf` (full terminal size).
    pub fn draw(&self, buf: &mut Buffer, theme: &Theme) {
        let (w, h) = (buf.width, buf.height);
        let style = Cell::new(' ', theme.fg, theme.bg);
        buf.fill_rect(0, 0, w, h, style);
        let title = format!(
            "dracOS Installer — Step {}/{}: {}",
            self.step.index(),
            Step::ALL.len(),
            self.step.title()
        );
        let area = Rect::new(0, 0, w, h);
        border(buf, area, Some(&title), theme);
        let inner = area.inset(1);
        match self.step {
            Step::Welcome => self.draw_welcome(buf, inner, theme),
            Step::Disk => self.draw_disk(buf, inner, theme),
            Step::Layout => self.draw_layout(buf, inner, theme),
            Step::Encryption => self.draw_encryption(buf, inner, theme),
            Step::User => self.draw_user(buf, inner, theme),
            Step::Edition => self.draw_list_step(
                buf,
                inner,
                theme,
                "Which edition should be installed?",
                &[
                    "Core — command-line system",
                    "Core + TUI — with the text interface",
                ],
                self.edition_sel,
            ),
            Step::Summary => self.draw_summary(buf, inner, theme),
            Step::Progress => self.draw_progress(buf, inner, theme),
            Step::Done => self.draw_done(buf, inner, theme),
        }
        let hints = self.hints();
        status_bar(
            buf,
            Rect::new(0, h.saturating_sub(1), w, 1),
            &hints,
            "",
            theme,
        );
        if let Some(msg) = &self.message {
            let y = h.saturating_sub(2);
            if y > 1 {
                buf.write_str_trunc(
                    2,
                    y,
                    msg,
                    w.saturating_sub(4),
                    Cell::new(' ', theme.warning, theme.bg),
                );
            }
        }
    }

    fn hints(&self) -> String {
        match self.step {
            Step::Welcome => "Enter: continue   q: quit".to_string(),
            Step::Disk => "↑/↓: choose   Enter: continue   Esc: back".to_string(),
            Step::Layout => {
                "↑/↓: choose   Tab: layout/filesystem   Enter: continue   Esc: back".to_string()
            }
            Step::Encryption => "Space: toggle   Enter: continue   Esc: back".to_string(),
            Step::User => "Tab: next field   Enter: continue   Esc: back".to_string(),
            Step::Edition => "↑/↓: choose   Enter: continue   Esc: back".to_string(),
            Step::Summary => "Enter: install   Esc: back".to_string(),
            Step::Progress => {
                if self.progress.failed() {
                    "Esc: back to summary".to_string()
                } else if self.progress.running().is_some() {
                    "install running — Ctrl-C aborts".to_string()
                } else {
                    "Esc: back to summary".to_string()
                }
            }
            Step::Done => "Enter: quit".to_string(),
        }
    }

    fn draw_welcome(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        let body = [
            "Welcome to dracOS.",
            "",
            "This installer will set up dracOS on this machine:",
            "choose a disk, a layout, a filesystem, encryption,",
            "a user, and an edition — then install from the live media.",
            "",
            "Nothing is written to any disk until the Summary",
            "step, where you confirm the install.",
            "",
            "Press Enter to begin.",
        ];
        for (i, line) in body.iter().enumerate() {
            let y = inner.y + i as u16;
            if y >= inner.y + inner.h {
                break;
            }
            buf.write_str(inner.x + 2, y, line, Cell::new(' ', theme.fg, theme.bg));
        }
    }

    fn draw_disk(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        if self.disks.is_empty() {
            buf.write_str(
                inner.x + 2,
                inner.y + 1,
                "No disks found. Attach a target disk and restart the installer.",
                Cell::new(' ', theme.warning, theme.bg),
            );
            return;
        }
        let items: Vec<ListItem> = self
            .disks
            .iter()
            .map(|d| ListItem::new(&d.summary()))
            .collect();
        let mut sel = self.disk_sel;
        render_list(
            buf,
            Rect::new(inner.x, inner.y, inner.w, inner.h.saturating_sub(1)),
            &items,
            &mut sel,
            theme,
        );
    }

    fn draw_list_step(
        &self,
        buf: &mut Buffer,
        inner: Rect,
        theme: &Theme,
        prompt: &str,
        labels: &[&str],
        selected: usize,
    ) {
        buf.write_str(
            inner.x + 2,
            inner.y,
            prompt,
            Cell::new(' ', theme.fg, theme.bg),
        );
        let items: Vec<ListItem> = labels.iter().map(|l| ListItem::new(l)).collect();
        let mut sel = ListState {
            selected,
            offset: 0,
        };
        render_list(
            buf,
            Rect::new(inner.x, inner.y + 2, inner.w, inner.h.saturating_sub(3)),
            &items,
            &mut sel,
            theme,
        );
    }

    /// The Layout step: two lists, layout first and the root
    /// filesystem second. Tab moves the cursor between them
    /// (the User step's Tab idiom); the focused group's prompt
    /// carries the `>` marker, the other two spaces. Both lists
    /// are short (3 items each) so they fit without scrolling
    /// at the 80x24 minimum.
    fn draw_layout(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        let layout_prompt = if self.layout_focus == LayoutFocus::Layout {
            "> How should dracOS use the disk?"
        } else {
            "  How should dracOS use the disk?"
        };
        buf.write_str(
            inner.x + 2,
            inner.y,
            layout_prompt,
            Cell::new(' ', theme.fg, theme.bg),
        );
        let layout_items: Vec<ListItem> = LayoutChoice::ALL
            .iter()
            .map(|c| ListItem::new(c.label()))
            .collect();
        let mut layout_state = ListState {
            selected: self.layout_sel,
            offset: 0,
        };
        render_list(
            buf,
            Rect::new(inner.x, inner.y + 2, inner.w, 3),
            &layout_items,
            &mut layout_state,
            theme,
        );
        let fs_prompt = if self.layout_focus == LayoutFocus::Filesystem {
            "> Which filesystem for the root partition?"
        } else {
            "  Which filesystem for the root partition?"
        };
        buf.write_str(
            inner.x + 2,
            inner.y + 6,
            fs_prompt,
            Cell::new(' ', theme.fg, theme.bg),
        );
        let fs_items: Vec<ListItem> = FilesystemChoice::ALL
            .iter()
            .map(|c| ListItem::new(c.label()))
            .collect();
        let mut fs_state = ListState {
            selected: self.fs_sel,
            offset: 0,
        };
        render_list(
            buf,
            Rect::new(inner.x, inner.y + 8, inner.w, 3),
            &fs_items,
            &mut fs_state,
            theme,
        );
    }

    fn draw_encryption(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        let on = if self.encrypted {
            "[x] Encrypt the root partition (LUKS2)"
        } else {
            "[ ] Encrypt the root partition (LUKS2)"
        };
        buf.write_str(inner.x + 2, inner.y, on, Cell::new(' ', theme.fg, theme.bg));
        buf.write_str(
            inner.x + 2,
            inner.y + 2,
            "The EFI partition stays unencrypted; the passphrase",
            Cell::new(' ', theme.dim, theme.bg),
        );
        buf.write_str(
            inner.x + 2,
            inner.y + 3,
            "is asked twice during the install and never logged.",
            Cell::new(' ', theme.dim, theme.bg),
        );
    }

    fn draw_user(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        // The active field's label carries a `>` marker; there is no
        // focus flag on TextField, so the marker is the focus cue.
        let name_label = if self.user_field == UserField::Username {
            "> Username:"
        } else {
            "  Username:"
        };
        buf.write_str(
            inner.x + 2,
            inner.y,
            name_label,
            Cell::new(' ', theme.fg, theme.bg),
        );
        self.username.render(
            buf,
            Rect::new(inner.x + 2, inner.y + 1, inner.w.saturating_sub(4), 1),
            theme,
        );
        let host_label = if self.user_field == UserField::Hostname {
            "> Hostname:"
        } else {
            "  Hostname:"
        };
        buf.write_str(
            inner.x + 2,
            inner.y + 3,
            host_label,
            Cell::new(' ', theme.fg, theme.bg),
        );
        self.hostname.render(
            buf,
            Rect::new(inner.x + 2, inner.y + 4, inner.w.saturating_sub(4), 1),
            theme,
        );
    }

    fn draw_summary(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        buf.write_str(
            inner.x + 2,
            inner.y,
            "Review the install. Enter starts the install.",
            Cell::new(' ', theme.fg, theme.bg),
        );
        for (i, line) in self.summary_lines().iter().enumerate() {
            let y = inner.y + 2 + i as u16;
            if y >= inner.y + inner.h {
                break;
            }
            buf.write_str(inner.x + 2, y, line, Cell::new(' ', theme.fg, theme.bg));
        }
    }

    fn draw_progress(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        // Live progress (step 2): one row per engine phase with
        // its state, the current detail line, and the failure
        // message when the install stopped. Nothing here is
        // ever invented — a phase shows Running only while the
        // engine reported it started, Done only after it
        // reported it finished.
        let mut y = inner.y;
        for (phase, state) in &self.progress.phases {
            if y >= inner.y + inner.h {
                break;
            }
            let mark = match state {
                PhaseState::Pending => "[ ]",
                PhaseState::Running => "[>]",
                PhaseState::Done => "[x]",
                PhaseState::Failed => "[!]",
            };
            let cell = match state {
                PhaseState::Failed => Cell::new(' ', theme.warning, theme.bg),
                _ => Cell::new(' ', theme.fg, theme.bg),
            };
            buf.write_str(
                inner.x + 2,
                y,
                &format!("{mark} {}", phase_label(phase)),
                cell,
            );
            y += 1;
        }
        if let Some(detail) = &self.progress.detail {
            if y < inner.y + inner.h {
                buf.write_str(inner.x + 2, y, detail, Cell::new(' ', theme.dim, theme.bg));
                y += 1;
            }
        }
        if let Some(err) = &self.progress.error {
            if y + 1 < inner.y + inner.h {
                buf.write_str(
                    inner.x + 2,
                    y + 1,
                    &format!("Install failed: {err}"),
                    Cell::new(' ', theme.warning, theme.bg),
                );
            }
        }
    }

    fn draw_done(&self, buf: &mut Buffer, _inner: Rect, theme: &Theme) {
        dialog(
            buf,
            Rect::new(0, 0, buf.width, buf.height),
            "Install complete",
            &["dracOS is installed. Remove the live media and reboot."],
            theme,
        );
    }
}

/// Render the buffer's text content as plain rows, for tests:
/// the characters of every row, joined. (Tests assert on the
/// visible text, not on colours.)
#[cfg(test)]
pub fn buffer_text(buf: &Buffer) -> Vec<String> {
    let mut rows = Vec::new();
    for y in 0..buf.height {
        let mut row = String::new();
        for x in 0..buf.width {
            if let Some(c) = buf.get(x, y) {
                row.push(c.ch);
            }
        }
        rows.push(row.trim_end().to_string());
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::{PHASE_FORMAT, PHASE_PACKAGES, PHASE_PARTITION};
    use dracdisk::sysfs::BlockDevice;
    use dractui::theme::Theme;

    fn theme() -> Theme {
        Theme::dark()
    }

    fn probe(name: &str, size_sectors: u64, table: Option<&str>) -> DiskProbe {
        DiskProbe {
            device: BlockDevice {
                name: name.to_string(),
                size_sectors,
                major: 253,
                minor: 0,
                rotational: Some(false),
                removable: Some(false),
                model: None,
                partitions: vec![],
            },
            table_kind: table.map(|t| t.to_string()),
            table_partitions: 0,
        }
    }

    fn state_with_disks() -> TuiState {
        TuiState::new(vec![
            probe("vda", 16_777_216, Some("gpt")),
            probe("sda", 67_108_864, None),
            probe("sdb", 33_554_432, Some("mbr")),
        ])
    }

    fn type_text(state: &mut TuiState, text: &str) {
        for c in text.chars() {
            state.handle_key(Key::Char(c));
        }
    }

    #[test]
    fn welcome_enter_advances_to_disk() {
        let mut s = state_with_disks();
        assert_eq!(s.step(), Step::Welcome);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Disk);
    }

    #[test]
    fn welcome_q_and_esc_quit() {
        let mut s = state_with_disks();
        s.handle_key(Key::Char('q'));
        assert!(s.should_quit());
        let mut s = state_with_disks();
        s.handle_key(Key::Escape);
        assert!(s.should_quit());
    }

    #[test]
    fn welcome_unknown_key_ignored() {
        let mut s = state_with_disks();
        s.handle_key(Key::F(1));
        s.handle_key(Key::Char('x'));
        assert_eq!(s.step(), Step::Welcome);
        assert!(!s.should_quit());
    }

    #[test]
    fn ctrl_c_quits_from_any_step() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter); // Disk
        s.handle_key(Key::Enter); // Layout
        s.handle_key(Key::Ctrl('c'));
        assert!(s.should_quit());
    }

    #[test]
    fn disk_selection_clamps() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        assert_eq!(
            s.selected_disk().map(|d| d.device.name.as_str()),
            Some("vda")
        );
        s.handle_key(Key::Down);
        s.handle_key(Key::Down);
        assert_eq!(
            s.selected_disk().map(|d| d.device.name.as_str()),
            Some("sdb")
        );
        s.handle_key(Key::Down); // clamped at the last disk
        assert_eq!(
            s.selected_disk().map(|d| d.device.name.as_str()),
            Some("sdb")
        );
        s.handle_key(Key::Up);
        assert_eq!(
            s.selected_disk().map(|d| d.device.name.as_str()),
            Some("sda")
        );
        s.handle_key(Key::Up);
        s.handle_key(Key::Up); // clamped at the first disk
        assert_eq!(
            s.selected_disk().map(|d| d.device.name.as_str()),
            Some("vda")
        );
    }

    #[test]
    fn disk_enter_empty_refuses_with_message() {
        let mut s = TuiState::new(vec![]);
        s.handle_key(Key::Enter); // Welcome -> Disk
        assert_eq!(s.step(), Step::Disk);
        s.handle_key(Key::Enter); // Disk Enter with no disks
        assert_eq!(s.step(), Step::Disk);
        assert_eq!(s.message(), Some("no disks found — cannot continue"));
    }

    #[test]
    fn disk_enter_with_disk_advances_and_esc_returns() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Layout);
        s.handle_key(Key::Escape);
        assert_eq!(s.step(), Step::Disk);
    }

    #[test]
    fn layout_cycles_and_advances() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        s.handle_key(Key::Enter);
        assert_eq!(s.layout(), LayoutChoice::Erase);
        s.handle_key(Key::Down);
        assert_eq!(s.layout(), LayoutChoice::Alongside);
        s.handle_key(Key::Down);
        assert_eq!(s.layout(), LayoutChoice::Manual);
        s.handle_key(Key::Down); // clamped, no wrap
        assert_eq!(s.layout(), LayoutChoice::Manual);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Encryption);
    }

    #[test]
    fn layout_fs_defaults_to_ext4() {
        let s = state_at_summary();
        assert_eq!(s.filesystem(), FilesystemChoice::Ext4);
        let plan = s
            .to_plan(false, "correct-horse".to_string(), None, None)
            .expect("plan builds with the default filesystem");
        assert_eq!(plan.root_fs, Filesystem::Ext4);
        let lines = s.summary_lines();
        assert!(
            lines.iter().any(|l| l == "Filesystem: ext4"),
            "filesystem in summary: {lines:?}"
        );
    }

    #[test]
    fn layout_tab_moves_focus_and_selects_btrfs() {
        let mut s = state_at_summary();
        s.handle_key(Key::Escape); // Edition
        s.handle_key(Key::Escape); // User
        s.handle_key(Key::Escape); // Encryption
        s.handle_key(Key::Escape); // Layout
        assert_eq!(s.step(), Step::Layout);
        // Layout list has the cursor first: Down moves the layout.
        s.handle_key(Key::Down);
        assert_eq!(s.layout(), LayoutChoice::Alongside);
        assert_eq!(s.filesystem(), FilesystemChoice::Ext4);
        // Tab moves to the filesystem list; Down moves it, not the layout.
        s.handle_key(Key::Tab);
        s.handle_key(Key::Down);
        assert_eq!(s.filesystem(), FilesystemChoice::Btrfs);
        assert_eq!(s.layout(), LayoutChoice::Alongside);
        // Clamped at the last filesystem, no wrap.
        s.handle_key(Key::Down);
        assert_eq!(s.filesystem(), FilesystemChoice::Xfs);
        s.handle_key(Key::Down);
        assert_eq!(s.filesystem(), FilesystemChoice::Xfs);
        s.handle_key(Key::Up);
        assert_eq!(s.filesystem(), FilesystemChoice::Btrfs);
        // Tab back: Down moves the layout again.
        s.handle_key(Key::Tab);
        s.handle_key(Key::Down);
        assert_eq!(s.layout(), LayoutChoice::Manual);
        assert_eq!(s.filesystem(), FilesystemChoice::Btrfs);
        // Back to Erase so a plan can be built (Alongside and
        // Manual are refused by to_plan).
        s.handle_key(Key::Up);
        s.handle_key(Key::Up);
        assert_eq!(s.layout(), LayoutChoice::Erase);
        // The plan carries btrfs as the root filesystem.
        let plan = s
            .to_plan(false, "correct-horse".to_string(), None, None)
            .expect("plan builds with btrfs");
        assert_eq!(plan.root_fs, Filesystem::Btrfs);
    }

    #[test]
    fn layout_fs_xfs_in_summary_and_plan() {
        let mut s = state_at_summary();
        s.handle_key(Key::Escape); // Edition
        s.handle_key(Key::Escape); // User
        s.handle_key(Key::Escape); // Encryption
        s.handle_key(Key::Escape); // Layout
        assert_eq!(s.step(), Step::Layout);
        s.handle_key(Key::Tab);
        s.handle_key(Key::Char('j'));
        s.handle_key(Key::Char('j'));
        assert_eq!(s.filesystem(), FilesystemChoice::Xfs);
        let lines = s.summary_lines();
        assert!(
            lines.iter().any(|l| l == "Filesystem: xfs"),
            "filesystem in summary: {lines:?}"
        );
        let plan = s
            .to_plan(false, "correct-horse".to_string(), None, None)
            .expect("plan builds with xfs");
        assert_eq!(plan.root_fs, Filesystem::Xfs);
    }

    #[test]
    fn layout_step_draws_both_lists() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Layout);
        let mut buf = Buffer::new(80, 24);
        s.draw(&mut buf, &theme());
        let text = buffer_text(&buf).join("\n");
        assert!(text.contains("Partition layout"), "title: {text}");
        assert!(
            text.contains("How should dracOS use the disk?"),
            "layout prompt: {text}"
        );
        assert!(
            text.contains("Which filesystem for the root partition?"),
            "filesystem prompt: {text}"
        );
        assert!(text.contains("Erase disk"), "layout list: {text}");
        assert!(text.contains("ext4"), "ext4 listed: {text}");
        assert!(text.contains("btrfs"), "btrfs listed: {text}");
        assert!(text.contains("xfs"), "xfs listed: {text}");
        // The layout list has the cursor first: its prompt carries `>`.
        assert!(
            text.contains("> How should dracOS use the disk?"),
            "focus marker on layout: {text}"
        );
        // Tab moves the marker to the filesystem prompt.
        s.handle_key(Key::Tab);
        let mut buf = Buffer::new(80, 24);
        s.draw(&mut buf, &theme());
        let text = buffer_text(&buf).join("\n");
        assert!(
            text.contains("> Which filesystem for the root partition?"),
            "focus marker on filesystem: {text}"
        );
    }

    #[test]
    fn encryption_toggles_and_advances() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        s.handle_key(Key::Enter);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Encryption);
        assert!(!s.encrypted());
        s.handle_key(Key::Char(' '));
        assert!(s.encrypted());
        s.handle_key(Key::Char(' '));
        assert!(!s.encrypted());
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::User);
    }

    #[test]
    fn user_requires_both_fields_then_advances() {
        let mut s = state_with_disks();
        for _ in 0..4 {
            s.handle_key(Key::Enter);
        }
        assert_eq!(s.step(), Step::User);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::User);
        assert_eq!(
            s.message(),
            Some("enter a username and a hostname to continue")
        );
        type_text(&mut s, "drac");
        s.handle_key(Key::Tab);
        type_text(&mut s, "dracos");
        assert_eq!(s.username(), "drac");
        assert_eq!(s.hostname(), "dracos");
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Edition);
    }

    #[test]
    fn user_backspace_edits_active_field() {
        let mut s = state_with_disks();
        for _ in 0..4 {
            s.handle_key(Key::Enter);
        }
        type_text(&mut s, "drax");
        s.handle_key(Key::Backspace);
        type_text(&mut s, "c");
        assert_eq!(s.username(), "drac");
    }

    #[test]
    fn edition_toggle_and_summary_lines() {
        let mut s = state_with_disks();
        for _ in 0..4 {
            s.handle_key(Key::Enter);
        }
        type_text(&mut s, "drac");
        s.handle_key(Key::Tab);
        type_text(&mut s, "dracos");
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Edition);
        assert_eq!(s.edition(), EditionChoice::CoreTui); // default
        s.handle_key(Key::Up);
        assert_eq!(s.edition(), EditionChoice::Core);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Summary);
        let lines = s.summary_lines();
        assert!(
            lines.iter().any(|l| l.contains("vda")),
            "disk in summary: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Erase disk")),
            "layout in summary: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("drac")),
            "user in summary: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Core — command-line")),
            "edition in summary: {lines:?}"
        );
    }

    #[test]
    fn summary_to_progress_and_back() {
        let mut s = state_with_disks();
        for _ in 0..5 {
            s.handle_key(Key::Enter);
        }
        // User step needs the fields before Enter advances.
        type_text(&mut s, "drac");
        s.handle_key(Key::Tab);
        type_text(&mut s, "dracos");
        s.handle_key(Key::Enter); // Edition
        s.handle_key(Key::Enter); // Summary
        assert_eq!(s.step(), Step::Summary);
        s.handle_key(Key::Enter); // Progress (install requested)
        assert_eq!(s.step(), Step::Progress);
        assert!(s.take_install_request());
        s.handle_key(Key::Escape);
        assert_eq!(s.step(), Step::Summary);
    }

    /// Drive a state to Summary with drac/dracos filled in.
    fn state_at_summary() -> TuiState {
        let mut s = state_with_disks();
        for _ in 0..4 {
            s.handle_key(Key::Enter);
        }
        type_text(&mut s, "drac");
        s.handle_key(Key::Tab);
        type_text(&mut s, "dracos");
        s.handle_key(Key::Enter); // Edition
        s.handle_key(Key::Enter); // Summary
        assert_eq!(s.step(), Step::Summary);
        s
    }

    #[test]
    fn summary_enter_requests_install_only_for_erase() {
        let mut s = state_at_summary();
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Progress);
        assert!(s.take_install_request());
        // Second take: the request is consumed once.
        assert!(!s.take_install_request());

        // Alongside is refused on Summary with a message.
        let mut s = state_at_summary();
        s.handle_key(Key::Escape); // Edition
        s.handle_key(Key::Escape); // User
        s.handle_key(Key::Escape); // Encryption
        s.handle_key(Key::Escape); // Layout
        s.handle_key(Key::Down); // Alongside
        s.handle_key(Key::Enter); // Encryption
        s.handle_key(Key::Enter); // User
        type_text(&mut s, "drac");
        s.handle_key(Key::Tab);
        type_text(&mut s, "dracos");
        s.handle_key(Key::Enter); // Edition
        s.handle_key(Key::Enter); // Summary
        assert_eq!(s.step(), Step::Summary);
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Summary);
        assert!(!s.take_install_request());
        assert!(s.message().unwrap().contains("not in the TUI yet"));
    }

    #[test]
    fn install_refused_sets_last_error_for_the_exit_line() {
        // A plan the loop cannot build (M7 full-disk: the disk
        // is too small) refuses on Summary with the reason
        // shown — and quitting afterwards must report
        // INSTALL-FAILED with that reason, not just the step.
        let mut s = state_at_summary();
        s.install_refused(vec![
            "disk is 2048 MiB; the layout needs at least 2560 MiB".to_string()
        ]);
        assert_eq!(s.step(), Step::Summary);
        assert!(!s.take_install_request());
        assert_eq!(
            s.message(),
            Some("disk is 2048 MiB; the layout needs at least 2560 MiB")
        );
        assert_eq!(
            s.last_error(),
            Some("disk is 2048 MiB; the layout needs at least 2560 MiB")
        );
    }

    #[test]
    fn progress_events_drive_phases_and_done_moves_to_done_step() {
        let mut s = state_at_summary();
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Progress);
        assert!(s.take_install_request());
        assert!(!s.progress().done());
        s.apply_progress(ProgressEvent::Started(PHASE_PARTITION));
        assert_eq!(s.progress().running(), Some(PHASE_PARTITION));
        s.apply_progress(ProgressEvent::Finished(PHASE_PARTITION));
        assert_eq!(s.progress().running(), None);
        s.apply_progress(ProgressEvent::Started(PHASE_PACKAGES));
        s.apply_progress(ProgressEvent::Detail(
            "Installing package group drac-core".to_string(),
        ));
        assert_eq!(
            s.progress().detail(),
            Some("Installing package group drac-core")
        );
        // Done marks every phase done and moves to the Done step.
        s.apply_progress(ProgressEvent::Done);
        assert!(s.progress().done());
        assert_eq!(s.step(), Step::Done);
    }

    #[test]
    fn progress_failure_shows_error_and_esc_returns_to_summary() {
        let mut s = state_at_summary();
        s.handle_key(Key::Enter);
        s.apply_progress(ProgressEvent::Started(PHASE_PARTITION));
        s.apply_progress(ProgressEvent::Failed(
            "guard-disk: target disk /dev/vda does not exist".to_string(),
        ));
        assert!(s.progress().failed());
        assert_eq!(
            s.progress().error(),
            Some("guard-disk: target disk /dev/vda does not exist")
        );
        // The failed phase is marked, the rest stay pending.
        assert_eq!(
            s.progress().state_of(PHASE_PARTITION),
            Some(PhaseState::Failed)
        );
        assert_eq!(
            s.progress().state_of(PHASE_FORMAT),
            Some(PhaseState::Pending)
        );
        // The Progress screen shows the error text.
        let mut buf = Buffer::new(80, 24);
        s.draw(&mut buf, &theme());
        let text = buffer_text(&buf).join("\n");
        assert!(text.contains("Install failed"), "error drawn: {text}");
        assert!(
            text.contains("does not exist"),
            "error detail drawn: {text}"
        );
        // Esc returns to Summary and resets the progress.
        s.handle_key(Key::Escape);
        assert_eq!(s.step(), Step::Summary);
        assert!(!s.progress().failed());
        assert_eq!(
            s.progress().state_of(PHASE_PARTITION),
            Some(PhaseState::Pending)
        );
        // But the session still remembers the failure: the
        // exit line reports INSTALL-FAILED even after Esc.
        assert_eq!(
            s.last_error(),
            Some("guard-disk: target disk /dev/vda does not exist")
        );
    }

    #[test]
    fn esc_during_running_install_is_refused() {
        let mut s = state_at_summary();
        s.handle_key(Key::Enter);
        s.apply_progress(ProgressEvent::Started(PHASE_FORMAT));
        s.handle_key(Key::Escape);
        assert_eq!(s.step(), Step::Progress);
        assert_eq!(s.message(), Some("install is running — Ctrl-C aborts"));
        // Ctrl-C still quits mid-install.
        s.handle_key(Key::Ctrl('c'));
        assert!(s.should_quit());
    }

    #[test]
    fn to_plan_builds_erase_plan_from_state() {
        let s = state_at_summary();
        let plan = s
            .to_plan(false, "correct-horse".to_string(), None, None)
            .expect("plan builds");
        assert_eq!(plan.disk, "vda");
        assert_eq!(plan.disk_size_bytes, 16_777_216 * 512);
        assert!(!plan.efi);
        assert_eq!(plan.hostname, "dracos");
        assert_eq!(plan.username, "drac");
        assert_eq!(plan.edition, Edition::Tui);
        assert!(!plan.encrypted);
        assert!(!plan.root_password_set);
    }

    #[test]
    fn to_plan_refuses_alongside_and_short_password() {
        let mut s = state_at_summary();
        // Alongside: no plan can be built (backstop for the
        // Summary refusal above).
        s.layout_sel = 1;
        let errs = s
            .to_plan(false, "correct-horse".to_string(), None, None)
            .unwrap_err();
        assert!(errs.iter().any(|e| e.contains("not in the TUI yet")));
        // A password-file password that fails policy is a
        // validation error, not a silent install.
        let s = state_at_summary();
        let errs = s
            .to_plan(false, "drac".to_string(), None, None)
            .unwrap_err();
        assert!(!errs.is_empty());
    }

    #[test]
    fn install_refused_returns_to_summary_with_message() {
        let mut s = state_at_summary();
        s.handle_key(Key::Enter);
        assert_eq!(s.step(), Step::Progress);
        assert!(s.take_install_request());
        s.install_refused(vec!["user password: too short".to_string()]);
        assert_eq!(s.step(), Step::Summary);
        assert_eq!(s.message(), Some("user password: too short"));
        assert!(!s.take_install_request());
    }

    #[test]
    fn q_does_not_quit_mid_flow() {
        let mut s = state_with_disks();
        s.handle_key(Key::Enter);
        s.handle_key(Key::Char('q'));
        assert!(!s.should_quit());
        assert_eq!(s.step(), Step::Disk);
    }

    #[test]
    fn every_step_draws_without_panic_and_shows_its_title() {
        let mut s = state_with_disks();
        let theme = theme();
        for step in Step::ALL {
            // Drive the machine to the step under test.
            while s.step() != step && !s.should_quit() {
                match s.step() {
                    Step::Welcome | Step::Disk | Step::Layout | Step::Encryption => {
                        s.handle_key(Key::Enter);
                    }
                    Step::User => {
                        if s.username().is_empty() {
                            type_text(&mut s, "drac");
                            s.handle_key(Key::Tab);
                            type_text(&mut s, "dracos");
                        }
                        s.handle_key(Key::Enter);
                    }
                    Step::Edition | Step::Summary => {
                        s.handle_key(Key::Enter);
                    }
                    Step::Progress => {
                        if step == Step::Done {
                            // Progress has no path to Done in step 1.
                            break;
                        }
                        s.handle_key(Key::Escape);
                        break;
                    }
                    Step::Done => break,
                }
                if s.step() == step {
                    break;
                }
            }
            if step == Step::Done {
                // No path to Done yet (step 2); draw it directly.
                let mut direct = state_with_disks();
                direct.step = Step::Done;
                let mut buf = Buffer::new(80, 24);
                direct.draw(&mut buf, &theme);
                let text = buffer_text(&buf).join("\n");
                assert!(text.contains("Done"), "done title drawn: {text}");
                continue;
            }
            let mut buf = Buffer::new(80, 24);
            s.draw(&mut buf, &theme);
            let text = buffer_text(&buf).join("\n");
            assert!(
                text.contains(step.title()),
                "step {:?} title drawn: {text}",
                step
            );
        }
    }

    #[test]
    fn welcome_draw_shows_intro_and_no_disk_written_warning() {
        let s = state_with_disks();
        let mut buf = Buffer::new(80, 24);
        s.draw(&mut buf, &theme());
        let text = buffer_text(&buf).join("\n");
        assert!(text.contains("Welcome to dracOS"), "intro: {text}");
        assert!(
            text.contains("Nothing is written"),
            "no-write promise: {text}"
        );
    }
}
