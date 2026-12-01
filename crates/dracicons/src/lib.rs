//! `dracicons` — the dracOS icon theme (Phase 13 M1, plan §8).
//!
//! Every icon is a named list of vector shapes (rect / circle / ring /
//! thick line / polygon) in a 64×64 viewBox, rasterised in code with
//! 3×3 supersampling into an ARGB buffer. There are no image files
//! and no copied assets: the glyphs are original dracOS artwork,
//! drawn by the same code that ships them, so they are reviewable
//! and testable like any other source.
//!
//! An icon draws in two shades only: foreground (the theme accent,
//! ember) and background (the tile colour, used for cutouts — a
//! `bg` shape is drawn after the `fg` shapes, in the background
//! colour, so it erases part of a foreground shape). A tile is the
//! theme `field` colour; every glyph stays inside the [8,56] box so
//! the 4 px tile corners stay tile-coloured (the dracdesk pixel
//! tests depend on it).
//!
//! Rules:
//! * `draw_icon` returns `None` for an unknown name or an invalid
//!   size (0, or over `MAX_SIZE`) — never a blank tile pretending
//!   to be an icon. The caller falls back to the letter tile.
//! * Names are lowercase kebab-case, sorted in `ICONS`.
//! * No I/O, no allocation beyond the returned buffer.

/// Maximum icon size in pixels (a caller asking for more gets `None`).
pub const MAX_SIZE: u32 = 512;
/// ViewBox side in units (all shape coordinates live in 0..64).
pub const VIEWBOX: f32 = 64.0;
/// Supersampling factor per axis (3×3 = 9 samples per pixel).
const SS: u32 = 3;

/// One vector shape, in viewBox coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    /// Filled axis-aligned rectangle: top-left `(x, y)`, size `w`×`h`.
    Rect { x: f32, y: f32, w: f32, h: f32 },
    /// Filled circle: centre `(cx, cy)`, radius `r`.
    Circle { cx: f32, cy: f32, r: f32 },
    /// Circle outline: centre `(cx, cy)`, radius `r`, stroke width `w`.
    Ring { cx: f32, cy: f32, r: f32, w: f32 },
    /// Thick straight segment with round caps, stroke width `w`.
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        w: f32,
    },
    /// Filled polygon (even-odd rule), vertices in viewBox coordinates.
    Poly { pts: &'static [(f32, f32)] },
}

/// One icon: `fg` shapes draw in the foreground colour, `bg` shapes
/// cut out in the background colour (drawn after `fg`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconDef {
    pub name: &'static str,
    pub fg: &'static [Op],
    pub bg: &'static [Op],
}

// -- Icon definitions (sorted by name) ---------------------------------

