//! The title screen: `TitleMenuNew` and its drawing, ported from `Game.exe`.
//!
//! The script `_Startup_win.scx` runs the screen: it sets the state in `$W[2115]`
//! ([`SW_TITLEMODE`]), counts fades in `$W[2119]`, calls `TitleMenuNew(0)` ([`TitleMenu::init`])
//! once and `TitleMenuNew(1)` ([`TitleMenu::update`]) every frame, waits for flag 1241
//! ([`SF_TITLEEND`]) and acts on the item left in `$W[2139]` ([`SW_TITLECUR`]). The engine
//! draws the screen every frame from that state ([`TitleMenu::draw`]).
//!
//! Main items: New game, Continue (Quick load, Load), Extra (Ending list, CG gallery, Sound
//! gallery, Movie gallery, TIPS), Options, Help. Extra is hidden until flag 860 is set.
//!
//! Sounds: the game's cursor, accept and cancel sounds here go to an empty function
//! (`Game.exe` 0x489C20); the scripts play the ones that are heard. impacto's title menus
//! play their own sounds; SG0 does not.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, DOWN, MenuInput, START, UP};
use crate::script::{
    GameRand, SF_EXTRA, SF_MENUHIDE, SF_TITLEEND, SW_TITLECUR, SW_TITLEDISPCT, SW_TITLEMODE,
    SW_TITLEMOVIECT, ScriptVars, rand_below,
};

const MAIN_ITEMS: u32 = 5;
const CONTINUE: u32 = 1;
const EXTRA: u32 = 2;
/// The submenu's opening counter when fully open.
const OPEN: u32 = 32;
/// Frames between accepting an item and handing it to the script.
const DECIDE_FRAMES: u32 = 64;

/// Entries of each main item's submenu, with and without [`SF_EXTRA`] (`Game.exe` 0x5C95B0,
/// 0x5C8DF4).
const SUBMENU_LEN: [u32; 5] = [0, 2, 5, 0, 0];
const SUBMENU_LEN_SHORT: [u32; 5] = [0, 2, 2, 0, 0];
/// Item ids of submenu entries, added to 10 (Continue) or 20 (Extra); `Game.exe` 0x5C95D8,
/// and 0x5C95C4 for the short Extra submenu (Ending list, TIPS).
const SUBMENU_IDS: [i32; 5] = [0, 1, 2, 3, 4];
const SUBMENU_IDS_SHORT: [i32; 2] = [0, 4];

/// The whole background of `title_chip`, both portraits on black.
const BACKGROUND: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
/// "Press start" (`Game.exe` 0x45CBE0).
const PRESS_START: Rect = Rect::new(0.0, 1422.0, 480.0, 54.0);
const PRESS_START_AT: [f32; 2] = [720.0, 864.0];

/// Main items: 270x42 rows of `title_chip` from y 1087, plain at x 649, highlighted at 919;
/// on screen from y 313, 90 apart (`Game.exe` 0x45BF90). The game adds 1 to its stored
/// coordinates (0x5BA4D8).
const ITEM_SIZE: [f32; 2] = [270.0, 42.0];
const ITEM_SRC_X: f32 = 649.0;
const ITEM_SRC_X_HIGHLIGHT: f32 = 919.0;
const ITEM_SRC_Y: f32 = 1087.0;
const ITEM_Y: f32 = 313.0;
const ITEM_STEP: f32 = 90.0;

/// The submenus (`Game.exe` 0x45AC90, 0x45BA80, 0x45B470): an arrow sliding in, a bracket,
/// then 312x48 entries at x 1045, plain from `title_chip` x 13, highlighted from x 337.
const SUB_ARROW: Rect = Rect::new(649.0, 1297.0, 48.0, 48.0);
const SUB_ARROW_Y: f32 = 493.0;
const SUB_BRACKET_X: f32 = 1033.0;
const SUB_X: f32 = 1045.0;
const SUB_SRC_X: f32 = 13.0;
const SUB_SRC_X_HIGHLIGHT: f32 = 337.0;

/// One submenu layout: bracket source and top, then each entry's source y, screen y, height,
/// and hit rectangle (y, width, height).
struct Submenu {
    bracket: Rect,
    bracket_y: f32,
    entries: &'static [SubEntry],
}

