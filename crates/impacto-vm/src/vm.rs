//! The machine: script memory, script buffers, threads and their scheduling, as `Game.exe`
//! does them (impacto's `vm.cpp` and `thread.cpp` as a map).
//!
//! Everything is allocated by [`Vm::new`]: running a frame allocates nothing, except when a
//! script is loaded into a buffer whose previous script was smaller.

use std::error::Error as StdError;

use crate::decode::{DecodeError, Instruction, Op, Operand, decode};
use crate::event::{Input, VmEvent};
use crate::expr::{self, ExprError};
use crate::script::{Script, ScriptError, ScriptId};
use crate::vars;

/// Script buffers: the start script runs in buffer 0, system scripts are loaded in others.
pub const MAX_BUFFERS: usize = 16;
pub const MAX_THREADS: usize = 100;
pub const MAX_GROUPS: usize = 12;
/// Dialogue pages (message windows).
pub const MAX_PAGES: usize = 4;
pub(crate) const MAX_CHOICES: usize = 16;
pub(crate) const CALL_STACK: usize = 8;
/// Instructions a thread may run in one frame before it counts as stuck in a loop.
const STEP_LIMIT: u32 = 1_000_000;

/// A thread is a record of 32-bit words that scripts read and write with `$T[i]`,
/// `MemberWrite` and `CopyThreadWork`, laid out as in `Game.exe`: records of 0x150 bytes in
/// one array from 0x2EDCE78, an index past a record reaching the next records.
///
/// impacto's `ThreadMemberOffset` puts the script buffer in word 5 and the address in word 8;
/// the game keeps the group in word 5 (`CreateThread`, 0x47FAFA), the thread id in 28 and
/// the buffer in 29 (0x47FB00), its code pointer in 83 (0x47F0F2).
pub(crate) mod word {
    pub const FLAGS: usize = 0;
    pub const EXEC_PRI: usize = 4;
    pub const GROUP: usize = 5;
    pub const WAIT_COUNT: usize = 6;
    /// Where instructions answer and assignments copy their value ([`crate::expr::RESULT_WORD`]).
    pub const SCR_PARAM: usize = 7;
    pub const LOOP_COUNT: usize = 9;
    pub const LOOP_LABEL: usize = 10;
    pub const RET_COUNT: usize = 11;
    pub const RET_ID: usize = 12;
    pub const RET_BUF: usize = 20;
    pub const ID: usize = 28;
    pub const SCR_BUF: usize = 29;
    /// Draw order and what the thread draws (`Game.exe` 0x48C56F, 0x48BE50).
    pub const DRAW_PRI: usize = 32;
    pub const DRAW_TYPE: usize = 33;
    pub const VARS: usize = 47;
    /// Dialogue page of the thread's messages (`MesSetID`, `Game.exe` 0x47BA85); impacto
    /// keeps it outside the words.
    pub const PAGE: usize = 79;
    /// The game's pointer to the next instruction; its offset in the script here.
    pub const SCR_ADDR: usize = 83;
    pub const COUNT: usize = 84;
}

/// A thread's "pointer" as scripts see it: its id with the high bit set (`GetSelfPointer`,
/// `Game.exe` 0x4806F0).
pub(crate) fn thread_pointer(id: usize) -> i32 {
    // Lossless: ids are below MAX_THREADS.
    (id as u32 | 0x8000_0000) as i32
}

/// The thread a script's thread pointer names, if any (the game's 0x48C440 on a non-zero
/// pointer).
pub(crate) fn thread_index(pointer: i32, threads: usize) -> Option<usize> {
    let t = (pointer & 0x7FFF_FFFF) as usize;
    (pointer != 0 && t < threads).then_some(t)
}

/// The word `index` words after the start of record `thread`, if it is in a record.
fn record_word(threads: &[Thread], thread: usize, index: i32) -> Option<(usize, usize)> {
    let flat = i64::try_from(thread).ok()? * word::COUNT as i64 + i64::from(index);
    let flat = usize::try_from(flat).ok()?;
    let (t, w) = (flat / word::COUNT, flat % word::COUNT);
    (t < threads.len()).then_some((t, w))
}

/// The frame's message input (`Game.exe` 0x2EE5724, 0x2EE565C, 0x2EE572C).
#[derive(Clone, Copy)]
pub(crate) struct MessageInput {
    /// The player asked to go on this frame.
    pub(crate) advance: bool,
    /// Fast forward.
    pub(crate) skip: bool,
    /// What a `KeyWait` counter loses this frame; `NO_RATE` keeps it.
    pub(crate) rate: u32,
    /// Per page, the player asks to go on (0x2EE5780): fast forward, or the advance button
    /// unless the page's bit 4 says not.
    pub(crate) page_advance: [bool; MAX_PAGES],
}

impl Default for MessageInput {
    fn default() -> Self {
        Self {
            advance: false,
            skip: false,
            rate: NO_RATE,
            page_advance: [false; MAX_PAGES],
        }
    }
}

/// The game's rate words: none (the counter holds), fast forward, default auto speed.
pub(crate) const NO_RATE: u32 = 0xFFFF_1000;
pub(crate) const FAST_RATE: u32 = 0x3FFF_0000;

/// A thread the frame draws ([`Vm::draw_list`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawItem {
    pub thread: usize,
    /// Word 32: the order among the drawn threads.
    pub priority: i32,
    /// Word 33: what it draws (0x48BE50: 0 message window, 1 scene, 3 a fill of `colour`,
    /// 4 message pages, 10 system menu and title, 11 system message...).
    pub kind: i32,
    /// Word 47, the fill colour of type 3.
    pub colour: i32,
}

/// Thread and group state flags (impacto's `ThreadStateFlag`).
pub(crate) const TF_DESTROY: u32 = 0x0800_0000;
pub(crate) const TF_DISPLAY: u32 = 0x2000_0000;
pub(crate) const TF_PAUSE: u32 = 0x4000_0000;

/// Gives the VM the bytes of a script when an instruction loads one.
pub trait ScriptSource {
    type Error: StdError + Send + Sync + 'static;

    /// Appends script `id` to `buf`, which arrives empty and may already have capacity.
    ///
    /// # Errors
    /// Whatever prevents reading the script.
    fn read(&mut self, id: ScriptId, buf: &mut Vec<u8>) -> Result<(), Self::Error>;
}

