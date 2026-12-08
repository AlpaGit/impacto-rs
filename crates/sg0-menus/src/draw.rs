//! What a menu draws in a frame: a list of commands in the game's terms (its texture slots,
//! its source rectangles in texture pixels, its 1920x1080 screen), written into a list the
//! caller keeps from frame to frame, so drawing a menu allocates nothing once the list has
//! grown to its largest frame.

/// A rectangle in pixels: position of its top left corner and size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Whether `p` is inside, edges included on the top left only, as a pixel grid counts.
    pub fn contains(&self, p: [f32; 2]) -> bool {
        p[0] >= self.x && p[0] < self.x + self.w && p[1] >= self.y && p[1] < self.y + self.h
    }
}

/// A texture slot of the game: the surface number scripts pass to `LoadPic` (`_system.scx`
/// loads the menu sheets of `system.mpk` into fixed slots), or one of the engine's render
/// targets, which the game numbers from 200.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Surface(pub u16);

impl Surface {
    pub const TITLE_LOGO1: Self = Self(4);
    pub const TITLE_LOGO2: Self = Self(5);
    pub const TITLE_LOGO3: Self = Self(6);
    pub const TITLE_CHIP: Self = Self(7);
    pub const MESWIN: Self = Self(74);
    pub const FONT_A: Self = Self(76);
    pub const FONT_B: Self = Self(77);
    pub const FONT2_A: Self = Self(78);
    pub const FONT2_B: Self = Self(79);
    pub const DATA01: Self = Self(80);
    pub const MENUCHIP: Self = Self(96);
    pub const BACKLOG: Self = Self(154);
    pub const EXMENU: Self = Self(150);
    pub const EXMENU2: Self = Self(151);
    pub const ALBUM_THUM: Self = Self(152);
    pub const PWCG: Self = Self(170);
    pub const PHONE3: Self = Self(172);
    pub const PHONE: Self = Self(175);
    pub const PHONE_B: Self = Self(176);
    pub const PHONE_RINE: Self = Self(179);
    pub const CONFIG: Self = Self(153);
    pub const GSYSMES: Self = Self(141);
    pub const SYSM_SAVEMENU: Self = Self(155);
    pub const SAVEMENU: Self = Self(159);
    pub const CLEARLIST: Self = Self(164);
    pub const TIPSCHIPS: Self = Self(156);
    pub const SYSM_TIPS: Self = Self(157);
    /// Render target 6: the title's emblem is drawn into it, then masked onto the screen.
    pub const TARGET6: Self = Self(206);
    /// Render target 8: the game's screen, everything drawn before the system menu opened.
    /// The system menu shows it inside the monitor of `menuchip`.
    pub const SCENE: Self = Self(208);
    /// Render target 9: the monitor of the system menu with the scene in it.
    pub const TARGET9: Self = Self(209);

    /// The thumbnail of save `slot` (quick saves after the 48 normal ones): the game keeps
    /// them in surfaces 210 to 305 (`Game.exe` 0x454F80).
    pub fn thumbnail(quick: bool, slot: usize) -> Self {
        // INVARIANT: slots are below 48.
        Self(210 + slot as u16 + if quick { 48 } else { 0 })
    }

    /// The `system.mpk` file `_system.scx` loads into this slot, if any.
    pub fn system_file(self) -> Option<&'static str> {
        SYSTEM_FILES
            .binary_search_by_key(&self.0, |&(slot, _)| slot)
            .ok()
            .map(|i| SYSTEM_FILES[i].1)
    }
}

