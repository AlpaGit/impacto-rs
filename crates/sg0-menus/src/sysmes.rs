//! System message boxes: `SystemMes`, ported from `Game.exe` (handler 0x4824D0).
//!
//! A script builds a box in steps, one instruction each: `SystemMes(0)` starts it,
//! `SystemMes(3, string)` adds a line, `SystemMes(4, string)` a choice (two at most are
//! drawn), `SystemMes(2, n)` lays it out, `SystemMes(6)` fades it in, `SystemMes(5)` waits for
//! the player, `SystemMes(7)` fades it out. The answer is left in `$W[2128]` ([`SW_SYSSEL`]):
//! 0 for the first choice ("Yes"), 1 for the second. Opacity lives in `$W[3340]`
//! ([`SW_SYSMESALPHA`]); the engine draws the box while it is not zero ([`SysMes::draw`]).
//!
//! A box asked with the nested byte set while another is shown hides the first, runs, then
//! brings the first back ([`SysMes::run`]).
//!
//! The box is the dark panel of `data01` revealed through its mask, two pillars sliding
//! apart, the lines and choices in the system font, and a light bar under the chosen
//! choice. Choices are picked with left and right, the pointer or a tap; cancel moves the
//! cursor to the second choice without answering. No sound: the game's calls go to an
//! empty function (`Game.exe` 0x489C20); the scripts play them.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, LEFT, MenuInput, RIGHT};
use crate::script::{SF_TOTITLE, SW_SYSMESALPHA, SW_SYSSEL, ScriptVars};
use crate::text::{self, StrRef, Strings, TextRun};

/// Lines and choices a box holds (`Game.exe` 0x16D8E0C and 0x16D8E34: ten each). The game
/// writes past them without a check; more are ignored here.
const MAX_ENTRIES: usize = 10;
const LINE_SIZE: u32 = 28;
const CHOICE_SIZE: u32 = 24;
/// No choice under the cursor yet.
const NO_CURSOR: u32 = 0xFF;
/// The saved opacity when no box is saved (`Game.exe` 0x5C9730).
const NOT_SAVED: i32 = 0xFFFF;

/// The panel of `data01` and its mask, right below it (`Game.exe` 0x458200).
const PANEL: Rect = Rect::new(1950.0, 0.0, 1218.0, 444.0);
const PANEL_MASK_AT: [f32; 2] = [1950.0, 444.0];
const PANEL_AT: [f32; 2] = [348.0, 180.0];
const PILLAR_LEFT: Rect = Rect::new(1830.0, 0.0, 54.0, 378.0);
const PILLAR_RIGHT: Rect = Rect::new(1890.0, 0.0, 54.0, 378.0);
const PILLAR_Y: f32 = 210.0;
const CURSOR_BAR: Rect = Rect::new(1464.0, 0.0, 360.0, 48.0);
const CURSOR_BAR_Y: f32 = 510.0;

/// One step of `SystemMes`, decoded by the VM from the instruction's mode byte and operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysMesOp {
    /// Modes 0 and 1: a new, empty box (the game keeps the mode, but nothing reads it).
    Init,
    /// Mode 2: the layout, once every line and choice is in. Its operand is stored by the
    /// game and read nowhere.
    Layout,
    /// Mode 3.
    AddLine(StrRef),
    /// Mode 4.
    AddChoice(StrRef),
    /// Mode 5: wait for the player.
    Main,
    /// Mode 6.
    FadeIn,
    /// Mode 7.
    FadeOut,
}

impl SysMesOp {
    /// The operation of mode byte `mode` (its flag bits removed by the VM), `string` being
    /// the operand of modes 3 and 4; `None` for modes the game ignores.
    pub fn from_mode(mode: u8, string: StrRef) -> Option<Self> {
        Some(match mode {
            0 | 1 => Self::Init,
            2 => Self::Layout,
            3 => Self::AddLine(string),
            4 => Self::AddChoice(string),
            5 => Self::Main,
            6 => Self::FadeIn,
            7 => Self::FadeOut,
            _ => return None,
        })
    }
}

/// Whether the instruction is over or runs again next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Done,
    Wait,
}

