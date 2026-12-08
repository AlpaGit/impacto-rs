//! The save system of STEINS;GATE 0 as `Game.exe` runs it, with our own storage format.
//!
//! The game keeps three things in `SAVEDATA.DAT` (0x8E4020 bytes; functions 0x478EE0 to
//! 0x47A730):
//! - system data (0x3820 bytes at 0x199FF30): what outlives a playthrough, flags 800-1199
//!   and 3680-3999, `$W[1600..2100)`, the settings, the lines read, CG, TIPS and music
//!   unlocks and the order of the quick saves;
//! - a working copy of the scene (0x7DA0 bytes at 0x2283F50), refreshed at each save point
//!   by `SaveMemory` (0x479920): flags 400-799 and 2400-3199, `$W[1000..1600)` and
//!   `$W[4300..7300)`, the main thread's call stack and the return id it resumes at;
//! - 48 normal slots (the player picks one) and 48 quick slots (filled by the automatic
//!   and quick saves, the oldest unlocked one overwritten), each a working copy with a date
//!   and a thumbnail.
//!
//! The host stores bytes, one blob for the system data and one per slot, in a compact
//! versioned format (see `codec`), so a PC writes files, Android app storage and the web
//! IndexedDB or OPFS. Thumbnails stay with the host, which [`VmEvent::SlotWritten`] tells
//! when to capture one. The storage requests of the scripts (probe, read, write) wait for
//! the host once [`Vm::set_host_storage`] is on; otherwise the data lives in memory only.
//!
//! [`VmEvent::SlotWritten`]: crate::VmEvent::SlotWritten

mod codec;
mod entry;
mod ops;
mod system;

pub(crate) use entry::Entry;
use system::SystemData;

use crate::script::ScriptId;
use crate::vars;
use crate::vm::{Vm, thread_index};

/// Slots of each kind.
pub const SLOTS: usize = 48;
/// Bytes of [`ConfigBytes`].
pub const CONFIG_LEN: usize = 100;

/// The two sets of slots, by the game's numbers (`$W[3724]`, 0x479330).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveKind {
    /// Type 1, `fsave` (0x1E13B50): the slot the player picks in the save screen.
    Normal,
    /// Type 2, `msave` (0x19A3750): automatic and quick saves.
    Quick,
}

impl SaveKind {
    pub fn from_game(kind: i32) -> Option<Self> {
        match kind {
            1 => Some(Self::Normal),
            2 => Some(Self::Quick),
            _ => None,
        }
    }

    pub fn game(self) -> i32 {
        match self {
            Self::Normal => 1,
            Self::Quick => 2,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Normal => 0,
            Self::Quick => 1,
        }
    }
}

/// Local date and time from the host's clock; the game reads `GetLocalTime` when it writes a
/// slot (0x4792C0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// The first word of a slot (0x479360).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotStatus {
    Empty,
    Saved,
    /// The bytes the host gave do not check out; the game says "corrupted data".
    Broken,
}

/// What the save screens show of a slot (header of a game entry, read at 0x4556B0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotInfo {
    pub status: SlotStatus,
    pub time: SaveTime,
    /// `$W[4304]` (+0x10): seconds played, the engine adding one every 60 frames up to
    /// 999:59:59 (0x48A9F6).
    pub play_seconds: u32,
    /// `$W[4300]` (+0x14): the chapter; the screen shows text `2 * chapter + 1` of system
    /// text table 1, and chapter 0 past 20.
    pub chapter: u32,
    /// Protected from overwriting (+0x1C bit 0): a quick save never replaces it, and while
    /// every quick slot is locked no automatic save happens (0x479090).
    pub locked: bool,
    /// What wrote it (+0x24): 0 a quick save or the save screen, 1 `AutoSave(0)` or
    /// `AutoSave(20)`, 2 the save before a choice (`Select`), 3 `AutoSave(1)` or
    /// `AutoSave(21)`. Loading it keeps the same automatic save from happening again at once
    /// (`$W[2112]`).
    pub origin: u32,
}

impl SlotInfo {
    pub const EMPTY: Self = Self {
        status: SlotStatus::Empty,
        time: SaveTime {
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
        },
        play_seconds: 0,
        chapter: 0,
        locked: false,
        origin: 0,
    };
}

