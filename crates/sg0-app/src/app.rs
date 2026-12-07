//! The engine core shared by every platform: what is on screen and how input and loaded
//! files change it. Platforms own the window or canvas, deliver input ([`App::next`]) and
//! loading results ([`App::on_loaded`]), and redraw ([`App::render`]) when told to.
//!
//! Nothing here waits for a file: requests go to a [`Loader`] and come back later.

use std::fmt::Write as _;

use crate::assets::{Archive, EntryInfo, FileId, Loaded, Loader, Request};
use crate::layout::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::render::{Blend, Filter, Quad, QuadBatch, Renderer, TextureId};
use crate::text::{self, Font};

/// Where the dialogue box sits, in design pixels. Taken from impacto's Chaos;Child profile
/// (`ADVBoxPos` and the `ADVBox` sprite) until SG0's own layout is ported.
const DIALOGUE_BOX: [f32; 4] = [0.0, 760.0, 1920.0, 298.0];
const DIALOGUE_COLOR: [u8; 4] = [0, 0, 0, 160];
const TEXT_COLOR: [u8; 4] = [255, 255, 255, 255];
/// Quads of a typical frame; the batch grows if a scene needs more.
const BATCH_CAPACITY: usize = 1024;

pub struct App<L> {
    renderer: Renderer,
    font: Font,
    batch: QuadBatch,
    loader: L,
    /// Shown under errors about missing data: where this platform expects it.
    hint: String,
    scene: Scene,
    background: Option<(TextureId, Blend)>,
    /// Rewritten when the background changes; its buffer is reused.
    caption: String,
}

enum Scene {
    /// Waiting for the index of bg.mpk.
    Loading,
    Gallery(Gallery),
    Message(String),
}

impl<L: Loader> App<L> {
    /// `target` is the format of the surfaces [`Self::render`] will draw to; `hint` tells the
    /// user where the game data should be if it is missing.
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target: wgpu::TextureFormat,
        mut loader: L,
        hint: String,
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
        loader.request(Request::Index(Archive::BG));
        let mut app = Self {
            renderer,
            font,
            batch: QuadBatch::with_capacity(BATCH_CAPACITY),
            loader,
            hint,
            scene: Scene::Loading,
            background: None,
            caption: String::new(),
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

    /// A file is still awaited. Only the offline capture waits for that.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn is_waiting(&self) -> bool {
        match &self.scene {
            Scene::Loading => true,
            Scene::Gallery(gallery) => gallery.pending,
            Scene::Message(_) => false,
        }
    }

    /// A click or a tap: asks for the next background. The current one stays on screen
    /// until the next is ready, so nothing flashes and nothing needs redrawing yet.
    pub fn next(&mut self) {
        if let Scene::Gallery(gallery) = &mut self.scene {
            let id = gallery.advance();
            self.loader.request(Request::Image(Archive::BG, id));
        }
    }

