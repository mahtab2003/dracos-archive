//! `draccal-gui` — the dracOS graphical calendar, skeleton
//! (Phase 13 M6 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the calendar window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL: events live in a one-event-per-line store,
//! tab-separated fields with the `dracnotify` backslash escaping
//! (`\\` → `\\\\`, tab → `\\t`, newline → `\\n`, CR → `\\r`).
//! `load_events` skips a malformed line and counts it, never
//! failing the whole file; `save_events` writes via a temp file +
//! rename; `add_event` is a real write. Month math uses
//! `dractime::days_from_civil` for the weekday (Sun = 0;
//! 1970-01-01 was a Thursday).
//!
//! Deliberate omissions (design §9): adding an event from the
//! GUI needs a text-entry flow, so the `a` key is an
//! honestly-labelled stub — the model `add_event` is real and
//! tested, the key only reports. The calendar has no week-number
//! column and no recurring events (both later work). The live
//! xdg-shell client is M6 step 2.

use std::fs;
use std::path::{Path, PathBuf};

use dractheme::Theme;
use dractime::days_from_civil;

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
/// Month/year header baseline.
pub const MONTH_Y: i32 = 76;
/// Weekday header baseline.
pub const WEEKDAY_Y: i32 = 108;
/// First grid row top.
pub const GRID_Y0: u32 = 120;
/// Grid cell width (7 cells span the content width exactly).
pub const CELL_W: u32 = 176;
/// Grid cell height.
pub const CELL_H: u32 = 64;
/// Grid row count (6 weeks).
pub const GRID_ROWS: usize = 6;
/// Grid column count (7 days).
pub const GRID_COLS: usize = 7;
/// "Events — <date>" label baseline.
pub const EVENTS_LABEL_Y: i32 = 540;
/// First event row top.
pub const EVENTS_Y0: u32 = 552;
/// Event row height.
pub const EVENT_ROW_H: u32 = 24;
/// Event rows per frame.
pub const VISIBLE_EVENTS: usize = 4;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// Weekday names, Sun first (matches `weekday_of`, Sun = 0).
pub const WEEKDAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

/// Month names, 1-based index (`MONTHS[m - 1]`).
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// One calendar event. `time` is `HH:MM` when set, `None` for an
/// all-day event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub date: (i64, u32, u32),
    pub title: String,
    pub time: Option<String>,
}

impl Event {
    pub fn new(date: (i64, u32, u32), title: &str, time: Option<&str>) -> Event {
        Event {
            date,
            title: title.to_string(),
            time: time.map(|t| t.to_string()),
        }
    }

    /// "2026-12-01".
    pub fn date_string(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.date.0, self.date.1, self.date.2)
    }
}

/// Escape one text field, the `dracnotify` rules: backslash,
/// tab, newline, carriage return.
pub fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescape one text field. A trailing lone backslash or an
/// unknown escape is an error — the line is malformed, not
/// silently fixed.
pub fn unescape_field(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => return Err(format!("bad escape \\{other} in field")),
            None => return Err("trailing backslash in field".to_string()),
        }
    }
    Ok(out)
}

/// Parse a `YYYY-MM-DD` date, validating month and day against
/// the leap rule. Returns `None` for anything malformed.
pub fn parse_date(s: &str) -> Option<(i64, u32, u32)> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;
    if !(1..=12).contains(&m) {
        return None;
    }
    if d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// Validate a `HH:MM` time. Empty means all-day (handled by the
/// caller); anything else must be two digits, a colon, two
/// digits, in range.
pub fn parse_time(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 || parts[0].len() != 2 || parts[1].len() != 2 {
        return None;
    }
    let h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(s.to_string())
}

fn format_event(e: &Event) -> String {
    format!(
        "{}\t{}\t{}",
        e.date_string(),
        escape_field(&e.title),
        e.time.as_deref().unwrap_or("")
    )
}

fn parse_event_line(line: &str) -> Result<Event, String> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 3 {
        return Err(format!(
            "expected 3 tab-separated fields, got {}",
            parts.len()
        ));
    }
    let date = parse_date(parts[0]).ok_or_else(|| format!("bad date '{}'", parts[0]))?;
    let title = unescape_field(parts[1])?;
    let time = if parts[2].is_empty() {
        None
    } else {
        Some(parse_time(parts[2]).ok_or_else(|| format!("bad time '{}'", parts[2]))?)
    };
    Ok(Event { date, title, time })
}

