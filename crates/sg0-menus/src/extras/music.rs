//! The sound library tab (`Game.exe` init 0x42D220, update 0x42D3C0, draw 0x42D770) and the
//! music player over every tab (buttons 0x42E040, per frame 0x42E390, drawn by 0x42DC30).
//!
//! 34 tracks, twelve rows at a time; a track plays once heard in the story. The player plays
//! them on the music channel in one of four modes: repeat the track, play the list once, loop
//! the list, shuffle. The game drives the channel's fields directly; [`MusicChannel`] names
//! what it does with them.

use super::{
    EXMENU, ExtrasData, GREY, GUIDE_Y, SCROLL_SPAN, SCROLL_TOP, THUMB_SRC, WHITE, row_number,
};
use crate::draw::{Alpha, DrawList, HitRect, Rect};
use crate::input::{ACCEPT, DOWN, LOCK, MenuInput, UP, X};
use crate::script::{GameRand, rand_below};
use crate::text::{self, Strings, TextRun};

/// The music channel as the player uses it (`Game.exe` 0x2ED16E0 + channel * 0x98, channel
/// `[0xDDE0EC]`).
pub trait MusicChannel {
    /// Plays track `id` of `bgm.mpk`, `looped` or once (fields 0x00, 0x04, 0x08, 0x0C, 0x3C),
    /// replacing what plays after the channel's default 16-frame fade. With `after_fade`,
    /// what plays fades out over 64 frames first (fields 0x50 and 0x54, the volume shifted
    /// left by 10): with sg0-audio, `stop(channel, Fade::Frames(64))` then `play`.
    fn play(&mut self, id: u8, looped: bool, after_fade: bool);
    /// Stops the music: with `fade`, over 32 frames (fields 0x50 and 0x54, the volume
    /// shifted left by 11), else over the default 16 frames (field 0x00 set to -1 alone).
    fn stop(&mut self, fade: bool);
    fn status(&self) -> MusicStatus;
}

/// What the player reads from the channel each frame (`Game.exe` 0x42E390). sg0-audio's
/// `Controller` answers each field for its music channel: `is_pending`, `is_playing`,
/// `is_ended` and `has_looped`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MusicStatus {
    /// A request waits or the channel changes over (fields 0x0C and 0x20): the player waits.
    pub busy: bool,
    /// A sound plays (field 0x38 is 1).
    pub playing: bool,
    /// The sound played once reached its end (field 0x3C).
    pub ended: bool,
    /// A looping sound went back to its start (0x487A30).
    pub looped: bool,
}

/// The tracks of the list (`Game.exe` 0x5C62A4), as `bgm.mpk` numbers.
const TRACKS: [u8; 34] = [
    2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50,
    52, 54, 56, 57, 59, 69, 71, 72, 70,
];
const ROWS: usize = 12;
const MAX_SCROLL: usize = TRACKS.len() - ROWS;

/// Whether track `id` counts as heard. The game first copies some bytes of the system data
/// onto others (`Game.exe` 0x42D0B0): each even track from 2 to 56 takes the byte of the
/// track before it (its intro), 59 takes 58's, and 69 is always heard. Reading through
/// that copy gives the same answers without writing the system data.
fn heard(data: &impl ExtrasData, id: u8) -> bool {
    match id {
        2..=56 if id % 2 == 0 => data.track_heard(id - 1),
        59 => data.track_heard(58),
        69 => true,
        _ => data.track_heard(id),
    }
}

/// The track picked last (`Game.exe` 0x5C62A0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// Nothing yet: opening picks the first heard track and plays it (0xFFFF).
    Never,
    /// Stopped: opening plays nothing (0xFF).
    Stopped,
    Track(usize),
}

/// How the player goes on when a track ends (`Game.exe` 0x5C6290).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    RepeatOne,
    Once,
    Loop,
    Shuffle,
}

impl Mode {
    fn next(self) -> Self {
        match self {
            Self::RepeatOne => Self::Once,
            Self::Once => Self::Loop,
            Self::Loop => Self::Shuffle,
            Self::Shuffle => Self::RepeatOne,
        }
    }

