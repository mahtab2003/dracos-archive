//! dractheme — dracOS theme engine (Phase 11 M6, step 1).
//!
//! A **data crate**: TOML theme files (palette + fonts + scale), no
//! rendering code (design D7). Greeter, lock, settings and (later)
//! dracdesk share this one theme source; a theme file must be loadable
//! and validatable in a unit test with no display.
//!
//! Validation is fail-closed: colours must be `#rrggbb`, unknown keys
//! are rejected (`deny_unknown_fields` at every level — a typo'd key
//! in a hand-edited theme file is an error, never silently ignored),
//! and every theme must pass WCAG AA contrast for its own text
//! (`text`/`muted` vs `background` and `text` vs `surface` ≥ 4.5,
//! `accent` vs `background` ≥ 3.0 — the accent is bars/ticks, never
//! body text, so the non-text threshold applies).
//!
//! `Theme::dark_default()` pins the greeter/lock constants exactly
//! (BG 0xFF1A1A1A, CARD 0xFF242424, ROW_SEL 0xFF2E2E2E, TEXT
//! 0xFFE8E8E8, MUTED 0xFF9A9A9A, FIELD_BG 0xFF101010, EMBER
//! 0xFFE2482E); a unit test asserts the equality, so palette drift
//! between this crate and the shipped screens is caught, not assumed.
//! The greeter/lock still hardcode those constants — migrating them to
//! read dractheme is M7 debt, not this step.

use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// WCAG AA thresholds enforced by [`Theme::validate`].
pub const CONTRAST_TEXT_MIN: f64 = 4.5;
pub const CONTRAST_ACCENT_MIN: f64 = 3.0;

/// Scale-factor range (`[scale] factor`).
pub const SCALE_MIN: f32 = 0.5;
pub const SCALE_MAX: f32 = 3.0;
/// Corner-radius range in px (`[scale] radius`).
pub const RADIUS_MIN: u32 = 0;
pub const RADIUS_MAX: u32 = 24;
/// Base font-size range in px (`[font] size`).
pub const FONT_SIZE_MIN: u32 = 8;
pub const FONT_SIZE_MAX: u32 = 48;

/// One sRGB colour. Serialises as `"#rrggbb"` (lowercase); parsing
/// accepts either case but requires exactly `#` + 6 hex digits —
/// `#rgb`, `#rrggbbaa`, named colours and a missing `#` are errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Rgb { r, g, b }
    }

    /// Parse `"#rrggbb"` (case-insensitive). Anything else is an error.
    pub fn parse(text: &str) -> Result<Self, String> {
        let hex = text
            .strip_prefix('#')
            .ok_or_else(|| format!("colour {text:?} must start with '#'"))?;
        if hex.len() != 6 {
            return Err(format!(
                "colour {text:?} must be '#rrggbb' (6 hex digits, got {})",
                hex.len()
            ));
        }
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("colour {text:?} contains a non-hex digit"));
        }
        let v = u32::from_str_radix(hex, 16)
            .map_err(|e| format!("colour {text:?} is not valid hex: {e}"))?;
        Ok(Rgb {
            r: ((v >> 16) & 0xFF) as u8,
            g: ((v >> 8) & 0xFF) as u8,
            b: (v & 0xFF) as u8,
        })
    }

    /// `"#rrggbb"` (lowercase) — the canonical serialised form.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// A8R8G8B8 with opaque alpha, for the Pixman/fontdue renderers.
    pub fn to_argb(self) -> u32 {
        0xFF00_0000 | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// WCAG 2.x relative luminance (linearised sRGB).
    pub fn luminance(self) -> f64 {
        fn linear(c: u8) -> f64 {
            let s = c as f64 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }
}

/// WCAG contrast ratio between two colours: 1.0 (identical) to 21.0
/// (black vs white).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (hi, lo) = if a.luminance() >= b.luminance() {
        (a.luminance(), b.luminance())
    } else {
        (b.luminance(), a.luminance())
    };
    (hi + 0.05) / (lo + 0.05)
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Rgb::parse(&text).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

// --- dark defaults (pinned to the greeter/lock constants) ---