/// What the scripts ask of storage (`Save` 80, 70 and 30 or 60, then 81, 71, 31 or 61 to
/// wait): see [`Vm::set_host_storage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageRequest {
    /// Is there save data? Answer [`StorageStatus::OK`] or [`StorageStatus::NO_DATA`].
    Probe,
    /// Give the stored blobs with [`Vm::load_system_bytes`] and [`Vm::load_slot_bytes`].
    Read,
    /// Store [`Vm::system_bytes`] and the slots [`Vm::take_dirty`] names.
    Write,
}

/// The answer to a [`StorageRequest`], in the game's codes, which the scripts branch on
/// (`Game.exe` 0x477440, 0x4776B0 and 0x4778A0, statuses mapped by the table at 0x477594).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageStatus(pub u8);

impl StorageStatus {
    pub const OK: Self = Self(0);
    /// Probe: no save data yet; the start script then creates it.
    pub const NO_DATA: Self = Self(2);
    /// Any other failure; the scripts show an error.
    pub const FAILED: Self = Self(255);
}

/// Why a blob cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("not save data of this format")]
    NotASave,
    #[error("save data of version {0}, unknown to this build")]
    Version(u8),
    #[error("save data damaged (checksum)")]
    Checksum,
    #[error("save data cut short")]
    Truncated,
    #[error("save data inconsistent")]
    Corrupt,
}

/// The settings as the system data keeps them (`Game.exe` system data +0x8AC to +0x910),
/// the layout the options screen converts from and to. Offsets in [`config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigBytes(pub [u8; CONFIG_LEN]);

/// Offsets in [`ConfigBytes`], each with the game global it holds; one byte each unless
/// said otherwise.
pub mod config {
    /// u16 LE, 0x2EE7684.
    pub const TEXT_SPEED: usize = 0x00;
    /// u16 LE, 0x2EE7688: what auto mode takes off a `KeyWait` counter each frame.
    pub const AUTO_SPEED: usize = 0x02;
    /// Six volumes: 0x2EE766C, 0x2EE7670, 0x2EE7674, 0x2EE7678, 0x2EE767C, 0x2EE7680.
    pub const VOLUMES: usize = 0x04;
    /// 0x2EE768C, 0x2EE7690, then 0x2EE7694 ([`AUTO_SAVE`]), 0x2EE7698, 0x2EE76A4,
    /// 0x2EE76A0, 0x2EE76A8 and 0x2EE769C, in this order.
    pub const OPTIONS: usize = 0x0A;
    /// 0x2EE7694: automatic quick saves, 0 never, bit 0 at events, bit 1 at scenes.
    pub const AUTO_SAVE: usize = 0x0C;
    /// 33 bytes, voice on per character (0x2EE5538, a word each).
    pub const VOICE_ON: usize = 0x12;
    /// 33 bytes, voice volume per character (0x2EE55C0).
    pub const VOICE_VOLUME: usize = 0x33;
    /// 0x2EE76AC, 0x2EE76B0, then 0x2EE76B4 ([`TIPS_NOTIFICATION`]), 0x2EE76B8, 0x2EE76C0
    /// and 0x2EE76D0.
    pub const EXTRA: usize = 0x54;
    /// 0x2EE76B4: announce TIPS as they unlock.
    pub const TIPS_NOTIFICATION: usize = 0x56;
    /// u32 LE, 0x2EE76BC.
    pub const WORD_76BC: usize = 0x5C;
    /// u32 LE, 0x2EE76CC.
    pub const WORD_76CC: usize = 0x60;
}

impl Default for ConfigBytes {
    /// The defaults `SystemDataReset` sets (`Game.exe` 0x491A00). The 33rd voice entries are
    /// not reset there and stay 0.
    fn default() -> Self {
        let mut b = [0; CONFIG_LEN];
        b[config::TEXT_SPEED..][..2].copy_from_slice(&0x300u16.to_le_bytes());
        b[config::AUTO_SPEED..][..2].copy_from_slice(&0x300u16.to_le_bytes());
        b[config::VOLUMES..][..6].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x1E, 0x40]);
        b[config::OPTIONS..][..8].copy_from_slice(&[1, 0, 3, 1, 0, 1, 0, 0xFF]);
        b[config::VOICE_ON..][..32].fill(1);
        b[config::VOICE_VOLUME..][..32].fill(128);
        b[config::EXTRA..][..6].copy_from_slice(&[0x30, 0, 1, 0, 0x80, 0]);
        b[config::WORD_76BC..][..4].copy_from_slice(&1u32.to_le_bytes());
        Self(b)
    }
}

