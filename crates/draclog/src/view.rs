//! `draclog view` — the dracOS log viewer (Phase 8 M4).
//!
//! Journal records (`/run/draclog/dracinit.log` by default) and
//! audit entries (`/var/log/dracaudit.log` by default) in one
//! scrollable view. The hash-chain verification runs on load and
//! its result is shown in the header — a broken chain is shown in
//! red, never hidden. Keys: Up/Down/PgUp/PgDn/Home/End scroll,
//! `/` filters by substring, `l` cycles the journal level filter,
//! Tab cycles the source (both/journal/audit), `r` reloads both
//! files, `q` or Ctrl+Q quits, `?` shows help.
//!
//! After quitting it prints `LOGVIEW-QUIT-OK` so the pty driver
//! can verify the loop from the transcript alone.

use draclog::audit::{audit_log_path, read_audit, verify_audit, AuditEntry};
use draclog::{read_records, Level, Record};
use dractui::input::Key;
use dractui::screen::{Buffer, Cell};
use dractui::theme::Theme;
use dractui::widgets::{dialog, status_bar, text_view, Rect, TextField};
use dractui::{KeyReader, Terminal};
use std::path::{Path, PathBuf};

const DEFAULT_JOURNAL: &str = "/run/draclog/dracinit.log";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Both,
    Journal,
    Audit,
}

impl Source {
    fn next(self) -> Source {
        match self {
            Source::Both => Source::Journal,
            Source::Journal => Source::Audit,
            Source::Audit => Source::Both,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Source::Both => "both",
            Source::Journal => "journal",
            Source::Audit => "audit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LevelFilter {
    All,
    Level(Level),
}

impl LevelFilter {
    fn next(self) -> LevelFilter {
        match self {
            LevelFilter::All => LevelFilter::Level(Level::Debug),
            LevelFilter::Level(Level::Debug) => LevelFilter::Level(Level::Info),
            LevelFilter::Level(Level::Info) => LevelFilter::Level(Level::Warn),
            LevelFilter::Level(Level::Warn) => LevelFilter::Level(Level::Error),
            LevelFilter::Level(Level::Error) => LevelFilter::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            LevelFilter::All => "all",
            LevelFilter::Level(Level::Debug) => "DEBUG+",
            LevelFilter::Level(Level::Info) => "INFO+",
            LevelFilter::Level(Level::Warn) => "WARN+",
            LevelFilter::Level(Level::Error) => "ERROR",
        }
    }
}

/// One display line, with the metadata the filters need.
#[derive(Debug, Clone)]
struct Line {
    text: String,
    level: Option<Level>,
    is_audit: bool,
}

fn journal_line(r: &Record) -> Line {
    Line {
        text: r.render(),
        level: Some(r.level),
        is_audit: false,
    }
}

fn audit_line(e: &AuditEntry) -> Line {
    Line {
        text: format!(
            "#{} {} {} {} {} {} {}",
            e.seq, e.timestamp, e.actor, e.event, e.subject, e.result, e.detail
        ),
        level: None,
        is_audit: true,
    }
}

/// Build the display lines: journal first, then audit (each in
/// file order). The chain status is reported separately.
fn build_lines(records: &[Record], entries: &[AuditEntry]) -> Vec<Line> {
    let mut lines: Vec<Line> = records.iter().map(journal_line).collect();
    lines.extend(entries.iter().map(audit_line));
    lines
}

/// Filter line indices by source, journal level, and substring
/// (case-insensitive, matches the rendered text). The level
/// filter applies to journal lines only; audit lines always pass
/// it (they carry no level).
fn filter_lines(lines: &[Line], source: Source, level: LevelFilter, needle: &str) -> Vec<usize> {
    let needle = needle.to_lowercase();
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let source_ok = match source {
                Source::Both => true,
                Source::Journal => !l.is_audit,
                Source::Audit => l.is_audit,
            };
            let level_ok = match (level, l.level) {
                (LevelFilter::All, _) => true,
                (_, None) => true,
                (LevelFilter::Level(want), Some(got)) => got >= want,
            };
            let text_ok = needle.is_empty() || l.text.to_lowercase().contains(&needle);
            source_ok && level_ok && text_ok
        })
        .map(|(i, _)| i)
        .collect()
}

struct ViewData {
    lines: Vec<Line>,
    chain_ok: bool,
    chain_detail: String,
    note: Option<String>,
}

