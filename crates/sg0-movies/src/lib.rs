//! STEINS;GATE 0's movies as `Game.exe` (Steam) plays them, for the hosts that play the
//! converted files: which file an id names, what a play mode means, the frame numbers the
//! scripts see, and the volume. Pure: no I/O, no clock.
//!
//! The game plays Bink 2 files (`USRDIR/movie/1920x1080/<name>.bk2`) through
//! `bink2w32.dll`. The web pack carries them as H.264 MP4 files (see [`PACK_ARCHIVE`]),
//! written by `sg0-movie-convert` with the game's own decoder.
//!
//! What a host does with a `VmEvent::Movie { id, mode, view, cancelable }`:
//! - [`MovieId::new`] gives the file; `None` (ids 33 to 37 and out of range) means
//!   `Game.exe` plays nothing (0x47DC63 skips everything but the cancel operand).
//! - [`PlayMode::new`] says whether the movie loops and is drawn as an overlay. `view` is
//!   only stored in `$W[6335]`: nothing on PC reads it.
//! - Each frame, [`MovieInfo::frame_at`] and [`MovieInfo::position`] turn the playback time
//!   into what the scripts see (`Input::movie`): `None` until the first frame is decoded
//!   (the scripts wait for it), then a position until [`MovieInfo::position`] says the
//!   movie is over; `None` again ends it.
//! - The sound plays at [`gain`] of the movie volume setting.
//! - `cancelable` is the VM's business: `MovieMain` ends the movie on custom pad button
//!   [`CANCEL_BUTTON`] or a mouse click (0x47DFC0).
//!
//! Where it is drawn: see [`vars`].

/// Slots of the game's movie table: `Game.exe` 0x48B930 returns no name for an id of 38 or
/// more (0x26), and slots 33 to 37 are empty.
pub const SLOTS: i32 = 38;

/// Name of each movie, by id: `Game.exe`'s table at 0xDCF998 (read by 0x48B930 for file
/// kind 8). PlayMovie (0x47DB70) opens `movie/1920x1080/<name>.bk2`, or `movie/1280x720/`
/// when the low resolution setting (0x2EE53D4) is on. The files on disk have upper case
/// names (`END01.bk2`); Windows ignores the case.
///
/// The table is not the directory order: it happens to agree with a byte sort of the file
/// names, but ids come from here.
const NAMES: [&str; MovieId::COUNT] = [
    "end01", "end02", "end03", "end04", "imv001", "imv002", "imv003", "imv004", "imv005", "imv006",
    "imv007", "imv008", "imv009", "imv010", "imv011", "imv012", "op", "tit_000", "tit_001",
    "tit_a01", "tit_a02", "tit_a03", "tit_a04", "tit_b01", "tit_b02", "tit_b03a", "tit_b03b",
    "tit_b04", "tit_k01", "tit_m01", "tit_t01", "anisama", "intro",
];

/// Frame rate fractions of the Bink headers.
const NTSC: (u32, u32) = (5_000_000, 166_833);
const FPS30: (u32, u32) = (10_000_000, 333_333);

/// The Bink 2 headers of the Steam files (`KB2j`, all 1920x1080): frames, frame rate, alpha
/// plane (header flag 0x100000), audio track (48 kHz stereo Bink audio). Checked against the
/// files by `sg0-movie-convert` before it converts one.
const INFO: [MovieInfo; MovieId::COUNT] = {
    const fn m(frames: u32, rate: (u32, u32), alpha: bool, audio: bool) -> MovieInfo {
        MovieInfo {
            frames,
            rate: rate.0,
            rate_div: rate.1,
            alpha,
            audio,
        }
    }
    const TITLE: MovieInfo = m(180, FPS30, false, false);
    [
        m(5700, FPS30, false, true),
        m(4293, FPS30, false, true),
        m(4501, FPS30, false, true),
        m(4708, FPS30, false, true),
        m(240, NTSC, false, true),
        m(240, NTSC, false, false),
        m(240, NTSC, false, false),
        m(1809, FPS30, false, true),
        m(120, NTSC, true, false),
        m(312, FPS30, true, false),
        m(1122, FPS30, true, false),
        m(330, FPS30, false, true),
        m(150, FPS30, false, false),
        m(150, FPS30, false, false),
        m(150, FPS30, false, false),
        m(150, FPS30, false, false),
        m(3311, NTSC, false, true),
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        TITLE,
        m(2423, NTSC, false, true),
        m(1140, FPS30, false, true),
    ]
};

