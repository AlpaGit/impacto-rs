//! Web: the engine runs in a dedicated Web Worker and draws to an `OffscreenCanvas`
//! transferred from the page (`web/`).
//!
//! Game files come from a web pack streamed over HTTP (the default, `assets::http`), or from a
//! folder picked by the user, whose `.mpk` files are read by slices (`Blob.slice`), never
//! whole: bg.mpk alone is 1.9 GB and wasm32 memory stops at 4 GB. Either way, every read is
//! a future run by the worker's event loop; results queue up until the page script calls
//! [`WebApp::pump`], which the loader asks for through the `wake` callback.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use anyhow::{Result, anyhow};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, File, OffscreenCanvas};

use crate::app::App;
use crate::assets::http::PackSource;
use crate::assets::range::{RangeRead, RangeSource};
use crate::assets::{
    Archive, EntryInfo, FileId, LanguageInfo, Loaded, Loader, Request, RgbaImage, Source,
};
use crate::controls::{Button, TouchPhase};
use crate::movie::MovieCommand;
use crate::render;
use crate::scene::{Display, HostRequest};

use super::idb_store::IdbStore;

/// The rate the sound is mixed at; the page opens its `AudioContext` at it (`web/main.js`),
/// and the browser converts to the device's.
const AUDIO_RATE: u32 = 48_000;
/// The largest block of sound frames rendered at once (the worklet asks for about 4096).
const MAX_AUDIO_FRAMES: u32 = 16_384;

#[wasm_bindgen(start)]
fn init() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&info.to_string().into());
    }));
    // Fails only if a logger is already set, and then logs still reach the console.
    let _ = console_log::init_with_level(log::Level::Info);
}

impl RangeRead for Blob {
    fn size(&self) -> u64 {
        // Blob's own (inherent) size, an f64: an integer below 2^53, exact.
        Blob::size(self) as u64
    }

    async fn read_range(&self, start: u64, len: u64, mut buf: Vec<u8>) -> Result<Vec<u8>> {
        // Offsets below 2^53 are exact in an f64.
        let slice = self
            .slice_with_f64_and_f64(start as f64, (start + len) as f64)
            .map_err(|e| anyhow!("{e:?}"))?;
        let data = JsFuture::from(slice.array_buffer())
            .await
            .map_err(|e| anyhow!("cannot read the file: {e:?}"))?;
        let array = js_sys::Uint8Array::new(&data);
        buf.clear();
        buf.resize(array.length() as usize, 0);
        array.copy_to(&mut buf);
        Ok(buf)
    }
}

/// The sources the web build can use.
enum WebSource {
    Pack(PackSource),
    Folder(RangeSource<Blob>),
}

impl Source for WebSource {
    async fn languages(&self) -> Result<Vec<LanguageInfo>> {
        match self {
            Self::Pack(source) => source.languages().await,
            Self::Folder(_) => Ok(Vec::new()),
        }
    }

    fn set_language(&self, code: Option<&str>) {
        if let Self::Pack(source) = self {
            source.set_language(code);
        }
    }

    async fn voice_languages(&self) -> Result<Vec<LanguageInfo>> {
        match self {
            Self::Pack(source) => source.voice_languages().await,
            Self::Folder(_) => Ok(Vec::new()),
        }
    }

    fn set_voice_language(&self, code: Option<&str>) {
        if let Self::Pack(source) = self {
            source.set_voice_language(code);
        }
    }

    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        match self {
            Self::Pack(source) => source.index(archive).await,
            Self::Folder(source) => source.index(archive).await,
        }
    }

    async fn read(&self, archive: Archive, id: FileId, buf: Vec<u8>) -> Result<Vec<u8>> {
        match self {
            Self::Pack(source) => source.read(archive, id, buf).await,
            Self::Folder(source) => source.read(archive, id, buf).await,
        }
    }
}

/// Runs each request as a future on the worker's event loop.
struct WebLoader {
    // Rc: shared by the loader and every request in flight, on the worker's single thread.
    source: Rc<WebSource>,
    results: Rc<RefCell<VecDeque<Loaded>>>,
    /// Byte and pixel buffers given back, reused by the next requests.
    buffers: Rc<RefCell<Vec<Vec<u8>>>>,
    images: Rc<RefCell<Vec<RgbaImage>>>,
    /// Asks the worker script to call [`WebApp::pump`] soon.
    wake: js_sys::Function,
}