/// A box's content and layout. `Clone` because a nested box saves the shown one whole, as
/// the game copies its globals (`Game.exe` 0x457DC0).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Content {
    lines: [StrRef; MAX_ENTRIES],
    line_widths: [u32; MAX_ENTRIES],
    line_count: usize,
    choices: [StrRef; MAX_ENTRIES],
    choice_widths: [u32; MAX_ENTRIES],
    choice_count: usize,
    cursor: u32,
    /// Widest line, in the 1280x720 space.
    width: u32,
    /// How far the widest choice exceeds 256: the choices move apart by as much.
    spread: u32,
}

const NO_STRING: StrRef = StrRef {
    buffer: 0,
    index: 0,
};

impl Default for Content {
    fn default() -> Self {
        Self {
            lines: [NO_STRING; MAX_ENTRIES],
            line_widths: [0; MAX_ENTRIES],
            line_count: 0,
            choices: [NO_STRING; MAX_ENTRIES],
            choice_widths: [0; MAX_ENTRIES],
            choice_count: 0,
            cursor: NO_CURSOR,
            width: 0,
            spread: 0,
        }
    }
}

/// The message box and the one a nested box hides.
#[derive(Debug)]
pub struct SysMes {
    shown: Content,
    saved: Content,
    /// Opacity of the saved box, or [`NOT_SAVED`].
    saved_alpha: i32,
    /// A box asked without the nested byte is up (`Game.exe` 0x2EE6FC0).
    outer: bool,
    /// The nested box is fading out and the saved one must come back (0x2EE6FC4).
    restoring: bool,
    /// 5: the saved box was fully shown and fades back in; 4: it is fading in (0x2EE6FC8).
    return_state: u8,
}

impl Default for SysMes {
    fn default() -> Self {
        Self {
            shown: Content::default(),
            saved: Content::default(),
            saved_alpha: NOT_SAVED,
            outer: false,
            restoring: false,
            return_state: 0,
        }
    }
}