    /// Its icon's row in the sheet.
    fn icon_y(self) -> f32 {
        let n = match self {
            Self::RepeatOne => 0,
            Self::Once => 1,
            Self::Loop => 2,
            Self::Shuffle => 3,
        };
        ((n * 9 + 135) * 4) as f32
    }
}

/// The sound library's state and the player's.
#[derive(Debug)]
pub struct Music {
    /// Heard tracks, read when the screen opens (`Game.exe` 0xDE5F30).
    heard: [bool; 34],
    pick: Pick,
    /// The track requested (0x5C629C) and the one shown as playing (0x5C6294).
    playing: Option<usize>,
    shown: Option<usize>,
    /// Opening plays the pick (0xDE5F28).
    autoplay: bool,
    mode: Mode,
    cursor: usize,
    scroll: usize,
    dragging: bool,
    /// The shuffled order and the place in it (0xDE5F54, 0xDE5F24).
    order: [u8; 34],
    next_in_order: usize,
}

impl Default for Music {
    fn default() -> Self {
        Self {
            heard: [false; 34],
            pick: Pick::Never,
            playing: None,
            shown: None,
            autoplay: false,
            mode: Mode::Loop,
            cursor: 0,
            scroll: 0,
            dragging: false,
            order: [0; 34],
            next_in_order: 0,
        }
    }
}

impl Music {
    /// `Game.exe` 0x42D220: reads what was heard and plays the pick.
    pub(super) fn init(
        &mut self,
        data: &impl ExtrasData,
        channel: &mut impl MusicChannel,
        rand: &mut impl GameRand,
    ) {
        self.autoplay = matches!(self.pick, Pick::Track(_));
        for (i, &id) in TRACKS.iter().enumerate() {
            self.heard[i] = heard(data, id);
            if self.pick == Pick::Never && self.heard[i] {
                self.autoplay = true;
                self.pick = Pick::Track(i);
            }
        }
        self.mode = Mode::Loop;
        self.shown = None;
        self.playing = None;
        self.next_in_order = 0;
        self.shuffle(rand);
        self.dragging = false;
        self.resume(channel);
    }

    /// `Game.exe` 0x42E2B0: plays the pick again if it should play and does not.
    pub(super) fn resume(&mut self, channel: &mut impl MusicChannel) {
        if let Pick::Track(i) = self.pick
            && self.autoplay
            && self.heard[i]
            && self.playing != Some(i)
        {
            self.playing = Some(i);
            channel.play(TRACKS[i], false, false);
        }
    }

    /// `Game.exe` 0x42E700: a new shuffled order, 34 passes of swaps.
    fn shuffle(&mut self, rand: &mut impl GameRand) {
        for (i, slot) in self.order.iter_mut().enumerate() {
            // INVARIANT: i < 34.
            *slot = i as u8;
        }
        for _ in 0..TRACKS.len() {
            for i in 0..TRACKS.len() {
                let j = rand_below(rand, TRACKS.len() as u32) as usize;
                self.order.swap(i, j);
            }
        }
    }

    /// Plays the track at `i` unless it plays already (`Game.exe` 0x42D640).
    fn play(&mut self, i: usize, channel: &mut impl MusicChannel) {
        if self.heard[i] && self.playing != Some(i) {
            self.autoplay = true;
            self.playing = Some(i);
            self.pick = Pick::Track(i);
            channel.play(TRACKS[i], false, false);
        }
    }

    /// `Game.exe` 0x42D6B7: stops the music; opening the screen will play nothing.
    pub(super) fn stop(&mut self, channel: &mut impl MusicChannel) {
        self.autoplay = false;
        self.shown = None;
        self.playing = None;
        self.pick = Pick::Stopped;
        channel.stop(true);
    }

    /// A movie was picked: the music stops, fading, but stays picked for
    /// [`Music::resume`] (`Game.exe` 0x42CFA0).
    pub(super) fn pause(&mut self, channel: &mut impl MusicChannel) {
        self.shown = None;
        self.playing = None;
        channel.stop(true);
    }

