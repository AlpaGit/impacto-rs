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
    /// Opens the default output device at its own rate and starts a [`Mixer`] on it.
    ///
    /// # Errors
    /// [`OutputError`] when there is no device or it cannot play.
    pub fn start() -> Result<(Self, Controller), OutputError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let supported = device.default_output_config()?;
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
            SampleFormat::F32 => build::<f32>(&device, &config, mixer)?,
            SampleFormat::I16 => build::<i16>(&device, &config, mixer)?,
            SampleFormat::I32 => build::<i32>(&device, &config, mixer)?,
            SampleFormat::U16 => build::<u16>(&device, &config, mixer)?,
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