impl Loader for WebLoader {
    fn request(&mut self, request: Request) {
        let source = Rc::clone(&self.source);
        let results = Rc::clone(&self.results);
        let buffers = Rc::clone(&self.buffers);
        let image = self.images.borrow_mut().pop().unwrap_or_default();
        let wake = self.wake.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let mut buf = buffers.borrow_mut().pop().unwrap_or_default();
            let loaded = crate::assets::load(&*source, request, &mut buf, image).await;
            buffers.borrow_mut().push(buf);
            results.borrow_mut().push_back(loaded);
            if let Err(error) = wake.call0(&JsValue::NULL) {
                tracing::error!("wake failed: {error:?}");
            }
        });
    }

    fn set_language(&mut self, code: Option<String>) {
        self.source.set_language(code.as_deref());
    }

    fn set_voice_language(&mut self, code: Option<String>) {
        self.source.set_voice_language(code.as_deref());
    }

    fn recycle(&mut self, image: RgbaImage) {
        self.images.borrow_mut().push(image);
    }
}

/// The engine, as the worker script sees it.
#[wasm_bindgen]
pub struct WebApp {
    app: App<WebLoader>,
    results: Rc<RefCell<VecDeque<Loaded>>>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// The surface draws to this canvas too; kept to resize it.
    canvas: OffscreenCanvas,
    backend: wgpu::Backend,
    /// The sound mixer and its decoders, run when the page's worklet asks for samples.
    mixer: sg0_audio::Mixer,
    decoders: sg0_audio::Decoders,
    /// Interleaved stereo samples of the last block, reused.
    samples: Vec<f32>,
}