impl ConfigBytes {
    pub fn auto_speed(&self) -> u16 {
        u16::from_le_bytes([self.0[config::AUTO_SPEED], self.0[config::AUTO_SPEED + 1]])
    }

    pub fn set_auto_speed(&mut self, speed: u16) {
        self.0[config::AUTO_SPEED..][..2].copy_from_slice(&speed.to_le_bytes());
    }

    pub fn auto_save(&self) -> u8 {
        self.0[config::AUTO_SAVE]
    }

    pub fn tips_notification(&self) -> bool {
        self.0[config::TIPS_NOTIFICATION] != 0
    }

    /// Voice switch `i` of the settings (0x2EE5538), `None` past the 33 saved.
    pub fn voice_on(&self, i: usize) -> Option<bool> {
        (i < 33).then(|| self.0[config::VOICE_ON + i] == 1)
    }

    /// 0x2EE76B0: a line without a voice stops the one still playing (`Mes`, 0x47C2E4).
    pub fn cuts_voices(&self) -> bool {
        self.0[config::EXTRA + 1] == 1
    }

    /// 0x2EE768C: auto mode waits for a line's voice to end (`Mes`, 0x47C11F).
    pub fn auto_waits_voice(&self) -> bool {
        self.0[config::OPTIONS] == 1
    }

    /// 0x2EE7690: what the skip mode skips, 0 read text and 1 all; the play mode keeps it
    /// plus one ([`Vm::play_mode`](crate::Vm::play_mode)).
    pub fn skip_kind(&self) -> u8 {
        self.0[config::OPTIONS + 1]
    }

    /// 0x2EE76D0: the directions also advance messages (0x489E7E: custom button 40
    /// instead of 23).
    pub fn directions_advance(&self) -> bool {
        self.0[config::EXTRA + 5] != 0
    }

    /// 0x2EE76BC, which flag 1920 follows each frame (0x489E3F).
    pub fn word_76bc(&self) -> u32 {
        let at = config::WORD_76BC;
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }
}

/// Blobs changed since the host last asked: the system data, and a bit per slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dirty {
    pub system: bool,
    pub normal: u64,
    pub quick: u64,
}

impl Dirty {
    /// The slots of `kind` that changed; a slot now empty is one to delete.
    pub fn slots(&self, kind: SaveKind) -> impl Iterator<Item = usize> {
        let bits = match kind {
            SaveKind::Normal => self.normal,
            SaveKind::Quick => self.quick,
        };
        (0..SLOTS).filter(move |i| bits >> i & 1 == 1)
    }

    fn mark(&mut self, kind: SaveKind, slot: usize) {
        match kind {
            SaveKind::Normal => self.normal |= 1 << slot,
            SaveKind::Quick => self.quick |= 1 << slot,
        }
    }
}

/// A slot: its header for the screens and its blob, as stored.
struct Slot {
    info: SlotInfo,
    blob: Vec<u8>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            info: SlotInfo::EMPTY,
            blob: Vec::new(),
        }
    }
}

/// A storage request waiting for the host.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    pub(crate) answer: Option<u8>,
}

/// Everything the save system holds, allocated once with the VM (about 20 KB, plus the
/// blobs of the slots in use).
pub(crate) struct Saves {
    pub(crate) system: SystemData,
    pub(crate) working: Entry,
    slots: [[Slot; SLOTS]; 2],
    /// The system data as `Save(0)` last encoded it (the game's buffer at 0x199FF30).
    system_image: Vec<u8>,
    /// Scratch for encoding and decoding, kept to reuse its capacity.
    raw: Vec<u8>,
    /// Return id the main thread resumes at (`Game.exe` 0xDDE0E8).
    pub(crate) savepoint: i32,
    pub(crate) time: SaveTime,
    pub(crate) host_storage: bool,
    pub(crate) pending: Option<Pending>,
    dirty: Dirty,
    /// Where `Tips(0)` registered the TIPS table: buffer and address (0x458CB0).
    pub(crate) tips_table: Option<(usize, u32)>,
    /// Frames toward the next second of play time (0x2EE7658).
    pub(crate) second_frames: u32,
}

