//! Textured quads collected for one frame and grouped into as few draw calls as possible.

/// One textured rectangle, as the vertex shader reads it (one instance per quad).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quad {
    /// Destination in design pixels: x, y, width, height.
    pub dst: [f32; 4],
    /// Source in texture coordinates (0 to 1): u, v, width, height.
    pub uv: [f32; 4],
    /// Multiplied with the texel: RGBA, straight alpha.
    pub color: [u8; 4],
}

/// A texture of the [`super::Renderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureId(pub(crate) u32);

/// Consecutive quads sharing one texture: one draw call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw {
    pub texture: TextureId,
    pub first: u32,
    pub count: u32,
}

/// Quads in drawing order. Both lists keep their capacity from frame to frame, so a frame
/// allocates nothing once the batch has grown to the largest scene seen.
pub struct QuadBatch {
    quads: Vec<Quad>,
    draws: Vec<Draw>,
}

impl QuadBatch {
    pub fn with_capacity(quads: usize) -> Self {
        Self {
            quads: Vec::with_capacity(quads),
            // A new draw starts at each texture change: far fewer than quads in practice.
            draws: Vec::with_capacity(quads / 8 + 1),
        }
    }

    pub fn clear(&mut self) {
        self.quads.clear();
        self.draws.clear();
    }

    /// Adds a quad on top of the previous ones; it joins the last draw if it uses the same
    /// texture.
    pub fn push(&mut self, texture: TextureId, quad: Quad) {
        // INVARIANT: a frame never holds 4 billion quads, the GPU could not draw them anyway.
        let index = self.quads.len() as u32;
        self.quads.push(quad);
        match self.draws.last_mut() {
            Some(draw) if draw.texture == texture => draw.count += 1,
            _ => self.draws.push(Draw {
                texture,
                first: index,
                count: 1,
            }),
        }
    }

    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    pub fn draws(&self) -> &[Draw] {
        &self.draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x: f32) -> Quad {
        Quad {
            dst: [x, 0.0, 1.0, 1.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [255; 4],
        }
    }

    #[test]
    fn same_texture_quads_share_a_draw_and_order_is_kept() {
        let (a, b) = (TextureId(0), TextureId(1));
        let mut batch = QuadBatch::with_capacity(4);
        for (texture, x) in [(a, 0.0), (a, 1.0), (b, 2.0), (a, 3.0)] {
            batch.push(texture, quad(x));
        }
        assert_eq!(
            batch.draws(),
            [
                Draw {
                    texture: a,
                    first: 0,
                    count: 2
                },
                Draw {
                    texture: b,
                    first: 2,
                    count: 1
                },
                Draw {
                    texture: a,
                    first: 3,
                    count: 1
                },
            ]
        );
        let xs: Vec<f32> = batch.quads().iter().map(|q| q.dst[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn clear_starts_a_new_frame() {
        let mut batch = QuadBatch::with_capacity(1);
        batch.push(TextureId(0), quad(0.0));
        batch.clear();
        batch.push(TextureId(0), quad(5.0));
        assert_eq!(batch.quads(), [quad(5.0)]);
        assert_eq!(batch.draws().len(), 1);
    }
}