const ABOUT_FG: &[Op] = &[
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 22.0,
        w: 4.0,
    },
    Op::Circle {
        cx: 32.0,
        cy: 24.0,
        r: 3.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 30.0,
        x1: 32.0,
        y1: 44.0,
        w: 4.0,
    },
];
const APP_FG: &[Op] = &[
    Op::Rect {
        x: 12.0,
        y: 12.0,
        w: 16.0,
        h: 16.0,
    },
    Op::Rect {
        x: 36.0,
        y: 12.0,
        w: 16.0,
        h: 16.0,
    },
    Op::Rect {
        x: 12.0,
        y: 36.0,
        w: 16.0,
        h: 16.0,
    },
    Op::Rect {
        x: 36.0,
        y: 36.0,
        w: 16.0,
        h: 16.0,
    },
];
const ARCHIVE_FG: &[Op] = &[
    Op::Rect {
        x: 10.0,
        y: 16.0,
        w: 44.0,
        h: 6.0,
    },
    Op::Rect {
        x: 12.0,
        y: 24.0,
        w: 40.0,
        h: 28.0,
    },
];
const ARCHIVE_BG: &[Op] = &[Op::Line {
    x0: 32.0,
    y0: 24.0,
    x1: 32.0,
    y1: 52.0,
    w: 3.0,
}];
const BACKUP_FG: &[Op] = &[
    Op::Circle {
        cx: 24.0,
        cy: 36.0,
        r: 10.0,
    },
    Op::Circle {
        cx: 36.0,
        cy: 30.0,
        r: 12.0,
    },
    Op::Circle {
        cx: 44.0,
        cy: 38.0,
        r: 8.0,
    },
    Op::Rect {
        x: 16.0,
        y: 36.0,
        w: 36.0,
        h: 14.0,
    },
];
const BACKUP_BG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 44.0,
        x1: 32.0,
        y1: 26.0,
        w: 4.0,
    },
    Op::Line {
        x0: 26.0,
        y0: 32.0,
        x1: 32.0,
        y1: 26.0,
        w: 4.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 32.0,
        x1: 32.0,
        y1: 26.0,
        w: 4.0,
    },
];
const BATTERY_FG: &[Op] = &[
    Op::Rect {
        x: 12.0,
        y: 24.0,
        w: 38.0,
        h: 16.0,
    },
    Op::Rect {
        x: 50.0,
        y: 28.0,
        w: 6.0,
        h: 8.0,
    },
];
const BATTERY_BG: &[Op] = &[Op::Rect {
    x: 16.0,
    y: 28.0,
    w: 20.0,
    h: 8.0,
}];
const BLUETOOTH_FG: &[Op] = &[
    Op::Poly {
        pts: &[(32.0, 12.0), (46.0, 32.0), (32.0, 32.0)],
    },
    Op::Poly {
        pts: &[(32.0, 52.0), (18.0, 32.0), (32.0, 32.0)],
    },
];
const CALCULATOR_FG: &[Op] = &[Op::Rect {
    x: 16.0,
    y: 10.0,
    w: 32.0,
    h: 44.0,
}];
const CALCULATOR_BG: &[Op] = &[
    Op::Rect {
        x: 21.0,
        y: 15.0,
        w: 22.0,
        h: 8.0,
    },
    Op::Rect {
        x: 21.0,
        y: 28.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 29.0,
        y: 28.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 37.0,
        y: 28.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 21.0,
        y: 36.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 29.0,
        y: 36.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 37.0,
        y: 36.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 21.0,
        y: 44.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 29.0,
        y: 44.0,
        w: 6.0,
        h: 5.0,
    },
    Op::Rect {
        x: 37.0,
        y: 44.0,
        w: 6.0,
        h: 5.0,
    },
];
const CALENDAR_FG: &[Op] = &[
    Op::Rect {
        x: 12.0,
        y: 16.0,
        w: 40.0,
        h: 38.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 10.0,
        x1: 22.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 42.0,
        y0: 10.0,
        x1: 42.0,
        y1: 18.0,
        w: 4.0,
    },
];
const CALENDAR_BG: &[Op] = &[
    Op::Rect {
        x: 12.0,
        y: 16.0,
        w: 40.0,
        h: 9.0,
    },
    Op::Rect {
        x: 18.0,
        y: 30.0,
        w: 5.0,
        h: 5.0,
    },
    Op::Rect {
        x: 28.0,
        y: 30.0,
        w: 5.0,
        h: 5.0,
    },
    Op::Rect {
        x: 38.0,
        y: 30.0,
        w: 5.0,
        h: 5.0,
    },
    Op::Rect {
        x: 18.0,
        y: 40.0,
        w: 5.0,
        h: 5.0,
    },
    Op::Rect {
        x: 28.0,
        y: 40.0,
        w: 5.0,
        h: 5.0,
    },
    Op::Rect {
        x: 38.0,
        y: 40.0,
        w: 5.0,
        h: 5.0,
    },
];
const CHECK_FG: &[Op] = &[
    Op::Line {
        x0: 14.0,
        y0: 32.0,
        x1: 28.0,
        y1: 46.0,
        w: 5.0,
    },
    Op::Line {
        x0: 28.0,
        y0: 46.0,
        x1: 52.0,
        y1: 18.0,
        w: 5.0,
    },
];
const CLIPBOARD_FG: &[Op] = &[
    Op::Rect {
        x: 16.0,
        y: 12.0,
        w: 32.0,
        h: 40.0,
    },
    Op::Rect {
        x: 26.0,
        y: 8.0,
        w: 12.0,
        h: 8.0,
    },
];
const CLIPBOARD_BG: &[Op] = &[
    Op::Line {
        x0: 22.0,
        y0: 26.0,
        x1: 42.0,
        y1: 26.0,
        w: 3.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 34.0,
        x1: 42.0,
        y1: 34.0,
        w: 3.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 42.0,
        x1: 36.0,
        y1: 42.0,
        w: 3.0,
    },
];
const CLOCK_FG: &[Op] = &[
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 22.0,
        w: 4.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 32.0,
        x1: 32.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 32.0,
        x1: 42.0,
        y1: 36.0,
        w: 4.0,
    },
];
const CONTACTS_FG: &[Op] = &[Op::Rect {
    x: 10.0,
    y: 16.0,
    w: 44.0,
    h: 32.0,
}];
const CONTACTS_BG: &[Op] = &[
    Op::Circle {
        cx: 26.0,
        cy: 28.0,
        r: 6.0,
    },
    Op::Rect {
        x: 18.0,
        y: 36.0,
        w: 16.0,
        h: 10.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 24.0,
        x1: 48.0,
        y1: 24.0,
        w: 3.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 32.0,
        x1: 48.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 40.0,
        x1: 46.0,
        y1: 40.0,
        w: 3.0,
    },
];
const DISK_FG: &[Op] = &[Op::Rect {
    x: 10.0,
    y: 20.0,
    w: 44.0,
    h: 24.0,
}];
const DISK_BG: &[Op] = &[
    Op::Line {
        x0: 16.0,
        y0: 32.0,
        x1: 36.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Circle {
        cx: 46.0,
        cy: 32.0,
        r: 3.0,
    },
];
const DISPLAY_FG: &[Op] = &[
    Op::Rect {
        x: 10.0,
        y: 14.0,
        w: 44.0,
        h: 32.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 46.0,
        x1: 32.0,
        y1: 52.0,
        w: 4.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 52.0,
        x1: 42.0,
        y1: 52.0,
        w: 4.0,
    },
];
const DISPLAY_BG: &[Op] = &[Op::Rect {
    x: 14.0,
    y: 18.0,
    w: 36.0,
    h: 24.0,
}];
const DOCUMENT_FG: &[Op] = &[Op::Poly {
    pts: &[
        (16.0, 8.0),
        (40.0, 8.0),
        (50.0, 18.0),
        (50.0, 56.0),
        (16.0, 56.0),
    ],
}];
const DOCUMENT_BG: &[Op] = &[
    Op::Poly {
        pts: &[(40.0, 8.0), (50.0, 18.0), (40.0, 18.0)],
    },
    Op::Line {
        x0: 22.0,
        y0: 28.0,
        x1: 44.0,
        y1: 28.0,
        w: 3.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 36.0,
        x1: 44.0,
        y1: 36.0,
        w: 3.0,
    },
    Op::Line {
        x0: 22.0,
        y0: 44.0,
        x1: 38.0,
        y1: 44.0,
        w: 3.0,
    },
];
/// Pencil body + tip (shared by `editor` and `edit`).
const PENCIL_FG: &[Op] = &[Op::Poly {
    pts: &[
        (14.0, 50.0),
        (14.0, 38.0),
        (38.0, 14.0),
        (50.0, 14.0),
        (50.0, 26.0),
        (26.0, 50.0),
    ],
}];
const PENCIL_BG: &[Op] = &[Op::Poly {
    pts: &[(14.0, 50.0), (26.0, 50.0), (14.0, 38.0)],
}];
const FILE_FG: &[Op] = &[Op::Rect {
    x: 20.0,
    y: 10.0,
    w: 24.0,
    h: 44.0,
}];
const FILE_BG: &[Op] = &[Op::Poly {
    pts: &[(36.0, 10.0), (44.0, 18.0), (36.0, 18.0)],
}];
const FILES_FG: &[Op] = &[Op::Poly {
    pts: &[
        (10.0, 20.0),
        (26.0, 20.0),
        (30.0, 26.0),
        (54.0, 26.0),
        (54.0, 52.0),
        (10.0, 52.0),
    ],
}];
const FONT_FG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 12.0,
        x1: 18.0,
        y1: 52.0,
        w: 5.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 12.0,
        x1: 46.0,
        y1: 52.0,
        w: 5.0,
    },
    Op::Line {
        x0: 24.0,
        y0: 38.0,
        x1: 40.0,
        y1: 38.0,
        w: 4.0,
    },
];
const HOME_FG: &[Op] = &[Op::Poly {
    pts: &[
        (10.0, 34.0),
        (32.0, 14.0),
        (54.0, 34.0),
        (48.0, 34.0),
        (48.0, 54.0),
        (16.0, 54.0),
        (16.0, 34.0),
    ],
}];
const HOME_BG: &[Op] = &[Op::Rect {
    x: 28.0,
    y: 40.0,
    w: 8.0,
    h: 14.0,
}];
const IMAGE_FG: &[Op] = &[
    Op::Poly {
        pts: &[
            (10.0, 52.0),
            (26.0, 24.0),
            (34.0, 38.0),
            (40.0, 28.0),
            (54.0, 52.0),
        ],
    },
    Op::Circle {
        cx: 44.0,
        cy: 20.0,
        r: 5.0,
    },
];
const KEYCHAIN_FG: &[Op] = &[
    Op::Circle {
        cx: 22.0,
        cy: 22.0,
        r: 10.0,
    },
    Op::Line {
        x0: 29.0,
        y0: 29.0,
        x1: 50.0,
        y1: 50.0,
        w: 5.0,
    },
    Op::Line {
        x0: 40.0,
        y0: 40.0,
        x1: 40.0,
        y1: 48.0,
        w: 4.0,
    },
    Op::Line {
        x0: 48.0,
        y0: 48.0,
        x1: 48.0,
        y1: 54.0,
        w: 4.0,
    },
];
const KEYCHAIN_BG: &[Op] = &[Op::Circle {
    cx: 22.0,
    cy: 22.0,
    r: 5.0,
}];
const LOCK_FG: &[Op] = &[
    Op::Rect {
        x: 18.0,
        y: 28.0,
        w: 28.0,
        h: 26.0,
    },
    Op::Ring {
        cx: 32.0,
        cy: 24.0,
        r: 10.0,
        w: 4.0,
    },
];
const LOG_FG: &[Op] = &[Op::Rect {
    x: 14.0,
    y: 10.0,
    w: 36.0,
    h: 44.0,
}];
const LOG_BG: &[Op] = &[
    Op::Line {
        x0: 20.0,
        y0: 22.0,
        x1: 44.0,
        y1: 22.0,
        w: 3.0,
    },
    Op::Line {
        x0: 20.0,
        y0: 30.0,
        x1: 44.0,
        y1: 30.0,
        w: 3.0,
    },
    Op::Line {
        x0: 20.0,
        y0: 38.0,
        x1: 36.0,
        y1: 38.0,
        w: 3.0,
    },
    Op::Line {
        x0: 20.0,
        y0: 46.0,
        x1: 30.0,
        y1: 46.0,
        w: 3.0,
    },
];
const MAIL_FG: &[Op] = &[Op::Rect {
    x: 10.0,
    y: 16.0,
    w: 44.0,
    h: 32.0,
}];
const MAIL_BG: &[Op] = &[
    Op::Line {
        x0: 10.0,
        y0: 16.0,
        x1: 32.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Line {
        x0: 54.0,
        y0: 16.0,
        x1: 32.0,
        y1: 32.0,
        w: 3.0,
    },
];
const MEDIA_FG: &[Op] = &[
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 22.0,
        w: 4.0,
    },
    Op::Poly {
        pts: &[(26.0, 22.0), (26.0, 42.0), (44.0, 32.0)],
    },
];
const MUSIC_FG: &[Op] = &[
    Op::Circle {
        cx: 24.0,
        cy: 44.0,
        r: 7.0,
    },
    Op::Line {
        x0: 31.0,
        y0: 44.0,
        x1: 31.0,
        y1: 16.0,
        w: 4.0,
    },
    Op::Line {
        x0: 31.0,
        y0: 16.0,
        x1: 46.0,
        y1: 20.0,
        w: 4.0,
    },
];
const NETWORK_FG: &[Op] = &[Op::Circle {
    cx: 32.0,
    cy: 32.0,
    r: 22.0,
}];
const NETWORK_BG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 10.0,
        x1: 32.0,
        y1: 54.0,
        w: 3.0,
    },
    Op::Line {
        x0: 10.0,
        y0: 32.0,
        x1: 54.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 14.0,
        w: 3.0,
    },
];
const PLUS_FG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 14.0,
        x1: 32.0,
        y1: 50.0,
        w: 5.0,
    },
    Op::Line {
        x0: 14.0,
        y0: 32.0,
        x1: 50.0,
        y1: 32.0,
        w: 5.0,
    },
];
const POWER_FG: &[Op] = &[
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 20.0,
        w: 5.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 14.0,
        x1: 32.0,
        y1: 32.0,
        w: 5.0,
    },
];
const POWER_BG: &[Op] = &[Op::Rect {
    x: 28.0,
    y: 8.0,
    w: 8.0,
    h: 10.0,
}];
const PRINTER_FG: &[Op] = &[
    Op::Rect {
        x: 20.0,
        y: 8.0,
        w: 24.0,
        h: 14.0,
    },
    Op::Rect {
        x: 14.0,
        y: 26.0,
        w: 36.0,
        h: 18.0,
    },
    Op::Rect {
        x: 20.0,
        y: 38.0,
        w: 24.0,
        h: 14.0,
    },
];
const PRINTER_BG: &[Op] = &[
    Op::Line {
        x0: 20.0,
        y0: 32.0,
        x1: 44.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Line {
        x0: 26.0,
        y0: 44.0,
        x1: 38.0,
        y1: 44.0,
        w: 3.0,
    },
];
const REFRESH_FG: &[Op] = &[
    Op::Line {
        x0: 16.0,
        y0: 22.0,
        x1: 48.0,
        y1: 22.0,
        w: 4.0,
    },
    Op::Poly {
        pts: &[(48.0, 22.0), (40.0, 16.0), (40.0, 28.0)],
    },
    Op::Line {
        x0: 48.0,
        y0: 42.0,
        x1: 16.0,
        y1: 42.0,
        w: 4.0,
    },
    Op::Poly {
        pts: &[(16.0, 42.0), (24.0, 36.0), (24.0, 48.0)],
    },
];
const SAVE_FG: &[Op] = &[Op::Rect {
    x: 12.0,
    y: 12.0,
    w: 40.0,
    h: 40.0,
}];
const SAVE_BG: &[Op] = &[
    Op::Rect {
        x: 20.0,
        y: 12.0,
        w: 24.0,
        h: 14.0,
    },
    Op::Rect {
        x: 20.0,
        y: 30.0,
        w: 24.0,
        h: 16.0,
    },
];
const SCREENSHOT_FG: &[Op] = &[
    Op::Line {
        x0: 10.0,
        y0: 20.0,
        x1: 10.0,
        y1: 10.0,
        w: 4.0,
    },
    Op::Line {
        x0: 10.0,
        y0: 10.0,
        x1: 20.0,
        y1: 10.0,
        w: 4.0,
    },
    Op::Line {
        x0: 54.0,
        y0: 20.0,
        x1: 54.0,
        y1: 10.0,
        w: 4.0,
    },
    Op::Line {
        x0: 54.0,
        y0: 10.0,
        x1: 44.0,
        y1: 10.0,
        w: 4.0,
    },
    Op::Line {
        x0: 10.0,
        y0: 44.0,
        x1: 10.0,
        y1: 54.0,
        w: 4.0,
    },
    Op::Line {
        x0: 10.0,
        y0: 54.0,
        x1: 20.0,
        y1: 54.0,
        w: 4.0,
    },
    Op::Line {
        x0: 54.0,
        y0: 44.0,
        x1: 54.0,
        y1: 54.0,
        w: 4.0,
    },
    Op::Line {
        x0: 54.0,
        y0: 54.0,
        x1: 44.0,
        y1: 54.0,
        w: 4.0,
    },
    Op::Circle {
        cx: 32.0,
        cy: 32.0,
        r: 8.0,
    },
];
const SEARCH_FG: &[Op] = &[
    Op::Ring {
        cx: 28.0,
        cy: 28.0,
        r: 14.0,
        w: 4.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 38.0,
        x1: 52.0,
        y1: 52.0,
        w: 5.0,
    },
];
const SETTINGS_FG: &[Op] = &[
    Op::Ring {
        cx: 32.0,
        cy: 32.0,
        r: 13.0,
        w: 5.0,
    },
    Op::Circle {
        cx: 32.0,
        cy: 32.0,
        r: 5.0,
    },
    Op::Line {
        x0: 49.0,
        y0: 32.0,
        x1: 55.0,
        y1: 32.0,
        w: 4.0,
    },
    Op::Line {
        x0: 44.0,
        y0: 44.0,
        x1: 48.0,
        y1: 48.0,
        w: 4.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 49.0,
        x1: 32.0,
        y1: 55.0,
        w: 4.0,
    },
    Op::Line {
        x0: 20.0,
        y0: 44.0,
        x1: 16.0,
        y1: 48.0,
        w: 4.0,
    },
    Op::Line {
        x0: 15.0,
        y0: 32.0,
        x1: 9.0,
        y1: 32.0,
        w: 4.0,
    },
    Op::Line {
        x0: 20.0,
        y0: 20.0,
        x1: 16.0,
        y1: 16.0,
        w: 4.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 15.0,
        x1: 32.0,
        y1: 9.0,
        w: 4.0,
    },
    Op::Line {
        x0: 44.0,
        y0: 20.0,
        x1: 48.0,
        y1: 16.0,
        w: 4.0,
    },
];
const SOUND_FG: &[Op] = &[
    Op::Poly {
        pts: &[
            (12.0, 26.0),
            (24.0, 26.0),
            (34.0, 16.0),
            (34.0, 48.0),
            (24.0, 38.0),
            (12.0, 38.0),
        ],
    },
    Op::Line {
        x0: 42.0,
        y0: 24.0,
        x1: 48.0,
        y1: 32.0,
        w: 3.0,
    },
    Op::Line {
        x0: 42.0,
        y0: 40.0,
        x1: 48.0,
        y1: 32.0,
        w: 3.0,
    },
];
const STAR_FG: &[Op] = &[Op::Poly {
    pts: &[
        (32.0, 10.0),
        (37.0, 25.0),
        (53.0, 25.0),
        (40.0, 35.0),
        (45.0, 50.0),
        (32.0, 41.0),
        (19.0, 50.0),
        (24.0, 35.0),
        (11.0, 25.0),
        (27.0, 25.0),
    ],
}];
const STORE_FG: &[Op] = &[
    Op::Poly {
        pts: &[(18.0, 26.0), (46.0, 26.0), (50.0, 52.0), (14.0, 52.0)],
    },
    Op::Line {
        x0: 24.0,
        y0: 26.0,
        x1: 24.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 40.0,
        y0: 26.0,
        x1: 40.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 24.0,
        y0: 18.0,
        x1: 40.0,
        y1: 18.0,
        w: 4.0,
    },
];
const TASK_MANAGER_FG: &[Op] = &[
    Op::Rect {
        x: 14.0,
        y: 32.0,
        w: 8.0,
        h: 20.0,
    },
    Op::Rect {
        x: 28.0,
        y: 22.0,
        w: 8.0,
        h: 30.0,
    },
    Op::Rect {
        x: 42.0,
        y: 12.0,
        w: 8.0,
        h: 40.0,
    },
];
const TERMINAL_FG: &[Op] = &[Op::Rect {
    x: 10.0,
    y: 14.0,
    w: 44.0,
    h: 36.0,
}];
const TERMINAL_BG: &[Op] = &[
    Op::Line {
        x0: 18.0,
        y0: 26.0,
        x1: 24.0,
        y1: 30.0,
        w: 3.0,
    },
    Op::Line {
        x0: 24.0,
        y0: 30.0,
        x1: 18.0,
        y1: 34.0,
        w: 3.0,
    },
    Op::Line {
        x0: 28.0,
        y0: 34.0,
        x1: 38.0,
        y1: 34.0,
        w: 3.0,
    },
];
const TRASH_FG: &[Op] = &[
    Op::Poly {
        pts: &[(14.0, 18.0), (50.0, 18.0), (46.0, 54.0), (18.0, 54.0)],
    },
    Op::Line {
        x0: 12.0,
        y0: 18.0,
        x1: 52.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 26.0,
        y0: 12.0,
        x1: 38.0,
        y1: 12.0,
        w: 4.0,
    },
];
const TRASH_BG: &[Op] = &[
    Op::Line {
        x0: 26.0,
        y0: 28.0,
        x1: 26.0,
        y1: 46.0,
        w: 3.0,
    },
    Op::Line {
        x0: 32.0,
        y0: 28.0,
        x1: 32.0,
        y1: 46.0,
        w: 3.0,
    },
    Op::Line {
        x0: 38.0,
        y0: 28.0,
        x1: 38.0,
        y1: 46.0,
        w: 3.0,
    },
];
const UPDATE_FG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 12.0,
        x1: 32.0,
        y1: 34.0,
        w: 5.0,
    },
    Op::Line {
        x0: 24.0,
        y0: 26.0,
        x1: 32.0,
        y1: 34.0,
        w: 5.0,
    },
    Op::Line {
        x0: 40.0,
        y0: 26.0,
        x1: 32.0,
        y1: 34.0,
        w: 5.0,
    },
    Op::Rect {
        x: 12.0,
        y: 42.0,
        w: 40.0,
        h: 10.0,
    },
];
const USER_FG: &[Op] = &[
    Op::Circle {
        cx: 32.0,
        cy: 24.0,
        r: 10.0,
    },
    Op::Poly {
        pts: &[
            (14.0, 54.0),
            (14.0, 44.0),
            (24.0, 38.0),
            (40.0, 38.0),
            (50.0, 44.0),
            (50.0, 54.0),
        ],
    },
];
const VIDEO_FG: &[Op] = &[
    Op::Rect {
        x: 10.0,
        y: 18.0,
        w: 32.0,
        h: 28.0,
    },
    Op::Poly {
        pts: &[(42.0, 24.0), (56.0, 32.0), (42.0, 40.0)],
    },
];
const WARNING_FG: &[Op] = &[Op::Poly {
    pts: &[(32.0, 10.0), (56.0, 52.0), (8.0, 52.0)],
}];
const WARNING_BG: &[Op] = &[
    Op::Line {
        x0: 32.0,
        y0: 26.0,
        x1: 32.0,
        y1: 40.0,
        w: 4.0,
    },
    Op::Circle {
        cx: 32.0,
        cy: 46.0,
        r: 3.0,
    },
];
const WIFI_FG: &[Op] = &[
    Op::Circle {
        cx: 32.0,
        cy: 48.0,
        r: 4.0,
    },
    Op::Line {
        x0: 24.0,
        y0: 40.0,
        x1: 32.0,
        y1: 32.0,
        w: 4.0,
    },
    Op::Line {
        x0: 40.0,
        y0: 40.0,
        x1: 32.0,
        y1: 32.0,
        w: 4.0,
    },
    Op::Line {
        x0: 18.0,
        y0: 32.0,
        x1: 32.0,
        y1: 18.0,
        w: 4.0,
    },
    Op::Line {
        x0: 46.0,
        y0: 32.0,
        x1: 32.0,
        y1: 18.0,
        w: 4.0,
    },
];