fn load(journal: &Path, audit_file: &Path) -> ViewData {
    let mut note: Option<String> = None;
    let (records, skipped) = match read_records(journal) {
        Ok(r) => r,
        Err(e) => {
            note = Some(format!("journal unreadable: {e}"));
            (Vec::new(), 0)
        }
    };
    if skipped > 0 {
        note = Some(format!("journal: skipped {skipped} malformed line(s)"));
    }
    let (entries, audit_skipped) = match read_audit(audit_file) {
        Ok(r) => r,
        Err(e) => {
            if note.is_none() {
                note = Some(format!("audit log unreadable: {e}"));
            }
            (Vec::new(), 0)
        }
    };
    if audit_skipped > 0 {
        note = Some(format!(
            "audit log: skipped {audit_skipped} malformed line(s)"
        ));
    }
    let (chain_ok, chain_detail) = match verify_audit(audit_file) {
        Ok(n) => (true, format!("audit chain OK: {n} entries")),
        Err(problems) => (
            false,
            format!(
                "audit chain BROKEN: {} problem(s): {}",
                problems.len(),
                problems.first().cloned().unwrap_or_default()
            ),
        ),
    };
    ViewData {
        lines: build_lines(&records, &entries),
        chain_ok,
        chain_detail,
        note,
    }
}

enum Mode {
    View,
    Filter(TextField),
    Help,
}

struct App {
    journal: PathBuf,
    audit_file: PathBuf,
    data: ViewData,
    offset: usize,
    source: Source,
    level: LevelFilter,
    filter: String,
    mode: Mode,
}

impl App {
    fn new(journal: PathBuf, audit_file: PathBuf) -> App {
        let data = load(&journal, &audit_file);
        App {
            journal,
            audit_file,
            data,
            offset: 0,
            source: Source::Both,
            level: LevelFilter::All,
            filter: String::new(),
            mode: Mode::View,
        }
    }

    fn reload(&mut self) {
        self.data = load(&self.journal, &self.audit_file);
        self.offset = 0;
    }

    fn visible(&self) -> Vec<usize> {
        filter_lines(&self.data.lines, self.source, self.level, &self.filter)
    }

    fn status_left(&self) -> String {
        // The note (e.g. an unreadable file) comes first: the
        // draw step truncates the tail to keep the status bar
        // within the terminal width, and the note must never be cut.
        let mut s = String::new();
        if let Some(n) = &self.data.note {
            s.push_str(n);
            s.push_str(" · ");
        }
        let shown = self.visible().len();
        let total = self.data.lines.len();
        s.push_str(&format!(
            "{shown}/{total} lines · view {} · level {}",
            self.source.label(),
            self.level.label()
        ));
        if !self.filter.is_empty() {
            s.push_str(&format!(" · filt: {}", self.filter));
        }
        s
    }

    fn status_right(&self) -> String {
        "/ filt · l lvl · Tab · q quit".to_string()
    }
}

fn draw(buf: &mut Buffer, app: &mut App, theme: &Theme) {
    let (w, h) = (buf.width, buf.height);
    buf.clear();
    let bar = Cell::new(' ', theme.bar_fg, theme.bar_bg);
    buf.fill_rect(0, 0, w, 1, bar);
    buf.write_str_trunc(
        1,
        0,
        &format!(
            "draclog view — {} · {}",
            app.journal.display(),
            app.audit_file.display()
        ),
        w.saturating_sub(2),
        bar,
    );
    // Chain status row: green when OK, red when broken — the
    // break is never hidden (design §8).
    let chain_cell = Cell::new(
        ' ',
        if app.data.chain_ok {
            theme.ok
        } else {
            theme.error
        },
        theme.bg,
    );
    buf.write_str_trunc(
        1,
        1,
        &app.data.chain_detail,
        w.saturating_sub(2),
        chain_cell,
    );
    let visible = app.visible();
    let lines: Vec<String> = visible
        .iter()
        .map(|&i| app.data.lines[i].text.clone())
        .collect();
    let view_h = h.saturating_sub(3);
    let total = text_view(buf, Rect::new(0, 2, w, view_h), &lines, app.offset, theme);
    // Clamp the offset after a filter change shrank the list.
    if total > 0 && app.offset + view_h as usize > total {
        app.offset = total.saturating_sub(view_h as usize);
    }
    status_bar(
        buf,
        Rect::new(0, h - 1, w, 1),
        &truncate_left(&app.status_left(), w, &app.status_right()),
        &app.status_right(),
        theme,
    );
    match &mut app.mode {
        Mode::Filter(field) => {
            let inner = dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Filter",
                &["Substring (journal + audit):"],
                theme,
            );
            field.render(buf, Rect::new(inner.x, inner.y + 2, inner.w, 1), theme);
        }
        Mode::Help => {
            dialog(
                buf,
                Rect::new(0, 0, w, h),
                "Help — draclog view",
                &[
                    "Up/Down, PgUp/PgDn, Home/End . scroll",
                    "/ ........................... filter by text",
                    "l ........................... journal level filter",
                    "Tab ......................... journal/audit/both",
                    "r ........................... reload both files",
                    "q, Ctrl+Q ................... quit",
                    "? ........................... this help",
                ],
                theme,
            );
        }
        Mode::View => {}
    }
}

