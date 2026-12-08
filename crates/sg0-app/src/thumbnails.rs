//! The save slots' pictures. At each save point `Game.exe` captures the scene's layers at
//! 1/8 into render target 3 (0x43F790 calls 0x44A610 while flag 1206 is up), and when a
//! slot is written it copies that picture into the slot (0x44B230, as RGB565). The save
//! screens show it from the slot's surface ([`Surface::thumbnail`]). The host keeps the
//! pictures beside the save data, one RGB565 blob each, as the game does in its save file.

use impacto_vm::save::SaveKind;
use sg0_menus::Surface;

use crate::assets::Loader;
use crate::menu::{THUMBNAIL_SIZE, THUMBNAIL_TARGET};
use crate::render::{Filter, QuadBatch, Readback, Renderer};
use crate::scene::Scene;
use crate::storage::{Job, Key, SaveStore};

/// Quads of a scene's layers, with room to spare.
const BATCH_CAPACITY: usize = 64;
const PIXELS: usize = (THUMBNAIL_SIZE.0 * THUMBNAIL_SIZE.1) as usize;

pub struct Thumbnails {
    /// The capture pass, reused.
    batch: QuadBatch,
    /// Pictures on their way back from the GPU, for these slots.
    readbacks: Vec<(SaveKind, u8, Readback)>,
}

impl Default for Thumbnails {
    fn default() -> Self {
        Self {
            batch: QuadBatch::with_capacity(BATCH_CAPACITY),
            // A slot or two at a time (a save, an automatic save).
            readbacks: Vec::with_capacity(2),
        }
    }
}

impl Thumbnails {
    /// A save point: the scene's layers as they are now, into render target 3.
    pub fn capture<L: Loader>(&mut self, scene: &mut Scene<L>, renderer: &mut Renderer) {
        let target = match scene.surfaces.texture(THUMBNAIL_TARGET) {
            Some(target) => target,
            None => {
                let (width, height) = THUMBNAIL_SIZE;
                let target = renderer.create_target(width, height);
                scene.surfaces.set_target(THUMBNAIL_TARGET, target);
                target
            }
        };
        self.batch.clear();
        self.batch.begin_target(target, Some([0, 0, 0, 255]));
        scene.compose_layers(&mut self.batch);
        self.batch.end_target();
        renderer.draw_targets(&self.batch);
        tracing::debug!("save point picture taken");
    }

    /// A slot was written: its picture is the last capture.
    pub fn slot_written<L: Loader>(
        &mut self,
        kind: SaveKind,
        slot: u8,
        scene: &Scene<L>,
        renderer: &mut Renderer,
    ) {
        // Without a save point since the start there is no picture; the game would copy
        // whatever its target holds.
        if let Some(target) = scene.surfaces.texture(THUMBNAIL_TARGET) {
            self.readbacks
                .push((kind, slot, renderer.read_back(target)));
        }
    }