/// A movie of the game's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MovieId(u8);

impl MovieId {
    /// Movies in the table.
    pub const COUNT: usize = 33;

    /// The movie a script's id names; `None` for an empty slot or an id out of the table,
    /// where `Game.exe` plays nothing.
    pub fn new(id: i32) -> Option<Self> {
        u8::try_from(id)
            .ok()
            .filter(|&id| usize::from(id) < Self::COUNT)
            .map(Self)
    }

    /// Every movie, by id.
    pub fn all() -> impl Iterator<Item = Self> {
        // INVARIANT: COUNT (33) fits in a u8.
        (0..Self::COUNT as u8).map(Self)
    }

    /// The id the scripts use.
    pub fn get(self) -> u8 {
        self.0
    }

    /// The table's name, lower case and without extension (`intro`).
    pub fn name(self) -> &'static str {
        NAMES[usize::from(self.0)]
    }

    pub fn info(self) -> MovieInfo {
        INFO[usize::from(self.0)]
    }
}

/// A movie's Bink header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovieInfo {
    pub frames: u32,
    /// Frame rate, `rate / rate_div` frames per second (30 or 29.97).
    pub rate: u32,
    pub rate_div: u32,
    /// The movie has an alpha plane; the pack stores it below the picture
    /// ([`FORMAT_MP4_ALPHA`]).
    pub alpha: bool,
    pub audio: bool,
}

/// What the scripts see of a playing movie: `$W[6343]` and `$W[6345]`
/// (`SW_MOVIEFRAME`, `SW_MOVIETOTALFRAME`), in 30 fps units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub frame: i32,
    pub frames: i32,
}

impl MovieInfo {
    /// Length in seconds, at the exact frame rate.
    pub fn seconds(&self) -> f64 {
        f64::from(self.frames) * f64::from(self.rate_div) / f64::from(self.rate)
    }

    /// The frame (from 0) on screen `seconds` into the playback. A ten-thousandth of a frame
    /// of slack absorbs the rounding of a presentation time to microseconds.
    pub fn frame_at(&self, seconds: f64) -> u32 {
        let frame = (seconds * f64::from(self.rate) / f64::from(self.rate_div) + 1e-4).floor();
        // Float to int casts saturate: negative times give frame 0.
        frame as u32
    }

    /// Bink frame number `bink_frame` (from 1) in the scripts' 30 fps units, as `Game.exe`
    /// 0x42F0A0 and 0x42EBB0 compute it: milliseconds with an integer frame rate (0x4B25C0:
    /// `frame * 1000 / (rate / rate_div)`, so 29.97 fps counts as 29), then `ms * 30 / 1000`
    /// in single precision, truncated. A 29.97 fps movie thus runs 3% ahead in these units:
    /// the 3311 frames of `op` count as 3425.
    pub fn script_frame(&self, bink_frame: u32) -> i32 {
        let fps = (self.rate / self.rate_div).max(1);
        let ms = bink_frame.saturating_mul(1000) / fps;
        // The game converts the u64 milliseconds to double, then to float (cvtsd2ss).
        (ms as f32 * 30.0 / 1000.0) as i32
    }

    /// What the scripts see while frame `shown` (from 0) is on screen; `None` once a movie
    /// that does not loop is over.
    ///
    /// `Game.exe` 0x4B23F0 copies a frame, then calls `BinkNextFrame`: the frame number the
    /// scripts get is the next one. A movie that does not loop ends as soon as that number
    /// reaches the last frame, which is decoded but never shown; a looping one wraps to
    /// frame 1 after the last.
    pub fn position(&self, shown: u32, looping: bool) -> Option<Position> {
        let frames = self.frames.max(1);
        let shown = if looping { shown % frames } else { shown };
        let next = shown.saturating_add(2);
        let next = if next <= frames {
            next
        } else if looping {
            1
        } else {
            return None;
        };
        if !looping && next == frames {
            return None;
        }
        Some(Position {
            frame: self.script_frame(next),
            frames: self.script_frame(frames),
        })
    }
}

