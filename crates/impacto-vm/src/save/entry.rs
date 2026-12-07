//! A save entry: the game's working copy (0x7DA0 bytes at 0x2283F50), which `SaveMemory`
//! (0x479920) refreshes at each save point and every slot keeps a copy of.

use super::codec::{self, Reader, Writer};
use super::{SaveError, SaveTime, SlotInfo, SlotStatus};
use crate::phone::{
    Conversation, MAX_MEMBERS, MAX_MESSAGES, MAX_REPLIES, Member, Message, MessageKind, PhoneState,
    Reply,
};

/// Flags 400 to 799 (entry +0x80) and 2400 to 3199 (+0xB2), as flag bytes.
pub(crate) const FLAGS_A: std::ops::Range<usize> = 50..100;
pub(crate) const FLAGS_B: std::ops::Range<usize> = 300..400;
/// `$W[1000..1600)` (+0x118) and `$W[4300..7300)` (+0xA78).
pub(crate) const WORDS_A: std::ops::Range<usize> = 1000..1600;
pub(crate) const WORDS_B: std::ops::Range<usize> = 4300..7300;

/// The main thread as the entry keeps it (+0x3958 to +0x3A00), from the thread record's
/// words of the same names (0x479A13).
#[derive(Clone, Default)]
pub(crate) struct SavedThread {
    pub(crate) exec_pri: i32,
    pub(crate) group: i32,
    pub(crate) wait: i32,
    pub(crate) param: i32,
    /// The return id the thread resumes at (`Game.exe` 0xDDE0E8, set by `MesSetID`, `Sel`
    /// and `AutoSave(10)`).
    pub(crate) savepoint: i32,
    pub(crate) loop_count: i32,
    pub(crate) loop_label: i32,
    pub(crate) ret_count: i32,
    pub(crate) ret_id: [i32; 8],
    pub(crate) ret_buf: [i32; 8],
    pub(crate) buffer: i32,
    pub(crate) vars: [i32; 16],
    pub(crate) page: i32,
}

/// One of the three lists of the screen wave effect, filled by instruction 01:30 (handler
/// 0x486270) and drawn as 160 strips (0x438910, 0x4394C0): 0x15123F0, 0x1512588 and
/// 0x1512718, 20 records of 5 words, counts at 0x1512580, 0x1512584 and 0x15128A8.
#[derive(Clone, Copy, Default)]
pub(crate) struct SoundList {
    pub(crate) len: u32,
    pub(crate) records: [[i32; 5]; 20],
}

/// The entry, without the thumbnail the game stores after it.
#[derive(Clone)]
pub(crate) struct Entry {
    /// Header +8 to +0xF, stamped when the entry goes into a slot.
    pub(crate) time: SaveTime,
    /// +0x10: `$W[4304]`, play time in seconds.
    pub(crate) play_seconds: u32,
    /// +0x14: `$W[4300]`, the chapter the save menu names; 0xFFFF while no save is possible.
    pub(crate) chapter: u32,
    /// +0x1C bit 0: protected from overwriting.
    pub(crate) locked: bool,
    /// +0x24: what wrote the slot ([`SlotInfo::origin`]).
    pub(crate) origin: u32,
    pub(crate) flags_a: [u8; 50],
    pub(crate) flags_b: [u8; 100],
    pub(crate) words_a: [i32; 600],
    pub(crate) words_b: [i32; 3000],
    pub(crate) thread: SavedThread,
    // TEMP: fill and restore these lists once instruction 01:30 is ported (waits for: the
    // wave effect's port, with the renderer that draws it); they stay zero until then.
    pub(crate) sound: [SoundList; 3],
    /// The phone (+0x3EC0, 0x475ED0 and 0x470620): its logical state; the screens' own
    /// state (typing, scrolling) is theirs.
    pub(crate) phone: PhoneState,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            time: SaveTime::default(),
            play_seconds: 0,
            chapter: 0,
            locked: false,
            origin: 0,
            flags_a: [0; 50],
            flags_b: [0; 100],
            words_a: [0; 600],
            words_b: [0; 3000],
            thread: SavedThread::default(),
            sound: [SoundList::default(); 3],
            phone: PhoneState::default(),
        }
    }
}

