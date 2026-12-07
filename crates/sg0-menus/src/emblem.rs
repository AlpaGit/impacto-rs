//! The turning emblem in a corner of the menus, with their button guide (`Game.exe`
//! 0x456940): the menu's name on a square turning one way, a ring turning the other, both
//! drawn into render target 6, then added to the screen through a gradient mask that
//! reveals them as the menu fades in; an icon pulses over them.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, Rect, Surface};

/// One entry of the game's table (`Game.exe` 0x5C95F0, nine words each).
struct Entry {
    /// The square, 600x600 in the sheet.
    square: [f32; 2],
    /// Top left corner on screen; the corner sticks out of the screen.
    at: [i32; 2],
    icon: Rect,
    /// Row of the 1920x78 button guide drawn at the bottom of the screen, if any.
    guide: Option<f32>,
}

const fn entry(square: [f32; 2], at: [i32; 2], icon: [f32; 4], guide: i32) -> Entry {
    Entry {
        square,
        at,
        icon: Rect::new(icon[0], icon[1], icon[2], icon[3]),
        guide: if guide < 0 { None } else { Some(guide as f32) },
    }
}

/// Which emblem a menu shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Which {
    Save = 0,
    Load = 1,
    QuickLoad = 2,
    Backlog = 3,
    Tips = 4,
    Options = 5,
    Title = 6,
    /// The options' voice page: the options emblem with its own button guide.
    Voices = 7,
}

const TABLE: [Entry; 8] = [
    entry(
        [0.0, 1086.0],
        [-132, 672],
        [1926.0, 0.0, 192.0, 198.0],
        1692,
    ),
    entry(
        [600.0, 1086.0],
        [1530, -60],
        [1926.0, 204.0, 192.0, 198.0],
        1692,
    ),
    entry(
        [1200.0, 1086.0],
        [1530, -60],
        [1926.0, 408.0, 192.0, 198.0],
        1692,
    ),
    entry(
        [1800.0, 1086.0],
        [-132, -60],
        [2124.0, 0.0, 228.0, 186.0],
        1770,
    ),
    entry(
        [0.0, 1086.0],
        [-212, -70],
        [2124.0, 192.0, 198.0, 198.0],
        1692,
    ),
    entry(
        [600.0, 1086.0],
        [-132, 672],
        [2124.0, 396.0, 216.0, 216.0],
        1770,
    ),
    entry(
        [1200.0, 1086.0],
        [-212, -70],
        [1926.0, 0.0, 192.0, 198.0],
        -1,
    ),
    entry(
        [600.0, 1086.0],
        [-132, 672],
        [2124.0, 396.0, 216.0, 216.0],
        1848,
    ),
];

/// The ring and the mask sit at the same places in both sheets.
const RING: Rect = Rect::new(2472.0, 606.0, 600.0, 600.0);
const MASK_X: i32 = 2472;
const SIZE: i32 = 600;
const GUIDE_Y: f32 = 972.0;

/// Pulse and angle of an emblem. The game keeps one pair for the title's emblem and one
/// shared by all the others.
#[derive(Debug, Default)]
pub struct Emblem {
    pulse: u32,
    angle: u16,
}

impl Emblem {
    /// Draws emblem `which` at `alpha` and advances its animation.
    pub fn draw(&mut self, out: &mut DrawList, which: Which, alpha: Alpha) {
        let e = &TABLE[which as usize];
        // Sheets of the table at 0x5C9710.
        let sheet = if (which as u8) < 4 {
            Surface::SYSM_SAVEMENU
        } else {
            Surface::SYSM_TIPS
        };
        if let Some(row) = e.guide {
            out.sprite(
                sheet,
                Rect::new(0.0, row, 1920.0, 78.0),
                0.0,
                GUIDE_Y,
                alpha,
            );
        }
        self.pulse = (self.pulse + 1) & 63;
        let pulse = if self.pulse < 33 {
            self.pulse + 128
        } else {
            192 - self.pulse
        };
        self.angle = self.angle.wrapping_add(200);
        let [x, y] = e.at;
        let half = (SIZE / 2) as f32;
        let center = [x as f32 + half, y as f32 + half];
        let turn = |a: u16| f32::from(a) * std::f32::consts::TAU / 65536.0;
        out.push(DrawCmd::BeginTarget {
            target: Surface::TARGET6,
            clear: [0, 0, 0, 255],
        });
        let square = Rect::new(e.square[0], e.square[1], 600.0, 600.0);
        for (src, angle) in [(square, self.angle), (RING, 0xFFFF - self.angle)] {
            out.push(DrawCmd::Rotated {
                surface: sheet,
                src,
                center,
                size: [600.0, 600.0],
                angle: turn(angle),
                color: 0xFF_FFFF,
                alpha: 256,
                blend: Blend::Alpha,
            });
        }
        out.push(DrawCmd::EndTarget);
        // Only the part on screen is composited, added to it (blend mode 2, set at
        // 0x456BC6): the black of the target adds nothing. The game crops the left side
        // and the top only; the right and bottom are clipped by the screen.
        let (top, height, mask_y) = if y < 0 {
            (0, y + SIZE, -y)
        } else {
            (y, SIZE, 0)
        };
        out.push(DrawCmd::Masked {
            surface: Surface::TARGET6,
            src: Rect::new(0.0, top as f32, (x + SIZE) as f32, height as f32),
            mask: sheet,
            mask_at: [(MASK_X - x) as f32, mask_y as f32],
            dst: [0.0, top as f32],
            color: 0xFF_FFFF,
            level: ((alpha as u32 * 0x110) >> 8) as i32,
            range: 16,
            blend: Blend::Add,
        });
        let scale = (pulse * 2) as f32 / 256.0;
        out.push(DrawCmd::Rotated {
            surface: sheet,
            src: e.icon,
            center,
            size: [e.icon.w * scale, e.icon.h * scale],
            angle: 0.0,
            color: 0xFF_FFFF,
            alpha: (alpha as f32 * 0.75) as Alpha,
            blend: Blend::Alpha,
        });
    }
}
