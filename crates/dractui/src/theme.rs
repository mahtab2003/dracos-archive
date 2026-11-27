//! Colour + theme: the dracOS §8 palette in terminal form.
//!
//! Colours are ANSI 256-palette indices. In 16-colour mode they are
//! mapped down by [`Color::ansi16`]; with `NO_COLOR` set no SGR
//! sequences are emitted at all.

/// A terminal colour: default, an ANSI 256-palette index, or an RGB
/// triple (quantised to the 256 cube on output).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// The terminal's default foreground/background.
    Default,
    /// ANSI 256-colour palette index (0-255).
    Ansi(u8),
    /// True-colour value; quantised to the 6x6x6 cube when the
    /// terminal only speaks 256 colours.
    Rgb(u8, u8, u8),
}

impl Color {
    /// Map this colour to one of the 16 base ANSI colours (0-15).
    /// 256-cube colours map by dominant channel; greys map by
    /// brightness. This is an approximation, documented as such:
    /// 16-colour terminals cannot show the §8 palette exactly.
    pub fn ansi16(self) -> u8 {
        match self {
            Color::Default => 7,
            Color::Ansi(n) => {
                if n < 16 {
                    return n;
                }
                if (232..=255).contains(&n) {
                    // Greyscale ramp: dark -> black, mid -> bright
                    // black, light -> white.
                    return if n < 238 {
                        0
                    } else if n < 244 {
                        8
                    } else if n < 250 {
                        7
                    } else {
                        15
                    };
                }
                // 6x6x6 cube: 16 + 36r + 6g + b.
                let c = n - 16;
                let r = c / 36;
                let g = (c % 36) / 6;
                let b = c % 6;
                let bit = |v: u8| if v >= 3 { 1 } else { 0 };
                let bright = r >= 3 || g >= 3 || b >= 3;
                let base = bit(r) | (bit(g) << 1) | (bit(b) << 2);
                if bright {
                    8 + base
                } else {
                    base
                }
            }
            Color::Rgb(r, g, b) => {
                // Quantise to the cube, then reuse the cube mapping.
                let q = |v: u8| (v as u16 * 5 / 255) as u8;
                Color::Ansi(16 + 36 * q(r) + 6 * q(g) + q(b)).ansi16()
            }
        }
    }

    /// The 256-palette index this colour renders as (RGB quantised).
    pub fn ansi256(self) -> Option<u8> {
        match self {
            Color::Default => None,
            Color::Ansi(n) => Some(n),
            Color::Rgb(r, g, b) => {
                let q = |v: u8| (v as u16 * 5 / 255) as u8;
                Some(16 + 36 * q(r) + 6 * q(g) + q(b))
            }
        }
    }
}

/// How much colour the terminal speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    /// `NO_COLOR` is set: no SGR sequences at all.
    NoColor,
    /// 16 colours (TERM `linux`, `vt100`, …).
    Ansi16,
    /// 256 colours (TERM `xterm-256color`, `screen-256color`, …).
    Ansi256,
}

/// A complete theme: every colour a widget needs, so apps never
/// hard-code a palette index.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub fg: Color,
    pub bg: Color,
    /// Dimmed text (secondary labels, help text).
    pub dim: Color,
    /// The §8 ember-red accent.
    pub accent: Color,
    /// Text drawn on the accent colour.
    pub on_accent: Color,
    /// Borders and dividers.
    pub border: Color,
    /// Selected row background / foreground.
    pub sel_bg: Color,
    pub sel_fg: Color,
    /// Header/status-bar background / foreground.
    pub bar_bg: Color,
    pub bar_fg: Color,
    pub error: Color,
    pub ok: Color,
    pub warning: Color,
}