impl Default for Saves {
    fn default() -> Self {
        Self {
            system: SystemData::default(),
            working: Entry::default(),
            slots: std::array::from_fn(|_| std::array::from_fn(|_| Slot::default())),
            system_image: Vec::new(),
            raw: Vec::new(),
            savepoint: 0,
            time: SaveTime::default(),
            host_storage: false,
            pending: None,
            dirty: Dirty::default(),
            tips_table: None,
            second_frames: 0,
        }
    }
}

impl Saves {
    fn slot(&self, kind: SaveKind, index: usize) -> Option<&Slot> {
        self.slots[kind.index()].get(index)
    }

    /// Writes the working copy into a slot (0x47A030, 0x47A300, 0x47A280 and 0x479D90's
    /// tail): stamped with the host's time, `origin` at +0x24.
    pub(crate) fn write_slot(&mut self, kind: SaveKind, index: usize, origin: u32) {
        let slot = &mut self.slots[kind.index()][index];
        // The game stamps the slot, not the working copy.
        slot.info = self
            .working
            .encode(self.time, origin, &mut self.raw, &mut slot.blob);
        self.dirty.mark(kind, index);
    }

    /// The quick save (0x479D90): the first empty slot in the order list, else the oldest
    /// one not locked; it moves to the front of the list. `None` when every slot is locked.
    pub(crate) fn write_quick(&mut self, origin: u32) -> Option<usize> {
        let order = &mut self.system.quick_order;
        let quick = &self.slots[SaveKind::Quick.index()];
        let position = order
            .iter()
            .position(|&s| quick[usize::from(s)].info.status == SlotStatus::Empty)
            .or_else(|| {
                order
                    .iter()
                    .rposition(|&s| !quick[usize::from(s)].info.locked)
            })?;
        let slot = order[position];
        order.copy_within(..position, 1);
        order[0] = slot;
        self.write_slot(SaveKind::Quick, usize::from(slot), origin);
        Some(usize::from(slot))
    }

    /// Every quick slot is locked (0x479090), so no automatic save happens.
    pub(crate) fn quick_all_locked(&self) -> bool {
        self.slots[SaveKind::Quick.index()]
            .iter()
            .all(|s| s.info.locked)
    }

    /// Copies a slot into the working copy (0x4794D0); an empty or damaged slot gives a
    /// cleared one, as the game copies the zeros or the damage.
    pub(crate) fn read_slot(&mut self, kind: SaveKind, index: usize) {
        let slot = &self.slots[kind.index()][index];
        if slot.info.status != SlotStatus::Saved {
            self.working = Entry::default();
            return;
        }
        if let Err(e) = self.working.decode(&slot.blob, &mut self.raw) {
            // INVARIANT: a Saved slot's blob was encoded here or checked whole on arrival;
            // only a decoder bug lands here.
            tracing::error!(?kind, index, %e, "a checked save slot does not decode");
            self.working = Entry::default();
        }
    }

    /// Deletes every slot (0x479250).
    pub(crate) fn clear_slots(&mut self) {
        for (k, kind) in [SaveKind::Normal, SaveKind::Quick].into_iter().enumerate() {
            for (i, slot) in self.slots[k].iter_mut().enumerate() {
                if slot.info.status != SlotStatus::Empty {
                    *slot = Slot::default();
                    self.dirty.mark(kind, i);
                }
            }
        }
        self.system.quick_order = std::array::from_fn(|i| i as u8);
    }

    pub(crate) fn encode_system(&mut self, flags: &[u8], globals: &[i32]) {
        self.system
            .encode(flags, globals, &mut self.raw, &mut self.system_image);
        self.dirty.system = true;
    }

    /// Parses the system image into the VM (0x47A3E0); false if it does not check out.
    pub(crate) fn decode_system(&mut self, flags: &mut [u8], globals: &mut [i32]) -> bool {
        match SystemData::decode(&self.system_image, flags, globals, &mut self.raw) {
            Ok(data) => {
                self.system = data;
                true
            }
            Err(e) => {
                tracing::warn!(%e, "system data refused");
                false
            }
        }
    }
}

/// The host's side of the save system.
impl Vm {
    /// A slot as the save screens show it; `None` past the last slot.
    pub fn slot(&self, kind: SaveKind, index: usize) -> Option<SlotInfo> {
        Some(self.saves.slot(kind, index)?.info)
    }