/// An error of the running script: what went wrong, where, in which instruction.
#[derive(Debug, thiserror::Error)]
pub enum VmError {
    #[error("{script} at {at:#x}: {source}")]
    Decode {
        script: ScriptId,
        at: u32,
        source: DecodeError,
    },
    #[error("{script} at {at:#x}, {op}: {fault}")]
    Fault {
        script: ScriptId,
        at: u32,
        op: Op,
        fault: Fault,
    },
    #[error("cannot load {script}: {source}")]
    Load {
        script: ScriptId,
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("thread {thread} runs in buffer {buffer}, which holds no script")]
    EmptyBuffer { thread: usize, buffer: i32 },
    #[error(
        "thread {thread} ran {STEP_LIMIT} instructions in one frame without waiting ({script} at {at:#x})"
    )]
    Runaway {
        thread: usize,
        script: ScriptId,
        at: u32,
    },
}

/// What an instruction did wrong; [`VmError::Fault`] adds where.
#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error(transparent)]
    Expr(#[from] ExprError),
    #[error("label {0} does not exist")]
    BadLabel(u16),
    #[error("string {0} does not exist")]
    BadString(u16),
    #[error("return id {0} does not exist")]
    BadReturn(u16),
    #[error("script buffer {0} does not exist or holds no script")]
    BadBuffer(i32),
    #[error("thread group {0} does not exist")]
    BadGroup(i32),
    #[error("thread word {0} does not exist")]
    BadThreadWord(i32),
    #[error("dialogue page {0} does not exist")]
    BadPage(i32),
    #[error("script id {0} is negative")]
    BadScriptId(i32),
    #[error("thread {0:#x} does not exist")]
    BadThread(i32),
    #[error("call stack overflow")]
    CallStackOverflow,
    #[error("return with an empty call stack")]
    CallStackEmpty,
    #[error("all {MAX_THREADS} threads are in use")]
    NoFreeThread,
    #[error("more than {MAX_CHOICES} choices or messages")]
    TooManyItems,
    #[error("{what} {index} does not exist")]
    OutOfRange { what: &'static str, index: i32 },
    #[error("type {0} is decoded but not implemented: STEINS;GATE 0 on Windows does not run it")]
    Unsupported(u8),
    #[error("operand {0} has an unexpected kind (decoder and VM disagree)")]
    BadOperand(usize),
    #[error(transparent)]
    Script(#[from] ScriptError),
    #[error("cannot load {script}: {source}")]
    Load {
        script: ScriptId,
        source: Box<dyn StdError + Send + Sync>,
    },
    /// The thread this instruction created and ran at once failed.
    #[error("in the new thread: {0}")]
    Thread(Box<VmError>),
}

pub(crate) struct Thread {
    pub(crate) words: [i32; word::COUNT],
    pub(crate) group: u8,
    pub(crate) alive: bool,
}

impl Thread {
    fn new() -> Self {
        Self {
            words: [0; word::COUNT],
            group: 0,
            alive: false,
        }
    }

    pub(crate) fn flags(&self) -> u32 {
        self.words[word::FLAGS] as u32
    }

    pub(crate) fn buffer(&self) -> i32 {
        self.words[word::SCR_BUF]
    }

    pub(crate) fn set_buffer(&mut self, buffer: usize) {
        // Lossless: buffers are below MAX_BUFFERS.
        self.words[word::SCR_BUF] = buffer as i32;
    }

    pub(crate) fn ip(&self) -> u32 {
        self.words[word::SCR_ADDR] as u32
    }

    pub(crate) fn set_ip(&mut self, ip: u32) {
        self.words[word::SCR_ADDR] = ip as i32;
    }
}

/// Threads of a group, in creation order.
struct Group {
    state: u32,
    members: [u8; MAX_THREADS],
    len: usize,
}

/// A script being read for `ScriptLoad` or `LoadJump`. The game reads in the background and
/// the instruction waits at least one frame (0x47FBB0, 0x480700); here the bytes are read
/// when the load starts and take their place the next time the instruction runs.
pub(crate) struct Loading {
    pub(crate) bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Buffer {
    pub(crate) script: Option<Script>,
    pub(crate) id: Option<ScriptId>,
}

/// Where an item of a menu or backlog comes from: a string of a loaded script.
/// Keeps the string index rather than its byte offset so [`Vm::reload_scripts`] can swap in
/// another language's string table without breaking pending lines or choices.
#[derive(Clone, Copy)]
pub(crate) struct StringRef {
    pub(crate) buffer: u8,
    /// The script in the buffer when the item was added, to detect a replaced one.
    pub(crate) script: ScriptId,
    pub(crate) string: u16,
}

impl Default for StringRef {
    fn default() -> Self {
        Self {
            buffer: 0,
            script: ScriptId(0),
            string: 0,
        }
    }
}

/// Items of a menu being built, in a fixed array.
#[derive(Default)]
pub(crate) struct Items {
    pub(crate) items: [StringRef; MAX_CHOICES],
    pub(crate) len: usize,
}

impl Items {
    pub(crate) fn push(&mut self, item: StringRef) -> Result<(), Fault> {
        *self.items.get_mut(self.len).ok_or(Fault::TooManyItems)? = item;
        self.len += 1;
        Ok(())
    }

    pub(crate) fn as_slice(&self) -> &[StringRef] {
        &self.items[..self.len]
    }
}

/// The choice menu (`Sel` and `Select`).
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) choices: Items,
    pub(crate) picked: i32,
}

/// The system message box (`SystemMes`).
#[derive(Default)]
pub(crate) struct SystemBox {
    pub(crate) messages: Items,
    pub(crate) choices: Items,
    pub(crate) shown: bool,
}

/// What the presentation layer is showing, as far as the scripts wait for it.
#[derive(Default, Clone, Copy)]
pub(crate) struct Page {
    /// A line is shown and waits for the player.
    pub(crate) waiting: bool,
    /// Frame on which `Mes` started the waiting line: unless fast-forwarding (`message.skip`),
    /// `MesMain` waits at least one frame (`Game.exe` 0x47C620 state 1, Showing), so an
    /// advance press that ended an earlier wait cannot skip a new line.
    pub(crate) started_frame: u64,
    /// Its last present code forwards it by itself (0x19, 0x1A: kinds 4 and 5 of the page,
    /// 0x465BF0), after this wait of its own; no wait icon turns.
    pub(crate) forward: Option<u32>,
    /// What auto mode, or a forwarding line, waits before the line ends (0x2EE5730), in
    /// the rate's units.
    pub(crate) auto_wait: u32,
    /// The line's last present code (0x03, 0x08, 0x18, 0x19, 0x1A; 0 for none).
    pub(crate) end: u8,
    /// The line shown, for the backlog once its page is committed, and the lines the page
    /// keeps until then ([`crate::backlog`]).
    pub(crate) line: Option<crate::backlog::BacklogLine>,
    pub(crate) kept: [crate::backlog::BacklogLine; crate::backlog::KEPT_LINES],
    pub(crate) kept_len: u8,
}

/// Inputs and outputs of one frame, passed down to the instructions.
pub(crate) struct Ctx<'c, S, F> {
    pub(crate) scripts: &'c mut S,
    pub(crate) events: &'c mut F,
    /// The host's screens, if it has them ([`Vm::frame_with`]).
    pub(crate) native: Option<&'c mut dyn crate::native::NativeHost>,
}

