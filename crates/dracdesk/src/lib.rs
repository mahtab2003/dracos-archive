//! `dracdesk` — the dracOS desktop shell, skeleton (Phase 12 M1).
//!
//! Offscreen render first (the greeter/lock/settings pattern): the top
//! panel + launcher window are drawn into an owned CPU buffer with
//! fontdue + DejaVu Sans and dumped as PNGs, so the screenshot gate
//! has shell images before any live Wayland work.
//!
//! Panel (top, below the 8 px ember bar): launcher button, 4 workspace
//! pills, UTC clock, tray, quick-settings button. Launcher window:
//! search field + app grid. The app list comes from `.desktop` files
//! in `/usr/share/dracos/applications` (freedesktop `Name=`/`Exec=`/
//! `Icon=` subset, parsed by hand); invalid files are listed as
//! skipped, never silently dropped. Icons are letter tiles — no icon
//! theme exists yet (Phase 13 debt), and a drawn glyph is honest where
//! a fake icon file would be placeholder art.
//!
//! NOT in this milestone: a live layer-shell client, launching apps
//! (clicking a tile does nothing yet — there is no input path), or
//! applying changes. Read-only by construction.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Top panel height, directly below the bar.
pub const PANEL_H: u32 = 40;
/// Panel top edge.
pub const PANEL_Y: u32 = BAR_H;
/// Number of workspaces.
pub const WORKSPACES: usize = 4;
/// Launcher window geometry (centred 640x440).
pub const LAUNCHER_X: u32 = 320;
pub const LAUNCHER_Y: u32 = 140;
pub const LAUNCHER_W: u32 = 640;
pub const LAUNCHER_H: u32 = 440;
/// Search field geometry inside the launcher window.
pub const SEARCH_X: u32 = 340;
pub const SEARCH_Y: u32 = 160;
pub const SEARCH_W: u32 = 600;
pub const SEARCH_H: u32 = 36;
/// App grid: tiles start here, 4 columns.
pub const GRID_X: u32 = 340;
pub const GRID_Y: u32 = 220;
pub const TILE_W: u32 = 120;
pub const TILE_H: u32 = 96;
pub const TILE_ICON: u32 = 64;
pub const GRID_COLS: usize = 4;
pub const GRID_DX: u32 = 140;
pub const GRID_DY: u32 = 116;

/// Default applications directory (freedesktop `.desktop` files).
pub fn default_apps_dir() -> PathBuf {
    PathBuf::from("/usr/share/dracos/applications")
}

/// Default font path (DejaVu Sans, same as greeter/lock/settings).
pub fn default_font_path() -> PathBuf {
    PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
}

/// One application, from one `.desktop` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub source: PathBuf,
}

/// `.desktop` files found in an applications directory. Invalid files
/// are never silently dropped: they are listed in `skipped` with the
/// reason.
#[derive(Debug, Clone)]
pub struct AppList {
    pub dir: PathBuf,
    /// Set when the directory itself could not be read.
    pub dir_error: Option<String>,
    pub apps: Vec<AppEntry>,
    /// (file name, reason) for files that are not usable apps.
    pub skipped: Vec<(String, String)>,
}

/// Parse one `.desktop` file's contents. A file needs non-empty
/// `Name=` and `Exec=` to be an app; `Icon=` is optional. The parser
/// is a line scan — no `[Desktop Entry]` section requirement.
pub fn parse_desktop(content: &str, source: &Path) -> Result<AppEntry, String> {
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut icon: Option<String> = None;
    for line in content.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Name=") {
            name = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Exec=") {
            exec = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Icon=") {
            icon = Some(v.trim().to_string());
        }
    }
    let name = name.filter(|n| !n.is_empty());
    let exec = exec.filter(|e| !e.is_empty());
    match (name, exec) {
        (Some(name), Some(exec)) => Ok(AppEntry {
            name,
            exec,
            icon,
            source: source.to_path_buf(),
        }),
        (None, _) => Err("missing Name=".to_string()),
        (_, None) => Err("missing Exec=".to_string()),
    }
}