/// The full registry, sorted by name.
pub static ICONS: &[IconDef] = &[
    IconDef {
        name: "about",
        fg: ABOUT_FG,
        bg: &[],
    },
    IconDef {
        name: "app",
        fg: APP_FG,
        bg: &[],
    },
    IconDef {
        name: "archive",
        fg: ARCHIVE_FG,
        bg: ARCHIVE_BG,
    },
    IconDef {
        name: "backup",
        fg: BACKUP_FG,
        bg: BACKUP_BG,
    },
    IconDef {
        name: "battery",
        fg: BATTERY_FG,
        bg: BATTERY_BG,
    },
    IconDef {
        name: "bluetooth",
        fg: BLUETOOTH_FG,
        bg: &[],
    },
    IconDef {
        name: "calculator",
        fg: CALCULATOR_FG,
        bg: CALCULATOR_BG,
    },
    IconDef {
        name: "calendar",
        fg: CALENDAR_FG,
        bg: CALENDAR_BG,
    },
    IconDef {
        name: "check",
        fg: CHECK_FG,
        bg: &[],
    },
    IconDef {
        name: "clipboard",
        fg: CLIPBOARD_FG,
        bg: CLIPBOARD_BG,
    },
    IconDef {
        name: "clock",
        fg: CLOCK_FG,
        bg: &[],
    },
    IconDef {
        name: "contacts",
        fg: CONTACTS_FG,
        bg: CONTACTS_BG,
    },
    IconDef {
        name: "disk",
        fg: DISK_FG,
        bg: DISK_BG,
    },
    IconDef {
        name: "display",
        fg: DISPLAY_FG,
        bg: DISPLAY_BG,
    },
    IconDef {
        name: "document",
        fg: DOCUMENT_FG,
        bg: DOCUMENT_BG,
    },
    IconDef {
        name: "edit",
        fg: PENCIL_FG,
        bg: PENCIL_BG,
    },
    IconDef {
        name: "editor",
        fg: PENCIL_FG,
        bg: PENCIL_BG,
    },
    IconDef {
        name: "file",
        fg: FILE_FG,
        bg: FILE_BG,
    },
    IconDef {
        name: "files",
        fg: FILES_FG,
        bg: &[],
    },
    IconDef {
        name: "font",
        fg: FONT_FG,
        bg: &[],
    },
    IconDef {
        name: "home",
        fg: HOME_FG,
        bg: HOME_BG,
    },
    IconDef {
        name: "image",
        fg: IMAGE_FG,
        bg: &[],
    },
    IconDef {
        name: "keychain",
        fg: KEYCHAIN_FG,
        bg: KEYCHAIN_BG,
    },
    IconDef {
        name: "lock",
        fg: LOCK_FG,
        bg: &[],
    },
    IconDef {
        name: "log",
        fg: LOG_FG,
        bg: LOG_BG,
    },
    IconDef {
        name: "mail",
        fg: MAIL_FG,
        bg: MAIL_BG,
    },
    IconDef {
        name: "media",
        fg: MEDIA_FG,
        bg: &[],
    },
    IconDef {
        name: "music",
        fg: MUSIC_FG,
        bg: &[],
    },
    IconDef {
        name: "network",
        fg: NETWORK_FG,
        bg: NETWORK_BG,
    },
    IconDef {
        name: "plus",
        fg: PLUS_FG,
        bg: &[],
    },
    IconDef {
        name: "power",
        fg: POWER_FG,
        bg: POWER_BG,
    },
    IconDef {
        name: "printer",
        fg: PRINTER_FG,
        bg: PRINTER_BG,
    },
    IconDef {
        name: "refresh",
        fg: REFRESH_FG,
        bg: &[],
    },
    IconDef {
        name: "save",
        fg: SAVE_FG,
        bg: SAVE_BG,
    },
    IconDef {
        name: "screenshot",
        fg: SCREENSHOT_FG,
        bg: &[],
    },
    IconDef {
        name: "search",
        fg: SEARCH_FG,
        bg: &[],
    },
    IconDef {
        name: "settings",
        fg: SETTINGS_FG,
        bg: &[],
    },
    IconDef {
        name: "sound",
        fg: SOUND_FG,
        bg: &[],
    },
    IconDef {
        name: "star",
        fg: STAR_FG,
        bg: &[],
    },
    IconDef {
        name: "store",
        fg: STORE_FG,
        bg: &[],
    },
    IconDef {
        name: "task-manager",
        fg: TASK_MANAGER_FG,
        bg: &[],
    },
    IconDef {
        name: "terminal",
        fg: TERMINAL_FG,
        bg: TERMINAL_BG,
    },
    IconDef {
        name: "trash",
        fg: TRASH_FG,
        bg: TRASH_BG,
    },
    IconDef {
        name: "update",
        fg: UPDATE_FG,
        bg: &[],
    },
    IconDef {
        name: "user",
        fg: USER_FG,
        bg: &[],
    },
    IconDef {
        name: "video",
        fg: VIDEO_FG,
        bg: &[],
    },
    IconDef {
        name: "warning",
        fg: WARNING_FG,
        bg: WARNING_BG,
    },
    IconDef {
        name: "wifi",
        fg: WIFI_FG,
        bg: &[],
    },
];

