//! Converts STEINS;GATE 0's Bink 2 movies into the `movie` archive of a web pack, with the
//! game's own decoder (FFmpeg has no Bink 2 video decoder):
//!
//! ```text
//! sg0-movie-convert <game-dir> <pack-dir> [--ffmpeg <exe>] [--threads <n>] [--force] [movie...]
//! ```
//!
//! `<game-dir>` is the folder of `Game.exe`, with `bink2w32.dll` and `USRDIR`. Each frame
//! goes from the DLL straight into FFmpeg's input pipe (one frame buffer, reused), which
//! encodes it with libx264 on the CPU, and takes the sound from the `.bk2` itself. Movies
//! are named by the game's table (`intro`, `op`...) or id; without names, all 33. A movie
//! already in the pack is kept unless `--force`.

#[cfg(windows)]
mod bink;
#[cfg(windows)]
mod convert;
#[cfg(windows)]
mod pack;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    convert::main()
}

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("the converter loads the game's Windows DLL: run it on Windows")
}