fn def_bg() -> Rgb {
    Rgb::new(0x1A, 0x1A, 0x1A)
}
fn def_surface() -> Rgb {
    Rgb::new(0x24, 0x24, 0x24)
}
fn def_selected() -> Rgb {
    Rgb::new(0x2E, 0x2E, 0x2E)
}
fn def_text() -> Rgb {
    Rgb::new(0xE8, 0xE8, 0xE8)
}
fn def_muted() -> Rgb {
    Rgb::new(0x9A, 0x9A, 0x9A)
}
fn def_field() -> Rgb {
    Rgb::new(0x10, 0x10, 0x10)
}
fn def_accent() -> Rgb {
    Rgb::new(0xE2, 0x48, 0x2E)
}
fn def_font_family() -> String {
    "DejaVu Sans".to_string()
}
fn def_font_size() -> u32 {
    14
}
fn def_scale_factor() -> f32 {
    1.0
}
fn def_radius() -> u32 {
    10
}

/// Light / dark mode of a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Dark,
    Light,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Dark
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mode::Dark => f.write_str("dark"),
            Mode::Light => f.write_str("light"),
        }
    }
}

/// The colour palette. Every field has a dark default, so a theme
/// file may override only the colours it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    #[serde(default = "def_bg")]
    pub background: Rgb,
    #[serde(default = "def_surface")]
    pub surface: Rgb,
    #[serde(default = "def_selected")]
    pub selected: Rgb,
    #[serde(default = "def_text")]
    pub text: Rgb,
    #[serde(default = "def_muted")]
    pub muted: Rgb,
    #[serde(default = "def_field")]
    pub field: Rgb,
    #[serde(default = "def_accent")]
    pub accent: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        Palette {
            background: def_bg(),
            surface: def_surface(),
            selected: def_selected(),
            text: def_text(),
            muted: def_muted(),
            field: def_field(),
            accent: def_accent(),
        }
    }
}

/// Font selection. `family` is a family name resolved at render time
/// from a path (DejaVu Sans in this phase, design D8) — never an
/// embedded font, never fontconfig.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Font {
    #[serde(default = "def_font_family")]
    pub family: String,
    #[serde(default = "def_font_size")]
    pub size: u32,
}

impl Default for Font {
    fn default() -> Self {
        Font {
            family: def_font_family(),
            size: def_font_size(),
        }
    }
}

/// UI scale: a multiplier applied to sizes at render time, plus the
/// corner radius (plan §8: rounded 10–12 px).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scale {
    #[serde(default = "def_scale_factor")]
    pub factor: f32,
    #[serde(default = "def_radius")]
    pub radius: u32,
}

impl Default for Scale {
    fn default() -> Self {
        Scale {
            factor: def_scale_factor(),
            radius: def_radius(),
        }
    }
}

/// A whole theme. `name` and `mode` are required; every other field
/// fills from the dark defaults, so a minimal theme file can override
/// just the accent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub palette: Palette,
    #[serde(default)]
    pub font: Font,
    #[serde(default)]
    pub scale: Scale,
}

impl Theme {
    /// The shipped dark theme — palette identical to the greeter/lock
    /// constants (see the `dark_default_matches_greeter` test).
    pub fn dark_default() -> Self {
        Theme {
            name: "dracOS Dark".to_string(),
            mode: Mode::Dark,
            palette: Palette::default(),
            font: Font::default(),
            scale: Scale::default(),
        }
    }

    /// The shipped light theme. Same ember accent; passes the same AA
    /// contrast checks (see the `light_default_validates` test).
    pub fn light_default() -> Self {
        Theme {
            name: "dracOS Light".to_string(),
            mode: Mode::Light,
            palette: Palette {
                background: Rgb::new(0xF5, 0xF5, 0xF2),
                surface: Rgb::new(0xFF, 0xFF, 0xFF),
                selected: Rgb::new(0xE8, 0xE6, 0xE1),
                text: Rgb::new(0x1A, 0x1A, 0x1A),
                muted: Rgb::new(0x5A, 0x5A, 0x5A),
                field: Rgb::new(0xFF, 0xFF, 0xFF),
                accent: def_accent(),
            },
            font: Font::default(),
            scale: Scale::default(),
        }
    }

