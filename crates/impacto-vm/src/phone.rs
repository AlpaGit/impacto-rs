//! The phone's data, as `Game.exe`'s phone engine keeps it (instruction `Phone`, 10:37,
//! handler 0x482DF0): the tables of `_phone.scx`, the RINE conversation and the pending
//! conversation with its replies. The phone's screens (`Phone(2)`, 0x472B50) are the host's:
//! they read this model and call back into the VM.
//!
//! Layout is the screens' business too: the game measures each message's lines and height
//! with its font (0x45D840) and scrolls by them (`$W[6652]` to `$W[6654]`); the model keeps
//! the logical messages only.

/// Most RINE messages the game keeps (records of 0x74 bytes from 0x197C040).
pub const MAX_MESSAGES: usize = 500;
/// Most conversation members (pairs from 0x197BFE8).
pub const MAX_MEMBERS: usize = 10;
/// Most replies a conversation offers (0x47711B).
pub const MAX_REPLIES: usize = 3;

/// The seven tables `Phone(0)` reads from `_phone.scx` (0x476410), as the script lays them
/// out. Strings are indices in that script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhoneTables {
    /// Script buffer of `_phone.scx` (0x197AFD0).
    pub buffer: u8,
    /// Label 2's word (0x197AFD4).
    pub word: u16,
    /// Label 3: a string (0x197AFD8), then the contacts: an icon, two strings and two
    /// flags (0x197AFE0).
    pub contacts_title: u16,
    pub contacts: Vec<Contact>,
    /// Label 4: records of four words (0x197B490).
    pub folders: Vec<[u16; 4]>,
    /// Label 5: records of three words (0x197B6F8).
    pub table5: Vec<[u16; 3]>,
    /// Label 6: a byte and a string each (0x197BAD0).
    pub table6: Vec<(u8, u16)>,
    /// Label 7: the RINE stamps' rectangles in their texture (0x197BBC0).
    pub stamps: Vec<Rect>,
    /// Label 8: the string message numbers count from (0x197BF84).
    pub text_base: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact {
    pub icon: u8,
    pub name: u16,
    pub detail: u16,
    pub flag_a: u16,
    pub flag_b: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// What a RINE message shows (record +0, low nibble).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// String `text_base + content` of `_phone.scx`.
    Text,
    /// Stamp `content` of [`PhoneTables::stamps`].
    Stamp,
    /// A gap of `content * 6` pixels (the game adds one before a new exchange, 0x47359D).
    Gap,
    Unknown(i32),
}

/// A RINE message (Phone 46, 0x473560).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub sender: i32,
    /// Sent by the player's character ([`Phone::me`]); the game adds 0x10 to the kind.
    pub mine: bool,
    pub kind: MessageKind,
    pub content: i32,
    /// Members of the conversation when it was sent, with their read marks: for the
    /// player's messages everyone, for the others' the player (id 0xFFFF) then everyone
    /// but the sender.
    pub members: [Member; MAX_MEMBERS],
    pub member_count: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Member {
    pub id: i32,
    pub active: bool,
}

/// A reply the player may pick (`Phone(13)` records, 0x47711B): its text and the label of
/// the conversation's script where the messages it leads to are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reply {
    /// String `text_base + text` of `_phone.scx`.
    pub text: i32,
    pub label: u16,
}

/// The conversation `Phone(10)` points at (0x477310): its script, its `Phone(12)` operands
/// and its replies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Conversation {
    pub buffer: u8,
    pub label: u16,
    pub sender: i32,
    pub mode: i32,
    pub replies: [Reply; MAX_REPLIES],
    pub reply_count: u8,
}

/// The phone engine: the tables, read at boot, and the state the saves keep (0x475ED0).
#[derive(Debug, Default)]
pub struct Phone {
    pub tables: PhoneTables,
    pub state: PhoneState,
}

/// What a save keeps of the phone.
// Clone: a save point copies it into the working copy, `clone_from` reusing its buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhoneState {
    /// The player's character in RINE (`Phone(42)`, 0x197C03C).
    pub me: i32,
    /// The conversation's members (`Phone(43)` to `(45)`).
    pub members: [Member; MAX_MEMBERS],
    pub member_count: u8,
    pub messages: Vec<Message>,
    pub conversation: Option<Conversation>,
}

impl Phone {
    pub(crate) fn new() -> Self {
        Self {
            tables: PhoneTables::default(),
            state: PhoneState::new(),
        }
    }
}

impl PhoneState {
    pub(crate) fn new() -> Self {
        Self {
            // Built once, at most MAX_MESSAGES as in the game's array.
            messages: Vec::with_capacity(MAX_MESSAGES),
            ..Self::default()
        }
    }

