//! Native output: the default device of the system (WASAPI shared mode on Windows, AAudio on
//! Android), through cpal.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};

use crate::engine::{Controller, engine};
use crate::mixer::Mixer;

/// Stereo frames rendered per pass when the device does not take stereo `f32`.
const CHUNK_FRAMES: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("no audio output device")]
    NoDevice,
    #[error("audio device configuration: {0}")]
    Config(#[from] cpal::DefaultStreamConfigError),
    #[error("audio device sample format {0} is not supported")]
    Format(SampleFormat),
    #[error("audio stream: {0}")]
    Build(#[from] cpal::BuildStreamError),
    #[error("audio stream: {0}")]
    Play(#[from] cpal::PlayStreamError),
    #[error("audio stream: {0}")]
    Pause(cpal::PauseStreamError),
    #[error("audio decoder thread: {0}")]
    Thread(std::io::Error),
}

/// The sound playing on the default device. Sound stops when it is dropped. Keep it on the
/// thread that created it: on some systems the stream cannot move between threads.
pub struct Output {
    stream: cpal::Stream,
    rate: u32,
}

impl Output {
    /// Opens the default output device and starts a [`Mixer`] on it.
    ///
    /// Asks for stereo at 48 kHz first, the rate of nearly all the game's files (no
    /// resampling), then 44.1 kHz, in `f32` then `i16`, then the device's default. cpal's
    /// default on AAudio is the highest rate it lists (up to 192 kHz), which the Android
    /// emulator refuses and which would make the mixer work four times as hard on a phone.
    ///
    /// # Errors
    /// [`OutputError`] when there is no device or no configuration plays; the error is the
    /// last one met.
    pub fn start() -> Result<(Self, Controller), OutputError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let mut last = OutputError::NoDevice;
        for supported in candidates(&device)? {
            match Self::open(&device, &supported) {
                Ok(started) => return Ok(started),
                Err(error) => {
                    tracing::warn!(
                        rate = supported.sample_rate(),
                        channels = supported.channels(),
                        format = %supported.sample_format(),
                        %error,
                        "audio configuration refused, trying the next"
                    );
                    last = error;
                }
            }
        }
        Err(last)
    }

    fn open(
        device: &cpal::Device,
        supported: &cpal::SupportedStreamConfig,
    ) -> Result<(Self, Controller), OutputError> {
        let config: StreamConfig = supported.config();
        let (controller, mut mixer, decoders) = engine(config.sample_rate);
        let stream = match supported.sample_format() {
            SampleFormat::F32 if config.channels == 2 => device.build_output_stream(
                &config,
                // The device takes stereo f32: render in place.
                move |out: &mut [f32], _| mixer.render_interleaved(out),
                |error| tracing::error!(%error, "audio stream"),
                None,
            )?,
            SampleFormat::F32 => build::<f32>(device, &config, mixer)?,
            SampleFormat::I16 => build::<i16>(device, &config, mixer)?,
            SampleFormat::I32 => build::<i32>(device, &config, mixer)?,
            SampleFormat::U16 => build::<u16>(device, &config, mixer)?,
            format => return Err(OutputError::Format(format)),
        };
        stream.play()?;
        decoders.spawn().map_err(OutputError::Thread)?;
        tracing::info!(
            rate = config.sample_rate,
            channels = config.channels,
            format = %supported.sample_format(),
            "audio output started"
        );
        Ok((
            Self {
                stream,
                rate: config.sample_rate,
            },
            controller,
        ))
    }

    /// Output frames per second.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Stops pulling audio from the device, for an app sent to the background. The mixer
    /// stops with it: sounds and fades resume where they were.
    ///
    /// # Errors
    /// [`OutputError::Pause`] when the device refuses (some backends cannot pause).
    pub fn pause(&self) -> Result<(), OutputError> {
        self.stream.pause().map_err(OutputError::Pause)
    }

    /// Plays again after [`Self::pause`].
    ///
    /// # Errors
    /// [`OutputError::Play`] when the device cannot restart.
    pub fn resume(&self) -> Result<(), OutputError> {
        Ok(self.stream.play()?)
    }
}

/// Configurations to try, best first: stereo at 48 then 44.1 kHz, `f32` then `i16`, among
/// those the device lists, then its default.
fn candidates(device: &cpal::Device) -> Result<Vec<cpal::SupportedStreamConfig>, OutputError> {
    // A handful of entries, built once at startup.
    let ranges: Vec<_> = device
        .supported_output_configs()
        .map(Iterator::collect)
        .unwrap_or_default();
    let mut out = Vec::new();
    for format in [SampleFormat::F32, SampleFormat::I16] {
        for rate in [48_000, 44_100] {
            let found = ranges
                .iter()
                .filter(|r| r.channels() == 2 && r.sample_format() == format)
                .find_map(|r| r.try_with_sample_rate(rate));
            out.extend(found);
        }
    }
    match device.default_output_config() {
        Ok(default) => out.push(default),
        Err(error) if out.is_empty() => return Err(error.into()),
        Err(_) => {}
    }
    Ok(out)
}

fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut mixer: Mixer,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    // Allocated once, here: the callback only reuses it.
    let mut stereo = vec![0.0f32; 2 * CHUNK_FRAMES];
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            for frames in out.chunks_mut(channels * CHUNK_FRAMES) {
                let n = frames.len() / channels;
                let stereo = &mut stereo[..2 * n];
                mixer.render_interleaved(stereo);
                for (frame, lr) in frames
                    .chunks_exact_mut(channels)
                    .zip(stereo.chunks_exact(2))
                {
                    match frame {
                        [mono] => *mono = T::from_sample(0.5 * (lr[0] + lr[1])),
                        [l, r, rest @ ..] => {
                            *l = T::from_sample(lr[0]);
                            *r = T::from_sample(lr[1]);
                            for s in rest {
                                *s = T::EQUILIBRIUM;
                            }
                        }
                        [] => {}
                    }
                }
            }
        },
        |error| tracing::error!(%error, "audio stream"),
        None,
    )
}