/// What an instruction asks of the thread loop.
pub(crate) enum Flow {
    /// Run the next instruction (the instruction set the address).
    Next,
    /// Stop the thread for this frame, at the address the instruction set.
    Block,
    /// Stop the thread for this frame and run the same instruction again next frame.
    Retry,
}

/// The SC3 virtual machine. See the crate documentation for how a host drives it.
pub struct Vm {
    pub(crate) globals: Box<[i32]>,
    pub(crate) flags: Box<[u8]>,
    pub(crate) buffers: [Buffer; MAX_BUFFERS],
    pub(crate) threads: Box<[Thread]>,
    /// Free thread ids, the next one last: 0 to 99 in order, then the freed ones first, as
    /// the game's free list (0x48C460, 0x48BB70), so ids match the game's.
    free: [u8; MAX_THREADS],
    free_len: usize,
    groups: [Group; MAX_GROUPS],
    /// This frame's runnable threads, in run order (the game's table at 0x2EE51E8).
    run: [u8; MAX_THREADS],
    run_len: usize,
    /// The script `ScriptLoad` or `LoadJump` is reading, completed the next time it runs.
    pub(crate) loading: Option<Loading>,
    /// Counter of `KeyWait` (`Game.exe` 0x2ED14D4).
    pub(crate) key_wait: i32,
    /// The frame's message input as the game derives it from the pad.
    pub(crate) message: MessageInput,
    /// The save system, with the settings (auto mode speed...) and the unlocks.
    pub(crate) saves: Box<crate::save::Saves>,
    /// Effect asked for on each channel, or none (`Game.exe` 0x2ED16E0, a channel record
    /// every 0x98 bytes): a loop asked for again goes on.
    pub(crate) se_requests: [i32; crate::sound::SE_CHANNELS],
    /// The phone engine's data (`Phone`).
    pub(crate) phone: Box<crate::phone::Phone>,
    pub(crate) switch_value: i32,
    /// State of the C runtime's `rand()`, which the game's `$Rand` calls.
    pub(crate) rng: u32,
    pub(crate) frame: u64,
    /// This frame's input; waits take `advance` and `answer` so each serves once.
    pub(crate) input: Input,
    pub(crate) pages: [Page; MAX_PAGES],
    pub(crate) selection: Selection,
    pub(crate) system_box: SystemBox,
    /// Title menu mode last announced, to send [`VmEvent::TitleMenu`] once per mode.
    pub(crate) title_mode: i32,
    /// Title menu item chosen and frames since, until the choice takes effect.
    pub(crate) title_choice: Option<(i32, i32)>,
    /// Player channel of the movie the host plays, between `PlayMovie` and its end.
    pub(crate) movie_channel: Option<usize>,
    /// The host has shown the movie's first frame.
    pub(crate) movie_shown: bool,
    /// Per channel, `PlayMovie`'s cancel operand (0x2ED1380).
    pub(crate) movie_cancel: [bool; 2],
    /// The picture load in flight ([`Input::loading`]).
    pub(crate) picture_load: Option<crate::picture::PictureLoad>,
    /// `SetMesModeFormat`'s formats ([`Vm::mes_format`]).
    pub(crate) mes_formats: [Option<[u16; MES_FORMAT_WORDS]>; MES_FORMATS],
    /// `SetNGmoji`'s two glyph lists ([`Vm::ng_moji`]).
    pub(crate) ng_moji: [Vec<u16>; 2],
    /// `SetTextTable`'s tables: a script buffer and the string number entry 0 names
    /// (0x2EE6FEC, 0x2EE7014); none until a script sets one.
    pub(crate) text_tables: [Option<(u8, u16)>; TEXT_TABLES],
    /// The auto and skip modes (0x2EE56D8, [`Vm::play_mode`]).
    pub(crate) play_mode: u32,
    /// The line `Mes` showed last was read before (0x2EE56E0): the skip mode of read text
    /// goes past it.
    pub(crate) line_read: bool,
}

/// Text tables of `SetTextTable` (0x2EE6FEC to 0x2EE7014).
pub const TEXT_TABLES: usize = 10;
/// Message layout formats of `SetMesModeFormat` (0x17710D8, 0x30 bytes each), and their
/// words.
pub const MES_FORMATS: usize = 10;
pub const MES_FORMAT_WORDS: usize = 24;

impl Vm {
    /// Loads `start` into buffer 0 and creates the first thread at its label 0, as the
    /// engine does on boot. `seed` drives the scripts' random numbers.
    ///
    /// # Errors
    /// The start script cannot be read or is not a valid SC3 script.
    pub fn new<S: ScriptSource>(
        scripts: &mut S,
        start: ScriptId,
        seed: u32,
    ) -> Result<Self, VmError> {
        // Built once: 32 KB of script memory, 1 KB of flags, ~32 KB of threads.
        let mut vm = Self {
            globals: vec![0; vars::GLOBALS].into_boxed_slice(),
            flags: vec![0; vars::FLAGS / 8].into_boxed_slice(),
            buffers: Default::default(),
            threads: (0..MAX_THREADS).map(|_| Thread::new()).collect(),
            free: [0; MAX_THREADS],
            free_len: MAX_THREADS,
            groups: std::array::from_fn(|_| Group {
                state: TF_DISPLAY,
                members: [0; MAX_THREADS],
                len: 0,
            }),
            run: [0; MAX_THREADS],
            run_len: 0,
            loading: None,
            key_wait: 0,
            message: MessageInput::default(),
            saves: Box::default(),
            se_requests: [crate::sound::NO_SOUND; crate::sound::SE_CHANNELS],
            phone: Box::new(crate::phone::Phone::new()),
            switch_value: 0,
            rng: seed,
            frame: 0,
            input: Input::default(),
            pages: [Page::default(); MAX_PAGES],
            selection: Selection::default(),
            system_box: SystemBox::default(),
            title_mode: -1,
            title_choice: None,
            movie_channel: None,
            movie_shown: false,
            movie_cancel: [false; 2],
            picture_load: None,
            mes_formats: [None; MES_FORMATS],
            ng_moji: [Vec::new(), Vec::new()],
            text_tables: [None; TEXT_TABLES],
            play_mode: 0,
            line_read: false,
        };
        for (slot, id) in vm.free.iter_mut().rev().zip(0u8..) {
            *slot = id;
        }
        vm.load(0, start, scripts).map_err(|fault| match fault {
            Fault::Load { script, source } => VmError::Load { script, source },
            other => VmError::Load {
                script: start,
                source: Box::new(other),
            },
        })?;
        let label0 = vm.buffers[0]
            .script
            .as_ref()
            .and_then(|s| s.label(0))
            .ok_or_else(|| VmError::Load {
                script: start,
                source: Box::new(Fault::BadLabel(0)),
            })?;
        let id = vm.create_thread(0).map_err(|f| VmError::Load {
            script: start,
            source: Box::new(f),
        })?;
        vm.threads[id].set_ip(label0);
        // impacto sets `$W[2200] = 1` here. The game starts from cleared memory, and its start
        // script's first instructions include `MSinit(0)`, which sets the defaults (among
        // them `$W[3373] = 100`, the installed percentage) and leaves `$W[2200]` at 0.
        Ok(vm)
    }