    fn cycle_mode(&mut self, rand: &mut impl GameRand) {
        self.mode = self.mode.next();
        if self.mode == Mode::Shuffle {
            self.next_in_order = 0;
            self.shuffle(rand);
        }
    }

    /// The cursor up a row, scrolling while it is near the top.
    fn cursor_up(&mut self) {
        if self.cursor < 2 && self.scroll != 0 {
            self.scroll -= 1;
        } else if self.cursor != 0 {
            self.cursor -= 1;
        }
    }

    /// The player's buttons (`Game.exe` 0x42E040): stop or play, previous, next, mode.
    /// Returns whether a tap used them, and the button under the pointer.
    pub(super) fn buttons(
        &mut self,
        channel: &mut impl MusicChannel,
        rand: &mut impl GameRand,
        input: &MenuInput,
        hits: &[HitRect],
    ) -> (bool, Option<usize>) {
        // INVARIANT: four buttons.
        let hover = (0..4).find(|&b| input.over(hits, 1, b as u16));
        if !input.click {
            return (false, hover);
        }
        match hover {
            Some(0) if self.playing.is_some() => self.stop(channel),
            Some(0) => self.play(self.scroll + self.cursor, channel),
            Some(1) => {
                self.cursor_up();
                if self.playing.is_some() {
                    self.play(self.scroll + self.cursor, channel);
                }
            }
            Some(2) => {
                if self.cursor < 10 {
                    self.cursor += 1;
                } else if self.scroll < MAX_SCROLL {
                    self.scroll += 1;
                } else if self.scroll + self.cursor < 33 {
                    self.cursor += 1;
                }
                if self.playing.is_some() {
                    self.play(self.scroll + self.cursor, channel);
                }
            }
            Some(_) => self.cycle_mode(rand),
            None => return (false, hover),
        }
        (true, hover)
    }

    /// `Game.exe` 0x42D3C0.
    pub(super) fn update(
        &mut self,
        channel: &mut impl MusicChannel,
        rand: &mut impl GameRand,
        input: &MenuInput,
        hits: &[HitRect],
    ) {
        // INVARIANT: ROWS is 12.
        let row = (0..ROWS).find(|&r| input.over(hits, 3, r as u16));
        if let Some(r) = row {
            self.cursor = r;
        }
        if input.pointer_held && (self.dragging || input.over(hits, 2, 2)) {
            self.dragging = true;
            let y = input.pointer.map_or(0.0, |p| p[1]) as i32;
            self.scroll =
                (y - SCROLL_TOP).clamp(0, SCROLL_SPAN) as usize * MAX_SCROLL / SCROLL_SPAN as usize;
        } else {
            if !input.pointer_held {
                self.dragging = false;
            }
            if input.click
                && let Some(r) = row
            {
                self.cursor = r;
                let i = self.scroll + r;
                if self.playing == Some(i) {
                    self.stop(channel);
                } else {
                    self.play(i, channel);
                }
                return;
            }
        }
        if input.fast & UP != 0 {
            self.cursor_up();
        }
        if input.fast & DOWN != 0 {
            if self.cursor > 9 && self.scroll < MAX_SCROLL {
                self.scroll += 1;
            } else if self.cursor <= 9 || self.cursor + self.scroll <= 32 {
                self.cursor += 1;
            }
        }
        if input.wheel < 0 {
            if input.over(hits, 2, 0) && self.scroll < MAX_SCROLL {
                self.scroll += 1;
            }
        } else if input.wheel > 0 && input.over(hits, 2, 0) && self.scroll != 0 {
            self.scroll -= 1;
        }
        // The game moves with the fast repeat and stops there on a repeat of the same keys.
        if input.repeated & (UP | DOWN) != 0 {
            return;
        }
        if input.pressed & ACCEPT != 0 {
            self.play(self.scroll + self.cursor, channel);
        } else if input.pressed & X != 0 {
            self.stop(channel);
        } else if input.pressed & LOCK != 0 {
            self.cycle_mode(rand);
        }
    }

