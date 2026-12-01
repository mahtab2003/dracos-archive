//! dracwm — the dracOS Wayland compositor.
//!
//! Phase 11 M1: headless Smithay compositor. One virtual output, solid
//! dracOS-dark frame with the ember accent bar, PNG screenshot dump.
//! The DRM/KMS backend, window management and session handling arrive in
//! later milestones (see docs/PHASE11-DESIGN.md).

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
}
