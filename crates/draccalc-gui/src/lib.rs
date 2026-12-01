//! `draccalc-gui` — the dracOS graphical calculator, skeleton
//! (Phase 13 M2 step 1).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the calculator window is drawn into an owned CPU
//! buffer with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a calculator image before any live
//! Wayland work.
//!
//! The arithmetic is REAL: a recursive-descent evaluator over
//! the expression the user typed — precedence, parentheses,
//! unary minus, `%` remainder, right-associative `^` — with
//! honest errors (division by zero, mismatched parens) shown as
//! an error line, never a crash. The button grid has a
//! unit-tested hit model (`button_at`) so the live client can
//! map pointer clicks to keys; the keyboard model (`CalcKey`)
//! is the same state machine either way.
//!
//! Deliberate omissions (design §4): basic mode only — no
//! scientific functions, no history, no unit conversion. The live
//! xdg-shell client is `src/live.rs` (`draccalc-gui --live`,
//! M2 step 2).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use dractheme::Theme;

/// Default frame size (matches the greeter/lock/settings frames).
pub const WIDTH: u32 = 1280;
/// Frame height.
pub const HEIGHT: u32 = 720;
/// Ember accent bar height (same 8 px as the greeter/lock frames).
pub const BAR_H: u32 = 8;
/// Content left edge.
pub const CONTENT_X: u32 = 24;
/// Display field: expression, right-aligned.
pub const DISPLAY_Y0: u32 = 48;
pub const DISPLAY_Y1: u32 = 128;
/// Result / error line baseline.
pub const RESULT_Y: i32 = 172;
/// Button grid geometry (4 columns x 5 rows).
pub const GRID_X: u32 = 24;
pub const GRID_Y: u32 = 196;
pub const BTN_W: u32 = 298;
pub const BTN_H: u32 = 88;
pub const BTN_GAP: u32 = 12;
pub const GRID_COLS: usize = 4;
pub const GRID_ROWS: usize = 5;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// One evaluation failure. `Display` is the line shown on
/// screen, so the wording is user-facing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcError {
    Empty,
    UnexpectedChar(char),
    UnexpectedEnd,
    MismatchedParens,
    DivisionByZero,
    NotFinite,
}

impl fmt::Display for CalcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CalcError::Empty => write!(f, "Error: nothing to evaluate"),
            CalcError::UnexpectedChar(c) => write!(f, "Error: unexpected character '{c}'"),
            CalcError::UnexpectedEnd => write!(f, "Error: expression ends unexpectedly"),
            CalcError::MismatchedParens => write!(f, "Error: mismatched parentheses"),
            CalcError::DivisionByZero => write!(f, "Error: division by zero"),
            CalcError::NotFinite => write!(f, "Error: result is not a finite number"),
        }
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn new(src: &str) -> Parser {
        Parser {
            chars: src.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.pos += 1;
        }
    }

    /// expr := term (('+'|'-') term)*
    fn parse_expr(&mut self) -> Result<f64, CalcError> {
        let mut v = self.parse_term()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    v += self.parse_term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    v -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(v)
    }

    /// term := factor (('*'|'/'|'%') factor)*
    fn parse_term(&mut self) -> Result<f64, CalcError> {
        let mut v = self.parse_factor()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    v *= self.parse_factor()?;
                }
                Some('/') => {
                    self.pos += 1;
                    let d = self.parse_factor()?;
                    if d == 0.0 {
                        return Err(CalcError::DivisionByZero);
                    }
                    v /= d;
                }
                Some('%') => {
                    self.pos += 1;
                    let d = self.parse_factor()?;
                    if d == 0.0 {
                        return Err(CalcError::DivisionByZero);
                    }
                    v %= d;
                }
                _ => break,
            }
        }
        Ok(v)
    }

    /// factor := ('-'|'+') factor | primary ('^' factor)?
    /// `^` is right-associative: 2^3^2 == 2^(3^2) == 512.
    fn parse_factor(&mut self) -> Result<f64, CalcError> {
        self.skip_ws();
        match self.peek() {
            Some('-') => {
                self.pos += 1;
                Ok(-self.parse_factor()?)
            }
            Some('+') => {
                self.pos += 1;
                self.parse_factor()
            }
            _ => {
                let base = self.parse_primary()?;
                self.skip_ws();
                if self.peek() == Some('^') {
                    self.pos += 1;
                    let exp = self.parse_factor()?;
                    Ok(base.powf(exp))
                } else {
                    Ok(base)
                }
            }
        }
    }

    /// primary := number | '(' expr ')'
    fn parse_primary(&mut self) -> Result<f64, CalcError> {
        self.skip_ws();
        match self.peek() {
            None => Err(CalcError::UnexpectedEnd),
            Some('(') => {
                self.pos += 1;
                let v = self.parse_expr()?;
                self.skip_ws();
                match self.next() {
                    Some(')') => Ok(v),
                    _ => Err(CalcError::MismatchedParens),
                }
            }
            Some(c) if c.is_ascii_digit() || c == '.' => self.parse_number(),
            Some(c) => Err(CalcError::UnexpectedChar(c)),
        }
    }

    fn parse_number(&mut self) -> Result<f64, CalcError> {
        let start = self.pos;
        let mut seen_dot = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else if c == '.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<f64>()
            .map_err(|_| CalcError::UnexpectedChar(text.chars().next().unwrap_or('?')))
    }
}