    /// Sets the auto mode speed of the options, in the game's units: 0x300 by default
    /// (`Game.exe` 0x4527F8), a `KeyWait` of 180 frames then lasting 60. It is part of the
    /// settings ([`Vm::config`]).
    pub fn set_auto_speed(&mut self, speed: u16) {
        self.saves.system.config.set_auto_speed(speed);
    }

    /// The phone's data, for the phone screens.
    pub fn phone(&self) -> &crate::phone::Phone {
        &self.phone
    }

    /// String `index` of the script in `buffer`, from its first byte to the script's end;
    /// the string ends at its 0xFF. [`NativeCall::string`](crate::NativeCall::string) and
    /// [`Vm::text_table`] name strings this way.
    pub fn string(&self, buffer: usize, index: u16) -> Option<&[u8]> {
        let script = self.buffers.get(buffer)?.script.as_ref()?;
        let at = script.string(index)?;
        script.bytes().get(at as usize..)
    }

    /// The value of the expression at byte `at` of string `index` of the script in
    /// `buffer`, as the game's text layout reads a colour code (0x04): on a scratch thread
    /// (0x45D17D), so without a thread's locals. SG0's colour codes are numbers and global
    /// words.
    ///
    /// # Errors
    /// The string or the expression is not there, or the expression writes, draws a random
    /// number or reads a thread's locals.
    pub fn string_expr(&self, buffer: usize, index: u16, at: usize) -> Result<i32, Fault> {
        let script = self
            .buffers
            .get(buffer)
            .and_then(|b| b.script.as_ref())
            // Only the error's text: a buffer past i32 reads as the largest.
            .ok_or(Fault::BadBuffer(i32::try_from(buffer).unwrap_or(i32::MAX)))?;
        let start = script.string(index).ok_or(Fault::BadString(index))?;
        let mut reads = Reads {
            globals: &self.globals,
            flags: &self.flags,
            threads: &self.threads,
            id: None,
            buffers: &self.buffers,
            script,
        };
        Ok(expr::eval(script.bytes(), start as usize + at, &mut reads)?.0)
    }

    /// Message layout format `n`, as `SetMesModeFormat` set it (`Game.exe` 0x467190, table
    /// 0x17710D8): the 24 words the text layout reads (0x4673E0). None while no script
    /// has set it; SG0's `_system.scx` sets 0 to 3 and 7 to 9.
    pub fn mes_format(&self, n: usize) -> Option<&[u16; MES_FORMAT_WORDS]> {
        self.mes_formats.get(n)?.as_ref()
    }

    /// The two glyph lists `SetNGmoji` gave (0x468130: 0x178EB00 and 0x178EBC8), which the
    /// text layout reads to break lines (0x4673E0); empty until a script gives them.
    pub fn ng_moji(&self) -> (&[u16], &[u16]) {
        (&self.ng_moji[0], &self.ng_moji[1])
    }

    /// Entry `index` of text table `table`, as `SetTextTable` set it (`Game.exe` 0x47DB00,
    /// read by 0x4645A0): the script buffer and the number of the string. None while no
    /// script has set the table.
    pub fn text_table(&self, table: usize, index: u16) -> Option<(u8, u16)> {
        let (buffer, base) = (*self.text_tables.get(table)?)?;
        Some((buffer, base.checked_add(index)?))
    }