    /// `Game.exe` 0x42E390, every frame: goes on to the next track as the mode says, and
    /// shows what plays.
    pub(super) fn tick(&mut self, channel: &mut impl MusicChannel, rand: &mut impl GameRand) {
        let status = channel.status();
        let started = !status.ended && status.playing;
        let looped = self.shown.is_some() && !status.busy && status.looped;
        let advance = (status.ended || looped) && !status.busy;
        let mut shown = self.shown;
        match self.mode {
            Mode::RepeatOne => {
                // The game replays the track shown; with none it would read past its table.
                if status.ended
                    && let Some(s) = self.shown
                {
                    channel.play(TRACKS[s], true, false);
                }
            }
            Mode::Once | Mode::Loop if advance => {
                let wrap = self.mode == Mode::Loop;
                match self.following(wrap) {
                    Some(n) => {
                        self.playing = Some(n);
                        channel.play(TRACKS[n], false, looped);
                        self.pick = Pick::Track(n);
                    }
                    None => {
                        shown = None;
                        self.autoplay = false;
                        self.shown = None;
                        self.playing = None;
                        channel.stop(looped);
                        self.pick = Pick::Stopped;
                    }
                }
            }
            Mode::Shuffle if advance => match self.shuffled(rand) {
                Some(n) => {
                    self.playing = Some(n);
                    channel.play(TRACKS[n], false, looped);
                    self.pick = Pick::Track(n);
                }
                // The game would loop for ever: no other track was heard. It plays again.
                None => {
                    if let Some(p) = self.playing {
                        channel.play(TRACKS[p], false, looped);
                    }
                }
            },
            _ => {}
        }
        if !started {
            if !status.busy {
                self.shown = None;
            }
            return;
        }
        if !status.busy {
            if self.playing.is_none() {
                self.shown = None;
                return;
            }
            shown = self.playing;
            self.shown = self.playing;
        }
        if shown.is_none() {
            self.shown = self.playing;
        }
    }

    /// The next heard track after the one playing, wrapping or not.
    fn following(&self, wrap: bool) -> Option<usize> {
        let from = self.playing.map_or(TRACKS.len(), |p| p + 1);
        if wrap {
            // From nothing, the game starts over at the first track.
            let from = from % TRACKS.len();
            (0..TRACKS.len())
                .map(|k| (from + k) % TRACKS.len())
                .find(|&i| self.heard[i])
        } else {
            (from..TRACKS.len()).find(|&i| self.heard[i])
        }
    }

    /// The next track of the shuffled order other than the one playing, reshuffling at the
    /// end of the order (`Game.exe` 0x42E5A0).
    fn shuffled(&mut self, rand: &mut impl GameRand) -> Option<usize> {
        for _ in 0..2 * TRACKS.len() {
            if self.next_in_order == TRACKS.len() {
                self.next_in_order = 0;
                self.shuffle(rand);
            }
            let i = usize::from(self.order[self.next_in_order]);
            self.next_in_order += 1;
            if Some(i) != self.playing && self.heard[i] {
                return Some(i);
            }
        }
        None
    }

