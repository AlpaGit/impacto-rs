//! STEINS;GATE 0's sound, as `Game.exe` plays it.
//!
//! - [`Channel`]: the game's ten channels (three effects, three voices, the backlog voice,
//!   three music channels). The PC version has no system sound effects.
//! - [`Levels`]: the game's integer volume formulas (config 0..128, scripts 0..100, linear
//!   gain `volume / 128`), music ducking under voices.
//! - [`engine`] creates a [`Controller`] (game thread: `BGMplay`, `SEplay`, `VoicePlay`...
//!   with the game's rules), a [`Mixer`] (audio thread: fades per 60 Hz frame, resampling,
//!   mixing to stereo `f32` without allocating) and the [`Decoders`] (Ogg Vorbis streaming,
//!   looping at `LOOPSTART`, on their own thread or pumped by the web worker).
//! - [`LipSyncTable`]: `wavtable.dat`, the mouth level of every voice file.
//! - [`Output`] (PC and Android): plays a [`Mixer`] on the default device. On the web, the
//!   worker calls [`Mixer::render_interleaved`] and posts the blocks to the `AudioWorklet` of
//!   `web/sg0-audio-worklet.js`.
//!
//! Each behaviour carries the `Game.exe` address it was read from.

mod channel;
mod engine;
mod mixer;
#[cfg(not(target_arch = "wasm32"))]
mod output;
mod sound;
mod volume;
mod wavtable;

pub use channel::{Channel, Group};
pub use engine::{Controller, Decoders, Fade, engine};
pub use mixer::{FRAME_RATE, Mixer};
#[cfg(not(target_arch = "wasm32"))]
pub use output::{Output, OutputError};
pub use sound::{Sound, SoundError};
pub use volume::{ConfigVolumes, DEFAULT_FADE_FRAMES, Levels, ScriptVolumes, UNITY, gain};
pub use wavtable::{LEVELS_PER_SECOND, LipSyncTable, WavTableError};