struct SubEntry {
    src_y: f32,
    y: f32,
    h: f32,
    hit: Rect,
}

const fn entry(src_y: f32, y: f32, h: f32, hit: Rect) -> SubEntry {
    SubEntry { src_y, y, h, hit }
}

const fn hit(y: f32) -> Rect {
    Rect::new(SUB_X, y, 306.0, 42.0)
}

/// Continue: Quick load (row 1135 of `title_chip`) then Load (row 1087).
const CONTINUE_MENU: Submenu = Submenu {
    bracket: Rect::new(1.0, 1087.0, 12.0, 96.0),
    bracket_y: 469.0,
    entries: &[
        entry(1135.0, 471.0, 48.0, hit(471.0)),
        entry(1087.0, 515.0, 48.0, hit(515.0)),
    ],
};

/// Extra with [`SF_EXTRA`]: Ending list, CG, Sound, Movie, TIPS.
const EXTRA_MENU: Submenu = Submenu {
    bracket: Rect::new(1.0, 1183.0, 12.0, 234.0),
    bracket_y: 397.0,
    entries: &[
        entry(1183.0, 397.0, 48.0, hit(397.0)),
        entry(1231.0, 445.0, 48.0, hit(445.0)),
        entry(1279.0, 493.0, 48.0, hit(493.0)),
        entry(1327.0, 541.0, 48.0, hit(541.0)),
        entry(1375.0, 589.0, 42.0, hit(589.0)),
    ],
};

/// Extra without [`SF_EXTRA`]: Ending list and TIPS. Unreachable in SG0, whose cursor skips
/// Extra without that flag; kept as the game has it, including both hit rectangles at y 519
/// (`Game.exe` 0x45BCAD, 0x45BD7D).
const EXTRA_MENU_SHORT: Submenu = Submenu {
    bracket: Rect::new(1.0, 1087.0, 12.0, 96.0),
    bracket_y: 469.0,
    entries: &[
        entry(1183.0, 471.0, 48.0, Rect::new(SUB_X, 519.0, 312.0, 48.0)),
        entry(1375.0, 519.0, 48.0, Rect::new(SUB_X, 519.0, 312.0, 48.0)),
    ],
};

/// The menu emblem in the top left corner (`Game.exe` 0x456940, entry 6 of the table at
/// 0x5C95F0, sheet from 0x5C9710): "TITLE MENU" turning in `sysm_tips`, a ring turning the
/// other way, both revealed through a gradient mask; no icon (its rectangle is empty) and no
/// button bar.
const EMBLEM: Rect = Rect::new(1200.0, 1086.0, 600.0, 600.0);
const EMBLEM_RING: Rect = Rect::new(2472.0, 606.0, 600.0, 600.0);
/// The mask: the 600x600 square right of the ring's, at the top of `sysm_tips`.
const EMBLEM_MASK_X: f32 = 2472.0;
const EMBLEM_AT: [i32; 2] = [-212, -70];
const EMBLEM_ICON: Rect = Rect::new(1926.0, 0.0, 192.0, 198.0);

/// Flickering details over the portraits (`Game.exe` 0x45B030).
const FLICKER_A: Rect = Rect::new(1956.0, 0.0, 750.0, 300.0);
const FLICKER_A_AT: [f32; 2] = [-102.0, 450.0];
const FLICKER_B: Rect = Rect::new(1956.0, 426.0, 750.0, 300.0);
const FLICKER_B_AT: [f32; 2] = [1452.0, 408.0];
const FLICKER_C: Rect = Rect::new(2976.0, 0.0, 54.0, 486.0);
const FLICKER_C_AT: [f32; 2] = [1008.0, -342.0];
const DOT: Rect = Rect::new(1956.0, 960.0, 102.0, 36.0);
const DOT_X: [f32; 3] = [1524.0, 1608.0, 1692.0];
const DOT_Y: f32 = 234.0;