    /// The bytes to store for a slot, `None` when it is empty (delete what was stored).
    pub fn slot_bytes(&self, kind: SaveKind, index: usize) -> Option<&[u8]> {
        let slot = self.saves.slot(kind, index)?;
        (slot.info.status != SlotStatus::Empty).then_some(&slot.blob[..])
    }

    /// Gives back the stored bytes of a slot, during a [`StorageRequest::Read`]. Bytes that
    /// do not check out leave the slot [`SlotStatus::Broken`], as the game marks a slot whose
    /// checksum fails (0x478F80).
    ///
    /// # Errors
    /// Why the bytes were refused; the slot is then broken. Past the last slot nothing
    /// changes and the error is [`SaveError::Corrupt`].
    pub fn load_slot_bytes(
        &mut self,
        kind: SaveKind,
        index: usize,
        bytes: &[u8],
    ) -> Result<(), SaveError> {
        let slot = self.saves.slots[kind.index()]
            .get_mut(index)
            .ok_or(SaveError::Corrupt)?;
        slot.blob.clear();
        slot.blob.extend_from_slice(bytes);
        match entry::info(bytes) {
            Ok(info) => {
                slot.info = info;
                Ok(())
            }
            Err(e) => {
                slot.info = SlotInfo {
                    status: SlotStatus::Broken,
                    ..SlotInfo::EMPTY
                };
                Err(e)
            }
        }
    }

    /// Protects a slot or not (0x47A380, from the save screen). The game also marks an empty
    /// slot saved this way; here an empty or broken slot stays as it is.
    pub fn set_slot_locked(&mut self, kind: SaveKind, index: usize, locked: bool) {
        let saves = &mut *self.saves;
        let Some(slot) = saves.slots[kind.index()].get_mut(index) else {
            return;
        };
        if slot.info.status != SlotStatus::Saved || slot.info.locked == locked {
            return;
        }
        entry::set_locked(&mut slot.blob, locked);
        slot.info.locked = locked;
        saves.dirty.mark(kind, index);
    }

    /// Quick slots from the most recent (0x2ED0700); the quick load screen lists them so.
    pub fn quick_order(&self) -> &[u8; SLOTS] {
        &self.saves.system.quick_order
    }

    /// Every quick slot is locked (0x479090): no automatic save can happen.
    pub fn quick_saves_locked(&self) -> bool {
        self.saves.quick_all_locked()
    }

    /// The system data as the scripts last saved it (`Save(0)`), to store; empty before.
    pub fn system_bytes(&self) -> &[u8] {
        &self.saves.system_image
    }

    /// Gives back the stored system data, during a [`StorageRequest::Read`]; the scripts
    /// then read it (`Save(4)`) and show an error if it does not check out.
    pub fn load_system_bytes(&mut self, bytes: &[u8]) {
        self.saves.system_image.clear();
        self.saves.system_image.extend_from_slice(bytes);
    }

    /// With host storage on, the scripts' storage requests become [`VmEvent::Storage`] and
    /// wait for [`Vm::storage_done`]. Off (the default), save data lives in memory: a probe
    /// finds none and every write succeeds.
    ///
    /// [`VmEvent::Storage`]: crate::VmEvent::Storage
    pub fn set_host_storage(&mut self, on: bool) {
        self.saves.host_storage = on;
    }

    /// Answers the storage request of the last [`VmEvent::Storage`]; the script waiting for
    /// it goes on at its next frame. Ignored when no request waits.
    ///
    /// [`VmEvent::Storage`]: crate::VmEvent::Storage
    pub fn storage_done(&mut self, status: StorageStatus) {
        if let Some(pending) = &mut self.saves.pending {
            pending.answer = Some(status.0);
        }
    }

    /// What changed since the last call: write these blobs, delete the slots now empty.
    pub fn take_dirty(&mut self) -> Dirty {
        std::mem::take(&mut self.saves.dirty)
    }

    /// The host's local time, stamped on the slots written from now on.
    pub fn set_local_time(&mut self, time: SaveTime) {
        self.saves.time = time;
    }

    pub fn config(&self) -> &ConfigBytes {
        &self.saves.system.config
    }

