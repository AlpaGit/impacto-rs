//! The backlog: `MesRev`, ported from `Game.exe` (handler 0x47CED0; open 0x464A60, update
//! 0x464FC0, jump target 0x464A30, draw 0x451FE0 with its text 0x464B90).
//!
//! The lines already read stay laid out as the message window drew them (up to 400 lines,
//! glyphs in a shared pool of 50,000); the backlog stacks them with a gap in a 506 pixel
//! tall view that fades at its edges, newest at the bottom. Up and down move the selection
//! (the list scrolls when it reaches an edge and the key is held), left and right turn a
//! page, the wheel scrolls 32 pixels (down at the end closes the backlog), the scroll bar
//! drags. Accept replays the selected line's voice if its character's voice is on.
//!
//! The script opens it with `MesRev(0)`, fades it in with `$W[2149]` (0 to 256, +16 a
//! frame), calls `MesRev(1)` until the player cancels, and `MesRev(2)` after. No sound from
//! here: the game's calls go to an empty function (0x489C20).

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::emblem::{Emblem, Which};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, MenuInput, RIGHT, UP};
use crate::options::Config;
use crate::script::ScriptVars;
use crate::text;

/// Lines the backlog keeps (`Game.exe` 0x464AC3: a ring of 400).
pub const MAX_ENTRIES: usize = 400;
/// Height of the view.
const VIEW: i32 = 0x1FA;
const SCALE: f32 = 1.5;
/// Character of a voice to voice setting (`$W[2068 + character]`, `Game.exe` 0x4651C8).
const SW_VOICECHARACTER: usize = 2068;

/// One glyph of a line, laid out by the message window (`Game.exe` pools 0x17BFC10 code,
/// 0x17D82B0 position, 0x1808FF8 sizes, 0x1839D40 colour), in the 1280x720 space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklogGlyph {
    Glyph {
        code: u16,
        x: i16,
        y: i16,
        /// Source width and height in the font cell, and drawn width and height.
        src: [u8; 2],
        size: [u8; 2],
        /// Index in the text colour table.
        color: u8,
    },
    /// The speaker's name starts (1) or ends (2): the voice icon goes at its first glyph.
    Marker(u16),
}

/// A line's voice: what to play again, and whose voice setting applies (`None` for narrator
/// extra voices, which follow master `voice_volume` and ignore per-character mute switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineVoice {
    pub voice: u32,
    pub character: Option<u32>,
}

/// The lines read so far, oldest first. The dialogue system implements it.
pub trait BacklogData {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Height of line `i` in the layout space (`Game.exe` 0x18B4060).
    fn height(&self, i: usize) -> i32;
    fn glyph_count(&self, i: usize) -> usize;
    fn glyph(&self, i: usize, g: usize) -> BacklogGlyph;
    /// `Game.exe` 0x18E4DA0, `None` for -1.
    fn voice(&self, i: usize) -> Option<LineVoice>;
    /// Where to jump back to replay from line `i` (`Game.exe` 0x1946A00).
    fn jump(&self, i: usize) -> u32;
    /// Space between two lines (`Game.exe` 0x17712B2, set by the message format).
    fn gap(&self) -> i32;
}

/// The backlog's state: where each line sits, the scroll and the selection.
pub struct Backlog {
    len: usize,
    /// Top of each line in the list, and its height (`Game.exe` 0x19785E8, 0x1977FA8).
    top: [i32; MAX_ENTRIES],
    height: [i32; MAX_ENTRIES],
    /// Where each line's voice icon goes, measured while drawing (0x1978C28, 0x1979268).
    icon: [Option<[i32; 2]>; MAX_ENTRIES],
    total: i32,
    scroll: i32,
    selected: usize,
    first: usize,
    last: usize,
    /// Frames of held scrolling before the selection follows (0x197795C).
    held_scroll: u32,
    dragging: bool,
    emblem: Emblem,
}

impl Default for Backlog {
    fn default() -> Self {
        Self {
            len: 0,
            top: [0; MAX_ENTRIES],
            height: [0; MAX_ENTRIES],
            icon: [None; MAX_ENTRIES],
            total: 0,
            scroll: 0,
            selected: 0,
            first: 0,
            last: 0,
            held_scroll: 0,
            dragging: false,
            emblem: Emblem::default(),
        }
    }
}

