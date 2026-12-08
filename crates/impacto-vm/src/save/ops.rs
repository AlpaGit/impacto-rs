//! The instructions of the save system and the save points of the message and choice
//! instructions, as `Game.exe` runs them.

use super::{Pending, SaveKind, StorageRequest, StorageStatus, entry, set_bit, system};
use crate::event::VmEvent;
use crate::script::ScriptId;
use crate::text::{Text, Token};
use crate::vars;
use crate::vm::{Ctx, Fault, Flow, Operands, Vm, thread_index, word};

/// `Game.exe`'s `$W[4300]` while no save is possible (title screen, menus).
const NO_CHAPTER: i32 = 0xFFFF;

impl Vm {
    /// `Save` (00:2A, `Game.exe` 0x4814A0, kinds by the table at 0x481860). The PC build's
    /// storage state (0x198A394) is never set, so kinds 1, 3, 7 and 10 only clear the
    /// error code, and its storage functions for kinds 2, 6, 8 and 9 are empty.
    pub(crate) fn op_save<S, F>(
        &mut self,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        match kind {
            // Encode the system data (0x47A730); 40 also raises flag 1370 (0x481505).
            0 | 40 => {
                self.saves.encode_system(&self.flags, &self.globals);
                if kind == 40 {
                    self.set_engine_flag(vars::SF_SAVE40, true);
                }
            }
            1 | 3 | 7 | 10 | 41 | 47 => self.globals[vars::SW_SAVEERRORCODE] = 0,
            // Read the system data (0x47A3E0): 0 if it checks out, 0xFF otherwise (0x48155A).
            4 => {
                let ok = self.saves.decode_system(&mut self.flags, &mut self.globals);
                self.globals[vars::SW_SAVEERRORCODE] = if ok { 0 } else { 0xFF };
                if ok {
                    // 0x47A6D6: the count of story lines read is recomputed from the bits.
                    self.globals[vars::SW_READLINES] = self.count_story_lines_read();
                }
            }
            // Check every slot and upload its thumbnail (0x479B60, 0x479CE0): slots are
            // checked as the host gives them, and the thumbnails are the host's.
            11 | 12 => {}
            16 => self.save_to_menu_slot(ctx)?,
            19 => self.saves.clear_slots(),
            45 => self.set_engine_flag(vars::SF_SAVE45, true),
            46 => self.set_engine_flag(vars::SF_SAVE46, true),
            // 60 first calls 0x4905C0, which prepares the platform's save directory.
            30 | 60 => self.start_storage(StorageRequest::Write, ctx),
            70 => self.start_storage(StorageRequest::Read, ctx),
            80 => self.start_storage(StorageRequest::Probe, ctx),
            31 | 61 | 71 | 81 => return Ok(self.wait_storage()),
            2
            | 5
            | 6
            | 8
            | 9
            | 13..=15
            | 17
            | 18
            | 20..=29
            | 32..=39
            | 42..=44
            | 48
            | 49
            | 54..=59
            | 62..=69
            | 72..=79
            | 82.. => {}
            // 50 to 53 only appear in the console start scripts.
            kind => return Err(Fault::Unsupported(kind)),
        }
        Ok(Flow::Next)
    }

    /// The first instruction of a storage pair: the error code says "busy" until the host
    /// answers (0x477440 and its siblings with argument 1).
    fn start_storage<S, F>(&mut self, request: StorageRequest, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        self.globals[vars::SW_SAVEERRORCODE] = 1;
        if self.saves.host_storage {
            self.saves.pending = Some(Pending { answer: None });
            (ctx.events)(VmEvent::Storage(request));
        } else {
            let status = match request {
                StorageRequest::Probe => StorageStatus::NO_DATA,
                StorageRequest::Read | StorageRequest::Write => StorageStatus::OK,
            };
            self.saves.pending = Some(Pending {
                answer: Some(status.0),
            });
        }
    }