#[wasm_bindgen]
impl WebApp {
    /// Starts the engine on `canvas`, of `width` x `height` device pixels. Game files come
    /// from the web pack at `pack` (a base URL) or, if it is undefined, from `files` (the
    /// files of a picked folder). `webgl` skips WebGPU. `wake` is called, from a future, when
    /// loading results wait for [`Self::pump`]. `seed` drives the scripts' random numbers.
    ///
    /// # Errors
    /// No WebGPU or WebGL 2 in this browser, or the GPU setup failed. Missing game files are
    /// not an error: the engine shows a message.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        canvas: OffscreenCanvas,
        pack: Option<String>,
        files: Option<js_sys::Array>,
        webgl: bool,
        width: u32,
        height: u32,
        wake: js_sys::Function,
        seed: u32,
        lang: Option<String>,
        voice_lang: Option<String>,
    ) -> Result<WebApp, JsError> {
        start(
            canvas, pack, files, webgl, width, height, wake, seed, lang, voice_lang,
        )
        .await
        .map_err(|e| JsError::new(&format!("{e:#}")))
    }

    /// "WebGPU" or "WebGL", for the page to show.
    pub fn backend(&self) -> String {
        match self.backend {
            wgpu::Backend::BrowserWebGpu => "WebGPU".into(),
            wgpu::Backend::Gl => "WebGL".into(),
            other => format!("{other:?}"),
        }
    }

    /// Runs `frames` frames of the game (1/60 s each), and redraws if they changed the screen.
    pub fn tick(&mut self, frames: u32) {
        if self.app.tick(frames) {
            self.render();
        }
    }

    /// The page went in or out of full screen.
    #[wasm_bindgen(js_name = setFullScreen)]
    pub fn set_full_screen(&mut self, full_screen: bool) {
        // The page has no window size of its own: the options show the largest.
        self.app.set_display(Display {
            full_screen,
            resolution: 2,
        });
    }

    /// What the scripts asked of the page since the last call: "exit", "fullscreen",
    /// "fullscreen-on", "fullscreen-off", "lang:<code>", or "voice:<code>".
    #[wasm_bindgen(js_name = takeRequest)]
    pub fn take_request(&mut self) -> Option<String> {
        let request = match self.app.take_request()? {
            HostRequest::Exit => "exit",
            HostRequest::ToggleFullScreen => "fullscreen",
            // The page has no window size; only full screen applies.
            HostRequest::Display(display) if display.full_screen => "fullscreen-on",
            HostRequest::Display(_) => "fullscreen-off",
            HostRequest::Language(code) => return Some(format!("lang:{code}")),
            HostRequest::VoiceLanguage(code) => return Some(format!("voice:{code}")),
        };
        Some(request.to_owned())
    }

    /// The page plays the pack's movies (it found their index).
    #[wasm_bindgen(js_name = setMoviePlayer)]
    pub fn set_movie_player(&mut self, on: bool) {
        self.app.set_movie_player(on);
    }

    /// What the page's movie player should do since the last call: `{ play, loop, gain,
    /// serial }` (the movie's id in the pack), `{ stop: true }`, or nothing.
    #[wasm_bindgen(js_name = takeMovie)]
    pub fn take_movie(&mut self) -> Option<js_sys::Object> {
        let command = js_sys::Object::new();
        let set = |key: &str, value: JsValue| {
            // Setting a property of a plain object cannot fail.
            let _ = js_sys::Reflect::set(&command, &JsValue::from_str(key), &value);
        };
        match self.app.take_movie()? {
            MovieCommand::Play {
                id,
                looping,
                gain,
                serial,
            } => {
                set("play", JsValue::from(id));
                set("loop", JsValue::from(looping));
                set("gain", JsValue::from(gain));
                set("serial", JsValue::from(serial));
            }
            MovieCommand::Stop => set("stop", JsValue::TRUE),
        }
        Some(command)
    }

    /// A frame, a `VideoFrame` or an `ImageBitmap`, of the movie `serial` names, `seconds`
    /// into it. The page closes it after the call: the GPU has copied it by then.
    #[wasm_bindgen(js_name = movieFrame)]
    pub fn movie_frame(&mut self, serial: u32, frame: JsValue, seconds: f64) {
        let source = match frame.dyn_into::<web_sys::VideoFrame>() {
            Ok(frame) => wgpu::ExternalImageSource::VideoFrame(frame),
            Err(other) => match other.dyn_into::<web_sys::ImageBitmap>() {
                Ok(bitmap) => wgpu::ExternalImageSource::ImageBitmap(bitmap),
                Err(_) => {
                    tracing::warn!("movie frame of an unknown kind");
                    return;
                }
            },
        };
        self.app.movie_frame(serial, source, seconds);
    }

    /// The page's movie ended (`failed`: it could not play it).
    #[wasm_bindgen(js_name = movieEnded)]
    pub fn movie_ended(&mut self, failed: bool) {
        self.app.movie_ended(failed);
    }

    /// A key went down or up; `code` is the event's `code` ("KeyW", "Enter").
    pub fn key(&mut self, code: &str, down: bool) {
        if self.app.key(code, down) {
            self.render();
        }
    }

    /// The pointer is at (`x`, `y`) device pixels of the canvas.
    pub fn point(&mut self, x: f32, y: f32) {
        let (width, height) = (self.config.width, self.config.height);
        self.app.point(Some((x, y)), width, height);
    }

    /// A touch contact (`phase`: 0 start, 1 move, 2 end, 3 cancel) in canvas device pixels.
    pub fn touch(&mut self, id: u32, phase: u8, x: f32, y: f32) {
        let phase = match phase {
            0 => TouchPhase::Start,
            1 => TouchPhase::Move,
            2 => TouchPhase::End,
            _ => TouchPhase::Cancel,
        };
        let (width, height) = (self.config.width, self.config.height);
        if self.app.touch(u64::from(id), phase, x, y, width, height) {
            self.render();
        }
    }

    /// The pointer left the canvas.
    pub fn leave(&mut self) {
        let (width, height) = (self.config.width, self.config.height);
        self.app.point(None, width, height);
    }

    /// Mouse button `button` (the DOM's numbers: 0 primary, 1 middle, 2 secondary) or a
    /// finger went down or up.
    pub fn button(&mut self, button: i16, down: bool) {
        let button = match button {
            0 => Button::Primary,
            1 => Button::Middle,
            2 => Button::Secondary,
            _ => return,
        };
        if self.app.button(button, down) {
            self.render();
        }
    }

    /// Mouse wheel notches, positive away from the player.
    pub fn wheel(&mut self, notches: i32) {
        self.app.wheel(notches);
    }

    /// The page lost the focus: nothing stays held.
    #[wasm_bindgen(js_name = releaseAll)]
    pub fn release_all(&mut self) {
        self.app.release_all();
    }

    /// Renders the next `frames` stereo frames of the game's sound (at most 16384), for the
    /// page's `AudioWorklet` (`sg0-audio-worklet.js`).
    #[wasm_bindgen(js_name = renderAudio)]
    pub fn render_audio(&mut self, frames: u32) -> js_sys::Float32Array {
        self.decoders.pump();
        let len = 2 * frames.min(MAX_AUDIO_FRAMES) as usize;
        // Grows to the largest block once, then only reused.
        self.samples.resize(len, 0.0);
        self.mixer.render_interleaved(&mut self.samples);
        js_sys::Float32Array::from(&self.samples[..])
    }

    /// The game is still loading its startup files (it shows how many on the canvas).
    pub fn loading(&self) -> bool {
        self.app.startup().is_some()
    }

    /// Applies the loading results that arrived, and redraws if the screen changed.
    pub fn pump(&mut self) {
        let mut changed = false;
        loop {
            // Popped in its own statement: on_loaded may queue requests, never results.
            let Some(loaded) = self.results.borrow_mut().pop_front() else {
                break;
            };
            changed |= self.app.on_loaded(loaded);
        }
        if changed {
            self.render();
        }
    }

    /// The canvas now shows `width` x `height` device pixels.
    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) == (self.config.width, self.config.height) {
            return;
        }
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(self.app.device(), &self.config);
        self.render();
    }

    fn render(&mut self) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            other => {
                tracing::warn!("no frame to draw to: {other:?}");
                return;
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.app
            .render(&view, self.config.width, self.config.height);
        self.app.queue().present(frame);
    }
}

