//! Web: the engine runs in a dedicated Web Worker and draws to an `OffscreenCanvas`
//! transferred from the page (`web/`).
//!
//! The game files are the `File`s of the folder the user picked; they never leave the
//! browser. They are far too large to load (bg.mpk alone is 1.9 GB, wasm32 memory stops at
//! 4 GB), so they are read slice by slice on demand with `FileReaderSync`, which only exists
//! in workers. That keeps the synchronous `Read + Seek` interface of `impacto-io`.

use std::io::{self, BufReader, Read, Seek, SeekFrom};

use impacto_io::MpkArchive;
use wasm_bindgen::prelude::*;
use web_sys::{Blob, FileReaderSync, OffscreenCanvas};

use crate::app::{App, Content};
use crate::render;

/// Each read crosses into JavaScript and allocates an `ArrayBuffer`: small reads (zlib, table
/// of contents) are grouped into slices of this size; large ones go straight through.
const READ_CHUNK: usize = 256 * 1024;

type GameFile = BufReader<BlobReader>;

#[wasm_bindgen(start)]
fn init() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&info.to_string().into());
    }));
    // Fails only if a logger is already set, and then logs still reach the console.
    let _ = console_log::init_with_level(log::Level::Info);
}

/// A `Blob` (a `File` of the picked folder) read slice by slice.
pub struct BlobReader {
    blob: Blob,
    reader: FileReaderSync,
    len: u64,
    pos: u64,
}

impl BlobReader {
    fn new(blob: Blob) -> Result<Self, JsValue> {
        // A Blob's size is an integer below 2^53, exact in an f64.
        let len = blob.size() as u64;
        Ok(Self {
            reader: FileReaderSync::new()?,
            blob,
            len,
            pos: 0,
        })
    }
}

fn js_error(error: JsValue) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

impl Read for BlobReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = self.len.min(self.pos.saturating_add(buf.len() as u64));
        if end <= self.pos {
            return Ok(0);
        }
        // Offsets below 2^53 are exact in an f64.
        let slice = self
            .blob
            .slice_with_f64_and_f64(self.pos as f64, end as f64)
            .map_err(js_error)?;
        let buffer = self.reader.read_as_array_buffer(&slice).map_err(js_error)?;
        let data = js_sys::Uint8Array::new_with_byte_offset(&buffer, 0);
        // At most `buf.len()`, so it fits in a usize.
        let len = (end - self.pos) as usize;
        if data.length() as usize != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the file changed while it was being read",
            ));
        }
        data.copy_to(&mut buf[..len]);
        self.pos = end;
        Ok(len)
    }
}

impl Seek for BlobReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.pos.checked_add_signed(offset),
        };
        self.pos = pos.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            )
        })?;
        Ok(self.pos)
    }
}

fn open_backgrounds(blob: Blob) -> anyhow::Result<MpkArchive<GameFile>> {
    let reader = BlobReader::new(blob).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Ok(MpkArchive::open(BufReader::with_capacity(
        READ_CHUNK, reader,
    ))?)
}

/// The engine, as the worker script sees it.
#[wasm_bindgen]
pub struct WebApp {
    app: App<GameFile>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// The surface draws to this canvas too; kept to resize it.
    canvas: OffscreenCanvas,
    backend: wgpu::Backend,
}

#[wasm_bindgen]
impl WebApp {
    /// Starts the engine on `canvas`, of `width` x `height` device pixels, with the user's
    /// `bg.mpk` (`undefined` if the folder has none). `webgl` skips WebGPU.
    ///
    /// # Errors
    /// No WebGPU or WebGL 2 in this browser, or the GPU setup failed.
    pub async fn start(
        canvas: OffscreenCanvas,
        bg: Option<Blob>,
        webgl: bool,
        width: u32,
        height: u32,
    ) -> Result<WebApp, JsError> {
        start(canvas, bg, webgl, width, height)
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

    /// A click or a tap.
    pub fn next(&mut self) {
        self.app.next();
        self.render();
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

async fn start(
    canvas: OffscreenCanvas,
    bg: Option<Blob>,
    webgl: bool,
    width: u32,
    height: u32,
) -> anyhow::Result<WebApp> {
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
        .ok_or_else(|| anyhow::anyhow!("the GPU cannot draw to this canvas"))?;
    let content = match bg {
        Some(blob) => match open_backgrounds(blob) {
            Ok(archive) => Content::Backgrounds(archive),
            Err(error) => Content::Message(format!("bg.mpk illisible : {error:#}")),
        },
        None => Content::Message(
            "Le dossier choisi ne contient pas bg.mpk.\n\nChoisissez le dossier USRDIR de \
             STEINS;GATE 0 (Steam)."
                .into(),
        ),
    };
    let app = App::new(device, queue, format, content);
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
        surface,
        config,
        canvas,
        backend: adapter.get_info().backend,
    };
    web.render();
    Ok(web)
}