/// The native state of the title screen; the rest lives in the script's variables.
#[derive(Debug, Default)]
pub struct TitleMenu {
    /// Main item under the cursor (`Game.exe` 0x16D8D38).
    cursor: u32,
    /// Submenu entry under the cursor, per main item (0x16D8D40).
    sub: [u32; 5],
    /// Submenu opening counter, 0 closed to 32 open (0x16D8D30).
    open: u32,
    /// The submenu is opening rather than closing (0x16D8D54).
    opening: bool,
    /// Frames since an item was accepted, 0 when none (0x16D8D34).
    decided: u32,
    press_blink: u32,
    logo: Logo,
    flicker: Option<Flicker>,
    emblem: Emblem,
}

#[derive(Debug, Default)]
struct Logo {
    /// One of 60 frames of the turning ring (`Game.exe` 0x16D8D58), shown 2 frames each.
    frame: u32,
    tick: u32,
}

/// Countdowns and visibility of the flickering details (`Game.exe` 0x16D8D60 to 0x16D8D8C).
/// The game sets it up once per run, at its first draw.
#[derive(Debug)]
struct Flicker {
    timers: [u32; 4],
    shown: [bool; 3],
    /// 0 to 2: one, two or three dots.
    dots: u32,
}

#[derive(Debug, Default)]
struct Emblem {
    pulse: u32,
    angle: u16,
}

impl TitleMenu {
    /// `TitleMenuNew(0)` (`Game.exe` 0x45C230). The game also zeroes five globals that
    /// nothing reads; they are not kept here.
    pub fn init(&mut self, vars: &mut impl ScriptVars) {
        self.cursor = 0;
        self.sub = [0; 5];
        self.open = 0;
        self.opening = false;
        self.decided = 0;
        self.press_blink = 0;
        vars.set_work(SW_TITLEMODE, 0);
        vars.set_work(SW_TITLEDISPCT, 0);
    }

    /// `TitleMenuNew(1)` (`Game.exe` 0x45C2F0): reads the input, moves the cursor, opens and
    /// closes submenus, and hands the picked item to the script. `hits` are the rectangles of
    /// the last [`Self::draw`].
    pub fn update(&mut self, vars: &mut impl ScriptVars, input: &mut MenuInput, hits: &[HitRect]) {
        match vars.work(SW_TITLEMODE) {
            1 => {
                if input.pressed & START != 0 || input.click {
                    vars.set_work(SW_TITLEMODE, 2);
                    vars.set_work(SW_TITLEDISPCT, 0);
                    vars.set_work(SW_TITLEMOVIECT, 0);
                    vars.set_flag(SF_TITLEEND, true);
                } else {
                    vars.set_work(SW_TITLEMOVIECT, vars.work(SW_TITLEMOVIECT) + 1);
                }
            }
            3 => self.update_menu(vars, input, hits),
            _ => {}
        }
    }

    fn update_menu(&mut self, vars: &mut impl ScriptVars, input: &mut MenuInput, hits: &[HitRect]) {
        let extra = vars.flag(SF_EXTRA);
        if self.decided != 0 {
            self.decided += 1;
            if self.decided >= DECIDE_FRAMES {
                self.decided = 0;
                vars.set_flag(SF_TITLEEND, true);
                vars.set_work(SW_TITLECUR, self.picked(extra));
            }
            input.consume_all();
            return;
        }
        // Opening or closing: one step a frame, input ignored.
        if self.open.wrapping_sub(1) < OPEN - 1 {
            input.consume_all();
            self.open = if self.opening {
                self.open + 1
            } else {
                self.open - 1
            };
            return;
        }
        if self.open == OPEN {
            self.update_submenu(extra, input, hits);
        } else {
            self.update_main(extra, input, hits);
        }
    }

    fn update_main(&mut self, extra: bool, input: &mut MenuInput, hits: &[HitRect]) {
        let skips = |item: u32| item == EXTRA && !extra;
        if input.repeated & UP != 0 {
            self.cursor = if self.cursor == 0 {
                MAIN_ITEMS - 1
            } else {
                self.cursor - 1
            };
            if skips(self.cursor) {
                self.cursor -= 1;
            }
        } else if input.repeated & DOWN != 0 {
            self.cursor = if self.cursor < MAIN_ITEMS - 1 {
                self.cursor + 1
            } else {
                0
            };
            if skips(self.cursor) {
                self.cursor += 1;
            }
        } else if input.pressed & ACCEPT != 0 {
            self.accept_main();
        }
        if input.right_click {
            input.pressed |= CANCEL;
        }
        for item in 0..MAIN_ITEMS {
            // INVARIANT: item < 5.
            if input.over(hits, 0, item as u16) {
                self.cursor = item;
                if input.click {
                    self.accept_main();
                }
            }
        }
    }