    /// Parse TOML text, then validate. Any TOML error or validation
    /// failure is `Err` with a human-readable message.
    pub fn from_str(text: &str) -> Result<Self, String> {
        let theme: Theme = toml::from_str(text).map_err(|e| format!("invalid theme TOML: {e}"))?;
        theme.validate()?;
        Ok(theme)
    }

    /// Read + parse + validate a theme file.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read theme {}: {e}", path.display()))?;
        Theme::from_str(&text)
    }

    /// Serialise back to TOML (round-trips through [`Theme::from_str`]).
    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|e| format!("cannot serialise theme: {e}"))
    }

    /// Fail-closed validation: ranges + WCAG AA contrast. Called by
    /// `from_str`/`from_file`; callers that build a `Theme` by hand
    /// must call it themselves.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("theme name must not be empty".to_string());
        }
        if !(SCALE_MIN..=SCALE_MAX).contains(&self.scale.factor) || !self.scale.factor.is_finite() {
            return Err(format!(
                "scale factor {} out of range {SCALE_MIN}..={SCALE_MAX}",
                self.scale.factor
            ));
        }
        if self.scale.radius > RADIUS_MAX {
            return Err(format!(
                "corner radius {} out of range {RADIUS_MIN}..={RADIUS_MAX}",
                self.scale.radius
            ));
        }
        if !(FONT_SIZE_MIN..=FONT_SIZE_MAX).contains(&self.font.size) {
            return Err(format!(
                "font size {} out of range {FONT_SIZE_MIN}..={FONT_SIZE_MAX}",
                self.font.size
            ));
        }
        if self.font.family.trim().is_empty() {
            return Err("font family must not be empty".to_string());
        }
        let p = &self.palette;
        let text_bg = contrast_ratio(p.text, p.background);
        if text_bg < CONTRAST_TEXT_MIN {
            return Err(format!(
                "text on background contrast {text_bg:.2} < {CONTRAST_TEXT_MIN} (AA)"
            ));
        }
        let muted_bg = contrast_ratio(p.muted, p.background);
        if muted_bg < CONTRAST_TEXT_MIN {
            return Err(format!(
                "muted on background contrast {muted_bg:.2} < {CONTRAST_TEXT_MIN} (AA)"
            ));
        }
        let text_surface = contrast_ratio(p.text, p.surface);
        if text_surface < CONTRAST_TEXT_MIN {
            return Err(format!(
                "text on surface contrast {text_surface:.2} < {CONTRAST_TEXT_MIN} (AA)"
            ));
        }
        let accent_bg = contrast_ratio(p.accent, p.background);
        if accent_bg < CONTRAST_ACCENT_MIN {
            return Err(format!(
                "accent on background contrast {accent_bg:.2} < {CONTRAST_ACCENT_MIN}"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Rgb ---

    #[test]
    fn rgb_parse_ok_and_case_insensitive() {
        assert_eq!(Rgb::parse("#e2482e").unwrap(), Rgb::new(0xE2, 0x48, 0x2E));
        assert_eq!(Rgb::parse("#E2482E").unwrap(), Rgb::new(0xE2, 0x48, 0x2E));
        assert_eq!(Rgb::parse("#1a1a1a").unwrap(), Rgb::new(0x1A, 0x1A, 0x1A));
    }

    #[test]
    fn rgb_parse_rejects_bad_forms() {
        for bad in ["e2482e", "#e24", "#e2482e00", "#e2482g", "#", "red", ""] {
            assert!(Rgb::parse(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn rgb_hex_and_argb_round_trip() {
        let c = Rgb::new(0xE2, 0x48, 0x2E);
        assert_eq!(c.to_hex(), "#e2482e");
        assert_eq!(c.to_argb(), 0xFFE2482E);
        assert_eq!(Rgb::parse(&c.to_hex()).unwrap(), c);
        assert_eq!(Rgb::new(0x1A, 0x1A, 0x1A).to_argb(), 0xFF1A1A1A);
    }

    #[test]
    fn contrast_ratio_known_values() {
        let black = Rgb::new(0, 0, 0);
        let white = Rgb::new(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(black, black) - 1.0).abs() < 0.001);
        // Symmetric: order must not matter.
        let ember = Rgb::new(0xE2, 0x48, 0x2E);
        let dark = Rgb::new(0x1A, 0x1A, 0x1A);
        assert!((contrast_ratio(ember, dark) - contrast_ratio(dark, ember)).abs() < 0.001);
    }

    // --- defaults ---

    #[test]
    fn dark_default_validates() {
        Theme::dark_default().validate().unwrap();
    }

    #[test]
    fn light_default_validates() {
        Theme::light_default().validate().unwrap();
    }

    #[test]
    fn dark_default_matches_greeter_constants() {
        // Pinned to the greeter/lock constants (dracgreeter BG/EMBER/
        // CARD/ROW_SEL/TEXT/MUTED/FIELD_BG, draclock same palette).
        // If this test fails, the theme crate and the shipped screens
        // have drifted — fix the drift, do not relax the test.
        let p = &Theme::dark_default().palette;
        assert_eq!(p.background.to_argb(), 0xFF1A1A1A);
        assert_eq!(p.surface.to_argb(), 0xFF242424);
        assert_eq!(p.selected.to_argb(), 0xFF2E2E2E);
        assert_eq!(p.text.to_argb(), 0xFFE8E8E8);
        assert_eq!(p.muted.to_argb(), 0xFF9A9A9A);
        assert_eq!(p.field.to_argb(), 0xFF101010);
        assert_eq!(p.accent.to_argb(), 0xFFE2482E);
    }

    #[test]
    fn light_default_shares_the_ember_accent() {
        assert_eq!(
            Theme::light_default().palette.accent,
            Theme::dark_default().palette.accent
        );
    }

    // --- parsing ---

    #[test]
    fn parse_minimal_theme_fills_dark_defaults() {
        let t = Theme::from_str("name = \"Custom\"\nmode = \"dark\"\n").unwrap();
        assert_eq!(t.name, "Custom");
        assert_eq!(t.mode, Mode::Dark);
        assert_eq!(t.palette, Theme::dark_default().palette);
        assert_eq!(t.font.size, 14);
        assert_eq!(t.scale.factor, 1.0);
        assert_eq!(t.scale.radius, 10);
    }

    #[test]
    fn parse_accent_override_only() {
        let t =
            Theme::from_str("name = \"Blue\"\nmode = \"dark\"\n[palette]\naccent = \"#2e6fe2\"\n")
                .unwrap();
        assert_eq!(t.palette.accent, Rgb::new(0x2E, 0x6F, 0xE2));
        assert_eq!(t.palette.background, def_bg());
    }

    #[test]
    fn parse_full_theme_and_round_trip() {
        let text = "name = \"dracOS Dark\"\nmode = \"dark\"\n\
            [palette]\nbackground = \"#1a1a1a\"\nsurface = \"#242424\"\n\
            selected = \"#2e2e2e\"\ntext = \"#e8e8e8\"\nmuted = \"#9a9a9a\"\n\
            field = \"#101010\"\naccent = \"#e2482e\"\n\
            [font]\nfamily = \"DejaVu Sans\"\nsize = 14\n\
            [scale]\nfactor = 1.0\nradius = 10\n";
        let t = Theme::from_str(text).unwrap();
        assert_eq!(t, Theme::dark_default());
        let back = Theme::from_str(&t.to_toml().unwrap()).unwrap();
        assert_eq!(back, t);
        // The light default round-trips too.
        let light = Theme::light_default();
        assert_eq!(Theme::from_str(&light.to_toml().unwrap()).unwrap(), light);
    }

    #[test]
    fn parse_rejects_bad_colour() {
        let bad = "name = \"X\"\nmode = \"dark\"\n[palette]\naccent = \"red\"\n";
        assert!(Theme::from_str(bad).is_err());
        let bad2 = "name = \"X\"\nmode = \"dark\"\n[palette]\nbackground = \"#12345\"\n";
        assert!(Theme::from_str(bad2).is_err());
    }

    #[test]
    fn parse_rejects_bad_mode() {
        let bad = "name = \"X\"\nmode = \"sepia\"\n";
        assert!(Theme::from_str(bad).is_err());
    }

    #[test]
    fn parse_rejects_unknown_keys() {
        // A typo'd key must be an error, never silently ignored.
        let bad = "name = \"X\"\nmode = \"dark\"\naccentt = \"#e2482e\"\n";
        assert!(Theme::from_str(bad).is_err());
        let bad2 = "name = \"X\"\nmode = \"dark\"\n[palette]\naccnt = \"#e2482e\"\n";
        assert!(Theme::from_str(bad2).is_err());
        let bad3 = "name = \"X\"\nmode = \"dark\"\n[widgit]\nfoo = 1\n";
        assert!(Theme::from_str(bad3).is_err());
    }

    #[test]
    fn parse_rejects_invalid_toml() {
        assert!(Theme::from_str("name = ").is_err());
        assert!(Theme::from_str("[palette\n").is_err());
        assert!(Theme::from_str("").is_err());
    }

    #[test]
    fn parse_rejects_missing_name() {
        assert!(Theme::from_str("mode = \"dark\"\n").is_err());
    }

    // --- validation ranges ---

    #[test]
    fn validate_rejects_out_of_range_scale() {
        let mut t = Theme::dark_default();
        t.scale.factor = 0.4;
        assert!(t.validate().is_err());
        t.scale.factor = 3.1;
        assert!(t.validate().is_err());
        t.scale.factor = 0.5;
        t.validate().unwrap();
        t.scale.factor = 3.0;
        t.validate().unwrap();
    }

    #[test]
    fn validate_rejects_out_of_range_radius() {
        let mut t = Theme::dark_default();
        t.scale.radius = 25;
        assert!(t.validate().is_err());
        t.scale.radius = 24;
        t.validate().unwrap();
        t.scale.radius = 0;
        t.validate().unwrap();
    }

    #[test]
    fn validate_rejects_out_of_range_font_size() {
        let mut t = Theme::dark_default();
        t.font.size = 7;
        assert!(t.validate().is_err());
        t.font.size = 49;
        assert!(t.validate().is_err());
        t.font.size = 8;
        t.validate().unwrap();
        t.font.size = 48;
        t.validate().unwrap();
    }

    #[test]
    fn validate_rejects_empty_name_and_font() {
        let mut t = Theme::dark_default();
        t.name = "   ".to_string();
        assert!(t.validate().is_err());
        let mut t = Theme::dark_default();
        t.font.family = String::new();
        assert!(t.validate().is_err());
    }

    #[test]
    fn validate_rejects_low_contrast() {
        // Muted identical to the background: unreadable.
        let mut t = Theme::dark_default();
        t.palette.muted = t.palette.background;
        assert!(t.validate().is_err());
        // Text identical to the background: invisible.
        let mut t = Theme::dark_default();
        t.palette.text = t.palette.background;
        assert!(t.validate().is_err());
        // Text identical to the surface: invisible on cards.
        let mut t = Theme::dark_default();
        t.palette.text = t.palette.surface;
        assert!(t.validate().is_err());
    }

    #[test]
    fn validate_rejects_pale_accent_on_light() {
        // A near-white accent on the light background is not a
        // visible accent at all.
        let mut t = Theme::light_default();
        t.palette.accent = Rgb::new(0xF0, 0xF0, 0xF0);
        assert!(t.validate().is_err());
    }

    // --- files ---

    #[test]
    fn from_file_round_trip_and_missing_file() {
        let dir = std::env::temp_dir().join("dractheme-test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("custom.toml");
        fs::write(&path, Theme::light_default().to_toml().unwrap()).unwrap();
        assert_eq!(Theme::from_file(&path).unwrap(), Theme::light_default());
        assert!(Theme::from_file(&dir.join("no-such-theme.toml")).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn shipped_theme_files_parse_and_match_defaults() {
        // The files installed to /usr/share/dracos/themes/ must parse
        // and equal the built-in defaults — a stale shipped file is a
        // real bug, not a cosmetic one.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let dark = Theme::from_file(&root.join("etc/themes/dracos-dark.toml")).unwrap();
        assert_eq!(dark, Theme::dark_default());
        let light = Theme::from_file(&root.join("etc/themes/dracos-light.toml")).unwrap();
        assert_eq!(light, Theme::light_default());
    }
}