/// The `.mpk` files among `files`, by archive.
fn folder_source(files: &js_sys::Array) -> RangeSource<Blob> {
    let mut archives = HashMap::new();
    for file in files.iter().filter_map(|f| f.dyn_into::<File>().ok()) {
        let name = file.name().to_ascii_lowercase();
        if let Some(archive) = name.strip_suffix(".mpk").and_then(Archive::from_name) {
            archives.insert(archive, Blob::from(file));
        }
    }
    RangeSource::new(archives)
}

#[allow(clippy::too_many_arguments)]
async fn start(
    canvas: OffscreenCanvas,
    pack: Option<String>,
    files: Option<js_sys::Array>,
    webgl: bool,
    width: u32,
    height: u32,
    wake: js_sys::Function,
    seed: u32,
    lang: Option<String>,
    voice_lang: Option<String>,
) -> Result<WebApp> {
    let (width, height) = (width.max(1), height.max(1));
    canvas.set_width(width);
    canvas.set_height(height);
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = if webgl {
        wgpu::Backends::GL
    } else {
        wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
    };
    // Keeps WebGPU only if the browser can really give an adapter, else falls back to WebGL 2.
    let instance = wgpu::util::new_instance_with_webgpu_detection(descriptor).await;
    // The surface holds its own reference to the canvas object (a JS handle, not a copy).
    let surface = instance.create_surface(wgpu::SurfaceTarget::OffscreenCanvas(canvas.clone()))?;
    let (adapter, device, queue) = render::request_device(&instance, Some(&surface)).await?;
    let format = render::pick_surface_format(&surface.get_capabilities(&adapter).formats)
        .ok_or_else(|| anyhow!("the GPU cannot draw to this canvas"))?;

    let (source, hint) = match (pack, files) {
        (Some(base), _) => {
            let source = PackSource::new(base);
            let hint = format!(
                "Le paquet du jeu est attendu à l'adresse :\n{}\n\nPréparez-le sur PC avec \
                 « sg0-app pack » (voir WEBPACK.md).",
                source.base()
            );
            (WebSource::Pack(source), hint)
        }
        (None, files) => {
            let files = files.unwrap_or_default();
            let hint = "Choisissez le dossier USRDIR de STEINS;GATE 0 (Steam).".to_owned();
            (WebSource::Folder(folder_source(&files)), hint)
        }
    };
    let results = Rc::new(RefCell::new(VecDeque::new()));
    let loader = WebLoader {
        source: Rc::new(source),
        results: Rc::clone(&results),
        buffers: Rc::new(RefCell::new(Vec::new())),
        images: Rc::new(RefCell::new(Vec::new())),
        wake,
    };
    // The sound plays from the start; the page's worklet pulls it once a click or a key
    // lets the browser start audio.
    let (controller, mixer, decoders) = sg0_audio::engine(AUDIO_RATE);
    let store = Box::new(IdbStore::default());
    let app = App::new(
        device,
        queue,
        format,
        loader,
        hint,
        seed,
        Some(controller),
        Some(store),
        lang,
        voice_lang,
    );
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width,
        height,
        present_mode: wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: 2,
        alpha_mode: wgpu::CompositeAlphaMode::Auto,
        view_formats: Vec::new(),
        color_space: wgpu::SurfaceColorSpace::Auto,
    };
    surface.configure(app.device(), &config);
    let mut web = WebApp {
        app,
        results,
        surface,
        config,
        canvas,
        backend: adapter.get_info().backend,
        mixer,
        decoders,
        samples: Vec::new(),
    };
    web.render();
    Ok(web)
}