    fn accept_main(&mut self) {
        if self.cursor == CONTINUE || self.cursor == EXTRA {
            self.opening = true;
            self.open += 1;
        } else {
            self.decided = 1;
        }
    }

    fn update_submenu(&mut self, extra: bool, input: &mut MenuInput, hits: &[HitRect]) {
        let len = if extra {
            SUBMENU_LEN[self.cursor as usize]
        } else {
            SUBMENU_LEN_SHORT[self.cursor as usize]
        };
        let sub = &mut self.sub[self.cursor as usize];
        if input.repeated & UP != 0 {
            *sub = if *sub == 0 { len - 1 } else { *sub - 1 };
        } else if input.repeated & DOWN != 0 {
            *sub += 1;
            if *sub >= len {
                *sub = 0;
            }
        } else if input.pressed & CANCEL != 0 || input.right_click {
            self.open -= 1;
            self.opening = false;
            input.pressed &= !CANCEL;
            input.repeated &= !CANCEL;
        } else if input.pressed & ACCEPT != 0 {
            self.decided = 1;
        }
        // The game tests the pointer over as many entries as the long Extra submenu has
        // (0x5C95B0), whichever submenu is open.
        for entry in 0..SUBMENU_LEN[self.cursor as usize] {
            // INVARIANT: entry < 5.
            if input.over(hits, 1, entry as u16) {
                self.sub[self.cursor as usize] = entry;
                if input.click {
                    self.decided = 1;
                }
            }
        }
    }

    /// The id handed to the script in [`SW_TITLECUR`].
    fn picked(&self, extra: bool) -> i32 {
        let sub = self.sub[self.cursor as usize] as usize;
        match self.cursor {
            CONTINUE => SUBMENU_IDS[sub] + 10,
            EXTRA if extra => SUBMENU_IDS[sub] + 20,
            EXTRA => SUBMENU_IDS_SHORT[sub] + 20,
            3 => 30,
            4 => 40,
            _ => 0,
        }
    }

    /// Draws the frame for the state in [`SW_TITLEMODE`] and advances the animations, like
    /// the game's draw (`Game.exe` 0x45C1B0): call it once per 60 Hz frame while the title
    /// is on screen. It registers the hit rectangles [`Self::update`] reads.
    pub fn draw(&mut self, vars: &impl ScriptVars, rng: &mut impl GameRand, out: &mut DrawList) {
        if vars.flag(SF_MENUHIDE) {
            return;
        }
        let count = vars.work(SW_TITLEDISPCT);
        let mode = vars.work(SW_TITLEMODE);
        let extra = vars.flag(SF_EXTRA);
        match mode {
            // 0x45C870: before the first fade.
            0 => {
                let black = if count == 0 { 256 } else { 0 };
                background(out, 256);
                self.draw_flicker(rng, out, 0, black);
                self.draw_logo(out, false, 0);
                if count == 32 {
                    self.draw_press_start(out);
                }
                out.push(DrawCmd::Fill {
                    dst: BACKGROUND,
                    color: 0,
                    alpha: black,
                });
            }
            // 0x45C920: "press start".
            1 => {
                background(out, 256);
                self.draw_flicker(rng, out, 0, 256);
                self.draw_logo(out, false, 0);
                self.draw_press_start(out);
            }
            // 0x45C990: start pressed, the prompt flashes.
            2 => {
                background(out, 256);
                self.draw_flicker(rng, out, 0, 256);
                self.draw_logo(out, false, 0);
                let phase = (count & 15) as u32;
                let alpha = if phase < 8 {
                    phase << 5
                } else {
                    256 - ((phase * 256 - 2048) >> 3)
                };
                out.sprite(
                    Surface::TITLE_CHIP,
                    PRESS_START,
                    PRESS_START_AT[0],
                    PRESS_START_AT[1],
                    alpha as Alpha,
                );
            }
            // 0x45CA70: the menu fades in over the logo.
            3 | 5 => {
                let alpha = count << 3;
                background(out, 256);
                self.draw_flicker(rng, out, alpha, alpha);
                self.draw_items(out, mode, extra, alpha);
                self.draw_logo(out, false, alpha);
                self.draw_emblem(out, alpha);
            }
            // 0x45CAF0: leaving the menu.
            4 => {
                let alpha = (32 - count) * 8;
                background(out, alpha);
                self.draw_items(out, mode, extra, alpha);
                self.draw_logo(out, true, alpha);
                self.draw_emblem(out, alpha);
            }
            // 0x45CB70: the logo fades in.
            11 => {
                background(out, 256);
                self.draw_logo(out, false, (32 - count) * 8);
            }
            _ => {}
        }
    }