    /// The threads the frame draws, in the game's order (`Game.exe` 0x48BE50): those shown
    /// (state bit 0x2000_0000) of the groups shown, group by group, sorted by draw priority
    /// (word 32), ascending, by the game's exchange sort (0x48C260), which does not keep
    /// ties in order. The game would also drop threads under a minimum priority (0x2EE758C),
    /// which the PC build never sets.
    pub fn draw_list<'a>(&self, out: &'a mut [DrawItem; MAX_THREADS]) -> &'a [DrawItem] {
        let mut n = 0;
        for group in self.groups.iter().filter(|g| g.state & TF_DISPLAY != 0) {
            for &id in &group.members[..group.len] {
                let t = &self.threads[usize::from(id)];
                if t.flags() & TF_DISPLAY != 0 {
                    out[n] = DrawItem {
                        thread: usize::from(id),
                        priority: t.words[word::DRAW_PRI],
                        kind: t.words[word::DRAW_TYPE],
                        colour: t.words[word::VARS],
                    };
                    n += 1;
                }
            }
        }
        let list = &mut out[..n];
        for i in 0..n {
            for j in i..n {
                if list[j].priority < list[i].priority {
                    list.swap(i, j);
                }
            }
        }
        list
    }

    /// Frames run since the start; the scripts count time in frames of 1/60 s.
    pub fn frame_count(&self) -> u64 {
        self.frame
    }

    /// A word of script memory (`$W[index]`), or `None` out of range.
    pub fn global(&self, index: usize) -> Option<i32> {
        self.globals.get(index).copied()
    }

    /// The next number of the C runtime's `rand()` the scripts' `$Rand` draws from
    /// (`Game.exe` 0x4F173B, 15 bits); the screens draw from the same sequence (the title's
    /// flicker).
    pub fn rand(&mut self) -> u32 {
        msvc_rand(&mut self.rng)
    }

    /// The frame's input as the instructions read it. A native screen clears what it acted
    /// on, as the game zeroes pressed and repeat (0x45C477), so that the scripts after it
    /// in the frame do not act again.
    pub fn input_mut(&mut self) -> &mut Input {
        &mut self.input
    }

    /// Writes a word of script memory; false out of range.
    pub fn put_global(&mut self, index: usize, value: i32) -> bool {
        self.globals.get_mut(index).map(|w| *w = value).is_some()
    }

    /// Writes a flag; false out of range.
    pub fn put_flag(&mut self, index: usize, value: bool) -> bool {
        let Some(byte) = self.flags.get_mut(index / 8) else {
            return false;
        };
        if value {
            *byte |= 1 << (index % 8);
        } else {
            *byte &= !(1 << (index % 8));
        }
        true
    }

    pub fn flag(&self, index: usize) -> Option<bool> {
        let byte = self.flags.get(index / 8)?;
        Some(byte >> (index % 8) & 1 == 1)
    }

    /// The script loaded in a buffer.
    pub fn script_in(&self, buffer: usize) -> Option<ScriptId> {
        self.buffers.get(buffer)?.id
    }

    /// Where each live thread is: (thread id, script, address), for debugging.
    pub fn threads(&self) -> impl Iterator<Item = (usize, Option<ScriptId>, u32)> + '_ {
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.alive)
            .map(|(i, t)| {
                let script = usize::try_from(t.buffer())
                    .ok()
                    .and_then(|b| self.buffers.get(b))
                    .and_then(|b| b.id);
                (i, script, t.ip())
            })
    }

    /// Runs one frame (1/60 s): every thread that is not paused runs until it waits.
    ///
    /// # Errors
    /// An instruction that cannot be decoded or executed, with its script and address; the
    /// VM should not run further frames after an error.
    pub fn frame<S, F>(
        &mut self,
        input: &Input,
        scripts: &mut S,
        events: &mut F,
    ) -> Result<(), VmError>
    where
        S: ScriptSource,
        F: FnMut(VmEvent<'_>),
    {
        self.run_frame(input, scripts, events, None)
    }

    /// [`Vm::frame`] for a host that ports the game's screens: their instructions call
    /// `native` from where they run (see [`crate::native`]).
    ///
    /// # Errors
    /// As [`Vm::frame`].
    pub fn frame_with<S, F>(
        &mut self,
        input: &Input,
        scripts: &mut S,
        events: &mut F,
        native: &mut dyn crate::native::NativeHost,
    ) -> Result<(), VmError>
    where
        S: ScriptSource,
        F: FnMut(VmEvent<'_>),
    {
        self.run_frame(input, scripts, events, Some(native))
    }

    fn run_frame<'c, S, F>(
        &mut self,
        input: &Input,
        scripts: &'c mut S,
        events: &'c mut F,
        native: Option<&'c mut dyn crate::native::NativeHost>,
    ) -> Result<(), VmError>
    where
        S: ScriptSource,
        F: FnMut(VmEvent<'_>),
    {
        self.input = *input;
        self.read_message_input();
        self.tick_play_time();
        self.follow_movie();
        let mut ctx = Ctx {
            scripts,
            events,
            native,
        };
        let mut len = 0;
        for g in 0..MAX_GROUPS {
            let state = self.groups[g].state;
            if state & TF_DESTROY != 0 {
                while self.groups[g].len > 0 {
                    let id = usize::from(self.groups[g].members[0]);
                    self.destroy_thread(id);
                }
                self.groups[g].state &= !TF_DESTROY;
                continue;
            }
            if state & TF_PAUSE != 0 {
                continue;
            }
            let mut k = 0;
            while k < self.groups[g].len {
                let id = usize::from(self.groups[g].members[k]);
                let flags = self.threads[id].flags();
                if flags & TF_DESTROY != 0 {
                    self.destroy_thread(id);
                    continue;
                }
                if flags & TF_PAUSE == 0 {
                    self.run[len] = id as u8;
                    len += 1;
                }
                k += 1;
            }
        }
        self.run_len = len;
        // impacto bubble-sorts by ascending unsigned priority, a stable sort. The game
        // (0x48C390) swaps a higher signed priority into each slot in turn: highest first,
        // not stable. SG0 gives its main threads -10, so the order among them differs.
        for i in 0..len {
            for j in i..len {
                if self.priority(self.run[j]) > self.priority(self.run[i]) {
                    self.run.swap(i, j);
                }
            }
        }
        for k in 0..len {
            let id = usize::from(self.run[k]);
            // A `ScriptLoad` may have ended it this frame; the game would run the cleared
            // record and crash.
            if self.threads[id].alive {
                self.run_thread(id, &mut ctx)?;
            }
        }
        for k in 0..len {
            let id = usize::from(self.run[k]);
            if self.threads[id].alive && self.threads[id].flags() & TF_DESTROY != 0 {
                self.destroy_thread(id);
            }
        }
        self.animate_phone();
        self.frame += 1;
        Ok(())
    }

    /// The video player's side of a movie: its first frame drawn, its position, its end.
    /// The game clears the draw wait once the player has its first frame (0x43F790,
    /// 0x42E9E0): until the host reports a position the movie has not started, and it ends
    /// when the host stops reporting one.
    fn follow_movie(&mut self) {
        let Some(channel) = self.movie_channel else {
            return;
        };
        match self.input.movie {
            Some(position) => {
                self.set_engine_flag(vars::SF_MOVIE_DRAWWAIT + channel, false);
                self.movie_shown = true;
                self.globals[vars::SW_MOVIEFRAME] = position.frame;
                self.globals[vars::SW_MOVIETOTALFRAME] = position.frames;
            }
            None if self.movie_shown => {
                self.set_engine_flag(vars::SF_MOVIEPLAY + channel, false);
                self.movie_channel = None;
            }
            // Still loading: `Game.exe` 0x42F0A0 returns 0 and 0x42EBB0 returns 0x7FFFFFFF
            // until the player reaches state 5 (playing).
            None => {
                self.globals[vars::SW_MOVIEFRAME] = 0;
                self.globals[vars::SW_MOVIETOTALFRAME] = i32::MAX;
            }
        }
    }

    /// The engine's side of the phone's opening animation (see [`vars::SF_PHONEOPEN`]).
    fn animate_phone(&mut self) {
        let open = self.engine_flag(vars::SF_PHONEOPEN);
        let step = &mut self.globals[vars::SW_PHONEANIM];
        if open && *step < vars::PHONE_OPENED {
            *step += 1;
        } else if !open && *step > 0 {
            *step -= 1;
        }
    }

    fn priority(&self, id: u8) -> i32 {
        self.threads[usize::from(id)].words[word::EXEC_PRI]
    }

    pub(crate) fn run_thread<S, F>(&mut self, id: usize, ctx: &mut Ctx<S, F>) -> Result<(), VmError>
    where
        S: ScriptSource,
        F: FnMut(VmEvent<'_>),
    {
        let mut last = None;
        for _ in 0..STEP_LIMIT {
            let thread = &self.threads[id];
            let buffer = thread.buffer();
            let at = thread.ip();
            let loaded = usize::try_from(buffer)
                .ok()
                .and_then(|b| self.buffers.get(b))
                .and_then(|b| Some((b.script.as_ref()?, b.id?)));
            let Some((script, script_id)) = loaded else {
                return Err(VmError::EmptyBuffer { thread: id, buffer });
            };
            last = Some((script_id, at));
            let ins = decode(script.bytes(), at).map_err(|source| VmError::Decode {
                script: script_id,
                at,
                source,
            })?;
            self.threads[id].set_ip(ins.end);
            let flow = self.exec(id, &ins, ctx).map_err(|fault| VmError::Fault {
                script: script_id,
                at,
                op: ins.op,
                fault,
            })?;
            match flow {
                Flow::Next => {}
                Flow::Block => return Ok(()),
                Flow::Retry => {
                    self.threads[id].set_ip(ins.at);
                    return Ok(());
                }
            }
        }
        // INVARIANT: STEP_LIMIT > 0, so the loop ran and set `last`.
        let (script, at) = last.expect("the loop runs at least once");
        Err(VmError::Runaway {
            thread: id,
            script,
            at,
        })
    }

    /// Takes a free thread and appends it to `group` (`Game.exe` 0x48BCF0).
    pub(crate) fn create_thread(&mut self, group: i32) -> Result<usize, Fault> {
        let g = usize::try_from(group)
            .ok()
            .filter(|&g| g < MAX_GROUPS)
            .ok_or(Fault::BadGroup(group))?;
        if self.free_len == 0 {
            return Err(Fault::NoFreeThread);
        }
        self.free_len -= 1;
        let id = self.free[self.free_len];
        let thread = &mut self.threads[usize::from(id)];
        *thread = Thread::new();
        thread.alive = true;
        thread.group = g as u8;
        // The game's allocation (0x48BCF0): a cleared record that keeps its id, the group in
        // word 5 (written by CreateThread) and no loop label.
        thread.words[word::ID] = i32::from(id);
        thread.words[word::GROUP] = group;
        thread.words[word::LOOP_LABEL] = 0xFFFF;
        let group = &mut self.groups[g];
        group.members[group.len] = id;
        group.len += 1;
        Ok(usize::from(id))
    }

    /// Ends the threads of this frame's run table that execute in `buffer`, as `ScriptLoad`
    /// does in the game (0x48BD70), the running one included.
    pub(crate) fn end_threads_in(&mut self, buffer: usize) {
        for k in 0..self.run_len {
            let id = usize::from(self.run[k]);
            let thread = &self.threads[id];
            if thread.alive && usize::try_from(thread.buffer()) == Ok(buffer) {
                tracing::trace!(thread = id, buffer, "thread ended by a script load");
                self.destroy_thread(id);
            }
        }
    }

    /// Takes the bytes of the script in `buffer`, leaving it empty, to read another into.
    pub(crate) fn empty_buffer(&mut self, buffer: usize) -> Vec<u8> {
        let slot = &mut self.buffers[buffer];
        slot.id = None;
        slot.script
            .take()
            .map(Script::into_bytes)
            .unwrap_or_default()
    }

    fn destroy_thread(&mut self, id: usize) {
        let thread = &mut self.threads[id];
        let group = &mut self.groups[usize::from(thread.group)];
        if let Some(k) = group.members[..group.len]
            .iter()
            .position(|&m| usize::from(m) == id)
        {
            group.members.copy_within(k + 1..group.len, k);
            group.len -= 1;
        }
        *thread = Thread::new();
        self.free[self.free_len] = id as u8;
        self.free_len += 1;
    }

    /// impacto's `ControlThreadGroup` (`ThreadControl`; destroy checked at `Game.exe` 0x48BC12).
    pub(crate) fn control_group(&mut self, group: i32, control: i32) -> Result<(), Fault> {
        let g = usize::try_from(group)
            .ok()
            .filter(|&g| g < MAX_GROUPS)
            .ok_or(Fault::BadGroup(group))?;
        let state = &mut self.groups[g].state;
        match control {
            0 => *state |= TF_DESTROY,
            1 => *state |= TF_PAUSE,
            2 => *state &= !TF_PAUSE,
            3 => *state &= !TF_DISPLAY,
            4 => *state |= TF_DISPLAY,
            _ => {}
        }
        Ok(())
    }

    /// Loads script `id` into `buffer`, reusing the bytes of the script it replaces.
    pub(crate) fn load<S: ScriptSource>(
        &mut self,
        buffer: usize,
        id: ScriptId,
        scripts: &mut S,
    ) -> Result<(), Fault> {
        let slot = self
            .buffers
            .get_mut(buffer)
            .ok_or(Fault::BadBuffer(buffer as i32))?;
        if slot.id != Some(id) {
            let mut bytes = slot
                .script
                .take()
                .map(Script::into_bytes)
                .unwrap_or_default();
            slot.id = None;
            bytes.clear();
            scripts.read(id, &mut bytes).map_err(|e| Fault::Load {
                script: id,
                source: Box::new(e),
            })?;
            slot.script = Some(Script::new(bytes)?);
            slot.id = Some(id);
        }
        tracing::debug!(buffer, script = id.0, "script loaded");
        self.globals[vars::SW_SCRIPTNO0 + buffer] = id.0 as i32;
        Ok(())
    }

    /// Reloads every currently loaded script buffer in place from `scripts` (used when
    /// switching between language overlays whose bytecode matches while string tables differ),
    /// keeping all threads, globals, flags, and save state intact. If any script fails to
    /// load or parse, every previously loaded buffer stays untouched.
    ///
    /// # Errors
    /// A script cannot be read from `scripts` or is not valid SC3 bytecode.
    pub fn reload_scripts<S: ScriptSource>(&mut self, scripts: &mut S) -> Result<(), VmError> {
        let mut reloaded: [Option<Script>; MAX_BUFFERS] = std::array::from_fn(|_| None);
        for (slot, dest) in self.buffers.iter().zip(&mut reloaded) {
            let Some(id) = slot.id else {
                continue;
            };
            // Separate buffer per slot instead of taking `slot.script` in place, so a read or
            // parse failure leaves the loaded scripts untouched.
            let mut bytes = Vec::new();
            scripts.read(id, &mut bytes).map_err(|e| VmError::Load {
                script: id,
                source: Box::new(e),
            })?;
            let script = Script::new(bytes).map_err(|e| VmError::Load {
                script: id,
                source: Box::new(e),
            })?;
            *dest = Some(script);
        }
        for (slot, script) in self.buffers.iter_mut().zip(reloaded) {
            if let Some(script) = script {
                slot.script = Some(script);
            }
        }
        Ok(())
    }

    /// The script in the buffer of thread `id`.
    pub(crate) fn thread_script(&self, id: usize) -> Result<&Script, Fault> {
        let buffer = self.threads[id].buffer();
        self.script(buffer)
    }

    pub(crate) fn script(&self, buffer: i32) -> Result<&Script, Fault> {
        usize::try_from(buffer)
            .ok()
            .and_then(|b| self.buffers.get(b))
            .and_then(|b| b.script.as_ref())
            .ok_or(Fault::BadBuffer(buffer))
    }

    /// Evaluates the expression at `at` in the script of thread `id`.
    pub(crate) fn eval(&mut self, id: usize, at: u32) -> Result<i32, Fault> {
        let buffer = self.threads[id].buffer();
        Ok(self.eval_in(Some(id), buffer, at)?.0)
    }

    /// Evaluates the expression at `at` in the script of `buffer`, and returns where it
    /// ends. Without a thread its locals are out of reach: the game evaluates the phone's
    /// records with a scratch thread whose locals are undefined (0x42FB00 from 0x477040 and
    /// 0x476D50), and they use none.
    pub(crate) fn eval_in(
        &mut self,
        thread: Option<usize>,
        buffer: i32,
        at: u32,
    ) -> Result<(i32, u32), Fault> {
        let script = usize::try_from(buffer)
            .ok()
            .and_then(|b| self.buffers.get(b))
            .and_then(|b| b.script.as_ref())
            .ok_or(Fault::BadBuffer(buffer))?;
        let mut env = Env {
            globals: &mut self.globals,
            flags: &mut self.flags,
            threads: &mut self.threads,
            id: thread,
            buffers: &self.buffers,
            script,
            rng: &mut self.rng,
        };
        let (value, end) = expr::eval(script.bytes(), at as usize, &mut env)?;
        // Lossless: inside the script, below 4 GiB.
        Ok((value, end as u32))
    }

    pub(crate) fn get_flag(&self, index: i32) -> Result<bool, Fault> {
        Ok(read_flag(&self.flags, index)?)
    }

    pub(crate) fn set_flag(&mut self, index: i32, value: bool) -> Result<(), Fault> {
        Ok(write_flag(&mut self.flags, index, value)?)
    }

    /// Reads one of the flags of [`vars`], whose indices are in range.
    pub(crate) fn engine_flag(&self, index: usize) -> bool {
        // INVARIANT: `vars` constants are below vars::FLAGS, the size of `flags` in bits.
        self.flags[index / 8] >> (index % 8) & 1 == 1
    }

    /// Sets one of the flags of [`vars`], whose indices are in range.
    pub(crate) fn set_engine_flag(&mut self, index: usize, value: bool) {
        // INVARIANT: `vars` constants are below vars::FLAGS, the size of `flags` in bits.
        let byte = &mut self.flags[index / 8];
        if value {
            *byte |= 1 << (index % 8);
        } else {
            *byte &= !(1 << (index % 8));
        }
    }

    pub(crate) fn set_global(&mut self, index: i32, value: i32) -> Result<(), Fault> {
        *global_slot(&mut self.globals, index)? = value;
        Ok(())
    }

    /// The input's answer, if any, taken so that only one wait uses it.
    pub(crate) fn take_answer(&mut self) -> Option<i32> {
        self.input.answer.take()
    }

    pub(crate) fn take_advance(&mut self) -> bool {
        std::mem::take(&mut self.input.advance)
    }

    /// Whether keyboard action `action` is held, or pressed this frame and then taken
    /// (0x46AFD0, 0x46B010).
    pub(crate) fn key_action(&mut self, action: i32, pressed: bool) -> Result<bool, Fault> {
        let bit = usize::try_from(action)
            .ok()
            .filter(|&a| a < crate::event::KEY_ACTIONS)
            .map(|a| 1u128 << a)
            .ok_or(Fault::OutOfRange {
                what: "keyboard action",
                index: action,
            })?;
        Ok(if pressed {
            let down = self.input.keys_pressed & bit != 0;
            self.input.keys_pressed &= !bit;
            down
        } else {
            self.input.keys_held & bit != 0
        })
    }

    /// Whether keyboard action `action`, below [`KEY_ACTIONS`](crate::KEY_ACTIONS), was
    /// pressed this frame; it is taken (0x46B010).
    pub(crate) fn take_key(&mut self, action: usize) -> bool {
        let bit = 1u128 << action;
        let down = self.input.keys_pressed & bit != 0;
        self.input.keys_pressed &= !bit;
        down
    }
}

fn global_slot(globals: &mut [i32], index: i32) -> Result<&mut i32, ExprError> {
    usize::try_from(index)
        .ok()
        .and_then(|i| globals.get_mut(i))
        .ok_or(ExprError::GlobalOutOfRange(index))
}

fn read_flag(flags: &[u8], index: i32) -> Result<bool, ExprError> {
    let i = usize::try_from(index).map_err(|_| ExprError::FlagOutOfRange(index))?;
    let byte = flags.get(i / 8).ok_or(ExprError::FlagOutOfRange(index))?;
    Ok(byte >> (i % 8) & 1 == 1)
}

fn write_flag(flags: &mut [u8], index: i32, value: bool) -> Result<(), ExprError> {
    // impacto ignores negative flag ids when setting.
    let Ok(i) = usize::try_from(index) else {
        return Ok(());
    };
    let byte = flags
        .get_mut(i / 8)
        .ok_or(ExprError::FlagOutOfRange(index))?;
    if value {
        *byte |= 1 << (i % 8);
    } else {
        *byte &= !(1 << (i % 8));
    }
    Ok(())
}

/// The memory an expression of one thread sees.
struct Env<'a> {
    globals: &'a mut [i32],
    flags: &'a mut [u8],
    threads: &'a mut [Thread],
    /// The running thread, none for the phone's records.
    id: Option<usize>,
    buffers: &'a [Buffer],
    script: &'a Script,
    rng: &'a mut u32,
}

impl Env<'_> {
    fn reads(&self) -> Reads<'_> {
        Reads {
            globals: self.globals,
            flags: self.flags,
            threads: self.threads,
            id: self.id,
            buffers: self.buffers,
            script: self.script,
        }
    }
}