    pub fn members(&self) -> &[Member] {
        &self.members[..usize::from(self.member_count)]
    }

    /// `Phone(43)` and `Phone(44)` (0x4750D0, 0x475080): a member joins or is marked.
    pub(crate) fn set_member(&mut self, id: i32, active: bool) {
        let n = usize::from(self.member_count);
        match self.members[..n].iter_mut().find(|m| m.id == id) {
            Some(m) => m.active = active,
            None if n < MAX_MEMBERS => {
                self.members[n] = Member { id, active };
                self.member_count += 1;
            }
            None => tracing::warn!(id, "an eleventh RINE member; the game would overflow"),
        }
        // 0x47512B: a member who joins also reads what was sent before.
        if active {
            for message in &mut self.messages {
                let count = usize::from(message.member_count);
                for m in message.members[..count].iter_mut().filter(|m| m.id == id) {
                    m.active = true;
                }
            }
        }
    }

    /// `Phone(45)` (0x475160): a member leaves.
    pub(crate) fn remove_member(&mut self, id: i32) {
        let n = usize::from(self.member_count);
        if let Some(i) = self.members[..n].iter().position(|m| m.id == id) {
            self.members.copy_within(i + 1..n, i);
            self.members[n - 1] = Member::default();
            self.member_count -= 1;
        }
    }

    /// No members (`Phone(11)`, `Phone(41)`); the game only zeroes the count, the model
    /// also the slots, which nothing reads.
    pub(crate) fn clear_members(&mut self) {
        self.members = [Member::default(); MAX_MEMBERS];
        self.member_count = 0;
    }

    /// `Phone(46)` (0x473560): a message joins the conversation.
    pub(crate) fn add_message(&mut self, sender: i32, kind: i32, content: i32) {
        if self.messages.len() == MAX_MESSAGES {
            tracing::warn!("RINE message {MAX_MESSAGES} dropped; the game would overflow");
            return;
        }
        let mine = sender == self.me;
        let mut members = [Member::default(); MAX_MEMBERS];
        let mut count = 0;
        if mine {
            for m in self.members() {
                members[count] = *m;
                count += 1;
            }
        } else {
            members[0] = Member {
                id: 0xFFFF,
                active: true,
            };
            count = 1;
            for m in self.members().iter().filter(|m| m.id != sender) {
                if count < MAX_MEMBERS {
                    members[count] = *m;
                    count += 1;
                }
            }
        }
        self.messages.push(Message {
            sender,
            mine,
            kind: match kind {
                0 => MessageKind::Text,
                1 => MessageKind::Stamp,
                2 => MessageKind::Gap,
                k => MessageKind::Unknown(k),
            },
            content,
            members,
            // Lossless: at most MAX_MEMBERS.
            member_count: count as u8,
        });
    }
}

/// Reads the seven tables of `Phone(0)` from their labels' bytes.
pub(crate) fn read_tables(buffer: u8, labels: [&[u8]; 7]) -> Option<PhoneTables> {
    let mut t = PhoneTables {
        buffer,
        ..PhoneTables::default()
    };
    let [l2, l3, l4, l5, l6, l7, l8] = labels;
    t.word = word(l2, 0)?;
    t.contacts_title = word(l3, 0)?;
    let mut at = 2;
    while *l3.get(at)? != 0xFF {
        let w = |k: usize| word(l3, at + 1 + 2 * k);
        t.contacts.push(Contact {
            icon: l3[at],
            name: w(0)?,
            detail: w(1)?,
            flag_a: w(2)?,
            flag_b: w(3)?,
        });
        at += 9;
    }
    t.folders = words_until::<4>(l4)?;
    t.table5 = words_until::<3>(l5)?;
    let mut at = 0;
    while *l6.get(at)? != 0xFF {
        t.table6.push((l6[at], word(l6, at + 1)?));
        at += 3;
    }
    t.stamps = words_until::<4>(l7)?
        .into_iter()
        .map(|[x, y, w, h]| Rect { x, y, w, h })
        .collect();
    t.text_base = word(l8, 0)?;
    Some(t)
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]))
}

/// Records of `N` words until one starts with 0xFFFF.
fn words_until<const N: usize>(bytes: &[u8]) -> Option<Vec<[u16; N]>> {
    // Built once per `Phone(0)`, a few dozen records.
    let mut out = Vec::new();
    let mut at = 0;
    while word(bytes, at)? != 0xFFFF {
        let mut r = [0; N];
        for (k, slot) in r.iter_mut().enumerate() {
            *slot = word(bytes, at + 2 * k)?;
        }
        out.push(r);
        at += 2 * N;
    }
    Some(out)
}