/// `LoadPic(slot, 2, file)` calls of `_system.scx`, file ids resolved to their names in
/// `system.mpk`; sorted by slot.
const SYSTEM_FILES: [(u16, &str); 29] = [
    (4, "title_logo1.dds"),
    (5, "title_logo2.dds"),
    (6, "title_logo3.dds"),
    (7, "title_chip.dds"),
    (74, "meswin.dds"),
    (76, "font_a.dds"),
    (77, "font_b.dds"),
    (78, "font2_a.dds"),
    (79, "font2_b.dds"),
    (80, "data01.dds"),
    (82, "data03.dds"),
    (96, "menuchip.dds"),
    (99, "eff_lenzflare.dds"),
    (141, "gsysmes.dds"),
    (150, "exmenu.dds"),
    (151, "exmenu2.dds"),
    (152, "album_thum.dds"),
    (153, "config.dds"),
    (154, "backlog.dds"),
    (155, "sysm_savemenu.dds"),
    (156, "tipschips.dds"),
    (157, "sysm_tips.dds"),
    (159, "savemenu.dds"),
    (164, "clearlist.dds"),
    (170, "pwcg.dds"),
    (172, "phone3.dds"),
    (175, "phone.dds"),
    (176, "phone_b.dds"),
    (179, "phone_rine.dds"),
];

/// Opacity of a draw, in the game's units: 0 to 256, divided by 255 when drawn (`Game.exe`
/// 0x44CC0C), so anything from 255 up is opaque.
pub type Alpha = i32;

/// Converts a game [`Alpha`] to an opacity from 0 to 1.
pub fn opacity(alpha: Alpha) -> f32 {
    (alpha as f32 / 255.0).clamp(0.0, 1.0)
}

/// How a draw combines with what is under it: the engine's global blend mode
/// (`Game.exe` 0x15581FC, turned into Direct3D 9 states at 0x4C1AD0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    /// Mode 0: `src * a + dst * (1 - a)`.
    Alpha,
    /// Mode 2: `src * a + dst`. The menus' emblems and button art glow this way.
    Add,
}

/// One drawing operation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DrawCmd {
    /// `src` of `surface` stretched onto `dst` (`Game.exe` 0x44CBA0 and 0x44F270). An empty
    /// `src` stands for the whole texture, as the game draws save thumbnails.
    Sprite {
        surface: Surface,
        src: Rect,
        dst: Rect,
        /// 0xRRGGBB, multiplied with the texels.
        color: u32,
        alpha: Alpha,
        blend: Blend,
    },
    /// `src` of `surface` turned by `angle` radians around `center` and drawn `size` large
    /// (`Game.exe` 0x44DD00).
    Rotated {
        surface: Surface,
        src: Rect,
        center: [f32; 2],
        size: [f32; 2],
        angle: f32,
        color: u32,
        alpha: Alpha,
        blend: Blend,
    },
    /// `src` of `surface` at `dst`, shown where the alpha of the same-sized rectangle at
    /// `mask_at` of `mask` passes a threshold (`Game.exe` 0x44C0B0): a texel shows with
    /// `clamp(mask_alpha * 256 / range - (255 - level) * (256 / range) / 255, 0, 1)` times
    /// its own opacity. `level` grows from 0 to `256 + range` to reveal everything, brightest
    /// mask first.
    Masked {
        surface: Surface,
        src: Rect,
        mask: Surface,
        mask_at: [f32; 2],
        dst: [f32; 2],
        color: u32,
        level: i32,
        range: i32,
        blend: Blend,
    },
    /// `src` of `surface` stretched onto `dst`, its opacity multiplied by the alpha of
    /// `mask_src` of `mask` stretched over the same rectangle (`Game.exe` 0x449180 and
    /// 0x44CDA0): the backlog fades its text near the edges of its list this way.
    Faded {
        surface: Surface,
        src: Rect,
        dst: Rect,
        mask: Surface,
        mask_src: Rect,
        color: u32,
        alpha: Alpha,
    },
    /// `src` of `surface` warped onto a quadrilateral, its corners top left, bottom left, top
    /// right and bottom right (`Game.exe` 0x46F630, which tessellates it): the phone's
    /// screen on the turning handset.
    Quad {
        surface: Surface,
        src: Rect,
        corners: [[f32; 2]; 4],
        color: u32,
        alpha: Alpha,
    },
    /// A plain rectangle (`Game.exe` 0x448D40).
    Fill {
        dst: Rect,
        color: u32,
        alpha: Alpha,
    },
    /// The commands up to the next [`DrawCmd::EndTarget`] draw into `target` (1920x1080),
    /// first filled with `clear` (RGBA); `target` can then be drawn like a texture
    /// (`Game.exe` 0x44B5A0 and 0x446E90).
    BeginTarget {
        target: Surface,
        clear: [u8; 4],
    },
    EndTarget,
}