    /// The second instruction of a storage pair (0x4817A4): while the code is 1 it asks
    /// again each frame; the answer clears flag 1226, the saving icon.
    fn wait_storage(&mut self) -> Flow {
        if self.globals[vars::SW_SAVEERRORCODE] != 1 {
            return Flow::Next;
        }
        let answer = self.saves.pending.and_then(|p| p.answer);
        match answer {
            Some(code) if code != 1 => {
                self.saves.pending = None;
                self.globals[vars::SW_SAVEERRORCODE] = i32::from(code);
                self.set_engine_flag(vars::SF_SAVING, false);
                Flow::Next
            }
            _ => Flow::Retry,
        }
    }

    /// `Save(16)`: the save screen's slot (`$W[3724]` kind, `$W[3723]` number) takes the
    /// working copy (0x481612).
    fn save_to_menu_slot<S, F>(&mut self, ctx: &mut Ctx<S, F>) -> Result<(), Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = self.globals[vars::SW_SAVEMENUKIND];
        let slot = self.globals[vars::SW_SAVEMENUSLOT];
        // With another kind the game writes into the working copy itself; the save screen
        // only ever sets 1 or 2.
        let Some(kind) = SaveKind::from_game(kind) else {
            return Ok(());
        };
        let index = slot_index(slot)?;
        self.saves.write_slot(kind, index, 0);
        (ctx.events)(VmEvent::SlotWritten {
            kind,
            // Lossless: below SLOTS.
            slot: index as u8,
            icon: false,
        });
        Ok(())
    }

    /// `AutoSave` (10:22, `Game.exe` 0x485BC0, kinds by the table at 0x485EF8). Its modes
    /// are those of option 0x2EE7694, taken as 0 while flag 1282 is set.
    pub(crate) fn op_auto_save<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        end: u32,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        let mode = if self.engine_flag(vars::SF_NOQUICKSAVE) {
            0
        } else {
            self.saves.system.config.auto_save()
        };
        let chapter = self.globals[vars::SW_CHAPTER] != NO_CHAPTER;
        match kind {
            // A save point: the next instruction runs next frame.
            0xFF => {
                self.set_engine_flag(vars::SF_SAVEPOINT, true);
                return Ok(Flow::Block);
            }
            10 => {
                self.set_engine_flag(vars::SF_SAVEPOINT, true);
                self.saves.savepoint = i32::from(o.word()?);
                return Ok(Flow::Block);
            }
            // At a scene (0) or an event (1): take the save point, then save it in a quick
            // slot unless the slot loaded last came from the same kind of save.
            0 | 1 if chapter => {
                self.save_memory();
                let (origin, modes) = if kind == 0 { (1, [2, 3]) } else { (3, [1, 3]) };
                self.auto_quick_save(origin, modes.contains(&mode), ctx);
                self.set_engine_flag(vars::SF_SAVEMEMORY, true);
                self.globals[vars::SW_SAVEORIGIN] = 0;
            }
            // The same without taking a save point (0x485E16, 0x485E5A); note the modes.
            20 | 21 if chapter => {
                let (origin, modes) = if kind == 20 { (1, [1, 2]) } else { (3, [1, 3]) };
                self.auto_quick_save(origin, modes.contains(&mode), ctx);
                self.globals[vars::SW_SAVEORIGIN] = 0;
            }
            // Without a save point the game also steps over the next instruction, the
            // `AutoSave(3)` the scripts always put after it (0x485D26).
            2 if !chapter => self.threads[id].set_ip(end + 3),
            // The quick save of the system menu (0x485D39). The game also sets the volume
            // of system sounds and plays one through an empty function (0x489C20).
            3 => {
                if !self.saves.quick_all_locked() {
                    self.quick_save(0, ctx);
                }
                self.set_engine_flag(vars::SF_SAVEMEMORY, false);
            }
            5 if chapter => {
                self.save_memory();
                self.set_engine_flag(vars::SF_SAVEMEMORY, true);
                self.globals[vars::SW_SAVEORIGIN] = 0;
            }
            _ => {}
        }
        Ok(Flow::Next)
    }

    /// The automatic part of `AutoSave` 0, 1, 20 and 21 and of the choice's save.
    fn auto_quick_save<S, F>(&mut self, origin: u32, enabled: bool, ctx: &mut Ctx<S, F>) -> bool
    where
        F: FnMut(VmEvent<'_>),
    {
        if self.globals[vars::SW_SAVEORIGIN] == origin as i32
            || self.saves.quick_all_locked()
            || !enabled
        {
            return false;
        }
        self.quick_save(origin, ctx)
    }

    /// Stamps the time (0x4792C0) and writes the working copy into a quick slot (0x479D90);
    /// the game then shows its save icon for 150 frames (0x2EE56E4).
    fn quick_save<S, F>(&mut self, origin: u32, ctx: &mut Ctx<S, F>) -> bool
    where
        F: FnMut(VmEvent<'_>),
    {
        match self.saves.write_quick(origin) {
            Some(slot) => {
                (ctx.events)(VmEvent::SlotWritten {
                    kind: SaveKind::Quick,
                    // Lossless: below SLOTS.
                    slot: slot as u8,
                    icon: true,
                });
                true
            }
            None => false,
        }
    }

    /// `LoadData` (10:24, 0x485F90): 0 copies a slot into the working copy and restores the
    /// scene from it, any other kind restores the main thread.
    pub(crate) fn op_load_data(&mut self, id: usize, o: &mut Operands) -> Result<Flow, Fault> {
        if o.byte()? == 0 {
            let kind = self.eval(id, o.expr()?)?;
            let slot = self.eval(id, o.expr()?)?;
            // 0x4794D0 copies nothing for another kind.
            if let Some(kind) = SaveKind::from_game(kind) {
                self.saves.read_slot(kind, slot_index(slot)?);
            }
            self.load_memory();
            // 0x47974F, once the flags and words are back: they take the phone's.
            self.reload_conversation()?;
        } else {
            self.load_thread()?;
        }
        Ok(Flow::Next)
    }

    /// `LoadMemory(0)` (0x479678): memory from the working copy, and the words the scripts
    /// rebuild the scene from (scripts, backgrounds, characters, sounds).
    fn load_memory(&mut self) {
        let e = &self.saves.working;
        self.globals[vars::SW_SAVEORIGIN] = e.origin as i32;
        self.phone.state.clone_from(&e.phone);
        self.flags[entry::FLAGS_A].copy_from_slice(&e.flags_a);
        self.flags[entry::FLAGS_B].copy_from_slice(&e.flags_b);
        self.globals[entry::WORDS_A].copy_from_slice(&e.words_a);
        self.globals[entry::WORDS_B].copy_from_slice(&e.words_b);
        let g = &mut self.globals;
        // 0x479754 to 0x479913.
        for (to, from) in [
            (3601, 4311),
            (3602, 4312),
            (3603, 4313),
            (3605, 4310),
            (3634, 4331),
        ] {
            g[to] = g[from];
        }
        for i in 0..4 {
            g[3606 + i] = g[vars::SW_SCRIPTNO0 + 2 + i];
        }
        for i in 0..8 {
            g[3610 + i] = g[vars::SW_BG1NO + vars::BG_STRUCT * i];
            g[3618 + i] = g[vars::SW_CHA1NO + vars::CHA_STRUCT * i];
        }
    }

    /// `LoadMemory(1)` (0x4795A0): the main thread (`$W[3304]`), if it runs a scene (group
    /// 5, 6 or 7), takes the saved call stack and resumes at the save point.
    fn load_thread(&mut self) -> Result<(), Fault> {
        let pointer = self.globals[vars::SW_MAINTHREAD];
        if pointer == 0 {
            return Ok(());
        }
        let t = thread_index(pointer, self.threads.len()).ok_or(Fault::BadThread(pointer))?;
        if !(5..=7).contains(&self.threads[t].words[word::GROUP]) {
            return Ok(());
        }
        let s = &self.saves.working.thread;
        let address = self
            .script(s.buffer)?
            .return_address(s.savepoint as u16)
            .ok_or(Fault::BadReturn(s.savepoint as u16))?;
        let w = &mut self.threads[t].words;
        w[word::EXEC_PRI] = s.exec_pri;
        w[word::GROUP] = s.group;
        w[word::WAIT_COUNT] = s.wait;
        w[word::SCR_PARAM] = s.param;
        w[word::LOOP_COUNT] = s.loop_count;
        w[word::LOOP_LABEL] = s.loop_label;
        w[word::RET_COUNT] = s.ret_count;
        w[word::RET_ID..word::RET_ID + 8].copy_from_slice(&s.ret_id);
        w[word::RET_BUF..word::RET_BUF + 8].copy_from_slice(&s.ret_buf);
        w[word::SCR_BUF] = s.buffer;
        w[word::VARS..word::VARS + 16].copy_from_slice(&s.vars);
        w[word::PAGE] = s.page;
        w[word::SCR_ADDR] = address as i32;
        Ok(())
    }

    /// `SetEVflag` (10:29, 0x4860D0): a CG is seen, for the gallery.
    pub(crate) fn op_set_ev_flag(&mut self, id: usize, o: &mut Operands) -> Result<(), Fault> {
        let cg = self.eval(id, o.expr()?)?;
        let i = usize::try_from(cg)
            .ok()
            .filter(|&i| i < system::CGS)
            .ok_or(Fault::OutOfRange {
                what: "CG",
                index: cg,
            })?;
        set_bit(&mut self.saves.system.cgs, i);
        Ok(())
    }

    /// A music track played (`BGMplay` 0x480C89, `BGMflag` 0x4818FD, `BGMduelPlay`
    /// 0x481FCB): the music mode unlocks it.
    pub(crate) fn hear_track(&mut self, track: i32) -> Result<(), Fault> {
        let slot = usize::try_from(track)
            .ok()
            .and_then(|t| self.saves.system.tracks.get_mut(t))
            .ok_or(Fault::OutOfRange {
                what: "music track",
                index: track,
            })?;
        *slot = 1;
        Ok(())
    }

    /// `SetDic` (10:27, 0x485FF0): unlocks a TIP; type 1 also sets a flag to whether it was
    /// new, types 0 and 1 announce it.
    pub(crate) fn op_set_dic<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<(), Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        let tip = self.eval(id, o.expr()?)?;
        let flag = if kind == 1 {
            Some(self.eval(id, o.expr()?)?)
        } else {
            None
        };
        let new = self.unlock_tip(tip, kind < 2, ctx)?;
        if let Some(flag) = flag {
            self.set_flag(flag, new)?;
        }
        self.globals[vars::SW_TIPID] = tip;
        Ok(())
    }

    /// Sets state 0 of a TIP if it is not (0x45CD40), announces it if `announce` and the
    /// option say so (0x451260) and adds it to the new TIPS (0x451060). Returns whether it
    /// was new.
    fn unlock_tip<S, F>(
        &mut self,
        tip: i32,
        announce: bool,
        ctx: &mut Ctx<S, F>,
    ) -> Result<bool, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let bad = Fault::OutOfRange {
            what: "TIP",
            index: tip,
        };
        let t = usize::try_from(tip).map_err(|_| bad)?;
        let s = &mut self.saves.system;
        if super::bit(&s.tips, t * 3) {
            return Ok(false);
        }
        if !set_bit(&mut s.tips, t * 3) {
            return Err(Fault::OutOfRange {
                what: "TIP",
                index: tip,
            });
        }
        // The game has no bound here; 300 new TIPS at once never happens.
        if s.new_tips_len < system::NEW_TIPS {
            // Lossless: set_bit succeeded, so t * 3 < 8192.
            s.new_tips[s.new_tips_len] = t as u16;
            s.new_tips_len += 1;
        }
        if announce && s.config.tips_notification() {
            (ctx.events)(VmEvent::TipUnlocked { tip: t as u16 });
        }
        Ok(true)
    }

    /// The TIPS line `at` of `buffer` names (text token 0x16), unlocked as it is shown
    /// (`MesMain`, 0x47C7E0 and 0x47C8D4): here the whole line shows at once.
    pub(crate) fn unlock_line_tips<S, F>(
        &mut self,
        buffer: i32,
        at: u32,
        ctx: &mut Ctx<S, F>,
    ) -> Result<(), Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        // The game lists at most 40 per line (0x17BFA78); the text is read before the
        // unlocks change the VM.
        let mut tips = [0u16; 40];
        let mut n = 0;
        let bytes = &self.script(buffer)?.bytes()[at as usize..];
        for token in Text::new(bytes).tokens() {
            if let (Ok(Token::UnlockTip(tip)), Some(slot)) = (token, tips.get_mut(n)) {
                *slot = tip;
                n += 1;
            }
        }
        for &tip in &tips[..n] {
            self.unlock_tip(i32::from(tip), true, ctx)?;
        }
        Ok(())
    }

    /// `Tips(0)` (10:33, 0x486540): registers the TIPS table at a label (0x458CB0).
    pub(crate) fn register_tips(&mut self, id: usize, label: u16) -> Result<(), Fault> {
        let buffer = self.threads[id].buffer();
        let at = self
            .script(buffer)?
            .label(label)
            .ok_or(Fault::BadLabel(label))?;
        // Lossless: `script` found the buffer, so it is below MAX_BUFFERS.
        self.saves.tips_table = Some((buffer as usize, at));
        Ok(())
    }

    /// `SystemDataReset` (10:14, 0x485940): settings to their defaults (0x491A00); a type
    /// other than 0 also forgets every unlock, slot and flag 800-1199, and `$W[600..1000)`.
    pub(crate) fn op_system_data_reset(&mut self, o: &mut Operands) -> Result<(), Fault> {
        let kind = o.byte()?;
        let s = &mut self.saves.system;
        s.config = super::ConfigBytes::default();
        if kind != 0 {
            // 0x491BD0.
            s.read = system::ReadLines::default();
            s.tracks = [0; system::TRACKS];
            s.cgs = [0; system::CGS / 8];
            s.tips = [0; system::TIP_BYTES];
            // 0x478EE0: slots, order and system image.
            self.saves.clear_slots();
            self.saves.system_image.clear();
            self.flags[system::FLAGS_A].fill(0);
            self.globals[600..1000].fill(0);
        }
        Ok(())
    }

    /// `Mes` reaching a new line after the last one ended (flag 1905 + page, 0x47C3A7):
    /// the working copy takes the save point, unless the scripts asked to skip it (flag
    /// 1288 + page) or the page takes none (bit 2 of `$W[4362 + 10 * page]`).
    pub(crate) fn mes_save_point(&mut self, page: usize) {
        if !self.engine_flag(vars::SF_LINEDONE0 + page) {
            return;
        }
        if self.engine_flag(vars::SF_NOSAVEPOINT0 + page) {
            self.set_engine_flag(vars::SF_NOSAVEPOINT0 + page, false);
        } else if self.globals[vars::SW_MESWINDOWCONF0 + 10 * page] & 4 == 0
            && self.globals[vars::SW_CHAPTER] != NO_CHAPTER
        {
            self.save_memory();
            self.set_engine_flag(vars::SF_SAVEPOINT, true);
            self.set_engine_flag(vars::SF_SAVEMEMORY, true);
        }
        self.set_engine_flag(vars::SF_LINEDONE0 + page, false);
    }

    /// The line of a page ended (`MesMain` 0x47CC7D): it is read, and the next `Mes` takes
    /// a save point.
    pub(crate) fn line_done(&mut self, page: usize) {
        let script = self.globals[vars::SW_SCRIPTID + 2 * page];
        let line = self.globals[vars::SW_LINEID + 2 * page];
        // Sized by the script's strings when loaded, so its bits are allocated once.
        let lines = self
            .buffers
            .iter()
            .find(|b| b.id.is_some_and(|id| id.0 as i32 == script))
            .and_then(|b| b.script.as_ref())
            .map_or(0, |s| s.string_count() as usize);
        self.mark_read(script, line, lines);
        self.set_engine_flag(vars::SF_LINEDONE0 + page, true);
    }

    /// Marks a line read (0x46A220); a first reading of a story script's line counts in
    /// `$W[2003]`.
    /// Marks line `line` of script `script` read (0x46A220).
    pub(crate) fn mark_line_read(&mut self, script: ScriptId, line: u16) {
        // Sized by the script's strings when loaded, so its bits are allocated once.
        let lines = self
            .buffers
            .iter()
            .find(|b| b.id == Some(script))
            .and_then(|b| b.script.as_ref())
            .map_or(0, |s| s.string_count() as usize);
        // Lossless: script ids are below 2^31.
        self.mark_read(script.0 as i32, i32::from(line), lines);
    }

    fn mark_read(&mut self, script: i32, line: i32, lines: usize) {
        let (Ok(script), Ok(line)) = (u32::try_from(script), u16::try_from(line)) else {
            return;
        };
        if self.saves.system.read.mark(script, line, lines) && is_story_script(script) {
            self.globals[vars::SW_READLINES] += 1;
        }
    }

    fn count_story_lines_read(&self) -> i32 {
        let read = &self.saves.system.read;
        let count: u32 = STORY_SCRIPTS
            .iter()
            .map(|&(from, to)| (from..=to).map(|s| read.count(s)).sum::<u32>())
            .sum();
        // Lossless: at most 80,000 lines in the game.
        count as i32
    }

    /// `MesSetID` types 0 and 1 name the save point unless flag 1288 + page skips it
    /// (0x47BA37, 0x47BA69).
    pub(crate) fn mes_set_savepoint(&mut self, page: i32, savepoint: u16) {
        let skip = usize::try_from(page)
            .ok()
            .filter(|&p| p < crate::vm::MAX_PAGES)
            .is_some_and(|p| self.engine_flag(vars::SF_NOSAVEPOINT0 + p));
        if !skip {
            self.saves.savepoint = i32::from(savepoint);
        }
    }

    /// `Sel(0)` takes a save point before the choices, as `Mes` does (0x47D1ED); true if
    /// it did, and the thread then waits a frame.
    pub(crate) fn sel_save_point(&mut self, page: usize, savepoint: u16) -> bool {
        if self.engine_flag(vars::SF_NOSAVEPOINT0 + page) {
            self.set_engine_flag(vars::SF_NOSAVEPOINT0 + page, false);
            return false;
        }
        if self.globals[vars::SW_CHAPTER] == NO_CHAPTER {
            return false;
        }
        self.saves.savepoint = i32::from(savepoint);
        self.save_memory();
        self.set_engine_flag(vars::SF_SAVEPOINT, true);
        self.set_engine_flag(vars::SF_SAVEMEMORY, true);
        true
    }

    /// Once the choices have faded in (`Select(0)`, 0x47D68D): the quick save "at events"
    /// (option bit 0). Returns whether it saved; the game skips the system data saves that
    /// follow when it did not.
    pub(crate) fn choice_save<S, F>(&mut self, ctx: &mut Ctx<S, F>) -> bool
    where
        F: FnMut(VmEvent<'_>),
    {
        let mode = if self.engine_flag(vars::SF_NOQUICKSAVE) {
            0
        } else {
            self.saves.system.config.auto_save()
        };
        let saved = self.auto_quick_save(2, mode & 1 != 0, ctx);
        self.globals[vars::SW_SAVEORIGIN] = 0;
        saved
    }

    /// One frame of play time (0x48A9C0): every 60 frames, a second more for this session
    /// (`$W[2187]`), the save (`$W[4304]`, up to 999:59:59) and the whole game (`$W[2001]`,
    /// up to 99,999:59:59).
    pub(crate) fn tick_play_time(&mut self) {
        let s = &mut self.saves;
        s.second_frames += 1;
        if s.second_frames < 60 {
            return;
        }
        s.second_frames = 0;
        let g = &mut self.globals;
        g[vars::SW_SESSIONTIME] = g[vars::SW_SESSIONTIME].wrapping_add(1);
        g[vars::SW_PLAYTIME] = (g[vars::SW_PLAYTIME] + 1).min(3_599_999);
        g[vars::SW_TOTALPLAYTIME] = (g[vars::SW_TOTALPLAYTIME] + 1).min(359_999_999);
    }
}

fn slot_index(slot: i32) -> Result<usize, Fault> {
    usize::try_from(slot)
        .ok()
        .filter(|&s| s < super::SLOTS)
        .ok_or(Fault::OutOfRange {
            what: "save slot",
            index: slot,
        })
}

/// Scripts whose lines count in `$W[2003]` (`Game.exe` list at 0x5CB000).
const STORY_SCRIPTS: [(u32, u32); 3] = [(16, 56), (66, 78), (91, 101)];

fn is_story_script(script: u32) -> bool {
    STORY_SCRIPTS
        .iter()
        .any(|&(from, to)| (from..=to).contains(&script))
}
