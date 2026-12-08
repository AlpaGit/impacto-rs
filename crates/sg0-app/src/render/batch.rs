//! Textured quads collected for one frame and grouped into as few draw calls as possible.

/// One textured parallelogram, as the vertex shader reads it (one instance per quad): the
/// source rectangle's top left lands on `origin`, its top edge along `x_axis` and its left
/// edge along `y_axis`. A plain rectangle has axes (width, 0) and (0, height); rotated and
/// scaled sprites (`Game.exe`'s characters, the menus' rotated sprites) only change the axes.
///
/// Deviation from impacto, which writes four 40-byte vertices per sprite (float colour and
/// mask coordinates in each): one 44-byte instance, a quarter of the upload per sprite.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quad {
    /// In design pixels.
    pub origin: [f32; 2],
    pub x_axis: [f32; 2],
    pub y_axis: [f32; 2],
    /// Source in texture coordinates (0 to 1): u, v, width, height.
    pub uv: [f32; 4],
    /// Multiplied with the texel: RGBA, straight alpha.
    pub color: [u8; 4],
}

impl Quad {
    /// An upright rectangle: `dst` is x, y, width, height in design pixels.
    pub const fn rect(dst: [f32; 4], uv: [f32; 4], color: [u8; 4]) -> Self {
        let [x, y, w, h] = dst;
        Self {
            origin: [x, y],
            x_axis: [w, 0.0],
            y_axis: [0.0, h],
            uv,
            color,
        }
    }

    /// `dst` mapped through the linear part `m` (row major: x' = m[0] x + m[1] y,
    /// y' = m[2] x + m[3] y) then moved by `offset`.
    pub fn transformed(
        dst: [f32; 4],
        m: [f32; 4],
        offset: [f32; 2],
        uv: [f32; 4],
        color: [u8; 4],
    ) -> Self {
        let [x, y, w, h] = dst;
        let apply = |x: f32, y: f32| [m[0] * x + m[1] * y, m[2] * x + m[3] * y];
        let [ox, oy] = apply(x, y);
        Self {
            origin: [ox + offset[0], oy + offset[1]],
            x_axis: apply(w, 0.0),
            y_axis: apply(0.0, h),
            uv,
            color,
        }
    }
}

/// A quad drawn through a mask, as `Game.exe`'s "fade by an alpha surface" shaders
/// (`sh002ttlv_ps.cg`, inverted `sh003ttlv_ps.cg`): the texel's alpha is multiplied by
/// `saturate(mask.a * fade[0] + fade[1])`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MaskedQuad {
    pub quad: Quad,
    /// Source in the mask texture (0 to 1): u, v, width, height.
    pub mask_uv: [f32; 4],
    /// See [`Fade`].
    pub fade: [f32; 2],
}

/// A quadrilateral warped between four arbitrary corners (top left, bottom left, top right,
/// bottom right), tessellated in the vertex shader as a 9 x 16 bilinear grid matching
/// `Game.exe` 0x46F630 (the phone's screen on the turning red handset).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WarpedQuad {
    /// Four corners in design pixels: `[tl, bl, tr, br]`.
    pub corners: [[f32; 2]; 4],
    /// Source in texture coordinates (0 to 1): u, v, width, height.
    pub uv: [f32; 4],
    /// Multiplied with the texel: RGBA, straight alpha.
    pub color: [u8; 4],
}

/// The two constants of a mask fade, `Game.exe` 0x44C580: `base` runs from 0 (nothing
/// shown) to `range + 256` (all shown); the mask's alpha decides where it shows first, over
/// a soft edge of `range` steps (16 when the scripts give 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    pub scale: f32,
    pub offset: f32,
}

impl Fade {
    pub fn new(base: i32, range: i32, inverted: bool) -> Self {
        let range = if range == 0 { 16 } else { range };
        let base = base.clamp(0, range + 256);
        // The shader's AlphaRange and ConstAlpha.
        let scale = 256.0 / range as f32;
        let offset = (255 - base) as f32 * scale / 255.0;
        // The inverted shader reads `1 - mask`: (1 - m) * scale - offset.
        if inverted {
            Self {
                scale: -scale,
                offset: scale - offset,
            }
        } else {
            Self {
                scale,
                offset: -offset,
            }
        }
    }
}

/// A texture of the [`super::Renderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureId(pub(crate) u32);