impl expr::Env for Env<'_> {
    fn global(&self, index: i32) -> Result<i32, ExprError> {
        expr::Env::global(&self.reads(), index)
    }

    fn set_global(&mut self, index: i32, value: i32) -> Result<(), ExprError> {
        *global_slot(self.globals, index)? = value;
        Ok(())
    }

    fn flag(&self, index: i32) -> Result<bool, ExprError> {
        read_flag(self.flags, index)
    }

    fn set_flag(&mut self, index: i32, value: bool) -> Result<(), ExprError> {
        write_flag(self.flags, index, value)
    }

    fn thread_var(&self, index: i32) -> Result<i32, ExprError> {
        expr::Env::thread_var(&self.reads(), index)
    }

    fn set_thread_var(&mut self, index: i32, value: i32) -> Result<(), ExprError> {
        let (t, w) = self.reads().local(index)?;
        self.threads[t].words[w] = value;
        Ok(())
    }

    fn far_thread_var(&self, thread: i32, index: i32) -> Result<i32, ExprError> {
        expr::Env::far_thread_var(&self.reads(), thread, index)
    }

    fn set_far_thread_var(&mut self, thread: i32, index: i32, value: i32) -> Result<(), ExprError> {
        let (t, w) = self.reads().far(thread, index)?;
        self.threads[t].words[w] = value;
        Ok(())
    }

    fn label_address(&self, label: i32) -> Result<i32, ExprError> {
        expr::Env::label_address(&self.reads(), label)
    }

    fn far_label_address(&self, buffer: i32, label: i32) -> Result<i32, ExprError> {
        expr::Env::far_label_address(&self.reads(), buffer, label)
    }

    fn data(&self, address: i32, index: i32) -> Result<i32, ExprError> {
        expr::Env::data(&self.reads(), address, index)
    }

    /// impacto calls the host's random numbers; the game its C runtime's, shared.
    fn random15(&mut self) -> Result<u32, ExprError> {
        Ok(msvc_rand(self.rng))
    }
}

