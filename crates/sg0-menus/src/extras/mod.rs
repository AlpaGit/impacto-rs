//! The extras, `Album`, ported from `Game.exe` (handler 0x485B00; open 0x42C530, update
//! 0x42C630, draw 0x42BF10 on layer 12).
//!
//! One screen with three tabs: the CG album ([`album`]), the sound library ([`music`]) and
//! the movie library ([`movies`]). The title's Extra menu opens it on one of them (`$W[2148]`
//! 8, 10 or 9); the shoulder buttons or a tap change tabs in a 16-frame crossfade. A music
//! player sits on top in every tab: what plays, stop, previous, next and the play mode.
//!
//! The script does the rest: it fades the screen with `$W[2147]` (0 to 32), loads the CG the
//! album asks for, plays the movie picked (`$W[2301]`) and closes on flag 1311. While a movie
//! plays, the game also draws its frames from this function (flag 1851 or `$W[6330]` 3000);
//! that is the movie player's part, not ported here.

pub mod album;
pub mod movies;
pub mod music;

use crate::draw::{Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{CANCEL, MenuInput};
use crate::script::{GameRand, SW_SCREENCT, ScriptVars};
use crate::text::Strings;
use impacto_vm::pad;

pub use music::{MusicChannel, MusicStatus};

const EXMENU: Surface = Surface::EXMENU;
/// The flag the extras set to be closed.
const SF_EXTRAS_CANCEL: usize = 1311;
/// The layer `$W[2148]` the script opens the extras with, then the extras' own.
const SW_LAYER: usize = 2148;
const LAYER_EXTRAS: i32 = 12;
/// The guide bar at the bottom of each tab.
const GUIDE_Y: f32 = 966.0;
/// The lists' scroll bar: its thumb, its track as the pointer drags it.
const THUMB_SRC: Rect = Rect::new(2628.0, 330.0, 42.0, 78.0);
const SCROLL_TOP_DRAW: f32 = 180.0;
const SCROLL_TOP: i32 = 219;
const SCROLL_SPAN: i32 = 690;
/// List text colours: the row under the cursor, the others.
const WHITE: u32 = 0xFF_FFFF;
const GREY: u32 = 0x54_5454;
const TABS: usize = 3;
const ALBUM: usize = 0;
const MUSIC: usize = 1;
const MOVIES: usize = 2;

/// What the extras read outside the screen.
pub trait ExtrasData {
    /// CG `flag` has been seen (a byte of the system data, `Game.exe` 0x2EE71A4).
    fn cg_seen(&self, flag: u16) -> bool;
    /// Track `id` of `bgm.mpk` has been heard (a byte of the system data, 0x2EE7120).
    fn track_heard(&self, id: u8) -> bool;
    /// The size of a loaded texture: the CG viewer fits the CG to the screen.
    fn texture_size(&self, surface: Surface) -> Option<[f32; 2]>;
}

/// The extras' state. The music player's choices and the lists' places last from one
/// opening to the next, as in the game.
#[derive(Debug, Default)]
pub struct ExtrasMenu {
    tab: usize,
    /// The tab fading out during a change (`Game.exe` 0xDE5FA0).
    previous: usize,
    /// Frames left of a tab change, 16 to 0 (0xDE5FAC).
    switching: u8,
    /// Tab and player button under the pointer (0x5C6288, 0x5C628C).
    hover_tab: Option<usize>,
    hover_button: Option<usize>,
    /// Frame counter of the player's title blink, 0 to 119 (0xDE8FE0).
    blink: u8,
    album: album::Album,
    music: music::Music,
    movies: movies::Movies,
}

impl ExtrasMenu {
    /// `Album(0)` (`Game.exe` 0x42C530): picks the tab from `$W[2148]`, which becomes 12,
    /// and starts the music picked last time.
    pub fn open(
        &mut self,
        vars: &mut impl ScriptVars,
        data: &impl ExtrasData,
        channel: &mut impl MusicChannel,
        rand: &mut impl GameRand,
    ) {
        self.switching = 0;
        self.tab = match vars.work(SW_LAYER) {
            8 => ALBUM,
            9 => MOVIES,
            10 => MUSIC,
            _ => self.tab,
        };
        vars.set_work(SW_LAYER, LAYER_EXTRAS);
        self.previous = self.tab;
        self.album.init(vars, data);
        self.music.init(data, channel, rand);
        self.movies.init(vars);
        self.hover_tab = None;
        self.hover_button = None;
    }

    /// `Album(3)` (`Game.exe` 0x42E2B0): after a movie, the music picked plays again.
    pub fn resume_music(&mut self, channel: &mut impl MusicChannel) {
        self.music.resume(channel);
    }

    /// `Album(1)` (`Game.exe` 0x42C630). `hits` are the rectangles of the last draw. Returns
    /// the Steam achievement a finished tab change unlocks (17 to 19, `Game.exe` 0x477B20).
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        data: &impl ExtrasData,
        channel: &mut impl MusicChannel,
        rand: &mut impl GameRand,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) -> Option<u8> {
        input.tap_footer_back(hits);
        // The game clears the hovers as it draws them.
        self.hover_tab = None;
        self.hover_button = None;
        if self.switching != 0 {
            self.switching -= 1;
            if self.switching == 0 {
                self.previous = self.tab;
                // INVARIANT: tab < 3.
                return Some(0x11 + self.tab as u8);
            }
            return None;
        }
        if !self.album.viewing() {
            // INVARIANT: TABS is 3.
            let tab = (0..TABS).find(|&t| input.over(hits, 0, t as u16));
            self.hover_tab = tab;
            if input.right_click {
                vars.set_flag(SF_EXTRAS_CANCEL, true);
                return None;
            }
            if input.click
                && let Some(t) = tab
            {
                self.tab = t;
                self.switching = 16;
                return None;
            }
            if input.repeated & (pad::L1 | pad::L2) != 0 {
                self.tab = (self.tab + TABS - 1) % TABS;
                self.switching = 16;
                return None;
            }
            if input.repeated & (pad::R1 | pad::R2) != 0 {
                self.tab = (self.tab + 1) % TABS;
                self.switching = 16;
                return None;
            }
            if input.pressed & CANCEL != 0 {
                vars.set_flag(SF_EXTRAS_CANCEL, true);
                return None;
            }
        }
        let (handled, hover) = self.music.buttons(channel, rand, input, hits);
        self.hover_button = hover;
        if !handled {
            match self.tab {
                ALBUM => self.album.update(vars, data, input, hits),
                MUSIC => self.music.update(channel, rand, input, hits),
                _ => {
                    if self.movies.update(vars, input, hits) {
                        self.music.pause(channel);
                    }
                }
            }
        }
        self.music.tick(channel, rand);
        None
    }

    /// `Game.exe` 0x42BF10, at the fade in `$W[2147]`.
    pub fn draw(
        &mut self,
        vars: &impl ScriptVars,
        data: &impl ExtrasData,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        let count = vars.work(SW_SCREENCT).max(0) as u32;
        let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        if count < 16 {
            out.push(DrawCmd::Masked {
                surface: EXMENU,
                src: full,
                mask: EXMENU,
                mask_at: [0.0, 1086.0],
                dst: [0.0, 0.0],
                color: WHITE,
                level: ((count * 0x110) >> 4) as i32,
                range: 16,
                blend: Blend::Alpha,
            });
            return;
        }
        out.sprite(EXMENU, full, 0.0, 0.0, 256);
        if !self.album.covers_grid() {
            // The tabs' footers end with "back" at different places.
            let left = if self.tab == MUSIC { 1704.0 } else { 1674.0 };
            crate::input::footer_back(out, left);
        }
        let a = (count * 16) as i32 - 256;
        self.blink = if self.blink + 1 < 120 {
            self.blink + 1
        } else {
            0
        };
        if !self.album.covers_grid() {
            out.sprite(
                Surface::EXMENU2,
                Rect::new(0.0, 0.0, 1812.0, 978.0),
                54.0,
                30.0,
                a,
            );
            for t in 0..TABS {
                let y = (240 + 60 * t) as f32;
                out.sprite(EXMENU, tab_src(1926.0, t), 60.0, y, a);
                // INVARIANT: TABS is 3.
                out.hit(0, t as u16, Rect::new(60.0, y, 414.0, 60.0));
            }
            self.music
                .draw_player(a, self.tab, self.blink, self.hover_button, strings, out);
            let b = ((16 - i32::from(self.switching)) * a) >> 4;
            out.sprite(EXMENU, tab_src(2346.0, self.tab), 60.0, tab_y(self.tab), b);
            if let Some(t) = self.hover_tab {
                out.sprite(
                    EXMENU,
                    Rect::new(1926.0, 564.0, 414.0, 60.0),
                    60.0,
                    tab_y(t),
                    b,
                );
            }
            self.draw_tab(self.tab, b, vars, data, strings, out);
            if self.switching != 0 {
                let c = (i32::from(self.switching) * a) >> 4;
                out.sprite(
                    EXMENU,
                    tab_src(2346.0, self.previous),
                    60.0,
                    tab_y(self.previous),
                    c,
                );
                self.draw_tab(self.previous, c, vars, data, strings, out);
            }
        }
        self.album.draw_viewer(vars, out);
    }

    fn draw_tab(
        &self,
        tab: usize,
        a: i32,
        vars: &impl ScriptVars,
        data: &impl ExtrasData,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        match tab {
            ALBUM => self.album.draw(a, out),
            MUSIC => self.music.draw(a, data, strings, out),
            _ => self.movies.draw(a, vars, strings, out),
        }
    }

    /// The player's title blinks and the tabs crossfade.
    pub fn is_animating(&self) -> bool {
        true
    }
}