/// Load the event store: one event per line, `date\ttitle\ttime`
/// (empty time = all-day). A malformed line is skipped and
/// counted, never fatal. An unreadable file is an empty store
/// (a fresh calendar), not an error.
pub fn load_events(path: &Path) -> (Vec<Event>, usize) {
    let Ok(text) = fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let mut events = Vec::new();
    let mut skipped = 0;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        match parse_event_line(line) {
            Ok(e) => events.push(e),
            Err(_) => skipped += 1,
        }
    }
    (events, skipped)
}

/// Save the event store atomically: write a temp file in the
/// same directory, then rename over the store.
pub fn save_events(path: &Path, events: &[Event]) -> Result<(), String> {
    let mut text = String::new();
    for e in events {
        text.push_str(&format_event(e));
        text.push('\n');
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path)
        .map_err(|e| format!("cannot rename {} to {}: {e}", tmp.display(), path.display()))
}

/// Append one event to the store: load, push, save. A real
/// write — the GUI Add key is only a stub because it has no
/// text-entry flow yet.
pub fn add_event(path: &Path, event: Event) -> Result<(), String> {
    let (mut events, _) = load_events(path);
    events.push(event);
    save_events(path, events.as_slice())
}

/// Days in a month, with the leap rule (divisible by 4, not by
/// 100 unless by 400). Month outside 1..=12 yields 0.
pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Weekday of a date, Sun = 0. 1970-01-01 was a Thursday, so the
/// epoch day count is offset by 4.
pub fn weekday_of(y: i64, m: u32, d: u32) -> u32 {
    (days_from_civil(y, m, d) + 4).rem_euclid(7) as u32
}

/// Civil date from an epoch day count — the inverse of
/// `dractime::days_from_civil` (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

/// Today in UTC (the clock is UTC-only until the tzdata work in
/// M5 step 1b lands; the calendar follows the same rule).
pub fn today_utc() -> (i64, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    civil_from_days(secs.div_euclid(86_400))
}

/// The 6×7 month grid: 42 cells, each the day number or `None`
/// outside the month. Cell 0 is Sunday of the first week.
pub fn month_grid(y: i64, m: u32) -> [Option<u32>; 42] {
    let mut grid = [None; 42];
    let first = weekday_of(y, m, 1) as usize;
    let days = days_in_month(y, m) as usize;
    for i in 0..days {
        grid[first + i] = Some((i + 1) as u32);
    }
    grid
}

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalKey {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Today,
    Add,
}

pub struct CalendarViewer {
    pub year: i64,
    pub month: u32,
    pub selected: (i64, u32, u32),
    pub today: (i64, u32, u32),
    pub events: Vec<Event>,
    pub skipped: usize,
    pub status: String,
    pub load_error: Option<String>,
    pub theme: Theme,
    /// Remembered for the Add key's status (the store itself is
    /// only written by `add_event`, never by the key).
    pub store_path: Option<PathBuf>,
}

impl CalendarViewer {
    /// Show `year`/`month`, selection on the 1st, today from the
    /// UTC clock.
    pub fn new(theme: Theme, year: i64, month: u32) -> CalendarViewer {
        CalendarViewer {
            year,
            month,
            selected: (year, month, 1),
            today: today_utc(),
            events: Vec::new(),
            skipped: 0,
            status: String::new(),
            load_error: None,
            theme,
            store_path: None,
        }
    }

    /// Pin "today" (the selftest + tests use the fixed fixture
    /// month instead of the real clock).
    pub fn set_today(&mut self, date: (i64, u32, u32)) {
        self.today = date;
    }

    /// Load the event store at `path`. A missing file is an
    /// empty calendar; malformed lines are counted in `skipped`.
    pub fn load(&mut self, path: &Path) {
        self.store_path = Some(path.to_path_buf());
        let (events, skipped) = load_events(path);
        self.events = events;
        self.skipped = skipped;
        self.load_error = None;
        self.status = if skipped == 0 {
            format!("{} events", self.events.len())
        } else {
            format!(
                "{} events · {} malformed lines skipped",
                self.events.len(),
                skipped
            )
        };
    }

    /// Events on one date, in store order.
    pub fn events_on(&self, date: (i64, u32, u32)) -> Vec<&Event> {
        self.events.iter().filter(|e| e.date == date).collect()
    }