/// The memory an expression reads. Evaluated on it alone, an expression may not write nor
/// draw a random number: the host's text layout reads colour codes this way.
struct Reads<'a> {
    globals: &'a [i32],
    flags: &'a [u8],
    threads: &'a [Thread],
    id: Option<usize>,
    buffers: &'a [Buffer],
    script: &'a Script,
}

impl Reads<'_> {
    /// As in the game, an index past the record reads the next records: SG0's macrosys.scx
    /// reads `$T[1022]` (a typo of `$W[1022]`), word 14 of the thread 12 ids further, a
    /// return id that is 0 unless that thread is three calls deep. impacto reads past its
    /// thread object (undefined behavior).
    fn local(&self, index: i32) -> Result<(usize, usize), ExprError> {
        self.id
            .and_then(|id| record_word(self.threads, id, index))
            .ok_or(ExprError::ThreadVarOutOfRange(index))
    }

    fn far(&self, thread: i32, index: i32) -> Result<(usize, usize), ExprError> {
        let t = (thread & 0x7FFF_FFFF) as usize;
        record_word(self.threads, t, index)
            .ok_or(ExprError::FarThreadVarOutOfRange { thread, index })
    }
}

impl expr::Env for Reads<'_> {
    fn global(&self, index: i32) -> Result<i32, ExprError> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.globals.get(i).copied())
            .ok_or(ExprError::GlobalOutOfRange(index))
    }

    fn set_global(&mut self, _: i32, _: i32) -> Result<(), ExprError> {
        Err(ExprError::ReadOnly)
    }

    fn flag(&self, index: i32) -> Result<bool, ExprError> {
        read_flag(self.flags, index)
    }

    fn set_flag(&mut self, _: i32, _: bool) -> Result<(), ExprError> {
        Err(ExprError::ReadOnly)
    }

    fn thread_var(&self, index: i32) -> Result<i32, ExprError> {
        let (t, w) = self.local(index)?;
        Ok(self.threads[t].words[w])
    }

    fn set_thread_var(&mut self, _: i32, _: i32) -> Result<(), ExprError> {
        Err(ExprError::ReadOnly)
    }

    fn far_thread_var(&self, thread: i32, index: i32) -> Result<i32, ExprError> {
        let (t, w) = self.far(thread, index)?;
        Ok(self.threads[t].words[w])
    }

    fn set_far_thread_var(&mut self, _: i32, _: i32, _: i32) -> Result<(), ExprError> {
        Err(ExprError::ReadOnly)
    }

    fn label_address(&self, label: i32) -> Result<i32, ExprError> {
        u16::try_from(label)
            .ok()
            .and_then(|l| self.script.label(l))
            .map(|a| a as i32)
            .ok_or(ExprError::BadLabel(label))
    }

    fn far_label_address(&self, buffer: i32, label: i32) -> Result<i32, ExprError> {
        usize::try_from(buffer)
            .ok()
            .and_then(|b| self.buffers.get(b)?.script.as_ref())
            .zip(u16::try_from(label).ok())
            .and_then(|(script, l)| script.label(l))
            .map(|a| a as i32)
            .ok_or(ExprError::BadFarLabel { buffer, label })
    }

    fn data(&self, address: i32, index: i32) -> Result<i32, ExprError> {
        let at = i64::from(address) + 4 * i64::from(index);
        usize::try_from(at)
            .ok()
            .and_then(|at| self.script.bytes().get(at..at.checked_add(4)?))
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or(ExprError::BadData { address, index })
    }

    fn random15(&mut self) -> Result<u32, ExprError> {
        Err(ExprError::ReadOnly)
    }
}