/// All icon names, sorted.
pub fn icon_names() -> Vec<&'static str> {
    ICONS.iter().map(|d| d.name).collect()
}

/// Look up an icon definition by name.
pub fn icon_def(name: &str) -> Option<&'static IconDef> {
    ICONS.iter().find(|d| d.name == name)
}

// -- Rasteriser ------------------------------------------------------------

fn blend(dst: u32, colour: u32, coverage: u8) -> u32 {
    // Coverage 0..9 over 9 sub-samples; 9 = fully covered.
    if coverage == 0 {
        return dst;
    }
    if coverage >= 9 {
        return colour;
    }
    let a = coverage as u32;
    let inv = 9 - a;
    let mix = |d: u32, c: u32| ((d * inv + c * a) / 9) as u32;
    let da = (dst >> 24) & 0xff;
    let dr = (dst >> 16) & 0xff;
    let dg = (dst >> 8) & 0xff;
    let db = dst & 0xff;
    let ca = (colour >> 24) & 0xff;
    let cr = (colour >> 16) & 0xff;
    let cg = (colour >> 8) & 0xff;
    let cb = colour & 0xff;
    (mix(da, ca) << 24) | (mix(dr, cr) << 16) | (mix(dg, cg) << 8) | mix(db, cb)
}

fn dist_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        ((px - x0) * dx + (py - y0) * dy) / len2
    };
    let t = t.clamp(0.0, 1.0);
    let cx = x0 + t * dx;
    let cy = y0 + t * dy;
    ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
}