    pub fn has_event(&self, date: (i64, u32, u32)) -> bool {
        self.events.iter().any(|e| e.date == date)
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// "December 2026".
    pub fn month_header(&self) -> String {
        format!("{} {}", MONTHS[(self.month - 1) as usize], self.year)
    }

    /// "15 December 2026".
    pub fn selected_date_string(&self) -> String {
        format!(
            "{} {} {}",
            self.selected.2,
            MONTHS[(self.selected.1 - 1) as usize],
            self.selected.0
        )
    }

    fn move_days(&mut self, delta: i64) {
        let days = days_from_civil(self.selected.0, self.selected.1, self.selected.2) + delta;
        let (y, m, d) = civil_from_days(days);
        self.selected = (y, m, d);
        self.year = y;
        self.month = m;
    }

    fn move_month(&mut self, delta: i64) {
        let total = (self.year * 12 + (self.month as i64 - 1)) + delta;
        let y = total.div_euclid(12);
        let m = (total.rem_euclid(12) + 1) as u32;
        let d = self.selected.2.min(days_in_month(y, m));
        self.selected = (y, m, d);
        self.year = y;
        self.month = m;
    }

    pub fn apply_key(&mut self, key: CalKey) {
        match key {
            CalKey::Left => self.move_days(-1),
            CalKey::Right => self.move_days(1),
            CalKey::Up => self.move_days(-7),
            CalKey::Down => self.move_days(7),
            CalKey::PageUp => self.move_month(-1),
            CalKey::PageDown => self.move_month(1),
            CalKey::Home => {
                self.selected.2 = 1;
            }
            CalKey::End => {
                self.selected.2 = days_in_month(self.selected.0, self.selected.1);
            }
            CalKey::Today => {
                self.selected = self.today;
                self.year = self.today.0;
                self.month = self.today.1;
            }
            // The labelled stub (design §9): adding an event
            // needs a text-entry flow, so the key reports
            // honestly and writes nothing. The model
            // `add_event` is real and unit-tested.
            CalKey::Add => {
                self.status = "Add event: not yet implemented — needs the text-entry flow (add_event writes the store; the key only reports)".to_string();
            }
        }
    }

    /// "`N` events", or the load error.
    pub fn info_line(&self) -> String {
        if let Some(e) = &self.load_error {
            return e.clone();
        }
        format!("{} events", self.events.len())
    }

    pub fn footer_line(&self) -> String {
        "←→ day · ↑↓ week · PgUp/PgDn month · Home/End month ends · t today · a add event · Esc close · add: needs the text-entry flow".to_string()
    }

    /// Exactly the strings the render draws (title, month
    /// header, weekday header, grid days, selected day's
    /// events, status, footer).
    pub fn visible_text(&self) -> Vec<String> {
        let mut out = vec!["Calendar".to_string(), self.month_header()];
        out.extend(WEEKDAYS.iter().map(|w| w.to_string()));
        for cell in month_grid(self.year, self.month) {
            if let Some(d) = cell {
                out.push(d.to_string());
            }
        }
        out.push(format!("Events — {}", self.selected_date_string()));
        let selected_events = self.events_on(self.selected);
        if selected_events.is_empty() {
            out.push("No events on this day".to_string());
        } else {
            for e in selected_events {
                match &e.time {
                    Some(t) => out.push(format!("{t} {}", e.title)),
                    None => out.push(format!("all-day {}", e.title)),
                }
            }
        }
        if !self.status.is_empty() {
            out.push(self.status.clone());
        }
        out.push(self.footer_line());
        out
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

pub fn render(viewer: &CalendarViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(
    viewer: &CalendarViewer,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let p = &viewer.theme.palette;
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
        "Calendar",
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Month/year header, left; event count, right-aligned.
    draw_text(
        &mut frame,
        font,
        &viewer.month_header(),
        24.0,
        CONTENT_X as i32,
        MONTH_Y,
        text,
    );
    let info = viewer.info_line();
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (width - CONTENT_X) as i32),
        MONTH_Y,
        if viewer.load_error.is_some() {
            accent
        } else {
            muted
        },
    );

    // Weekday header, one label per grid column.
    for col in 0..GRID_COLS {
        let x = CONTENT_X + col as u32 * CELL_W + 8;
        draw_text(
            &mut frame,
            font,
            WEEKDAYS[col],
            18.0,
            x as i32,
            WEEKDAY_Y,
            muted,
        );
    }

    // The 6×7 grid.
    let grid = month_grid(viewer.year, viewer.month);
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let idx = row * GRID_COLS + col;
            let Some(day) = grid[idx] else {
                continue;
            };
            let date = (viewer.year, viewer.month, day);
            let x0 = CONTENT_X + col as u32 * CELL_W;
            let y0 = GRID_Y0 + row as u32 * CELL_H;
            let is_selected = date == viewer.selected;
            let is_today = date == viewer.today;
            if is_selected {
                fill_rect(&mut frame, x0, y0, x0 + CELL_W, y0 + CELL_H, field);
                // Accent tick at the left edge of the selected cell.
                fill_rect(&mut frame, x0, y0, x0 + 4, y0 + CELL_H, accent);
            }
            let number_colour = if is_selected || is_today {
                accent
            } else {
                text
            };
            draw_text(
                &mut frame,
                font,
                &day.to_string(),
                20.0,
                (x0 + 8) as i32,
                (y0 + 28) as i32,
                number_colour,
            );
            if viewer.has_event(date) {
                // Accent marker under the day number.
                fill_rect(&mut frame, x0 + 8, y0 + 40, x0 + 36, y0 + 44, accent);
            }
        }
    }

