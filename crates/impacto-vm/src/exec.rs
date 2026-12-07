//! What each instruction does (port of impacto's `inst_*.cpp`, Chaos;Child paths).
//!
//! Control flow, memory and threads behave as in impacto. Graphics, sound and video
//! instructions only become [`VmEvent`]s; the instructions that wait for the presentation
//! layer wait for the frame's [`Input`](crate::Input) instead. Instructions whose effect only
//! matters to a renderer or a save system that does not exist yet are traced and skipped.

use crate::decode::{Instruction, Op, Operand};
use crate::event::{Line, VmEvent, pad};
use crate::script::ScriptId;
use crate::text::Text;
use crate::vars;
use crate::vm::{
    CALL_STACK, Ctx, Fault, Flow, MAX_CHOICES, MAX_PAGES, Operands, ScriptSource, StringRef,
    TF_DESTROY, TF_PAUSE, Vm, word,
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
                thread.words[word::SCR_PARAM] = id as i32;
                self.threads[id].words[word::SCR_PARAM] = new as i32;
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
                self.threads[id].words[word::SCR_PARAM] = (id as u32 ^ 0x8000_0000) as i32;
            }
            MemberWrite => {
                // The flag bit of the group byte selects a byte and an immediate.
                let (index, value) = if let Some(Operand::Byte(_)) = ins.operands().first() {
                    (i32::from(o.byte()?), o.int()?)
                } else {
                    let index = self.eval(id, o.expr()?)?;
                    (index, self.eval(id, o.expr()?)?)
                };
                *self.thread_word(id, index)? = value;
            }
            CopyThreadWork => {
                let mut v = [0; 4];
                for slot in &mut v {
                    *slot = self.eval(id, o.expr()?)?;
                }
                let [src, dst, begin, count] = v;
                // impacto: thread 0 stands for the running thread.
                let src = if src == 0 { id as i32 } else { src };
                let dst = if dst == 0 { id as i32 } else { dst };
                for i in 0..count {
                    let value = *self.thread_word_of(src, word::VARS as i32 + begin + i)?;
                    *self.thread_word_of(dst, word::VARS as i32 + begin + i)? = value;
                }
            }
            Wait | Mwait => {
                let frames = self.eval(id, o.expr()?)?;
                let counter = &mut self.threads[id].words[word::WAIT_COUNT];
                // impacto keeps an unsigned counter: `<= 0` is `== 0`.
                if *counter == 0 {
                    *counter = frames.wrapping_add(1);
                }
                *counter = counter.wrapping_sub(1);
                if *counter != 0 {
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
            If | FlagOnJump => {
                let check = o.byte()? != 0;
                let value = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let truth = if ins.op == If {
                    value != 0
                } else {
                    self.get_flag(value)?
                };
                if truth == check {
                    self.jump(id, label)?;
                }
            }
            FlagOnWait => {
                let check = o.byte()? != 0;
                let flag = self.eval(id, o.expr()?)?;
                if self.get_flag(flag)? == check {
                    return Ok(Flow::Retry);
                }
            }
            Call | CallFar => {
                let buffer = if ins.op == CallFar {
                    self.eval(id, o.expr()?)?
                } else {
                    self.threads[id].buffer()
                };
                let label = o.label()?;
                let address = self.label_in(buffer, label)?;
                let return_id = o.return_id()?;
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
                words[word::LOOP_COUNT] = words[word::LOOP_COUNT].wrapping_sub(1);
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
                self.load_into(buffer, script, ctx)?;
            }
            LoadJump => {
                let script = self.eval(id, o.expr()?)?;
                let label = o.label()?;
                let buffer = self.threads[id].buffer();
                self.load_into(buffer, script, ctx)?;
                self.jump(id, label)?;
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
                // impacto's InputDownType: 0 held, 1 pressed, 2-3 repeats (pressed here).
                let state = if down == 0 {
                    self.input.held
                } else {
                    self.input.pressed
                };
                if mask & state != 0 {
                    self.jump(id, label)?;
                }
            }
            // Mouse (`ClickOnJump`, `Unk0058`) and keyboard (`KeyboardOnJump`) shortcuts of
            // the PC version: the input has no mouse or keyboard, so they never jump.
            ClickOnJump | Unk0058 | KeyboardOnJump => {}
            PressStartNew => match o.byte()? {
                // Chaos;Child jumps unconditionally; SG0 adds a second label, the same one
                // in the Windows start script.
                0 => {
                    let label = o.label()?;
                    self.jump(id, label)?;
                }
                1 | 5 => {}
                kind => return Err(Fault::Unsupported(kind)),
            },

            // Messages.
            MesSetID => {
                let kind = o.byte()? & 0x7F;
                let page = match kind {
                    0 => {
                        o.word()?;
                        0
                    }
                    1 => {
                        o.word()?;
                        self.eval(id, o.expr()?)?
                    }
                    _ => self.eval(id, o.expr()?)?,
                };
                self.threads[id].page = page_index(page)?;
            }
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
                let mut character = self.eval(id, o.expr()?)?;
                let animation = if kind & 2 != 0 {
                    Some(self.eval(id, o.expr()?)?)
                } else {
                    None
                };
                let line = o.string()?;
                // impacto: "if (characterId == 32) characterId = 0".
                if character == 32 {
                    character = 0;
                }
                let page = self.threads[id].page;
                let script_id = self.script_id_of(id)?;
                let p = usize::from(page);
                self.globals[vars::SW_LINEID + 2 * p] = i32::from(line);
                self.globals[vars::SW_SCRIPTID + 2 * p] = script_id.0 as i32;
                self.pages[p].waiting = true;
                let script = self.thread_script(id)?;
                let at = script.string(line).ok_or(Fault::BadString(line))?;
                let text = Text::new(&script.bytes()[at as usize..]);
                (ctx.events)(VmEvent::Line(Line {
                    page,
                    script: script_id,
                    line,
                    character,
                    voice,
                    animation,
                    text,
                }));
            }
            MesMain => {
                o.byte()?;
                let page = usize::from(self.threads[id].page);
                if self.pages[page].waiting {
                    if !self.take_advance() {
                        return Ok(Flow::Retry);
                    }
                    self.pages[page].waiting = false;
                    self.set_engine_flag(vars::SF_SHOWWAITICON + page, false);
                }
            }
            MessWindow => {
                let kind = o.byte()?;
                if (5..=7).contains(&kind) {
                    let page = self.eval(id, o.expr()?)?;
                    self.threads[id].page = page_index(page)?;
                }
                let page = self.threads[id].page;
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
                // Hide every page: their lines are done.
                1 => self.pages = Default::default(),
                kind => return Err(Fault::Unsupported(kind)),
            },
            // MesSync plays lines that `Mes` queued with the sync bit; here `Mes` shows every
            // line at once, so there is nothing left to synchronise.
            MesSync | MesVoiceWait => {}

            // Choices.
            Sel => match o.byte()? {
                0 => {
                    o.word()?;
                    self.eval(id, o.expr()?)?;
                    self.selection.choices.len = 0;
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
            Select => match o.byte()? {
                0 => {
                    let mut texts = [Text::new(&[]); MAX_CHOICES];
                    let n = self.texts(self.selection.choices.as_slice(), &mut texts)?;
                    (ctx.events)(VmEvent::Choices(&texts[..n]));
                }
                1 => {
                    let count = self.selection.choices.len as i32;
                    match self.take_answer() {
                        Some(pick) if (0..count).contains(&pick) => self.selection.picked = pick,
                        _ => return Ok(Flow::Retry),
                    }
                }
                2 => {
                    let dest = self.eval(id, o.expr()?)?;
                    self.set_global(dest, self.selection.picked)?;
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
                    2 => {
                        self.eval(id, o.expr()?)?;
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
                    // Fades, which the host does not report.
                    6..=8 => {}
                    _ => return Err(Fault::Unsupported(mode)),
                }
            }
            TitleMenuNew => match o.byte()? {
                1 => self.title_menu(ctx),
                0 | 2 | 3 => {}
                kind => return Err(Fault::Unsupported(kind)),
            },

            // Graphics.
            BGload => {
                let (buffer, id_) = self.eval2(id, &mut o)?;
                let slot = layer(buffer);
                self.globals[vars::SW_BG1NO + vars::BG_STRUCT * usize::from(slot)] = id_;
                (ctx.events)(VmEvent::Background { slot, id: id_ });
            }
            BGrelease => {
                let slot = layer(self.eval(id, o.expr()?)?);
                (ctx.events)(VmEvent::BackgroundRelease { slot });
            }
            BGswap => {
                let (a, b) = self.eval2(id, &mut o)?;
                (ctx.events)(VmEvent::BackgroundSwap {
                    a: layer(a),
                    b: layer(b),
                });
            }
            CHAload => {
                o.byte()?;
                let (buffer, chara) = self.eval2(id, &mut o)?;
                let slot = usize::from(layer(buffer));
                let face = chara >> 16;
                if face != 0 {
                    self.globals[vars::SW_CHA1FACE + vars::CHA_STRUCT * slot] = face;
                }
                self.globals[vars::SW_CHA1NO + vars::CHA_STRUCT * slot] = chara & 0xFFFF;
                (ctx.events)(VmEvent::Character {
                    slot: slot as u8,
                    id: chara & 0xFFFF,
                    face,
                });
            }
            CHArelease => {
                let slot = layer(self.eval(id, o.expr()?)?);
                (ctx.events)(VmEvent::CharacterRelease { slot });
            }
            CHAswap => {
                let (a, b) = self.eval2(id, &mut o)?;
                (ctx.events)(VmEvent::CharacterSwap {
                    a: layer(a),
                    b: layer(b),
                });
            }
            LoadPic => {
                let (surface, archive) = self.eval2(id, &mut o)?;
                let file = self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::Picture {
                    surface,
                    archive,
                    file,
                });
            }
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
                    // CalcSinL: impacto multiplies by the 16.16 sine without shifting back.
                    3 => {
                        let [_, base, angle, offset] = v;
                        let sine = (f64::from(angle) * std::f64::consts::TAU / 65536.0).sin();
                        offset.wrapping_add(base.wrapping_mul((sine * 65536.0) as i32))
                    }
                    // CalcRound: multiplier * value / divider, rounded.
                    5 => {
                        let [_, value, multiplier, divider] = v;
                        let scaled = f64::from(multiplier) * f64::from(value) * 10.0;
                        ((scaled / f64::from(divider) + 5.0) / 10.0) as i32
                    }
                    kind => return Err(Fault::Unsupported(kind)),
                };
                self.set_global(v[0], value)?;
            }

            // Sound.
            BGMplay => {
                let looped = o.byte()? != 0;
                let track = self.eval(id, o.expr()?)?;
                if o.has_more() {
                    self.eval(id, o.expr()?)?;
                }
                self.globals[vars::SW_BGMREQNO] = track;
                (ctx.events)(VmEvent::Bgm { track, looped });
            }
            BGMstop => {
                o.byte()?;
                (ctx.events)(VmEvent::BgmStop);
            }
            SEplay => {
                let channel = o.byte()?;
                if o.byte()? != 2 {
                    let (se, looped) = self.eval2(id, &mut o)?;
                    (ctx.events)(VmEvent::Se {
                        channel,
                        id: se,
                        looped: looped != 0,
                    });
                }
            }
            SEstop => {
                let channel = o.byte()?;
                (ctx.events)(VmEvent::SeStop { channel });
            }
            SSEplay => {
                let se = self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::SystemSe { id: se });
            }
            VoicePlay => {
                let channel = o.byte()?;
                let (file, _looped) = self.eval2(id, &mut o)?;
                (ctx.events)(VmEvent::Voice { channel, file });
            }
            VoiceStop => {
                let channel = o.byte()?;
                self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::VoiceStop { channel });
            }

            // Video, as impacto's PlayMovie and MovieMain: flags tell the scripts where the
            // player is; `Vm::follow_movie` updates them from the host's input.
            PlayMovie => {
                let mode = o.byte()?;
                if mode == 99 {
                    // Resuming a movie when a save is loaded: two expressions instead of a
                    // view byte; the scripts only do it from saves.
                    return Err(Fault::Unsupported(mode));
                }
                let view = o.byte()?;
                let (movie, cancel) = self.eval2(id, &mut o)?;
                let channel = usize::from(mode / 20 != 0);
                let w = 20 * channel;
                self.set_engine_flag(vars::SF_MOVIEFL + channel, cancel != 0);
                self.globals[vars::SW_MOVIE_PLAYNO + w] = movie;
                self.globals[vars::SW_MOVIE_PLAYMODE + w] = i32::from(mode) + w as i32;
                self.globals[vars::SW_MOVIE_PLAYVIEW + w] = i32::from(view);
                self.globals[vars::SW_MOVIE_LOADNO + w] = 0xFFFF;
                self.set_engine_flag(vars::SF_MOVIE_DRAWWAIT + channel, true);
                self.set_engine_flag(vars::SF_MOVIEPLAY + channel, true);
                self.set_engine_flag(vars::SF_MOVIECANCEL + channel, false);
                self.movie_channel = Some(channel);
                (ctx.events)(VmEvent::Movie {
                    id: movie,
                    mode,
                    view,
                    cancelable: cancel != 0,
                });
                return Ok(Flow::Block);
            }
            MovieMain => {
                let kind = o.byte()?;
                let channel = usize::from(kind >= 20);
                let playing = self.engine_flag(vars::SF_MOVIEPLAY + channel);
                match kind % 20 {
                    // Wait for the end.
                    0 => {
                        if playing {
                            return Ok(Flow::Retry);
                        }
                        self.set_engine_flag(vars::SF_MOVIELOADPLAYFL + channel, false);
                        self.set_engine_flag(vars::SF_MOVIE_DRAWWAIT + channel, false);
                        self.clear_movie_numbers(channel);
                    }
                    // Stop.
                    2 => {
                        self.set_engine_flag(vars::SF_MOVIEPLAY + channel, false);
                        self.set_engine_flag(vars::SF_MOVIELOADPLAYFL + channel, false);
                        self.set_engine_flag(vars::SF_MOVIE_DRAWWAIT + channel, false);
                        self.clear_movie_numbers(channel);
                        self.movie_channel = None;
                        (ctx.events)(VmEvent::MovieStop);
                    }
                    // Clean up once ended, without waiting.
                    3 => {
                        if !playing {
                            self.set_engine_flag(vars::SF_MOVIELOADPLAYFL + channel, false);
                            self.clear_movie_numbers(channel);
                        }
                    }
                    _ => return Err(Fault::Unsupported(kind)),
                }
            }

            // Saves and system screens.
            Save => {
                let kind = o.byte()?;
                // TEMP: answer from real save data once there is one (waits for: the save
                // system of sg0-app); until then storage always reports success.
                if matches!(kind, 1 | 4 | 41 | 47) {
                    self.globals[vars::SW_SAVEERRORCODE] = 0;
                }
                (ctx.events)(VmEvent::Save { kind });
            }
            GetSystemStatus => {
                let kind = self.eval(id, o.expr()?)?;
                let value = match kind {
                    // impacto: 1 "no voice playing" (none is waited for here), 5 skip mode,
                    // 10 auto mode, 11 always 1.
                    1 | 11 => 1,
                    5 => 0,
                    10 => i32::from(self.input.auto_mode),
                    _ => self.threads[id].words[word::SCR_PARAM],
                };
                self.threads[id].words[word::SCR_PARAM] = value;
            }
            SystemMenu | SaveMenu | Option | Album | SoundMenu | MovieMode | ClistInit | Help
            | Tips | MesRev | LoadData | Phone | Unk101B => {
                let kind = o.byte()?;
                self.eval_all(id, ins)?;
                (ctx.events)(VmEvent::Screen { op: ins.op, kind });
            }

            // Effects for a renderer, platform services and bookkeeping that do not change
            // what the scripts do next.
            MSinit | BGsetLink | BGeffectWave | CharaLayerLoad | CreateSurf | SetMesModeFormat
            | SetNGmoji | SetTextTable | SetRevMes | SysSel | LoadMovie | PlayMovieMemory
            | SFDpause | VoiceTableLoad | BGMflag | BGMduelPlay | SNDpause | ResetSoundAll
            | SNDloadStop | SysSeload | AutoSave | SetDic | SetEVflag | SetCutin | SetPlayMode
            | Presence | SetAchievement | SetPlayer | SignIn | UPLmenuUI | PadAct
            | SetPadCustom | SystemDataReset | PackFileAddBind | SetX360SysMesPos
            | GlobalSystemMessage | AchChkTitle | DebugPrint | Unk004C | Unk0054 | Unk0056
            | ScreenChange | ExitGame => {
                self.eval_all(id, ins)?;
                tracing::trace!(op = %ins.op, "skipped");
            }
        }
        Ok(Flow::Next)
    }

    /// impacto's `TitleMenuNew(1)` for Chaos;Child: the "press start" prompt, then the menu.
    fn title_menu<S, F>(&mut self, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        let mode = self.globals[vars::SW_TITLEMODE];
        let prompt = mode == vars::TITLE_PRESS_TO_START
            && self.globals[vars::SW_TITLEDISPCT] == vars::TITLE_PROMPT_SHOWN;
        if (prompt || mode == vars::TITLE_MAIN) && self.title_mode != mode {
            self.title_mode = mode;
            (ctx.events)(VmEvent::TitleMenu { mode });
        }
        if prompt {
            if self.input.pressed & pad::A != 0 {
                self.globals[vars::SW_TITLEMODE] = vars::TITLE_START_TRANSITION;
                self.globals[vars::SW_TITLEDISPCT] = 0;
                self.globals[vars::SW_TITLEMOVIECT] = 0;
                self.set_engine_flag(vars::SF_TITLEEND, true);
            } else {
                self.globals[vars::SW_TITLEMOVIECT] += 1;
            }
        } else if mode == vars::TITLE_MAIN {
            // What impacto's title menu does when an item is picked.
            if let Some(item) = self.take_answer() {
                self.globals[vars::SW_TITLECUR] = item;
                self.set_engine_flag(vars::SF_TITLEEND, true);
                self.title_mode = -1;
            }
        }
    }

    /// Runs every expression operand, as impacto pops them even where it ignores the
    /// values: an expression may assign.
    fn eval_all(&mut self, id: usize, ins: &Instruction) -> Result<(), Fault> {
        for operand in ins.operands() {
            if let Operand::Expr(at) = *operand {
                self.eval(id, at)?;
            }
        }
        Ok(())
    }

    fn clear_movie_numbers(&mut self, channel: usize) {
        self.globals[vars::SW_MOVIE_PLAYNO + 20 * channel] = 0xFFFF;
        self.globals[vars::SW_MOVIE_LOADNO + 20 * channel] = 0xFFFF;
    }

    fn eval2(&mut self, id: usize, o: &mut Operands) -> Result<(i32, i32), Fault> {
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

    fn load_into<S: ScriptSource, F>(
        &mut self,
        buffer: i32,
        script: i32,
        ctx: &mut Ctx<S, F>,
    ) -> Result<(), Fault> {
        let b = usize::try_from(buffer).map_err(|_| Fault::BadBuffer(buffer))?;
        let id = u32::try_from(script).map_err(|_| Fault::BadScriptId(script))?;
        self.load(b, ScriptId(id), ctx.scripts)
    }

    fn script_id_of(&self, id: usize) -> Result<ScriptId, Fault> {
        let buffer = self.threads[id].buffer();
        usize::try_from(buffer)
            .ok()
            .and_then(|b| self.buffers.get(b))
            .and_then(|b| b.id)
            .ok_or(Fault::BadBuffer(buffer))
    }

    fn string_ref(&self, id: usize, string: u16) -> Result<StringRef, Fault> {
        let at = self
            .thread_script(id)?
            .string(string)
            .ok_or(Fault::BadString(string))?;
        Ok(StringRef {
            // Lossless: the buffer holds the thread's script, so it is below MAX_BUFFERS.
            buffer: self.threads[id].buffer() as u8,
            script: self.script_id_of(id)?,
            at,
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
                .and_then(|s| s.bytes().get(item.at as usize..))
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

    fn thread_word_of(&mut self, thread: i32, index: i32) -> Result<&mut i32, Fault> {
        let t = usize::try_from(thread)
            .ok()
            .filter(|&t| t < self.threads.len())
            .ok_or(Fault::BadThreadWord(index))?;
        self.thread_word(t, index)
    }
}

/// Scripts name background and character layers by bit (1, 2, 4...); impacto's
/// `GetBufferId` turns that into an index.
fn layer(buffer: i32) -> u8 {
    if buffer > 0 { buffer.ilog2() as u8 } else { 0 }
}

fn page_index(page: i32) -> Result<u8, Fault> {
    u8::try_from(page)
        .ok()
        .filter(|&p| usize::from(p) < MAX_PAGES)
        .ok_or(Fault::BadPage(page))
}