/// Evaluate `expr`. Whitespace is ignored. An empty expression
/// is `CalcError::Empty`; trailing junk is `UnexpectedChar`.
pub fn eval(expr: &str) -> Result<f64, CalcError> {
    if expr.trim().is_empty() {
        return Err(CalcError::Empty);
    }
    let mut p = Parser::new(expr);
    let v = p.parse_expr()?;
    p.skip_ws();
    if let Some(c) = p.peek() {
        if c == ')' {
            return Err(CalcError::MismatchedParens);
        }
        return Err(CalcError::UnexpectedChar(c));
    }
    if !v.is_finite() {
        return Err(CalcError::NotFinite);
    }
    Ok(v)
}

/// Format a result for the display: up to 10 decimals,
/// trailing zeros trimmed, integers shown without a point.
pub fn format_result(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// One keyboard / click action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalcKey {
    Digit(char),
    Dot,
    Op(char),
    LParen,
    RParen,
    Equals,
    Clear,
    ClearEntry,
    Backspace,
    Negate,
}

/// Calculator state: the expression being built, the last
/// result, and the last error (shown, never hidden).
#[derive(Debug, Clone)]
pub struct CalcState {
    pub theme: Theme,
    pub expr: String,
    pub result: Option<String>,
    pub error: Option<String>,
    /// True just after `=`; the next digit starts fresh, the
    /// next operator continues from the result.
    pub just_evaluated: bool,
    pub status: String,
}

impl CalcState {
    pub fn new(theme: Theme) -> CalcState {
        CalcState {
            theme,
            expr: String::new(),
            result: None,
            error: None,
            just_evaluated: false,
            status: String::new(),
        }
    }

    /// The line shown in the display field: the expression, or
    /// "0" when nothing has been typed yet.
    pub fn display(&self) -> String {
        if self.expr.is_empty() {
            "0".to_string()
        } else {
            self.expr.clone()
        }
    }

    fn open_parens(&self) -> i32 {
        let open = self.expr.chars().filter(|c| *c == '(').count() as i32;
        let close = self.expr.chars().filter(|c| *c == ')').count() as i32;
        open - close
    }