/// Read every `*.desktop` file in `dir`, sorted by file name.
/// A missing/unreadable directory yields an empty list with
/// `dir_error` set — the launcher shows that, not a crash.
pub fn list_apps(dir: &Path) -> AppList {
    let mut list = AppList {
        dir: dir.to_path_buf(),
        dir_error: None,
        apps: Vec::new(),
        skipped: Vec::new(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            list.dir_error = Some(format!("cannot read {}: {e}", dir.display()));
            return list;
        }
    };
    let mut names: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
        .collect();
    names.sort();
    for path in names {
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                list.skipped.push((fname, format!("cannot read: {e}")));
                continue;
            }
        };
        match parse_desktop(&content, &path) {
            Ok(app) => list.apps.push(app),
            Err(e) => list.skipped.push((fname, e)),
        }
    }
    list
}

/// Civil date/time from seconds since the Unix epoch (Howard Hinnant's
/// algorithm). Returns (year, month, day, hour, minute, second), UTC.
pub fn civil_from_epoch(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (secs_of_day / 3600) as u32,
        ((secs_of_day % 3600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// Current UTC clock as `"HH:MM"`. UTC is the honest basis: no
/// timezone database exists in the guest yet (Phase 9 debt), so the
/// panel shows UTC until local-time support lands.
pub fn clock_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (_, _, _, h, m, _) = civil_from_epoch(secs);
    format!("{h:02}:{m:02}")
}

/// Everything the shell shows, gathered once.
#[derive(Debug, Clone)]
pub struct DeskState {
    /// The theme the shell itself is drawn with (dark default).
    pub theme: Theme,
    /// Active workspace, 0-based, always < WORKSPACES.
    pub active_workspace: usize,
    /// Whether the launcher window is open.
    pub launcher_open: bool,
    /// Current launcher search query (substring filter on app name).
    pub search_query: String,
    pub apps: AppList,
    /// Clock text as drawn (UTC `HH:MM`).
    pub clock: String,
}

impl DeskState {
    /// Gather live data: apps from `apps_dir`, clock now.
    pub fn gather(apps_dir: &Path) -> Self {
        DeskState {
            theme: Theme::dark_default(),
            active_workspace: 0,
            launcher_open: false,
            search_query: String::new(),
            apps: list_apps(apps_dir),
            clock: clock_utc_now(),
        }
    }

    /// Fixture state for tests / screenshots with canned data.
    pub fn fixture() -> Self {
        DeskState {
            theme: Theme::dark_default(),
            active_workspace: 0,
            launcher_open: false,
            search_query: String::new(),
            apps: AppList {
                dir: PathBuf::from("/usr/share/dracos/applications"),
                dir_error: None,
                apps: fixture_apps(),
                skipped: vec![("broken.desktop".to_string(), "missing Exec=".to_string())],
            },
            clock: "12:00".to_string(),
        }
    }

    /// Switch workspace. Out-of-range indices are rejected, never
    /// wrapped — a bad index is a bug, not a rotation.
    pub fn switch_workspace(&mut self, index: usize) -> Result<(), String> {
        if index >= WORKSPACES {
            return Err(format!(
                "workspace {index} out of range (0..{})",
                WORKSPACES
            ));
        }
        self.active_workspace = index;
        Ok(())
    }

    /// Apps matching the current search query (case-insensitive
    /// substring on the name). An empty query matches everything.
    pub fn filtered_apps(&self) -> Vec<&AppEntry> {
        let q = self.search_query.to_lowercase();
        self.apps
            .apps
            .iter()
            .filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q))
            .collect()
    }

    /// The app Return would launch: the first match of the current
    /// filter, or `None` when nothing matches. Launching never picks
    /// a hidden app — the user sees exactly this list.
    pub fn launch_selected(&self) -> Option<AppEntry> {
        if !self.launcher_open {
            return None;
        }
        self.filtered_apps().into_iter().next().cloned()
    }

    /// Y of a workspace pill's top edge (pills are 28 px, first at
    /// x=120).
    pub fn workspace_pill_x(index: usize) -> u32 {
        120 + index as u32 * 52
    }
}