/// A rectangle the pointer can hover or click, registered while drawing (`Game.exe`
/// 0x446F60) and tested at the next update (0x4B1210), as the game does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRect {
    /// The game's hit layer: 0 title menu and system menu, 1 title submenus, 7 message box.
    pub layer: u8,
    pub index: u16,
    pub rect: Rect,
}

/// The draw commands and hit rectangles of a frame, in order.
pub struct DrawList {
    cmds: Vec<DrawCmd>,
    hits: Vec<HitRect>,
}

impl DrawList {
    pub fn with_capacity(cmds: usize) -> Self {
        Self {
            cmds: Vec::with_capacity(cmds),
            // A menu registers at most a dozen rectangles.
            hits: Vec::with_capacity(16),
        }
    }

    /// Starts a frame. The hit rectangles of the last frame go too: update before clearing.
    pub fn clear(&mut self) {
        self.cmds.clear();
        self.hits.clear();
    }

    pub fn cmds(&self) -> &[DrawCmd] {
        &self.cmds
    }

    pub fn hits(&self) -> &[HitRect] {
        &self.hits
    }

    /// Drops the commands pushed after the first `len`.
    pub(crate) fn truncate_cmds(&mut self, len: usize) {
        self.cmds.truncate(len);
    }

    pub fn push(&mut self, cmd: DrawCmd) {
        self.cmds.push(cmd);
    }

    /// `Game.exe` 0x44CBA0: `src` drawn at `(x, y)`, unscaled.
    pub fn sprite(&mut self, surface: Surface, src: Rect, x: f32, y: f32, alpha: Alpha) {
        self.tinted(surface, src, x, y, 0xFF_FFFF, alpha);
    }

    pub fn tinted(&mut self, surface: Surface, src: Rect, x: f32, y: f32, color: u32, a: Alpha) {
        let dst = Rect::new(x, y, src.w, src.h);
        self.stretched(surface, src, dst, color, a);
    }

    /// `Game.exe` 0x44F270: `src` stretched onto `dst`.
    pub fn stretched(&mut self, surface: Surface, src: Rect, dst: Rect, color: u32, a: Alpha) {
        // The game skips a draw whose opacity is not positive (0x4C1980 and its siblings).
        if a > 0 {
            self.cmds.push(DrawCmd::Sprite {
                surface,
                src,
                dst,
                color,
                alpha: a,
                blend: Blend::Alpha,
            });
        }
    }

    pub fn hit(&mut self, layer: u8, index: u16, rect: Rect) {
        self.hits.push(HitRect { layer, index, rect });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_name_their_system_files() {
        assert_eq!(Surface::TITLE_CHIP.system_file(), Some("title_chip.dds"));
        assert_eq!(Surface::GSYSMES.system_file(), Some("gsysmes.dds"));
        assert_eq!(Surface::SCENE.system_file(), None);
        for &(slot, name) in &SYSTEM_FILES {
            assert_eq!(Surface(slot).system_file(), Some(name), "slot {slot}");
        }
    }

    #[test]
    fn invisible_sprites_are_not_drawn() {
        let mut list = DrawList::with_capacity(2);
        let src = Rect::new(0.0, 0.0, 4.0, 4.0);
        list.sprite(Surface::TITLE_CHIP, src, 0.0, 0.0, 0);
        list.sprite(Surface::TITLE_CHIP, src, 1.0, 2.0, 256);
        assert_eq!(list.cmds().len(), 1);
        assert_eq!(opacity(256), 1.0);
        assert_eq!(opacity(128), 128.0 / 255.0);
    }
}