/// How a `PlayMovie` mode operand plays the movie (`Game.exe` 0x47DB70). Mode 99 is not a
/// mode: it resumes a movie when a save is loaded, with the stored mode in `$W[6334]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayMode {
    /// Player channel, `mode / 20`. Only channels 0 and 1 have a player, and SG0's scripts
    /// only use channel 0.
    pub channel: u8,
    /// Drawn as an overlay (`mode % 20 >= 8`, player flag 4): through 0x447060 with the
    /// movie's alpha, over full screen rectangles (tables 0xDCC0F8 to 0xDCC148). Modes 10
    /// and 13, used for `imv005` to `imv007`, the three movies with alpha.
    pub overlay: bool,
    /// Starts again after the last frame (`mode % 20`, less 8 for an overlay, is 2, 3 or 5;
    /// player flag 8, read by 0x4B23F0). `Game.exe` stores two more bits (for 0 or 3, and 0
    /// or 2) that nothing on PC reads.
    pub looping: bool,
}

impl PlayMode {
    pub fn new(mode: u8) -> Self {
        let mut kind = mode % 20;
        let overlay = kind >= 8;
        if overlay {
            kind -= 8;
        }
        Self {
            channel: mode / 20,
            overlay,
            looping: matches!(kind, 2 | 3 | 5),
        }
    }
}

/// Linear gain of a movie's sound for the movie volume setting (0 to 128, `Game.exe`
/// 0x2EE7680, 64 by default). The game halves the setting (0x487CBF: `v * 50 / 100`),
/// divides it by 128 (0x42F180), scales it to `BinkSetVolume`'s range (0x4B2530:
/// `* 65535`, truncated), where 32768 is the file's own level: 0.5 by default, 1 at most.
pub fn gain(movie_volume: i32) -> f32 {
    let half = movie_volume.clamp(0, 128) * 50 / 100;
    let bink = (half as f32 * (1.0 / 128.0) * 65535.0) as i32;
    bink as f32 / 32768.0
}

/// Custom pad button (index in `impacto_vm::pad::CUSTOM`) that cancels a cancelable movie:
/// `Game.exe` 0x47DFC0 tests the pressed bits against 0x197A1F8, A or B with the default
/// layout (0x46B320), A, B or Start with the other (0x46B4A0). A click of either mouse
/// button cancels too.
pub const CANCEL_BUTTON: usize = 14;

/// Script words that place the movie among the scene's layers. `Game.exe` draws the movie
/// of channel 0 from its layer walk (0x43F790, through 0x440FD0) at each layer `l`.
pub mod vars {
    /// (layer word, opacity word) pairs: the movie is drawn at layer `l` with the opacity of
    /// the first pair whose layer word is `l` and whose opacity is not 0, tested in this
    /// order. Opacity is out of 255 (0x5495E8), more saturates; full screen movies use the
    /// first pair (`$W[6330]` = 100 or 20, opacity 0 then 256), overlays the third
    /// (`$W[6331]` = 1, 11 or 40, opacity 0 to 255); 65535 means no layer.
    pub const LAYERS: [(usize, usize); 4] =
        [(6330, 6338), (6339, 6340), (6331, 6332), (6341, 6342)];
    /// Not 0: the movie goes through mask `$W[6344]` (0x44ADB0) instead, once its first
    /// frame is out (flag 1236 clear).
    pub const SW_MOVIEMASK: usize = 6344;
    /// Layer value with which the movie gallery (0x42C830) draws the movie full screen.
    pub const GALLERY_LAYER: i32 = 3000;
    /// While set, `PlayMovie` leaves the sound effects playing (0x47DDB5); otherwise it
    /// stops the three effect channels (0x486B20 on players 0x2ED1CF8 + 0x710 * k, k = 0
    /// to 2) and forgets their requests. The music (players 7 and 8) plays on either way.
    /// The overlay scripts set it around their looping movies.
    pub const SF_MOVIEKEEPSE: usize = 2488;
}