/// How a quad combines with what is under it, and what its fragment shader does. Each is one
/// of `Game.exe`'s shaders (`shader.mpk`), in premultiplied alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    /// Replaces it: for fully opaque pictures, cheaper on mobile GPUs.
    Opaque,
    /// Premultiplied alpha blending (`sh001tlv_ps.cg`).
    Alpha,
    /// A coverage texture (the game font): the quad's colour where it is covered, blended like
    /// [`Self::Alpha`] (`sh004tlv_ps.cg`).
    Text,
    /// Grey by luma, then tinted (`sh030tlv_ps.cg`).
    Mono,
    /// Grey by luma, the tint laid over it in overlay mode (`sh031tlv_ps.cg`).
    MonoOverlay,
    /// Tinted, then colours inverted (`sh032tlv_ps.cg`).
    Invert,
    /// Through a mask texture: the quads of [`QuadBatch::masked`].
    Masked(TextureId),
    /// Through a mask texture and added to what is under it (`Game.exe`'s blend mode 2 with
    /// 0x44C0B0: the menus' emblems).
    MaskedAdd(TextureId),
    /// Added to what is under it, scaled by its alpha (`Game.exe`'s blend mode 2: the
    /// menus' emblems and glowing buttons).
    Add,
    /// Through a mask texture whose red channel is the alpha: the movies with alpha, whose
    /// web pack files carry it as grey under the picture.
    #[cfg_attr(
        not(target_arch = "wasm32"),
        allow(dead_code, reason = "constructed by web RGBA alpha-stacked movies")
    )]
    MaskedLuma(TextureId),
    /// Bilinearly warped quadrilateral ([`QuadBatch::warped`]), alpha-blended: `Game.exe`
    /// 0x46F630's 9 x 16 tessellated grid for the turning phone handset.
    Warped,
    /// BT.709 limited-range NV12 video: `texture` is the Y plane (`R8Unorm`), payload is the
    /// interleaved UV plane (`Rg8Unorm`).
    #[cfg_attr(
        target_arch = "wasm32",
        allow(dead_code, reason = "constructed by native NV12 movies")
    )]
    MovieNv12(TextureId),
    /// Alpha-stacked BT.709 limited-range NV12 video (`imv005..imv007`): top half is RGB,
    /// bottom half is limited-range luma alpha.
    #[cfg_attr(
        target_arch = "wasm32",
        allow(dead_code, reason = "constructed by native NV12 movies")
    )]
    MovieNv12Alpha(TextureId),
}

impl Blend {
    /// The mask of the masked modes, whose quads are in [`QuadBatch::masked`].
    pub fn mask(self) -> Option<TextureId> {
        match self {
            Self::Masked(mask) | Self::MaskedAdd(mask) | Self::MaskedLuma(mask) => Some(mask),
            _ => None,
        }
    }

    /// The interleaved UV plane texture of NV12 video modes (drawn via [`QuadBatch::quads`]).
    pub fn nv12_uv(self) -> Option<TextureId> {
        match self {
            Self::MovieNv12(uv) | Self::MovieNv12Alpha(uv) => Some(uv),
            _ => None,
        }
    }
}

/// Consecutive quads sharing one texture and blend mode: one draw call. `first` indexes
/// [`QuadBatch::quads`], or [`QuadBatch::masked`] for [`Blend::Masked`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw {
    pub texture: TextureId,
    pub blend: Blend,
    pub first: u32,
    pub count: u32,
}

/// Draws into one target: the screen (`None`), or a texture of
/// `Renderer::create_target`, cleared first to `clear` when given. They start at draw
/// `first` and end where the next pass starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pass {
    pub target: Option<TextureId>,
    pub clear: Option<[u8; 4]>,
    first: usize,
}

/// Quads in drawing order. The lists keep their capacity from frame to frame, so a frame
/// allocates nothing once the batch has grown to the largest scene seen.
pub struct QuadBatch {
    quads: Vec<Quad>,
    /// Kept apart: only fades use them, and their instances are larger.
    masked: Vec<MaskedQuad>,
    /// Kept apart: only the turning red phone uses warped quads.
    warped: Vec<WarpedQuad>,
    draws: Vec<Draw>,
    /// Never empty: the first pass draws to the screen.
    passes: Vec<Pass>,
}

const SCREEN: Pass = Pass {
    target: None,
    clear: None,
    first: 0,
};

impl QuadBatch {
    pub fn with_capacity(quads: usize) -> Self {
        Self {
            quads: Vec::with_capacity(quads),
            masked: Vec::new(),
            warped: Vec::new(),
            // A new draw starts at each texture change: far fewer than quads in practice.
            draws: Vec::with_capacity(quads / 8 + 1),
            // A screen pass and, at most, a target and the screen again.
            passes: {
                let mut passes = Vec::with_capacity(3);
                passes.push(SCREEN);
                passes
            },
        }
    }