impl SysMes {
    /// Runs one `SystemMes` instruction (`Game.exe` 0x4824D0); `second` is its second byte
    /// (1 asks for a nested box). [`Step::Wait`]: run it again next frame.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        op: SysMesOp,
        second: u8,
        vars: &mut impl ScriptVars,
        strings: &impl Strings,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) -> Step {
        let nested = second == 1;
        let op = if second == 0 {
            self.outer = true;
            op
        } else if nested && self.outer {
            // Another box is up: keep it and fade it out first.
            let alpha = self.save(vars);
            self.return_state = if alpha == 0x100 { 5 } else { 0 };
            SysMesOp::FadeOut
        } else {
            op
        };
        match op {
            SysMesOp::Init => {
                self.shown = Content::default();
                Step::Done
            }
            SysMesOp::Layout => {
                vars.set_work(SW_SYSSEL, 0xFF);
                self.layout();
                Step::Done
            }
            SysMesOp::AddLine(s) => {
                let c = &mut self.shown;
                if c.line_count < MAX_ENTRIES {
                    c.lines[c.line_count] = s;
                    c.line_widths[c.line_count] = measure(strings, s, LINE_SIZE);
                    c.line_count += 1;
                }
                Step::Done
            }
            SysMesOp::AddChoice(s) => {
                let c = &mut self.shown;
                if c.choice_count < MAX_ENTRIES {
                    c.choices[c.choice_count] = s;
                    c.choice_widths[c.choice_count] = measure(strings, s, CHOICE_SIZE);
                    c.choice_count += 1;
                }
                Step::Done
            }
            SysMesOp::Main => {
                if self.update(vars, input, hits) || vars.flag(SF_TOTITLE) {
                    Step::Done
                } else {
                    Step::Wait
                }
            }
            SysMesOp::FadeIn => {
                let alpha = vars.work(SW_SYSMESALPHA);
                if alpha > 255 {
                    return Step::Done;
                }
                vars.set_work(SW_SYSMESALPHA, (alpha + 16).min(256));
                Step::Wait
            }
            SysMesOp::FadeOut => self.fade_out(nested, vars),
        }
    }

    /// Mode 7 with the return of a saved box (`Game.exe` 0x4826A0).
    fn fade_out(&mut self, nested: bool, vars: &mut impl ScriptVars) -> Step {
        let alpha = vars.work(SW_SYSMESALPHA);
        if alpha != 0 && self.return_state != 4 {
            vars.set_work(SW_SYSMESALPHA, alpha - 16);
            return Step::Wait;
        }
        if !self.restoring {
            if !nested || !self.outer {
                return Step::Done;
            }
            self.outer = false;
            self.restoring = true;
            return Step::Wait;
        }
        if self.return_state != 4 {
            self.restore(vars);
        }
        match self.return_state {
            5 => {
                vars.set_work(SW_SYSMESALPHA, 0);
                self.return_state = 4;
            }
            4 => {}
            _ => {
                self.restoring = false;
                self.return_state = 0;
                return Step::Done;
            }
        }
        let alpha = vars.work(SW_SYSMESALPHA);
        if alpha > 255 {
            self.restoring = false;
            self.return_state = 0;
            return Step::Done;
        }
        vars.set_work(SW_SYSMESALPHA, (alpha + 16).min(256));
        Step::Wait
    }

    /// `Game.exe` 0x457DC0(1): keeps the shown box; returns its opacity.
    fn save(&mut self, vars: &impl ScriptVars) -> i32 {
        if self.saved_alpha == NOT_SAVED {
            self.saved_alpha = vars.work(SW_SYSMESALPHA);
        }
        self.saved = self.shown;
        self.saved_alpha
    }

    /// `Game.exe` 0x457DC0(0).
    fn restore(&mut self, vars: &mut impl ScriptVars) {
        vars.set_work(SW_SYSMESALPHA, self.saved_alpha);
        self.shown = self.saved;
        self.saved_alpha = NOT_SAVED;
    }

    /// `Game.exe` 0x458670: the widest line, and how far the widest choice exceeds 256.
    fn layout(&mut self) {
        let c = &mut self.shown;
        c.width = c.line_widths[..c.line_count]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);
        let widest = c.choice_widths[..c.choice_count]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);
        c.spread = widest.saturating_sub(0x100);
    }

    /// `Game.exe` 0x4587C0: true once the player answered or dismissed the box.
    fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) -> bool {
        let c = &mut self.shown;
        // INVARIANT: at most MAX_ENTRIES choices.
        let count = c.choice_count as u32;
        if count == 0 {
            if input.click {
                input.pressed |= ACCEPT;
            }
        } else {
            for choice in 0..count {
                // INVARIANT: choice < MAX_ENTRIES.
                if input.over(hits, 7, choice as u16) {
                    c.cursor = choice;
                    if input.click {
                        input.pressed |= ACCEPT;
                    }
                }
            }
            if input.repeated & LEFT != 0 {
                c.cursor = match c.cursor {
                    NO_CURSOR => 0,
                    0 => count - 1,
                    n => n - 1,
                };
            }
            if input.repeated & RIGHT != 0 {
                c.cursor = match c.cursor {
                    NO_CURSOR => count - 1,
                    n if n < count - 1 => n + 1,
                    _ => 0,
                };
            }
        }
        if input.pressed & ACCEPT != 0 {
            if count == 0 {
                return true;
            }
            if c.cursor != NO_CURSOR {
                // INVARIANT: the cursor is below MAX_ENTRIES.
                vars.set_work(SW_SYSSEL, c.cursor as i32);
                return true;
            }
            // A first accept without a choice only shows the cursor.
            c.cursor = 0;
        }
        if input.right_click {
            input.pressed |= CANCEL;
        }
        if input.pressed & CANCEL != 0 {
            if count == 0 {
                return true;
            }
            c.cursor = u32::from(count != 1);
        }
        false
    }

    /// `Game.exe` 0x458200: draws the box at the opacity in [`SW_SYSMESALPHA`]; nothing
    /// when it is 0. It registers the choices' hit rectangles.
    pub fn draw(&self, vars: &impl ScriptVars, strings: &impl Strings, out: &mut DrawList) {
        let alpha = vars.work(SW_SYSMESALPHA);
        if alpha == 0 {
            return;
        }
        let c = &self.shown;
        out.push(DrawCmd::Masked {
            surface: Surface::DATA01,
            src: PANEL,
            mask: Surface::DATA01,
            mask_at: PANEL_MASK_AT,
            dst: PANEL_AT,
            color: 0xFF_FFFF,
            level: ((alpha as u32 * 0x110) >> 8) as i32,
            range: 16,
            blend: Blend::Alpha,
        });
        let half = (alpha as u32 >> 1) as f32;
        out.sprite(Surface::DATA01, PILLAR_LEFT, 512.0 - half, PILLAR_Y, alpha);
        out.sprite(
            Surface::DATA01,
            PILLAR_RIGHT,
            half + 1348.0,
            PILLAR_Y,
            alpha,
        );
        // INVARIANT: widths are a few hundred units, far below i32::MAX.
        let spread = c.spread as i32;
        if c.choice_count != 0 && c.cursor != NO_CURSOR {
            let x = if c.cursor == 0 {
                672 - spread
            } else {
                spread + 912
            };
            out.sprite(Surface::DATA01, CURSOR_BAR, x as f32, CURSOR_BAR_Y, alpha);
        }
        let mut y = if c.choice_count == 0 { 792 } else { 720 };
        // INVARIANT: line_count <= MAX_ENTRIES.
        y = (y - c.line_count as i32 * 42) / 3 + 1;
        let x = -((c.width >> 1) as i32);
        for line in &c.lines[..c.line_count] {
            shadowed(
                out,
                strings,
                *line,
                x + 640,
                y - 1,
                c.width,
                LINE_SIZE,
                alpha,
            );
            y += 32;
        }
        if c.choice_count != 0 {
            let centers = [560 - spread, spread + 720];
            for (index, center) in centers.into_iter().enumerate() {
                let w = c.choice_widths[index];
                let x = center - (w >> 1) as i32;
                shadowed(
                    out,
                    strings,
                    c.choices[index],
                    x,
                    340,
                    c.width,
                    CHOICE_SIZE,
                    alpha,
                );
                let hit = Rect::new(x as f32 * 1.5 - 12.0, 498.0, w as f32 * 1.5 + 24.0, 66.0);
                // INVARIANT: index < 2.
                out.hit(7, index as u16, hit);
            }
        }
    }

    /// Whether the box changes by itself: never; its fades are steps of the script.
    pub fn is_animating(&self) -> bool {
        false
    }
}

