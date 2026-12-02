//! dracwm — the dracOS Wayland compositor.
//!
//! Phase 11 M1: headless Smithay compositor. One virtual output, solid
//! dracOS-dark frame with the ember accent bar, PNG screenshot dump.
//! Phase 11 M2: xdg-shell window management — tiling + floating layout,
//! focus, synthetic input, composited headless rendering (see
//! `session` module and docs/PHASE11-DESIGN.md).
//! Phase 11 M3: DRM/KMS backend — libseat session, dumb-buffer probe
//! (step 1), GBM allocator + DrmCompositor in the session loop (step 2),
//! both in the `drm` module.

use smithay::utils::{Logical, Rectangle, Size};

pub mod drm;
pub mod input_backend;
pub mod session;

/// dracOS dark-first background (plan §8: deep charcoal surfaces).
pub const COLOR_BACKGROUND: [u8; 4] = [0x1a, 0x1a, 0x1a, 0xff];
/// dracOS ember-red accent (plan §8).
pub const COLOR_EMBER: [u8; 4] = [0xe2, 0x48, 0x2e, 0xff];

/// Default virtual output size for the headless backend (M1).
pub const DEFAULT_WIDTH: u32 = 1280;
/// Default virtual output height for the headless backend (M1).
pub const DEFAULT_HEIGHT: u32 = 720;

/// Height in pixels of the ember accent bar drawn at the top of the M1
/// selftest frame.
pub const ACCENT_BAR_HEIGHT: u32 = 8;

/// Work area for tiled windows: the output minus the ember accent bar at
/// the top (the bar is compositor chrome, windows never cover it).
pub fn work_area(width: u32, height: u32) -> Rectangle<i32, Logical> {
    Rectangle::new(
        (0, ACCENT_BAR_HEIGHT as i32).into(),
        (
            width as i32,
            height.saturating_sub(ACCENT_BAR_HEIGHT) as i32,
        )
            .into(),
    )
}

/// Split `area` into `count` equal vertical columns (the M2 tiling layout).
/// The last column takes any remainder pixels so the columns exactly cover
/// the area with no gaps.
pub fn tile_layout(count: usize, area: Rectangle<i32, Logical>) -> Vec<Rectangle<i32, Logical>> {
    if count == 0 {
        return Vec::new();
    }
    let base = area.size.w / count as i32;
    let mut rects = Vec::with_capacity(count);
    let mut x = area.loc.x;
    for i in 0..count {
        let w = if i + 1 == count {
            area.loc.x + area.size.w - x
        } else {
            base
        };
        rects.push(Rectangle::new(
            (x, area.loc.y).into(),
            (w, area.size.h).into(),
        ));
        x += w;
    }
    rects
}

/// Centre `size` inside `area`, clamped to the area when the size is
/// larger than the area (the M2 floating layout).
pub fn centered_rect(
    size: Size<i32, Logical>,
    area: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let w = size.w.min(area.size.w);
    let h = size.h.min(area.size.h);
    let x = area.loc.x + (area.size.w - w) / 2;
    let y = area.loc.y + (area.size.h - h) / 2;
    Rectangle::new((x, y).into(), (w, h).into())
}

/// The RGBA8 colour of the pixel at (`x`, `y`) in a frame buffer.
pub fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y as usize) * (width as usize) + (x as usize)) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