    /// `Game.exe` 0x42DC30: the player over every tab, at opacity `a`. `blink` alternates
    /// the title of what plays with the tab's title every second.
    pub(super) fn draw_player(
        &self,
        a: Alpha,
        tab: usize,
        blink: u8,
        hover: Option<usize>,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        if self.shown.is_none() {
            out.sprite(EXMENU, Rect::new(2676.0, 330.0, 84.0, 90.0), 150.0, 72.0, a);
        }
        let mode = Rect::new(2766.0, self.mode.icon_y(), 258.0, 36.0);
        out.sprite(EXMENU, mode, 528.0, 108.0, a);
        let lit = match hover {
            Some(0) => Some((Rect::new(1974.0, 330.0, 96.0, 90.0), 144.0, 72.0)),
            Some(1) => Some((Rect::new(2076.0, 330.0, 72.0, 78.0), 90.0, 76.0)),
            Some(2) => Some((Rect::new(2076.0, 330.0, 72.0, 78.0), 222.0, 76.0)),
            Some(3) => Some((Rect::new(1926.0, 426.0, 486.0, 132.0), 480.0, 60.0)),
            _ => None,
        };
        if let Some((src, x, y)) = lit {
            out.sprite(EXMENU, src, x, y, a);
        }
        match self.shown {
            Some(s) if blink <= 59 => {
                out.sprite(
                    EXMENU,
                    Rect::new(1926.0, 330.0, 42.0, 60.0),
                    1080.0,
                    78.0,
                    a,
                );
                // INVARIANT: s < 34.
                if let Some(title) = strings.table(4, s as u16 * 2 + 6) {
                    let run = TextRun {
                        font: crate::text::Font::Main,
                        x: 752,
                        y: 60,
                        max_width: 384,
                        color: GREY,
                        size: 24,
                        alpha: a,
                    };
                    text::draw(out, strings, title, run);
                }
            }
            _ => {
                let (x, w) = match tab {
                    super::ALBUM => (1926.0, 234.0),
                    super::MUSIC => (2166.0, 300.0),
                    _ => (2474.0, 288.0),
                };
                out.sprite(EXMENU, Rect::new(x, 264.0, w, 60.0), 1080.0, 78.0, a);
            }
        }
        out.hit(1, 0, Rect::new(162.0, 87.0, 60.0, 60.0));
        out.hit(1, 1, Rect::new(105.0, 96.0, 42.0, 42.0));
        out.hit(1, 2, Rect::new(236.0, 96.0, 42.0, 42.0));
        out.hit(1, 3, Rect::new(522.0, 102.0, 402.0, 48.0));
    }

