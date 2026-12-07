//! RINE, the phone's chat (`Game.exe` mode 7: update 0x472130, draw 0x46DD70; mode 8 adds the
//! replies). The messages come from the VM ([`impacto_vm::phone::PhoneState`]); their
//! heights need the font, so this side measures them as the game does when a message is
//! added (0x473560): a text's lines wrapped at 330 at size 30, a stamp's height, a gap's.
//!
//! The list is drawn into render target 6, then the part in view is copied into the screen.

use super::{PHONE_B, PhoneScreen, close_keys, sw};
use crate::draw::{Alpha, DrawCmd, DrawList, Rect, Surface};
use crate::input::{CANCEL, MenuInput};
use crate::script::ScriptVars;
use crate::text::{self, Font, StrRef, Strings, TextRun, Wrap};
use impacto_vm::pad;
use impacto_vm::phone::{Message, MessageKind, Phone, PhoneState, PhoneTables};

/// The list's scroll and its largest value.
const SW_SCROLL: usize = 6652;
const SW_SCROLL_MAX: usize = 6653;
/// The list follows new messages.
const SF_FOLLOW: usize = 2610;
/// Stamp set in the stamp sheet.
const SW_STAMPS: usize = 2017;
/// The list's view: its height (without replies) and the part above the screen it scrolls.
const VIEW: i32 = 558;
/// Where the list is drawn in render target 6.
const LIST: [f32; 2] = [734.0, 144.0];
const RINE: Surface = Surface::PHONE_RINE;
/// Messages wrap at 330 at size 30 (`Game.exe` 0x473560).
const WRAP: u32 = 330;
const SIZE: u32 = 30;

/// A message's measured layout (`Game.exe` record +0xC lines, +0x10 width, +0x14 height).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Laid {
    lines: i32,
    width: i32,
    height: i32,
}

/// `Game.exe` 0x473560's measures of message `m`.
fn lay_out(m: &Message, tables: &PhoneTables, strings: &impl Strings) -> Laid {
    match m.kind {
        MessageKind::Text => {
            let s = message_text(tables, m.content);
            let lines = text::wrapped_lines(strings, s, WRAP, SIZE) as i32;
            let width = if lines > 1 {
                WRAP as i32
            } else {
                // One line: as wide as its text, rounded up to 6.
                let w = text::text_of(strings, s).map_or(0, |t| text::phone_width(t, SIZE));
                w.div_ceil(6) as i32 * 6
            };
            Laid {
                lines,
                width,
                height: lines * 30 + 0x6C,
            }
        }
        MessageKind::Stamp => {
            let h = usize::try_from(m.content)
                .ok()
                .and_then(|c| tables.stamps.get(c))
                .map_or(0, |s| i32::from(s.h));
            Laid {
                height: h + 0x54,
                ..Laid::default()
            }
        }
        MessageKind::Gap => Laid {
            height: m.content * 6,
            ..Laid::default()
        },
        MessageKind::Unknown(_) => Laid::default(),
    }
}

/// String `text_base + n` of the phone script: a message or a reply.
fn message_text(tables: &PhoneTables, n: i32) -> StrRef {
    StrRef {
        buffer: tables.buffer,
        // The game adds them as words.
        index: tables.text_base.wrapping_add(n as u16),
    }
}

impl PhoneScreen {
    /// Measures the messages the VM added since last time, and does what the game does as
    /// each arrives: the largest scroll grows, and the list follows when flag 2610 says so.
    pub(super) fn sync_messages(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
    ) {
        let messages = &phone.state.messages;
        if messages.len() < self.laid.len() {
            // Cleared or loaded: measure again from the start.
            self.laid.clear();
        }
        if messages.len() == self.laid.len() {
            return;
        }
        for m in &messages[self.laid.len()..] {
            self.laid.push(lay_out(m, &phone.tables, strings));
        }
        let total: i32 = self.laid.iter().map(|l| l.height).sum();
        vars.set_work(SW_SCROLL_MAX, (total - VIEW).max(0));
        if vars.flag(SF_FOLLOW) {
            vars.set_work(SW_SCROLL, vars.work(SW_SCROLL_MAX));
        }
    }
}