impl std::fmt::Debug for Backlog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backlog")
            .field("len", &self.len)
            .field("scroll", &self.scroll)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl Backlog {
    /// `MesRev(0)` (`Game.exe` 0x464A60): lays the lines out and shows the newest.
    pub fn open(&mut self, lines: &impl BacklogData) {
        self.held_scroll = 0;
        self.selected = 0;
        self.scroll = 0;
        self.len = lines.len().min(MAX_ENTRIES);
        let mut y = 0;
        for i in 0..self.len {
            self.top[i] = y;
            self.height[i] = lines.height(i);
            y += lines.gap() + self.height[i];
        }
        self.total = y;
        if self.len == 0 {
            return;
        }
        self.scroll = (y - VIEW).max(0);
        self.clamp();
        self.selected = self.last;
    }

    /// `MesRev(3)` (`Game.exe` 0x464A30): where the selected line starts, 0xFFFF when empty.
    pub fn jump_target(&self, lines: &impl BacklogData) -> u32 {
        if self.len == 0 {
            0xFFFF
        } else {
            lines.jump(self.selected)
        }
    }

    /// `Game.exe` 0x465440: the first line from the scroll and the last fully shown.
    fn clamp(&mut self) {
        self.scroll = self.scroll.max(0);
        if self.len == 0 {
            (self.first, self.selected, self.last) = (0, 0, 0);
            return;
        }
        let mut i = 0;
        while i < self.len && self.top[i] < self.scroll {
            i += 1;
        }
        self.first = i;
        while i < self.len && self.height[i] + self.top[i] <= self.scroll + VIEW {
            i += 1;
        }
        self.last = i.saturating_sub(1);
    }

    /// After scrolling with the wheel or a held key: the selection follows after 4 frames.
    fn follow(&mut self, to: usize) {
        if self.held_scroll < 4 {
            self.held_scroll += 1;
        } else {
            self.selected = to;
        }
    }

    /// `MesRev(1)` (`Game.exe` 0x464FC0). Returns the voice to play again, if any. Cancel
    /// (and the wheel past the end) sets the cancel button for the script.
    pub fn update(
        &mut self,
        vars: &impl ScriptVars,
        config: &Config,
        input: &mut MenuInput,
        hits: &[HitRect],
        lines: &impl BacklogData,
    ) -> Option<LineVoice> {
        input.tap_footer_back(hits);
        if self.len == 0 {
            return None;
        }
        if input.pointer_held {
            if !self.dragging && input.over(hits, 2, 0) {
                self.dragging = true;
            }
            if self.dragging {
                if let Some([_, y]) = input.pointer {
                    // `Game.exe` 0x452460: 804 pixels of track from y 114.
                    let t = (y as i32 - 0x72).clamp(0, 0x324);
                    self.scroll = (self.total - VIEW) * t / 0x324;
                }
                self.clamp();
                self.hover(input, hits);
                return None;
            }
        } else {
            self.dragging = false;
        }
        if input.right_click {
            input.pressed |= CANCEL;
            return None;
        }
        if !input.click {
            if input.wheel > 0 {
                self.scroll = (self.scroll - 0x20).max(0);
                self.clamp();
                self.follow(self.first);
                self.hover(input, hits);
                return None;
            }
            if input.wheel < 0 {
                let end = self.total - VIEW;
                if self.scroll == end {
                    input.pressed |= CANCEL;
                    return None;
                }
                self.scroll = (self.scroll + 0x20).min(end);
                self.clamp();
                self.follow(self.last);
                self.hover(input, hits);
                return None;
            }
            self.hover(input, hits);
        } else if let Some(i) = (0..self.len).find(|&i| over(input, hits, i)) {
            self.selected = i;
            return self.replay(vars, config, lines);
        }
        if input.pressed & CANCEL != 0 {
            return None;
        }
        if input.pressed & ACCEPT != 0 {
            return self.replay(vars, config, lines);
        }
        if self.first < self.selected {
            if input.repeated & UP != 0 {
                self.selected -= 1;
                self.held_scroll = 0;
            }
        } else if input.held & UP != 0 {
            self.scroll = if self.scroll < 9 { 0 } else { self.scroll - 8 };
            self.clamp();
            self.follow(self.first);
        }
        if self.selected < self.last {
            if input.repeated & DOWN != 0 {
                self.selected += 1;
                self.held_scroll = 0;
            }
        } else if input.held & DOWN != 0 {
            self.scroll = if self.scroll < self.total - 0x202 {
                self.scroll + 8
            } else {
                self.total - VIEW
            };
            self.clamp();
            self.follow(self.last);
        }
        if input.repeated & LEFT != 0 {
            self.scroll = if self.scroll < 0x1FF {
                0
            } else {
                self.scroll - 0x1FE
            };
            self.clamp();
            self.selected = self.first;
        }
        if input.repeated & RIGHT != 0 {
            self.scroll = if self.scroll < self.total - 0x3F8 {
                self.scroll + 0x1FE
            } else {
                self.total - VIEW
            };
            self.clamp();
            self.selected = self.last;
        }
        self.hover(input, hits);
        None
    }

    /// The line under the pointer is selected (`Game.exe` 0x46539D).
    fn hover(&mut self, input: &MenuInput, hits: &[HitRect]) {
        for i in 0..self.len {
            if over(input, hits, i) {
                self.selected = i;
            }
        }
    }

    /// `Game.exe` 0x465194: the selected line's voice, if it has one and its character's
    /// voice is on (narrator extra voices with `character: None` are always enabled).
    fn replay(
        &self,
        vars: &impl ScriptVars,
        config: &Config,
        lines: &impl BacklogData,
    ) -> Option<LineVoice> {
        let voice = lines.voice(self.selected)?;
        let Some(character) = voice.character else {
            return Some(voice);
        };
        let setting = usize::try_from(vars.work(SW_VOICECHARACTER + character as usize)).ok()?;
        (config.voice_on.get(setting) == Some(&1)).then_some(voice)
    }

    /// `Game.exe` 0x451FE0: draws the backlog at `$W[2149]` and registers its hit
    /// rectangles.
    pub fn draw(&mut self, vars: &impl ScriptVars, lines: &impl BacklogData, out: &mut DrawList) {
        let alpha = vars.work(crate::script::SW_LAYERALPHA);
        let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        out.sprite(Surface::SYSM_SAVEMENU, full, 0.0, 0.0, alpha);
        crate::input::footer_back(out, 1666.0);
        out.push(DrawCmd::Masked {
            surface: Surface::BACKLOG,
            src: full,
            mask: Surface::BACKLOG,
            mask_at: [0.0, 1086.0],
            dst: [0.0, 0.0],
            color: 0xFF_FFFF,
            level: alpha + 16,
            range: 16,
            blend: Blend::Alpha,
        });
        self.draw_text(lines, alpha, out);
        for i in 0..self.len {
            let y = self.top[i] - self.scroll;
            let h = self.height[i];
            if h + y + 0x5C > 0x2E && y + 0x5C < 0x286 {
                let top = ((y + 0x4A) as f32 * SCALE) as i32 as f32;
                let tall = ((h + 0x12) as f32 * SCALE) as i32 as f32;
                if self.selected == i {
                    let bar = Rect::new(0.0, 2176.0, 1920.0, 1.0);
                    let dst = Rect::new(0.0, top, 1920.0, tall);
                    out.stretched(Surface::BACKLOG, bar, dst, 0xFF_FFFF, alpha);
                }
                let rect = Rect::new(
                    294.0,
                    (y + 0x4A) as f32 * SCALE,
                    1466.0,
                    (h + 0x12) as f32 * SCALE,
                );
                // INVARIANT: i < 400.
                out.hit(3, i as u16, rect);
            }
            let y = y + 0x5E;
            if h + y > 0x2E && y < 0x286 && lines.voice(i).is_some() {
                if let Some([ix, iy]) = self.icon[i] {
                    let x = ix as f32 * SCALE - 5.0 - 66.0;
                    let y = iy as f32 * SCALE - 5.0 + 3.5;
                    out.push(DrawCmd::Faded {
                        surface: Surface::BACKLOG,
                        src: Rect::new(1926.0, 114.0, 66.0, 54.0),
                        dst: Rect::new(x, y, 66.0, 54.0),
                        mask: Surface::BACKLOG,
                        mask_src: Rect::new(1926.0, y + 1086.0, 12.0, 54.0),
                        color: 0xFF_FFFF,
                        alpha,
                    });
                }
            }
        }
        let thumb = if self.scroll == 0 {
            0
        } else {
            (self.scroll as f32 / (self.total - VIEW) as f32 * 804.0) as i32
        };
        let bar = Rect::new(1926.0, 0.0, 42.0, 108.0);
        out.sprite(Surface::BACKLOG, bar, 1776.0, thumb as f32 + 60.0, alpha);
        out.hit(2, 0, Rect::new(1776.0, (thumb + 0x42) as f32, 42.0, 96.0));
        self.emblem.draw(out, Which::Backlog, alpha);
    }

    /// `Game.exe` 0x464B90: the glyphs of the lines in view, 240 right and 84 down in the
    /// layout space, faded by the strip at x 1932 of `backlog`; notes where each line's
    /// name starts for its voice icon.
    fn draw_text(&mut self, lines: &impl BacklogData, alpha: Alpha, out: &mut DrawList) {
        let (x0, y0, view_top, view_h) = (0xF0, 0x54, 0x2E, 600);
        for i in 0..self.len {
            self.icon[i] = None;
            let y = self.top[i] - self.scroll + y0;
            if !(view_top < self.height[i] + y && y < view_h + view_top) {
                continue;
            }
            let mut in_name = false;
            let mut first_glyph: Option<[i32; 2]> = None;
            for g in 0..lines.glyph_count(i) {
                match lines.glyph(i, g) {
                    BacklogGlyph::Marker(1) => in_name = true,
                    BacklogGlyph::Marker(2) => in_name = false,
                    BacklogGlyph::Marker(_) => {}
                    BacklogGlyph::Glyph {
                        code,
                        x,
                        y: gy,
                        src,
                        size,
                        color,
                    } => {
                        let (gx, gy) = (i32::from(x) + x0, i32::from(gy) + y);
                        if first_glyph.is_none() {
                            first_glyph = Some([gx, gy]);
                        }
                        if in_name && self.icon[i].is_none() {
                            self.icon[i] = Some([gx, gy]);
                        }
                        let (col, row) = (u32::from(code & 63), u32::from(code >> 6));
                        let mut cell = Rect::new(
                            (col * 32) as f32 * SCALE,
                            (row << 5) as f32 * SCALE,
                            f32::from(src[0]) * SCALE,
                            f32::from(src[1]) * SCALE,
                        );
                        let mut surface = Surface::FONT_A;
                        if cell.y > 4080.0 {
                            cell.y -= 4080.0;
                            surface = Surface::FONT_B;
                        }
                        let dst = Rect::new(
                            gx as f32 * SCALE,
                            gy as f32 * SCALE,
                            f32::from(size[0]) * SCALE,
                            f32::from(size[1]) * SCALE,
                        );
                        out.push(DrawCmd::Faded {
                            surface,
                            src: cell,
                            dst,
                            mask: Surface::BACKLOG,
                            mask_src: Rect::new(1932.0, dst.y + 1086.0, 12.0, dst.h),
                            color: text::color(color),
                            alpha,
                        });
                    }
                }
            }
            if self.icon[i].is_none() && lines.voice(i).is_some() {
                self.icon[i] = first_glyph;
            }
        }
    }

    /// The backlog only changes on input.
    pub fn is_animating(&self) -> bool {
        false
    }
}

