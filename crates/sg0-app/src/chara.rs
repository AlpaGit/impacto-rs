//! Characters: sprites of `chara.mpk` that the scripts place, turn, scale and fade through their
//! records of the script memory, drawn as `Game.exe` draws them (0x43A340 and the functions it
//! calls, named below).

use impacto_assets::{CharaLayout, TILE_SIZE, Tile};
use impacto_vm::{Vm, vars};

use crate::render::{Blend, Quad, QuadBatch, TextureId};

/// Character slots `Game.exe`'s scene draws (0x43F790 walks 8 records of 0xA0 bytes).
pub const SLOTS: usize = 8;

/// Words of a character's record (`SW_CHA1*` of impacto's `scriptvars.lua`), from
/// `SW_CHA1POSX` (5100), every 40 words; `Game.exe` 0x43A340 reads them.
mod word {
    pub const POSX: usize = 5100;
    pub const POSY: usize = 5101;
    pub const ROTX: usize = 5102;
    pub const ROTY: usize = 5103;
    pub const ROTZ: usize = 5104;
    pub const SIZEX: usize = 5105;
    pub const SIZEY: usize = 5106;
    pub const ALPHA: usize = 5107;
    pub const FILTER: usize = 5108;
    pub const NO: usize = 5109;
    pub const PRI: usize = 5110;
    pub const POSE: usize = 5111;
    pub const FACE: usize = 5112;
    pub const EX: usize = 5113;
    pub const FADECT: usize = 5114;
    pub const FADETYPE: usize = 5115;
    pub const ANIME_EYE: usize = 5118;
    pub const ANIME_MOUTH: usize = 5119;
    pub const PRI2: usize = 5120;
    /// Offsets added to position, rotation, size and alpha, 10 words per character:
    /// `SW_CHA1POSX_OFS` (2500) to `SW_CHA1ALPHA_OFS` (2507), in the record's order.
    pub const OFS: usize = 2500;
    pub const OFS_STRUCT: usize = 10;
}
/// `SF_CHA1DISP`: the character is shown.
const SF_CHA1DISP: usize = 2410;
/// `SW_CHA1NO` of an empty slot.
const NO_CHARACTER: i32 = 0xFFFF;
/// An animation frame the engine picks itself (blinking, lip-sync).
const AUTO_FRAME: i32 = 0xFF;
/// Afterimages: 2 records of 30 words from 6160, each the mask of the characters it follows
/// then 8 (x, y, alpha) from word 3 (`Game.exe` 0x431C80).
const AFTERIMAGE: usize = 6160;
const AFTERIMAGE_STRUCT: usize = 30;
const AFTERIMAGES: usize = 2;
/// Afterimage entries per record, then in all.
const AFTERIMAGE_ENTRIES: usize = 8;
const AFTERIMAGE_ALL: usize = AFTERIMAGE_ENTRIES * AFTERIMAGES;
/// Script units (1280x720) to design pixels.
const UNIT: f32 = 1.5;

/// What the scripts ask of a character this frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Params {
    pub shown: bool,
    /// Draw layers (`SW_CHA1PRI`, `SW_CHA1PRI2`): drawn at each one.
    pub layers: [i32; 2],
    /// `SW_CHA1POSX_OFS` and `SW_CHA1POSY_OFS`, which afterimages also follow.
    offset: [i32; 2],
    /// `SW_CHA1POSX`, `SW_CHA1POSY`.
    position: [i32; 2],
    /// Around x, y and z, in 65536ths of a turn.
    rotation: [i32; 3],
    /// In thousandths; 0 means unscaled, as 1000 does.
    size: [i32; 2],
    alpha: i32,
    /// 0xRRGGBB tint.
    filter: i32,
    pose: i32,
    face: i32,
    ex: i32,
    fade_count: i32,
    fade_type: i32,
    eye: i32,
    mouth: i32,
    /// Afterimages: (x, y, alpha) offsets the scripts set for this character, 0 alpha for none.
    afterimages: [[i32; 3]; AFTERIMAGE_ALL],
}