    pub fn clear(&mut self) {
        self.quads.clear();
        self.masked.clear();
        self.warped.clear();
        self.draws.clear();
        self.passes.clear();
        self.passes.push(SCREEN);
    }

    /// The quads from here on draw into `target`, cleared first to `clear` when given,
    /// until [`Self::end_target`].
    pub fn begin_target(&mut self, target: TextureId, clear: Option<[u8; 4]>) {
        self.start_pass(Pass {
            target: Some(target),
            clear,
            first: 0,
        });
    }

    /// The quads from here on draw to the screen again, over what it already shows.
    pub fn end_target(&mut self) {
        self.start_pass(SCREEN);
    }

    fn start_pass(&mut self, pass: Pass) {
        let first = self.draws.len();
        match self.passes.last_mut() {
            // A pass without draws is replaced; the screen's first one keeps its clear.
            Some(last) if last.first == first && (last.target.is_some() || first > 0) => {
                *last = Pass { first, ..pass };
            }
            _ => self.passes.push(Pass { first, ..pass }),
        }
    }

    pub fn passes(&self) -> &[Pass] {
        &self.passes
    }

    /// The draws of pass `index`.
    pub fn pass_draws(&self, index: usize) -> &[Draw] {
        let first = self.passes[index].first;
        let end = self
            .passes
            .get(index + 1)
            .map_or(self.draws.len(), |p| p.first);
        &self.draws[first..end]
    }

    /// Adds a quad on top of the previous ones; it joins the last draw if it uses the same
    /// texture and blend mode.
    ///
    /// # Panics
    /// With a masked mode, which [`Self::push_masked`] takes.
    pub fn push(&mut self, texture: TextureId, blend: Blend, quad: Quad) {
        assert!(
            blend.mask().is_none() && blend != Blend::Warped,
            "masked and warped quads use push_masked / push_warped"
        );
        // INVARIANT: a frame never holds 4 billion quads, the GPU could not draw them anyway.
        let index = self.quads.len() as u32;
        self.quads.push(quad);
        self.join(texture, blend, index);
    }

    /// Adds a warped quadrilateral tessellated as a 9 x 16 grid (`Game.exe` 0x46F630).
    pub fn push_warped(&mut self, texture: TextureId, quad: WarpedQuad) {
        // INVARIANT: as in `push`.
        let index = self.warped.len() as u32;
        self.warped.push(quad);
        self.join(texture, Blend::Warped, index);
    }

    /// Adds a quad drawn through `mask`, sampled at `mask_uv`, with `fade`.
    ///
    /// # Panics
    /// With a mode that is not masked ([`Blend::mask`]).
    pub fn push_masked(
        &mut self,
        texture: TextureId,
        blend: Blend,
        quad: Quad,
        mask_uv: [f32; 4],
        fade: Fade,
    ) {
        assert!(blend.mask().is_some(), "push_masked takes a masked mode");
        // INVARIANT: as in `push`.
        let index = self.masked.len() as u32;
        self.masked.push(MaskedQuad {
            quad,
            mask_uv,
            fade: [fade.scale, fade.offset],
        });
        self.join(texture, blend, index);
    }

    fn join(&mut self, texture: TextureId, blend: Blend, index: u32) {
        // A draw never spans two passes.
        let pass_start = self.passes.last().map_or(0, |p| p.first);
        let in_pass = self.draws.len() > pass_start;
        match self.draws.last_mut() {
            Some(draw) if in_pass && draw.texture == texture && draw.blend == blend => {
                draw.count += 1;
            }
            _ => self.draws.push(Draw {
                texture,
                blend,
                first: index,
                count: 1,
            }),
        }
    }

    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    pub fn masked(&self) -> &[MaskedQuad] {
        &self.masked
    }

    pub fn warped(&self) -> &[WarpedQuad] {
        &self.warped
    }

    /// Every draw of the frame; the renderer reads them pass by pass.
    #[cfg(test)]
    pub fn draws(&self) -> &[Draw] {
        &self.draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x: f32) -> Quad {
        Quad::rect([x, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0], [255; 4])
    }

