//! `dracpdf-gui` — the dracOS PDF viewer, skeleton
//! (Phase 13 M6 step 1b).
//!
//! Offscreen render first (design D1, the greeter/lock/settings
//! pattern): the viewer window is drawn into an owned CPU buffer
//! with fontdue + DejaVu Sans and dumped as a PNG, so the
//! screenshot gate has a tool image before any live Wayland work.
//!
//! The data is REAL text extraction, in-tree, with no PDF
//! dependency (design §9 M6g, D7): `parse_pdf` requires the
//! `%PDF-` header, counts pages as occurrences of `/Type /Page`
//! not followed by `s`, and extracts literal strings from
//! content streams between `stream` / `endstream`, with PDF
//! escape handling. A stream whose dictionary names
//! `/FlateDecode` is counted and its text is NOT extracted —
//! the viewer never claims to render a page, and the title and
//! footer say "text extraction" throughout.
//!
//! Deliberate omissions (design §8, D7): no page rendering, no
//! FlateDecode decompression, no font or image extraction, no
//! xref/trailer validation — the fixture needs only the markers
//! the parser looks for. The live xdg-shell client is M6 step 2.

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
/// Title baseline.
pub const TITLE_Y: i32 = 40;
/// Info line baseline (page/line counts).
pub const INFO_Y: i32 = 76;
/// Column header baseline.
pub const HEADER_Y: i32 = 108;
/// First text row top.
pub const LIST_Y0: u32 = 120;
/// Text row height.
pub const ROW_H: u32 = 24;
/// Rows per frame.
pub const VISIBLE_ROWS: usize = 22;
/// Footer baseline.
pub const FOOTER_Y: i32 = 700;

/// First text column x (px). The text column starts 12 px in
/// from the content edge so the selected row's 4 px accent tick
/// never covers the first glyph (the archive manager's +12 rule).
pub const COL_TEXT: i32 = 36;

/// The viewer title — the "text extraction" label is the D7
/// honesty rule: this viewer never claims to render a page.
pub const TITLE: &str = "PDF Viewer — text extraction";

// ------------------------------------------------------------ PDF parsing

/// The extracted text of one PDF document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfDoc {
    /// Pages: occurrences of `/Type /Page` not followed by `s`.
    pub pages: usize,
    /// Literal strings extracted from uncompressed content
    /// streams, one entry per line.
    pub lines: Vec<String>,
    /// Streams whose dictionary names `/FlateDecode` — counted,
    /// never decoded, their text never extracted.
    pub compressed_streams: usize,
}

/// Parse a PDF document's text.
///
/// Requires the `%PDF-` header. Page count is the number of
/// occurrences of `/Type /Page` not followed by `s` (so
/// `/Type /Pages` never counts as a page). Literal strings are
/// extracted from content streams between `stream` and
/// `endstream` only — a `(...)` string anywhere else (a
/// dictionary title, the trailer) is not text. A stream whose
/// dictionary names `/FlateDecode` is counted in
/// `compressed_streams` and its bytes are skipped.
pub fn parse_pdf(bytes: &[u8]) -> Result<PdfDoc, String> {
    if !bytes.starts_with(b"%PDF-") {
        return Err("missing %PDF- header".to_string());
    }
    let mut doc = PdfDoc::default();

    // Page count: scan for "/Type /Page" and reject the match
    // when the next byte is 's' ("/Type /Pages").
    let needle = b"/Type /Page";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let after = bytes.get(i + needle.len());
            if after != Some(&b's') {
                doc.pages += 1;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }

    // Content streams: a real `stream` keyword is followed by
    // CRLF or LF (and is not the tail of `endstream`).
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(rel) = find_subslice(&bytes[pos..], b"stream") else {
            break;
        };
        let kw = pos + rel;
        // Skip the "stream" inside "endstream".
        if kw >= 3 && &bytes[kw - 3..kw] == b"end" {
            pos = kw + 6;
            continue;
        }
        // The keyword must be followed by a line break.
        let after_kw = kw + 6;
        let content_start = match bytes.get(after_kw) {
            Some(b'\r') if bytes.get(after_kw + 1) == Some(&b'\n') => after_kw + 2,
            Some(b'\n') => after_kw + 1,
            _ => {
                pos = after_kw;
                continue;
            }
        };
        let Some(end_rel) = find_subslice(&bytes[content_start..], b"endstream") else {
            break;
        };
        let content_end = content_start + end_rel;

        // The dictionary lives between the previous stream's end
        // (or the start of the file) and this `stream` keyword.
        let dict = &bytes[pos..kw];
        if contains_subslice(dict, b"/FlateDecode") {
            doc.compressed_streams += 1;
        } else {
            extract_strings(&bytes[content_start..content_end], &mut doc.lines);
        }
        pos = content_end + 9; // past "endstream"
    }
    Ok(doc)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle).is_some()
}