    /// The title animates every frame it is shown (turning logo, flicker, emblem).
    pub fn is_animating(&self, vars: &impl ScriptVars) -> bool {
        !vars.flag(SF_MENUHIDE)
    }

    /// `Game.exe` 0x45CBE0: "press start", pulsing over 64 frames.
    fn draw_press_start(&mut self, out: &mut DrawList) {
        self.press_blink = (self.press_blink + 1) & 63;
        let v = if self.press_blink > 31 {
            64 - self.press_blink
        } else {
            self.press_blink
        };
        out.sprite(
            Surface::TITLE_CHIP,
            PRESS_START,
            PRESS_START_AT[0],
            PRESS_START_AT[1],
            (v * 8) as Alpha,
        );
    }

    /// `Game.exe` 0x45BE40: the turning ring then the logo, both at `256 - alpha` (nothing
    /// when `hidden`); the ring advances either way.
    fn draw_logo(&mut self, out: &mut DrawList, hidden: bool, alpha: Alpha) {
        let alpha = if hidden { 0 } else { 256 - alpha };
        self.logo.tick += 1;
        if self.logo.tick == 2 {
            self.logo.tick = 0;
            self.logo.frame += 1;
            if self.logo.frame == 60 {
                self.logo.frame = 0;
            }
        }
        let f = self.logo.frame;
        // INVARIANT: f < 60, so the sheet is 4, 5 or 6.
        let sheet = Surface(4 + (f / 25) as u16);
        let cell = Rect::new(
            ((f % 5) * 768) as f32,
            (((f / 5) % 5) * 768) as f32,
            768.0,
            768.0,
        );
        out.sprite(sheet, cell, 576.0, 134.0, alpha);
        let logo = Rect::new(0.0, 1536.0, 1152.0, 768.0);
        out.sprite(Surface::TITLE_LOGO3, logo, 384.0, 134.0, alpha);
    }

    /// `Game.exe` 0x45BF90: the open submenu, then the five main items sliding in from the
    /// right as `alpha` grows.
    fn draw_items(&mut self, out: &mut DrawList, mode: i32, extra: bool, alpha: Alpha) {
        if self.open != 0 {
            if self.cursor == CONTINUE {
                self.draw_submenu(out, mode, &CONTINUE_MENU, CONTINUE);
            } else if self.cursor == EXTRA {
                let menu = if extra {
                    &EXTRA_MENU
                } else {
                    &EXTRA_MENU_SHORT
                };
                self.draw_submenu(out, mode, menu, EXTRA);
            }
        }
        let step = (alpha as u32) >> 3;
        let x = (185 - step as i32) as f32 * 4.0 + 1.0;
        let mut y = ITEM_Y;
        for item in 0..MAIN_ITEMS {
            if item == EXTRA && !extra {
                continue;
            }
            let src_y = ITEM_SRC_Y + item as f32 * ITEM_SIZE[1];
            let highlighted = item == self.cursor;
            if !highlighted || self.blink_on() {
                let src_x = if highlighted {
                    ITEM_SRC_X_HIGHLIGHT
                } else {
                    ITEM_SRC_X
                };
                let src = Rect::new(src_x, src_y, ITEM_SIZE[0], ITEM_SIZE[1]);
                out.sprite(Surface::TITLE_CHIP, src, x, y, alpha);
                if self.open == 0 && step == 32 && mode == 3 {
                    // INVARIANT: item < 5.
                    let rect = Rect::new(x, y, ITEM_SIZE[0], ITEM_SIZE[1]);
                    out.hit(0, item as u16, rect);
                }
            }
            y += ITEM_STEP;
        }
        if alpha != 256 {
            let strip = Rect::new(903.0, 1.0, 112.0, 1080.0);
            out.sprite(Surface::TITLE_CHIP, strip, 903.0, 1.0, 256);
        }
    }