fn point_in_poly(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    // Even-odd ray casting to +x.
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) {
            let xint = xi + (y - yi) * (xj - xi) / (yj - yi);
            if xint > x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn op_covers(op: &Op, x: f32, y: f32) -> bool {
    match *op {
        Op::Rect { x: rx, y: ry, w, h } => x >= rx && x < rx + w && y >= ry && y < ry + h,
        Op::Circle { cx, cy, r } => {
            let dx = x - cx;
            let dy = y - cy;
            dx * dx + dy * dy <= r * r
        }
        Op::Ring { cx, cy, r, w } => {
            let dx = x - cx;
            let dy = y - cy;
            (dx * dx + dy * dy).sqrt() - r < w / 2.0 && r - (dx * dx + dy * dy).sqrt() < w / 2.0
        }
        Op::Line { x0, y0, x1, y1, w } => dist_to_segment(x, y, x0, y0, x1, y1) <= w / 2.0,
        Op::Poly { pts } => point_in_poly(x, y, pts),
    }
}

fn rasterise_ops(buf: &mut [u32], size: u32, ops: &[Op], colour: u32) {
    let scale = size as f32 / VIEWBOX;
    for py in 0..size {
        for px in 0..size {
            let mut covered: u8 = 0;
            for sy in 0..SS {
                for sx in 0..SS {
                    // Sub-sample centre, in viewBox coordinates.
                    let vx = (px as f32 + (sx as f32 + 0.5) / SS as f32) / scale;
                    let vy = (py as f32 + (sy as f32 + 0.5) / SS as f32) / scale;
                    if ops.iter().any(|op| op_covers(op, vx, vy)) {
                        covered += 1;
                    }
                }
            }
            if covered > 0 {
                let idx = (py * size + px) as usize;
                buf[idx] = blend(buf[idx], colour, covered);
            }
        }
    }
}

/// Render the named icon into a `size`×`size` ARGB buffer (0xAARRGGBB
/// per pixel), filled with `bg` and drawn in `fg`. Returns `None`
/// for an unknown name or an invalid size (0, or over `MAX_SIZE`).
pub fn draw_icon(name: &str, size: u32, fg: u32, bg: u32) -> Option<Vec<u32>> {
    if size == 0 || size > MAX_SIZE {
        return None;
    }
    let def = icon_def(name)?;
    let mut buf = vec![bg; (size * size) as usize];
    rasterise_ops(&mut buf, size, def.fg, fg);
    rasterise_ops(&mut buf, size, def.bg, bg);
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The §9 app set (plus the shell's own needs): every one of
    /// these must exist as an icon name.
    const REQUIRED: &[&str] = &[
        "settings",
        "files",
        "terminal",
        "store",
        "editor",
        "calculator",
        "calendar",
        "contacts",
        "image",
        "media",
        "document",
        "archive",
        "task-manager",
        "disk",
        "log",
        "backup",
        "keychain",
        "network",
        "update",
        "screenshot",
        "clipboard",
        "font",
        "display",
        "sound",
        "printer",
        "user",
        "about",
        "power",
        "bluetooth",
        "music",
        "video",
        "mail",
        "search",
        "trash",
        "lock",
        "wifi",
        "battery",
        "clock",
        "home",
        "save",
        "warning",
        "refresh",
        "app",
        "file",
    ];

    const FG: u32 = 0xFFE2482E; // ember
    const BG: u32 = 0xFF2A2A2A; // field

    fn fg_pixels(buf: &[u32]) -> usize {
        buf.iter().filter(|p| **p != BG).count()
    }

    #[test]
    fn names_sorted_unique_and_cover_required_set() {
        let names = icon_names();
        assert!(!names.is_empty());
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "ICONS must be sorted by name");
        let mut dedup = names.clone();
        dedup.dedup();
        assert_eq!(names.len(), dedup.len(), "duplicate icon names");
        for req in REQUIRED {
            assert!(names.contains(req), "missing required icon: {req}");
        }
    }

    #[test]
    fn unknown_name_and_bad_size_return_none() {
        assert!(draw_icon("no-such-icon", 64, FG, BG).is_none());
        assert!(draw_icon("", 64, FG, BG).is_none());
        assert!(draw_icon("settings", 0, FG, BG).is_none());
        assert!(draw_icon("settings", MAX_SIZE + 1, FG, BG).is_none());
    }

    #[test]
    fn every_icon_renders_nonempty_at_64_and_16() {
        for def in ICONS {
            for size in [64u32, 16] {
                let buf = draw_icon(def.name, size, FG, BG)
                    .unwrap_or_else(|| panic!("{} failed to render at {size}", def.name));
                assert_eq!(buf.len(), (size * size) as usize);
                let fg = fg_pixels(&buf);
                let total = (size * size) as f64;
                let frac = fg as f64 / total;
                assert!(
                    (0.005..0.60).contains(&frac),
                    "{} at {size}: fg coverage {frac:.3} outside (0.5%, 60%)",
                    def.name
                );
            }
        }
    }

    #[test]
    fn corners_stay_background_at_64() {
        // Glyphs live inside [8,56]; the 4 px tile corners (the
        // dracdesk pixel tests) must stay tile-coloured.
        for def in ICONS {
            let buf = draw_icon(def.name, 64, FG, BG).unwrap();
            for (x, y) in [
                (0, 0),
                (63, 0),
                (0, 63),
                (63, 63),
                (3, 3),
                (60, 3),
                (3, 60),
                (60, 60),
            ] {
                assert_eq!(
                    buf[(y * 64 + x) as usize],
                    BG,
                    "{}: corner ({x},{y}) is not background",
                    def.name
                );
            }
        }
    }

    #[test]
    fn render_is_deterministic() {
        let a = draw_icon("settings", 64, FG, BG).unwrap();
        let b = draw_icon("settings", 64, FG, BG).unwrap();
        assert_eq!(a, b);
        let c = draw_icon("terminal", 32, FG, BG).unwrap();
        let d = draw_icon("terminal", 32, FG, BG).unwrap();
        assert_eq!(c, d);
    }

    #[test]
    fn cutouts_actually_erase() {
        // The terminal prompt lines are `bg` ops: pixels inside the
        // screen rect but on a prompt line must be background, while
        // the screen itself is foreground.
        let buf = draw_icon("terminal", 64, FG, BG).unwrap();
        // Screen centre (32,20): inside the rect, above the prompt.
        assert_ne!(buf[20 * 64 + 32], BG);
        // On the underscore line (33,34): cut out.
        assert_eq!(buf[34 * 64 + 33], BG);
        // The calculator display is a cutout too.
        let calc = draw_icon("calculator", 64, FG, BG).unwrap();
        assert_eq!(calc[19 * 64 + 32], BG);
        assert_ne!(calc[12 * 64 + 32], BG);
    }

    #[test]
    fn small_sizes_still_show_a_glyph() {
        // Even at 16 px every icon must have at least one fg pixel.
        for def in ICONS {
            let buf = draw_icon(def.name, 16, FG, BG).unwrap();
            assert!(fg_pixels(&buf) > 0, "{} is blank at 16 px", def.name);
        }
    }
}