/// `Game.exe` 0x472130: the list scrolls with the wheel (36) and the pad held (12); with
/// `own_keys`, cancel goes back home.
pub(super) fn update_view(vars: &mut impl ScriptVars, input: &mut MenuInput, own_keys: bool) {
    if own_keys {
        if close_keys(vars, input) {
            return;
        }
        if input.pressed & CANCEL != 0 || input.right_click {
            vars.set_work(sw::MODE, 1);
            return;
        }
    }
    // The game scrolls unsigned: up stops at the top, down at the largest scroll.
    let max = vars.work(SW_SCROLL_MAX) as u32;
    let choosing = matches!(vars.work(sw::CONVERSATION), 1 | 2);
    let mut scroll = vars.work(SW_SCROLL) as u32;
    if input.wheel > 0 && !choosing {
        scroll = scroll.saturating_sub(36);
    }
    if input.wheel < 0 && !choosing {
        scroll = (scroll + 36).min(max);
    }
    if input.held & pad::UP != 0 {
        scroll = scroll.saturating_sub(12);
    }
    if input.held & pad::DOWN != 0 {
        scroll = (scroll + 12).min(max);
    }
    vars.set_work(SW_SCROLL, scroll as i32);
}

/// `Game.exe` 0x46DD70: the list in its view, then the bar under it.
pub(super) fn draw(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    phone: &Phone,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let scroll = vars.work(SW_SCROLL);
    // The input box under the list: one line while no reply is under way, the view above
    // it (`Game.exe` 0x46DDB0).
    let input_lines = 1;
    let view = 0x264 - 30 * input_lines;
    out.push(DrawCmd::BeginTarget {
        target: Surface::TARGET6,
        clear: [0, 0, 0, 0],
    });
    let back = Rect::new(1476.0, 0.0, 450.0, 696.0);
    out.sprite(PHONE_B, back, LIST[0], LIST[1], a);
    let total: i32 = screen.laid.iter().map(|l| l.height).sum();
    let end = total - scroll;
    // At the end of the list, the last message stays above the replies.
    let lift = if vars.work(SW_SCROLL_MAX) == scroll && view < end + 0x18 {
        end - view + 0x18
    } else {
        0
    };
    let mut top = 0x18 - scroll - lift;
    for (m, laid) in phone.state.messages.iter().zip(&screen.laid) {
        let shown = top + 0x1E < 0x319 && laid.height + 0x1E + top >= 0;
        if shown {
            let message = Drawn { m, laid, top, a };
            match m.kind {
                MessageKind::Text => message.text(&phone.state, &phone.tables, strings, out),
                MessageKind::Stamp => {
                    message.stamp(vars, &phone.state, &phone.tables, strings, out)
                }
                MessageKind::Gap => message.gap(out),
                MessageKind::Unknown(_) => {}
            }
        }
        top += laid.height;
    }
    out.push(DrawCmd::EndTarget);
    let src = Rect::new(LIST[0], LIST[1], 450.0, view as f32);
    out.sprite(Surface::TARGET6, src, x + 1386.0, y + 114.0, a);
    draw_members(&phone.state, &phone.tables, [x, y], a, out);
    draw_input(input_lines, [x, y], a, out);
    out.sprite(
        PHONE_B,
        Rect::new(1476.0, 1464.0, 450.0, 60.0),
        x + 1386.0,
        y + 756.0,
        a,
    );
}