    /// An accepted item flashes, 8 frames on, 8 off.
    fn blink_on(&self) -> bool {
        self.decided == 0 || self.decided & 8 != 0
    }

    /// `Game.exe` 0x45AC90, 0x45B470, 0x45BA80.
    fn draw_submenu(&self, out: &mut DrawList, mode: i32, menu: &Submenu, item: u32) {
        let p = self.open;
        let t1 = (p as f32 * 0.125).min(1.0);
        let t2 = p.saturating_sub(8) as f32 / 24.0;
        let a1 = (t1 * 256.0) as Alpha;
        let a2 = (t2 * 256.0) as Alpha;
        let arrow_x = (t1 * 32.0) as i32 as f32 + 937.0 - 32.0;
        out.sprite(Surface::TITLE_CHIP, SUB_ARROW, arrow_x, SUB_ARROW_Y, a1);
        out.sprite(
            Surface::TITLE_CHIP,
            menu.bracket,
            SUB_BRACKET_X,
            menu.bracket_y,
            a2,
        );
        let current = self.sub[item as usize];
        for (index, e) in menu.entries.iter().enumerate() {
            let highlighted = current as usize == index;
            if highlighted && !self.blink_on() {
                continue;
            }
            let src_x = if highlighted {
                SUB_SRC_X_HIGHLIGHT
            } else {
                SUB_SRC_X
            };
            let src = Rect::new(src_x, e.src_y, 312.0, e.h);
            out.sprite(Surface::TITLE_CHIP, src, SUB_X, e.y, a2);
            if p == OPEN && mode == 3 {
                // INVARIANT: a submenu has at most 5 entries.
                out.hit(1, index as u16, e.hit);
            }
        }
        // The background over the entries, pulled back to the right as they appear.
        let cut = (t2 * 360.0) as i32 as f32;
        let x = cut + 1025.0;
        let w = 400.0 - cut;
        let src = Rect::new(x, 1.0, w, 1080.0);
        out.stretched(Surface::TITLE_CHIP, src, src, 0xFF_FFFF, 256);
    }

    /// `Game.exe` 0x45B030: three details of `title_chip` that blink at random over the
    /// portraits, fading out as the menu (`menu_alpha`) appears, and one to three dots.
    fn draw_flicker(
        &mut self,
        rng: &mut impl GameRand,
        out: &mut DrawList,
        menu_alpha: Alpha,
        dots_alpha: Alpha,
    ) {
        let f = self.flicker.get_or_insert_with(|| Flicker::new(rng));
        // The game toggles a sixth value here (0x16D8D84) that nothing reads.
        for (i, timer) in f.timers.iter_mut().enumerate() {
            *timer -= 1;
            if *timer == 0 {
                *timer = rand_below(rng, 30) + 10;
                match i {
                    3 => f.dots = rand_below(rng, 150) / 50,
                    _ => f.shown[i] = rand_below(rng, 100) / 50 != 0,
                }
            }
        }
        let alpha = ((256 - menu_alpha) as f32 * 0.5) as Alpha;
        let details = [
            (FLICKER_A, FLICKER_A_AT),
            (FLICKER_B, FLICKER_B_AT),
            (FLICKER_C, FLICKER_C_AT),
        ];
        for ((src, at), shown) in details.into_iter().zip(f.shown) {
            if shown {
                out.sprite(Surface::TITLE_CHIP, src, at[0], at[1], alpha);
            }
        }
        // The game draws the last dot always, the middle one from 1, the first at 2.
        let first = 2 - f.dots.min(2) as usize;
        for x in &DOT_X[first..] {
            out.sprite(Surface::TITLE_CHIP, DOT, *x, DOT_Y, dots_alpha);
        }
    }