/// Phone flags and words of `Game.exe`'s engine, our names.
mod engine {
    /// The conversation of `Phone(10)` waits (0x47732D); `Phone(11)` clears the third.
    pub const CONVERSATION: [usize; 3] = [2614, 2615, 2616];
    /// A message arrived while RINE was not shown (0x473573).
    pub const NEW_MESSAGE: usize = 2741;
    /// The next message starts a new exchange: a gap goes first (0x473580).
    pub const NEW_EXCHANGE: usize = 2760;
    /// `Phone(4)` closes RINE while this is set (0x470A1E).
    pub const RINE_CLOSE: usize = 2609;
    pub const TEXT_SHOWN: usize = 1205;
    /// The screen shown (0x472B63): 7 is RINE.
    pub const SW_MODE: usize = 6602;
    pub const SW_CURSOR: usize = 6605;
    pub const SW_SELECTED: usize = 6606;
    pub const SW_LINES: [usize; 2] = [6650, 6651];
    pub const SW_SCROLL: [usize; 2] = [6652, 6653];
    /// `Phone(50)`: the string number the next records count from.
    pub const SW_TEXT_BASE: usize = 6655;
    /// `Phone(10)`: 1 when its conversation was read, 0x63 when not.
    pub const SW_CONVERSATION: usize = 6656;
    pub const RINE: i32 = 7;
}

use crate::decode::Instruction;
use crate::event::VmEvent;
use crate::vm::{Ctx, Fault, Flow, Operands, Vm};

impl Vm {
    /// `Phone` (10:37, 0x482DF0, kinds by the table at 0x483168). Types 12 to 15 are
    /// records `Phone(10)` and the screens read; run as instructions they only evaluate.
    pub(crate) fn op_phone<S, F>(
        &mut self,
        id: usize,
        ins: &Instruction,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let mut o = Operands::new(ins);
        let o = &mut o;
        let kind = o.byte()?;
        let buffer = self.threads[id].buffer();
        match kind {
            0 => {
                let mut at = [0u32; 7];
                for slot in &mut at {
                    let label = o.label()?;
                    *slot = self
                        .script(buffer)?
                        .label(label)
                        .ok_or(Fault::BadLabel(label))?;
                }
                let bytes = self.script(buffer)?.bytes();
                let label = |i: usize| &bytes[at[i] as usize..];
                // Lossless: `script` found the buffer, below MAX_BUFFERS.
                let tables = read_tables(
                    buffer as u8,
                    [
                        label(0),
                        label(1),
                        label(2),
                        label(3),
                        label(4),
                        label(5),
                        label(6),
                    ],
                )
                .ok_or(Fault::OutOfRange {
                    what: "phone table",
                    index: 0,
                })?;
                self.phone.tables = tables;
            }
            // 0x4705D0: nothing selected, the cursor parked.
            1 => {
                self.globals[engine::SW_SELECTED] = 0xFFFF;
                self.globals[engine::SW_CURSOR] = 0x100;
            }
            2 => (ctx.events)(VmEvent::Screen {
                op: crate::Op::Phone,
                kind,
            }),
            // 0x470A10: RINE shown and asked to close.
            4 => {
                if self.globals[vars::SW_PHONEANIM] != 0
                    && self.engine_flag(engine::RINE_CLOSE)
                    && self.globals[engine::SW_MODE] == engine::RINE
                {
                    (ctx.events)(VmEvent::Screen {
                        op: crate::Op::Phone,
                        kind,
                    });
                }
            }
            10 => self.phone_conversation(id, o.word()?)?,
            11 => {
                for flag in [engine::CONVERSATION[2], engine::TEXT_SHOWN] {
                    self.set_engine_flag(flag, false);
                }
                self.phone.state.clear_members();
                if !self.phone.state.messages.is_empty() {
                    self.set_engine_flag(engine::NEW_EXCHANGE, true);
                }
                self.phone.state.conversation = None;
                for w in engine::SW_LINES {
                    self.globals[w] = 0;
                }
                self.globals[engine::SW_CONVERSATION] = 0;
            }
            // 0x4757A0: a new conversation.
            40 => {
                self.set_engine_flag(engine::NEW_EXCHANGE, false);
                self.set_engine_flag(engine::NEW_MESSAGE, false);
                self.phone.state.messages.clear();
                for w in engine::SW_SCROLL {
                    self.globals[w] = 0;
                }
            }
            41 => {
                self.phone.state.clear_members();
                if !self.phone.state.messages.is_empty() {
                    self.set_engine_flag(engine::NEW_EXCHANGE, true);
                }
            }
            42 => self.phone.state.me = self.eval(id, o.expr()?)?,
            43 | 44 => {
                let member = self.eval(id, o.expr()?)?;
                self.phone.state.set_member(member, kind == 43);
            }
            45 => {
                let member = self.eval(id, o.expr()?)?;
                self.phone.state.remove_member(member);
            }
            46 => {
                let sender = self.eval(id, o.expr()?)?;
                let what = self.eval(id, o.expr()?)?;
                let content = self.eval(id, o.expr()?)?;
                if self.globals[engine::SW_MODE] != engine::RINE {
                    self.set_engine_flag(engine::NEW_MESSAGE, true);
                }
                if self.engine_flag(engine::NEW_EXCHANGE) {
                    self.set_engine_flag(engine::NEW_EXCHANGE, false);
                    self.phone.state.add_message(0, 2, 9);
                }
                self.phone.state.add_message(sender, what, content);
            }
            // 0x47502D... `Phone(50, label)`: the word at the label of `_phone.scx`, less
            // the table's base (0x470110).
            50 => {
                let label = o.word()?;
                let t = &self.phone.tables;
                let script = self.script(i32::from(t.buffer))?;
                let at = script.label(label).ok_or(Fault::BadLabel(label))?;
                let value = word(script.bytes(), at as usize).ok_or(Fault::BadLabel(label))?;
                self.globals[engine::SW_TEXT_BASE] = i32::from(value) - i32::from(t.text_base);
            }
            // 3 does nothing on PC; 47 to 49 set the screens' typing and scrolling state.
            _ => self.eval_all(id, ins)?,
        }
        Ok(Flow::Next)
    }

