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
        let (output, controller, ()) = Self::start_with(|_| ((), |_: &mut [f32]| {}))?;
        Ok((output, controller))
    }

    /// Like [`Self::start`], also running a callback on the audio thread right after each
    /// [`Mixer::render_interleaved`] pass to mix extra stereo `f32` audio (such as a movie's
    /// soundtrack) into the same output stream.
    ///
    /// `make_mix` is called once per candidate device configuration with its sample rate and
    /// returns `(handle, mix)`: `handle` is returned on success, and `mix` moves onto the
    /// audio thread. If a configuration is refused, both are dropped and `make_mix` is called
    /// again for the next candidate.
    ///
    /// `mix` runs inside the real-time audio callback and must not allocate, lock or block.
    /// Samples are clamped to `-1.0..=1.0` after `mix` returns.
    ///
    /// # Errors
    /// [`OutputError`] when there is no device or no configuration plays; the error is the
    /// last one met.
    pub fn start_with<R, F>(
        mut make_mix: impl FnMut(u32) -> (R, F),
    ) -> Result<(Self, Controller, R), OutputError>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
    {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let mut last = OutputError::NoDevice;
        for supported in candidates(&device)? {
            match Self::open(&device, &supported, &mut make_mix) {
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

    fn open<R, F>(
        device: &cpal::Device,
        supported: &cpal::SupportedStreamConfig,
        make_mix: &mut impl FnMut(u32) -> (R, F),
    ) -> Result<(Self, Controller, R), OutputError>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
    {
        let format = supported.sample_format();
        if !matches!(
            format,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32 | SampleFormat::U16
        ) {
            return Err(OutputError::Format(format));
        }
        let config: StreamConfig = supported.config();
        let (controller, mut mixer, decoders) = engine(config.sample_rate);
        let (extra, mut mix) = make_mix(config.sample_rate);
        let stream = match format {
            SampleFormat::F32 if config.channels == 2 => device.build_output_stream(
                &config,
                // The device takes stereo f32: render in place.
                move |out: &mut [f32], _| render_with(&mut mixer, &mut mix, out),
                |error| tracing::error!(%error, "audio stream"),
                None,
            )?,
            SampleFormat::F32 => build::<f32, _>(device, &config, mixer, mix)?,
            SampleFormat::I16 => build::<i16, _>(device, &config, mixer, mix)?,
            SampleFormat::I32 => build::<i32, _>(device, &config, mixer, mix)?,
            SampleFormat::U16 => build::<u16, _>(device, &config, mixer, mix)?,
            other => return Err(OutputError::Format(other)),
        };
        stream.play()?;
        decoders.spawn().map_err(OutputError::Thread)?;
        tracing::info!(
            rate = config.sample_rate,
            channels = config.channels,
            format = %format,
            "audio output started"
        );
        Ok((
            Self {
                stream,
                rate: config.sample_rate,
            },
            controller,
            extra,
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

fn render_with(mixer: &mut Mixer, mix: &mut impl FnMut(&mut [f32]), stereo: &mut [f32]) {
    mixer.render_interleaved(stereo);
    mix(stereo);
    for sample in stereo.iter_mut() {
        *sample = sample.clamp(-1.0, 1.0);
    }
}

fn build<T, F>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut mixer: Mixer,
    mut mix: F,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
    F: FnMut(&mut [f32]) + Send + 'static,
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
                render_with(&mut mixer, &mut mix, stereo);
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::sound::Sound;
    use crate::volume::{ConfigVolumes, Levels};

    #[test]
    fn render_with_adds_extra_audio_and_clamps_to_full_scale() {
        const RATE: u32 = 6000;
        let (mut controller, mut mixer, mut decoders) = engine(RATE);
        controller.set_levels(Levels {
            config: ConfigVolumes {
                bgm: 128,
                se: 128,
                voice: 128,
                duck_bgm: true,
            },
            ..Levels::default()
        });
        let samples: Arc<[f32]> = vec![0.5; RATE as usize].into();
        controller.play_se(0, 1, false, false, 0, move || {
            Some(Sound::pcm(1, Arc::clone(&samples), RATE, 1, 0, 64))
        });
        decoders.pump();

        let mut out = [0.0f32; 4];
        render_with(
            &mut mixer,
            &mut |buf: &mut [f32]| {
                buf[0] += 0.25;
                buf[1] += 0.75;
                buf[2] -= 1.75;
                buf[3] -= 0.5;
            },
            &mut out,
        );
        assert!((out[0] - 0.75).abs() < 1e-4, "{out:?}");
        assert_eq!(out[1], 1.0, "{out:?}");
        assert_eq!(out[2], -1.0, "{out:?}");
        assert!(out[3].abs() < 1e-4, "{out:?}");
    }
}