    /// `Game.exe` 0x456940 with entry 6: the "TITLE MENU" emblem.
    fn draw_emblem(&mut self, out: &mut DrawList, alpha: Alpha) {
        let e = &mut self.emblem;
        e.pulse = (e.pulse + 1) & 63;
        let pulse = if e.pulse < 33 {
            e.pulse + 128
        } else {
            192 - e.pulse
        };
        e.angle = e.angle.wrapping_add(200);
        let [x, y] = EMBLEM_AT;
        let center = [(x + 300) as f32, (y + 300) as f32];
        let turn = |a: u16| f32::from(a) * std::f32::consts::TAU / 65536.0;
        out.push(DrawCmd::BeginTarget {
            target: Surface::TARGET6,
            clear: [0, 0, 0, 255],
        });
        for (src, angle) in [(EMBLEM, e.angle), (EMBLEM_RING, 0xFFFF - e.angle)] {
            out.push(DrawCmd::Rotated {
                surface: Surface::SYSM_TIPS,
                src,
                center,
                size: [600.0, 600.0],
                angle: turn(angle),
                color: 0xFF_FFFF,
                alpha: 256,
                blend: Blend::Alpha,
            });
        }
        out.push(DrawCmd::EndTarget);
        // Only the part on screen is composited, added to the screen (blend mode 2 set at
        // 0x456BC6): the black of the target adds nothing.
        let (top, height, mask_y) = if y < 0 { (0, y + 600, -y) } else { (y, 600, 0) };
        out.push(DrawCmd::Masked {
            surface: Surface::TARGET6,
            src: Rect::new(0.0, top as f32, (x + 600) as f32, height as f32),
            mask: Surface::SYSM_TIPS,
            mask_at: [(EMBLEM_MASK_X as i32 - x) as f32, mask_y as f32],
            dst: [0.0, top as f32],
            color: 0xFF_FFFF,
            level: ((alpha as u32 * 0x110) >> 8) as i32,
            range: 16,
            blend: Blend::Add,
        });
        let scale = (pulse * 2) as f32 / 256.0;
        out.push(DrawCmd::Rotated {
            surface: Surface::SYSM_TIPS,
            src: EMBLEM_ICON,
            center,
            size: [EMBLEM_ICON.w * scale, EMBLEM_ICON.h * scale],
            angle: 0.0,
            color: 0xFF_FFFF,
            alpha: (alpha as f32 * 0.75) as Alpha,
            blend: Blend::Alpha,
        });
    }
}

impl Flicker {
    /// The game's first draw (`Game.exe` 0x45B03F): ten draws of `rand()`, in this order.
    fn new(rng: &mut impl GameRand) -> Self {
        let mut timers = [0; 4];
        for t in &mut timers[..3] {
            *t = rand_below(rng, 30) + 10;
        }
        timers[3] = rand_below(rng, 30) + 10;
        let mut shown = [false; 3];
        for s in &mut shown {
            *s = rand_below(rng, 100) / 50 != 0;
        }
        // Two values nothing reads (0x16D8D84, 0x16D8D88), drawn for the sequence's sake.
        rand_below(rng, 100);
        rand_below(rng, 100);
        let dots = rand_below(rng, 150) / 50;
        Self {
            timers,
            shown,
            dots,
        }
    }
}