impl Params {
    /// Reads slot `slot`'s record; `lips` are the lip levels of the three voice channels.
    pub fn read(vm: &Vm, slot: usize, lips: [u8; 3]) -> Self {
        // Every index here is a constant below `vars::GLOBALS`, so the reads always answer.
        let w = |i: usize| vm.global(i + vars::CHA_STRUCT * slot).unwrap_or(0);
        let ofs = |i: usize| {
            vm.global(word::OFS + word::OFS_STRUCT * slot + i)
                .unwrap_or(0)
        };
        let mask = 1 << slot;
        let mut afterimages = [[0; 3]; AFTERIMAGE_ALL];
        for record in 0..AFTERIMAGES {
            let base = AFTERIMAGE + AFTERIMAGE_STRUCT * record;
            if vm.global(base).unwrap_or(0) != mask {
                continue;
            }
            for (k, entry) in afterimages
                [AFTERIMAGE_ENTRIES * record..AFTERIMAGE_ENTRIES * (record + 1)]
                .iter_mut()
                .enumerate()
            {
                let at = |i: usize| vm.global(base + 3 + 3 * k + i).unwrap_or(0);
                *entry = [at(0), at(1), at(2)];
            }
        }
        Self {
            shown: vm.flag(SF_CHA1DISP + slot).unwrap_or(false) && w(word::NO) != NO_CHARACTER,
            layers: [w(word::PRI), w(word::PRI2)],
            offset: [ofs(0), ofs(1)],
            position: [w(word::POSX), w(word::POSY)],
            rotation: [
                w(word::ROTX) + ofs(2),
                w(word::ROTY) + ofs(3),
                w(word::ROTZ) + ofs(4),
            ],
            size: [w(word::SIZEX) + ofs(5), w(word::SIZEY) + ofs(6)],
            alpha: w(word::ALPHA) + ofs(7),
            filter: w(word::FILTER),
            pose: w(word::POSE),
            face: w(word::FACE),
            ex: w(word::EX),
            fade_count: w(word::FADECT),
            fade_type: w(word::FADETYPE),
            eye: eye_frame(w(word::ANIME_EYE)),
            mouth: mouth_frame(vm, slot, w(word::ANIME_MOUTH), lips),
            afterimages,
        }
    }

    /// The shader and alpha of the fade type (`Game.exe`'s table at 0x5C7F30), `None` when it
    /// draws nothing: types 2 and 3 only lay the tiles out, and the PC build's draw functions
    /// for types 4 to 6, 8 and 9 (mask fades, among others) are empty.
    fn fade(&self) -> Option<(Blend, i32)> {
        // Signed, rounded towards zero as `Game.exe` divides.
        let faded = || (self.fade_count != 0).then(|| self.alpha * self.fade_count / 256);
        match self.fade_type {
            0 => Some((Blend::Alpha, self.alpha)),
            1 => faded().map(|a| (Blend::Alpha, a)),
            7 => faded().map(|a| (Blend::Invert, a)),
            10 => faded().map(|a| (Blend::Mono, a)),
            11 => faded().map(|a| (Blend::MonoOverlay, a)),
            _ => None,
        }
    }

    /// The linear part of the character's transformation (`Game.exe` 0x43D920): scale, then
    /// turns around y, x and z. Turns around x and y are seen from the front, without
    /// perspective: they only shorten the sprite.
    fn matrix(&self) -> [f32; 4] {
        let scale = |s: i32| if s == 0 { 1.0 } else { s as f32 / 1000.0 };
        // 65536ths of a turn.
        let angle = |a: i32| a as f32 * std::f32::consts::PI / 32768.0;
        let [rx, ry, rz] = self.rotation.map(angle);
        let sx = scale(self.size[0]) * ry.cos();
        let sy = scale(self.size[1]) * rx.cos();
        let (sin, cos) = rz.sin_cos();
        [cos * sx, -sin * sy, sin * sx, cos * sy]
    }
}

/// The eye frame the scripts set, or the engine's own for [`AUTO_FRAME`]: `Game.exe` blinks
/// by itself (0x43B540), but SG0's layouts have no eye states (kinds `0x3` and `0x6`), so
/// the frame changes nothing and 0 is drawn.
fn eye_frame(frame: i32) -> i32 {
    if frame == AUTO_FRAME { 0 } else { frame }
}

/// `SF_CHAANIME` + n: voice channel n moves the mouths of the characters in the mask
/// `SW_ANIME0CHANO` + n (bit `slot`).
const SF_CHAANIME: usize = 1213;
const SW_ANIME0CHANO: usize = 2100;