/// The width of `s` at `size`, 0 if it does not exist.
fn measure(strings: &impl Strings, s: StrRef, size: u32) -> u32 {
    text::text_of(strings, s).map_or(0, |t| text::width(t, size))
}

/// A string as the box draws it: black at (-1, -1) and (+1, +1), then white.
#[allow(clippy::too_many_arguments)]
fn shadowed(
    out: &mut DrawList,
    strings: &impl Strings,
    s: StrRef,
    x: i32,
    y: i32,
    max_width: u32,
    size: u32,
    alpha: Alpha,
) {
    for (dx, dy, color) in [(-1, -1, 0), (1, 1, 0), (0, 0, 0xFF_FFFF)] {
        let run = TextRun {
            font: crate::text::Font::Main,
            x: x + dx,
            y: y + dy,
            max_width,
            color,
            size,
            alpha,
        };
        text::draw(out, strings, s, run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    fn s(index: u16) -> StrRef {
        StrRef { buffer: 0, index }
    }

    /// A "yes or no" box, faded in.
    fn question(strings: &Glyphs, vars: &mut Vars) -> SysMes {
        let mut sysmes = SysMes::default();
        let mut input = MenuInput::default();
        for op in [
            SysMesOp::Init,
            SysMesOp::AddLine(s(0)),
            SysMesOp::AddChoice(s(1)),
            SysMesOp::AddChoice(s(2)),
            SysMesOp::Layout,
        ] {
            let step = sysmes.run(op, 0, vars, strings, &mut input, &[]);
            assert_eq!(step, Step::Done);
        }
        while sysmes.run(SysMesOp::FadeIn, 0, vars, strings, &mut input, &[]) == Step::Wait {}
        sysmes
    }

    fn strings() -> Glyphs {
        Glyphs::of(&[&[0x200; 10], &[0x200; 2], &[0x200; 3]])
    }

    fn main(sysmes: &mut SysMes, vars: &mut Vars, input: MenuInput, hits: &[HitRect]) -> Step {
        let mut input = input;
        sysmes.run(SysMesOp::Main, 0, vars, &strings(), &mut input, hits)
    }

    fn keys(repeated: u32, pressed: u32) -> MenuInput {
        MenuInput {
            pressed,
            repeated,
            ..MenuInput::default()
        }
    }

    #[test]
    fn fade_in_takes_sixteen_frames_and_layout_resets_the_answer() {
        let strings = strings();
        let mut vars = Vars::new();
        question(&strings, &mut vars);
        assert_eq!(vars.work(SW_SYSMESALPHA), 256);
        assert_eq!(vars.work(SW_SYSSEL), 0xFF);
    }

    #[test]
    fn first_accept_only_shows_the_cursor_then_answers_yes() {
        let strings = strings();
        let mut vars = Vars::new();
        let mut sysmes = question(&strings, &mut vars);
        assert_eq!(
            main(&mut sysmes, &mut vars, keys(0, ACCEPT), &[]),
            Step::Wait
        );
        assert_eq!(
            main(&mut sysmes, &mut vars, keys(0, ACCEPT), &[]),
            Step::Done
        );
        assert_eq!(vars.work(SW_SYSSEL), 0);
    }

    #[test]
    fn cancel_moves_to_no_and_right_wraps() {
        let strings = strings();
        let mut vars = Vars::new();
        let mut sysmes = question(&strings, &mut vars);
        assert_eq!(
            main(&mut sysmes, &mut vars, keys(0, CANCEL), &[]),
            Step::Wait
        );
        assert_eq!(sysmes.shown.cursor, 1);
        main(&mut sysmes, &mut vars, keys(RIGHT, 0), &[]);
        assert_eq!(sysmes.shown.cursor, 0);
        main(&mut sysmes, &mut vars, keys(LEFT, 0), &[]);
        assert_eq!(
            main(&mut sysmes, &mut vars, keys(0, ACCEPT), &[]),
            Step::Done
        );
        assert_eq!(vars.work(SW_SYSSEL), 1);
    }

    #[test]
    fn tapping_a_choice_answers_it() {
        let strings = strings();
        let mut vars = Vars::new();
        let mut sysmes = question(&strings, &mut vars);
        let mut list = DrawList::with_capacity(64);
        sysmes.draw(&vars, &strings, &mut list);
        let no = list.hits()[1].rect;
        let tap = MenuInput {
            pointer: Some([no.x + 2.0, no.y + 2.0]),
            click: true,
            ..MenuInput::default()
        };
        assert_eq!(main(&mut sysmes, &mut vars, tap, list.hits()), Step::Done);
        assert_eq!(vars.work(SW_SYSSEL), 1);
    }

    #[test]
    fn choices_are_centred_on_their_side() {
        let strings = strings();
        let mut vars = Vars::new();
        let sysmes = question(&strings, &mut vars);
        let mut list = DrawList::with_capacity(64);
        sysmes.draw(&vars, &strings, &mut list);
        // "Yes" is 2 full-width glyphs at size 24: centred on 560, in the 1280 space.
        let yes = list.hits()[0].rect;
        assert_eq!(yes.x, (560.0 - 24.0) * 1.5 - 12.0);
        assert_eq!(yes.w, 48.0 * 1.5 + 24.0);
    }

    #[test]
    fn a_nested_box_hides_the_shown_one_and_brings_it_back() {
        let strings = strings();
        let mut vars = Vars::new();
        let mut outer = question(&strings, &mut vars);
        let first = outer.shown;
        let mut input = MenuInput::default();
        let mut frames = 0;
        // The nested Init first fades the outer box out.
        while outer.run(SysMesOp::Init, 1, &mut vars, &strings, &mut input, &[]) == Step::Wait {
            frames += 1;
        }
        assert_eq!(frames, 17);
        assert_eq!(vars.work(SW_SYSMESALPHA), 0);
        outer.run(
            SysMesOp::AddLine(s(2)),
            1,
            &mut vars,
            &strings,
            &mut input,
            &[],
        );
        assert_ne!(outer.shown, first);
        while outer.run(SysMesOp::FadeOut, 1, &mut vars, &strings, &mut input, &[]) == Step::Wait {}
        assert_eq!(outer.shown, first);
        assert_eq!(vars.work(SW_SYSMESALPHA), 256);
    }
}
