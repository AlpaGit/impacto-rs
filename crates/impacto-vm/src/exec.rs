//! What each instruction does: impacto's `inst_*.cpp` (Chaos;Child paths) checked against
//! the handlers of `Game.exe` (tables at 0xDCC198, 0xDCBFB0 and 0xDCC320 for groups 00, 01
//! and 10); deviations from impacto name the address they follow.
//!
//! Control flow, memory and threads behave as in the game. Graphics, sound and video
//! instructions only become [`VmEvent`]s; the instructions that wait for the presentation
//! layer wait for the frame's [`Input`](crate::Input) instead. Instructions whose effect only
//! matters to a renderer are traced and skipped. The save system's are in `save::ops`.

use crate::decode::{Instruction, Op, Operand};
use crate::event::{Line, VmEvent, pad};
use crate::picture::layer;
use crate::script::{Script, ScriptId};
use crate::text::Text;
use crate::vars;
use crate::vm::{
    CALL_STACK, Ctx, Fault, Flow, Loading, MAX_BUFFERS, MAX_CHOICES, MAX_PAGES, MES_FORMAT_WORDS,
    NO_RATE, Operands, ScriptSource, StringRef, TF_DESTROY, TF_PAUSE, Vm, thread_pointer, word,
};

impl Vm {
    pub(crate) fn exec<S, F>(
        &mut self,
        id: usize,
        ins: &Instruction,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        S: ScriptSource,
        F: FnMut(VmEvent<'_>),
    {
        use Op::*;
        if let Some(host) = ctx.native.as_deref_mut()
            && crate::native::is_native(ins, host)
        {
            return self.run_native(id, ins, host);
        }
        let mut o = Operands::new(ins);
        match ins.op {
            Expression => {
                self.eval(id, o.expr()?)?;
            }

            // Threads.
            End => {
                self.threads[id].words[word::FLAGS] = TF_DESTROY as i32;
                return Ok(Flow::Block);
            }
            CreateThread => {
                let group = self.eval(id, o.expr()?)?;
                let buffer = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let address = self.label_in(buffer, label)?;
                let new = self.create_thread(group)?;
                let thread = &mut self.threads[new];
                thread.words[word::SCR_BUF] = buffer;
                thread.set_ip(address);
                // Each learns the other's pointer, the id with the high bit set
                // (`Game.exe` 0x47FB03); impacto passes bare ids, so its `CopyThreadWork`
                // from thread 0 copies from the running thread instead.
                thread.words[word::SCR_PARAM] = thread_pointer(id);
                self.threads[id].words[word::SCR_PARAM] = thread_pointer(new);
                tracing::trace!(thread = new, group, buffer, label, "thread created");
                // impacto runs the new thread at once, then goes on with this one.
                self.run_thread(new, ctx)
                    .map_err(|e| Fault::Thread(Box::new(e)))?;
            }
            ThreadControl => {
                let group = self.eval(id, o.expr()?)?;
                let control = self.eval(id, o.expr()?)?;
                self.control_group(group, control)?;
            }
            GetSelfPointer => {
                self.threads[id].words[word::SCR_PARAM] = thread_pointer(id);
            }
            MemberWrite => {
                let (index, value) = self.eval2(id, &mut o)?;
                *self.thread_word(id, index)? = value;
            }
            CopyThreadWork => {
                let mut v = [0; 4];
                for slot in &mut v {
                    *slot = self.eval(id, o.expr()?)?;
                }
                let [src, dst, begin, count] = v;
                // 0 is the running thread, anything else a thread pointer (0x4813E0).
                let src = if src == 0 { id } else { self.thread_of(src)? };
                let dst = if dst == 0 { id } else { self.thread_of(dst)? };
                for i in 0..count {
                    let value = *self.thread_word(src, word::VARS as i32 + begin + i)?;
                    *self.thread_word(dst, word::VARS as i32 + begin + i)? = value;
                }
            }
            Wait | Mwait => {
                let frames = self.eval(id, o.expr()?)?;
                if ins.op == Mwait {
                    // A second expression the game evaluates and ignores (0x481CB7).
                    self.eval(id, o.expr()?)?;
                }
                // `Game.exe` 0x47FE97: a signed counter, loaded with the low 10 bits of the
                // frames; impacto keeps it unsigned and unmasked, so a negative count waits
                // for ever there and 1023 frames here. Fast forward ends a `Mwait`.
                let counter = &mut self.threads[id].words[word::WAIT_COUNT];
                *counter = if *counter > 0 {
                    *counter - 1
                } else {
                    frames & 0x3FF
                };
                if ins.op == Mwait && self.message.skip {
                    *counter = 0;
                }
                if *counter > 0 {
                    return Ok(Flow::Retry);
                }
            }
            Halt => {
                self.threads[id].words[word::FLAGS] |= TF_PAUSE as i32;
                return Ok(Flow::Retry);
            }

            // Control flow.
            Jump => {
                let label = o.label()?;
                self.jump(id, label)?;
            }
            JumpTable => {
                let index = self.eval(id, o.expr()?)?;
                let table = o.label()?;
                let script = self.thread_script(id)?;
                let at = script.label(table).ok_or(Fault::BadLabel(table))? as usize;
                let entry = usize::try_from(index)
                    .ok()
                    .and_then(|i| script.bytes().get(at + 2 * i..at + 2 * i + 2))
                    .ok_or(Fault::BadLabel(table))?;
                let label = u16::from_le_bytes([entry[0], entry[1]]);
                self.jump(id, label)?;
            }
            If => {
                let check = o.byte()? != 0;
                let value = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                if (value != 0) == check {
                    self.jump(id, label)?;
                }
            }
            // The game compares the whole byte with the flag (0x480299): a byte other than
            // 0 or 1 never matches (impacto: any non-zero byte is 1).
            FlagOnJump => {
                let check = o.byte()?;
                let flag = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                if u8::from(self.get_flag(flag)?) == check {
                    self.jump(id, label)?;
                }
            }
            FlagOnWait => {
                let check = o.byte()?;
                let flag = self.eval(id, o.expr()?)?;
                if u8::from(self.get_flag(flag)?) == check {
                    return Ok(Flow::Retry);
                }
            }
            // SG0's conditional calls (`Game.exe` 0x47F510, 0x47F640), skipped when the call
            // stack is full as there; impacto has neither.
            FlagOnCall | FlagOnCallFar => {
                let check = o.byte()?;
                let flag = self.eval(id, o.expr()?)?;
                let buffer = if ins.op == FlagOnCallFar {
                    self.eval(id, o.expr()?)?
                } else {
                    self.threads[id].buffer()
                };
                let label = o.label()?;
                let return_id = o.return_id()?;
                let depth = self.threads[id].words[word::RET_COUNT] as usize;
                if depth != CALL_STACK && u8::from(self.get_flag(flag)?) == check {
                    self.call(id, buffer, label, return_id)?;
                }
            }
            Call | CallFar => {
                let buffer = if ins.op == CallFar {
                    self.eval(id, o.expr()?)?
                } else {
                    self.threads[id].buffer()
                };
                let label = o.label()?;
                let return_id = o.return_id()?;
                // The game skips a call when the stack is full (0x480075), and a `Return`
                // on an empty stack; both are script bugs, reported here.
                self.call(id, buffer, label, return_id)?;
            }
            JumpFar => {
                let buffer = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let address = self.label_in(buffer, label)?;
                let thread = &mut self.threads[id];
                thread.words[word::SCR_BUF] = buffer;
                thread.set_ip(address);
            }
            Return => {
                let thread = &self.threads[id];
                let depth = thread.words[word::RET_COUNT];
                if depth <= 0 {
                    return Err(Fault::CallStackEmpty);
                }
                if depth > CALL_STACK as i32 {
                    return Err(Fault::CallStackOverflow);
                }
                let depth = (depth - 1) as usize;
                let buffer = thread.words[word::RET_BUF + depth];
                let return_id = thread.words[word::RET_ID + depth] as u16;
                let address = self
                    .script(buffer)?
                    .return_address(return_id)
                    .ok_or(Fault::BadReturn(return_id))?;
                let thread = &mut self.threads[id];
                thread.words[word::RET_COUNT] = depth as i32;
                thread.words[word::SCR_BUF] = buffer;
                thread.set_ip(address);
            }
            Loop => {
                let label = o.label()?;
                let count = self.eval(id, o.expr()?)?;
                let address = self.label_in(self.threads[id].buffer(), label)?;
                let words = &mut self.threads[id].words;
                if words[word::LOOP_LABEL] != i32::from(label) {
                    words[word::LOOP_LABEL] = i32::from(label);
                    words[word::LOOP_COUNT] = count;
                }
                // A count of 0 stays 0 and does not loop (0x480212); impacto loops ~2^32 times.
                if words[word::LOOP_COUNT] != 0 {
                    words[word::LOOP_COUNT] -= 1;
                }
                if words[word::LOOP_COUNT] != 0 {
                    self.threads[id].set_ip(address);
                } else {
                    words[word::LOOP_LABEL] = 0xFFFF;
                }
            }
            Switch => {
                self.switch_value = self.eval(id, o.expr()?)?;
            }
            Case => {
                let value = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                if value == self.switch_value {
                    self.jump(id, label)?;
                }
            }
            ScriptLoad => {
                let buffer = self.eval(id, o.expr()?)?;
                let script = self.eval(id, o.expr()?)?;
                return self.script_load(id, buffer, script, None, ctx);
            }
            LoadJump => {
                let script = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let buffer = self.threads[id].buffer();
                return self.script_load(id, buffer, script, Some(label), ctx);
            }

            // Flags.
            SetFlag | ResetFlag => {
                let flag = self.eval(id, o.expr()?)?;
                self.set_flag(flag, ins.op == SetFlag)?;
            }

            // Input.
            KeyOnJump => {
                let kind = o.byte()?;
                let buttons = self.eval(id, o.expr()?)?;
                let down = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                // impacto: a logical button past the table tests nothing.
                let mask = if kind & 2 != 0 {
                    usize::try_from(buttons)
                        .ok()
                        .and_then(|b| pad::CUSTOM.get(b).copied())
                        .unwrap_or(0)
                } else {
                    buttons as u32
                };
                // 0 held, 1 pressed, 2-3 repeats (pressed here); past 3 the game compares
                // the button number itself (0x480458).
                let state = match down {
                    0 => i32::from(self.input.held & mask != 0),
                    1..=3 => i32::from(self.input.pressed & mask != 0),
                    _ => buttons,
                };
                // The game jumps when the state equals bit 0 of the type for logical buttons,
                // the whole type otherwise (0x48045B): type 0 or 2 jumps while the button is
                // not down. impacto jumps whenever it is down.
                let expected = if kind & 2 != 0 { kind & 1 } else { kind };
                if i32::from(expected) == state {
                    self.jump(id, label)?;
                }
            }
            // The keyboard shortcuts of the PC version (0x47F980): with type bit 1, a keyboard
            // action held (mode 0) or pressed (mode 1); the jump when the state equals type
            // bit 0. Another mode compares the key operand itself.
            KeyboardOnJump => {
                let kind = o.byte()?;
                let key = self.eval(id, o.expr()?)?;
                let mode = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let state = match mode {
                    // Without bit 1 the game tests a DirectInput key code (0x4C6330), which
                    // SG0's scripts never do.
                    0 | 1 if kind & 2 == 0 => return Err(Fault::Unsupported(kind)),
                    0 | 1 => i32::from(self.key_action(key, mode == 1)?),
                    _ => key,
                };
                if i32::from(kind & 1) == state {
                    self.jump(id, label)?;
                }
            }
            // On PC it evaluates and jumps nowhere (0x47F4D0).
            ClickOnJump => self.eval_all(id, ins)?,
            // The mouse test of the PC version (0x47F770): a mask of the buttons pressed
            // (bits 0 to 2), any button (0x200000) and the wheel (8 away, 0x100000 toward
            // the user); type 1 jumps on one of them, 0 on none.
            Unk0058 => {
                let kind = o.byte()?;
                if matches!(kind, 2 | 3) {
                    // A click in a rectangle; not in SG0's scripts.
                    return Err(Fault::Unsupported(kind));
                }
                let mask = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let i = &self.input;
                let hit = (mask & 7) & i32::from(i.mouse_pressed) != 0
                    // The game also reads 0x32FC7A4 here, beside the buttons.
                    || (mask & 0x20_0000 != 0 && i.mouse_pressed != 0)
                    || (mask & 8 != 0 && i.wheel > 0)
                    || (mask & 0x10_0000 != 0 && i.wheel < 0);
                if kind == u8::from(hit) {
                    self.jump(id, label)?;
                }
            }
            PressStartNew => match o.byte()? {
                // The game jumps to the first label for types 0 and 3 and reads nothing
                // more (0x482D50). Types 2 and 3 appear only in the console start scripts.
                0 | 3 => {
                    let label = o.label()?;
                    self.jump(id, label)?;
                }
                1 | 5 => {}
                kind => return Err(Fault::Unsupported(kind)),
            },
            // SG0's wait for a key with the key-wait icon (0x482BE0): `(0, frames)` arms a
            // counter of `(frames or 180) << 8`; `(1)` waits until the player advances or
            // fast-forwards, the counter running down only in auto mode (one frame of the
            // default auto speed takes off 0x300).
            KeyWait => match o.byte()? {
                0 => {
                    let frames = self.eval(id, o.expr()?)?;
                    let frames = if frames == 0 { 180 } else { frames };
                    self.key_wait = frames.wrapping_shl(8);
                }
                1 => {
                    let m = self.message;
                    if m.skip || m.advance {
                        self.key_wait = 0;
                    } else if m.rate < NO_RATE {
                        // Unsigned, times the game's frame multiplier, which stays 1.
                        let left = self.key_wait as u32;
                        self.key_wait = left.saturating_sub(m.rate) as i32;
                    }
                    if self.key_wait != 0 {
                        return Ok(Flow::Retry);
                    }
                }
                _ => {}
            },

            // Messages.
            MesSetID => {
                let kind = o.byte()? & 0x7F;
                let page = match kind {
                    0 => {
                        let savepoint = o.word()?;
                        self.mes_set_savepoint(0, savepoint);
                        0
                    }
                    1 => {
                        let savepoint = o.word()?;
                        let page = self.eval(id, o.expr()?)?;
                        self.mes_set_savepoint(page, savepoint);
                        page
                    }
                    _ => self.eval(id, o.expr()?)?,
                };
                self.threads[id].words[word::PAGE] = page;
            }
            // A line waits while the phone is open (flag 2605, `Game.exe` 0x47BFD6).
            Mes if self.engine_flag(vars::SF_PHONEUSE) => return Ok(Flow::Retry),
            Mes => {
                let kind = o.byte()?;
                if kind & 0x80 != 0 {
                    // Lines from separate message files, not used by SG0.
                    return Err(Fault::Unsupported(kind));
                }
                let voice = if kind & 1 != 0 {
                    Some(self.eval(id, o.expr()?)?)
                } else {
                    None
                };
                let operand = self.eval(id, o.expr()?)?;
                let animation = if kind & 2 != 0 {
                    Some(self.eval(id, o.expr()?)?)
                } else {
                    None
                };
                let line = o.string()?;
                // impacto: "if (characterId == 32) characterId = 0", for the event; the game
                // keeps the operand for its voice and mouths.
                let character = if operand == 32 { 0 } else { operand };
                let page = page_index(self.threads[id].words[word::PAGE])?;
                let script_id = self.script_id_of(id)?;
                let p = usize::from(page);
                self.mes_save_point(p);
                // `Game.exe` 0x47C2B5.
                self.globals[vars::SW_ANIME0CHANO + p] = operand;
                self.globals[vars::SW_LINEID + 2 * p] = i32::from(line);
                self.globals[vars::SW_SCRIPTID + 2 * p] = script_id.0 as i32;
                self.pages[p].waiting = true;
                self.pages[p].started_frame = self.frame;
                let read = self.line_read(script_id, line);
                // The line for the backlog (0x47C113, 0x47C2C5): its voice operand, and the
                // speaker of its voice, the animation operand when there is one, capped at 31.
                let speaker = animation.unwrap_or(operand);
                self.pages[p].line = Some(crate::backlog::BacklogLine {
                    text: self.string_ref(id, line)?,
                    voice: voice.filter(|&v| v != -1),
                    character: if speaker as u32 > 31 { 31 } else { speaker },
                });
                // 0x47C09D: unless the page's bit 6 says not, the frame's input is read again
                // with the line's read mark, for the skip mode of read text.
                if self.globals[vars::SW_MESWINDOWCONF0 + 10 * p] & 0x40 == 0 {
                    self.line_read = read;
                    self.read_message_input();
                }
                let voice = self.line_voice(page, operand, voice, ctx);
                // 0x47C0F0: what auto mode waits on the line: a voiced line 180 frames of the
                // counter and its voice's end (with option 0x2EE768C); any other its length,
                // 14 frames a glyph and at least 420.
                let waits_voice = voice.is_some()
                    && !self.message.page_advance[p]
                    && self.config().auto_waits_voice();
                self.pages[p].auto_wait = if waits_voice {
                    0xB400
                } else {
                    match self.line_glyphs(id, line)? {
                        n if n < 31 => 0x1_A400,
                        n => n * 0xE00,
                    }
                };
                // Kind bit 3 queues the line for `MesSync` without moving mouths (0x47C58B).
                if kind & 8 == 0 {
                    self.set_engine_flag(vars::SF_CHAANIME + p, true);
                }
                let script = self.thread_script(id)?;
                let at = script.string(line).ok_or(Fault::BadString(line))?;
                let text = Text::new(&script.bytes()[at as usize..]);
                let (mut forward, mut end) = (None, 0);
                // A malformed text stops the scan; the host reports it as it draws the line.
                for token in text.tokens().map_while(Result::ok) {
                    use crate::text::Token::*;
                    (forward, end) = match token {
                        Present => (None, 0x03),
                        PresentClear => (None, 0x08),
                        Present0x18 => (None, 0x18),
                        AutoForwardSyncVoice(wait) => (Some(u32::from(wait)), 0x19),
                        AutoForward(wait) => (Some(u32::from(wait)), 0x1A),
                        _ => continue,
                    };
                }
                (ctx.events)(VmEvent::Line(Line {
                    page,
                    script: script_id,
                    line,
                    read,
                    character,
                    voice,
                    animation,
                    text,
                }));
                self.pages[p].forward = forward;
                self.pages[p].end = end;
                self.unlock_line_tips(self.threads[id].buffer(), at, ctx)?;
            }
            MesMain => {
                o.byte()?;
                let page = usize::from(page_index(self.threads[id].words[word::PAGE])?);
                // Flag 1611 is up while the line waits (`Game.exe` raises it on each run,
                // 0x47C668, and clears it once the line ends, 0x47CC08, 0x47CCB1): it lets
                // L2+R2 open the phone (`_system.scx` label 326). Here only while the host
                // runs the phone's screens, as nothing else could close it.
                let phone = ctx
                    .native
                    .as_deref()
                    .is_some_and(|host| host.handles(Op::Phone, 2));
                self.set_engine_flag(vars::SF_PHONEKEY, false);
                if self.pages[page].waiting {
                    // 0x47C620: on the frame `Mes` starts a line its glyphs begin fading in
                    // (state 1, Showing) unless fast-forwarding (`message.skip` jumps straight
                    // to state 2, 0x47C73E), so a press that ended an earlier wait cannot skip
                    // a brand-new line.
                    let showing =
                        self.pages[page].started_frame == self.frame && !self.message.skip;
                    if showing || !self.line_ends(page) {
                        self.set_engine_flag(vars::SF_PHONEKEY, phone);
                        // 0x47CA0B: the wait icon turns while the line waits, unless it
                        // forwards by itself. The game raises it once the text is all out,
                        // which only the host's text display knows.
                        if self.pages[page].forward.is_none() {
                            self.set_engine_flag(vars::SF_SHOWWAITICON + page, true);
                        }
                        return Ok(Flow::Retry);
                    }
                    self.pages[page].waiting = false;
                    self.set_engine_flag(vars::SF_SHOWWAITICON + page, false);
                    // 0x47CAFE: with option 0x2EE76B0 the line's voice ends with it.
                    if self.config().cuts_voices() {
                        (ctx.events)(VmEvent::VoiceStop {
                            channel: page as u8,
                            fade: 0,
                        });
                    }
                    self.set_engine_flag(vars::SF_CHAANIME + page, false);
                    self.line_done(page);
                    // 0x47CB1B: a line ending with 0x18 or 0x1A, or 0x08, or in a page whose
                    // format clears it (flag bit 1 of `$W[4363 + 10 * page]`'s format), commits
                    // the page; another waits in the page.
                    let format = self.globals[vars::SW_MESWINDOWCONF0 + 1 + 10 * page];
                    let keeps = usize::try_from(format)
                        .ok()
                        .and_then(|f| self.mes_format(f))
                        .is_some_and(|words| words[0] & 2 != 0);
                    if keeps && !matches!(self.pages[page].end, 0x08 | 0x18 | 0x1A) {
                        self.keep_backlog_line(page);
                    } else {
                        self.commit_backlog(page, ctx);
                    }
                    // 0x47C620 (0x47CC08, 0x47CCB1, 0x47CCFA): ending a line yields the frame
                    // so the next `Mes` runs on the following frame with fresh input (and
                    // fast-forward advances at most one line per frame).
                    return Ok(Flow::Block);
                }
            }
            MessWindow => {
                let kind = o.byte()?;
                if (5..=7).contains(&kind) {
                    let page = self.eval(id, o.expr()?)?;
                    self.threads[id].words[word::PAGE] = page;
                }
                let page = page_index(self.threads[id].words[word::PAGE])?;
                let open_flag = vars::SF_MESWINDOW0OPENFL + usize::from(page);
                let open = match kind {
                    1 | 6 => true,
                    0 | 4 | 5 | 7 => false,
                    // 2 and 3 wait for the window's fade, which the host does not report.
                    _ => return Ok(Flow::Next),
                };
                if self.engine_flag(open_flag) != open {
                    self.set_engine_flag(open_flag, open);
                    self.globals[vars::SW_MESWINDOW0ALPHA + usize::from(page)] =
                        if open { 256 } else { 0 };
                    (ctx.events)(VmEvent::Window { page, open });
                    // impacto waits one frame for the fade to start, except for these two.
                    if kind != 4 && kind != 7 {
                        return Ok(Flow::Block);
                    }
                }
            }
            MesCls => match o.byte()? {
                // Hide every page: their lines are done. The lines for the backlog stay.
                1 => {
                    for page in &mut self.pages {
                        page.waiting = false;
                    }
                }
                kind => return Err(Fault::Unsupported(kind)),
            },
            // MesSync plays lines that `Mes` queued with the sync bit; here `Mes` shows every
            // line at once, so there is nothing left to synchronise.
            MesSync | MesVoiceWait => {}

            // Choices.
            Sel => match o.byte()? {
                0 => {
                    let savepoint = o.word()?;
                    let page = page_index(self.threads[id].words[word::PAGE])?;
                    let saved = self.sel_save_point(usize::from(page), savepoint);
                    self.globals[vars::SW_SELECTARG] = self.eval(id, o.expr()?)?;
                    self.globals[vars::SW_SELECTALPHA] = 0;
                    self.selection.choices.len = 0;
                    if saved {
                        return Ok(Flow::Block);
                    }
                }
                kind @ (1 | 2) => {
                    let string = o.string()?;
                    let item = self.string_ref(id, string)?;
                    self.selection.choices.push(item)?;
                    if kind == 2 {
                        self.eval(id, o.expr()?)?;
                    }
                }
                kind => return Err(Fault::Unsupported(kind)),
            },
            // `Game.exe` 0x47D310. Type 0 fades the choices in by 0x10 a frame, then takes the
            // quick save "at events"; without it the game steps over the 12 bytes after the
            // instruction, the system data saves the scripts put there (0x47D727).
            Select => match o.byte()? {
                0 => {
                    let alpha = self.globals[vars::SW_SELECTALPHA];
                    if alpha == 0 {
                        let mut texts = [Text::new(&[]); MAX_CHOICES];
                        let n = self.texts(self.selection.choices.as_slice(), &mut texts)?;
                        (ctx.events)(VmEvent::Choices(&texts[..n]));
                    }
                    if alpha < 0x100 {
                        self.globals[vars::SW_SELECTALPHA] = alpha + 0x10;
                        self.set_engine_flag(vars::SF_SELECTFADE, true);
                        return Ok(Flow::Retry);
                    }
                    let page = usize::from(page_index(self.threads[id].words[word::PAGE])?);
                    // Flag 1213 + page (0x47D68D), which impacto names SF_CHAANIME.
                    self.set_engine_flag(vars::SF_CHAANIME + page, false);
                    if !self.choice_save(ctx) {
                        self.threads[id].set_ip(ins.end + 12);
                    }
                    self.set_engine_flag(vars::SF_SELECTFADE, false);
                    return Ok(Flow::Block);
                }
                1 => {
                    let count = self.selection.choices.len as i32;
                    match self.take_answer() {
                        Some(pick) if (0..count).contains(&pick) => self.selection.picked = pick,
                        _ => return Ok(Flow::Retry),
                    }
                }
                // The choices fade out, then the next line takes a save point (0x47D481).
                2 => {
                    let alpha = self.globals[vars::SW_SELECTALPHA];
                    if alpha != 0 {
                        self.globals[vars::SW_SELECTALPHA] = alpha - 0x10;
                        self.set_engine_flag(vars::SF_SELECTFADE, true);
                        return Ok(Flow::Retry);
                    }
                    self.set_engine_flag(vars::SF_SELECTFADE, false);
                    let page = usize::from(page_index(self.threads[id].words[word::PAGE])?);
                    self.set_engine_flag(vars::SF_LINEDONE0 + page, true);
                    let dest = self.eval(id, o.expr()?)?;
                    self.set_global(dest, self.selection.picked)?;
                    let picked = usize::try_from(self.selection.picked).ok();
                    if let Some(&choice) =
                        picked.and_then(|i| self.selection.choices.as_slice().get(i))
                    {
                        self.commit_choice(page, choice, ctx);
                    }
                }
                kind => return Err(Fault::Unsupported(kind)),
            },
            SystemMes => {
                let mode = o.byte()?;
                o.byte()?;
                if mode & 0x80 != 0 {
                    return Err(Fault::Unsupported(mode));
                }
                let mut kind = mode & 0x3F;
                if kind > 0x10 {
                    kind -= 0x10;
                }
                let sb = &mut self.system_box;
                match kind {
                    0 | 1 => {
                        sb.messages.len = 0;
                        sb.choices.len = 0;
                        sb.shown = false;
                    }
                    // Also clears the answer (`Game.exe` 0x458685).
                    2 => {
                        self.eval(id, o.expr()?)?;
                        self.globals[vars::SW_SYSSEL] = 0xFF;
                    }
                    3 | 4 => {
                        let string = o.string()?;
                        let item = self.string_ref(id, string)?;
                        let list = if kind == 3 {
                            &mut self.system_box.messages
                        } else {
                            &mut self.system_box.choices
                        };
                        list.push(item)?;
                    }
                    5 if self.engine_flag(vars::SF_SYSMESNOWAIT) => {}
                    5 => {
                        if !self.system_box.shown {
                            self.system_box.shown = true;
                            let mut messages = [Text::new(&[]); MAX_CHOICES];
                            let mut choices = [Text::new(&[]); MAX_CHOICES];
                            let m =
                                self.texts(self.system_box.messages.as_slice(), &mut messages)?;
                            let c = self.texts(self.system_box.choices.as_slice(), &mut choices)?;
                            (ctx.events)(VmEvent::SystemMessage {
                                messages: &messages[..m],
                                choices: &choices[..c],
                            });
                        }
                        let count = self.system_box.choices.len as i32;
                        if count > 0 {
                            match self.take_answer() {
                                Some(pick) if (0..count).contains(&pick) => {
                                    self.globals[vars::SW_SYSSEL] = pick;
                                }
                                _ => return Ok(Flow::Retry),
                            }
                        } else if !self.take_advance() && self.input.pressed & pad::A == 0 {
                            return Ok(Flow::Retry);
                        }
                    }
                    // The box fades in and out by 0x10 a frame, the instruction waiting for
                    // the end (`Game.exe` 0x48261B, 0x48265F); impacto skips both.
                    6 => {
                        let alpha = &mut self.globals[vars::SW_SYSMESALPHA];
                        if *alpha < 0x100 {
                            *alpha = (*alpha + 0x10).min(0x100);
                            return Ok(Flow::Retry);
                        }
                    }
                    7 => {
                        let alpha = &mut self.globals[vars::SW_SYSMESALPHA];
                        if *alpha != 0 {
                            *alpha -= 0x10;
                            return Ok(Flow::Retry);
                        }
                    }
                    8 => {}
                    _ => return Err(Fault::Unsupported(mode)),
                }
            }
            // `Game.exe` 0x482DA0: 0 resets the title state, 1 runs it, others do nothing.
            TitleMenuNew => match o.byte()? {
                0 => {
                    self.globals[vars::SW_TITLEMODE] = 0;
                    self.globals[vars::SW_TITLEDISPCT] = 0;
                    self.title_choice = None;
                    self.title_mode = -1;
                }
                1 => self.title_menu(ctx),
                _ => {}
            },

            // Graphics.
            BGload => return self.bg_load(id, &mut o, ctx),
            // `Game.exe` 0x4857D0: the layer's number word takes 0xFFFF.
            BGrelease => {
                let slot = layer(self.eval(id, o.expr()?)?);
                self.globals[vars::SW_BG1NO + vars::BG_STRUCT * usize::from(slot)] = 0xFFFF;
                (ctx.events)(VmEvent::BackgroundRelease { slot });
            }
            // `Game.exe` 0x484E00 and 0x485340: the two layers exchange their shown flags,
            // their 40-word records and their surfaces; impacto only swaps its sprites.
            BGswap => {
                let (a, b) = self.eval2(id, &mut o)?;
                let (a, b) = (layer(a), layer(b));
                self.swap_layers(a, b, vars::SF_BG1DISP, vars::SW_BG1POSX, vars::SW_BG1SURF);
                (ctx.events)(VmEvent::BackgroundSwap { a, b });
            }
            CHAload => return self.cha_load(id, &mut o, ctx),
            // `Game.exe` 0x485840.
            CHArelease => {
                let slot = layer(self.eval(id, o.expr()?)?);
                self.globals[vars::SW_CHA1NO + vars::CHA_STRUCT * usize::from(slot)] = 0xFFFF;
                (ctx.events)(VmEvent::CharacterRelease { slot });
            }
            CHAswap => {
                let (a, b) = self.eval2(id, &mut o)?;
                let (a, b) = (layer(a), layer(b));
                self.swap_layers(
                    a,
                    b,
                    vars::SF_CHA1DISP,
                    vars::SW_CHA1POSX,
                    vars::SW_CHA1SURF,
                );
                (ctx.events)(VmEvent::CharacterSwap { a, b });
            }
            LoadPic => return self.load_pic(id, &mut o, ctx),
            ReleaseSurf => {
                let surface = self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::PictureRelease { surface });
            }
            Calc => {
                let kind = o.byte()?;
                let mut v = [0; 4];
                for slot in &mut v {
                    *slot = self.eval(id, o.expr()?)?;
                }
                let value = match kind {
                    // `offset + base * sin(angle)`, the sine in 16.16 from the game's table
                    // (0x47B2B2); impacto computes it in floating point.
                    3 => {
                        let [_, base, angle, offset] = v;
                        offset.wrapping_add(base.wrapping_mul(sine(angle as u16)))
                    }
                    // `(multiplier * value * 10 / divider + 5) / 10`, in single precision
                    // and truncated as in the game (0x47B376); impacto computes in double.
                    5 => {
                        let [_, value, multiplier, divider] = v;
                        let x =
                            (multiplier as f32 * value as f32 * 10.0 / divider as f32 + 5.0) / 10.0;
                        truncate(x)
                    }
                    kind => return Err(Fault::Unsupported(kind)),
                };
                self.set_global(v[0], value)?;
            }

            Phone => return self.op_phone(id, ins, ctx),
            // Sound (`sound.rs`).
            BGMplay | BGMstop | SEplay | SEstop | SSEplay | VoicePlay | VoiceStop | SNDpause
            | ResetSoundAll => return self.sound(id, ins.op, &mut o, ctx),

            // Video (`movie.rs`).
            PlayMovie => return self.play_movie(id, &mut o, ctx),
            MovieMain => return self.movie_main(id, &mut o, ctx),

            // Saves and system screens.
            Save => return self.op_save(&mut o, ctx),
            AutoSave => return self.op_auto_save(id, &mut o, ins.end, ctx),
            LoadData => return self.op_load_data(id, &mut o),
            SetEVflag => self.op_set_ev_flag(id, &mut o)?,
            SetDic => self.op_set_dic(id, &mut o, ctx)?,
            SystemDataReset => self.op_system_data_reset(&mut o)?,
            BGMflag => {
                let track = self.eval(id, o.expr()?)?;
                self.hear_track(track)?;
            }
            // Type 0 plays two tracks, both heard (0x481FCB).
            BGMduelPlay => {
                if o.byte()? == 0 {
                    let (a, b) = self.eval2(id, &mut o)?;
                    self.hear_track(a)?;
                    self.hear_track(b)?;
                } else {
                    self.eval_all(id, ins)?;
                }
            }
            // Type 0 registers the TIPS table; the others drive the TIPS screen.
            Tips => {
                let kind = o.byte()?;
                if kind == 0 {
                    self.register_tips(id, o.label()?)?;
                } else {
                    (ctx.events)(VmEvent::Screen { op: ins.op, kind });
                }
            }
            GetSystemStatus => {
                let kind = self.eval(id, o.expr()?)?;
                // `Game.exe` 0x482830. Kinds 1 to 4 and 15 tell whether a sound channel is
                // idle, 11 to 14 and 17 a value of a playing one: the VM plays no sound, so
                // channels are idle. 5 is fast forward, 10 auto mode. SG0 asks for 1, 2, 5
                // and 10; impacto answers 1 for 1 and 11 and nothing for 2.
                let value = match kind {
                    1..=4 | 15 => 1,
                    11..=14 | 17 => 0,
                    5 => i32::from(self.message.skip),
                    10 => i32::from(self.play_mode() & crate::play_mode::AUTO != 0),
                    // Past the game's table the answer is left as it was.
                    ..=-1 | 18.. => self.threads[id].words[word::SCR_PARAM],
                    // 0, 6 to 9 and 16 read engine state not modeled here.
                    other => return Err(Fault::Unsupported(other as u8)),
                };
                self.threads[id].words[word::SCR_PARAM] = value;
            }
            // SG0: the game only steps over its type byte (0x485A80).
            Unk101B => {}
            MSinit => {
                let kind = self.eval(id, o.expr()?)?;
                if !self.ms_init(kind) {
                    return Err(Fault::Unsupported(kind as u8));
                }
            }
            SystemMenu | SaveMenu | Option | Album | SoundMenu | MovieMode | ClistInit | Help
            | MesRev => {
                let kind = o.byte()?;
                self.eval_all(id, ins)?;
                (ctx.events)(VmEvent::Screen { op: ins.op, kind });
            }

            // 0x47DB00: the table's strings start at the number in the label's first word,
            // in the thread's script. The game does not bound the table.
            SetTextTable => {
                let table = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let buffer = self.threads[id].buffer();
                let script = self.script(buffer)?;
                let at = script.label(label).ok_or(Fault::BadLabel(label))? as usize;
                let base = match script.bytes().get(at..at + 2) {
                    Some(&[lo, hi]) => u16::from_le_bytes([lo, hi]),
                    _ => return Err(Fault::BadLabel(label)),
                };
                let slot = usize::try_from(table)
                    .ok()
                    .and_then(|t| self.text_tables.get_mut(t))
                    .ok_or(Fault::OutOfRange {
                        what: "text table",
                        index: table,
                    })?;
                // Lossless: `script` found the buffer, below MAX_BUFFERS.
                *slot = Some((buffer as u8, base));
            }

            ScreenChange => (ctx.events)(VmEvent::ScreenChange),
            ExitGame => (ctx.events)(VmEvent::Exit),
            // 0x47CE10, 0x467190: 24 words at the label, the game's table unbounded.
            SetMesModeFormat => {
                let n = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let script = self.thread_script(id)?;
                let at = script.label(label).ok_or(Fault::BadLabel(label))? as usize;
                let bytes = script
                    .bytes()
                    .get(at..at + 2 * MES_FORMAT_WORDS)
                    .ok_or(Fault::BadLabel(label))?;
                let mut words = [0u16; MES_FORMAT_WORDS];
                for (w, b) in words.iter_mut().zip(bytes.chunks_exact(2)) {
                    *w = u16::from_le_bytes([b[0], b[1]]);
                }
                let slot = usize::try_from(n)
                    .ok()
                    .and_then(|n| self.mes_formats.get_mut(n))
                    .ok_or(Fault::OutOfRange {
                        what: "message format",
                        index: n,
                    })?;
                *slot = Some(words);
            }
            // 0x47CE60, 0x468130.
            SetNGmoji => {
                let strings = [o.string()?, o.string()?];
                let buffer = self.threads[id].buffer();
                let script = usize::try_from(buffer)
                    .ok()
                    .and_then(|b| self.buffers.get(b)?.script.as_ref())
                    .ok_or(Fault::BadBuffer(buffer))?;
                for (list, string) in self.ng_moji.iter_mut().zip(strings) {
                    let at = script.string(string).ok_or(Fault::BadString(string))?;
                    ng_glyphs(&script.bytes()[at as usize..], list);
                }
            }
            SetRevMes => return self.op_set_rev_mes(id, &mut o, ctx),
            SetPlayMode => {
                let mode = self.eval(id, o.expr()?)?;
                self.op_set_play_mode(mode);
            }

            // Effects for a renderer, platform services and bookkeeping that do not change
            // what the scripts do next.
            BGsetLink | BGeffectWave | CharaLayerLoad | CreateSurf | SysSel | LoadMovie
            | PlayMovieMemory | SFDpause | VoiceTableLoad | SNDloadStop | SysSeload | SetCutin
            | Presence | SetAchievement | SetPlayer | SignIn | UPLmenuUI | PadAct
            | SetPadCustom | PackFileAddBind | SetX360SysMesPos | GlobalSystemMessage
            | AchChkTitle | DebugPrint => {
                self.eval_all(id, ins)?;
                tracing::trace!(op = %ins.op, "skipped");
            }
        }
        Ok(Flow::Next)
    }

    /// impacto's `TitleMenuNew(1)` for Chaos;Child: the "press start" prompt, then the menu.
    /// `TitleMenuNew(1)`, run each frame by the start script (`Game.exe` 0x45C2F0). The
    /// menu itself is drawn and driven by the presentation layer, which answers with the
    /// item id the game would write.
    fn title_menu<S, F>(&mut self, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        let mode = self.globals[vars::SW_TITLEMODE];
        if matches!(mode, vars::TITLE_PRESS_TO_START | vars::TITLE_MAIN) && self.title_mode != mode
        {
            self.title_mode = mode;
            (ctx.events)(VmEvent::TitleMenu { mode });
        }
        if mode == vars::TITLE_PRESS_TO_START {
            // Logical button 4 (A or Start) or a click; impacto also waits for the prompt's
            // fade-in counter to reach 60, the game does not.
            if self.input.pressed & pad::CUSTOM[4] != 0 || self.input.advance {
                self.globals[vars::SW_TITLEMODE] = vars::TITLE_START_TRANSITION;
                self.globals[vars::SW_TITLEDISPCT] = 0;
                self.globals[vars::SW_TITLEMOVIECT] = 0;
                self.set_engine_flag(vars::SF_TITLEEND, true);
            } else {
                self.globals[vars::SW_TITLEMOVIECT] += 1;
            }
        } else if mode == vars::TITLE_MAIN {
            // The game ends the menu 63 frames after the choice, once its animation has
            // played (counter 0x16D8D34 from 1 to 0x40); impacto ends it at once.
            if let Some((item, frames)) = self.title_choice {
                if frames + 1 < TITLE_CHOICE_FRAMES {
                    self.title_choice = Some((item, frames + 1));
                } else {
                    self.title_choice = None;
                    self.globals[vars::SW_TITLECUR] = item;
                    self.set_engine_flag(vars::SF_TITLEEND, true);
                    self.title_mode = -1;
                }
            } else if let Some(item) = self.take_answer() {
                self.title_choice = Some((item, 1));
            }
        }
    }

    /// Runs every expression operand, as impacto pops them even where it ignores the
    /// values: an expression may assign.
    pub(crate) fn eval_all(&mut self, id: usize, ins: &Instruction) -> Result<(), Fault> {
        for operand in ins.operands() {
            if let Operand::Expr(at) = *operand {
                self.eval(id, at)?;
            }
        }
        Ok(())
    }

    /// Exchanges two layers' shown flags, 40-word records and surfaces (`BGswap`, `CHAswap`).
    fn swap_layers(&mut self, a: u8, b: u8, disp: usize, records: usize, surfaces: usize) {
        let (a, b) = (usize::from(a), usize::from(b));
        let (shown_a, shown_b) = (self.engine_flag(disp + a), self.engine_flag(disp + b));
        self.set_engine_flag(disp + a, shown_b);
        self.set_engine_flag(disp + b, shown_a);
        for i in 0..40 {
            self.globals
                .swap(records + 40 * a + i, records + 40 * b + i);
        }
        self.globals.swap(surfaces + a, surfaces + b);
    }

    pub(crate) fn eval2(&mut self, id: usize, o: &mut Operands) -> Result<(i32, i32), Fault> {
        let a = self.eval(id, o.expr()?)?;
        Ok((a, self.eval(id, o.expr()?)?))
    }

    fn jump(&mut self, id: usize, label: u16) -> Result<(), Fault> {
        let address = self
            .thread_script(id)?
            .label(label)
            .ok_or(Fault::BadLabel(label))?;
        self.threads[id].set_ip(address);
        Ok(())
    }

    fn label_in(&self, buffer: i32, label: u16) -> Result<u32, Fault> {
        self.script(buffer)?
            .label(label)
            .ok_or(Fault::BadLabel(label))
    }

    /// Pushes a return and jumps to `label` of `buffer` (`Call`, `CallFar`, `FlagOnCall`).
    fn call(&mut self, id: usize, buffer: i32, label: u16, return_id: u16) -> Result<(), Fault> {
        let address = self.label_in(buffer, label)?;
        let thread = &mut self.threads[id];
        let depth = thread.words[word::RET_COUNT] as usize;
        if depth >= CALL_STACK {
            return Err(Fault::CallStackOverflow);
        }
        thread.words[word::RET_ID + depth] = i32::from(return_id);
        thread.words[word::RET_BUF + depth] = thread.buffer();
        thread.words[word::RET_COUNT] += 1;
        thread.words[word::SCR_BUF] = buffer;
        thread.set_ip(address);
        Ok(())
    }

    /// `ScriptLoad` (`jump` = `None`) and `LoadJump`, as `Game.exe` 0x47FBB0 and 0x480700 do
    /// them: the first run starts the load and waits, the next one puts the script in place.
    /// impacto loads at once and keeps the threads of the buffer running in the new script.
    fn script_load<S: ScriptSource, F>(
        &mut self,
        id: usize,
        buffer: i32,
        script: i32,
        jump: Option<u16>,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault> {
        let b = usize::try_from(buffer)
            .ok()
            .filter(|&b| b < MAX_BUFFERS)
            .ok_or(Fault::BadBuffer(buffer))?;
        let script_id = ScriptId(u32::try_from(script).map_err(|_| Fault::BadScriptId(script))?);
        self.set_engine_flag(vars::SF_SYSTEMMENUDISABLE2, true);
        let Some(loading) = self.loading.take() else {
            if jump.is_none() && !self.engine_flag(vars::SF_LOADKEEPTHREADS) {
                self.end_threads_in(b);
                for flag in vars::LOAD_CLEARED_FLAGS {
                    self.set_engine_flag(flag, false);
                }
            }
            let into = if jump.is_some() {
                vars::LOAD_STAGING_BUFFER
            } else {
                b
            };
            let mut bytes = self.empty_buffer(into);
            if self.engine_flag(vars::SF_LOADCANCEL) {
                // The game leaves flag 1222 set here.
                self.globals[vars::SW_SCRIPTNO0 + into] = 0xFFFF;
                return Ok(Flow::Next);
            }
            bytes.clear();
            ctx.scripts
                .read(script_id, &mut bytes)
                .map_err(|e| Fault::Load {
                    script: script_id,
                    source: Box::new(e),
                })?;
            self.globals[vars::SW_LOADING] += 1;
            self.loading = Some(Loading { bytes });
            return Ok(Flow::Retry);
        };
        let new = Script::new(loading.bytes)?;
        if let Some(label) = jump {
            let address = new.label(label).ok_or(Fault::BadLabel(label))?;
            self.empty_buffer(b);
            self.threads[id].set_buffer(b);
            self.threads[id].set_ip(address);
        }
        let slot = &mut self.buffers[b];
        slot.script = Some(new);
        slot.id = Some(script_id);
        tracing::debug!(buffer = b, script = script_id.0, "script loaded");
        self.globals[vars::SW_SCRIPTNO0 + b] = script;
        self.globals[vars::SW_LOADEND] = 0;
        self.globals[vars::SW_LOADING] -= 1;
        self.set_engine_flag(vars::SF_SYSTEMMENUDISABLE2, false);
        Ok(Flow::Next)
    }

    /// Whether the line waiting on `page` ends this frame (`MesMain`, 0x47C9A6 to 0x47CAA0):
    /// the player asks to go on, or the auto wait has run down and its voice is over. Auto
    /// mode counts it down at its rate, a forwarding line at the auto speed whatever the
    /// mode. The game counts once the text is all out, which the host's text display holds
    /// back by taking the presses meanwhile; here from the line's first wait.
    fn line_ends(&mut self, page: usize) -> bool {
        // 0x47C680: the phone in use takes the message input.
        let in_phone = self.engine_flag(vars::SF_PHONEUSE);
        let advance = (!in_phone && self.message.page_advance[page]) || self.take_advance();
        let auto_speed = u32::from(self.config().auto_speed());
        let forward = self.pages[page].forward;
        let rate = match forward {
            Some(_) => auto_speed,
            None if in_phone => NO_RATE,
            None => self.message.rate,
        };
        // With no rate, option 0x2EE76B0 lets a line whose wait already ran out end over
        // its voice.
        let cut = rate >= NO_RATE && forward.is_none() && self.config().cuts_voices();
        // Flag 1294 + page drops the wait (0x47C65D).
        let dropped = self.engine_flag(vars::SF_NOAUTOWAIT0 + page);
        let p = &mut self.pages[page];
        if dropped {
            p.auto_wait = 0;
        }
        // Times the game's frame multiplier, which stays 1.
        match forward {
            // 0x47C9C0: a forwarding line's own wait runs first, then drops the auto wait.
            Some(wait) if wait != 0 => {
                let left = wait.saturating_sub(auto_speed);
                p.forward = Some(left);
                if left == 0 {
                    p.auto_wait = 0;
                }
            }
            _ if rate < NO_RATE => p.auto_wait = p.auto_wait.saturating_sub(rate),
            _ => {}
        }
        if advance {
            p.auto_wait = 0;
        }
        let voice_over = self.input.voices >> page & 1 == 0;
        p.auto_wait == 0 && (voice_over || advance || cut)
    }

    /// Glyphs of line `line` of the thread's script, its name apart: the length auto mode
    /// reads (0x465900).
    fn line_glyphs(&self, id: usize, line: u16) -> Result<u32, Fault> {
        let script = self.thread_script(id)?;
        let at = script.string(line).ok_or(Fault::BadString(line))?;
        let text = Text::new(&script.bytes()[at as usize..]);
        let dialogue = text.split_name().map_or(text, |(_, dialogue)| dialogue);
        let glyphs = dialogue
            .tokens()
            .map_while(Result::ok)
            .filter(|t| matches!(t, crate::text::Token::Glyph(_)))
            .count();
        // Lossless: a string is shorter than its script, below 4 GiB.
        Ok(glyphs as u32)
    }

    /// The thread a script's thread pointer names.
    fn thread_of(&self, pointer: i32) -> Result<usize, Fault> {
        let t = (pointer & 0x7FFF_FFFF) as usize;
        if t < self.threads.len() {
            Ok(t)
        } else {
            Err(Fault::BadThread(pointer))
        }
    }

    fn script_id_of(&self, id: usize) -> Result<ScriptId, Fault> {
        let buffer = self.threads[id].buffer();
        usize::try_from(buffer)
            .ok()
            .and_then(|b| self.buffers.get(b))
            .and_then(|b| b.id)
            .ok_or(Fault::BadBuffer(buffer))
    }

    pub(crate) fn string_ref(&self, id: usize, string: u16) -> Result<StringRef, Fault> {
        self.thread_script(id)?
            .string(string)
            .ok_or(Fault::BadString(string))?;
        Ok(StringRef {
            // Lossless: the buffer holds the thread's script, so it is below MAX_BUFFERS.
            buffer: self.threads[id].buffer() as u8,
            script: self.script_id_of(id)?,
            string,
        })
    }

    /// Fills `out` with the texts of `items`; returns how many.
    fn texts<'a>(
        &'a self,
        items: &[StringRef],
        out: &mut [Text<'a>; MAX_CHOICES],
    ) -> Result<usize, Fault> {
        for (slot, item) in out.iter_mut().zip(items) {
            let buffer = &self.buffers[usize::from(item.buffer)];
            // A script loaded into the buffer since the item was added has other strings.
            let bytes = buffer
                .script
                .as_ref()
                .filter(|_| buffer.id == Some(item.script))
                .and_then(|s| {
                    s.string(item.string)
                        .and_then(|at| s.bytes().get(at as usize..))
                })
                .ok_or(Fault::BadBuffer(i32::from(item.buffer)))?;
            *slot = Text::new(bytes);
        }
        Ok(items.len())
    }

    fn thread_word(&mut self, id: usize, index: i32) -> Result<&mut i32, Fault> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.threads[id].words.get_mut(i))
            .ok_or(Fault::BadThreadWord(index))
    }
}

