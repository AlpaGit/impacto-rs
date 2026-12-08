//! Picture loads as `Game.exe` runs them (`BGload` 0x4844D0, `CHAload` 0x485030, `LoadPic`
//! 0x47AF80): the instruction starts the load, then holds its thread frame after frame
//! until the file is read and decoded, one load at a time behind `$W[3301]`. Here the host
//! loads and says through [`Input::loading`](crate::Input::loading) when it is in.

use crate::event::VmEvent;
use crate::vars;
use crate::vm::{Ctx, Fault, Flow, Operands, Vm};

/// What a load instruction's state machine keeps between frames (0x2ED14E0, 0x2ED1500,
/// 0x2ED1340: one per instruction, so another instruction's run picks a load up).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PictureLoad {
    /// A background, with its layer's loading flag.
    Background {
        layer: usize,
    },
    Character,
    Picture,
}

/// Where a load instruction stands as it runs.
enum Step {
    /// No load of its own: it may start one.
    Start,
    /// Its load is on its way, or another instruction's holds `$W[3301]`.
    Wait,
    /// Its load is in, and over.
    Done,
}

impl Vm {
    /// `BGload(buffer, picture)`: a colour (top byte set) fills the layer at once
    /// (0x48456C), anything else is loaded.
    pub(crate) fn bg_load<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let (buffer, picture) = self.eval2(id, o)?;
        let slot = layer(buffer);
        let s = usize::from(slot);
        match self.load_step(|l| matches!(l, PictureLoad::Background { .. })) {
            Step::Wait => return Ok(Flow::Retry),
            Step::Done => return Ok(Flow::Next),
            Step::Start => {}
        }
        self.globals[vars::SW_BG1NO + vars::BG_STRUCT * s] = picture;
        if picture as u32 & 0xFF00_0000 != 0 {
            (ctx.events)(VmEvent::Background { slot, id: picture });
            return Ok(Flow::Block);
        }
        if self.engine_flag(vars::SF_LOADCANCEL) {
            return Ok(Flow::Next);
        }
        self.set_engine_flag(vars::SF_BGLOADING + s, true);
        (ctx.events)(VmEvent::Background { slot, id: picture });
        self.start_load(PictureLoad::Background { layer: s });
        Ok(Flow::Retry)
    }

    /// `CHAload(type, buffer, character | face << 16)`. The character already in the layer
    /// is not loaded again (0x48510B); type 0 then also steps over the `CharaLayerLoad`
    /// that follows it in every script, which does nothing on PC (0x4855F0), so here it
    /// runs. Type 1 marks the layer's number word with bit 28.
    pub(crate) fn cha_load<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        let (buffer, chara) = self.eval2(id, o)?;
        let slot = layer(buffer);
        let s = usize::from(slot);
        match self.load_step(|l| l == PictureLoad::Character) {
            Step::Wait => return Ok(Flow::Retry),
            Step::Done => return Ok(Flow::Next),
            Step::Start => {}
        }
        let (number, face) = (chara & 0xFFFF, chara >> 16);
        if face != 0 {
            self.globals[vars::SW_CHA1FACE + vars::CHA_STRUCT * s] = face;
        }
        let word = vars::SW_CHA1NO + vars::CHA_STRUCT * s;
        if self.globals[word] & 0xFF_FFFF == number || self.engine_flag(vars::SF_LOADCANCEL) {
            return Ok(Flow::Next);
        }
        self.globals[word] = number | if kind != 0 { 0x1000_0000 } else { 0 };
        (ctx.events)(VmEvent::Character {
            slot,
            id: number,
            face,
        });
        self.start_load(PictureLoad::Character);
        Ok(Flow::Retry)
    }

    /// `LoadPic(surface, archive, file)`.
    pub(crate) fn load_pic<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let (surface, archive) = self.eval2(id, o)?;
        let file = self.eval(id, o.expr()?)?;
        match self.load_step(|l| l == PictureLoad::Picture) {
            Step::Wait => return Ok(Flow::Retry),
            Step::Done => return Ok(Flow::Next),
            Step::Start => {}
        }
        if self.engine_flag(vars::SF_LOADCANCEL) {
            return Ok(Flow::Next);
        }
        (ctx.events)(VmEvent::Picture {
            surface,
            archive,
            file,
        });
        self.start_load(PictureLoad::Picture);
        Ok(Flow::Retry)
    }

    /// Where the instruction whose loads `mine` matches stands. Its load ends once the
    /// host has it, or at once when the scripts cancel loads (flag 1850).
    fn load_step(&mut self, mine: impl Fn(PictureLoad) -> bool) -> Step {
        match self.picture_load {
            Some(load) if mine(load) => {
                if self.input.loading && !self.engine_flag(vars::SF_LOADCANCEL) {
                    return Step::Wait;
                }
                self.picture_load = None;
                self.globals[vars::SW_LOADEND] = 0;
                // The game counts a character's two files apart; one here.
                self.globals[vars::SW_LOADING] -= 1;
                self.set_engine_flag(vars::SF_SYSTEMMENUDISABLE2, false);
                if let PictureLoad::Background { layer } = load {
                    self.set_engine_flag(vars::SF_BGLOADING + layer, false);
                }
                Step::Done
            }
            _ if self.globals[vars::SW_LOADEND] != 0 => Step::Wait,
            _ => Step::Start,
        }
    }

    fn start_load(&mut self, load: PictureLoad) {
        self.picture_load = Some(load);
        self.globals[vars::SW_LOADEND] = 1;
        self.globals[vars::SW_LOADING] += 1;
    }
}

/// The layer a buffer bit names: scripts name background and character layers by bit (1,
/// 2, 4...), as `Game.exe` 0x439340 (less one) and impacto's `GetBufferId` read them.
pub(crate) fn layer(buffer: i32) -> u8 {
    if buffer > 0 { buffer.ilog2() as u8 } else { 0 }
}
