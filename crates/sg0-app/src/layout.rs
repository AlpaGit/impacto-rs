//! Fitting the game's fixed design resolution into any window.

/// The game is laid out for this resolution; everything is drawn in these units.
pub const DESIGN_WIDTH: u32 = 1920;
pub const DESIGN_HEIGHT: u32 = 1080;

/// A rectangle of the render target, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// The largest 16:9 rectangle centred in a `width` x `height` target; the rest becomes black
/// bars. Whole pixels, so the picture's edges stay sharp.
pub fn letterbox(width: u32, height: u32) -> Viewport {
    let (w, h) = (u64::from(width), u64::from(height));
    let (dw, dh) = (u64::from(DESIGN_WIDTH), u64::from(DESIGN_HEIGHT));
    // INVARIANT: each fitted side is at most `width` or `height`, so it fits in a u32.
    let narrow = |v: u64| v as u32;
    if w * dh > h * dw {
        // Wider than 16:9: bars on the left and right.
        let fitted = narrow(h * dw / dh);
        Viewport {
            x: (width - fitted) / 2,
            y: 0,
            width: fitted,
            height,
        }
    } else {
        // Taller than 16:9 (or exact): bars above and below.
        let fitted = narrow(w * dh / dw);
        Viewport {
            x: 0,
            y: (height - fitted) / 2,
            width,
            height: fitted,
        }
    }
}

/// Design coordinates of the target pixel (`x`, `y`), or `None` in the black bars.
pub fn to_design(view: Viewport, x: f32, y: f32) -> Option<(f32, f32)> {
    let [dx, dy] = to_design_unclamped(view, x, y)?;
    ((0.0..DESIGN_WIDTH as f32).contains(&dx) && (0.0..DESIGN_HEIGHT as f32).contains(&dy))
        .then_some((dx, dy))
}

/// Design coordinates of target pixel (`x`, `y`) without clipping to the 16:9 viewport (so
/// touch drags and two-finger taps work even when a finger starts in a letterbox bar).
/// Returns `None` only when `view` is empty.
pub fn to_design_unclamped(view: Viewport, x: f32, y: f32) -> Option<[f32; 2]> {
    if view.is_empty() {
        return None;
    }
    // Viewport sides are whole pixels, exact in f32.
    let (vx, vy, vw, vh) = (
        view.x as f32,
        view.y as f32,
        view.width as f32,
        view.height as f32,
    );
    Some([
        (x - vx) / vw * DESIGN_WIDTH as f32,
        (y - vy) / vh * DESIGN_HEIGHT as f32,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_map_to_design_pixels_and_bars_to_nothing() {
        let view = letterbox(1280, 800);
        assert_eq!(to_design(view, 640.0, 400.0), Some((960.0, 540.0)));
        assert_eq!(to_design(view, 0.0, 40.0), Some((0.0, 0.0)));
        assert_eq!(to_design(view, 640.0, 20.0), None);
        assert_eq!(to_design(view, 640.0, 790.0), None);
    }

    #[test]
    fn exact_ratio_fills_the_target() {
        assert_eq!(
            letterbox(1920, 1080),
            Viewport {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
    }

    #[test]
    fn wide_phone_screen_gets_side_bars() {
        // Poco X7 Pro in landscape.
        assert_eq!(
            letterbox(2712, 1220),
            Viewport {
                x: 272,
                y: 0,
                width: 2168,
                height: 1220
            }
        );
    }

    #[test]
    fn tall_window_gets_top_and_bottom_bars() {
        assert_eq!(
            letterbox(1280, 800),
            Viewport {
                x: 0,
                y: 40,
                width: 1280,
                height: 720
            }
        );
    }

    #[test]
    fn minimised_window_is_empty() {
        assert!(letterbox(0, 0).is_empty());
        assert!(letterbox(1, 1000).is_empty());
    }
}