fn over(input: &MenuInput, hits: &[HitRect], i: usize) -> bool {
    // INVARIANT: i < 400.
    input.over(hits, 3, i as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    /// Lines of 2 rows (60 high) with one glyph each; every third has a voice.
    struct Lines(usize);

    impl BacklogData for Lines {
        fn len(&self) -> usize {
            self.0
        }
        fn height(&self, _: usize) -> i32 {
            60
        }
        fn glyph_count(&self, _: usize) -> usize {
            3
        }
        fn glyph(&self, _: usize, g: usize) -> BacklogGlyph {
            match g {
                0 => BacklogGlyph::Marker(1),
                1 => BacklogGlyph::Glyph {
                    code: 0x80,
                    x: 10,
                    y: 0,
                    src: [20, 30],
                    size: [20, 30],
                    color: 0,
                },
                _ => BacklogGlyph::Marker(2),
            }
        }
        fn voice(&self, i: usize) -> Option<LineVoice> {
            (i % 3 == 0).then_some(LineVoice {
                voice: 1000 + i as u32,
                character: Some(1),
            })
        }
        fn jump(&self, i: usize) -> u32 {
            i as u32 * 10
        }
        fn gap(&self) -> i32 {
            12
        }
    }

    fn update(b: &mut Backlog, lines: &Lines, input: MenuInput) -> (Option<LineVoice>, MenuInput) {
        let mut input = input;
        let mut vars = Vars::new();
        vars.set_work(SW_VOICECHARACTER + 1, 4);
        let voice = b.update(&vars, &Config::default(), &mut input, &[], lines);
        (voice, input)
    }

    #[test]
    fn a_finger_replays_a_line_and_leaves_by_the_footer() {
        let lines = Lines(20);
        let mut b = Backlog::default();
        b.open(&lines);
        let mut vars = Vars::new();
        vars.set_work(SW_VOICECHARACTER + 1, 4);
        vars.set_work(crate::script::SW_LAYERALPHA, 256);
        let mut list = DrawList::with_capacity(512);
        b.draw(&vars, &lines, &mut list);
        let voiced = list
            .hits()
            .iter()
            .find(|h| h.layer == 3 && h.index % 3 == 0)
            .map(|h| h.index)
            .expect("a voiced line in view");
        let mut tap = crate::input::tap_on(list.hits(), 3, voiced);
        let voice = b.update(&vars, &Config::default(), &mut tap, list.hits(), &lines);
        assert_eq!(voice.map(|v| v.voice), Some(1000 + u32::from(voiced)));
        let footer = (crate::input::LAYER_FOOTER, crate::input::FOOTER_BACK);
        let mut back = crate::input::tap_on(list.hits(), footer.0, footer.1);
        b.update(&vars, &Config::default(), &mut back, list.hits(), &lines);
        assert_ne!(back.pressed & CANCEL, 0);
    }

    #[test]
    fn opens_on_the_newest_line_scrolled_to_the_end() {
        let lines = Lines(20);
        let mut b = Backlog::default();
        b.open(&lines);
        assert_eq!(b.total, 20 * 72);
        assert_eq!(b.scroll, 20 * 72 - VIEW);
        assert_eq!(b.selected, 19);
        assert_eq!(b.jump_target(&lines), 190);
    }

    #[test]
    fn the_selection_climbs_then_the_list_scrolls_while_held() {
        let lines = Lines(20);
        let mut b = Backlog::default();
        b.open(&lines);
        let up = MenuInput {
            repeated: UP,
            held: UP,
            ..MenuInput::default()
        };
        let first = b.first;
        while b.selected > first {
            update(&mut b, &lines, up);
        }
        let scroll = b.scroll;
        update(&mut b, &lines, up);
        assert_eq!(b.scroll, scroll - 8);
    }

    #[test]
    fn accept_replays_a_voice_only_when_its_character_is_on() {
        let lines = Lines(20);
        let mut b = Backlog::default();
        b.open(&lines);
        b.selected = 18;
        let accept = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        let (voice, _) = update(&mut b, &lines, accept);
        assert_eq!(voice.map(|v| v.voice), Some(1018));
        b.selected = 17;
        assert_eq!(update(&mut b, &lines, accept).0, None);
    }

    #[test]
    fn the_wheel_past_the_end_closes() {
        let lines = Lines(20);
        let mut b = Backlog::default();
        b.open(&lines);
        let down = MenuInput {
            wheel: -1,
            ..MenuInput::default()
        };
        let (_, input) = update(&mut b, &lines, down);
        assert_eq!(input.pressed & CANCEL, CANCEL);
    }

    #[test]
    fn page_keys_turn_a_view_and_select_its_edge() {
        let lines = Lines(40);
        let mut b = Backlog::default();
        b.open(&lines);
        let end = b.scroll;
        let left = MenuInput {
            repeated: LEFT,
            ..MenuInput::default()
        };
        update(&mut b, &lines, left);
        assert_eq!(b.scroll, end - 0x1FE);
        assert_eq!(b.selected, b.first);
    }

    #[test]
    fn narrator_extra_voice_replays_even_when_all_character_voices_are_muted() {
        struct NarratorLine;
        impl BacklogData for NarratorLine {
            fn len(&self) -> usize {
                1
            }
            fn height(&self, _: usize) -> i32 {
                60
            }
            fn glyph_count(&self, _: usize) -> usize {
                1
            }
            fn glyph(&self, _: usize, _: usize) -> BacklogGlyph {
                BacklogGlyph::Glyph {
                    code: 0x80,
                    x: 10,
                    y: 0,
                    src: [20, 30],
                    size: [20, 30],
                    color: 0,
                }
            }
            fn voice(&self, _: usize) -> Option<LineVoice> {
                Some(LineVoice {
                    voice: 20_005,
                    character: None,
                })
            }
            fn jump(&self, _: usize) -> u32 {
                0
            }
            fn gap(&self) -> i32 {
                12
            }
        }
        let mut b = Backlog::default();
        b.open(&NarratorLine);
        let vars = Vars::new();
        let config = Config {
            voice_on: [0; crate::options::VOICES],
            ..Config::default()
        };
        let mut input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        let voice = b.update(&vars, &config, &mut input, &[], &NarratorLine);
        assert_eq!(
            voice,
            Some(LineVoice {
                voice: 20_005,
                character: None,
            })
        );
    }
}