/// One keyboard action the shell understands (the live client maps
/// xkb keysyms onto these; the mapping itself stays out of the lib so
/// the state machine is unit-testable without Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeskKey {
    /// Printable character (goes to the search field when open).
    Char(char),
    Backspace,
    Escape,
    Return,
    /// Workspace number key (0-based workspace index; the live
    /// client converts the pressed digit).
    Workspace(usize),
}

impl DeskState {
    /// Apply one keyboard action. Returns the app to launch on
    /// Return (the first filtered app), or `None`.
    ///
    /// When the launcher is open, characters edit the search query,
    /// Backspace deletes, Escape closes it (and clears the query —
    /// reopening starts fresh), Return launches. When it is closed,
    /// only Workspace keys do anything (digits switch workspace);
    /// typing with no launcher open is dropped, never queued.
    pub fn apply_key(&mut self, key: DeskKey) -> Option<AppEntry> {
        if self.launcher_open {
            match key {
                DeskKey::Char(c) => {
                    self.search_query.push(c);
                    None
                }
                DeskKey::Backspace => {
                    self.search_query.pop();
                    None
                }
                DeskKey::Escape => {
                    self.launcher_open = false;
                    self.search_query.clear();
                    None
                }
                DeskKey::Return => self.launch_selected(),
                DeskKey::Workspace(_) => None,
            }
        } else {
            match key {
                DeskKey::Workspace(n) => {
                    let _ = self.switch_workspace(n);
                    None
                }
                _ => None,
            }
        }
    }
}

/// Split a `.desktop` `Exec=` value into (program, args): whitespace
/// split, freedesktop field codes (`%f` `%F` `%u` `%U` `%d` `%D` `%n`
/// `%N` `%i` `%c` `%k` `%v` `%m`) dropped — this shell passes no file
/// or URL arguments, so a field code is never a real argument. No
/// quoting or shell evaluation: an Exec line is a program plus plain
/// words, never a command line.
pub fn split_exec(exec: &str) -> (String, Vec<String>) {
    const FIELD_CODES: [&str; 13] = [
        "%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m",
    ];
    let mut words = exec.split_whitespace().filter(|w| !FIELD_CODES.contains(w));
    let program = words.next().unwrap_or_default().to_string();
    let args: Vec<String> = words.map(|w| w.to_string()).collect();
    (program, args)
}

