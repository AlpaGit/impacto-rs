//! PC: command line, window, offscreen capture to PNG, and the web pack tool.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};

use anyhow::{Context, Result, bail};
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;
use winit::event_loop::EventLoop;

use super::dir_store::DirStore;
use super::native::DataSource;
use super::{native, pack};
use crate::app::App;
use crate::render;
use crate::storage::SaveStore;

const USAGE: &str = "usage:
  sg0-app <USRDIR|PACK-URL> [--lang <CODE>] [--voice-lang <CODE>] [--capture <out.png>
                            [--size <W>x<H>] [--next <N>] [--frames <F>]
                            [--keys [+]<FRAME>:<CODE>,...] [--pointer <X>,<Y>]
                            [--flags <N>,...] [--saves <DIR>] [--wav <out.wav>]]
  sg0-app pack [--lang <CODE> | --voice-lang <CODE>] [--label <NAME>] [--extra-voices <DIR>] <USRDIR|FILE.mpk> <OUT-DIR> [ARCHIVE...]";

/// Ten minutes of game time.
const MAX_CAPTURE_FRAMES: u32 = 60 * 60 * 10;

struct Capture {
    out: PathBuf,
    width: u32,
    height: u32,
    /// Lines read (clicked through) before the capture.
    next: usize,
    /// Capture this many frames after the last click (or the start) instead of at the next
    /// whole line: catches transitions halfway.
    frames: Option<u32>,
    /// Also mix the sound of every frame played into this WAV file.
    wav: Option<PathBuf>,
    /// Keys pressed at given frames (W3C codes, held for [`KEY_FRAMES`]): the title and the
    /// menus are played this way. A frame is counted from the start, or from the last line
    /// read when it is [`Frame::AfterLines`].
    keys: Vec<(Frame, String)>,
    /// Keep the save data in this folder rather than in memory.
    saves: Option<PathBuf>,
    /// Where the mouse sits, in pixels of the capture, once the `next` lines are read.
    pointer: Option<(f32, f32)>,
    /// Flags kept raised while the game runs (the extras' unlocks, say).
    flags: Vec<usize>,
}

/// Frames a key of `--keys` stays down.
const KEY_FRAMES: u32 = 2;

