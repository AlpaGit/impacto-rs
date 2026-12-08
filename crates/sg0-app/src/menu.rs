//! The game's menus on screen: the pictures the scripts load into texture slots (`LoadPic`),
//! and the draw lists of `sg0-menus` turned into quads.
//!
//! `_system.scx` loads 29 sheets of `system.mpk` at startup: 179 MB of BC blocks, 724 MB once
//! decoded. A slot is only read the first time a menu draws from it, so a session holds the
//! sheets it shows; on GPUs that sample BC (PC, most browsers) they stay compressed.

use sg0_menus::draw::{Blend as MenuBlend, opacity};
use sg0_menus::{DrawCmd, DrawList, Rect, Surface};

use crate::assets::{Archive, FileId, Request};
use crate::render::{Blend, Fade, Quad, QuadBatch, TextureId, WarpedQuad};

/// `LoadPic`'s archive number for `system.mpk` (`_system.scx` loads every menu sheet so).
const SYSTEM_ARCHIVE: i32 = 2;
/// `LoadPic`'s archive number for `mask.mpk`: `_system.scx` puts mask n in slot 100 + n.
const MASK_ARCHIVE: i32 = 4;
/// `LoadPic`'s archive number for `manual.mpk`, the help's pages. `Game.exe` 0x449AB0
/// mounts the archives into objects 0x3A8 bytes apart from 0x2EE76D8, which the number
/// picks: bg 0, chara 1, system 2, script 3, mask 4, voice 5, se 6, bgm 7, manual 12.
const MANUAL_ARCHIVE: i32 = 12;
/// Texture slots the game numbers, render targets (200 and up) and save thumbnails included.
const SLOTS: usize = 320;
/// Render targets are the size of the screen, but for [`THUMBNAIL_TARGET`].
const TARGET_SIZE: (u32, u32) = (1920, 1080);
/// Render target 3, where the scene is captured at 1/8 for the save slots' pictures. The
/// game makes it 256 x 135 (`Game.exe` 0x44A31C) and reads its first 240 columns.
pub const THUMBNAIL_TARGET: Surface = Surface(203);
pub const THUMBNAIL_SIZE: (u32, u32) = (240, 135);

/// The size of the render target of `surface`.
pub fn target_size(surface: Surface) -> (u32, u32) {
    if surface == THUMBNAIL_TARGET {
        THUMBNAIL_SIZE
    } else {
        TARGET_SIZE
    }
}

/// One texture slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Slot {
    #[default]
    Empty,
    /// The scripts put `file` of an archive here; read on first use.
    Assigned(Archive, FileId),
    Loading(Archive, FileId),
    /// A draw list renders into this slot; the app creates the target after the frame.
    TargetWanted,
    Ready {
        texture: TextureId,
        width: u32,
        height: u32,
        /// Archive entry this texture came from, or `None` for render targets and thumbnails.
        origin: Option<(Archive, FileId)>,
    },
}

/// The backgrounds' surfaces (`$W[3400 + slot]`) and their pictures, with their sizes.
pub type Backgrounds = [(i32, Option<(TextureId, u32, u32)>); 8];

/// The texture slots of the game.
pub struct Surfaces {
    slots: Box<[Slot; SLOTS]>,
}

impl Default for Surfaces {
    fn default() -> Self {
        Self {
            slots: Box::new([Slot::Empty; SLOTS]),
        }
    }
}

impl Surfaces {
    /// `LoadPic(surface, archive, file)`. Returns the texture the slot held, to free.
    pub fn assign(&mut self, surface: i32, archive: i32, file: i32) -> Option<TextureId> {
        let slot = self.slot_mut(surface)?;
        let old = texture_of(*slot);
        *slot = match (archive, u32::try_from(file)) {
            (SYSTEM_ARCHIVE, Ok(file)) => Slot::Assigned(Archive::SYSTEM, FileId(file)),
            (MASK_ARCHIVE, Ok(file)) => Slot::Assigned(Archive::MASK, FileId(file)),
            (MANUAL_ARCHIVE, Ok(file)) => Slot::Assigned(Archive::MANUAL, FileId(file)),
            _ => {
                tracing::warn!(surface, archive, file, "picture of an unknown archive");
                Slot::Empty
            }
        };
        old
    }

