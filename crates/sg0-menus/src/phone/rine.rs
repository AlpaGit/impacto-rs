//! RINE, the phone's chat (`Game.exe` mode 7: update 0x472130, draw 0x46DD70; mode 8, the
//! conversation, adds the replies: 0x472010). The messages and the conversation come from
//! the VM ([`impacto_vm::phone::PhoneState`]); their heights need the font, so this side
//! measures them as the game does when a message is added (0x473560): a text's lines
//! wrapped at 330 at size 30, a stamp's height, a gap's. The VM moves the conversation on
//! through the [`PhoneRequest`]s the screen returns.
//!
//! The list is drawn into render target 6, then the part in view is copied into the screen.

use super::{LAYER_ROWS, PHONE_B, PhoneScreen, close_keys, sw};
use crate::draw::{Alpha, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, MenuInput};
use crate::script::ScriptVars;
use crate::text::{self, Font, StrRef, Strings, TextRun, Wrap};
use impacto_vm::NativeCall;
use impacto_vm::pad;
use impacto_vm::phone::{Message, MessageKind, Phone, PhoneState, PhoneTables, Typing};

/// A reply's lines typed so far and in all (`$W[6650]`, `$W[6651]`).
const SW_TYPED: usize = 6650;
const SW_TYPED_ALL: usize = 6651;
/// The list's scroll and its largest value, and the scroll to a message (`Phone(49)`).
const SW_SCROLL: usize = 6652;
const SW_SCROLL_MAX: usize = 6653;
const SW_SCROLL_TO: usize = 6654;
/// Hit layer of the reply arrows.
const LAYER_ARROWS: u8 = 0x17;
/// Steam achievement for the first reply sent (`Game.exe` 0x477B20(0x1A)).
pub const REPLY_ACHIEVEMENT: u8 = 0x1A;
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

/// What a conversation's screen asks of the VM this frame; the host calls the matching
/// `Vm` method, then [`PhoneScreen::measure_after`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneRequest {
    /// `Vm::phone_select_reply(k)`: the reply under the cursor (`Game.exe` 0x476D16).
    Select(usize),
    /// `Vm::phone_pick_reply(k)`: the player sends it (0x476BC1); the host also unlocks
    /// achievement [`REPLY_ACHIEVEMENT`].
    Pick(usize),
    /// `Vm::phone_conversation_step(accept)`, every frame once a reply is sent
    /// (`$W[6656]` 3, 99, 100).
    Step { accept: bool },
}

/// The input box under the list as `Game.exe` 0x46DDB0 sizes it each frame: a reply's lines
/// typed so far (`$W[6650]`, at most `$W[6651]`, standing in for 0x198A2E4 which the game
/// sets with it), three shown at most; or the stamps to pick.
#[derive(Debug, Clone, Copy)]
struct InputBox {
    text: Option<i32>,
    stamps: bool,
    typed: i32,
    shown: i32,
}

impl InputBox {
    fn of(vars: &impl ScriptVars, phone: &Phone) -> Self {
        let (text, stamps) = match phone.state.typing {
            Typing::Empty => (None, false),
            Typing::Text(t) => (Some(t), false),
            Typing::Stamps => (None, true),
        };
        let typed = if text.is_some() {
            // Unsigned in the game.
            (vars.work(SW_TYPED) as u32).min(vars.work(SW_TYPED_ALL) as u32) as i32
        } else {
            0
        };
        let shown = if stamps || typed == 0 {
            1
        } else {
            typed.min(3)
        };
        Self {
            text,
            stamps,
            typed,
            shown,
        }
    }

    fn height(self) -> i32 {
        if self.stamps {
            0x7E
        } else {
            (self.shown * 30 + 0x24).max(0x42)
        }
    }

    /// The list's height above the box.
    fn view(self) -> i32 {
        if self.stamps {
            0x20A
        } else {
            0x264 - 30 * self.shown
        }
    }
}

impl PhoneScreen {
    /// `NativeHost::phone_layout`: updates this side for what the script's phone instruction
    /// `call` changed, as the game does inside it: handset reset (`Phone(1)`, 0x4705D0),
    /// clearing the list (`Phone(40)`, 0x4757A0), a message (`Phone(46)`, 0x473560), the
    /// input box's lines (`Phone(48)`, 0x475000), the scroll to a message (`Phone(49)`,
    /// 0x4745E0) or the first reply's lines (`Phone(10)`, 0x4772A0).
    pub fn measure(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
        call: &NativeCall<'_>,
    ) {
        match (call.kind, call.args) {
            (1, _) => self.reset(),
            (40, _) => self.laid.clear(),
            (46, _) => self.sync_messages(vars, phone, strings),
            (48, &[text, ..]) => {
                let lines = text_lines(&phone.tables, strings, text);
                vars.set_work(SW_TYPED_ALL, lines);
            }
            (49, &[sender, kind, ..]) => scroll_to(self, vars, phone, (sender, kind)),
            (10, _) => reply_lines(vars, phone, strings),
            _ => {}
        }
    }