/// `Game.exe` 0x474650: the conversation's members along the top, dimmed until active.
fn draw_members(
    state: &PhoneState,
    tables: &PhoneTables,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let top = y + 60.0;
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 630.0, 450.0, 66.0),
        x + 1386.0,
        top,
        a,
    );
    let mut left = x + 1386.0;
    for member in state.members() {
        if let Some(&(icon, _)) = usize::try_from(member.id)
            .ok()
            .and_then(|i| tables.table6.get(i))
        {
            let src = Rect::new(0.0, f32::from(icon) * 96.0, 90.0, 90.0);
            let alpha = ((i32::from(member.active) + 1) * a) >> 1;
            out.stretched(
                RINE,
                src,
                Rect::new(left, top, 60.0, 60.0),
                0xFF_FFFF,
                alpha,
            );
        }
        left += 60.0;
    }
}

/// `Game.exe` 0x4747A0 with no reply under way: the input box `lines` tall, its icons.
fn draw_input(lines: i32, [x, y]: [f32; 2], a: Alpha, out: &mut DrawList) {
    let left = x + 1386.0;
    let height = (lines * 30 + 0x24).max(0x42);
    let top = y - height as f32 + 756.0;
    let piece = |sy: f32, h: f32| Rect::new(2556.0, sy, 450.0, h);
    out.sprite(PHONE_B, piece(1224.0, 30.0), left, top, a);
    out.sprite(
        PHONE_B,
        piece(1272.0, 30.0),
        left,
        top + (height - 30) as f32,
        a,
    );
    let mut rest = height - 0x3C;
    let mut row = top + 30.0;
    while rest != 0 {
        if rest < 0x13 {
            out.sprite(PHONE_B, piece(1254.0, rest as f32), left, row, a);
            break;
        }
        out.sprite(PHONE_B, piece(1254.0, 18.0), left, row, a);
        row += 18.0;
        rest -= 0x12;
    }
    out.sprite(
        PHONE_B,
        Rect::new(3012.0, 1218.0, 42.0, 42.0),
        x + 1389.0,
        y + 702.0,
        a,
    );
    out.sprite(
        PHONE_B,
        Rect::new(3012.0, 1278.0, 24.0, 30.0),
        x + 1806.0,
        y + 708.0,
        a,
    );
}

/// One message being drawn at `top` in the list's space (its top at 144 in the target).
struct Drawn<'a> {
    m: &'a Message,
    laid: &'a Laid,
    top: i32,
    a: Alpha,
}