    /// `Game.exe` 0x42D770: the list at opacity `a`.
    pub(super) fn draw(
        &self,
        a: Alpha,
        data: &impl ExtrasData,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        out.sprite(
            EXMENU,
            Rect::new(0.0, 2712.0, 1350.0, 42.0),
            474.0,
            180.0,
            a,
        );
        let rows = |h| Rect::new(0.0, 2766.0, 1350.0, h);
        for k in 0..6 {
            out.sprite(EXMENU, rows(120.0), 474.0, (222 + 120 * k) as f32, a);
        }
        out.sprite(EXMENU, rows(8.0), 474.0, 942.0, a);
        let bar = Rect::new(0.0, 2646.0, 1350.0, 60.0);
        out.sprite(EXMENU, bar, 474.0, (self.cursor * 60 + 222) as f32, a);
        let thumb = (self.scroll * 696 / MAX_SCROLL) as f32 + 180.0;
        out.sprite(EXMENU, THUMB_SRC, 1818.0, thumb, a);
        out.hit(2, 2, Rect::new(1818.0, thumb, 42.0, 78.0));
        if let Some(s) = self.shown
            && (self.scroll..self.scroll + ROWS).contains(&s)
        {
            let sy = if s == self.cursor + self.scroll {
                378.0
            } else {
                330.0
            };
            let y = ((s - self.scroll) * 60 + 231) as f32;
            out.sprite(EXMENU, Rect::new(2580.0, sy, 42.0, 42.0), 486.0, y, a);
        }
        for k in 0..ROWS {
            let y = (156 + 40 * k) as i32;
            let color = if k == self.cursor { WHITE } else { GREY };
            let i = self.scroll + k;
            let mut buf = [0; 20];
            text::draw_ascii(out, row_number(i + 1, &mut buf), [356, y], 24, color, a);
            let run = |x, max_width| TextRun {
                font: crate::text::Font::Main,
                x,
                y,
                max_width,
                color,
                size: 24,
                alpha: a,
            };
            // The game reads the system data here (after its copy), not what it read at
            // opening.
            if !heard(data, TRACKS[i]) {
                if let Some(s) = strings.table(4, 3) {
                    text::draw(out, strings, s, run(400, 320));
                }
                continue;
            }
            // INVARIANT: i < 34.
            let n = i as u16 * 2;
            if let Some(s) = strings.table(4, n + 6) {
                text::draw(out, strings, s, run(400, 468));
            }
            if let Some(s) = strings.table(4, n + 7) {
                text::draw(out, strings, s, run(724, 480));
            }
        }
        out.sprite(
            EXMENU,
            Rect::new(0.0, 2328.0, 1920.0, 78.0),
            0.0,
            GUIDE_Y,
            a,
        );
        out.hit(2, 0, Rect::new(474.0, 180.0, 1386.0, 768.0));
        out.hit(2, 1, Rect::new(1824.0, 180.0, 36.0, 768.0));
        for k in 0..ROWS {
            // INVARIANT: ROWS is 12.
            out.hit(
                3,
                k as u16,
                Rect::new(480.0, (222 + 60 * k) as f32, 1338.0, 60.0),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::Surface;
    use crate::script::testing::Msvc;

    struct Heard(Vec<u8>);

    impl ExtrasData for Heard {
        fn cg_seen(&self, _: u16) -> bool {
            false
        }
        fn track_heard(&self, id: u8) -> bool {
            self.0.contains(&id)
        }
        fn texture_size(&self, _: Surface) -> Option<[f32; 2]> {
            None
        }
    }

    #[derive(Default)]
    struct Channel {
        calls: Vec<(u8, bool, bool)>,
        stops: Vec<bool>,
        status: MusicStatus,
    }

    impl MusicChannel for Channel {
        fn play(&mut self, id: u8, looped: bool, after_fade: bool) {
            self.calls.push((id, looped, after_fade));
        }
        fn stop(&mut self, fade: bool) {
            self.stops.push(fade);
        }
        fn status(&self) -> MusicStatus {
            self.status
        }
    }

    fn opened(heard: &[u8]) -> (Music, Channel, Heard) {
        let data = Heard(heard.to_vec());
        let mut channel = Channel::default();
        let mut music = Music::default();
        music.init(&data, &mut channel, &mut Msvc(1));
        (music, channel, data)
    }

    #[test]
    fn even_tracks_count_as_heard_through_their_intro() {
        let data = Heard(vec![1, 58]);
        assert!(heard(&data, 2));
        assert!(heard(&data, 59));
        assert!(heard(&data, 69), "always");
        assert!(!heard(&data, 4));
    }

    #[test]
    fn opening_plays_the_first_heard_track_once() {
        let (music, channel, _) = opened(&[5]);
        assert_eq!(music.pick, Pick::Track(2));
        assert_eq!(channel.calls, [(6, false, false)]);
    }

    #[test]
    fn a_stopped_player_stays_silent_at_the_next_opening() {
        let (mut music, mut channel, data) = opened(&[5]);
        music.stop(&mut channel);
        channel.calls.clear();
        music.init(&data, &mut channel, &mut Msvc(1));
        assert!(channel.calls.is_empty());
    }

    #[test]
    fn playing_the_list_once_stops_after_the_last_heard_track() {
        let (mut music, mut channel, _) = opened(&[5]);
        music.mode = Mode::Once;
        channel.status.ended = true;
        let mut rand = Msvc(1);
        music.tick(&mut channel, &mut rand);
        assert_eq!(music.playing, Some(30), "track 69, always heard, after 6");
        music.tick(&mut channel, &mut rand);
        assert_eq!(music.playing, None);
        assert_eq!(channel.stops, [false]);
    }

    #[test]
    fn looping_the_list_wraps_to_the_first_heard_track() {
        let (mut music, mut channel, _) = opened(&[1]);
        music.playing = Some(30);
        channel.status.ended = true;
        music.tick(&mut channel, &mut Msvc(1));
        assert_eq!(music.playing, Some(0));
    }

    #[test]
    fn shuffle_replays_the_only_heard_track_where_the_game_hangs() {
        let (mut music, mut channel, _) = opened(&[]);
        music.mode = Mode::Shuffle;
        channel.status.ended = true;
        channel.calls.clear();
        music.tick(&mut channel, &mut Msvc(1));
        assert_eq!(channel.calls, [(69, false, false)]);
    }
}