/// Launch an app: fork + exec its `Exec=` value, detached (no wait),
/// stdio to /dev/null — a launched GUI app must not inherit the
/// shell's stdio or hold its pipes open. Fails when the program
/// cannot be spawned; the caller reports the failure and stays open.
pub fn launch_app(app: &AppEntry) -> Result<std::process::Child, String> {
    let (program, args) = split_exec(&app.exec);
    if program.is_empty() {
        return Err(format!("app {} has an empty Exec=", app.name));
    }
    std::process::Command::new(&program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot launch {} ({program}): {e}", app.name))
}

/// The five first-party apps the shell lists in fixtures. These are
/// the Phase 11/12 GUI apps by name; `dracfm-gui`, `dracterm` and
/// `dracstore-gui` do not exist as binaries yet (M3–M5), so the
/// fixture is a list of names, not a claim that they are installed.
pub fn fixture_apps() -> Vec<AppEntry> {
    let dir = PathBuf::from("/usr/share/dracos/applications");
    vec![
        AppEntry {
            name: "Settings".to_string(),
            exec: "dracsettings-gui".to_string(),
            icon: None,
            source: dir.join("settings.desktop"),
        },
        AppEntry {
            name: "Files".to_string(),
            exec: "dracfm-gui".to_string(),
            icon: None,
            source: dir.join("files.desktop"),
        },
        AppEntry {
            name: "Terminal".to_string(),
            exec: "dracterm".to_string(),
            icon: None,
            source: dir.join("terminal.desktop"),
        },
        AppEntry {
            name: "Software Centre".to_string(),
            exec: "dracstore-gui".to_string(),
            icon: None,
            source: dir.join("store.desktop"),
        },
        AppEntry {
            name: "Text Editor".to_string(),
            exec: "dracedit".to_string(),
            icon: None,
            source: dir.join("editor.desktop"),
        },
    ]
}

/// Write the five fixture apps + two invalid files into `dir` (used
/// by the selftest when no real applications directory exists).
/// Returns the number of files written.
pub fn write_fixture_apps(dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut n = 0;
    for app in fixture_apps() {
        let fname = app
            .source
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = format!("[Desktop Entry]\nName={}\nExec={}\n", app.name, app.exec);
        fs::write(dir.join(fname), content)
            .map_err(|e| format!("cannot write fixture app: {e}"))?;
        n += 1;
    }
    fs::write(dir.join("broken.desktop"), "[Desktop Entry]\nName=Broken\n")
        .map_err(|e| format!("cannot write fixture app: {e}"))?;
    n += 1;
    fs::write(dir.join("empty.desktop"), "")
        .map_err(|e| format!("cannot write fixture app: {e}"))?;
    n += 1;
    Ok(n)
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/settings
/// frames.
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

    /// Count pixels NOT equal to `colour` inside the given rectangle
    /// (antialiased text has few exact-colour pixels for thin glyphs,
    /// so "something was drawn here" is the robust check).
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

/// Pixel width of `text` at `px` (sum of advance widths).
pub fn text_width(font: &fontdue::Font, text: &str, px: f32) -> i32 {
    text.chars()
        .map(|c| font.rasterize(c, px).0.advance_width as i32)
        .sum()
}

fn fill_rect(frame: &mut Frame, x0: u32, y0: u32, x1: u32, y1: u32, colour: u32) {
    for y in y0..y1.min(frame.height) {
        for x in x0..x1.min(frame.width) {
            frame.pixels[(y * frame.width + x) as usize] = colour;
        }
    }
}

/// Draw the top panel (launcher button, workspace pills, clock, tray,
/// quick-settings button) onto `frame`.
fn draw_panel(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let selected = p.selected.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    fill_rect(frame, 0, PANEL_Y, frame.width, PANEL_Y + PANEL_H, surface);

    // Launcher button: "dracOS" + ember dot.
    draw_text(frame, font, "dracOS", 18.0, 16, (PANEL_Y + 27) as i32, text);
    fill_rect(frame, 96, PANEL_Y + 16, 104, PANEL_Y + 24, accent);

    // Workspace pills 1-4; the active one is filled + ember underline.
    for i in 0..WORKSPACES {
        let x = DeskState::workspace_pill_x(i);
        let label = format!("{}", i + 1);
        if i == state.active_workspace {
            fill_rect(frame, x, PANEL_Y + 6, x + 44, PANEL_Y + 34, selected);
            fill_rect(frame, x, PANEL_Y + 31, x + 44, PANEL_Y + 34, accent);
            draw_text(
                frame,
                font,
                &label,
                16.0,
                (x + 17) as i32,
                (PANEL_Y + 25) as i32,
                text,
            );
        } else {
            draw_text(
                frame,
                font,
                &label,
                16.0,
                (x + 17) as i32,
                (PANEL_Y + 25) as i32,
                muted,
            );
        }
    }

    // Clock, centred (UTC).
    let clock_w = text_width(font, &state.clock, 18.0);
    let clock_x = (frame.width as i32 - clock_w) / 2;
    draw_text(
        frame,
        font,
        &state.clock,
        18.0,
        clock_x,
        (PANEL_Y + 27) as i32,
        text,
    );

    // Tray (letter tiles again: no icon theme yet) + quick settings.
    draw_text(frame, font, "NET", 14.0, 1070, (PANEL_Y + 26) as i32, muted);
    draw_text(frame, font, "VOL", 14.0, 1120, (PANEL_Y + 26) as i32, muted);
    fill_rect(frame, 1170, PANEL_Y + 6, 1264, PANEL_Y + 34, selected);
    draw_text(frame, font, "QS", 16.0, 1206, (PANEL_Y + 25) as i32, text);
}

/// Draw the launcher window (search field + app grid) onto `frame`.
fn draw_launcher(frame: &mut Frame, font: &fontdue::Font, state: &DeskState) {
    let p = &state.theme.palette;
    let surface = p.surface.to_argb();
    let field = p.field.to_argb();
    let text = p.text.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    fill_rect(
        frame,
        LAUNCHER_X,
        LAUNCHER_Y,
        LAUNCHER_X + LAUNCHER_W,
        LAUNCHER_Y + LAUNCHER_H,
        surface,
    );

    // Search field.
    fill_rect(
        frame,
        SEARCH_X,
        SEARCH_Y,
        SEARCH_X + SEARCH_W,
        SEARCH_Y + SEARCH_H,
        field,
    );
    if state.search_query.is_empty() {
        draw_text(
            frame,
            font,
            "Search apps...",
            18.0,
            (SEARCH_X + 12) as i32,
            (SEARCH_Y + 25) as i32,
            muted,
        );
    } else {
        draw_text(
            frame,
            font,
            &state.search_query,
            18.0,
            (SEARCH_X + 12) as i32,
            (SEARCH_Y + 25) as i32,
            text,
        );
    }

    // App grid: letter-tile icons + names, filtered by the query.
    let apps = state.filtered_apps();
    for (i, app) in apps.iter().enumerate() {
        let col = (i % GRID_COLS) as u32;
        let row = (i / GRID_COLS) as u32;
        let tx = GRID_X + col * GRID_DX;
        let ty = GRID_Y + row * GRID_DY;
        // Tile: field-colour square with the app's initial letter.
        fill_rect(frame, tx, ty, tx + TILE_ICON, ty + TILE_ICON, field);
        let initial = app.name.chars().next().unwrap_or('?').to_string();
        let iw = text_width(font, &initial, 32.0);
        draw_text(
            frame,
            font,
            &initial,
            32.0,
            tx as i32 + (TILE_ICON as i32 - iw) / 2,
            (ty + 44) as i32,
            accent,
        );
        // Name below the tile, centred on the tile column.
        let nw = text_width(font, &app.name, 14.0);
        let nx = tx as i32 + (TILE_W as i32 - nw) / 2 - 10;
        draw_text(
            frame,
            font,
            &app.name,
            14.0,
            nx,
            (ty + TILE_H - 6) as i32,
            text,
        );
    }

    // Footer: app count, or the honest empty states.
    let footer_y = LAUNCHER_Y + LAUNCHER_H - 24;
    let footer = if let Some(e) = &state.apps.dir_error {
        format!("Applications directory unreadable: {e}")
    } else if state.apps.apps.is_empty() {
        "(no applications found)".to_string()
    } else if apps.is_empty() {
        format!("(no apps match \"{}\")", state.search_query)
    } else if apps.len() == 1 {
        "1 app".to_string()
    } else {
        format!("{} apps", apps.len())
    };
    draw_text(
        frame,
        font,
        &footer,
        14.0,
        (LAUNCHER_X + 20) as i32,
        footer_y as i32,
        muted,
    );
}

/// Render the desktop frame (panel + wallpaper wordmark, no launcher).
pub fn render_desktop(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_desktop_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_desktop_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let muted = p.muted.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    // Ember accent bar (same 8 px as the greeter/lock frames).
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);
    draw_panel(&mut frame, font, state);

    // Wallpaper wordmark, centred, muted.
    let word = "dracOS";
    let ww = text_width(font, word, 64.0);
    draw_text(
        &mut frame,
        font,
        word,
        64.0,
        (width as i32 - ww) / 2,
        (height / 2 + 20) as i32,
        muted,
    );
    frame
}

/// Render the desktop frame with the launcher window open.
pub fn render_launcher(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_launcher_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_launcher_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let mut frame = render_desktop_sized(state, font, width, height);
    draw_launcher(&mut frame, font, state);
    frame
}

/// Render just the top strip (ember bar + panel, no wordmark) at the
/// given size. The live client's panel layer surface is exactly
/// `BAR_H + PANEL_H` tall; rendering the desktop frame there would
/// draw the wordmark over the panel, so the panel gets its own
/// render. The launcher layer surface is fullscreen and uses
/// `render_launcher_sized`.
pub fn render_panel(state: &DeskState, font: &fontdue::Font) -> Frame {
    render_panel_sized(state, font, WIDTH, BAR_H + PANEL_H)
}

pub fn render_panel_sized(
    state: &DeskState,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Frame {
    let p = &state.theme.palette;
    let bg = p.background.to_argb();
    let accent = p.accent.to_argb();

    let mut frame = Frame {
        width,
        height,
        pixels: vec![bg; (width * height) as usize],
    };
    fill_rect(&mut frame, 0, 0, width, BAR_H, accent);
    draw_panel(&mut frame, font, state);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    #[test]
    fn clock_known_epochs() {
        // 1970-01-01 00:00:00 UTC, 12:00:00, 23:59:59, 2023-11-14 22:13:20 UTC.
        assert_eq!(civil_from_epoch(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_epoch(43_200), (1970, 1, 1, 12, 0, 0));
        assert_eq!(civil_from_epoch(86_399), (1970, 1, 1, 23, 59, 59));
        assert_eq!(civil_from_epoch(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }

    #[test]
    fn clock_format_is_hh_mm() {
        let c = clock_utc_now();
        assert_eq!(c.len(), 5);
        assert_eq!(c.as_bytes()[2], b':');
    }

    #[test]
    fn workspace_switch_and_reject() {
        let mut s = DeskState::fixture();
        assert_eq!(s.active_workspace, 0);
        assert!(s.switch_workspace(3).is_ok());
        assert_eq!(s.active_workspace, 3);
        assert!(s.switch_workspace(4).is_err());
        assert!(s.switch_workspace(99).is_err());
        assert_eq!(s.active_workspace, 3);
    }

    #[test]
    fn search_filter_matches() {
        let mut s = DeskState::fixture();
        assert_eq!(s.filtered_apps().len(), 5);
        s.search_query = "set".to_string();
        let names: Vec<&str> = s.filtered_apps().iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Settings"]);
        s.search_query = "T".to_string();
        let names: Vec<&str> = s.filtered_apps().iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"Terminal"));
        assert!(names.contains(&"Text Editor"));
        assert!(names.contains(&"Software Centre"));
        s.search_query = "zzz".to_string();
        assert!(s.filtered_apps().is_empty());
    }

    #[test]
    fn parse_desktop_valid_and_icon() {
        let src = PathBuf::from("/x/settings.desktop");
        let app = parse_desktop(
            "[Desktop Entry]\nName=Settings\nExec=dracsettings-gui\nIcon=settings\n",
            &src,
        )
        .expect("valid desktop file");
        assert_eq!(app.name, "Settings");
        assert_eq!(app.exec, "dracsettings-gui");
        assert_eq!(app.icon.as_deref(), Some("settings"));
    }

    #[test]
    fn parse_desktop_rejects_missing_keys() {
        let src = PathBuf::from("/x/a.desktop");
        assert!(parse_desktop("[Desktop Entry]\nName=Only\n", &src).is_err());
        assert!(parse_desktop("[Desktop Entry]\nExec=only\n", &src).is_err());
        assert!(parse_desktop("", &src).is_err());
        assert!(parse_desktop("Name=  \nExec=x\n", &src).is_err());
    }

    #[test]
    fn list_apps_sorts_and_skips() {
        let dir = std::env::temp_dir().join("dracdesk-test-apps");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.desktop"), "Name=B App\nExec=b\n").unwrap();
        fs::write(dir.join("a.desktop"), "Name=A App\nExec=a\nIcon=a\n").unwrap();
        fs::write(dir.join("bad.desktop"), "Name=No Exec\n").unwrap();
        fs::write(dir.join("notes.txt"), "Name=Not An App\nExec=no\n").unwrap();
        let list = list_apps(&dir);
        assert!(list.dir_error.is_none());
        assert_eq!(list.apps.len(), 2);
        assert_eq!(list.apps[0].name, "A App");
        assert_eq!(list.apps[1].name, "B App");
        assert_eq!(list.skipped.len(), 1);
        assert_eq!(list.skipped[0].0, "bad.desktop");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_apps_missing_dir_is_honest() {
        let list = list_apps(&PathBuf::from("/nonexistent-dracdesk-apps"));
        assert!(list.dir_error.is_some());
        assert!(list.apps.is_empty());
    }

    #[test]
    fn fixture_apps_five_with_one_skipped() {
        let s = DeskState::fixture();
        assert_eq!(s.apps.apps.len(), 5);
        assert_eq!(s.apps.skipped.len(), 1);
    }

    #[test]
    fn desktop_frame_pixels() {
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_desktop(&s, &font);
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        assert_eq!(f.pixel(WIDTH / 2, 28), p.surface.to_argb());
        // Active workspace pill 1 is filled with the selected colour.
        // x+38 is past the digit glyph, so no glyph pixel can land
        // on the sampled point (the M6 settings lesson).
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(0) + 38, 28),
            p.selected.to_argb()
        );
        // Inactive pill 2 is bare panel surface at its centre.
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(1) + 38, 28),
            p.surface.to_argb()
        );
        // Clock text sits on the panel.
        assert!(f.count_not_in(p.surface.to_argb(), 600, 14, 680, 42) > 0);
        // Wallpaper wordmark in the middle of the desktop.
        assert!(f.count_not_in(p.background.to_argb(), 500, 330, 780, 400) > 0);
    }

    #[test]
    fn launcher_frame_pixels() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        let f = render_launcher(&s, &font);
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        // Search field is the field colour. Sample near the right
        // end: the placeholder/query text starts at the left, so a
        // left sample can land on a glyph pixel (the M6 lesson).
        assert_eq!(
            f.pixel(SEARCH_X + SEARCH_W - 20, SEARCH_Y + 18),
            p.field.to_argb()
        );
        // First tile (Settings, "S") is field-coloured at its corner.
        assert_eq!(f.pixel(GRID_X + 4, GRID_Y + 4), p.field.to_argb());
        // Second tile exists (Files) — its corner is field-coloured too.
        assert_eq!(f.pixel(GRID_X + GRID_DX + 4, GRID_Y + 4), p.field.to_argb());
        // App name text below the first tile.
        assert!(
            f.count_not_in(
                p.surface.to_argb(),
                GRID_X,
                GRID_Y + 72,
                GRID_X + 120,
                GRID_Y + 92
            ) > 0
        );
    }

    #[test]
    fn launcher_filtered_frame_hides_non_matches() {
        let font = test_font();
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        let f = render_launcher(&s, &font);
        let p = &s.theme.palette;
        // Only Settings remains: first tile present, second tile slot bare.
        assert_eq!(f.pixel(GRID_X + 4, GRID_Y + 4), p.field.to_argb());
        assert_eq!(
            f.pixel(GRID_X + GRID_DX + 4, GRID_Y + 4),
            p.surface.to_argb()
        );
        // Query text is drawn in the search field.
        assert!(
            f.count_not_in(
                p.field.to_argb(),
                SEARCH_X + 12,
                SEARCH_Y + 8,
                SEARCH_X + 100,
                SEARCH_Y + 28
            ) > 0
        );
    }

    #[test]
    fn render_at_guest_size_completes() {
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_desktop_sized(&s, &font, 1024, 768);
        assert_eq!((f.width, f.height), (1024, 768));
        let f2 = render_launcher_sized(&s, &font, 1024, 768);
        assert_eq!((f2.width, f2.height), (1024, 768));
    }

    #[test]
    fn panel_frame_pixels() {
        // The live client's panel surface is 48 px tall: bar + panel,
        // no wordmark, clock + pills intact.
        let font = test_font();
        let s = DeskState::fixture();
        let f = render_panel_sized(&s, &font, WIDTH, BAR_H + PANEL_H);
        assert_eq!((f.width, f.height), (WIDTH, BAR_H + PANEL_H));
        let p = &s.theme.palette;
        assert_eq!(f.pixel(WIDTH / 2, 4), p.accent.to_argb());
        assert_eq!(f.pixel(1000, 28), p.surface.to_argb());
        assert_eq!(
            f.pixel(DeskState::workspace_pill_x(0) + 38, 28),
            p.selected.to_argb()
        );
        assert!(f.count_not_in(p.surface.to_argb(), 600, 14, 680, 42) > 0);
    }

    #[test]
    fn apply_key_types_and_filters_when_open() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        assert!(s.apply_key(DeskKey::Char('s')).is_none());
        assert!(s.apply_key(DeskKey::Char('e')).is_none());
        assert!(s.apply_key(DeskKey::Char('t')).is_none());
        assert_eq!(s.search_query, "set");
        assert_eq!(s.filtered_apps().len(), 1);
        assert!(s.apply_key(DeskKey::Backspace).is_none());
        assert_eq!(s.search_query, "se");
        assert!(s.apply_key(DeskKey::Char('t')).is_none());
        assert_eq!(s.search_query, "set");
    }

    #[test]
    fn apply_key_return_launches_first_match() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        let app = s.apply_key(DeskKey::Return).expect("a match exists");
        assert_eq!(app.name, "Settings");
        assert_eq!(app.exec, "dracsettings-gui");
        // No match: Return launches nothing.
        s.search_query = "zzz".to_string();
        assert!(s.apply_key(DeskKey::Return).is_none());
    }

    #[test]
    fn apply_key_escape_closes_and_clears() {
        let mut s = DeskState::fixture();
        s.launcher_open = true;
        s.search_query = "set".to_string();
        assert!(s.apply_key(DeskKey::Escape).is_none());
        assert!(!s.launcher_open);
        assert_eq!(s.search_query, "");
    }

    #[test]
    fn apply_key_workspace_only_when_closed() {
        let mut s = DeskState::fixture();
        assert!(!s.launcher_open);
        // Digits switch workspace when the launcher is closed.
        assert!(s.apply_key(DeskKey::Workspace(2)).is_none());
        assert_eq!(s.active_workspace, 2);
        // Out of range is rejected, never wrapped.
        assert!(s.apply_key(DeskKey::Workspace(4)).is_none());
        assert_eq!(s.active_workspace, 2);
        // Typing with no launcher open is dropped, not queued.
        assert!(s.apply_key(DeskKey::Char('x')).is_none());
        assert_eq!(s.search_query, "");
        assert!(s.apply_key(DeskKey::Return).is_none());
        // Digits go to the search field while the launcher is open.
        s.launcher_open = true;
        assert!(s.apply_key(DeskKey::Workspace(1)).is_none());
        assert_eq!(s.active_workspace, 2);
    }

    #[test]
    fn split_exec_words_and_field_codes() {
        assert_eq!(
            split_exec("dracsettings-gui"),
            ("dracsettings-gui".to_string(), Vec::<String>::new())
        );
        assert_eq!(
            split_exec("dracedit --new-window %f"),
            ("dracedit".to_string(), vec!["--new-window".to_string()])
        );
        assert_eq!(
            split_exec("  spaced   out  %U  "),
            ("spaced".to_string(), vec!["out".to_string()])
        );
        assert_eq!(split_exec(""), (String::new(), Vec::<String>::new()));
    }

    #[test]
    fn launch_app_spawns_and_fails_honestly() {
        // /bin/true exits immediately; spawn must succeed.
        let app = AppEntry {
            name: "True".to_string(),
            exec: "/bin/true".to_string(),
            icon: None,
            source: PathBuf::from("/x/true.desktop"),
        };
        let mut child = launch_app(&app).expect("true spawns");
        let status = child.wait().expect("wait on true");
        assert!(status.success());
        // A missing program is an error, not a silent no-op.
        let missing = AppEntry {
            name: "Missing".to_string(),
            exec: "dracdesk-no-such-binary-xyz".to_string(),
            icon: None,
            source: PathBuf::from("/x/missing.desktop"),
        };
        assert!(launch_app(&missing).is_err());
    }
}
