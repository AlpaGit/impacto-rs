//! The movies (`PlayMovie`, `MovieMain`): the platform plays the web pack's file of the movie
//! (`sg0_movies`), and the scene draws its frames where `Game.exe` draws the movie (0x440FD0
//! at its layers, 0x42BF10 over the extras' gallery) and tells the VM where it is.
//!
//! A platform without a player, or a movie it cannot play, gets the VM's stand-in: one
//! position reported, then none, which ends the movie at once.

use impacto_vm::save::config;
use impacto_vm::{MoviePosition, Vm};
use sg0_movies::{MovieId, MovieInfo, PlayMode, gain, vars};

#[cfg(target_arch = "wasm32")]
use crate::render::Fade;
use crate::render::{Blend, Quad, QuadBatch, TextureId};

/// The movie of player channel 0 plays (`Game.exe` 0x73B).
const SF_MOVIEPLAY: usize = 1851;
/// The screen the movie covers.
const SCREEN: [f32; 4] = [0.0, 0.0, 1920.0, 1080.0];

/// What the scene asks of the platform's player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MovieCommand {
    /// Play the movie of the pack's `movie` archive with this id, looping or not, at this
    /// linear gain of its sound. Its frames come back with `serial`, which tells them from
    /// the frames of a movie before, still on their way.
    Play {
        id: u8,
        looping: bool,
        gain: f32,
        serial: u32,
    },
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Until its first frame: the scripts wait.
    Waiting,
    Playing(MoviePosition),
    Over,
    /// Not played: one position for the scripts, then none.
    StandIn {
        reported: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum MovieFrame {
    /// Web `<video>` frame copied into an RGBA texture (`ExternalImageSource`).
    #[cfg(target_arch = "wasm32")]
    Rgba(TextureId),
    /// Native hardware-decoded NV12 frame: Y (`R8Unorm`) + interleaved UV (`Rg8Unorm`).
    #[cfg(not(target_arch = "wasm32"))]
    Nv12 { y: TextureId, uv: TextureId },
}

#[derive(Debug)]
struct Movie {
    info: MovieInfo,
    mode: PlayMode,
    state: State,
    /// The last frame shown, and its GPU texture(s).
    frame: Option<MovieFrame>,
}

/// Where the scripts put the movie, read after each frame.
#[derive(Debug, Clone, Copy)]
struct Place {
    playing: bool,
    /// (layer, opacity) pairs of [`vars::LAYERS`].
    layers: [(i32, i32); 4],
    mask: i32,
    gain: f32,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            playing: false,
            layers: [(0, 0); 4],
            mask: 0,
            // Game.exe's default movie volume (64 of 128) until `follow` reads the config.
            gain: gain(64),
        }
    }
}

#[derive(Debug, Default)]
pub struct Movies {
    /// The platform plays movies.
    pub player: bool,
    current: Option<Movie>,
    command: Option<MovieCommand>,
    place: Place,
    /// Movies started so far.
    serial: u32,
}

impl Movies {
    /// `VmEvent::Movie`: plays movie `id` in `mode`.
    pub fn start(&mut self, id: i32, mode: u8, freed: &mut Vec<TextureId>) {
        self.stop(freed);
        // An id `Game.exe` plays nothing for: the VM has already let the script go on.
        let Some(movie) = MovieId::new(id) else {
            return;
        };
        let mode = PlayMode::new(mode);
        let state = if self.player {
            self.serial = self.serial.wrapping_add(1);
            self.command = Some(MovieCommand::Play {
                id: movie.get(),
                looping: mode.looping,
                gain: self.place.gain,
                serial: self.serial,
            });
            State::Waiting
        } else {
            State::StandIn { reported: false }
        };
        self.current = Some(Movie {
            info: movie.info(),
            mode,
            state,
            frame: None,
        });
    }

    /// `VmEvent::MovieStop`, or a new movie: the player stops, its frame goes.
    pub fn stop(&mut self, freed: &mut Vec<TextureId>) {
        if let Some(movie) = self.current.take() {
            if let Some(frame) = movie.frame {
                match frame {
                    #[cfg(target_arch = "wasm32")]
                    MovieFrame::Rgba(texture) => freed.push(texture),
                    #[cfg(not(target_arch = "wasm32"))]
                    MovieFrame::Nv12 { y, uv } => {
                        freed.push(y);
                        freed.push(uv);
                    }
                }
            }
            if self.player && !matches!(movie.state, State::StandIn { .. }) {
                self.command = Some(MovieCommand::Stop);
            }
        }
    }