    // The selected day's events, below the grid.
    draw_text(
        &mut frame,
        font,
        &format!("Events — {}", viewer.selected_date_string()),
        18.0,
        CONTENT_X as i32,
        EVENTS_LABEL_Y,
        muted,
    );
    let selected_events = viewer.events_on(viewer.selected);
    if selected_events.is_empty() {
        draw_text(
            &mut frame,
            font,
            "No events on this day",
            18.0,
            CONTENT_X as i32,
            (EVENTS_Y0 + 19) as i32,
            muted,
        );
    } else {
        for (i, e) in selected_events.iter().take(VISIBLE_EVENTS).enumerate() {
            let line = match &e.time {
                Some(t) => format!("{t}  {}", e.title),
                None => format!("all-day  {}", e.title),
            };
            let shown = truncate_end(font, &line, 18.0, (width - 2 * CONTENT_X) as f32);
            draw_text(
                &mut frame,
                font,
                &shown,
                18.0,
                CONTENT_X as i32,
                (EVENTS_Y0 + i as u32 * EVENT_ROW_H + 19) as i32,
                text,
            );
        }
    }

    // Status line (last action) above the footer.
    if !viewer.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &viewer.status,
            16.0,
            CONTENT_X as i32,
            FOOTER_Y - 16,
            muted,
        );
    }

    // Fixed-position footer.
    draw_text(
        &mut frame,
        font,
        &viewer.footer_line(),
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

    fn tempfile_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "draccal-gui-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn fixture_store() -> PathBuf {
        let path = tempfile_path("events.tsv");
        fs::write(
            &path,
            "2026-12-01\tTeam standup\t09:30\n\
             2026-12-15\tRelease day\t\n\
             2026-12-15\tDentist\t14:00\n\
             not-a-date\tBroken line\t10:00\n\
             2026-12-32\tBad day\t\n",
        )
        .unwrap();
        path
    }

    #[test]
    fn days_in_month_february_leap_and_common() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2025, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2026, 12), 31);
        assert_eq!(days_in_month(2026, 4), 30);
        assert_eq!(days_in_month(2026, 13), 0);
    }

    #[test]
    fn weekday_of_known_dates() {
        // 2026-12-01 is a Tuesday (verified with `date -d`).
        assert_eq!(weekday_of(2026, 12, 1), 2);
        // 1970-01-01 was a Thursday.
        assert_eq!(weekday_of(1970, 1, 1), 4);
        assert_eq!(weekday_of(2026, 12, 25), 5);
        assert_eq!(weekday_of(2024, 2, 29), 4);
    }

    #[test]
    fn civil_from_days_round_trips_days_from_civil() {
        for (y, m, d) in [
            (1970, 1, 1),
            (2026, 12, 1),
            (2024, 2, 29),
            (2000, 2, 29),
            (1900, 3, 1),
            (1969, 12, 31),
            (2038, 1, 19),
        ] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d), "{y}-{m}-{d}");
        }
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn month_grid_shape_december_2026() {
        let grid = month_grid(2026, 12);
        assert_eq!(grid.len(), 42);
        // 2026-12-01 is a Tuesday: cells 0-1 empty, cell 2 is day 1.
        assert_eq!(grid[0], None);
        assert_eq!(grid[1], None);
        assert_eq!(grid[2], Some(1));
        assert_eq!(grid[32], Some(31));
        assert_eq!(grid[33], None);
        assert_eq!(grid.iter().filter(|c| c.is_some()).count(), 31);
    }

    #[test]
    fn month_grid_february_2024_leap() {
        let grid = month_grid(2024, 2);
        // 2024-02-01 was a Thursday (weekday 4).
        assert_eq!(grid[4], Some(1));
        assert_eq!(grid[32], Some(29));
        assert_eq!(grid.iter().filter(|c| c.is_some()).count(), 29);
    }

    #[test]
    fn load_events_reads_events_and_counts_malformed() {
        let path = fixture_store();
        let (events, skipped) = load_events(&path);
        assert_eq!(events.len(), 3);
        assert_eq!(skipped, 2);
        assert_eq!(events[0].date, (2026, 12, 1));
        assert_eq!(events[0].title, "Team standup");
        assert_eq!(events[0].time.as_deref(), Some("09:30"));
        assert_eq!(events[1].date, (2026, 12, 15));
        assert_eq!(events[1].time, None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_events_missing_file_is_empty() {
        let (events, skipped) = load_events(Path::new("/nonexistent-draccal-gui-events.tsv"));
        assert!(events.is_empty());
        assert_eq!(skipped, 0);
    }

    #[test]
    fn escaping_round_trips_tab_newline_and_backslash() {
        let path = tempfile_path("escape.tsv");
        let event = Event::new(
            (2026, 12, 3),
            "Title\twith tab\nand newline \\ backslash",
            Some("08:00"),
        );
        save_events(&path, &[event.clone()]).unwrap();
        let (events, skipped) = load_events(&path);
        assert_eq!(skipped, 0);
        assert_eq!(events, vec![event]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn add_event_round_trips_through_the_file() {
        let path = tempfile_path("add.tsv");
        add_event(&path, Event::new((2026, 12, 5), "First", None)).unwrap();
        add_event(&path, Event::new((2026, 12, 6), "Second", Some("12:30"))).unwrap();
        let (events, skipped) = load_events(&path);
        assert_eq!(skipped, 0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "First");
        assert_eq!(events[1].time.as_deref(), Some("12:30"));
        // The store is a plain text file with the tab format.
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("2026-12-05\tFirst\t\n"));
        assert!(text.contains("2026-12-06\tSecond\t12:30\n"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn keys_move_and_clamp_with_month_rollover() {
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.set_today((2026, 12, 1));
        assert_eq!(v.selected, (2026, 12, 1));
        v.apply_key(CalKey::Right);
        assert_eq!(v.selected, (2026, 12, 2));
        v.apply_key(CalKey::Down);
        assert_eq!(v.selected, (2026, 12, 9));
        v.apply_key(CalKey::Up);
        assert_eq!(v.selected, (2026, 12, 2));
        v.apply_key(CalKey::Left);
        assert_eq!(v.selected, (2026, 12, 1));
        // Left past the 1st rolls into November.
        v.apply_key(CalKey::Left);
        assert_eq!(v.selected, (2026, 11, 30));
        assert_eq!((v.year, v.month), (2026, 11));
        // Right past the last day rolls into the next month.
        v.apply_key(CalKey::End);
        assert_eq!(v.selected, (2026, 11, 30));
        v.apply_key(CalKey::Right);
        assert_eq!(v.selected, (2026, 12, 1));
        assert_eq!((v.year, v.month), (2026, 12));
        v.apply_key(CalKey::Home);
        assert_eq!(v.selected, (2026, 12, 1));
        v.apply_key(CalKey::End);
        assert_eq!(v.selected, (2026, 12, 31));
        v.apply_key(CalKey::Right);
        assert_eq!(v.selected, (2027, 1, 1));
    }

    #[test]
    fn page_keys_change_month_and_clamp_the_day() {
        let mut v = CalendarViewer::new(theme(), 2026, 1);
        v.set_today((2026, 1, 31));
        v.apply_key(CalKey::Today);
        assert_eq!(v.selected, (2026, 1, 31));
        v.apply_key(CalKey::PageDown);
        // February has 28 days in 2026: the 31st clamps.
        assert_eq!(v.selected, (2026, 2, 28));
        v.apply_key(CalKey::PageUp);
        assert_eq!(v.selected, (2026, 1, 28));
        v.apply_key(CalKey::PageUp);
        assert_eq!(v.selected, (2025, 12, 28));
    }

    #[test]
    fn today_key_jumps_to_today() {
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.set_today((2026, 12, 15));
        v.apply_key(CalKey::End);
        assert_eq!(v.selected, (2026, 12, 31));
        v.apply_key(CalKey::Today);
        assert_eq!(v.selected, (2026, 12, 15));
        assert_eq!((v.year, v.month), (2026, 12));
    }

    #[test]
    fn add_stub_names_the_text_entry_flow_and_writes_nothing() {
        let path = fixture_store();
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.load(&path);
        let before = fs::read_to_string(&path).unwrap();
        v.apply_key(CalKey::Add);
        assert!(v.status.contains("text-entry flow"));
        assert!(v.status.contains("not yet implemented"));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert_eq!(v.event_count(), 3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn viewer_load_counts_malformed_lines_in_status() {
        let path = fixture_store();
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.load(&path);
        assert_eq!(v.event_count(), 3);
        assert_eq!(v.skipped, 2);
        assert!(v.status.contains("3 events"));
        assert!(v.status.contains("2 malformed"));
        assert_eq!(v.events_on((2026, 12, 15)).len(), 2);
        assert!(v.has_event((2026, 12, 1)));
        assert!(!v.has_event((2026, 12, 2)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn render_draws_grid_event_markers_and_event_rows() {
        let font = test_font();
        let path = fixture_store();
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.set_today((2026, 12, 1));
        v.load(&path);
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        // Ember bar.
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        // Title + month header.
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 400, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 56, 400, 80) > 0);
        // Weekday header.
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 1256, 116) > 0);
        // Grid cells drawn (day numbers in the first two rows).
        assert!(frame.count_not_in(bg, CONTENT_X, GRID_Y0, 1256, GRID_Y0 + 2 * CELL_H) > 0);
        // Selected cell (Dec 1, col 2 row 0) is field-filled.
        let cell_x0 = CONTENT_X + 2 * CELL_W;
        assert!(frame.count_in(field, cell_x0, GRID_Y0, cell_x0 + CELL_W, GRID_Y0 + CELL_H) > 1000);
        // Event marker under the Dec 1 number (accent, y 160..164).
        assert!(
            frame.count_in(
                accent,
                cell_x0 + 8,
                GRID_Y0 + 40,
                cell_x0 + 36,
                GRID_Y0 + 44
            ) > 0
        );
        // Event rows below the grid (Dec 1 has "Team standup").
        assert!(frame.count_not_in(bg, CONTENT_X, EVENTS_Y0, 1256, EVENTS_Y0 + EVENT_ROW_H) > 0);
        // Footer.
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn render_event_rows_show_the_selected_day() {
        let font = test_font();
        let path = fixture_store();
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.set_today((2026, 12, 1));
        v.load(&path);
        // Move the selection to Dec 15 (two events: all-day + timed).
        for _ in 0..14 {
            v.apply_key(CalKey::Right);
        }
        assert_eq!(v.selected, (2026, 12, 15));
        let visible = v.visible_text().join("\n");
        assert!(visible.contains("December 2026"));
        assert!(visible.contains("all-day Release day"));
        assert!(visible.contains("14:00 Dentist"));
        assert!(!visible.contains("Team standup"));
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, EVENTS_Y0, 1256, EVENTS_Y0 + 2 * EVENT_ROW_H) > 0
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn render_empty_day_says_no_events() {
        let font = test_font();
        let path = fixture_store();
        let mut v = CalendarViewer::new(theme(), 2026, 12);
        v.set_today((2026, 12, 1));
        v.load(&path);
        v.apply_key(CalKey::Right); // Dec 2, no events.
        assert!(v
            .visible_text()
            .join("\n")
            .contains("No events on this day"));
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        assert!(frame.count_not_in(bg, CONTENT_X, EVENTS_Y0, 1256, EVENTS_Y0 + EVENT_ROW_H) > 0);
        let _ = fs::remove_file(&path);
    }
}