/// The Microsoft C runtime's `rand()` (`Game.exe` 0x4F173B): 15 bits.
fn msvc_rand(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(214_013).wrapping_add(2_531_011);
    *state >> 16 & 0x7FFF
}

/// Reads the operands of an instruction in order, as impacto's `Pop*` macros do.
pub(crate) struct Operands<'i> {
    ops: &'i [Operand],
    next: usize,
}

impl<'i> Operands<'i> {
    pub(crate) fn new(ins: &'i Instruction) -> Self {
        Self {
            ops: ins.operands(),
            next: 0,
        }
    }

    fn take(&mut self) -> Result<Operand, Fault> {
        let operand = *self
            .ops
            .get(self.next)
            .ok_or(Fault::BadOperand(self.next))?;
        self.next += 1;
        Ok(operand)
    }

    fn bad(&self) -> Fault {
        Fault::BadOperand(self.next - 1)
    }

    pub(crate) fn byte(&mut self) -> Result<u8, Fault> {
        match self.take()? {
            Operand::Byte(b) => Ok(b),
            _ => Err(self.bad()),
        }
    }

    pub(crate) fn word(&mut self) -> Result<u16, Fault> {
        match self.take()? {
            Operand::Word(w) => Ok(w),
            _ => Err(self.bad()),
        }
    }

    pub(crate) fn label(&mut self) -> Result<u16, Fault> {
        match self.take()? {
            Operand::Label(l) | Operand::FarLabel(l) => Ok(l),
            _ => Err(self.bad()),
        }
    }

    pub(crate) fn string(&mut self) -> Result<u16, Fault> {
        match self.take()? {
            Operand::String(s) => Ok(s),
            _ => Err(self.bad()),
        }
    }

    pub(crate) fn return_id(&mut self) -> Result<u16, Fault> {
        match self.take()? {
            Operand::ReturnId(r) => Ok(r),
            _ => Err(self.bad()),
        }
    }

    /// Offset of the next operand, an expression, for [`Vm::eval`].
    pub(crate) fn expr(&mut self) -> Result<u32, Fault> {
        match self.take()? {
            Operand::Expr(at) => Ok(at),
            _ => Err(self.bad()),
        }
    }
}