/// Extract literal `(...)` strings from one content stream's
/// bytes, appending one line per string (a string containing a
/// newline is split into lines). Handles PDF escapes: `\(`
/// `\)` `\\` `\n` `\r` `\t`, octal `\ddd`, and any other escaped
/// character standing for itself. Nested parentheses nest.
/// An unterminated string is dropped, never half-kept.
fn extract_strings(stream: &[u8], lines: &mut Vec<String>) {
    let mut i = 0;
    while i < stream.len() {
        if stream[i] != b'(' {
            i += 1;
            continue;
        }
        i += 1;
        let mut out: Vec<u8> = Vec::new();
        let mut depth = 1usize;
        let mut closed = false;
        while i < stream.len() {
            let b = stream[i];
            if b == b'\\' && i + 1 < stream.len() {
                let e = stream[i + 1];
                match e {
                    b'n' => {
                        out.push(b'\n');
                        i += 2;
                    }
                    b'r' => {
                        out.push(b'\r');
                        i += 2;
                    }
                    b't' => {
                        out.push(b'\t');
                        i += 2;
                    }
                    b'b' => {
                        out.push(0x08);
                        i += 2;
                    }
                    b'f' => {
                        out.push(0x0C);
                        i += 2;
                    }
                    b'(' | b')' | b'\\' => {
                        out.push(e);
                        i += 2;
                    }
                    b'\r' => {
                        // Line continuation: skip the break.
                        i += if stream.get(i + 2) == Some(&b'\n') {
                            3
                        } else {
                            2
                        };
                    }
                    b'\n' => {
                        i += 2;
                    }
                    b'0'..=b'7' => {
                        // Octal escape: up to 3 digits.
                        let mut value: u32 = 0;
                        let mut n = 0;
                        while n < 3 {
                            match stream.get(i + 1 + n) {
                                Some(d @ b'0'..=b'7') => {
                                    value = value * 8 + u32::from(d - b'0');
                                    n += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push((value & 0xFF) as u8);
                        i += 1 + n;
                    }
                    other => {
                        // Any other escaped char stands for itself.
                        out.push(other);
                        i += 2;
                    }
                }
                continue;
            }
            if b == b'(' {
                depth += 1;
                out.push(b);
                i += 1;
                continue;
            }
            if b == b')' {
                depth -= 1;
                if depth == 0 {
                    closed = true;
                    i += 1;
                    break;
                }
                out.push(b);
                i += 1;
                continue;
            }
            out.push(b);
            i += 1;
        }
        if !closed {
            break; // unterminated string: drop it, stop here
        }
        if out.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&out).into_owned();
        for piece in text.split('\n') {
            lines.push(piece.strip_suffix('\r').unwrap_or(piece).to_string());
        }
    }
}

/// Read a PDF file from disk and parse it.
pub fn load_pdf(path: &Path) -> Result<PdfDoc, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_pdf(&bytes)
}

/// The selftest/sample document: a minimal PDF written in-tree
/// (header + 2 pages + content streams carrying `(Hello dracOS)`
/// and `(Page two \(with parens\))` + one `/FlateDecode` stream
/// carrying a literal string that must NOT be extracted). The
/// fixture needs only the markers the parser looks for — exact
/// xref offsets are not required.
pub fn sample_pdf_bytes() -> Vec<u8> {
    let pdf = "%PDF-1.4\n\
        1 0 obj\n\
        << /Type /Catalog /Pages 2 0 R >>\n\
        endobj\n\
        2 0 obj\n\
        << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\n\
        endobj\n\
        3 0 obj\n\
        << /Type /Page /Parent 2 0 R /Contents 5 0 R >>\n\
        endobj\n\
        4 0 obj\n\
        << /Type /Page /Parent 2 0 R /Contents 6 0 R >>\n\
        endobj\n\
        5 0 obj\n\
        << /Length 120 >>\n\
        stream\n\
        BT /F1 12 Tf (Hello dracOS) Tj (Welcome to the PDF viewer) Tj (Third extracted line) Tj (Fourth line here) Tj (Fifth line of text) Tj ET\n\
        endstream\n\
        endobj\n\
        6 0 obj\n\
        << /Length 80 >>\n\
        stream\n\
        BT (Page two \\(with parens\\)) Tj (Another line on page two) Tj (Last line of the document) Tj ET\n\
        endstream\n\
        endobj\n\
        7 0 obj\n\
        << /Length 24 /Filter /FlateDecode >>\n\
        stream\n\
        (Hidden compressed words)\n\
        endstream\n\
        endobj\n\
        trailer\n\
        << /Root 1 0 R >>\n\
        %%EOF\n";
    pdf.as_bytes().to_vec()
}

// ------------------------------------------------------------ viewer state

/// One keyboard action (unit-testable, no Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

pub struct PdfViewer {
    pub doc: PdfDoc,
    pub selected: usize,
    /// First visible row (follows the selection).
    pub top: usize,
    pub theme: Theme,
}

impl PdfViewer {
    pub fn new(doc: PdfDoc, theme: Theme) -> PdfViewer {
        PdfViewer {
            doc,
            selected: 0,
            top: 0,
            theme,
        }
    }

    pub fn line_count(&self) -> usize {
        self.doc.lines.len()
    }

    pub fn selected_line(&self) -> Option<&str> {
        self.doc.lines.get(self.selected).map(String::as_str)
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.top {
            self.top = self.selected;
        }
        if self.selected >= self.top + VISIBLE_ROWS {
            self.top = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn apply_key(&mut self, key: PdfKey) {
        match key {
            PdfKey::Up => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_visible();
                }
            }
            PdfKey::Down => {
                if !self.doc.lines.is_empty() && self.selected + 1 < self.doc.lines.len() {
                    self.selected += 1;
                    self.ensure_visible();
                }
            }
            PdfKey::PageUp => {
                self.selected = self.selected.saturating_sub(10);
                self.ensure_visible();
            }
            PdfKey::PageDown => {
                if !self.doc.lines.is_empty() {
                    self.selected = (self.selected + 10).min(self.doc.lines.len() - 1);
                    self.ensure_visible();
                }
            }
            PdfKey::Home => {
                self.selected = 0;
                self.ensure_visible();
            }
            PdfKey::End => {
                if !self.doc.lines.is_empty() {
                    self.selected = self.doc.lines.len() - 1;
                    self.ensure_visible();
                }
            }
        }
    }

    /// "`N` pages · `M` text lines" (+ the compressed-stream
    /// note when any stream was skipped).
    pub fn info_line(&self) -> String {
        let mut info = format!(
            "{} pages · {} text lines",
            self.doc.pages,
            self.doc.lines.len()
        );
        if self.doc.compressed_streams > 0 {
            info.push_str(&format!(
                " · {} compressed streams — text not extracted",
                self.doc.compressed_streams
            ));
        }
        info
    }

    pub fn footer_line(&self) -> String {
        "↑↓ select · PgUp/PgDn ±10 lines · Home/End first/last · text extraction only — pages are not rendered"
            .to_string()
    }

    /// Exactly the strings the render draws (title, info, visible
    /// rows, footer). A very long line is truncated with "…".
    pub fn visible_text(&self, font: &fontdue::Font) -> Vec<String> {
        let mut out = vec![TITLE.to_string(), self.info_line(), "TEXT".to_string()];
        for row in 0..VISIBLE_ROWS {
            let Some(line) = self.doc.lines.get(self.top + row) else {
                break;
            };
            out.push(truncate_end(font, line, 18.0, (1256 - COL_TEXT - 8) as f32));
        }
        out.push(self.footer_line());
        out
    }
}

// ------------------------------------------------------------ rendering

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

pub fn render(viewer: &PdfViewer, font: &fontdue::Font) -> Frame {
    render_sized(viewer, font, WIDTH, HEIGHT)
}

pub fn render_sized(viewer: &PdfViewer, font: &fontdue::Font, width: u32, height: u32) -> Frame {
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
        TITLE,
        28.0,
        CONTENT_X as i32,
        TITLE_Y,
        text,
    );

    // Info line, right-aligned.
    let info = viewer.info_line();
    draw_text(
        &mut frame,
        font,
        &info,
        20.0,
        right_x(font, &info, 20.0, (width - CONTENT_X) as i32),
        INFO_Y,
        muted,
    );

    // Column header.
    draw_text(&mut frame, font, "TEXT", 18.0, COL_TEXT, HEADER_Y, muted);

    // Extracted-line rows.
    for row in 0..VISIBLE_ROWS {
        let idx = viewer.top + row;
        let Some(line) = viewer.doc.lines.get(idx) else {
            break;
        };
        let y0 = LIST_Y0 + row as u32 * ROW_H;
        let y1 = y0 + ROW_H;
        if idx == viewer.selected {
            fill_rect(&mut frame, CONTENT_X, y0, width - CONTENT_X, y1, field);
            // Accent tick at the left edge of the selected row.
            fill_rect(&mut frame, CONTENT_X, y0, CONTENT_X + 4, y1, accent);
        }
        let baseline = (y0 + 19) as i32;
        let row_colour = if idx == viewer.selected { accent } else { text };
        let shown = truncate_end(font, line, 18.0, (1256 - COL_TEXT - 8) as f32);
        draw_text(
            &mut frame, font, &shown, 18.0, COL_TEXT, baseline, row_colour,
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

    fn theme() -> Theme {
        Theme::dark_default()
    }

    fn test_font() -> fontdue::Font {
        load_font(&default_font_path()).expect("test font missing")
    }

    fn viewer() -> PdfViewer {
        PdfViewer::new(parse_pdf(&sample_pdf_bytes()).unwrap(), theme())
    }

    #[test]
    fn page_count_is_two_not_three() {
        let doc = parse_pdf(&sample_pdf_bytes()).unwrap();
        // Two /Type /Page objects; the /Type /Pages object must
        // not count.
        assert_eq!(doc.pages, 2);
    }

    #[test]
    fn pages_object_alone_counts_zero() {
        let bytes = b"%PDF-1.4\n1 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n";
        assert_eq!(parse_pdf(bytes).unwrap().pages, 0);
    }

    #[test]
    fn extracts_hello_dracos() {
        let doc = parse_pdf(&sample_pdf_bytes()).unwrap();
        assert!(doc.lines.contains(&"Hello dracOS".to_string()));
        assert_eq!(doc.lines.len(), 8);
    }

    #[test]
    fn paren_escape_round_trips() {
        let doc = parse_pdf(&sample_pdf_bytes()).unwrap();
        assert!(
            doc.lines.contains(&"Page two (with parens)".to_string()),
            "escaped parens must round-trip, got {:?}",
            doc.lines
        );
    }

    #[test]
    fn octal_escape_decodes() {
        let bytes = b"%PDF-1.4\n1 0 obj\n<< /Length 10 >>\nstream\n(\\101\\102\\050x\\051) Tj\nendstream\nendobj\n";
        let doc = parse_pdf(bytes).unwrap();
        assert_eq!(doc.lines, vec!["AB(x)"]);
    }

    #[test]
    fn backslash_and_newline_escapes() {
        let bytes = b"%PDF-1.4\n1 0 obj\n<< /Length 10 >>\nstream\n(a\\\\b\\nsecond\\t tab\\rCR) Tj\nendstream\nendobj\n";
        let doc = parse_pdf(bytes).unwrap();
        assert_eq!(doc.lines, vec!["a\\b", "second\t tab\rCR"]);
    }

    #[test]
    fn nested_parens_are_kept() {
        let bytes =
            b"%PDF-1.4\n1 0 obj\n<< /Length 10 >>\nstream\n((nested) text) Tj\nendstream\nendobj\n";
        let doc = parse_pdf(bytes).unwrap();
        assert_eq!(doc.lines, vec!["(nested) text"]);
    }

    #[test]
    fn compressed_stream_counted_and_its_text_absent() {
        let doc = parse_pdf(&sample_pdf_bytes()).unwrap();
        assert_eq!(doc.compressed_streams, 1);
        assert!(
            !doc.lines.iter().any(|l| l.contains("Hidden compressed")),
            "FlateDecode text must never be extracted: {:?}",
            doc.lines
        );
    }

    #[test]
    fn strings_outside_streams_are_not_extracted() {
        let bytes = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Title (Not content text) >>\nendobj\n2 0 obj\n<< /Length 5 >>\nstream\n(Real text) Tj\nendstream\nendobj\n";
        let doc = parse_pdf(bytes).unwrap();
        assert_eq!(doc.lines, vec!["Real text"]);
    }

    #[test]
    fn missing_header_is_an_error() {
        assert!(parse_pdf(b"not a pdf at all").is_err());
        assert!(parse_pdf(b"").is_err());
    }

    #[test]
    fn empty_document_has_zero_pages() {
        let doc = parse_pdf(b"%PDF-1.4\n").unwrap();
        assert_eq!(doc.pages, 0);
        assert!(doc.lines.is_empty());
        assert_eq!(doc.compressed_streams, 0);
    }

    #[test]
    fn unterminated_string_is_dropped_not_kept_half() {
        let bytes =
            b"%PDF-1.4\n1 0 obj\n<< /Length 5 >>\nstream\n(never closed\nendstream\nendobj\n";
        let doc = parse_pdf(bytes).unwrap();
        assert!(doc.lines.is_empty());
    }

    #[test]
    fn keys_move_and_clamp_selection() {
        let mut v = viewer();
        assert_eq!(v.selected, 0);
        v.apply_key(PdfKey::Down);
        assert_eq!(v.selected, 1);
        v.apply_key(PdfKey::End);
        assert_eq!(v.selected, 7);
        v.apply_key(PdfKey::Down);
        assert_eq!(v.selected, 7);
        v.apply_key(PdfKey::Home);
        assert_eq!(v.selected, 0);
        v.apply_key(PdfKey::Up);
        assert_eq!(v.selected, 0);
    }

    #[test]
    fn page_keys_move_ten_lines_and_clamp() {
        let mut v = viewer(); // 8 lines: 0..=7
        v.apply_key(PdfKey::PageDown);
        assert_eq!(v.selected, 7, "PageDown +10 clamps at the last line");
        v.apply_key(PdfKey::PageUp);
        assert_eq!(v.selected, 0, "PageUp -10 clamps at the first line");
        v.apply_key(PdfKey::Down);
        v.apply_key(PdfKey::Down);
        v.apply_key(PdfKey::PageDown);
        assert_eq!(v.selected, 7);
        v.apply_key(PdfKey::PageUp);
        assert_eq!(v.selected, 0);
    }

    #[test]
    fn info_line_counts_pages_lines_and_compressed() {
        let v = viewer();
        assert_eq!(
            v.info_line(),
            "2 pages · 8 text lines · 1 compressed streams — text not extracted"
        );
        let empty = PdfViewer::new(parse_pdf(b"%PDF-1.4\n").unwrap(), theme());
        assert_eq!(empty.info_line(), "0 pages · 0 text lines");
    }

    #[test]
    fn visible_text_shows_the_extracted_lines() {
        let font = test_font();
        let v = viewer();
        let visible = v.visible_text(&font).join("\n");
        assert!(visible.contains("PDF Viewer — text extraction"));
        assert!(visible.contains("2 pages · 8 text lines"));
        assert!(visible.contains("Hello dracOS"));
        assert!(visible.contains("Page two (with parens)"));
        assert!(visible.contains("pages are not rendered"));
        assert!(!visible.contains("Hidden compressed"));
    }

    #[test]
    fn render_draws_title_header_lines_and_footer() {
        let font = test_font();
        let mut v = viewer();
        for _ in 0..5 {
            v.apply_key(PdfKey::Down);
        }
        assert_eq!(v.selected, 5);
        assert_eq!(v.selected_line(), Some("Page two (with parens)"));
        let frame = render(&v, &font);
        let p = &v.theme.palette;
        let bg = p.background.to_argb();
        let accent = p.accent.to_argb();
        let field = p.field.to_argb();
        assert_eq!(frame.pixel(frame.width / 2, 4), accent);
        assert!(frame.count_not_in(bg, CONTENT_X, 20, 600, 44) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, 96, 600, 116) > 0);
        assert!(frame.count_not_in(bg, CONTENT_X, LIST_Y0, 1256, LIST_Y0 + 8 * ROW_H) > 0);
        // Selected row 5 is field-filled with the accent tick.
        let row_y0 = LIST_Y0 + 5 * ROW_H;
        assert!(frame.count_in(field, CONTENT_X, row_y0, 1256, row_y0 + ROW_H) > 1000);
        assert!(frame.count_in(accent, CONTENT_X, row_y0, CONTENT_X + 4, row_y0 + ROW_H) > 0);
        assert!(
            frame.count_not_in(
                bg,
                CONTENT_X,
                FOOTER_Y as u32 - 16,
                1256,
                FOOTER_Y as u32 + 4
            ) > 0
        );
    }
}