    /// Start of the trailing number in `expr` (index of its
    /// first digit / dot / sign), if the expression ends in a
    /// number.
    fn trailing_number_start(&self) -> Option<usize> {
        let bytes = self.expr.as_bytes();
        let mut i = bytes.len();
        while i > 0 {
            let c = bytes[i - 1] as char;
            if c.is_ascii_digit() || c == '.' {
                i -= 1;
            } else {
                break;
            }
        }
        if i == bytes.len() {
            None
        } else {
            Some(i)
        }
    }

    fn fresh_if_evaluated(&mut self) {
        if self.just_evaluated {
            self.expr.clear();
            self.result = None;
            self.just_evaluated = false;
        }
    }

    fn clear_error(&mut self) {
        if self.error.is_some() {
            self.error = None;
            self.expr.clear();
            self.result = None;
            self.just_evaluated = false;
            self.status.clear();
        }
    }

    /// Apply one key. Never panics; an invalid key for the
    /// current state is ignored with a status message.
    pub fn apply_key(&mut self, key: CalcKey) {
        match key {
            CalcKey::Digit(d) => {
                self.clear_error();
                self.fresh_if_evaluated();
                self.expr.push(d);
                self.status.clear();
            }
            CalcKey::Dot => {
                self.clear_error();
                self.fresh_if_evaluated();
                // One dot per number: a second dot in the trailing
                // number is ignored, not appended.
                let start = self.trailing_number_start().unwrap_or(self.expr.len());
                if self.expr[start..].contains('.') {
                    self.status = "This number already has a decimal point.".to_string();
                    return;
                }
                if self.trailing_number_start().is_none() {
                    self.expr.push('0');
                }
                self.expr.push('.');
                self.status.clear();
            }
            CalcKey::Op(op) => {
                if self.error.is_some() {
                    self.status = "Clear the error first.".to_string();
                    return;
                }
                if self.expr.is_empty() {
                    if let Some(r) = &self.result {
                        self.expr = r.clone();
                    } else {
                        self.status = "Enter a number first.".to_string();
                        return;
                    }
                }
                if self.just_evaluated {
                    if let Some(r) = &self.result {
                        self.expr = r.clone();
                    }
                    self.just_evaluated = false;
                }
                // Correcting the operator: replace a trailing one.
                if let Some(last) = self.expr.chars().last() {
                    if "+-*/%^".contains(last) && last != ')' {
                        self.expr.pop();
                    }
                }
                self.expr.push(op);
                self.result = None;
                self.status.clear();
            }
            CalcKey::LParen => {
                self.clear_error();
                self.fresh_if_evaluated();
                self.expr.push('(');
                self.status.clear();
            }
            CalcKey::RParen => {
                if self.open_parens() <= 0 {
                    self.status = "No open parenthesis to close.".to_string();
                    return;
                }
                if let Some(last) = self.expr.chars().last() {
                    if "+-*/%^(".contains(last) {
                        self.status = "Close the parenthesis after a number.".to_string();
                        return;
                    }
                }
                self.expr.push(')');
                self.status.clear();
            }
            CalcKey::Equals => {
                if self.expr.trim().is_empty() {
                    self.status = "Nothing to evaluate.".to_string();
                    return;
                }
                match eval(&self.expr) {
                    Ok(v) => {
                        self.result = Some(format_result(v));
                        self.error = None;
                        self.just_evaluated = true;
                        self.status.clear();
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        self.result = None;
                        self.just_evaluated = false;
                        self.status.clear();
                    }
                }
            }
            CalcKey::Clear => {
                self.expr.clear();
                self.result = None;
                self.error = None;
                self.just_evaluated = false;
                self.status.clear();
            }
            CalcKey::ClearEntry => {
                self.clear_error();
                if self.just_evaluated {
                    self.expr.clear();
                    self.result = None;
                    self.just_evaluated = false;
                    return;
                }
                match self.trailing_number_start() {
                    Some(start) => {
                        self.expr.truncate(start);
                    }
                    None => {
                        self.expr.pop();
                    }
                }
                self.status.clear();
            }
            CalcKey::Backspace => {
                if self.just_evaluated {
                    self.expr.clear();
                    self.result = None;
                    self.just_evaluated = false;
                    self.error = None;
                    return;
                }
                self.error = None;
                self.expr.pop();
                self.status.clear();
            }
            CalcKey::Negate => {
                self.clear_error();
                self.fresh_if_evaluated();
                match self.trailing_number_start() {
                    Some(start) => {
                        if start > 0
                            && self.expr.as_bytes()[start - 1] == b'-'
                            && (start < 2
                                || "+-*/%^(".contains(self.expr.as_bytes()[start - 2] as char))
                        {
                            self.expr.remove(start - 1);
                        } else {
                            self.expr.insert(start, '-');
                        }
                    }
                    None => {
                        if self.expr.is_empty() {
                            self.expr.push('-');
                        }
                    }
                }
                self.status.clear();
            }
        }
    }