/// A frame is valid for the M1 selftest when it has the expected size and
/// the accent bar rows are ember while the rest is background.
pub fn frame_is_valid(width: u32, height: u32, rgba: &[u8]) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return false;
    }
    // Top bar rows must be ember.
    let bar_rows = ACCENT_BAR_HEIGHT.min(height) as usize;
    for y in 0..bar_rows {
        for x in 0..width as usize {
            let i = (y * width as usize + x) * 4;
            if rgba[i..i + 4] != COLOR_EMBER {
                return false;
            }
        }
    }
    // One sample row below the bar must be background.
    if height > ACCENT_BAR_HEIGHT {
        let y = ACCENT_BAR_HEIGHT as usize;
        for x in 0..width as usize {
            let i = (y * width as usize + x) * 4;
            if rgba[i..i + 4] != COLOR_BACKGROUND {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_frame(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = (y * width as usize + x) * 4;
                let px = if (y as u32) < ACCENT_BAR_HEIGHT {
                    COLOR_EMBER
                } else {
                    COLOR_BACKGROUND
                };
                rgba[i..i + 4].copy_from_slice(&px);
            }
        }
        rgba
    }

    #[test]
    fn valid_frame_passes() {
        let rgba = paint_frame(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        assert!(frame_is_valid(DEFAULT_WIDTH, DEFAULT_HEIGHT, &rgba));
    }

    #[test]
    fn wrong_size_rejected() {
        let rgba = paint_frame(640, 480);
        assert!(!frame_is_valid(DEFAULT_WIDTH, DEFAULT_HEIGHT, &rgba));
    }

    #[test]
    fn missing_accent_bar_rejected() {
        let mut rgba = paint_frame(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        // Paint the whole frame background: no ember bar.
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&COLOR_BACKGROUND);
        }
        assert!(!frame_is_valid(DEFAULT_WIDTH, DEFAULT_HEIGHT, &rgba));
    }

    #[test]
    fn zero_size_rejected() {
        assert!(!frame_is_valid(0, 0, &[]));
    }

    #[test]
    fn work_area_excludes_accent_bar() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        assert_eq!(area.loc.x, 0);
        assert_eq!(area.loc.y, ACCENT_BAR_HEIGHT as i32);
        assert_eq!(area.size.w, DEFAULT_WIDTH as i32);
        assert_eq!(area.size.h, (DEFAULT_HEIGHT - ACCENT_BAR_HEIGHT) as i32);
    }

    #[test]
    fn tile_layout_single_window_fills_area() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let rects = tile_layout(1, area);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0], area);
    }

    #[test]
    fn tile_layout_two_windows_split_evenly() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let rects = tile_layout(2, area);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].size.w, 640);
        assert_eq!(rects[1].size.w, 640);
        assert_eq!(rects[0].loc.x, 0);
        assert_eq!(rects[1].loc.x, 640);
        assert_eq!(rects[0].loc.y, ACCENT_BAR_HEIGHT as i32);
        assert_eq!(rects[0].size.h, (DEFAULT_HEIGHT - ACCENT_BAR_HEIGHT) as i32);
    }

    #[test]
    fn tile_layout_three_windows_cover_area_without_gaps() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let rects = tile_layout(3, area);
        assert_eq!(rects.len(), 3);
        // 1280 / 3 = 426 with a remainder of 2; the last column takes it.
        assert_eq!(rects[0].size.w, 426);
        assert_eq!(rects[1].size.w, 426);
        assert_eq!(rects[2].size.w, 428);
        let right = rects[2].loc.x + rects[2].size.w;
        assert_eq!(right, area.loc.x + area.size.w);
    }

    #[test]
    fn tile_layout_zero_windows_is_empty() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        assert!(tile_layout(0, area).is_empty());
    }

    #[test]
    fn centered_rect_is_centred() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let rect = centered_rect((480, 300).into(), area);
        assert_eq!(rect.loc.x, (1280 - 480) / 2);
        assert_eq!(rect.loc.y, ACCENT_BAR_HEIGHT as i32 + (712 - 300) / 2);
        assert_eq!(rect.size.w, 480);
        assert_eq!(rect.size.h, 300);
    }

    #[test]
    fn centered_rect_clamps_to_area() {
        let area = work_area(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let rect = centered_rect((4000, 4000).into(), area);
        assert_eq!(rect, area);
    }

    #[test]
    fn pixel_at_reads_the_right_pixel() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        rgba[((1 * 4) + 2) * 4..((1 * 4) + 2) * 4 + 4].copy_from_slice(&[9, 8, 7, 6]);
        assert_eq!(pixel_at(&rgba, 4, 2, 1), [9, 8, 7, 6]);
    }
}