fn background(out: &mut DrawList, alpha: Alpha) {
    out.sprite(Surface::TITLE_CHIP, BACKGROUND, 0.0, 0.0, alpha);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::{Msvc, Vars};

    fn menu(extra: bool) -> (TitleMenu, Vars) {
        let mut vars = Vars::new();
        let mut title = TitleMenu::default();
        title.init(&mut vars);
        vars.set_work(SW_TITLEMODE, 3);
        vars.set_flag(SF_EXTRA, extra);
        (title, vars)
    }

    fn press(title: &mut TitleMenu, vars: &mut Vars, pressed: u32) -> MenuInput {
        let mut input = MenuInput {
            pressed,
            repeated: pressed,
            ..MenuInput::default()
        };
        title.update(vars, &mut input, &[]);
        input
    }

    /// Runs frames without input until the item is handed to the script.
    fn settle(title: &mut TitleMenu, vars: &mut Vars) {
        for _ in 0..DECIDE_FRAMES + OPEN {
            press(title, vars, 0);
        }
    }

    #[test]
    fn press_start_ends_the_prompt() {
        let (mut title, mut vars) = menu(false);
        vars.set_work(SW_TITLEMODE, 1);
        press(&mut title, &mut vars, 0);
        assert_eq!(vars.work(SW_TITLEMOVIECT), 1);
        press(&mut title, &mut vars, START);
        assert_eq!(vars.work(SW_TITLEMODE), 2);
        assert!(vars.flag(SF_TITLEEND));
    }

    #[test]
    fn cursor_wraps_and_skips_hidden_extra() {
        let (mut title, mut vars) = menu(false);
        press(&mut title, &mut vars, UP);
        assert_eq!(title.cursor, 4);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, DOWN);
        assert_eq!(title.cursor, 3, "from Continue, down skips Extra");
        press(&mut title, &mut vars, UP);
        assert_eq!(title.cursor, 1);
    }

    #[test]
    fn options_is_handed_to_the_script_after_its_flash() {
        let (mut title, mut vars) = menu(true);
        for _ in 0..3 {
            press(&mut title, &mut vars, DOWN);
        }
        let input = press(&mut title, &mut vars, ACCEPT);
        assert_eq!(
            input.pressed, ACCEPT,
            "the accept itself reaches the script"
        );
        for _ in 0..DECIDE_FRAMES - 2 {
            assert_eq!(press(&mut title, &mut vars, ACCEPT).pressed, 0);
        }
        assert!(!vars.flag(SF_TITLEEND));
        press(&mut title, &mut vars, 0);
        assert!(vars.flag(SF_TITLEEND));
        assert_eq!(vars.work(SW_TITLECUR), 30);
    }

    #[test]
    fn continue_opens_its_submenu_and_load_is_eleven() {
        let (mut title, mut vars) = menu(false);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, ACCEPT);
        for _ in 0..OPEN {
            press(&mut title, &mut vars, 0);
        }
        assert_eq!(title.open, OPEN);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, ACCEPT);
        settle(&mut title, &mut vars);
        assert_eq!(vars.work(SW_TITLECUR), 11);
    }

    #[test]
    fn cancel_closes_the_submenu_without_reaching_the_script() {
        let (mut title, mut vars) = menu(true);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, DOWN);
        press(&mut title, &mut vars, ACCEPT);
        for _ in 0..OPEN {
            press(&mut title, &mut vars, 0);
        }
        let input = press(&mut title, &mut vars, CANCEL);
        assert_eq!(input.pressed & CANCEL, 0);
        for _ in 0..OPEN {
            press(&mut title, &mut vars, 0);
        }
        assert_eq!(title.open, 0);
        assert_eq!(title.cursor, EXTRA);
    }

    #[test]
    fn tapping_an_extra_entry_picks_it() {
        let (mut title, mut vars) = menu(true);
        let mut rng = Msvc(1);
        let mut list = DrawList::with_capacity(64);
        title.cursor = EXTRA;
        title.open = OPEN;
        vars.set_work(SW_TITLEDISPCT, 32);
        title.draw(&vars, &mut rng, &mut list);
        let mut tap = MenuInput {
            pointer: Some([SUB_X + 10.0, 541.0 + 10.0]),
            click: true,
            ..MenuInput::default()
        };
        title.update(&mut vars, &mut tap, list.hits());
        settle(&mut title, &mut vars);
        assert_eq!(vars.work(SW_TITLECUR), 23, "the movie gallery");
    }

    #[test]
    fn main_items_are_only_clickable_once_shown() {
        let (mut title, vars) = menu(true);
        let mut rng = Msvc(1);
        let mut list = DrawList::with_capacity(64);
        title.draw(&vars, &mut rng, &mut list);
        assert!(list.hits().is_empty(), "still fading in");
        let mut vars = vars;
        vars.set_work(SW_TITLEDISPCT, 32);
        list.clear();
        title.draw(&vars, &mut rng, &mut list);
        let ys: Vec<f32> = list.hits().iter().map(|h| h.rect.y).collect();
        assert_eq!(ys, [313.0, 403.0, 493.0, 583.0, 673.0]);
        assert_eq!(list.hits()[0].rect.x, 613.0);
    }
}
