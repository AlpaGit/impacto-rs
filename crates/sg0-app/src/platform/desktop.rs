//! PC: command line, window, offscreen capture to PNG, and the web pack tool.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::mpsc;

use anyhow::{Context, Result, bail};
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;
use winit::event_loop::EventLoop;

use super::{native, pack};
use crate::app::App;
use crate::assets::file::FileSource;
use crate::assets::thread::ThreadLoader;
use crate::render;

const USAGE: &str = "usage:
  sg0-app <USRDIR> [--capture <out.png> [--size <W>x<H>] [--next <N>]]
  sg0-app pack <USRDIR> <OUT-DIR> [ARCHIVE...]   (web pack, see WEBPACK.md)";

struct Capture {
    out: PathBuf,
    width: u32,
    height: u32,
    /// Clicks before the capture, to pick another background.
    next: usize,
}

/// Entry point of the PC binary.
///
/// # Errors
/// Bad arguments, or the window, the capture or the pack failed.
pub fn main() -> Result<()> {
    init_logging();
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "pack") {
        args.next();
        let usrdir = PathBuf::from(args.next().context(USAGE)?);
        let out = PathBuf::from(args.next().context(USAGE)?);
        let archives = args
            .map(|a| a.into_string().map_err(|_| anyhow::anyhow!(USAGE)))
            .collect::<Result<Vec<_>>>()?;
        return pack::write(&usrdir, &out, &archives);
    }
    let usrdir = PathBuf::from(args.next().context(USAGE)?);
    let mut capture: Option<Capture> = None;
    while let Some(flag) = args.next() {
        let mut value = || args.next().context(USAGE);
        match flag.to_str() {
            Some("--capture") => {
                capture = Some(Capture {
                    out: PathBuf::from(value()?),
                    width: 1280,
                    height: 800,
                    next: 0,
                });
            }
            Some("--size") => {
                let size = value()?;
                let (w, h) = size
                    .to_str()
                    .and_then(|s| s.split_once('x'))
                    .context(USAGE)?;
                let capture = capture.as_mut().context(USAGE)?;
                capture.width = w.parse().context(USAGE)?;
                capture.height = h.parse().context(USAGE)?;
            }
            Some("--next") => {
                let n = value()?;
                capture.as_mut().context(USAGE)?.next =
                    n.to_str().context(USAGE)?.parse().context(USAGE)?;
            }
            _ => bail!(USAGE),
        }
    }
    let hint = format!("Dossier lu : {}\n\n{USAGE}", usrdir.display());
    match capture {
        Some(capture) => self::capture(usrdir, hint, &capture),
        None => native::run(EventLoop::with_user_event().build()?, usrdir, hint),
    }
}

fn init_logging() {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|spec| spec.parse::<Targets>().ok())
        .unwrap_or_else(|| {
            Targets::new()
                .with_default(Level::WARN)
                // The Vulkan loader warns about every overlay layer installed on the machine.
                .with_target("wgpu_hal", Level::ERROR)
                .with_target("sg0_app", Level::INFO)
        });
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .init();
}

/// Renders one frame into a texture and saves it as PNG, without opening a window. Loads go
/// through the same loading thread as the window; here the main thread simply waits.
fn capture(usrdir: PathBuf, hint: String, capture: &Capture) -> Result<()> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let (_adapter, device, queue) = pollster::block_on(render::request_device(&instance, None))?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let (results, loaded) = mpsc::channel();
    let loader = ThreadLoader::spawn(FileSource::new(usrdir), move |result| {
        // The receiver lives until the capture is done.
        let _ = results.send(result);
    })?;
    let mut app = App::new(device, queue, format, loader, hint);
    let mut clicks = capture.next;
    while app.is_waiting() {
        app.on_loaded(loaded.recv()?);
        if !app.is_waiting() && clicks > 0 {
            clicks -= 1;
            app.next();
        }
    }

    let (width, height) = (capture.width, capture.height);
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let device = app.device();
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("capture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let row = width * 4;
    let padded_row = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("capture"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    app.render(&view, width, height);

    let device = app.device();
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: None,
            },
        },
        size,
    );
    app.queue().submit([encoder.finish()]);
    let (sender, receiver) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            // The receiver waits below; it cannot be gone.
            let _ = sender.send(result);
        });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    receiver.recv()?.context("cannot read the frame back")?;

    let pixels = buffer.slice(..).get_mapped_range()?;
    let file = File::create(&capture.out)
        .with_context(|| format!("cannot create {}", capture.out.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?.into_stream_writer()?;
    // Row by row, skipping the copy's padding, without an intermediate image.
    for line in pixels.chunks_exact(padded_row as usize) {
        std::io::Write::write_all(&mut writer, &line[..row as usize])?;
    }
    writer.finish()?;
    tracing::info!(path = %capture.out.display(), width, height, "captured");
    Ok(())
}