impl Drawn<'_> {
    /// `Game.exe` 0x475420.
    fn text(
        &self,
        state: &PhoneState,
        tables: &PhoneTables,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        self.sender(state, tables, strings, out);
        self.bubble(out);
        let left = if self.m.mine {
            0x441 - self.laid.width
        } else {
            0x33F
        };
        let s = message_text(tables, self.m.content);
        for (d, color) in [(1, 0x80_8080), (0, 0)] {
            let run = Wrap {
                x: left * 2 / 3 + d,
                y: (self.top * 2 + 0x180) / 3 + d,
                max_width: (self.laid.width * 2 / 3) as u32,
                first_line: 0,
                end_line: 100,
                color,
                size: 20,
                alpha: self.a,
                font: Font::Phone,
            };
            text::draw_wrapped(out, strings, s, run);
        }
        self.readers(state, tables, out);
    }

    /// `Game.exe` 0x475540: a stamp of the set in `$W[2017]`, three to a row.
    fn stamp(
        &self,
        vars: &impl ScriptVars,
        state: &PhoneState,
        tables: &PhoneTables,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        self.sender(state, tables, strings, out);
        let c = self.m.content;
        let left = if self.m.mine {
            let w = usize::try_from(c)
                .ok()
                .and_then(|i| tables.stamps.get(i))
                .map_or(0, |s| i32::from(s.w));
            0x44D - w
        } else {
            0x333
        };
        let set = vars.work(SW_STAMPS);
        let sx = ((c + (set - c / 3) * 3) * 0xC6 + 0x60) as f32;
        let src = Rect::new(sx, ((c / 3) * 0xAE) as f32, 192.0, 168.0);
        out.sprite(RINE, src, left as f32, (self.top + 0xB4) as f32, self.a);
        self.readers(state, tables, out);
    }

    /// `Game.exe` 0x4751D0: a separator line in the middle of the gap.
    fn gap(&self, out: &mut DrawList) {
        let src = Rect::new(1476.0, 1428.0, 450.0, 30.0);
        let at = ((self.laid.height - 0x1E) >> 1) + self.top + 0x90;
        out.sprite(PHONE_B, src, LIST[0], at as f32, self.a);
    }

    /// `Game.exe` 0x475260: the sender's picture and name, at the right for the player.
    fn sender(
        &self,
        state: &PhoneState,
        tables: &PhoneTables,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        let who = if self.m.mine { state.me } else { self.m.sender };
        let Some(&(icon, name)) = usize::try_from(who).ok().and_then(|w| tables.table6.get(w))
        else {
            return;
        };
        let name = StrRef {
            buffer: tables.buffer,
            index: name,
        };
        let w = text::text_of(strings, name).map_or(0, |t| text::phone_width(t, SIZE)) as i32;
        let (name_x, icon_x) = if self.m.mine {
            (0x453 - w, 0x45F)
        } else {
            (0x32D, 0x2E5)
        };
        let icon_src = Rect::new(0.0, f32::from(icon) * 96.0, 90.0, 90.0);
        let dst = Rect::new(icon_x as f32, (self.top + 0x90) as f32, 60.0, 60.0);
        out.stretched(RINE, icon_src, dst, 0xFF_FFFF, self.a);
        let (nx, ny) = (name_x * 2 / 3, (self.top + 0x90) * 2 / 3);
        for (d, color) in [(-1, 0), (1, 0), (0, 0xFF_FFFF)] {
            let run = TextRun {
                x: nx + d,
                y: ny + d,
                max_width: (w * 2 / 3) as u32,
                color,
                size: 20,
                alpha: self.a,
                font: Font::Phone,
            };
            text::draw(out, strings, name, run);
        }
    }

    /// `Game.exe` 0x475650: who read it, a small picture each, dimmed until read.
    fn readers(&self, state: &PhoneState, tables: &PhoneTables, out: &mut DrawList) {
        let y = (self.top + 0x66 + self.laid.height) as f32;
        let (mut x, step) = if self.m.mine {
            (0x42F, -30)
        } else {
            (0x333, 30)
        };
        let count = usize::from(self.m.member_count).min(self.m.members.len());
        for member in &self.m.members[..count] {
            let who = if member.id == 0xFFFF {
                state.me
            } else {
                member.id
            };
            if let Some(&(icon, _)) = usize::try_from(who).ok().and_then(|w| tables.table6.get(w)) {
                let src = Rect::new(0.0, f32::from(icon) * 96.0, 90.0, 90.0);
                let a = ((i32::from(member.active) + 1) * self.a) >> 1;
                out.stretched(RINE, src, Rect::new(x as f32, y, 30.0, 30.0), 0xFF_FFFF, a);
            }
            x += step;
        }
    }

    /// `Game.exe` 0x4737B0: the speech bubble, tiled from the sheet: corners, edges in
    /// steps of 36 (42 down the player's), middle in steps of 318.
    fn bubble(&self, out: &mut DrawList) {
        let width = (self.laid.width + 0x2A).max(0x36);
        let height = (self.laid.lines * 30 + 0x24).max(0x42);
        let top = self.top + 0xAE;
        let bottom = top + height - 24;
        let rows = height - 0x42;
        let a = self.a;
        let mut put = |sx: i32, sy: i32, w: i32, h: i32, x: i32, y: i32| {
            out.sprite(
                PHONE_B,
                Rect::new(sx as f32, sy as f32, w as f32, h as f32),
                x as f32,
                y as f32,
                a,
            );
        };
        // A column of edge pieces from 42 below the top, `step` at a time.
        let column = |put: &mut dyn FnMut(i32, i32, i32, i32, i32, i32),
                      sx: i32,
                      sy: i32,
                      w: i32,
                      x: i32,
                      step: i32| {
            let mut left = rows;
            let mut y = top + 0x2A;
            while left != 0 {
                if left < 0x25 {
                    put(sx, sy, w, left, x, y);
                    break;
                }
                put(sx, sy, w, step, x, y);
                y += step;
                left -= step;
            }
        };
        if !self.m.mine {
            let right = width + 0x30F;
            put(1932, 348, 36, 42, 0x321, top);
            put(1932, 426, 36, 24, 0x321, bottom);
            put(2286, 348, 18, 42, right, top);
            put(2286, 426, 18, 24, right, bottom);
            column(&mut put, 1932, 390, 36, 0x321, 0x24);
            column(&mut put, 2286, 390, 18, right, 0x24);
            self.middle(
                &mut put,
                1968,
                [348, 390, 426],
                0x345,
                width - 0x36,
                top,
                bottom,
                rows,
            );
        } else {
            let left = 0x45F - width;
            put(1932, 246, 18, 42, left, top);
            put(1932, 324, 18, 24, left, bottom);
            put(2268, 246, 36, 42, 0x4BB, top);
            put(2268, 324, 36, 24, 0x4BB, bottom);
            column(&mut put, 1932, 288, 18, left, 0x2A);
            column(&mut put, 2268, 288, 36, 0x4BB, 0x2A);
            self.middle(
                &mut put,
                1950,
                [246, 288, 324],
                left + 0x12,
                width - 0x36,
                top,
                bottom,
                rows,
            );
        }
    }

    /// The bubble's middle, in columns 318 wide: top, rows of 36, bottom.
    #[allow(clippy::too_many_arguments)]
    fn middle(
        &self,
        put: &mut dyn FnMut(i32, i32, i32, i32, i32, i32),
        sx: i32,
        [sy_top, sy_mid, sy_bottom]: [i32; 3],
        x0: i32,
        span: i32,
        top: i32,
        bottom: i32,
        rows: i32,
    ) {
        let mut left = span;
        let mut x = x0;
        while left != 0 {
            let w = left.min(0x13E);
            put(sx, sy_top, w, 42, x, top);
            put(sx, sy_bottom, w, 24, x, bottom);
            let mut h = rows;
            let mut y = top + 0x2A;
            while h != 0 {
                if h < 0x25 {
                    put(sx, sy_mid, w, h, x, y);
                    break;
                }
                put(sx, sy_mid, w, 0x24, x, y);
                y += 0x24;
                h -= 0x24;
            }
            if left <= 0x13E {
                break;
            }
            x += 0x13E;
            left -= 0x13E;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;
    use impacto_vm::phone::Member;

    fn gap(content: i32) -> Message {
        Message {
            sender: 0,
            mine: false,
            kind: MessageKind::Gap,
            content,
            members: [Member::default(); 10],
            member_count: 0,
        }
    }

    #[test]
    fn new_messages_grow_the_scroll_and_the_list_follows_them() {
        let mut phone = Phone::default();
        let strings = Glyphs::of(&[]);
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_flag(SF_FOLLOW, true);
        phone.state.messages.extend((0..20).map(|_| gap(9)));
        screen.sync_messages(&mut vars, &phone, &strings);
        // Twenty gaps of 54 in a view of 558.
        assert_eq!(vars.work(SW_SCROLL_MAX), 20 * 54 - VIEW);
        assert_eq!(vars.work(SW_SCROLL), 20 * 54 - VIEW);
        vars.set_flag(SF_FOLLOW, false);
        vars.set_work(SW_SCROLL, 0);
        phone.state.messages.push(gap(9));
        screen.sync_messages(&mut vars, &phone, &strings);
        assert_eq!(vars.work(SW_SCROLL_MAX), 21 * 54 - VIEW);
        assert_eq!(vars.work(SW_SCROLL), 0, "stays where the player put it");
    }
}