    #[test]
    fn quads_sharing_texture_and_blend_share_a_draw_and_order_is_kept() {
        let (a, b) = (TextureId(0), TextureId(1));
        let (o, t) = (Blend::Opaque, Blend::Alpha);
        let mut batch = QuadBatch::with_capacity(5);
        for (texture, blend, x) in [
            (a, t, 0.0),
            (a, t, 1.0),
            (b, t, 2.0),
            (a, t, 3.0),
            (a, o, 4.0),
        ] {
            batch.push(texture, blend, quad(x));
        }
        let draws: Vec<(TextureId, Blend, u32, u32)> = batch
            .draws()
            .iter()
            .map(|d| (d.texture, d.blend, d.first, d.count))
            .collect();
        assert_eq!(
            draws,
            [(a, t, 0, 2), (b, t, 2, 1), (a, t, 3, 1), (a, o, 4, 1)]
        );
        let xs: Vec<f32> = batch.quads().iter().map(|q| q.origin[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn masked_quads_index_their_own_list_between_plain_draws() {
        let (a, m) = (TextureId(0), TextureId(1));
        let fade = Fade::new(100, 16, false);
        let mut batch = QuadBatch::with_capacity(4);
        batch.push(a, Blend::Alpha, quad(0.0));
        batch.push_masked(a, Blend::Masked(m), quad(1.0), [0.0; 4], fade);
        batch.push_masked(a, Blend::Masked(m), quad(2.0), [0.0; 4], fade);
        batch.push(a, Blend::Alpha, quad(3.0));
        let draws: Vec<(Blend, u32, u32)> = batch
            .draws()
            .iter()
            .map(|d| (d.blend, d.first, d.count))
            .collect();
        assert_eq!(
            draws,
            [
                (Blend::Alpha, 0, 1),
                (Blend::Masked(m), 0, 2),
                (Blend::Alpha, 1, 1)
            ]
        );
        assert_eq!(batch.masked()[1].quad, quad(2.0));
    }

    #[test]
    fn targets_split_the_draws_into_passes_and_draws_never_span_them() {
        let (a, t) = (TextureId(0), TextureId(1));
        let mut batch = QuadBatch::with_capacity(4);
        batch.push(a, Blend::Alpha, quad(0.0));
        batch.begin_target(t, Some([0, 0, 0, 255]));
        batch.push(a, Blend::Alpha, quad(1.0));
        batch.end_target();
        batch.push(t, Blend::Add, quad(2.0));
        batch.push(a, Blend::Alpha, quad(3.0));
        let passes: Vec<(Option<TextureId>, usize)> = (0..batch.passes().len())
            .map(|i| (batch.passes()[i].target, batch.pass_draws(i).len()))
            .collect();
        assert_eq!(passes, [(None, 1), (Some(t), 1), (None, 2)]);
        assert_eq!(batch.passes()[1].clear, Some([0, 0, 0, 255]));
    }

    #[test]
    fn clear_starts_a_new_frame() {
        let mut batch = QuadBatch::with_capacity(1);
        batch.push(TextureId(0), Blend::Alpha, quad(0.0));
        batch.clear();
        batch.push(TextureId(0), Blend::Alpha, quad(5.0));
        assert_eq!(batch.quads(), [quad(5.0)]);
        assert_eq!(batch.draws().len(), 1);
    }

    #[test]
    fn a_quarter_turn_maps_the_rectangle_onto_its_rotated_place() {
        // x' = -y, y' = x: (10, 20, 4 x 2) turns around the origin.
        let q = Quad::transformed(
            [10.0, 20.0, 4.0, 2.0],
            [0.0, -1.0, 1.0, 0.0],
            [100.0, 0.0],
            [0.0; 4],
            [255; 4],
        );
        assert_eq!(q.origin, [80.0, 10.0]);
        assert_eq!(q.x_axis, [0.0, 4.0]);
        assert_eq!(q.y_axis, [-2.0, 0.0]);
    }

    /// The mask fade's alpha for a mask value `m`, as the shader computes it.
    fn alpha(fade: Fade, m: f32) -> f32 {
        (m * fade.scale + fade.offset).clamp(0.0, 1.0)
    }

    #[test]
    fn a_mask_fade_shows_nothing_at_zero_and_everything_at_the_end() {
        for inverted in [false, true] {
            let start = Fade::new(0, 16, inverted);
            let end = Fade::new(16 + 256, 16, inverted);
            for m in [0.0, 0.5, 1.0] {
                assert_eq!(alpha(start, m), 0.0, "{inverted} {m}");
                assert_eq!(alpha(end, m), 1.0, "{inverted} {m}");
            }
        }
        // Halfway, light parts of the mask show first, dark ones with the inverted shader.
        let half = Fade::new(136, 16, false);
        assert!(alpha(half, 1.0) == 1.0 && alpha(half, 0.0) == 0.0);
        let half = Fade::new(136, 16, true);
        assert!(alpha(half, 0.0) == 1.0 && alpha(half, 1.0) == 0.0);
    }
}