const MAGIC: [u8; 4] = *b"S0SL";
const HEADER: usize = 20;
/// Bound of an unpacked entry: every word at its longest varint, the phone's messages too.
const MAX_RAW: usize = 150
    + 5 * (3600 + 42 + 3 * 101)
    + 5 * (2 + 2 * MAX_MEMBERS + MAX_MESSAGES * (5 + 2 * MAX_MEMBERS) + 8 + 2 * MAX_REPLIES);

/// Offset of the lock byte in a blob: after the magic, the version and 15 header bytes.
const LOCK_AT: usize = 5 + 15;

/// The plain header of a blob: what the save menu shows, readable without unpacking.
fn write_header(info: &SlotInfo) -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[0..2].copy_from_slice(&info.time.year.to_le_bytes());
    h[2] = info.time.month;
    h[3] = info.time.day;
    h[4] = info.time.hour;
    h[5] = info.time.minute;
    h[6] = info.time.second;
    h[7..11].copy_from_slice(&info.play_seconds.to_le_bytes());
    h[11..15].copy_from_slice(&info.chapter.to_le_bytes());
    h[15] = u8::from(info.locked);
    h[16..20].copy_from_slice(&info.origin.to_le_bytes());
    h
}

/// Protects a slot blob or not, in place (0x47A380 then 0x47A280's checksum).
pub(crate) fn set_locked(blob: &mut [u8], locked: bool) {
    blob[LOCK_AT] = u8::from(locked);
    codec::reseal(blob);
}

impl Entry {
    /// Encodes the entry into `out` as a slot written at `time` by `origin`, using `raw` as
    /// scratch; returns the slot's header.
    pub(crate) fn encode(
        &self,
        time: SaveTime,
        origin: u32,
        raw: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) -> SlotInfo {
        let info = SlotInfo {
            status: SlotStatus::Saved,
            time,
            play_seconds: self.play_seconds,
            chapter: self.chapter,
            locked: self.locked,
            origin,
        };
        raw.clear();
        let mut w = Writer::new(raw);
        w.bytes(&self.flags_a);
        w.bytes(&self.flags_b);
        w.ints(&self.words_a);
        w.ints(&self.words_b);
        let t = &self.thread;
        w.ints(&[
            t.exec_pri,
            t.group,
            t.wait,
            t.param,
            t.savepoint,
            t.loop_count,
            t.loop_label,
            t.ret_count,
        ]);
        w.ints(&t.ret_id);
        w.ints(&t.ret_buf);
        w.int(t.buffer);
        w.ints(&t.vars);
        w.int(t.page);
        for list in &self.sound {
            w.uint(list.len);
            for record in &list.records {
                w.ints(record);
            }
        }
        write_phone(&mut w, &self.phone);
        codec::seal(MAGIC, &write_header(&info), raw, out);
        info
    }

    /// Decodes a blob into `self`, using `raw` as scratch. On error `self` is unspecified.
    pub(crate) fn decode(&mut self, blob: &[u8], raw: &mut Vec<u8>) -> Result<(), SaveError> {
        let h = codec::open(MAGIC, HEADER, MAX_RAW, blob, raw)?;
        let info = parse_header(h);
        self.time = info.time;
        self.play_seconds = info.play_seconds;
        self.chapter = info.chapter;
        self.locked = info.locked;
        self.origin = info.origin;
        let mut r = Reader::new(raw);
        r.fill(&mut self.flags_a)?;
        r.fill(&mut self.flags_b)?;
        r.ints(&mut self.words_a)?;
        r.ints(&mut self.words_b)?;
        let t = &mut self.thread;
        for word in [
            &mut t.exec_pri,
            &mut t.group,
            &mut t.wait,
            &mut t.param,
            &mut t.savepoint,
            &mut t.loop_count,
            &mut t.loop_label,
            &mut t.ret_count,
        ] {
            *word = r.int()?;
        }
        r.ints(&mut t.ret_id)?;
        r.ints(&mut t.ret_buf)?;
        t.buffer = r.int()?;
        r.ints(&mut t.vars)?;
        t.page = r.int()?;
        for list in &mut self.sound {
            list.len = r.uint()?;
            for record in &mut list.records {
                r.ints(record)?;
            }
        }
        read_phone(&mut r, &mut self.phone)?;
        r.finish()
    }
}

