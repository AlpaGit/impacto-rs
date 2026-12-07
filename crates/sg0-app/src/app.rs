//! The engine core shared by every platform: what is on screen and how input changes it.
//! Platforms own the window or canvas and call [`App::next`] and [`App::render`].

use std::fmt::Write as _;
use std::io::{Read, Seek};

use anyhow::{Context, Result};
use impacto_io::MpkArchive;

use crate::image::decode_png;
use crate::layout::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::render::{Filter, QuadBatch, Renderer, TextureId};
use crate::text::{self, Font};

/// Where the dialogue box sits, in design pixels. Taken from impacto's Chaos;Child profile
/// (`ADVBoxPos` and the `ADVBox` sprite) until SG0's own layout is ported.
const DIALOGUE_BOX: [f32; 4] = [0.0, 760.0, 1920.0, 298.0];
const DIALOGUE_COLOR: [u8; 4] = [0, 0, 0, 160];
const TEXT_COLOR: [u8; 4] = [255, 255, 255, 255];
/// Quads of a typical frame; the batch grows if a scene needs more.
const BATCH_CAPACITY: usize = 1024;

/// What the app starts with.
pub enum Content<R> {
    /// `bg.mpk`, opened.
    Backgrounds(MpkArchive<R>),
    /// Shown instead of the game, for instance when the data is missing.
    Message(String),
}

pub struct App<R> {
    renderer: Renderer,
    font: Font,
    batch: QuadBatch,
    scene: Scene<R>,
}

enum Scene<R> {
    Gallery(Gallery<R>),
    Message(String),
}

/// Shows the backgrounds of `bg.mpk` one after the other.
struct Gallery<R> {
    archive: MpkArchive<R>,
    /// Entry of the background on screen.
    entry: usize,
    texture: Option<TextureId>,
    /// Buffers kept from one background to the next, so that changing pictures does not
    /// allocate: the PNG file, its pixels, the caption.
    file: Vec<u8>,
    pixels: Vec<u8>,
    caption: String,
}

impl<R: Read + Seek> App<R> {
    /// `target` is the format of the surfaces [`Self::render`] will draw to.
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target: wgpu::TextureFormat,
        content: Content<R>,
    ) -> Self {
        let mut renderer = Renderer::new(device, queue, target);
        let font = Font {
            texture: renderer.upload(
                None,
                text::ATLAS_WIDTH,
                text::ATLAS_HEIGHT,
                &text::atlas_rgba(),
                Filter::Nearest,
            ),
        };
        let scene = match content {
            Content::Backgrounds(archive) => {
                let mut gallery = Gallery {
                    archive,
                    entry: 0,
                    texture: None,
                    file: Vec::new(),
                    pixels: Vec::new(),
                    caption: String::new(),
                };
                match gallery.show_next_from(0, &mut renderer) {
                    Ok(()) => Scene::Gallery(gallery),
                    Err(error) => Scene::Message(format!("{error:#}")),
                }
            }
            Content::Message(message) => Scene::Message(message),
        };
        let mut app = Self {
            renderer,
            font,
            batch: QuadBatch::with_capacity(BATCH_CAPACITY),
            scene,
        };
        app.compose();
        app
    }

    pub fn device(&self) -> &wgpu::Device {
        self.renderer.device()
    }

    pub fn queue(&self) -> &wgpu::Queue {
        self.renderer.queue()
    }

    /// A click or a tap: the next background.
    pub fn next(&mut self) {
        let Scene::Gallery(gallery) = &mut self.scene else {
            return;
        };
        let from = gallery.entry + 1;
        if let Err(error) = gallery.show_next_from(from, &mut self.renderer) {
            self.scene = Scene::Message(format!("{error:#}"));
        }
        self.compose();
    }

    /// Draws the current scene to `target`, of `width` x `height` pixels.
    pub fn render(&mut self, target: &wgpu::TextureView, width: u32, height: u32) {
        self.renderer.draw(&self.batch, target, width, height);
    }

    /// Rebuilds the quads after the scene changed; redraws reuse them as they are.
    fn compose(&mut self) {
        self.batch.clear();
        let full = [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32];
        match &self.scene {
            Scene::Gallery(gallery) => {
                if let Some(texture) = gallery.texture {
                    self.batch.push(
                        texture,
                        crate::render::Quad {
                            dst: full,
                            uv: [0.0, 0.0, 1.0, 1.0],
                            color: [255; 4],
                        },
                    );
                }
                self.font
                    .rect(&mut self.batch, DIALOGUE_BOX, DIALOGUE_COLOR);
                let [x, y, ..] = DIALOGUE_BOX;
                self.font.text(
                    &mut self.batch,
                    (x + 120.0, y + 60.0),
                    4.0,
                    52,
                    TEXT_COLOR,
                    &gallery.caption,
                );
            }
            Scene::Message(message) => {
                self.font.text(
                    &mut self.batch,
                    (120.0, 160.0),
                    4.0,
                    52,
                    TEXT_COLOR,
                    message,
                );
            }
        }
    }
}

impl<R: Read + Seek> Gallery<R> {
    /// Shows the first PNG at or after entry `from`, wrapping around. A background that fails
    /// to load is logged and skipped.
    fn show_next_from(&mut self, from: usize, renderer: &mut Renderer) -> Result<()> {
        let count = self.archive.entries().len();
        for step in 0..count {
            let entry = (from + step) % count;
            if !is_png(&self.archive.entries()[entry].name) {
                continue;
            }
            let loaded = self.load(entry, renderer);
            let name = &self.archive.entries()[entry].name;
            match loaded {
                Ok(()) => {
                    self.entry = entry;
                    self.caption.clear();
                    // Writing to a String cannot fail.
                    let _ = write!(self.caption, "{}/{}  {name}", entry + 1, count);
                    tracing::info!(entry, %name, "background");
                    return Ok(());
                }
                Err(error) => tracing::warn!(entry, %name, "skipped: {error:#}"),
            }
        }
        anyhow::bail!("bg.mpk contains no readable PNG background")
    }

    fn load(&mut self, entry: usize, renderer: &mut Renderer) -> Result<()> {
        self.file.clear();
        self.archive
            .open_entry(entry)?
            .read_to_end(&mut self.file)
            .context("cannot read the archive")?;
        let (width, height) = decode_png(&self.file, &mut self.pixels)?;
        self.texture =
            Some(renderer.upload(self.texture, width, height, &self.pixels, Filter::Linear));
        Ok(())
    }
}

fn is_png(name: &str) -> bool {
    name.as_bytes()
        .get(name.len().wrapping_sub(4)..)
        .is_some_and(|ext| ext.eq_ignore_ascii_case(b".png"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_names_are_recognised_whatever_the_case() {
        assert!(is_png("BG01A.PNG"));
        assert!(is_png("bg01a.png"));
        assert!(!is_png("png"));
        assert!(!is_png("bg01a.lay"));
    }
}