    /// Measures what the VM changed for `request`: the reply now typed out, or the messages
    /// added (and any reply round a step opens).
    pub fn measure_after(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
        request: PhoneRequest,
    ) {
        match request {
            PhoneRequest::Select(_) => reply_lines(vars, phone, strings),
            PhoneRequest::Pick(_) => self.sync_messages(vars, phone, strings),
            PhoneRequest::Step { .. } => {
                self.sync_messages(vars, phone, strings);
                reply_lines(vars, phone, strings);
            }
        }
    }

    /// After a load: every message measured again, and the reply offered (0x470900).
    pub fn measure_loaded(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
    ) {
        self.laid.clear();
        self.sync_messages(vars, phone, strings);
        reply_lines(vars, phone, strings);
    }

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

/// The lines of message string `text` in the input box, as 0x45D9D0 counts them.
fn text_lines(tables: &PhoneTables, strings: &impl Strings, text: i32) -> i32 {
    let s = message_text(tables, text);
    text::wrapped_lines(strings, s, WRAP, SIZE) as i32
}

/// `Game.exe` 0x4772A0: a text reply offered shows whole in the input box.
fn reply_lines(vars: &mut impl ScriptVars, phone: &Phone, strings: &impl Strings) {
    let offered = matches!(vars.work(sw::CONVERSATION), 1 | 2);
    if let (true, Typing::Text(text)) = (offered, phone.state.typing) {
        let lines = text_lines(&phone.tables, strings, text);
        vars.set_work(SW_TYPED, lines);
        vars.set_work(SW_TYPED_ALL, lines);
    }
}

/// `Game.exe` 0x4745E0: the scroll that brings the first message from `sender` of raw kind
/// `kind` (the game adds 0x10 for the player's) to the bottom of the view, or the
/// messages' end when none matches.
fn scroll_to(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    phone: &Phone,
    (sender, kind): (i32, i32),
) {
    let mut total = 0;
    for (m, laid) in phone.state.messages.iter().zip(&screen.laid) {
        total += laid.height;
        let raw = match m.kind {
            MessageKind::Text => 0,
            MessageKind::Stamp => 1,
            MessageKind::Gap => 2,
            MessageKind::Unknown(k) => k,
        } + if m.mine { 0x10 } else { 0 };
        if m.sender == sender && raw == kind {
            break;
        }
    }
    vars.set_work(SW_SCROLL_TO, if total > 0x22D { total - 0x22E } else { 0 });
}

/// `Game.exe` 0x472010, mode 8: the list scrolls; while the replies wait (`$W[6656]` 1 or
/// 2), the player points at one and sends it (0x476A00); once sent, each accept plays the
/// conversation on.
pub(super) fn update_conversation(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    phone: &Phone,
    input: &mut MenuInput,
    hits: &[HitRect],
) -> Option<PhoneRequest> {
    update_view(vars, input, false);
    screen.arrow = None;
    match vars.work(sw::CONVERSATION) {
        1 | 2 => update_replies(screen, vars, phone, input, hits),
        3 | 99 | 100 => Some(PhoneRequest::Step {
            accept: input.pressed & ACCEPT != 0 || input.click,
        }),
        _ => None,
    }
}

/// `Game.exe` 0x476A00: stamps are pointed at; a text reply turns with the arrows, left and
/// right or the wheel. Accept, a click on a stamp or a click beside the arrows sends it.
/// While `$W[6656]` is 1 the player may still leave.
fn update_replies(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    phone: &Phone,
    input: &mut MenuInput,
    hits: &[HitRect],
) -> Option<PhoneRequest> {
    let c = phone.state.conversation.as_ref()?;
    let n = c.replies().len();
    let stamps = phone.state.typing == Typing::Stamps;
    let mut chosen = usize::from(c.selected);
    // The stamps under the pointer, the last taking the cursor and the first a click.
    // INVARIANT: three replies at most.
    let over = |layer, k: usize| input.over(hits, layer, k as u16);
    let (first, last) = if stamps {
        let mut under = (0..n).filter(|&k| over(LAYER_ROWS, k));
        let first = under.next();
        (first, under.next_back().or(first))
    } else {
        (None, None)
    };
    if let Some(k) = last {
        chosen = k;
    }
    screen.arrow = if stamps {
        None
    } else {
        (0..2).find(|&k| over(LAYER_ARROWS, k))
    };
    if vars.work(sw::CONVERSATION) == 1 {
        if close_keys(vars, input) {
            return None;
        }
        if input.pressed & CANCEL != 0 || input.right_click {
            vars.set_work(sw::MODE, 1);
            return None;
        }
    }
    if n == 0 {
        return None;
    }
    let previous = |k: usize| if k == 0 { n - 1 } else { k - 1 };
    let next = |k: usize| if k < n - 1 { k + 1 } else { 0 };
    if input.pressed & ACCEPT != 0 {
        return Some(PhoneRequest::Pick(chosen));
    }
    let moved = if input.click {
        if stamps {
            return first.map(PhoneRequest::Pick);
        }
        match screen.arrow {
            Some(0) => previous(chosen),
            Some(_) => next(chosen),
            None => return Some(PhoneRequest::Pick(chosen)),
        }
    } else if input.repeated & pad::LEFT != 0 || (input.wheel > 0 && !stamps) {
        previous(chosen)
    } else if input.repeated & pad::RIGHT != 0 || (input.wheel < 0 && !stamps) {
        next(chosen)
    } else if chosen != usize::from(c.selected) {
        chosen
    } else {
        return None;
    };
    Some(PhoneRequest::Select(moved))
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
    let input = InputBox::of(vars, phone);
    let view = input.view();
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
    draw_input(vars, phone, strings, (input, screen.arrow), [x, y], a, out);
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

/// `Game.exe` 0x4747A0: the input box, with the reply typed so far or the stamps to pick
/// (the chosen one framed), its two icons, and while the text replies wait their arrows,
/// the one pointed at lit.
fn draw_input(
    vars: &impl ScriptVars,
    phone: &Phone,
    strings: &impl Strings,
    (input, arrow): (InputBox, Option<usize>),
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let left = x + 1386.0;
    let height = input.height();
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
    let tables = &phone.tables;
    let conversation = phone.state.conversation.as_ref();
    if input.stamps {
        let chosen = conversation.map_or(0.0, |c| f32::from(c.selected));
        let sx = x + 1470.0 + 108.0 * chosen;
        out.push(DrawCmd::Fill {
            dst: Rect::new(sx - 1.0, y + 647.0, 104.0, 92.0),
            color: 0,
            alpha: a,
        });
        out.push(DrawCmd::Fill {
            dst: Rect::new(sx, y + 648.0, 102.0, 90.0),
            color: 0xCC_E048,
            alpha: a,
        });
        // Stamp `t` of the set: three a row, the second set three columns on.
        let set = vars.work(SW_STAMPS);
        for (k, r) in conversation
            .map_or(&[][..], |c| c.replies())
            .iter()
            .enumerate()
        {
            let t = r.text;
            let src = Rect::new(
                ((t % 3 + set * 3) * 198 + 96) as f32,
                ((t / 3) * 174) as f32,
                192.0,
                168.0,
            );
            let dst = Rect::new(x + 1470.0 + 108.0 * k as f32, y + 648.0, 102.0, 90.0);
            out.stretched(RINE, src, dst, 0xFF_FFFF, a);
            // INVARIANT: three replies at most.
            out.hit(LAYER_ROWS, k as u16, dst);
        }
        return;
    }
    if let (Some(text), true) = (input.text, input.typed != 0) {
        let s = message_text(tables, text);
        let (lx, ly) = (x as i32, y as i32);
        for (d, color) in [(1, 0x80_8080), (0, 0)] {
            let run = Wrap {
                x: (lx * 2 + 0xB70) / 3 + d,
                y: ((ly - input.shown * 30) * 2 + 0x5C4) / 3 + d,
                max_width: 220,
                first_line: (input.typed - input.shown) as u32,
                end_line: input.shown as u32,
                color,
                size: 20,
                alpha: a,
                font: Font::Phone,
            };
            text::draw_wrapped(out, strings, s, run);
        }
    }
    if !matches!(vars.work(sw::CONVERSATION), 1 | 2) {
        return;
    }
    let ay = y - (height / 2) as f32 + 711.0;
    for (k, (sx, ax)) in [(2388.0, 1398.0), (2466.0, 1788.0)].into_iter().enumerate() {
        out.sprite(PHONE_B, Rect::new(sx, 1218.0, 72.0, 90.0), x + ax, ay, a);
        if arrow == Some(k) {
            out.sprite(PHONE_B, Rect::new(sx, 1314.0, 72.0, 90.0), x + ax, ay, a);
        }
    }
    for (k, hx) in [1410.0, 1782.0].into_iter().enumerate() {
        let hit = Rect::new(x + hx, top, 66.0, height as f32);
        out.hit(LAYER_ARROWS, k as u16, hit);
    }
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

    #[test]
    fn the_replies_turn_with_the_pad_and_accept_sends_the_one_shown() {
        let mut phone = Phone::default();
        let mut c = impacto_vm::phone::Conversation {
            reply_count: 3,
            selected: 0,
            ..Default::default()
        };
        phone.state.conversation = Some(c);
        phone.state.typing = Typing::Text(0);
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(sw::CONVERSATION, 2);
        let mut step = |phone: &Phone, pressed: u32, repeated: u32| {
            let mut input = MenuInput {
                pressed,
                repeated,
                ..MenuInput::default()
            };
            update_conversation(&mut screen, &mut vars, phone, &mut input, &[])
        };
        assert_eq!(
            step(&phone, 0, pad::LEFT),
            Some(PhoneRequest::Select(2)),
            "wraps"
        );
        c.selected = 2;
        phone.state.conversation = Some(c);
        assert_eq!(step(&phone, 0, pad::RIGHT), Some(PhoneRequest::Select(0)));
        assert_eq!(step(&phone, ACCEPT, 0), Some(PhoneRequest::Pick(2)));
        assert_eq!(step(&phone, 0, 0), None);
    }

    #[test]
    fn once_sent_each_frame_steps_the_conversation_and_accept_plays_it_on() {
        let phone = Phone::default();
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(sw::CONVERSATION, 3);
        let mut input = MenuInput {
            click: true,
            ..MenuInput::default()
        };
        let request = update_conversation(&mut screen, &mut vars, &phone, &mut input, &[]);
        assert_eq!(request, Some(PhoneRequest::Step { accept: true }));
        let mut input = MenuInput::default();
        let request = update_conversation(&mut screen, &mut vars, &phone, &mut input, &[]);
        assert_eq!(request, Some(PhoneRequest::Step { accept: false }));
    }

    fn phone_call(kind: u8) -> NativeCall<'static> {
        NativeCall {
            op: impacto_vm::Op::Phone,
            kind,
            bytes: &[],
            args: &[],
            string: None,
            thread: 0,
        }
    }

    #[test]
    fn phone_1_resets_handset_offset_and_alpha_for_instant_open() {
        let phone = Phone::default();
        let strings = Glyphs::of(&[]);
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        // Non-Okabe handset sliding out leaves a large offset and low alpha.
        vars.set_work(sw::HANDSET, 1);
        vars.set_work(sw::SLIDE, 1);
        vars.set_work(sw::MODE, 0);
        let mut out = DrawList::with_capacity(64);
        screen.draw(&mut vars, &phone, &strings, &mut out);

        // Phone(1) resets the handset state before Okabe's phone opens straight to slide 29.
        screen.measure(&mut vars, &phone, &strings, &phone_call(1));
        vars.set_work(sw::HANDSET, 0);
        vars.set_work(sw::SLIDE, 29);
        out.clear();
        screen.draw(&mut vars, &phone, &strings, &mut out);
        let body = out.cmds().iter().find_map(|cmd| match *cmd {
            DrawCmd::Sprite {
                surface: Surface::PHONE,
                dst,
                alpha,
                ..
            } => Some(([dst.x, dst.y], alpha)),
            _ => None,
        });
        assert_eq!(body, Some(([1266.0, -102.0], 256)));
    }

    #[test]
    fn phone_40_clears_cached_layouts_before_same_frame_replacement() {
        let mut phone = Phone::default();
        let strings = Glyphs::of(&[]);
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();

        phone.state.messages.push(gap(120));
        screen.measure(&mut vars, &phone, &strings, &phone_call(46));
        assert_eq!(vars.work(SW_SCROLL_MAX), 120 * 6 - VIEW);

        phone.state.messages.clear();
        screen.measure(&mut vars, &phone, &strings, &phone_call(40));
        phone.state.messages.push(gap(100));
        screen.measure(&mut vars, &phone, &strings, &phone_call(46));
        assert_eq!(vars.work(SW_SCROLL_MAX), 100 * 6 - VIEW);
    }

    #[test]
    fn measure_after_step_measures_a_new_text_reply_round() {
        let mut phone = Phone::default();
        phone.state.typing = Typing::Text(0);
        // Twenty wide glyphs exceed the 330-pixel wrap width at size 30 (two lines).
        let text: Vec<u16> = vec![0x80; 20];
        let strings = Glyphs::of(&[&text]);
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(sw::CONVERSATION, 2);

        screen.measure_after(
            &mut vars,
            &phone,
            &strings,
            PhoneRequest::Step { accept: true },
        );
        assert_eq!(vars.work(SW_TYPED), 2);
        assert_eq!(vars.work(SW_TYPED_ALL), 2);
    }
}