/// Truncate the status-bar left text so it can never run into
/// the right text: `status_bar` writes both sides blindly, and
/// at 80 columns a long left string overwrites the right hints.
/// One space separates the two sides.
fn truncate_left(left: &str, width: u16, right: &str) -> String {
    let max = (width as usize).saturating_sub(right.chars().count() + 3);
    left.chars().take(max).collect()
}

fn print_view_help() {
    println!("draclog view 0.1.0 — dracOS log viewer");
    println!("usage: draclog view [--file <journal>] [--audit-file <path>]");
    println!("  Journal + audit log in one scrollable view; the audit");
    println!("  hash-chain status is shown in the header. / filters,");
    println!("  l cycles the level filter, Tab cycles the source.");
}

/// `draclog view ...` — returns the process exit code.
pub fn run_view(args: &[String]) -> i32 {
    let mut journal = PathBuf::from(DEFAULT_JOURNAL);
    let mut audit_file = audit_log_path();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_view_help();
                return 0;
            }
            "--file" => {
                i += 1;
                journal = match args.get(i) {
                    Some(v) => PathBuf::from(v),
                    None => {
                        eprintln!("draclog view: --file needs a value");
                        return 1;
                    }
                };
            }
            "--audit-file" => {
                i += 1;
                audit_file = match args.get(i) {
                    Some(v) => PathBuf::from(v),
                    None => {
                        eprintln!("draclog view: --audit-file needs a value");
                        return 1;
                    }
                };
            }
            other => {
                eprintln!("draclog view: unknown argument '{other}'");
                return 1;
            }
        }
        i += 1;
    }
    // The terminal comes first: a non-tty invocation must report
    // "not ttys" whatever the file arguments are (the dracedit
    // order). `Terminal` restores termios on drop, so a load
    // failure after a successful enter still leaves the terminal
    // clean.
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("draclog view: {e}");
            return 1;
        }
    };
    let theme = term.theme;
    let mut app = App::new(journal, audit_file);
    let mut reader = KeyReader::new();
    let mut size = match term.size() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("draclog view: {e}");
            return 1;
        }
    };
    let mut prev = Buffer::blank(size.0, size.1);
    loop {
        let (cols, rows) = match term.size() {
            Ok(s) => s,
            Err(_) => size,
        };
        if (cols, rows) != size {
            size = (cols, rows);
            prev = Buffer::blank(cols, rows);
        }
        let mut next = Buffer::new(cols, rows);
        draw(&mut next, &mut app, &theme);
        let mut out = Vec::new();
        if let Err(e) = dractui::render(&mut out, &prev, &next, term.mode, None) {
            eprintln!("draclog view: render failed: {e}");
            return 1;
        }
        if let Err(e) = term.write(&out) {
            eprintln!("draclog view: write failed: {e}");
            return 1;
        }
        prev = next;
        let keys = match reader.poll(100) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("draclog view: read failed: {e}");
                return 1;
            }
        };
        let view_h = size.1.saturating_sub(3) as usize;
        for key in keys {
            let mode = std::mem::replace(&mut app.mode, Mode::View);
            match mode {
                Mode::View => match key {
                    Key::Ctrl('q') | Key::Char('q') => {
                        term.leave();
                        println!("LOGVIEW-QUIT-OK");
                        return 0;
                    }
                    Key::Ctrl('h') | Key::Char('?') => app.mode = Mode::Help,
                    Key::Char('/') => {
                        app.mode = Mode::Filter(TextField::new(&app.filter));
                    }
                    Key::Char('l') => {
                        app.level = app.level.next();
                        app.offset = 0;
                    }
                    Key::Tab => {
                        app.source = app.source.next();
                        app.offset = 0;
                    }
                    Key::Char('r') => app.reload(),
                    Key::Up => app.offset = app.offset.saturating_sub(1),
                    Key::Down => {
                        let total = app.visible().len();
                        if app.offset + view_h < total {
                            app.offset += 1;
                        }
                    }
                    Key::Home => app.offset = 0,
                    Key::End => {
                        let total = app.visible().len();
                        app.offset = total.saturating_sub(view_h);
                    }
                    Key::PageUp => app.offset = app.offset.saturating_sub(view_h.max(1)),
                    Key::PageDown => {
                        let total = app.visible().len();
                        app.offset = (app.offset + view_h.max(1)).min(total.saturating_sub(view_h));
                    }
                    _ => {}
                },
                Mode::Filter(mut field) => match key {
                    Key::Escape => {}
                    Key::Enter => {
                        app.filter = field.text.trim().to_string();
                        app.offset = 0;
                    }
                    Key::Backspace => {
                        field.backspace();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Delete => {
                        field.delete();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Left => {
                        field.left();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Right => {
                        field.right();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Home => {
                        field.home();
                        app.mode = Mode::Filter(field);
                    }
                    Key::End => {
                        field.end();
                        app.mode = Mode::Filter(field);
                    }
                    Key::Char(c) => {
                        field.insert(c);
                        app.mode = Mode::Filter(field);
                    }
                    _ => {
                        app.mode = Mode::Filter(field);
                    }
                },
                Mode::Help => {
                    app.mode = Mode::View;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(level: Level, unit: &str, msg: &str) -> Record {
        Record {
            timestamp: "2026-11-27T10:00:00.000000Z".into(),
            level,
            unit: unit.into(),
            message: msg.into(),
        }
    }

    fn audit(seq: u64, event: &str, subject: &str) -> AuditEntry {
        AuditEntry {
            seq,
            timestamp: "2026-11-27T10:00:00.000000Z".into(),
            actor: "drac".into(),
            event: event.into(),
            subject: subject.into(),
            result: "ok".into(),
            detail: String::new(),
            prev_hash: "00".into(),
            hash: "ff".into(),
        }
    }

    fn lines() -> Vec<Line> {
        build_lines(
            &[
                rec(Level::Info, "dracinit", "boot done"),
                rec(Level::Error, "dracdev", "uevent failed"),
            ],
            &[
                audit(1, "login.ok", "drac"),
                audit(2, "dracdo.grant", "drac"),
            ],
        )
    }

    #[test]
    fn build_lines_joins_journal_then_audit() {
        let l = lines();
        assert_eq!(l.len(), 4);
        assert!(l[0].text.contains("boot done"));
        assert!(!l[0].is_audit);
        assert!(l[2].text.contains("login.ok"));
        assert!(l[2].is_audit);
        assert_eq!(l[2].level, None);
        assert_eq!(l[1].level, Some(Level::Error));
    }

    #[test]
    fn filter_by_source() {
        let l = lines();
        assert_eq!(
            filter_lines(&l, Source::Both, LevelFilter::All, "").len(),
            4
        );
        assert_eq!(
            filter_lines(&l, Source::Journal, LevelFilter::All, "").len(),
            2
        );
        assert_eq!(
            filter_lines(&l, Source::Audit, LevelFilter::All, "").len(),
            2
        );
    }

    #[test]
    fn level_filter_applies_to_journal_only() {
        let l = lines();
        let shown = filter_lines(&l, Source::Both, LevelFilter::Level(Level::Error), "");
        // The ERROR journal line + both audit lines (no level).
        assert_eq!(shown.len(), 3);
        assert!(shown.contains(&1));
        assert!(shown.contains(&2));
        assert!(shown.contains(&3));
    }

    #[test]
    fn text_filter_is_case_insensitive() {
        let l = lines();
        let shown = filter_lines(&l, Source::Both, LevelFilter::All, "DRACDO");
        assert_eq!(shown, vec![3]);
        let shown = filter_lines(&l, Source::Both, LevelFilter::All, "boot");
        assert_eq!(shown, vec![0]);
    }

    #[test]
    fn level_filter_cycles() {
        let mut f = LevelFilter::All;
        f = f.next();
        assert_eq!(f, LevelFilter::Level(Level::Debug));
        f = f.next();
        assert_eq!(f, LevelFilter::Level(Level::Info));
        for _ in 0..3 {
            f = f.next();
        }
        assert_eq!(f, LevelFilter::All);
    }

    #[test]
    fn source_cycles() {
        assert_eq!(Source::Both.next(), Source::Journal);
        assert_eq!(Source::Journal.next(), Source::Audit);
        assert_eq!(Source::Audit.next(), Source::Both);
    }
}