/// When a key of `--keys` goes down: `N` frames from the start, or `+N` from the last of
/// the `--next` lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    FromStart(u32),
    AfterLines(u32),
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
        let mut lang_code: Option<String> = None;
        let mut voice_lang_code: Option<String> = None;
        let mut label: Option<String> = None;
        let mut extra_voices: Option<PathBuf> = None;
        let mut positional = Vec::new();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--lang") => {
                    let code = args
                        .next()
                        .context(USAGE)?
                        .into_string()
                        .map_err(|_| anyhow::anyhow!(USAGE))?;
                    lang_code = Some(code.to_ascii_lowercase());
                }
                Some("--voice-lang") => {
                    let code = args
                        .next()
                        .context(USAGE)?
                        .into_string()
                        .map_err(|_| anyhow::anyhow!(USAGE))?;
                    voice_lang_code = Some(code.to_ascii_lowercase());
                }
                Some("--label") => {
                    let value = args
                        .next()
                        .context(USAGE)?
                        .into_string()
                        .map_err(|_| anyhow::anyhow!(USAGE))?;
                    label = Some(value);
                }
                Some("--extra-voices") => {
                    extra_voices = Some(PathBuf::from(args.next().context(USAGE)?));
                }
                _ => positional.push(arg),
            }
        }
        let overlay = match (lang_code, voice_lang_code) {
            (Some(_), Some(_)) => bail!("--lang and --voice-lang cannot be combined\n\n{USAGE}"),
            (Some(code), None) => Some(pack::OverlayTarget::Lang { code, label }),
            (None, Some(code)) => Some(pack::OverlayTarget::Voice { code, label }),
            (None, None) => {
                if label.is_some() {
                    bail!(USAGE);
                }
                None
            }
        };
        let mut pos = positional.into_iter();
        let input = PathBuf::from(pos.next().context(USAGE)?);
        let out = PathBuf::from(pos.next().context(USAGE)?);
        let archives = pos
            .map(|a| a.into_string().map_err(|_| anyhow::anyhow!(USAGE)))
            .collect::<Result<Vec<_>>>()?;
        return pack::write(
            &input,
            &out,
            &archives,
            overlay.as_ref(),
            extra_voices.as_deref(),
        );
    }
    let target = args.next().context(USAGE)?;
    let (source, hint) = match target.to_str() {
        Some(url) if url.starts_with("http://") || url.starts_with("https://") => {
            let cache = pack_cache_dir().ok();
            if let Some(dir) = &cache {
                tracing::info!(url, cache = %dir.display(), "streaming web pack");
            } else {
                tracing::info!(url, "streaming web pack (no cache dir)");
            }
            let hint = format!("Paquet distant : {url}\n\n{USAGE}");
            (
                DataSource::Pack {
                    url: url.to_owned(),
                    cache,
                },
                hint,
            )
        }
        _ => {
            let usrdir = PathBuf::from(target);
            let hint = format!("Dossier lu : {}\n\n{USAGE}", usrdir.display());
            (DataSource::Local(usrdir), hint)
        }
    };
    let mut capture: Option<Capture> = None;
    let mut language: Option<String> = None;
    let mut voice_language: Option<String> = None;
    while let Some(flag) = args.next() {
        let mut value = || args.next().context(USAGE);
        match flag.to_str() {
            Some("--lang") => {
                let code = value()?.into_string().map_err(|_| anyhow::anyhow!(USAGE))?;
                language = Some(code.to_ascii_lowercase());
            }
            Some("--voice-lang") => {
                let code = value()?.into_string().map_err(|_| anyhow::anyhow!(USAGE))?;
                voice_language = Some(code.to_ascii_lowercase());
            }
            Some("--capture") => {
                capture = Some(Capture {
                    out: PathBuf::from(value()?),
                    width: 1280,
                    height: 800,
                    next: 0,
                    frames: None,
                    wav: None,
                    keys: Vec::new(),
                    saves: None,
                    pointer: None,
                    flags: Vec::new(),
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
            Some("--wav") => {
                capture.as_mut().context(USAGE)?.wav = Some(PathBuf::from(value()?));
            }
            Some("--pointer") => {
                let at = value()?;
                let (x, y) = at.to_str().and_then(|s| s.split_once(',')).context(USAGE)?;
                capture.as_mut().context(USAGE)?.pointer =
                    Some((x.parse().context(USAGE)?, y.parse().context(USAGE)?));
            }
            Some("--flags") => {
                let list = value()?.into_string().map_err(|_| anyhow::anyhow!(USAGE))?;
                let flags = &mut capture.as_mut().context(USAGE)?.flags;
                for flag in list.split(',') {
                    flags.push(flag.parse().context(USAGE)?);
                }
            }
            Some("--saves") => {
                capture.as_mut().context(USAGE)?.saves = Some(PathBuf::from(value()?));
            }
            Some("--keys") => {
                let list = value()?.into_string().map_err(|_| anyhow::anyhow!(USAGE))?;
                let keys = &mut capture.as_mut().context(USAGE)?.keys;
                for key in list.split(',') {
                    let (frame, code) = key.split_once(':').context(USAGE)?;
                    let frame = match frame.strip_prefix('+') {
                        Some(n) => Frame::AfterLines(n.parse().context(USAGE)?),
                        None => Frame::FromStart(frame.parse().context(USAGE)?),
                    };
                    keys.push((frame, code.to_owned()));
                }
            }
            Some("--frames") => {
                let n = value()?;
                capture.as_mut().context(USAGE)?.frames =
                    Some(n.to_str().context(USAGE)?.parse().context(USAGE)?);
            }
            _ => bail!(USAGE),
        }
    }
    match capture {
        Some(capture) => self::capture(source, hint, &capture, language, voice_language),
        None => {
            // Any varying number will do: the scripts' dice.
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.subsec_nanos());
            let saves = save_dir()?;
            tracing::info!(path = %saves.display(), "save data");
            native::run(
                EventLoop::with_user_event().build()?,
                source,
                saves,
                hint,
                seed,
                language,
                voice_language,
            )
        }
    }
}

/// Where the PC keeps cached files from a remote web pack.
fn pack_cache_dir() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cache")))
    };
    let base = base.context("no cache folder (LOCALAPPDATA, XDG_CACHE_HOME or HOME)")?;
    Ok(base.join("impacto-rs").join("sg0").join("pack-cache"))
}

/// Where the PC keeps the save data: the user's application data, never the game's folder.
fn save_dir() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")))
    };
    let base = base.context("no folder for the save data (APPDATA, XDG_DATA_HOME or HOME)")?;
    Ok(base.join("impacto-rs").join("sg0").join("save"))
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