/// Tab `t`'s row in the sheet: at x 1926 unlit, 2346 lit.
fn tab_src(x: f32, t: usize) -> Rect {
    Rect::new(x, (66 + 66 * t) as f32, 414.0, 60.0)
}

fn tab_y(t: usize) -> f32 {
    (240 + 60 * t) as f32
}

/// A list's row number, two digits with a leading zero (`Game.exe` 0x48B6B0, then the
/// space replaced).
fn row_number(n: usize, buf: &mut [u8; 20]) -> &[u8] {
    let text = crate::text::padded(n as i64, 2, buf);
    let len = text.len();
    if buf[0] == b' ' {
        buf[0] = b'0';
    }
    &buf[..len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{FOOTER_BACK, LAYER_FOOTER, tap_on};
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    struct Nothing;

    impl ExtrasData for Nothing {
        fn cg_seen(&self, _: u16) -> bool {
            false
        }
        fn track_heard(&self, _: u8) -> bool {
            true
        }
        fn texture_size(&self, _: Surface) -> Option<[f32; 2]> {
            None
        }
    }

    impl MusicChannel for Nothing {
        fn play(&mut self, _: u8, _: bool, _: bool) {}
        fn stop(&mut self, _: bool) {}
        fn status(&self) -> MusicStatus {
            MusicStatus::default()
        }
    }

    impl GameRand for Nothing {
        fn rand(&mut self) -> u32 {
            0
        }
    }

    #[test]
    fn a_finger_changes_tabs_and_leaves_by_the_footer() {
        let mut menu = ExtrasMenu::default();
        let mut vars = Vars::new();
        vars.set_work(SW_LAYER, 8);
        menu.open(&mut vars, &Nothing, &mut Nothing, &mut Nothing);
        vars.set_work(SW_SCREENCT, 32);
        let tap = |menu: &mut ExtrasMenu, vars: &mut Vars, (layer, index): (u8, u16)| {
            let mut list = DrawList::with_capacity(1024);
            menu.draw(vars, &Nothing, &Glyphs::of(&[]), &mut list);
            let mut input = tap_on(list.hits(), layer, index);
            menu.update(
                vars,
                &Nothing,
                &mut Nothing,
                &mut Nothing,
                &mut input,
                list.hits(),
            );
        };
        tap(&mut menu, &mut vars, (0, 1));
        assert_eq!(menu.tab, MUSIC);
        // The change fades over 16 frames, which take no input.
        for _ in 0..16 {
            let mut idle = MenuInput::default();
            menu.update(
                &mut vars,
                &Nothing,
                &mut Nothing,
                &mut Nothing,
                &mut idle,
                &[],
            );
        }
        tap(&mut menu, &mut vars, (LAYER_FOOTER, FOOTER_BACK));
        assert!(vars.flag(SF_EXTRAS_CANCEL));
    }
}
