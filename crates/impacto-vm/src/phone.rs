//! The phone's data, as `Game.exe`'s phone engine keeps it (instruction `Phone`, 10:37,
//! handler 0x482DF0): the tables of `_phone.scx`, the RINE conversation, the input box and
//! the pending conversation with its replies. The phone's screens (`Phone(2)`, 0x472B50) are
//! the host's: they read this model and move the conversation on through
//! [`Vm::phone_select_reply`], [`Vm::phone_pick_reply`] and [`Vm::phone_conversation_step`].
//!
//! Layout is the screens' business too: the game measures each message's lines and height
//! with its font (0x45D840) and scrolls by them (`$W[6650]` to `$W[6654]`); the model keeps
//! the logical messages only, and the host measures in
//! [`NativeHost::phone_layout`](crate::NativeHost::phone_layout).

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

/// The conversation `Phone(10)` started (0x477310): where its records are and the replies
/// they offer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Conversation {
    /// Script buffer and label of `Phone(10)` (0x198A2F4, 0x198A2F8), all a save keeps: a
    /// load reads the records again from there (0x470900).
    pub buffer: u8,
    pub label: u16,
    /// The record read next, an offset in the buffer's script (0x197BFE0).
    pub at: u32,
    /// `Phone(12)`'s operands (0x197BF9C, 0x197BFA0): who sends the replies and their
    /// message kind, 0 a text the player types out, 1 a stamp the player picks.
    pub sender: i32,
    pub mode: i32,
    pub replies: [Reply; MAX_REPLIES],
    pub reply_count: u8,
    /// The reply the screen points at (0x197BFD4); new replies reset it.
    pub selected: u8,
}

impl Conversation {
    pub fn replies(&self) -> &[Reply] {
        &self.replies[..usize::from(self.reply_count)]
    }
}

/// What RINE's input box shows (0x198A2DC, 0x198A2EC). How many lines the text takes and
/// how many show are the screens' to measure (0x45D9D0); the scripts read them in
/// `$W[6651]` and `$W[6650]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Typing {
    #[default]
    Empty,
    /// String `text_base + text` of `_phone.scx`, typed out: `Phone(48)` (0x475000) or the
    /// text reply the screen points at (0x4772A0).
    Text(i32),
    /// The replies are stamps to pick (0x47722E).
    Stamps,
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
    pub typing: Typing,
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
    /// `Phone(4)` scrolls RINE while the story goes on beside the phone (0x470A1E).
    pub const RINE_SCROLL: usize = 2609;
    /// Set while a message of the conversation waits for the player (0x476C1F).
    pub const TEXT_SHOWN: usize = 1205;
    /// The screen shown (0x472B63): 1 the home screen, 7 RINE.
    pub const SW_MODE: usize = 6602;
    pub const HOME: i32 = 1;
    pub const RINE: i32 = 7;
    pub const SW_CURSOR: usize = 6605;
    pub const SW_SELECTED: usize = 6606;
    /// The input box's lines shown and lines in all.
    pub const SW_LINES: [usize; 2] = [6650, 6651];
    pub const SW_SCROLL: [usize; 2] = [6652, 6653];
    /// `Phone(50)`: the string number the next records count from.
    pub const SW_TEXT_BASE: usize = 6655;
    /// Where the conversation is: 0 none, 1 or 2 its replies wait (2 past the first),
    /// [`PLAYING`] its records play, [`BROKEN`] and [`BROKEN_SHOWN`] it broke off.
    pub const SW_CONVERSATION: usize = 6656;
    pub const PLAYING: i32 = 3;
    pub const BROKEN: i32 = 99;
    pub const BROKEN_SHOWN: i32 = 100;
}