/// The glyphs of a `SetNGmoji` string (0x468130): its bytes two at a time up to the 0xFF,
/// the pairs with the high bit set kept as glyph numbers.
fn ng_glyphs(bytes: &[u8], list: &mut Vec<u16>) {
    list.clear();
    for pair in bytes.chunks(2).take_while(|p| p[0] != 0xFF) {
        if let &[hi @ 0x80..=0xFF, lo] = pair {
            // Once per script, a few dozen glyphs.
            list.push(u16::from_be_bytes([hi, lo]) & 0x7FFF);
        }
    }
}

/// The game's sine in 16.16 fixed point, over a circle of 65536 (`Game.exe` 0x42FA60): a
/// quarter table of 1024 steps holding `floor(65536 * sin)`. Every entry lies at least 0.0009
/// from an integer, so `f64::sin` gives the same floors on any platform.
fn sine(angle: u16) -> i32 {
    let quarter = |i: u32| -> i32 {
        if i >= 0x400 {
            return 0x10000;
        }
        (65536.0 * (f64::from(i) * std::f64::consts::PI / 2048.0).sin()).floor() as i32
    };
    let i = (u32::from(angle) + 8) >> 4 & 0xFFF;
    match i & 0xC00 {
        0x000 => quarter(i),
        0x400 => quarter(0x800 - i),
        0x800 => -quarter(i - 0x800),
        _ => -quarter(0x1000 - i),
    }
}

/// x86's `cvttss2si`: truncation, with 0x8000_0000 for NaN and out-of-range values.
fn truncate(x: f32) -> i32 {
    // NaN is outside every range.
    if (-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        x as i32
    } else {
        i32::MIN
    }
}

/// Frames from the title menu choice to its effect (`Game.exe` 0x45C3A3).
const TITLE_CHOICE_FRAMES: i32 = 0x40;

fn page_index(page: i32) -> Result<u8, Fault> {
    u8::try_from(page)
        .ok()
        .filter(|&p| usize::from(p) < MAX_PAGES)
        .ok_or(Fault::BadPage(page))
}