    /// `ReleaseSurf`. Returns the texture to free.
    pub fn release(&mut self, surface: i32) -> Option<TextureId> {
        let slot = self.slot_mut(surface)?;
        let old = texture_of(*slot);
        *slot = Slot::Empty;
        old
    }

    /// A slot whose render target a draw list asked for, to create with
    /// [`crate::render::Renderer::create_target`] and give with [`Self::set_target`].
    pub fn wanted_target(&self) -> Option<Surface> {
        let i = self.slots.iter().position(|s| *s == Slot::TargetWanted)?;
        // INVARIANT: SLOTS fits in u16.
        Some(Surface(i as u16))
    }

    /// A render target took this slot (see [`crate::render::Renderer::create_target`]).
    pub fn set_target(&mut self, surface: Surface, texture: TextureId) {
        let (width, height) = target_size(surface);
        self.set_texture(surface, texture, width, height);
    }

    /// A texture the host made took this slot (a save slot's picture). Returns the texture
    /// it held, to free unless it is `texture` itself.
    pub fn set_texture(
        &mut self,
        surface: Surface,
        texture: TextureId,
        width: u32,
        height: u32,
    ) -> Option<TextureId> {
        let slot = self.slots.get_mut(usize::from(surface.0))?;
        let old = texture_of(*slot);
        *slot = Slot::Ready {
            texture,
            width,
            height,
            origin: None,
        };
        old
    }

    /// No picture was put in the slot.
    fn is_empty(&self, surface: Surface) -> bool {
        matches!(self.slots.get(usize::from(surface.0)), Some(Slot::Empty))
    }

    /// The texture a slot holds, if any.
    pub fn texture(&self, surface: Surface) -> Option<TextureId> {
        texture_of(*self.slots.get(usize::from(surface.0))?)
    }

    /// The texture of a slot and its size, or `None` while it is empty or loading. A slot
    /// assigned but never read starts loading: `request` asks for its sheet, as GPU blocks
    /// when `blocks` (the GPU samples BC).
    pub fn get(
        &mut self,
        surface: Surface,
        blocks: bool,
        request: &mut impl FnMut(Request),
    ) -> Option<(TextureId, u32, u32)> {
        let slot = self.slots.get_mut(usize::from(surface.0))?;
        match *slot {
            Slot::Ready {
                texture,
                width,
                height,
                ..
            } => Some((texture, width, height)),
            Slot::Assigned(archive, file) => {
                *slot = Slot::Loading(archive, file);
                request(Request::Sheet(archive, file, blocks));
                None
            }
            Slot::Empty | Slot::Loading(..) | Slot::TargetWanted => None,
        }
    }

    /// A sheet arrived: every slot waiting for it takes it. Returns whether one did; if none
    /// does, the caller frees `texture`.
    pub fn loaded(
        &mut self,
        archive: Archive,
        file: FileId,
        texture: TextureId,
        width: u32,
        height: u32,
    ) -> bool {
        // Two slots never wait for one file at once: the first takes it.
        let loading = Slot::Loading(archive, file);
        match self.slots.iter_mut().find(|s| **s == loading) {
            Some(slot) => {
                *slot = Slot::Ready {
                    texture,
                    width,
                    height,
                    origin: Some((archive, file)),
                };
                true
            }
            None => false,
        }
    }

    /// Resets every slot loaded from (or loading from) one of `archives` back to
    /// [`Slot::Assigned`] so it reloads from the active language overlay on next draw.
    /// Render targets, save thumbnails, and other archives stay untouched.
    pub fn reload_archives(&mut self, archives: &[Archive], freed: &mut Vec<TextureId>) {
        for slot in self.slots.iter_mut() {
            match *slot {
                Slot::Ready {
                    texture,
                    origin: Some((archive, file)),
                    ..
                } if archives.contains(&archive) => {
                    freed.push(texture);
                    *slot = Slot::Assigned(archive, file);
                }
                Slot::Loading(archive, file) if archives.contains(&archive) => {
                    *slot = Slot::Assigned(archive, file);
                }
                _ => {}
            }
        }
    }