/// The mouth frame the scripts set, or for [`AUTO_FRAME`] the lip level of the first voice
/// channel that animates this character (`Game.exe` 0x43B540), `lips[n]` for channel n.
// TEMP: when the player turned voices off, `Game.exe` flaps the mouths from its table at
// 0x5C7FC0 instead (waits for: the sg0-menus config wired into sg0-app).
fn mouth_frame(vm: &Vm, slot: usize, frame: i32, lips: [u8; 3]) -> i32 {
    if frame != AUTO_FRAME {
        return frame;
    }
    (0..3)
        .find(|&n| {
            // Constants below `vars::FLAGS` and `vars::GLOBALS`: the reads always answer.
            vm.flag(SF_CHAANIME + n).unwrap_or(false)
                && vm.global(SW_ANIME0CHANO + n).unwrap_or(0) & (1 << slot) != 0
        })
        .map_or(0, |n| i32::from(lips[n]))
}

/// The pass a state of the layout is drawn in, or `None` when the expression does not use it
/// (`Game.exe` 0x43E430). States are drawn in file order; `ex` states of the high kinds go in
/// a second pass, over everything else.
fn pass_of(id: u32, index: usize, p: &Params) -> Option<usize> {
    // The game adds these as 32-bit integers.
    let face = p.face as u32;
    let (eye, mouth) = (p.eye as u32, p.mouth as u32);
    let face_frame = face.wrapping_mul(256);
    if id == 1
        || id == 0x2000_0000u32.wrapping_add(face)
        || id == 0x3000_0000u32.wrapping_add(face_frame).wrapping_add(eye)
        || id
            == 0x6000_0000u32
                .wrapping_add(face_frame)
                .wrapping_add(eye.wrapping_mul(3))
                .wrapping_add(mouth)
        || id == 0x4000_0000u32.wrapping_add(face_frame).wrapping_add(mouth)
    {
        return Some(0);
    }
    if id & 0xF000_0000 == 0x1000_0000 {
        // Pose parts: bit n - 1 of `SW_CHA1POSE` shows part n. For part 0 the game reads its
        // loop counter instead, set for every state but the first. SG0 has no pose part.
        return match id & 0xFF {
            0 => (index != 0).then_some(0),
            n @ 1..=32 => (p.pose as u32 >> (n - 1) & 1 != 0).then_some(0),
            _ => None,
        };
    }
    let ex = p.ex as u32;
    if ex != 0 && id == ex.wrapping_add(0x5000_0000) {
        return Some(usize::from(ex & 0x0FF0_0000 >= 0x00A0_0000));
    }
    None
}

/// A loaded sprite.
pub struct Sprite {
    /// `chara.mpk` entry of its sheet.
    pub id: i32,
    pub texture: TextureId,
    layout: CharaLayout,
    /// Sheet size, for texture coordinates.
    width: f32,
    height: f32,
}

impl Sprite {
    pub fn new(id: i32, texture: TextureId, layout: CharaLayout, width: u32, height: u32) -> Self {
        Self {
            id,
            texture,
            layout,
            width: width as f32,
            height: height as f32,
        }
    }

    /// Draws the expression `p` asks for at (`x`, `y`) script units with `alpha` (of 255,
    /// larger or negative values counting as 255, `Game.exe` 0x43B740).
    fn draw(
        &self,
        batch: &mut QuadBatch,
        p: &Params,
        (x, y): (i32, i32),
        alpha: i32,
        blend: Blend,
    ) {
        let alpha = u8::try_from(alpha).unwrap_or(255);
        let [_, r, g, b] = p.filter.to_be_bytes();
        let color = [r, g, b, alpha];
        // Whole pixels, truncated as the game does.
        let offset = [(x as f32 * UNIT).trunc(), (y as f32 * UNIT).trunc()];
        let m = p.matrix();
        // Deviation from `Game.exe`, which blends every tile: tiles the layout marks opaque
        // replace what is under them, when the sprite is upright, unscaled and fully shown,
        // so that each of their pixels is one opaque texel.
        let opaque = blend == Blend::Alpha && alpha == 255 && m == [1.0, 0.0, 0.0, 1.0];
        let size = TILE_SIZE as f32;
        let quad = |t: &Tile| {
            Quad::transformed(
                [t.x as f32, t.y as f32, size, size],
                m,
                offset,
                [
                    t.u as f32 / self.width,
                    t.v as f32 / self.height,
                    size / self.width,
                    size / self.height,
                ],
                color,
            )
        };
        for pass in 0..2 {
            for (index, (id, tiles)) in self.layout.states().enumerate() {
                if pass_of(id.0, index, p) != Some(pass) {
                    continue;
                }
                // Tiles of a state sit on a grid and never overlap, so its opaque ones may go
                // first: two draw calls per state instead of one per change of blending.
                if opaque {
                    for t in tiles.iter().filter(|t| t.opaque) {
                        batch.push(self.texture, Blend::Opaque, quad(t));
                    }
                }
                for t in tiles.iter().filter(|t| !(opaque && t.opaque)) {
                    batch.push(self.texture, blend, quad(t));
                }
            }
        }
    }
}