impl Theme {
    /// Dark-first §8 theme: deep charcoal surfaces, ember-red accent.
    pub const fn dark() -> Theme {
        Theme {
            name: "dark",
            fg: Color::Ansi(252),
            bg: Color::Ansi(234),
            dim: Color::Ansi(244),
            accent: Color::Ansi(167),
            on_accent: Color::Ansi(231),
            border: Color::Ansi(238),
            sel_bg: Color::Ansi(167),
            sel_fg: Color::Ansi(231),
            bar_bg: Color::Ansi(236),
            bar_fg: Color::Ansi(252),
            error: Color::Ansi(196),
            ok: Color::Ansi(114),
            warning: Color::Ansi(221),
        }
    }

    /// Light theme: paper surfaces, dark ink, same ember accent.
    /// Must pass contrast AA (checked by the gate's screenshot pass).
    pub const fn light() -> Theme {
        Theme {
            name: "light",
            fg: Color::Ansi(235),
            bg: Color::Ansi(255),
            dim: Color::Ansi(242),
            accent: Color::Ansi(160),
            on_accent: Color::Ansi(231),
            border: Color::Ansi(250),
            sel_bg: Color::Ansi(160),
            sel_fg: Color::Ansi(231),
            bar_bg: Color::Ansi(250),
            bar_fg: Color::Ansi(235),
            error: Color::Ansi(160),
            ok: Color::Ansi(28),
            warning: Color::Ansi(130),
        }
    }

    /// High-contrast theme (§5W accessibility): black, white, yellow.
    pub const fn high_contrast() -> Theme {
        Theme {
            name: "high-contrast",
            fg: Color::Ansi(15),
            bg: Color::Ansi(0),
            dim: Color::Ansi(7),
            accent: Color::Ansi(11),
            on_accent: Color::Ansi(0),
            border: Color::Ansi(15),
            sel_bg: Color::Ansi(11),
            sel_fg: Color::Ansi(0),
            bar_bg: Color::Ansi(15),
            bar_fg: Color::Ansi(0),
            error: Color::Ansi(9),
            ok: Color::Ansi(10),
            warning: Color::Ansi(11),
        }
    }

    /// Pick the theme from `DRAC_TUI_THEME` (`dark` default,
    /// `light`, `high-contrast`). Unknown values fall back to dark
    /// rather than failing — a theme typo must not brick the UI.
    pub fn from_env() -> Theme {
        match std::env::var("DRAC_TUI_THEME")
            .unwrap_or_default()
            .to_lowercase()
            .as_str()
        {
            "light" => Theme::light(),
            "high-contrast" | "high_contrast" | "hc" => Theme::high_contrast(),
            _ => Theme::dark(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi16_passthrough_and_grey() {
        assert_eq!(Color::Ansi(5).ansi16(), 5);
        assert_eq!(Color::Ansi(15).ansi16(), 15);
        assert_eq!(Color::Ansi(232).ansi16(), 0);
        assert_eq!(Color::Ansi(255).ansi16(), 15);
    }

    #[test]
    fn ansi16_cube_red_is_bright_red() {
        // 196 = cube red (5,0,0) -> bright red (9).
        assert_eq!(Color::Ansi(196).ansi16(), 9);
        // 21 = cube blue (0,0,5) -> bright blue (12).
        assert_eq!(Color::Ansi(21).ansi16(), 12);
        // 34 = cube (0,3,0) -> bright green (10).
        assert_eq!(Color::Ansi(34).ansi16(), 10);
    }

    #[test]
    fn rgb_quantises_to_cube() {
        assert_eq!(Color::Rgb(255, 0, 0).ansi256(), Some(196));
        assert_eq!(Color::Rgb(0, 0, 0).ansi256(), Some(16));
        assert_eq!(Color::Default.ansi256(), None);
    }

    #[test]
    fn theme_from_env_unknown_falls_back_to_dark() {
        std::env::set_var("DRAC_TUI_THEME", "banana");
        assert_eq!(Theme::from_env().name, "dark");
        std::env::set_var("DRAC_TUI_THEME", "light");
        assert_eq!(Theme::from_env().name, "light");
        std::env::remove_var("DRAC_TUI_THEME");
    }
}