/// Plays the game without a window until it shows a whole line (after reading `next` lines),
/// or until `frames` frames after the last line read, then renders that frame into a texture
/// and saves it as PNG. Frames run as fast as possible, each one after the files it asked for
/// have loaded, so the result does not depend on the machine's speed; with `wav`, the sound
/// of each frame is mixed after it, 1/60 s at a time, and saved too.
fn capture(
    source: DataSource,
    hint: String,
    capture: &Capture,
    language: Option<String>,
    voice_language: Option<String>,
) -> Result<()> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let (_adapter, device, queue) = pollster::block_on(render::request_device(&instance, None))?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let (results, loaded) = mpsc::channel();
    // Mutex makes mpsc::Sender Sync so spawn_pool's workers can all deliver into one channel.
    let results = Mutex::new(results);
    let loader = source.spawn(move |result| {
        // The receiver lives until the capture is done.
        if let Ok(tx) = results.lock() {
            let _ = tx.send(result);
        }
    })?;
    // The capture runs faster than real time: no output, the mix is rendered frame by frame.
    let (sound, mut mix) = match &capture.wav {
        Some(_) => {
            let (controller, mixer, decoders) = sg0_audio::engine(WAV_RATE);
            (Some(controller), Some((mixer, decoders, Vec::new())))
        }
        None => (None, None),
    };
    // Without --saves, the save data stays in memory: each capture starts from nothing.
    let store = capture
        .saves
        .clone()
        .map(|dir| Box::new(DirStore::new(dir)) as Box<dyn SaveStore>);
    let mut app = App::new(
        device,
        queue,
        format,
        loader,
        hint,
        0,
        sound,
        store,
        language,
        voice_language,
    );
    let mut lines = capture.next;
    let mut frames = 0u32;
    let mut since_click = 0u32;
    let mut pointed = false;
    loop {
        while app.is_loading() {
            app.on_loaded(loaded.recv()?);
        }
        if let Some(message) = app.message() {
            tracing::warn!("the game stopped: {message}");
            break;
        }
        if lines == 0 && capture.frames.is_some_and(|n| since_click >= n) {
            break;
        }
        if app.line_ready() {
            if lines == 0 {
                if capture.frames.is_none() {
                    break;
                }
            } else {
                lines -= 1;
                app.advance();
                since_click = 0;
            }
        }
        for (at, code) in &capture.keys {
            let now = match at {
                Frame::FromStart(at) => frames.checked_sub(*at),
                Frame::AfterLines(at) if lines == 0 => since_click.checked_sub(*at),
                Frame::AfterLines(_) => None,
            };
            match now {
                Some(0) => {
                    app.key(code, true);
                }
                Some(KEY_FRAMES) => {
                    app.key(code, false);
                }
                _ => {}
            }
        }
        // Every frame: loading the system data replaces the flags it holds.
        for &flag in &capture.flags {
            app.raise_flag(flag);
        }
        // Once the lines are read, so that no key held before leaves the mouse mode.
        if lines == 0 && !pointed && capture.pointer.is_some() {
            app.point(capture.pointer, capture.width, capture.height);
            pointed = true;
        }
        app.tick(1);
        frames += 1;
        since_click += 1;
        if let Some((mixer, decoders, samples)) = &mut mix {
            decoders.pump();
            let start = samples.len();
            samples.resize(start + 2 * (WAV_RATE / 60) as usize, 0.0);
            mixer.render_interleaved(&mut samples[start..]);
        }
        tracing::trace!(frames, "frame");
        if frames > MAX_CAPTURE_FRAMES {
            bail!("no line after {MAX_CAPTURE_FRAMES} frames");
        }
    }
    tracing::info!(frames, "captured after");
    if let (Some(path), Some((_, _, samples))) = (&capture.wav, &mix) {
        write_wav(path, samples)?;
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

/// Rate of the sound mixed by the capture: 800 frames per game frame.
const WAV_RATE: u32 = 48_000;

/// Saves interleaved stereo samples as a 16-bit PCM WAV file.
fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    let data_len = u32::try_from(samples.len() * 2).context("sound too long for a WAV file")?;
    let mut out = BufWriter::new(
        File::create(path).with_context(|| format!("cannot write {}", path.display()))?,
    );
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + data_len).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    // PCM, 2 channels, rate, bytes per second, block size, bits per sample.
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&2u16.to_le_bytes());
    header.extend_from_slice(&WAV_RATE.to_le_bytes());
    header.extend_from_slice(&(WAV_RATE * 4).to_le_bytes());
    header.extend_from_slice(&4u16.to_le_bytes());
    header.extend_from_slice(&16u16.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data_len.to_le_bytes());
    out.write_all(&header)?;
    for &s in samples {
        // Rounded and clipped to 16 bits.
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.write_all(&v.to_le_bytes())?;
    }
    out.flush()?;
    tracing::info!(path = %path.display(), seconds = samples.len() / 2 / WAV_RATE as usize, "sound saved");
    Ok(())
}