    /// A sheet could not be read: its slots stay empty.
    pub fn failed(&mut self, archive: Archive, file: FileId) {
        let loading = Slot::Loading(archive, file);
        for slot in self.slots.iter_mut() {
            if *slot == loading {
                *slot = Slot::Empty;
            }
        }
    }

    /// The render target of `surface`, or `None` until it exists: it is then asked for
    /// ([`Self::wanted_target`]).
    pub fn target(&mut self, surface: Surface) -> Option<TextureId> {
        let slot = self.slots.get_mut(usize::from(surface.0))?;
        match *slot {
            Slot::Ready { texture, .. } => Some(texture),
            _ => {
                self.want_target(surface);
                None
            }
        }
    }

    fn want_target(&mut self, surface: Surface) {
        if let Some(slot @ Slot::Empty) = self.slots.get_mut(usize::from(surface.0)) {
            *slot = Slot::TargetWanted;
        }
    }

    fn slot_mut(&mut self, surface: i32) -> Option<&mut Slot> {
        usize::try_from(surface)
            .ok()
            .and_then(|i| self.slots.get_mut(i))
    }
}

fn texture_of(slot: Slot) -> Option<TextureId> {
    match slot {
        Slot::Ready { texture, .. } => Some(texture),
        _ => None,
    }
}

/// What a draw list draws with beyond its slots.
pub struct Painter<'a, R> {
    pub surfaces: &'a mut Surfaces,
    pub backgrounds: Backgrounds,
    /// Sheets load as GPU blocks (the GPU samples BC).
    pub blocks: bool,
    pub request: R,
    /// A texture with a white texel at `white_uv`, for plain rectangles.
    pub white: TextureId,
    pub white_uv: [f32; 4],
}

impl<R: FnMut(Request)> Painter<'_, R> {
    /// Adds the commands of `list` to `batch`. A command whose texture is not there yet is
    /// left out this frame.
    /// A target that does not exist yet is asked for ([`Surfaces::wanted_target`]); what
    /// is drawn into it is left out until then.
    pub fn draw(&mut self, list: &DrawList, batch: &mut QuadBatch) {
        let mut skip = false;
        for cmd in list.cmds() {
            match *cmd {
                DrawCmd::BeginTarget { target, clear } => match self.texture(target) {
                    Some((texture, ..)) => batch.begin_target(texture, Some(clear)),
                    None => {
                        self.surfaces.want_target(target);
                        skip = true;
                    }
                },
                DrawCmd::EndTarget if skip => skip = false,
                _ if skip => {}
                _ => self.command(cmd, batch),
            }
        }
    }

    fn texture(&mut self, surface: Surface) -> Option<(TextureId, u32, u32)> {
        // `Game.exe` keeps the backgrounds among the same surfaces: `BGload` fills surface
        // `$W[3400 + slot]`. The scene holds them apart, so a slot no picture holds shows
        // the background whose surface it is.
        if self.surfaces.is_empty(surface) {
            return background(&self.backgrounds, surface);
        }
        self.surfaces.get(surface, self.blocks, &mut self.request)
    }

    fn command(&mut self, cmd: &DrawCmd, batch: &mut QuadBatch) {
        match *cmd {
            DrawCmd::Sprite {
                surface,
                src,
                dst,
                color,
                alpha,
                blend,
            } => {
                let Some((texture, w, h)) = self.texture(surface) else {
                    return;
                };
                let quad = Quad::rect(rect(dst), uv(src, w, h), rgba(color, opacity(alpha)));
                batch.push(texture, blend_of(blend), quad);
            }
            DrawCmd::Rotated {
                surface,
                src,
                center,
                size,
                angle,
                color,
                alpha,
                blend,
            } => {
                let Some((texture, w, h)) = self.texture(surface) else {
                    return;
                };
                let (sin, cos) = angle.sin_cos();
                let [width, height] = size;
                let quad = Quad::transformed(
                    [-width / 2.0, -height / 2.0, width, height],
                    // y points down: a positive angle turns clockwise on screen.
                    [cos, -sin, sin, cos],
                    center,
                    uv(src, w, h),
                    rgba(color, opacity(alpha)),
                );
                batch.push(texture, blend_of(blend), quad);
            }
            DrawCmd::Masked {
                surface,
                src,
                mask,
                mask_at,
                dst,
                color,
                level,
                range,
                blend,
            } => {
                let (Some((texture, w, h)), Some((mask, mw, mh))) =
                    (self.texture(surface), self.texture(mask))
                else {
                    return;
                };
                let [x, y] = dst;
                let quad = Quad::rect([x, y, src.w, src.h], uv(src, w, h), rgba(color, 1.0));
                let mask_uv = uv(Rect::new(mask_at[0], mask_at[1], src.w, src.h), mw, mh);
                let blend = match blend {
                    MenuBlend::Alpha => Blend::Masked(mask),
                    MenuBlend::Add => Blend::MaskedAdd(mask),
                };
                batch.push_masked(
                    texture,
                    blend,
                    quad,
                    mask_uv,
                    Fade::new(level, range, false),
                );
            }
            DrawCmd::Faded {
                surface,
                src,
                dst,
                mask,
                mask_src,
                color,
                alpha,
            } => {
                let (Some((texture, w, h)), Some((mask, mw, mh))) =
                    (self.texture(surface), self.texture(mask))
                else {
                    return;
                };
                let quad = Quad::rect(rect(dst), uv(src, w, h), rgba(color, opacity(alpha)));
                // The mask's alpha multiplies the texel's.
                let fade = Fade {
                    scale: 1.0,
                    offset: 0.0,
                };
                batch.push_masked(
                    texture,
                    Blend::Masked(mask),
                    quad,
                    uv(mask_src, mw, mh),
                    fade,
                );
            }
            DrawCmd::Quad {
                surface,
                src,
                corners,
                color,
                alpha,
            } => {
                let Some((texture, w, h)) = self.texture(surface) else {
                    return;
                };
                let quad = WarpedQuad {
                    corners,
                    uv: uv(src, w, h),
                    color: rgba(color, opacity(alpha)),
                };
                batch.push_warped(texture, quad);
            }
            DrawCmd::Fill { dst, color, alpha } => {
                let quad = Quad::rect(rect(dst), self.white_uv, rgba(color, opacity(alpha)));
                batch.push(self.white, Blend::Alpha, quad);
            }
            // Handled by `draw`.
            DrawCmd::BeginTarget { .. } => {}
            DrawCmd::EndTarget => batch.end_target(),
        }
    }
}