/// One character slot.
#[derive(Default)]
pub struct Character {
    /// The sprite shown. It stays while the next one loads: `Game.exe` holds the script
    /// until the new one is read and decoded, then puts it in its place (0x485030).
    pub sprite: Option<Box<Sprite>>,
    /// The `chara.mpk` entry asked for and on its way.
    pub pending: Option<i32>,
    pub params: Params,
}

impl Character {
    /// Draws the character, its afterimages first, as `Game.exe` does on each of its layers.
    // TEMP: draw through the background's effect when `SF_CHA1BGEFFECT` (2510) is set, as
    // `Game.exe` 0x43C5F0 does (waits for: background effects, `SW_BGEFF*`).
    pub fn compose(&self, batch: &mut QuadBatch) {
        let Some(sprite) = &self.sprite else {
            return;
        };
        let p = &self.params;
        let Some((blend, alpha)) = p.fade() else {
            return;
        };
        let [dx, dy] = p.offset;
        // Each record's entries from the last to the first.
        for record in p.afterimages.chunks_exact(AFTERIMAGE_ENTRIES) {
            for &[x, y, a] in record.iter().rev() {
                // Unsigned, as the game multiplies.
                let a = (a.wrapping_mul(alpha) as u32 >> 8) as i32;
                if a != 0 {
                    sprite.draw(batch, p, (x + dx, y + dy), a, blend);
                }
            }
        }
        let [x, y] = p.position;
        sprite.draw(batch, p, (x + dx, y + dy), alpha, blend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(face: i32, mouth: i32, ex: i32) -> Params {
        Params {
            face,
            mouth,
            ex,
            ..Params::default()
        }
    }

    #[test]
    fn the_expression_picks_body_face_and_mouth_and_high_ex_states_come_last() {
        let p = params(2, 1, 0x00A0_0003);
        assert_eq!(pass_of(1, 0, &p), Some(0));
        assert_eq!(pass_of(0x2000_0002, 1, &p), Some(0));
        assert_eq!(pass_of(0x4000_0201, 2, &p), Some(0));
        // Another face, another mouth frame.
        assert_eq!(pass_of(0x2000_0001, 3, &p), None);
        assert_eq!(pass_of(0x4000_0200, 4, &p), None);
        assert_eq!(pass_of(0x50A0_0003, 5, &p), Some(1));
        // A low `ex` state is drawn among the others.
        assert_eq!(pass_of(0x5010_0003, 5, &params(2, 1, 0x0010_0003)), Some(0));
    }

    #[test]
    fn fade_types_set_the_shader_and_scale_alpha_by_the_fade_count() {
        let p = Params {
            alpha: 256,
            fade_count: 128,
            ..Params::default()
        };
        assert_eq!(p.fade(), Some((Blend::Alpha, 256)));
        // A copy changed in place: struct update syntax in this closure crashes rustc 1.95
        // (broken MIR on the array field's length).
        let with = |fade_type| {
            let mut q = p;
            q.fade_type = fade_type;
            q.fade()
        };
        assert_eq!(with(1), Some((Blend::Alpha, 128)));
        assert_eq!(with(10), Some((Blend::Mono, 128)));
        assert_eq!(with(2), None);
        assert_eq!(with(4), None);
        // A fade at 0 shows nothing.
        assert_eq!(
            Params {
                fade_count: 0,
                fade_type: 1,
                ..p
            }
            .fade(),
            None
        );
    }

    #[test]
    fn size_and_turns_make_the_sprite_matrix() {
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
        // Unscaled at 0 and at 1000.
        assert_eq!(Params::default().matrix(), [1.0, 0.0, 0.0, 1.0]);
        let half = Params {
            size: [500, 2000],
            ..Params::default()
        };
        assert!(close(half.matrix(), [0.5, 0.0, 0.0, 2.0]));
        // A quarter turn around z (16384 of 65536): x goes down, y goes left.
        let turned = Params {
            rotation: [0, 0, 16384],
            ..Params::default()
        };
        assert!(close(turned.matrix(), [0.0, -1.0, 1.0, 0.0]));
        // Half a turn around y mirrors x.
        let mirrored = Params {
            rotation: [0, 32768, 0],
            ..Params::default()
        };
        assert!(close(mirrored.matrix(), [-1.0, 0.0, 0.0, 1.0]));
    }
}
