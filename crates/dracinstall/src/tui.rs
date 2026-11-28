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

/// The installer TUI state. Pure: no terminal, no disk, no secrets.
#[derive(Debug)]
pub struct TuiState {
    step: Step,
    /// Display lines for the Disk step (one per candidate disk,
    /// from `dracinstall probe` summaries). Empty means no disks.
    disks: Vec<String>,
    disk_sel: ListState,
    layout_sel: usize,
    encrypted: bool,
    user_field: UserField,
    username: TextField,
    hostname: TextField,
    edition_sel: usize,
    /// One-line message shown above the status bar (errors, hints).
    message: Option<String>,
    quit: bool,
}

impl TuiState {
    pub fn new(disks: Vec<String>) -> TuiState {
        TuiState {
            step: Step::Welcome,
            disks,
            disk_sel: ListState::default(),
            layout_sel: 0,
            encrypted: false,
            user_field: UserField::Username,
            username: TextField::new(""),
            hostname: TextField::new(""),
            edition_sel: 1,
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

    pub fn selected_disk(&self) -> Option<&str> {
        self.disks.get(self.disk_sel.selected).map(String::as_str)
    }

    pub fn layout(&self) -> LayoutChoice {
        LayoutChoice::ALL[self.layout_sel]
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
                Key::Up | Key::Char('k') => {
                    self.layout_sel = self.layout_sel.saturating_sub(1);
                }
                Key::Down | Key::Char('j') => {
                    if self.layout_sel + 1 < LayoutChoice::ALL.len() {
                        self.layout_sel += 1;
                    }
                }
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
                Key::Enter => self.advance(),
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Progress => match key {
                // No install runs yet (step 2 wires the engine in):
                // Esc returns to Summary; nothing else acts.
                Key::Escape => self.go_back(),
                _ => {}
            },
            Step::Done => match key {
                Key::Enter | Key::Char('q') | Key::Escape => self.quit = true,
                _ => {}
            },
        }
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
            format!("Disk: {}", self.selected_disk().unwrap_or("(none)")),
            format!("Layout: {}", self.layout().label()),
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
            Step::Layout => self.draw_list_step(
                buf,
                inner,
                theme,
                "How should dracOS use the disk?",
                &LayoutChoice::ALL
                    .iter()
                    .map(|c| c.label())
                    .collect::<Vec<_>>(),
                self.layout_sel,
            ),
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
            Step::Layout => "↑/↓: choose   Enter: continue   Esc: back".to_string(),
            Step::Encryption => "Space: toggle   Enter: continue   Esc: back".to_string(),
            Step::User => "Tab: next field   Enter: continue   Esc: back".to_string(),
            Step::Edition => "↑/↓: choose   Enter: continue   Esc: back".to_string(),
            Step::Summary => "Enter: install   Esc: back".to_string(),
            Step::Progress => "Esc: back to summary".to_string(),
            Step::Done => "Enter: quit".to_string(),
        }
    }

    fn draw_welcome(&self, buf: &mut Buffer, inner: Rect, theme: &Theme) {
        let body = [
            "Welcome to dracOS.",
            "",
            "This installer will set up dracOS on this machine:",
            "choose a disk, a layout, encryption, a user, and",
            "an edition — then install from the live media.",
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
        let items: Vec<ListItem> = self.disks.iter().map(|d| ListItem::new(d)).collect();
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
        // Step 2 wires the engine in; until then the screen says
        // so instead of showing fake progress.
        let body = [
            "The install engine is not wired into the TUI yet.",
            "",
            "This screen will show live progress (partition,",
            "format, packages, bootloader) in the next step.",
            "",
            "Press Esc to go back to the Summary.",
        ];
        for (i, line) in body.iter().enumerate() {
            let y = inner.y + i as u16;
            if y >= inner.y + inner.h {
                break;
            }
            buf.write_str(
                inner.x + 2,
                y,
                line,
                Cell::new(' ', theme.warning, theme.bg),
            );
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
    use dractui::theme::Theme;

    fn theme() -> Theme {
        Theme::dark()
    }

    fn state_with_disks() -> TuiState {
        TuiState::new(vec![
            "vda — 8.0G — gpt — 0 partitions".to_string(),
            "sda — 32.0G — no table — 0 partitions".to_string(),
            "sdb — 16.0G — mbr — 1 partition".to_string(),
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
        assert_eq!(s.selected_disk(), Some("vda — 8.0G — gpt — 0 partitions"));
        s.handle_key(Key::Down);
        s.handle_key(Key::Down);
        assert_eq!(s.selected_disk(), Some("sdb — 16.0G — mbr — 1 partition"));
        s.handle_key(Key::Down); // clamped at the last disk
        assert_eq!(s.selected_disk(), Some("sdb — 16.0G — mbr — 1 partition"));
        s.handle_key(Key::Up);
        assert_eq!(
            s.selected_disk(),
            Some("sda — 32.0G — no table — 0 partitions")
        );
        s.handle_key(Key::Up);
        s.handle_key(Key::Up); // clamped at the first disk
        assert_eq!(s.selected_disk(), Some("vda — 8.0G — gpt — 0 partitions"));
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
        s.handle_key(Key::Enter); // Progress (placeholder)
        assert_eq!(s.step(), Step::Progress);
        s.handle_key(Key::Escape);
        assert_eq!(s.step(), Step::Summary);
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