    /// What the platform's player should do since the last call.
    pub fn take_command(&mut self) -> Option<MovieCommand> {
        self.command.take()
    }

    /// Current linear movie volume gain from the scripts' config (for live volume updates).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn gain(&self) -> f32 {
        self.place.gain
    }

    /// The texture of the frame shown, for the next web frame to reuse.
    #[cfg(target_arch = "wasm32")]
    pub fn texture(&self) -> Option<TextureId> {
        match self.current.as_ref()?.frame? {
            MovieFrame::Rgba(texture) => Some(texture),
        }
    }

    /// The NV12 plane textures of the frame shown, for the next native frame to reuse.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn nv12_textures(&self) -> Option<(TextureId, TextureId)> {
        match self.current.as_ref()?.frame? {
            MovieFrame::Nv12 { y, uv } => Some((y, uv)),
        }
    }

    /// A frame of the movie started with `serial` is wanted: it still plays.
    pub fn wants(&self, serial: u32) -> bool {
        serial == self.serial
            && self
                .current
                .as_ref()
                .is_some_and(|m| matches!(m.state, State::Waiting | State::Playing(_)))
    }

    /// The web player shows a frame, `seconds` into the movie, now in `texture`.
    #[cfg(target_arch = "wasm32")]
    pub fn frame_shown(&mut self, texture: TextureId, seconds: f64) {
        self.record_frame(MovieFrame::Rgba(texture), seconds);
    }

    /// The native player shows an NV12 frame, `seconds` into the movie, now in `(y, uv)`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn frame_shown_nv12(&mut self, y: TextureId, uv: TextureId, seconds: f64) {
        self.record_frame(MovieFrame::Nv12 { y, uv }, seconds);
    }

    fn record_frame(&mut self, frame: MovieFrame, seconds: f64) {
        let Some(movie) = &mut self.current else {
            return;
        };
        movie.frame = Some(frame);
        if matches!(movie.state, State::Waiting | State::Playing(_)) {
            let shown = movie.info.frame_at(seconds);
            movie.state = match movie.info.position(shown, movie.mode.looping) {
                Some(p) => State::Playing(MoviePosition {
                    frame: p.frame,
                    frames: p.frames,
                }),
                None => State::Over,
            };
        }
    }

    /// The player reached the end of the file.
    pub fn ended(&mut self) {
        if let Some(movie) = &mut self.current {
            movie.state = State::Over;
        }
    }

    /// The player could not play it: before the first frame the stand-in ends it, and once
    /// playing it transitions straight to [`State::Over`] so the VM never deadlocks on the
    /// last reported position.
    pub fn failed(&mut self) {
        if let Some(movie) = &mut self.current {
            match movie.state {
                State::Waiting => movie.state = State::StandIn { reported: false },
                State::Playing(_) => movie.state = State::Over,
                State::Over | State::StandIn { .. } => {}
            }
        }
    }

    /// Where the movie is, for the VM's next frame ([`impacto_vm::Input::movie`]).
    pub fn position(&mut self) -> Option<MoviePosition> {
        let movie = self.current.as_mut()?;
        match &mut movie.state {
            State::Playing(position) => Some(*position),
            State::StandIn { reported } if !*reported => {
                *reported = true;
                Some(MoviePosition {
                    frame: 1,
                    frames: 1,
                })
            }
            _ => None,
        }
    }

    /// After a VM frame: where the scripts put the movie, and the volume it plays at.
    pub fn follow(&mut self, vm: &Vm) {
        // Constant indices below the VM's flags and words: the reads always answer.
        let flag = |f| vm.flag(f).unwrap_or(false);
        let word = |w| vm.global(w).unwrap_or(0);
        self.place = Place {
            playing: flag(SF_MOVIEPLAY),
            layers: vars::LAYERS.map(|(layer, opacity)| (word(layer), word(opacity))),
            mask: word(vars::SW_MOVIEMASK),
            gain: gain(i32::from(vm.config().0[config::VOLUMES + 5])),
        };
    }

    /// The layers the movie is drawn at, with its opacity at each (`Game.exe` 0x440FD0, run
    /// for each layer after its backgrounds and characters): the first pair of
    /// [`vars::LAYERS`] at that layer with an opacity.
    pub fn layers(&self) -> impl Iterator<Item = (i32, u8)> + '_ {
        let shown = self.place.playing && self.current.as_ref().is_some_and(|m| m.frame.is_some());
        let pairs = &self.place.layers;
        pairs
            .iter()
            .enumerate()
            .filter_map(move |(i, &(layer, opacity))| {
                let first = !pairs[..i].iter().any(|&(l, o)| l == layer && o != 0);
                (shown && opacity != 0 && first).then(|| (layer, opacity.clamp(0, 255) as u8))
            })
    }

    /// `Game.exe` 0x42BF10's end: the gallery's movie over the extras, whole.
    pub fn draws_over_extras(&self) -> bool {
        self.place.playing && self.place.mask == 0
    }

    /// The frame over the screen at `alpha` (`Game.exe` 0x42EF20). A movie with alpha takes
    /// it from the grey under its picture.
    // TEMP: through mask `$W[6344]` when it is set and the first frame is out (flag 1236
    // clear), as `Game.exe` 0x44ADB0 does (waits for: a script that sets it to check
    // against).
    pub fn draw(&self, batch: &mut QuadBatch, alpha: u8) {
        let Some(movie) = &self.current else {
            return;
        };
        let Some(frame) = movie.frame else {
            return;
        };
        let color = [255, 255, 255, alpha];
        match frame {
            #[cfg(target_arch = "wasm32")]
            MovieFrame::Rgba(texture) => {
                if movie.info.alpha {
                    let picture = [0.0, 0.0, 1.0, 0.5];
                    let mask = [0.0, 0.5, 1.0, 0.5];
                    let fade = Fade {
                        scale: 1.0,
                        offset: 0.0,
                    };
                    let quad = Quad::rect(SCREEN, picture, color);
                    batch.push_masked(texture, Blend::MaskedLuma(texture), quad, mask, fade);
                } else {
                    let blend = if alpha == 255 {
                        Blend::Opaque
                    } else {
                        Blend::Alpha
                    };
                    batch.push(
                        texture,
                        blend,
                        Quad::rect(SCREEN, [0.0, 0.0, 1.0, 1.0], color),
                    );
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            MovieFrame::Nv12 { y, uv } => {
                let blend = if movie.info.alpha {
                    Blend::MovieNv12Alpha(uv)
                } else {
                    Blend::MovieNv12(uv)
                };
                batch.push(y, blend, Quad::rect(SCREEN, [0.0, 0.0, 1.0, 1.0], color));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(id: i32, mode: u8) -> Movies {
        let mut movies = Movies {
            player: true,
            ..Movies::default()
        };
        movies.start(id, mode, &mut Vec::new());
        movies
    }

    #[test]
    fn the_scripts_wait_for_the_first_frame_then_follow_the_player() {
        // `tit_000`: 180 frames at 30 fps, once.
        let mut movies = playing(17, 1);
        assert!(matches!(
            movies.take_command(),
            Some(MovieCommand::Play {
                id: 17,
                looping: false,
                serial: 1,
                ..
            })
        ));
        assert!(movies.wants(1));
        assert_eq!(movies.position(), None);
        movies.frame_shown_nv12(TextureId(3), TextureId(4), 0.0);
        assert_eq!(
            movies.position().map(|p| (p.frame, p.frames)),
            Some((1, 180))
        );
        // The last frame is decoded, never shown: the movie is over at 178.
        movies.frame_shown_nv12(TextureId(3), TextureId(4), 178.0 / 30.0);
        assert_eq!(movies.position(), None);
        let mut freed = Vec::new();
        movies.stop(&mut freed);
        assert_eq!(freed, [TextureId(3), TextureId(4)]);
        assert_eq!(movies.take_command(), Some(MovieCommand::Stop));
    }

    #[test]
    fn without_a_player_one_position_ends_the_movie() {
        let mut movies = Movies::default();
        movies.start(16, 1, &mut Vec::new());
        assert_eq!(movies.take_command(), None);
        assert!(movies.position().is_some());
        assert_eq!(movies.position(), None);
        // As when the player fails.
        let mut movies = playing(16, 1);
        movies.failed();
        assert!(movies.position().is_some());
        assert_eq!(movies.position(), None);
    }

    #[test]
    fn failure_while_playing_ends_the_movie() {
        let mut movies = playing(17, 1);
        movies.frame_shown_nv12(TextureId(3), TextureId(4), 0.5);
        assert!(movies.position().is_some());
        assert!(movies.wants(1));
        movies.failed();
        assert_eq!(movies.position(), None);
        assert!(!movies.wants(1));
    }
}