    /// Footer line: the key hints.
    pub fn footer_line(&self) -> String {
        "Digits type · Enter = · C clear · Esc close".to_string()
    }
}

/// The button grid, row-major: [C ( ) /] [7 8 9 *] [4 5 6 -]
/// [1 2 3 +] [0 . % =].
pub const BUTTONS: [[&str; GRID_COLS]; GRID_ROWS] = [
    ["C", "(", ")", "/"],
    ["7", "8", "9", "*"],
    ["4", "5", "6", "-"],
    ["1", "2", "3", "+"],
    ["0", ".", "%", "="],
];

/// The key behind a button label.
pub fn key_for_label(label: &str) -> Option<CalcKey> {
    match label {
        "C" => Some(CalcKey::Clear),
        "(" => Some(CalcKey::LParen),
        ")" => Some(CalcKey::RParen),
        "=" => Some(CalcKey::Equals),
        "." => Some(CalcKey::Dot),
        "+" | "-" | "*" | "/" | "%" => Some(CalcKey::Op(label.chars().next().unwrap())),
        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
            Some(CalcKey::Digit(label.chars().next().unwrap()))
        }
        _ => None,
    }
}

/// Button rectangle for grid cell (row, col), 0-based.
pub fn button_rect(row: usize, col: usize) -> (u32, u32, u32, u32) {
    let x0 = GRID_X + col as u32 * (BTN_W + BTN_GAP);
    let y0 = GRID_Y + row as u32 * (BTN_H + BTN_GAP);
    (x0, y0, x0 + BTN_W, y0 + BTN_H)
}

/// Hit-test a point against the button grid: the key under the
/// pointer, or `None` in a gap / outside the grid.
pub fn button_at(x: u32, y: u32) -> Option<CalcKey> {
    if x < GRID_X || y < GRID_Y {
        return None;
    }
    let col = ((x - GRID_X) / (BTN_W + BTN_GAP)) as usize;
    let row = ((y - GRID_Y) / (BTN_H + BTN_GAP)) as usize;
    if row >= GRID_ROWS || col >= GRID_COLS {
        return None;
    }
    let (_, _, x1, y1) = button_rect(row, col);
    if x < x1 && y < y1 {
        key_for_label(BUTTONS[row][col])
    } else {
        None
    }
}

/// An ARGB frame (0xAARRGGBB per pixel), like the greeter/lock/
/// settings frames.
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

/// Truncate `text` (from the start, with an ellipsis) so a long
/// expression fits `max_width` px — the tail of an expression is
/// the useful part.
pub fn truncate_start(font: &fontdue::Font, text: &str, px: f32, max_width: f32) -> String {
    if text_width(font, text, px) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_w = text_width(font, ellipsis, px);
    let mut out = String::new();
    for c in text.chars().rev() {
        let next = format!("{c}{out}");
        if text_width(font, &next, px) + ellipsis_w > max_width {
            break;
        }
        out = next;
    }
    format!("{ellipsis}{out}")
}