fn rect(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.w, r.h]
}

/// Texture coordinates of `src`, in pixels of a `w` x `h` texture; an empty `src` is the
/// whole texture.
fn uv(src: Rect, w: u32, h: u32) -> [f32; 4] {
    if src.w == 0.0 || src.h == 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let (w, h) = (w as f32, h as f32);
    [src.x / w, src.y / h, src.w / w, src.h / h]
}

/// A 0xRRGGBB colour at `opacity` (0 to 1).
fn rgba(color: u32, opacity: f32) -> [u8; 4] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b, (opacity * 255.0).round() as u8]
}

fn blend_of(blend: MenuBlend) -> Blend {
    match blend {
        MenuBlend::Alpha => Blend::Alpha,
        MenuBlend::Add => Blend::Add,
    }
}

/// The picture of the background kept in `surface`, once loaded.
pub fn background(backgrounds: &Backgrounds, surface: Surface) -> Option<(TextureId, u32, u32)> {
    let &(_, picture) = backgrounds
        .iter()
        .find(|(s, _)| *s == i32::from(surface.0))?;
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painter_draw(surfaces: &mut Surfaces, list: &DrawList) -> (QuadBatch, Vec<Request>) {
        let mut asked = Vec::new();
        let mut batch = QuadBatch::with_capacity(4);
        let mut painter = Painter {
            surfaces,
            backgrounds: [(-1, None); 8],
            blocks: false,
            request: |r| asked.push(r),
            white: TextureId(99),
            white_uv: [0.0; 4],
        };
        painter.draw(list, &mut batch);
        (batch, asked)
    }

    #[test]
    fn a_sheet_loads_on_first_use_and_sprites_sample_it_by_pixels() {
        let mut surfaces = Surfaces::default();
        surfaces.assign(96, SYSTEM_ARCHIVE, 15);
        let mut list = DrawList::with_capacity(1);
        list.push(DrawCmd::Sprite {
            surface: Surface(96),
            src: Rect::new(100.0, 50.0, 200.0, 100.0),
            dst: Rect::new(10.0, 20.0, 200.0, 100.0),
            color: 0xFF_80_00,
            alpha: 128,
            blend: MenuBlend::Add,
        });
        // Not there yet: asked for once, nothing drawn.
        let (batch, asked) = painter_draw(&mut surfaces, &list);
        assert_eq!(asked, [Request::Sheet(Archive::SYSTEM, FileId(15), false)]);
        assert!(batch.quads().is_empty());
        let (_, asked) = painter_draw(&mut surfaces, &list);
        assert!(asked.is_empty());
        assert!(surfaces.loaded(Archive::SYSTEM, FileId(15), TextureId(3), 1000, 500));
        let (batch, _) = painter_draw(&mut surfaces, &list);
        let quad = batch.quads()[0];
        assert_eq!(quad.origin, [10.0, 20.0]);
        assert_eq!(quad.uv, [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(quad.color, [255, 128, 0, 128]);
        assert_eq!(batch.draws()[0].blend, Blend::Add);
    }

    #[test]
    fn a_rotated_sprite_turns_around_its_centre() {
        let mut surfaces = Surfaces::default();
        surfaces.set_target(Surface(206), TextureId(1));
        let mut list = DrawList::with_capacity(1);
        list.push(DrawCmd::Rotated {
            surface: Surface(206),
            src: Rect::new(0.0, 0.0, 0.0, 0.0),
            center: [100.0, 100.0],
            size: [20.0, 10.0],
            angle: std::f32::consts::FRAC_PI_2,
            color: 0xFF_FF_FF,
            alpha: 256,
            blend: MenuBlend::Alpha,
        });
        let (batch, _) = painter_draw(&mut surfaces, &list);
        let q = batch.quads()[0];
        let close =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        // A quarter turn: the top left corner (-10, -5) lands at (5, -10) from the centre.
        assert!(close(q.origin, [105.0, 90.0]), "{:?}", q.origin);
        assert!(close(q.x_axis, [0.0, 20.0]), "{:?}", q.x_axis);
        assert_eq!(q.uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn reload_archives_resets_only_matching_sheets_and_keeps_targets_and_masks() {
        let mut surfaces = Surfaces::default();
        surfaces.assign(10, SYSTEM_ARCHIVE, 1);
        surfaces.assign(11, MANUAL_ARCHIVE, 2);
        surfaces.assign(100, MASK_ARCHIVE, 3);
        surfaces.set_target(Surface(200), TextureId(50));

        let mut asked = Vec::new();
        assert!(
            surfaces
                .get(Surface(10), false, &mut |r| asked.push(r))
                .is_none()
        );
        assert!(surfaces.loaded(Archive::SYSTEM, FileId(1), TextureId(10), 64, 64));
        assert!(
            surfaces
                .get(Surface(11), false, &mut |r| asked.push(r))
                .is_none()
        );
        assert!(
            surfaces
                .get(Surface(100), false, &mut |r| asked.push(r))
                .is_none()
        );
        assert!(surfaces.loaded(Archive::MASK, FileId(3), TextureId(100), 64, 64));

        let mut freed = Vec::new();
        surfaces.reload_archives(&[Archive::SYSTEM, Archive::MANUAL], &mut freed);
        assert_eq!(freed, [TextureId(10)]);
        // Mask and render target stay intact.
        assert_eq!(surfaces.texture(Surface(100)), Some(TextureId(100)));
        assert_eq!(surfaces.texture(Surface(200)), Some(TextureId(50)));
        // System and Manual slots re-request on next draw.
        asked.clear();
        assert!(
            surfaces
                .get(Surface(10), false, &mut |r| asked.push(r))
                .is_none()
        );
        assert!(
            surfaces
                .get(Surface(11), false, &mut |r| asked.push(r))
                .is_none()
        );
        assert_eq!(
            asked,
            [
                Request::Sheet(Archive::SYSTEM, FileId(1), false),
                Request::Sheet(Archive::MANUAL, FileId(2), false),
            ]
        );
    }
}