    /// A loading result. Returns whether the screen changed and needs a redraw.
    pub fn on_loaded(&mut self, loaded: Loaded) -> bool {
        match loaded {
            Loaded::Index(Archive::BG, Ok(mut entries)) => {
                entries.retain(|e| is_png(&e.name));
                self.scene = match Gallery::new(entries) {
                    Some(gallery) => {
                        self.loader
                            .request(Request::Image(Archive::BG, gallery.wanted_id()));
                        Scene::Gallery(gallery)
                    }
                    None => Scene::Message("bg.mpk ne contient aucun fond PNG.".into()),
                };
            }
            Loaded::Index(archive, Err(error)) => {
                tracing::error!("{}.mpk: {error:#}", archive.0);
                self.scene = Scene::Message(format!(
                    "Données du jeu introuvables.\n\n{}\n\n({error:#})",
                    self.hint
                ));
            }
            Loaded::Index(_, Ok(_)) => return false,
            Loaded::Image(_, id, result) => {
                let Scene::Gallery(gallery) = &mut self.scene else {
                    if let Ok(image) = result {
                        self.loader.recycle(image.rgba);
                    }
                    return false;
                };
                match (gallery.on_result(id, result.is_ok()), result) {
                    (Outcome::Show(index), Ok(image)) => {
                        let entry = &gallery.entries[index];
                        let reuse = self.background.map(|(texture, _)| texture);
                        let texture = self.renderer.upload(
                            reuse,
                            image.rgba.width(),
                            image.rgba.height(),
                            image.rgba.pixels(),
                            Filter::Linear,
                        );
                        // Deviation from impacto, which blends every sprite unless a call
                        // site says otherwise: opaque pictures, found at load time, are
                        // drawn without blending (less memory traffic on mobile GPUs).
                        let blend = if image.opaque {
                            Blend::Opaque
                        } else {
                            Blend::Alpha
                        };
                        self.background = Some((texture, blend));
                        self.loader.recycle(image.rgba);
                        self.caption.clear();
                        // Writing to a String cannot fail.
                        let _ = write!(
                            self.caption,
                            "{}/{}  {}",
                            index + 1,
                            gallery.entries.len(),
                            entry.name
                        );
                        tracing::info!(id = id.0, name = %entry.name, "background");
                    }
                    (Outcome::Stale, Ok(image)) => {
                        self.loader.recycle(image.rgba);
                        return false;
                    }
                    (Outcome::Retry(next), Err(error)) => {
                        tracing::warn!(id = id.0, "background skipped: {error:#}");
                        self.loader.request(Request::Image(Archive::BG, next));
                        return false;
                    }
                    (Outcome::Exhausted, Err(error)) => {
                        self.scene = Scene::Message(format!(
                            "Aucun fond de bg.mpk n'a pu être lu.\n\n({error:#})"
                        ));
                    }
                    (_, _) => return false,
                }
            }
        }
        self.compose();
        true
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
            Scene::Loading => {
                self.font.text(
                    &mut self.batch,
                    (120.0, 160.0),
                    4.0,
                    52,
                    TEXT_COLOR,
                    "Chargement...",
                );
            }
            Scene::Gallery(_) => {
                if let Some((texture, blend)) = self.background {
                    self.batch.push(
                        texture,
                        blend,
                        Quad {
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
                    &self.caption,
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

/// Which background is wanted and what to do with each result. No GPU, no I/O.
struct Gallery {
    /// The PNG entries of bg.mpk, by id.
    entries: Vec<EntryInfo>,
    /// The background the user is waiting for (or looking at).
    wanted: usize,
    /// A request for `wanted` is in flight.
    pending: bool,
    /// Backgrounds that failed in a row; once all of them did, give up.
    failures: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Show entry `index`.
    Show(usize),
    /// An older request, overtaken by a later click.
    Stale,
    /// That one failed: request this one instead.
    Retry(FileId),
    /// Every background failed.
    Exhausted,
}

impl Gallery {
    /// `None` without any entry.
    fn new(entries: Vec<EntryInfo>) -> Option<Self> {
        (!entries.is_empty()).then_some(Self {
            entries,
            wanted: 0,
            pending: true,
            failures: 0,
        })
    }

    fn wanted_id(&self) -> FileId {
        self.entries[self.wanted].id
    }

    /// Moves to the next background (wrapping) and returns the id to request.
    fn advance(&mut self) -> FileId {
        self.wanted = (self.wanted + 1) % self.entries.len();
        self.pending = true;
        self.wanted_id()
    }

    fn on_result(&mut self, id: FileId, ok: bool) -> Outcome {
        if !self.pending || id != self.wanted_id() {
            return Outcome::Stale;
        }
        if ok {
            self.pending = false;
            self.failures = 0;
            return Outcome::Show(self.wanted);
        }
        self.failures += 1;
        if self.failures >= self.entries.len() {
            self.pending = false;
            return Outcome::Exhausted;
        }
        Outcome::Retry(self.advance())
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

    fn gallery(ids: &[u32]) -> Gallery {
        let entries = ids
            .iter()
            .map(|&id| EntryInfo {
                id: FileId(id),
                name: format!("BG{id}.png"),
                size: 1,
            })
            .collect();
        Gallery::new(entries).unwrap()
    }

    #[test]
    fn png_names_are_recognised_whatever_the_case() {
        assert!(is_png("BG01A.PNG"));
        assert!(is_png("bg01a.png"));
        assert!(!is_png("png"));
        assert!(!is_png("bg01a.lay"));
    }

    #[test]
    fn only_the_latest_click_is_shown() {
        let mut g = gallery(&[10, 20, 30]);
        assert_eq!(g.on_result(FileId(10), true), Outcome::Show(0));
        assert_eq!(g.advance(), FileId(20));
        assert_eq!(g.advance(), FileId(30));
        assert_eq!(g.on_result(FileId(20), true), Outcome::Stale);
        assert_eq!(g.on_result(FileId(30), true), Outcome::Show(2));
        assert!(!g.pending);
        assert_eq!(g.advance(), FileId(10), "wraps around");
    }

    #[test]
    fn a_failed_background_is_skipped_then_all_failing_gives_up() {
        let mut g = gallery(&[1, 2]);
        assert_eq!(g.on_result(FileId(1), false), Outcome::Retry(FileId(2)));
        assert_eq!(g.on_result(FileId(2), true), Outcome::Show(1));
        g.advance();
        assert_eq!(g.on_result(FileId(1), false), Outcome::Retry(FileId(2)));
        assert_eq!(g.on_result(FileId(2), false), Outcome::Exhausted);
        assert!(!g.pending);
    }

    #[test]
    fn no_png_means_no_gallery() {
        assert!(Gallery::new(Vec::new()).is_none());
    }
}