use crate::decode::Instruction;
use crate::event::VmEvent;
use crate::native::NativeCall;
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
        // The expressions the host's layout sees.
        let (mut args, mut nargs) = ([0i32; 3], 0);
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
            // 0x470A10: RINE shown beside the story, scrolled by `Phone(4)`.
            4 => {
                if self.globals[vars::SW_PHONEANIM] != 0
                    && self.engine_flag(engine::RINE_SCROLL)
                    && self.globals[engine::SW_MODE] == engine::RINE
                {
                    (ctx.events)(VmEvent::Screen {
                        op: crate::Op::Phone,
                        kind,
                    });
                }
            }
            10 => self.start_conversation(buffer, o.word()?)?,
            11 => self.end_conversation(),
            // 0x4757A0: a new conversation.
            40 => {
                self.set_engine_flag(engine::NEW_EXCHANGE, false);
                self.set_engine_flag(engine::NEW_MESSAGE, false);
                self.phone.state.messages.clear();
                for w in engine::SW_SCROLL {
                    self.globals[w] = 0;
                }
            }
            41 => self.leave_members(),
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
                for arg in &mut args {
                    *arg = self.eval(id, o.expr()?)?;
                }
                nargs = 3;
                let [sender, what, content] = args;
                self.phone_message(sender, what, content);
            }
            // 0x474FB0.
            47 => self.phone.state.typing = Typing::Empty,
            // 0x475000: the lines in all are the host's to count.
            48 => {
                args[0] = self.eval(id, o.expr()?)?;
                nargs = 1;
                self.phone.state.typing = Typing::Text(args[0]);
                self.globals[engine::SW_LINES[0]] = 0;
            }
            // 0x4745E0: the scroll to a message, all the host's.
            49 => {
                args[0] = self.eval(id, o.expr()?)?;
                args[1] = self.eval(id, o.expr()?)?;
                nargs = 2;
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
            // 3 does nothing on PC.
            _ => self.eval_all(id, ins)?,
        }
        // The game resets the handset (1), clears RINE (40), and measures inside these
        // instructions, and the scripts read the words on their next one (`macrosys2.scx`
        // 0x80DB, 0x8133).
        if matches!(kind, 1 | 10 | 40 | 46 | 48 | 49)
            && let Some(host) = ctx.native.as_deref_mut()
        {
            let call = NativeCall {
                op: crate::Op::Phone,
                kind,
                bytes: &[],
                args: &args[..nargs],
                string: None,
                thread: id,
            };
            host.phone_layout(self, &call);
        }
        Ok(Flow::Next)
    }

    /// A RINE message (0x473560): it is new while RINE is not shown, and a gap goes before
    /// the first of an exchange.
    fn phone_message(&mut self, sender: i32, kind: i32, content: i32) {
        if self.globals[engine::SW_MODE] != engine::RINE {
            self.set_engine_flag(engine::NEW_MESSAGE, true);
        }
        if self.engine_flag(engine::NEW_EXCHANGE) {
            self.set_engine_flag(engine::NEW_EXCHANGE, false);
            self.phone.state.add_message(0, 2, 9);
        }
        self.phone.state.add_message(sender, kind, content);
    }

    /// `Phone(41)` (0x475810): the members leave; the next message starts an exchange.
    fn leave_members(&mut self) {
        self.phone.state.clear_members();
        if !self.phone.state.messages.is_empty() {
            self.set_engine_flag(engine::NEW_EXCHANGE, true);
        }
    }

    /// `Phone(10, label)` (0x477310): the conversation whose records start at `label` of
    /// `buffer`'s script.
    fn start_conversation(&mut self, buffer: i32, label: u16) -> Result<(), Fault> {
        let at = self
            .script(buffer)?
            .label(label)
            .ok_or(Fault::BadLabel(label))?;
        self.phone.state.conversation = Some(Conversation {
            // Lossless: `script` found the buffer, below MAX_BUFFERS.
            buffer: buffer as u8,
            label,
            at,
            ..Conversation::default()
        });
        let [a, b, c] = engine::CONVERSATION;
        self.set_engine_flag(a, true);
        self.set_engine_flag(b, false);
        self.set_engine_flag(c, true);
        self.globals[engine::SW_CONVERSATION] = 0;
        self.read_replies()
    }

    /// `Phone(11)` (0x476940): the conversation ends.
    fn end_conversation(&mut self) {
        self.set_engine_flag(engine::CONVERSATION[2], false);
        self.set_engine_flag(engine::TEXT_SHOWN, false);
        self.phone.state.clear_members();
        if !self.phone.state.messages.is_empty() {
            self.set_engine_flag(engine::NEW_EXCHANGE, true);
        }
        self.phone.state.typing = Typing::Empty;
        for w in engine::SW_LINES {
            self.globals[w] = 0;
        }
        self.phone.state.conversation = None;
        self.globals[engine::SW_CONVERSATION] = 0;
    }

    /// After a load (0x470900): the conversation reads its replies again from `Phone(10)`'s
    /// label, as when it started; the messages its records played stay.
    pub(crate) fn reload_conversation(&mut self) -> Result<(), Fault> {
        match self.phone.state.conversation {
            Some(c) => self.start_conversation(i32::from(c.buffer), c.label),
            None => Ok(()),
        }
    }

    /// Reads the replies at the conversation's record (0x477040): `Phone(12, sender, mode)`,
    /// up to three `Phone(13, text, label)` and `Phone(14)`. At `Phone(99)` nothing happens;
    /// anything else breaks the conversation off.
    fn read_replies(&mut self) -> Result<(), Fault> {
        let Some(mut c) = self.phone.state.conversation else {
            return Ok(());
        };
        let buffer = i32::from(c.buffer);
        (c.selected, c.reply_count) = (0, 0);
        let mut offered = false;
        let mut broken = true;
        let first = self.record(buffer, c.at)?;
        if first == Some(0x0C) {
            let (sender, end) = self.eval_in(None, buffer, c.at + 3)?;
            let (mode, end) = self.eval_in(None, buffer, end)?;
            (c.sender, c.mode, c.at) = (sender, mode, end);
            loop {
                match self.record(buffer, c.at)? {
                    Some(STOP) => {
                        broken = false;
                        break;
                    }
                    Some(0x0D) if usize::from(c.reply_count) < MAX_REPLIES => {
                        let (text, end) = self.eval_in(None, buffer, c.at + 3)?;
                        let label = word(self.script(buffer)?.bytes(), end as usize).ok_or(
                            Fault::OutOfRange {
                                what: "phone reply's label at",
                                index: end as i32,
                            },
                        )?;
                        c.replies[usize::from(c.reply_count)] = Reply { text, label };
                        c.reply_count += 1;
                        c.at = end + 2;
                    }
                    Some(0x0E) if c.reply_count > 0 => {
                        c.at += 3;
                        (offered, broken) = (true, false);
                        break;
                    }
                    _ => break,
                }
            }
        } else if first == Some(STOP) {
            broken = false;
        }
        self.phone.state.conversation = Some(c);
        if broken {
            self.globals[engine::SW_CONVERSATION] = engine::BROKEN;
        } else if offered {
            let w = &mut self.globals[engine::SW_CONVERSATION];
            *w = i32::from(*w != 0) + 1;
            // 0x4772A0 for the reply pointed at, the first; its lines are the host's.
            self.phone.state.typing = match c.mode {
                0 => Typing::Text(c.replies[0].text),
                _ => Typing::Stamps,
            };
        }
        Ok(())
    }

    /// The type of the `Phone` record at `at` of `buffer`'s script, if one starts there.
    fn record(&self, buffer: i32, at: u32) -> Result<Option<u8>, Fault> {
        Ok(match self.record_head(buffer, at)? {
            [Some(0x10), Some(0x37), kind] => kind,
            _ => None,
        })
    }

    /// The first three bytes at `at` of `buffer`'s script, those past its end none.
    fn record_head(&self, buffer: i32, at: u32) -> Result<[Option<u8>; 3], Fault> {
        let bytes = self.script(buffer)?.bytes();
        let rest = bytes.get(at as usize..).ok_or(Fault::OutOfRange {
            what: "phone record at",
            index: at as i32,
        })?;
        Ok([0, 1, 2].map(|i| rest.get(i).copied()))
    }

    /// The conversation's record at its cursor plays (0x476D50).
    fn next_record(&mut self) -> Result<(), Fault> {
        let Some(c) = self.phone.state.conversation else {
            tracing::warn!("a conversation step with no conversation");
            return Ok(());
        };
        let buffer = i32::from(c.buffer);
        match self.record_head(buffer, c.at)? {
            [Some(0x10), Some(0x37), Some(kind)] => match kind {
                // `Phone(11)`: back to the home screen, the conversation over.
                0x0B => {
                    self.set_engine_flag(engine::TEXT_SHOWN, false);
                    self.leave_members();
                    self.phone.state.conversation = None;
                    self.globals[engine::SW_MODE] = engine::HOME;
                    self.globals[engine::SW_CONVERSATION] = 0;
                }
                // `Phone(12)`: new replies.
                0x0C => {
                    self.set_engine_flag(engine::TEXT_SHOWN, false);
                    self.read_replies()?;
                }
                0x0D | 0x0E => self.globals[engine::SW_CONVERSATION] = engine::BROKEN,
                // `Phone(15, sender, kind, content)`: a message.
                0x0F => {
                    let (sender, end) = self.eval_in(None, buffer, c.at + 3)?;
                    let (kind, end) = self.eval_in(None, buffer, end)?;
                    let (content, end) = self.eval_in(None, buffer, end)?;
                    if let Some(c) = &mut self.phone.state.conversation {
                        c.at = end;
                    }
                    self.phone_message(sender, kind, content);
                    self.set_engine_flag(engine::NEW_MESSAGE, false);
                    self.globals[engine::SW_CONVERSATION] = engine::PLAYING;
                    self.set_engine_flag(engine::TEXT_SHOWN, true);
                }
                // 0x476E6B: any other type stays where it is, the conversation stuck.
                _ => {}
            },
            // `SetFlag` and `ResetFlag` (00:12, 00:13); the game's 10000 and 10001 types of
            // the same are past a byte's range.
            [Some(0x00), Some(op @ (0x12 | 0x13)), _] => {
                let (flag, end) = self.eval_in(None, buffer, c.at + 2)?;
                if let Some(c) = &mut self.phone.state.conversation {
                    c.at = end;
                }
                self.set_flag(flag, op == 0x12)?;
            }
            _ => self.globals[engine::SW_CONVERSATION] = engine::BROKEN,
        }
        Ok(())
    }

    /// The reply the screen points at (0x476D16, `$W[6656]` 1 or 2): a text reply shows in
    /// the input box (0x4772A0), and the host counts its lines into `$W[6650]` and
    /// `$W[6651]`.
    ///
    /// # Errors
    /// No conversation offers reply `k` now.
    pub fn phone_select_reply(&mut self, k: usize) -> Result<(), Fault> {
        let c = self.offered_reply(k)?;
        // Lossless: below MAX_REPLIES.
        c.selected = k as u8;
        let (mode, text) = (c.mode, c.replies[k].text);
        if mode == 0 {
            self.phone.state.typing = Typing::Text(text);
        }
        Ok(())
    }

    /// The player sends reply `k` (0x476BC1): it joins the messages, and the records at
    /// its label play one by one through [`Vm::phone_conversation_step`]. The host measures
    /// the new message, and the screen unlocks its achievement (0x1A) itself.
    ///
    /// # Errors
    /// No conversation offers reply `k` now, or its label is not in the script.
    pub fn phone_pick_reply(&mut self, k: usize) -> Result<(), Fault> {
        let c = self.offered_reply(k)?;
        // Lossless: below MAX_REPLIES.
        c.selected = k as u8;
        let (buffer, sender, mode, reply) = (c.buffer, c.sender, c.mode, c.replies[k]);
        let at = self
            .script(i32::from(buffer))?
            .label(reply.label)
            .ok_or(Fault::BadLabel(reply.label))?;
        self.set_engine_flag(engine::CONVERSATION[0], false);
        self.phone.state.typing = Typing::Empty;
        for w in engine::SW_LINES {
            self.globals[w] = 0;
        }
        self.phone_message(sender, mode, reply.text);
        self.set_engine_flag(engine::NEW_MESSAGE, false);
        self.globals[engine::SW_CONVERSATION] = engine::PLAYING;
        self.set_engine_flag(engine::TEXT_SHOWN, true);
        if let Some(c) = &mut self.phone.state.conversation {
            c.at = at;
        }
        Ok(())
    }

    /// The conversation offering reply `k`, while its replies wait.
    fn offered_reply(&mut self, k: usize) -> Result<&mut Conversation, Fault> {
        let waiting = matches!(self.globals[engine::SW_CONVERSATION], 1 | 2);
        self.phone
            .state
            .conversation
            .as_mut()
            .filter(|c| waiting && k < usize::from(c.reply_count))
            .ok_or(Fault::OutOfRange {
                what: "phone reply",
                // Only the error's text: a reply number past i32 reads as the largest.
                index: i32::try_from(k).unwrap_or(i32::MAX),
            })
    }

    /// RINE's reply screen once a reply was sent (0x472010), each frame: `$W[6656]` 3 plays
    /// the next record when the player accepts (A or a click, 0x476D50); 99 adds the
    /// message that the conversation broke off, then 100 ends it when the player accepts.
    /// While the replies wait (1 and 2), see [`Vm::phone_pick_reply`]. The host measures
    /// the messages added.
    ///
    /// # Errors
    /// A record's expression or flag is out of range.
    pub fn phone_conversation_step(&mut self, accept: bool) -> Result<(), Fault> {
        match self.globals[engine::SW_CONVERSATION] {
            engine::PLAYING if accept => self.next_record()?,
            engine::BROKEN => {
                self.phone_message(self.phone.state.me, 0, 0);
                self.set_engine_flag(engine::NEW_MESSAGE, false);
                self.globals[engine::SW_CONVERSATION] = engine::BROKEN_SHOWN;
            }
            engine::BROKEN_SHOWN if accept => self.end_conversation(),
            _ => {}
        }
        Ok(())
    }
}

/// `Phone(99)`: a record that stops the reading.
const STOP: u8 = 0x63;

use crate::vars;