pub fn render(state: &CalcState, font: &fontdue::Font) -> Frame {
    render_sized(state, font, WIDTH, HEIGHT)
}

pub fn render_sized(state: &CalcState, font: &fontdue::Font, width: u32, height: u32) -> Frame {
    let p = &state.theme.palette;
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
        "Calculator",
        28.0,
        CONTENT_X as i32,
        40,
        text,
    );

    // Display field: the expression, right-aligned.
    fill_rect(
        &mut frame,
        CONTENT_X,
        DISPLAY_Y0,
        width - CONTENT_X,
        DISPLAY_Y1,
        field,
    );
    let shown = truncate_start(
        font,
        &state.display(),
        36.0,
        (width - 2 * CONTENT_X - 32) as f32,
    );
    let w = text_width(font, &shown, 36.0);
    draw_text(
        &mut frame,
        font,
        &shown,
        36.0,
        (width - CONTENT_X - 16) as i32 - w as i32,
        104,
        text,
    );

    // Result line (accent) or error line (accent too — the theme
    // has one accent; the "Error:" prefix carries the meaning).
    if let Some(e) = &state.error {
        draw_text(
            &mut frame,
            font,
            e,
            24.0,
            CONTENT_X as i32,
            RESULT_Y,
            accent,
        );
    } else if let Some(r) = &state.result {
        let label = format!("= {r}");
        let w = text_width(font, &label, 28.0);
        draw_text(
            &mut frame,
            font,
            &label,
            28.0,
            (width - CONTENT_X - 16) as i32 - w as i32,
            RESULT_Y,
            accent,
        );
    }
    // Status message (ignored key, ...) above the grid.
    if !state.status.is_empty() {
        draw_text(
            &mut frame,
            font,
            &state.status,
            16.0,
            CONTENT_X as i32,
            RESULT_Y,
            muted,
        );
    }

    // Button grid.
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let label = BUTTONS[row][col];
            let (x0, y0, x1, y1) = button_rect(row, col);
            let is_equals = label == "=";
            let is_op = "+-*/%()".contains(label);
            fill_rect(
                &mut frame,
                x0,
                y0,
                x1,
                y1,
                if is_equals { accent } else { field },
            );
            let lw = text_width(font, label, 28.0);
            draw_text(
                &mut frame,
                font,
                label,
                28.0,
                (x0 + (BTN_W - lw as u32) / 2) as i32,
                (y0 + 56) as i32,
                if is_equals {
                    bg
                } else if is_op {
                    accent
                } else {
                    text
                },
            );
        }
    }

    // Fixed-position footer.
    draw_text(
        &mut frame,
        font,
        &state.footer_line(),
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

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("DejaVu Sans must exist on the VPS")
    }

    fn approx(v: f64, want: f64) {
        assert!((v - want).abs() < 1e-9, "got {v}, want {want}");
    }

    #[test]
    fn eval_precedence() {
        approx(eval("2+3*4").unwrap(), 14.0);
        approx(eval("10-4/2").unwrap(), 8.0);
        approx(eval("2*3+4*5").unwrap(), 26.0);
    }

    #[test]
    fn eval_parentheses_and_unary() {
        approx(eval("(10-4)/3").unwrap(), 2.0);
        approx(eval("-(2+3)").unwrap(), -5.0);
        approx(eval("--5").unwrap(), 5.0);
        approx(eval("2*(3+4)").unwrap(), 14.0);
    }

    #[test]
    fn eval_power_right_associative() {
        approx(eval("2^3").unwrap(), 8.0);
        approx(eval("2^3^2").unwrap(), 512.0);
        approx(eval("2^-1").unwrap(), 0.5);
    }

    #[test]
    fn eval_remainder_and_decimals() {
        approx(eval("10%3").unwrap(), 1.0);
        approx(eval("0.1+0.2").unwrap(), 0.30000000000000004);
        approx(eval(".5*2").unwrap(), 1.0);
    }

    #[test]
    fn eval_errors_are_honest() {
        assert_eq!(eval("1/0"), Err(CalcError::DivisionByZero));
        assert_eq!(eval("1%0"), Err(CalcError::DivisionByZero));
        assert_eq!(eval(""), Err(CalcError::Empty));
        assert_eq!(eval("   "), Err(CalcError::Empty));
        assert_eq!(eval("(2+3"), Err(CalcError::MismatchedParens));
        assert_eq!(eval("2+3)"), Err(CalcError::MismatchedParens));
        assert_eq!(eval("2+"), Err(CalcError::UnexpectedEnd));
        assert_eq!(eval("2+a"), Err(CalcError::UnexpectedChar('a')));
        assert_eq!(eval("2^^3"), Err(CalcError::UnexpectedChar('^')));
    }

    #[test]
    fn eval_overflow_is_not_finite() {
        assert_eq!(eval("1e999"), Err(CalcError::UnexpectedChar('e')));
        assert_eq!(eval("10^400"), Err(CalcError::NotFinite));
    }

    #[test]
    fn format_result_trims() {
        assert_eq!(format_result(2.0), "2");
        assert_eq!(format_result(14.0), "14");
        assert_eq!(format_result(0.5), "0.5");
        assert_eq!(format_result(1.0 / 3.0), "0.3333333333");
        assert_eq!(format_result(-0.0), "0");
    }

    #[test]
    fn state_digit_after_equals_starts_fresh() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('2'),
            CalcKey::Op('+'),
            CalcKey::Digit('3'),
            CalcKey::Equals,
        ] {
            s.apply_key(k);
        }
        assert_eq!(s.result.as_deref(), Some("5"));
        assert!(s.just_evaluated);
        s.apply_key(CalcKey::Digit('9'));
        assert_eq!(s.expr, "9");
        assert_eq!(s.result, None);
        assert!(!s.just_evaluated);
    }

    #[test]
    fn state_operator_continues_from_result() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('2'),
            CalcKey::Op('+'),
            CalcKey::Digit('3'),
            CalcKey::Equals,
            CalcKey::Op('*'),
            CalcKey::Digit('4'),
            CalcKey::Equals,
        ] {
            s.apply_key(k);
        }
        assert_eq!(s.result.as_deref(), Some("20"));
    }

    #[test]
    fn state_clear_and_backspace() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('1'),
            CalcKey::Digit('2'),
            CalcKey::Digit('3'),
        ] {
            s.apply_key(k);
        }
        s.apply_key(CalcKey::Backspace);
        assert_eq!(s.expr, "12");
        s.apply_key(CalcKey::ClearEntry);
        assert_eq!(s.expr, "");
        s.apply_key(CalcKey::Digit('7'));
        s.apply_key(CalcKey::Clear);
        assert_eq!(s.expr, "");
        assert_eq!(s.result, None);
    }

    #[test]
    fn state_dot_guards_and_negate() {
        let mut s = CalcState::new(theme());
        s.apply_key(CalcKey::Digit('1'));
        s.apply_key(CalcKey::Dot);
        s.apply_key(CalcKey::Digit('5'));
        s.apply_key(CalcKey::Dot);
        assert_eq!(s.expr, "1.5");
        assert!(s.status.contains("decimal point"));
        s.apply_key(CalcKey::Negate);
        assert_eq!(s.expr, "-1.5");
        s.apply_key(CalcKey::Negate);
        assert_eq!(s.expr, "1.5");
    }

    #[test]
    fn state_division_by_zero_error_then_recovery() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('1'),
            CalcKey::Op('/'),
            CalcKey::Digit('0'),
            CalcKey::Equals,
        ] {
            s.apply_key(k);
        }
        assert_eq!(s.error.as_deref(), Some("Error: division by zero"));
        s.apply_key(CalcKey::Digit('4'));
        assert_eq!(s.error, None);
        assert_eq!(s.expr, "4");
    }

    #[test]
    fn state_empty_equals_is_a_noop() {
        let mut s = CalcState::new(theme());
        s.apply_key(CalcKey::Equals);
        assert_eq!(s.result, None);
        assert!(s.status.contains("Nothing to evaluate"));
        s.apply_key(CalcKey::RParen);
        assert!(s.status.contains("No open parenthesis"));
    }

    #[test]
    fn state_operator_correction_replaces() {
        let mut s = CalcState::new(theme());
        s.apply_key(CalcKey::Digit('2'));
        s.apply_key(CalcKey::Op('+'));
        s.apply_key(CalcKey::Op('*'));
        assert_eq!(s.expr, "2*");
    }

    #[test]
    fn button_at_maps_every_cell_and_gaps() {
        for row in 0..GRID_ROWS {
            for col in 0..GRID_COLS {
                let (x0, y0, x1, y1) = button_rect(row, col);
                let cx = (x0 + x1) / 2;
                let cy = (y0 + y1) / 2;
                assert_eq!(
                    button_at(cx, cy),
                    key_for_label(BUTTONS[row][col]),
                    "cell {row},{col} label {}",
                    BUTTONS[row][col]
                );
            }
        }
        // Gaps between buttons and outside the grid hit nothing.
        let (x0, y0, _, _) = button_rect(0, 0);
        assert_eq!(button_at(x0 + BTN_W + 2, y0 + 10), None);
        assert_eq!(button_at(0, 0), None);
        assert_eq!(button_at(1279, 719), None);
        // The = button is the bottom-right cell.
        let (ex0, ey0, ex1, ey1) = button_rect(4, 3);
        assert_eq!(
            button_at((ex0 + ex1) / 2, (ey0 + ey1) / 2),
            Some(CalcKey::Equals)
        );
    }

    #[test]
    fn frame_pixels_bar_display_equals_button() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('2'),
            CalcKey::Op('+'),
            CalcKey::Digit('3'),
            CalcKey::Op('*'),
            CalcKey::Digit('4'),
            CalcKey::Equals,
        ] {
            s.apply_key(k);
        }
        assert_eq!(s.result.as_deref(), Some("14"));
        let font = test_font();
        let frame = render(&s, &font);
        let p = &s.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent, "ember bar");
        assert!(
            frame.count_not_in(bg, CONTENT_X, 20, 300, 44) > 0,
            "title text"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 48, 1256, 128) > 0,
            "display text"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 140, 1256, 176) > 0,
            "result line"
        );
        // The = button is accent-filled.
        let (x0, y0, x1, y1) = button_rect(4, 3);
        assert!(
            frame.count_in(accent, x0, y0, x1, y1) > (BTN_W * BTN_H) as usize / 2,
            "= button must be mostly accent"
        );
        assert!(
            frame.count_not_in(bg, CONTENT_X, 684, 900, 704) > 0,
            "footer line"
        );
    }

    #[test]
    fn frame_error_line_shows() {
        let mut s = CalcState::new(theme());
        for k in [
            CalcKey::Digit('1'),
            CalcKey::Op('/'),
            CalcKey::Digit('0'),
            CalcKey::Equals,
        ] {
            s.apply_key(k);
        }
        assert!(s.error.is_some());
        let font = test_font();
        let frame = render(&s, &font);
        let bg = s.theme.palette.background.to_argb();
        assert!(
            frame.count_not_in(bg, CONTENT_X, 140, 1256, 176) > 0,
            "error line"
        );
    }

    #[test]
    fn render_at_guest_size_completes() {
        let s = CalcState::new(theme());
        let font = test_font();
        let frame = render_sized(&s, &font, 1024, 768);
        assert_eq!((frame.width, frame.height), (1024, 768));
        let accent = s.theme.palette.accent.to_argb();
        assert_eq!(frame.pixel(512, 4), accent);
    }
}