    /// Changes the settings (the options screen); saved with the next system data.
    pub fn set_config(&mut self, config: ConfigBytes) {
        self.saves.system.config = config;
    }

    /// CG `cg` has been seen (`SetEVflag`), for the gallery.
    pub fn cg_seen(&self, cg: usize) -> bool {
        bit(&self.saves.system.cgs, cg)
    }

    /// Music track `track` has played, for the music mode.
    pub fn track_heard(&self, track: usize) -> bool {
        self.saves.system.tracks.get(track).is_some_and(|&b| b != 0)
    }

    /// State bit `state` of a TIP (0x45CC80): 0 unlocked, 1 seen in a list, 2 read.
    pub fn tip_state(&self, tip: usize, state: usize) -> bool {
        state < 3 && bit(&self.saves.system.tips, tip * 3 + state)
    }

    /// Sets a state bit of a TIP (0x45CD40), from the TIPS screen; saved with the next
    /// system data. False past the last TIP.
    pub fn set_tip_state(&mut self, tip: usize, state: usize) -> bool {
        state < 3 && set_bit(&mut self.saves.system.tips, tip * 3 + state)
    }

    /// TIPS unlocked and not yet looked at, oldest first.
    pub fn new_tips(&self) -> &[u16] {
        let s = &self.saves.system;
        &s.new_tips[..s.new_tips_len]
    }

    /// A line has been read (shown to its end), for skipping read text.
    pub fn line_read(&self, script: ScriptId, line: u16) -> bool {
        self.saves.system.read.get(script.0, line)
    }

    /// The TIPS table `Tips(0)` registered: the script buffer holding its strings and its
    /// bytes from the label on.
    pub fn tips_table(&self) -> Option<(u8, &[u8])> {
        let (buffer, at) = self.saves.tips_table?;
        let bytes = self.buffers.get(buffer)?.script.as_ref()?.bytes();
        // Lossless: buffers are below MAX_BUFFERS.
        Some((buffer as u8, bytes.get(at as usize..)?))
    }

    /// `SaveMemory` (0x479920): the working copy takes the scene's state.
    pub(crate) fn save_memory(&mut self) {
        let e = &mut self.saves.working;
        e.time = SaveTime::default();
        e.locked = false;
        e.origin = 0;
        e.play_seconds = self.globals[vars::SW_PLAYTIME] as u32;
        e.chapter = self.globals[vars::SW_CHAPTER] as u32;
        e.flags_a.copy_from_slice(&self.flags[entry::FLAGS_A]);
        e.flags_b.copy_from_slice(&self.flags[entry::FLAGS_B]);
        e.words_a.copy_from_slice(&self.globals[entry::WORDS_A]);
        e.words_b.copy_from_slice(&self.globals[entry::WORDS_B]);
        e.phone.clone_from(&self.phone.state);
        e.thread = entry::SavedThread::default();
        // The main thread, if it is a scene's: group 5, 6 or 7 (0x479A00).
        let main = thread_index(self.globals[vars::SW_MAINTHREAD], self.threads.len());
        if let Some(t) = main.map(|t| &self.threads[t].words) {
            use crate::vm::word;
            if (5..=7).contains(&t[word::GROUP]) {
                let s = &mut e.thread;
                s.exec_pri = t[word::EXEC_PRI];
                s.group = t[word::GROUP];
                s.wait = t[word::WAIT_COUNT];
                s.param = t[word::SCR_PARAM];
                s.savepoint = self.saves.savepoint;
                s.loop_count = t[word::LOOP_COUNT];
                s.loop_label = t[word::LOOP_LABEL];
                s.ret_count = t[word::RET_COUNT];
                s.ret_id.copy_from_slice(&t[word::RET_ID..word::RET_ID + 8]);
                s.ret_buf
                    .copy_from_slice(&t[word::RET_BUF..word::RET_BUF + 8]);
                s.buffer = t[word::SCR_BUF];
                s.vars.copy_from_slice(&t[word::VARS..word::VARS + 16]);
                s.page = t[word::PAGE];
            }
        }
    }
}

fn bit(bytes: &[u8], i: usize) -> bool {
    bytes.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1)
}

pub(crate) fn set_bit(bytes: &mut [u8], i: usize) -> bool {
    match bytes.get_mut(i / 8) {
        Some(b) => {
            *b |= 1 << (i % 8);
            true
        }
        None => false,
    }
}