/// What a slot blob says of itself, after checking it whole.
pub(crate) fn info(blob: &[u8]) -> Result<SlotInfo, SaveError> {
    Ok(parse_header(codec::header(MAGIC, HEADER, blob)?))
}

fn parse_header(h: &[u8]) -> SlotInfo {
    let u32_at = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
    SlotInfo {
        status: SlotStatus::Saved,
        time: SaveTime {
            year: u16::from_le_bytes([h[0], h[1]]),
            month: h[2],
            day: h[3],
            hour: h[4],
            minute: h[5],
            second: h[6],
        },
        play_seconds: u32_at(7),
        chapter: u32_at(11),
        locked: h[15] & 1 != 0,
        origin: u32_at(16),
    }
}

fn write_members(w: &mut Writer, members: &[Member]) {
    // Lossless: at most MAX_MEMBERS.
    w.uint(members.len() as u32);
    for m in members {
        w.int(m.id);
        w.uint(u32::from(m.active));
    }
}

fn read_members(r: &mut Reader, members: &mut [Member; MAX_MEMBERS]) -> Result<u8, SaveError> {
    let n = r.uint()? as usize;
    let slots = members.get_mut(..n).ok_or(SaveError::Corrupt)?;
    for m in slots {
        m.id = r.int()?;
        m.active = r.uint()? != 0;
    }
    // Lossless: at most MAX_MEMBERS.
    Ok(n as u8)
}

fn kind_word(kind: MessageKind) -> i32 {
    match kind {
        MessageKind::Text => 0,
        MessageKind::Stamp => 1,
        MessageKind::Gap => 2,
        MessageKind::Unknown(k) => k,
    }
}

fn write_phone(w: &mut Writer, p: &PhoneState) {
    w.int(p.me);
    write_members(w, &p.members[..usize::from(p.member_count)]);
    // Lossless: at most MAX_MESSAGES.
    w.uint(p.messages.len() as u32);
    for m in &p.messages {
        w.int(m.sender);
        w.uint(u32::from(m.mine));
        w.int(kind_word(m.kind));
        w.int(m.content);
        write_members(w, &m.members[..usize::from(m.member_count)]);
    }
    match &p.conversation {
        None => w.uint(0),
        Some(c) => {
            w.uint(1);
            w.uint(u32::from(c.buffer));
            w.uint(u32::from(c.label));
            w.int(c.sender);
            w.int(c.mode);
            w.uint(u32::from(c.reply_count));
            for reply in &c.replies[..usize::from(c.reply_count)] {
                w.int(reply.text);
                w.uint(u32::from(reply.label));
            }
        }
    }
}

fn read_phone(r: &mut Reader, p: &mut PhoneState) -> Result<(), SaveError> {
    let small = |v: u32| u8::try_from(v).map_err(|_| SaveError::Corrupt);
    let word = |v: u32| u16::try_from(v).map_err(|_| SaveError::Corrupt);
    p.me = r.int()?;
    p.member_count = read_members(r, &mut p.members)?;
    let n = r.uint()? as usize;
    if n > MAX_MESSAGES {
        return Err(SaveError::Corrupt);
    }
    p.messages.clear();
    for _ in 0..n {
        let sender = r.int()?;
        let mine = r.uint()? != 0;
        let kind = match r.int()? {
            0 => MessageKind::Text,
            1 => MessageKind::Stamp,
            2 => MessageKind::Gap,
            k => MessageKind::Unknown(k),
        };
        let content = r.int()?;
        let mut members = [Member::default(); MAX_MEMBERS];
        let member_count = read_members(r, &mut members)?;
        p.messages.push(Message {
            sender,
            mine,
            kind,
            content,
            members,
            member_count,
        });
    }
    p.conversation = match r.uint()? {
        0 => None,
        1 => {
            let mut c = Conversation {
                buffer: small(r.uint()?)?,
                label: word(r.uint()?)?,
                sender: r.int()?,
                mode: r.int()?,
                ..Conversation::default()
            };
            c.reply_count = small(r.uint()?)?;
            let replies = c
                .replies
                .get_mut(..usize::from(c.reply_count))
                .ok_or(SaveError::Corrupt)?;
            for reply in replies {
                *reply = Reply {
                    text: r.int()?,
                    label: word(r.uint()?)?,
                };
            }
            Some(c)
        }
        _ => return Err(SaveError::Corrupt),
    };
    Ok(())
}