    /// `Phone(10, label)` (0x477310, 0x477040): the conversation at `label` of the
    /// thread's script waits for the player's reply. Its records: `Phone(12, sender, mode)`,
    /// up to three `Phone(13, text, label)`, then `Phone(14)`; otherwise `$W[6656]` takes
    /// 0x63.
    fn phone_conversation(&mut self, id: usize, label: u16) -> Result<(), Fault> {
        let [a, b, c] = engine::CONVERSATION;
        self.set_engine_flag(a, true);
        self.set_engine_flag(b, false);
        self.set_engine_flag(c, true);
        let at = self
            .thread_script(id)?
            .label(label)
            .ok_or(Fault::BadLabel(label))?;
        let conversation = self.read_conversation(id, at)?;
        if conversation.is_none() {
            tracing::warn!(label, "Phone(10): no conversation records at the label");
        }
        self.globals[engine::SW_CONVERSATION] = if conversation.is_some() { 1 } else { 0x63 };
        self.phone.state.conversation = conversation.map(|mut c| {
            // Lossless: the thread's buffer is below MAX_BUFFERS.
            c.buffer = self.threads[id].buffer() as u8;
            c.label = label;
            c
        });
        Ok(())
    }

    fn read_conversation(&mut self, id: usize, at: u32) -> Result<Option<Conversation>, Fault> {
        let mut c = Conversation::default();
        if !self.phone_record(id, at, 0x0C)? {
            return Ok(None);
        }
        let (sender, at) = self.eval_at(id, at + 3)?;
        let (mode, mut at) = self.eval_at(id, at)?;
        (c.sender, c.mode) = (sender, mode);
        while self.phone_record(id, at, 0x0D)? {
            let Some(reply) = c.replies.get_mut(usize::from(c.reply_count)) else {
                return Ok(None);
            };
            let (text, end) = self.eval_at(id, at + 3)?;
            let label = word(self.thread_script(id)?.bytes(), end as usize);
            let Some(label) = label else {
                return Ok(None);
            };
            *reply = Reply { text, label };
            c.reply_count += 1;
            at = end + 2;
        }
        let done = self.phone_record(id, at, 0x0E)? && c.reply_count > 0;
        Ok(done.then_some(c))
    }

    /// Whether `Phone(kind)` starts at `at` of the thread's script.
    fn phone_record(&self, id: usize, at: u32, kind: u8) -> Result<bool, Fault> {
        let bytes = self.thread_script(id)?.bytes();
        Ok(bytes.get(at as usize..at as usize + 3) == Some(&[0x10, 0x37, kind][..]))
    }

    /// The expression at `at` of the thread's script, and where it ends.
    fn eval_at(&mut self, id: usize, at: u32) -> Result<(i32, u32), Fault> {
        let end = crate::expr::skip(self.thread_script(id)?.bytes(), at as usize)?;
        // Lossless: inside the script, below 4 GiB.
        Ok((self.eval(id, at)?, end as u32))
    }
}

use crate::vars;