/// Archive of the web pack that holds the movies (`WEBPACK.md`): entry id = [`MovieId`],
/// entry name = `<name>.bk2`.
pub const PACK_ARCHIVE: &str = "movie";
/// Pack format of a movie without alpha: MP4, H.264 4:2:0 (BT.709, limited range) at the
/// Bink frame rate, AAC 48 kHz stereo when the movie has sound, `moov` first.
pub const FORMAT_MP4: &str = "mp4";
/// Pack format of a movie with alpha: as [`FORMAT_MP4`], twice as tall: the picture
/// (straight, not premultiplied) on top, its alpha as grey below.
pub const FORMAT_MP4_ALPHA: &str = "mp4-alpha";

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(name: &str) -> MovieInfo {
        MovieId::all()
            .find(|m| m.name() == name)
            .map(MovieId::info)
            .unwrap()
    }

    #[test]
    fn ids_follow_the_game_table_and_empty_slots_play_nothing() {
        assert_eq!(MovieId::new(0).map(MovieId::name), Some("end01"));
        assert_eq!(MovieId::new(16).map(MovieId::name), Some("op"));
        assert_eq!(MovieId::new(32).map(MovieId::name), Some("intro"));
        for id in [33, 37, SLOTS, -1, 0xFFFF] {
            assert_eq!(MovieId::new(id), None);
        }
    }

    #[test]
    fn script_frames_use_an_integer_frame_rate() {
        let intro = movie("intro");
        assert_eq!(intro.script_frame(intro.frames), 1140);
        // 29.97 fps counts as 29: 3311 frames last 114 172 ms, 3425 frames at 30 fps.
        let op = movie("op");
        assert_eq!(op.script_frame(op.frames), 3425);
        assert_eq!(op.script_frame(29), 30);
    }

    #[test]
    fn a_movie_ends_when_its_last_frame_is_next() {
        let title = movie("tit_000");
        // Bink frame 2 is next: 66 ms, 1.98 frames at 30 fps, truncated.
        let first = title.position(0, false).unwrap();
        assert_eq!((first.frame, first.frames), (1, 180));
        assert_eq!(title.position(1, false).unwrap().frame, 3);
        assert_eq!(title.position(177, false).unwrap().frame, 178);
        assert_eq!(title.position(178, false), None);
        // Looping: after the last frame, Bink's next frame is the first.
        assert_eq!(title.position(178, true).unwrap().frame, 180);
        assert_eq!(title.position(179, true).unwrap().frame, 0);
        assert_eq!(title.position(180, true).unwrap().frame, 1);
    }

    #[test]
    fn frame_at_tolerates_microsecond_rounding() {
        let intro = movie("intro");
        // Frame 1 starts at 333 333 / 10 000 000 s; a player rounds it down to 0.033333.
        assert_eq!(intro.frame_at(0.033333), 1);
        assert_eq!(intro.frame_at(0.0333), 0);
        assert_eq!(intro.frame_at(-1.0), 0);
        assert!((intro.seconds() - 37.99996).abs() < 1e-4);
    }

    #[test]
    fn play_modes_of_the_scripts() {
        let plain = PlayMode {
            channel: 0,
            overlay: false,
            looping: false,
        };
        assert_eq!(PlayMode::new(1), plain);
        assert_eq!(PlayMode::new(4), plain);
        for overlay in [10, 13] {
            assert_eq!(
                PlayMode::new(overlay),
                PlayMode {
                    channel: 0,
                    overlay: true,
                    looping: true
                }
            );
        }
        assert_eq!(PlayMode::new(22).channel, 1);
        assert!(PlayMode::new(22).looping);
    }

    #[test]
    fn gain_halves_the_setting_on_binks_scale() {
        assert_eq!(gain(0), 0.0);
        assert_eq!(gain(64), 16383.0 / 32768.0);
        assert_eq!(gain(128), 32767.0 / 32768.0);
        // Odd settings round down with the halving.
        assert_eq!(gain(65), gain(64));
    }
}