    /// Pictures back from the GPU go to their slot's surface and to the store.
    pub fn poll<L: Loader>(
        &mut self,
        scene: &mut Scene<L>,
        renderer: &mut Renderer,
        store: Option<&mut (dyn SaveStore + '_)>,
    ) {
        if self.readbacks.is_empty() {
            return;
        }
        renderer.poll();
        let mut kept = Vec::new();
        self.readbacks.retain(|(kind, slot, readback)| {
            let Some(rgba) = readback.take() else {
                return true;
            };
            match rgba {
                Some(rgba) => {
                    show(scene, renderer, *kind, *slot, &rgba);
                    kept.push((Key::Thumbnail(*kind, *slot), Some(to_rgb565(&rgba))));
                }
                None => tracing::warn!(?kind, slot, "save picture lost on the GPU"),
            }
            false
        });
        if let (Some(store), false) = (store, kept.is_empty()) {
            store.start(Job::Keep(kept));
        }
    }

    /// Stored pictures, read with the save data.
    pub fn load<L: Loader>(
        blobs: Vec<(Key, Vec<u8>)>,
        scene: &mut Scene<L>,
        renderer: &mut Renderer,
    ) {
        for (key, bytes) in blobs {
            let Key::Thumbnail(kind, slot) = key else {
                continue;
            };
            match from_rgb565(&bytes) {
                Some(rgba) => show(scene, renderer, kind, slot, &rgba),
                None => tracing::warn!(%key, len = bytes.len(), "save picture of another size"),
            }
        }
    }

    /// A slot was emptied: its picture goes.
    pub fn forget<L: Loader>(scene: &mut Scene<L>, kind: SaveKind, slot: u8) {
        let surface = surface_of(kind, slot);
        if let Some(texture) = scene.surfaces.release(i32::from(surface.0)) {
            scene.freed.push(texture);
        }
    }
}

fn surface_of(kind: SaveKind, slot: u8) -> Surface {
    Surface::thumbnail(kind == SaveKind::Quick, usize::from(slot))
}

/// Puts a picture into its slot's surface, reusing the texture it had.
fn show<L: Loader>(
    scene: &mut Scene<L>,
    renderer: &mut Renderer,
    kind: SaveKind,
    slot: u8,
    rgba: &[u8],
) {
    let surface = surface_of(kind, slot);
    let (width, height) = THUMBNAIL_SIZE;
    let old = scene.surfaces.texture(surface);
    let texture = renderer.upload(old, width, height, rgba, Filter::Linear);
    if let Some(old) = scene.surfaces.set_texture(surface, texture, width, height)
        && old != texture
    {
        scene.freed.push(old);
    }
}

/// RGBA to the game's RGB565, little endian.
fn to_rgb565(rgba: &[u8]) -> Vec<u8> {
    // The blob to store, once per save.
    let mut out = Vec::with_capacity(rgba.len() / 2);
    for p in rgba.chunks_exact(4) {
        let [r, g, b] = [p[0], p[1], p[2]].map(u16::from);
        let v = (r >> 3) << 11 | (g >> 2) << 5 | b >> 3;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// The game's RGB565 to opaque RGBA, or `None` if `bytes` is not a whole picture.
fn from_rgb565(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() != PIXELS * 2 {
        return None;
    }
    // Uploaded at once, then dropped: once per slot read.
    let mut out = Vec::with_capacity(PIXELS * 4);
    for p in bytes.chunks_exact(2) {
        let v = u16::from_le_bytes([p[0], p[1]]);
        // Each channel widened by repeating its top bits, so white stays white.
        let (r, g, b) = (v >> 11, (v >> 5) & 0x3F, v & 0x1F);
        let r = (r << 3 | r >> 2) as u8;
        let g = (g << 2 | g >> 4) as u8;
        let b = (b << 3 | b >> 2) as u8;
        out.extend_from_slice(&[r, g, b, 255]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_survive_the_trip_through_rgb565() {
        let mut rgba = Vec::with_capacity(PIXELS * 4);
        for i in 0..PIXELS {
            let v = (i % 256) as u8;
            rgba.extend_from_slice(&[v, 255 - v, v / 2, 255]);
        }
        let back = from_rgb565(&to_rgb565(&rgba)).unwrap();
        for (a, b) in rgba.iter().zip(&back) {
            // 5 or 6 bits a channel: within 8 levels.
            assert!(a.abs_diff(*b) <= 8, "{a} became {b}");
        }
    }

    #[test]
    fn black_and_white_stay_exact() {
        let mut rgba = vec![0; PIXELS * 4];
        rgba[..4].copy_from_slice(&[255; 4]);
        let back = from_rgb565(&to_rgb565(&rgba)).unwrap();
        assert_eq!(back[..8], [255, 255, 255, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn a_blob_of_another_size_is_no_picture() {
        assert_eq!(from_rgb565(&[0; 10]), None);
    }
}
