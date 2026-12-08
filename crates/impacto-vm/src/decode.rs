//! Instruction set of STEINS;GATE 0, decoded without executing anything.
//!
//! An instruction starts with two bytes: a group (bit 7 is a flag, see `MemberWrite`) and an
//! opcode in that group; a group byte of `0xFE` instead starts a bare expression statement.
//!
//! Operand layouts come from impacto's Chaos;Child instruction set (`opcodetables_cc.h` and
//! the `inst_*.cpp` files), the closest game it supports, limited to the instructions the
//! STEINS;GATE 0 scripts use: anything else is an unknown opcode. Every difference found on
//! the real scripts is marked `SG0:` below. `sg0-script check` decodes every label of the 178
//! scripts and must stay clean.
//!
//! The decoder is the only place that knows operand layouts: the VM executes the decoded
//! [`Instruction`], the disassembler prints it.

use std::fmt;

use crate::expr::{self, ExprError};

/// Most operands of one instruction (`Phone` type 0: a type byte and seven labels).
pub const MAX_OPERANDS: usize = 8;

/// Byte that starts an expression statement instead of an instruction.
const EXPRESSION_STATEMENT: u8 = 0xFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand {
    /// An 8-bit value, usually a type or channel that selects the instruction's behavior.
    Byte(u8),
    /// A raw 16-bit value.
    Word(u16),
    /// A label number of the script the instruction is in.
    Label(u16),
    /// A label number of the script in the buffer given by the previous expression.
    FarLabel(u16),
    /// A string number of the script the instruction is in.
    String(u16),
    /// A return id: an index into the return table of the calling script.
    ReturnId(u16),
    /// An expression starting at this offset of the script.
    Expr(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("instruction at {at:#x} runs past the end of the script")]
    Truncated { at: u32 },
    #[error("unknown opcode {group:02X}:{opcode:02X} at {at:#x}")]
    UnknownOpcode { group: u8, opcode: u8, at: u32 },
    #[error("{op} at {at:#x}: type {kind} has no known operand layout")]
    UnknownType { op: Op, kind: u8, at: u32 },
    #[error("instruction at {at:#x}: {source}")]
    Expr { at: u32, source: ExprError },
}

macro_rules! ops {
    ($($group:literal : $opcode:literal => $name:ident,)*) => {
        /// The instructions of STEINS;GATE 0, named as in impacto where it has them.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Op {
            /// A bare expression statement (`0xFE`), usually assignments.
            Expression,
            $($name,)*
        }

        impl Op {
            pub fn name(self) -> &'static str {
                match self {
                    Op::Expression => "Expression",
                    $(Op::$name => stringify!($name),)*
                }
            }
        }

        fn lookup(group: u8, opcode: u8) -> Option<Op> {
            match (group, opcode) {
                $(($group, $opcode) => Some(Op::$name),)*
                _ => None,
            }
        }
    };
}

ops! {
    // System.
    0x00:0x00 => End,
    0x00:0x01 => CreateThread,
    0x00:0x04 => ScriptLoad,
    0x00:0x05 => Wait,
    0x00:0x06 => Halt,
    0x00:0x07 => Jump,
    0x00:0x08 => JumpTable,
    0x00:0x0A => If,
    0x00:0x0B => Call,
    0x00:0x0C => JumpFar,
    0x00:0x0D => CallFar,
    0x00:0x0E => Return,
    0x00:0x0F => Loop,
    0x00:0x10 => FlagOnJump,
    0x00:0x11 => FlagOnWait,
    0x00:0x12 => SetFlag,
    0x00:0x13 => ResetFlag,
    0x00:0x15 => KeyOnJump,
    0x00:0x18 => MemberWrite,
    0x00:0x19 => ThreadControl,
    0x00:0x1A => GetSelfPointer,
    0x00:0x1B => LoadJump,
    0x00:0x1F => Switch,
    0x00:0x20 => Case,
    0x00:0x21 => BGMplay,
    0x00:0x22 => BGMstop,
    0x00:0x23 => SEplay,
    0x00:0x24 => SEstop,
    0x00:0x25 => PadAct,
    0x00:0x26 => SSEplay,
    0x00:0x28 => CopyThreadWork,
    0x00:0x29 => UPLmenuUI,
    0x00:0x2A => Save,
    0x00:0x2C => BGMflag,
    0x00:0x2E => Presence,
    0x00:0x2F => SetAchievement,
    0x00:0x30 => SetPlayer,
    0x00:0x31 => VoiceTableLoad,
    0x00:0x32 => SetPadCustom,
    0x00:0x33 => Mwait,
    0x00:0x35 => SignIn,
    0x00:0x37 => VoicePlay,
    0x00:0x38 => VoiceStop,
    0x00:0x3A => BGMduelPlay,
    0x00:0x3B => SNDpause,
    0x00:0x3D => DebugPrint,
    0x00:0x3E => ResetSoundAll,
    0x00:0x3F => SNDloadStop,
    0x00:0x42 => SetX360SysMesPos,
    0x00:0x43 => SystemMes,
    0x00:0x44 => SystemMenu,
    0x00:0x46 => GetSystemStatus,
    0x00:0x4B => SysSeload,
    // SG0, a dummy in Chaos;Child: a wait for a key, `(0, frames)` arming its auto-mode
    // counter, `(1)` waiting (`Game.exe` 0x482BE0). Our name.
    0x00:0x4C => KeyWait,
    0x00:0x50 => PressStartNew,
    0x00:0x51 => GlobalSystemMessage,
    0x00:0x53 => ClickOnJump,
    // SG0, KeyboardOnJump in Chaos;Child: `Call` when a flag has a value (`Game.exe`
    // 0x47F510). Our name.
    0x00:0x54 => FlagOnCall,
    // SG0, GetControl in Chaos;Child: `CallFar` when a flag has a value (`Game.exe`
    // 0x47F640). Our name.
    0x00:0x56 => FlagOnCallFar,
    // SG0: not in Chaos;Child; a mouse test like ClickOnJump (`Game.exe` 0x47F770).
    0x00:0x58 => Unk0058,
    // SG0: not in Chaos;Child, whose KeyboardOnJump (00:54) has this layout and these
    // keyboard ids.
    0x00:0x59 => KeyboardOnJump,
    0x00:0x5F => PackFileAddBind,

    // Graphics and messages.
    0x01:0x00 => CreateSurf,
    0x01:0x01 => ReleaseSurf,
    0x01:0x02 => LoadPic,
    0x01:0x05 => Calc,
    0x01:0x08 => MesSync,
    0x01:0x09 => MesSetID,
    0x01:0x0A => MesCls,
    0x01:0x0B => MesVoiceWait,
    0x01:0x0C => Mes,
    0x01:0x0D => MesMain,
    0x01:0x0E => SetMesModeFormat,
    0x01:0x0F => SetNGmoji,
    0x01:0x10 => MesRev,
    0x01:0x11 => MessWindow,
    0x01:0x12 => Sel,
    0x01:0x13 => Select,
    0x01:0x14 => SysSel,
    0x01:0x21 => SetTextTable,
    0x01:0x22 => PlayMovie,
    0x01:0x23 => MovieMain,
    0x01:0x24 => LoadMovie,
    0x01:0x25 => SetRevMes,
    0x01:0x26 => PlayMovieMemory,
    0x01:0x2B => SFDpause,

    // Game.
    0x10:0x00 => MSinit,
    0x10:0x01 => BGload,
    0x10:0x02 => BGswap,
    0x10:0x04 => BGsetLink,
    0x10:0x05 => CHAload,
    0x10:0x06 => CHAswap,
    0x10:0x0B => CharaLayerLoad,
    0x10:0x10 => BGrelease,
    0x10:0x11 => CHArelease,
    0x10:0x13 => Option,
    0x10:0x14 => SystemDataReset,
    0x10:0x1A => Help,
    // SG0: a dummy in Chaos;Child.
    0x10:0x1B => Unk101B,
    0x10:0x1D => SoundMenu,
    0x10:0x1F => Album,
    0x10:0x20 => MovieMode,
    0x10:0x21 => ClistInit,
    0x10:0x22 => AutoSave,
    0x10:0x23 => SaveMenu,
    0x10:0x24 => LoadData,
    0x10:0x27 => SetDic,
    0x10:0x28 => SetPlayMode,
    0x10:0x29 => SetEVflag,
    0x10:0x2A => SetCutin,
    0x10:0x2D => AchChkTitle,
    0x10:0x30 => BGeffectWave,
    0x10:0x33 => Tips,
    0x10:0x34 => TitleMenuNew,
    // SG0: the phone (Chaos;Child: MapSystem).
    0x10:0x37 => Phone,
    0x10:0x40 => ScreenChange,
    0x10:0x41 => ExitGame,
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One decoded instruction. Copyable and allocation-free: expressions are kept as offsets
/// into the script and evaluated when the instruction runs.
#[derive(Debug, Clone, Copy)]
pub struct Instruction {
    pub op: Op,
    /// Offset of the instruction in its script.
    pub at: u32,
    /// Offset just past the instruction.
    pub end: u32,
    operands: [Operand; MAX_OPERANDS],
    count: u8,
}

impl Instruction {
    pub fn operands(&self) -> &[Operand] {
        &self.operands[..usize::from(self.count)]
    }
}

struct Reader<'a> {
    code: &'a [u8],
    pos: usize,
    ins: Instruction,
}

type Result<T> = std::result::Result<T, DecodeError>;

impl Reader<'_> {
    fn push(&mut self, operand: Operand) {
        // INVARIANT: no layout below pushes more than MAX_OPERANDS operands.
        self.ins.operands[usize::from(self.ins.count)] = operand;
        self.ins.count += 1;
    }

    fn raw_byte(&mut self) -> Result<u8> {
        let b = *self
            .code
            .get(self.pos)
            .ok_or(DecodeError::Truncated { at: self.ins.at })?;
        self.pos += 1;
        Ok(b)
    }

    fn raw_word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes([self.raw_byte()?, self.raw_byte()?]))
    }

    fn byte(&mut self) -> Result<u8> {
        let b = self.raw_byte()?;
        self.push(Operand::Byte(b));
        Ok(b)
    }

    fn word(&mut self) -> Result<()> {
        let w = self.raw_word()?;
        self.push(Operand::Word(w));
        Ok(())
    }

    fn label(&mut self) -> Result<()> {
        let w = self.raw_word()?;
        self.push(Operand::Label(w));
        Ok(())
    }

    fn labels(&mut self, n: usize) -> Result<()> {
        for _ in 0..n {
            self.label()?;
        }
        Ok(())
    }

    fn far_label(&mut self) -> Result<()> {
        let w = self.raw_word()?;
        self.push(Operand::FarLabel(w));
        Ok(())
    }

    fn string(&mut self) -> Result<()> {
        let w = self.raw_word()?;
        self.push(Operand::String(w));
        Ok(())
    }

    fn return_id(&mut self) -> Result<()> {
        let w = self.raw_word()?;
        self.push(Operand::ReturnId(w));
        Ok(())
    }

    fn expr(&mut self) -> Result<()> {
        // Lossless: scripts are checked to fit 32-bit offsets.
        let at = self.pos as u32;
        self.pos = expr::skip(self.code, self.pos).map_err(|source| DecodeError::Expr {
            at: self.ins.at,
            source,
        })?;
        self.push(Operand::Expr(at));
        Ok(())
    }

    fn exprs(&mut self, n: usize) -> Result<()> {
        for _ in 0..n {
            self.expr()?;
        }
        Ok(())
    }

    fn unknown_type(&self, kind: u8) -> DecodeError {
        DecodeError::UnknownType {
            op: self.ins.op,
            kind,
            at: self.ins.at,
        }
    }
}

/// Decodes the instruction at `at`.
///
/// # Errors
/// An opcode or a type byte whose layout is unknown, or an instruction cut by the end of
/// `code`.
pub fn decode(code: &[u8], at: u32) -> Result<Instruction> {
    let start = at as usize;
    let group = *code.get(start).ok_or(DecodeError::Truncated { at })?;
    let mut r = Reader {
        code,
        pos: start + 1,
        ins: Instruction {
            op: Op::Expression,
            at,
            end: at,
            operands: [Operand::Byte(0); MAX_OPERANDS],
            count: 0,
        },
    };
    if group == EXPRESSION_STATEMENT {
        r.expr()?;
    } else {
        let opcode = r.raw_byte()?;
        let op = lookup(group & 0x7F, opcode).ok_or(DecodeError::UnknownOpcode {
            group: group & 0x7F,
            opcode,
            at,
        })?;
        r.ins.op = op;
        // impacto reads a byte and an immediate for a `MemberWrite` whose group has bit 7
        // set (another game); `Game.exe` masks the bit for every instruction (0x47F106) and
        // its MemberWrite always reads two expressions (0x480660). SG0 never sets it.
        operands(&mut r, op)?;
    }
    // Lossless: `pos` only moved inside `code`, whose length fits 32 bits.
    r.ins.end = r.pos as u32;
    Ok(r.ins)
}

/// Reads the operands of `op`, following impacto's `Pop*` sequence for Chaos;Child.
fn operands(r: &mut Reader, op: Op) -> Result<()> {
    use Op::*;
    match op {
        Expression | End | Halt | Return | GetSelfPointer | SetPadCustom | ResetSoundAll
        | SNDloadStop | SysSeload | PackFileAddBind | MesVoiceWait | CharaLayerLoad
        | AchChkTitle | ScreenChange | ExitGame => Ok(()),

        Wait | SetFlag | ResetFlag | Switch | SSEplay | BGMflag | VoiceTableLoad
        | SetX360SysMesPos | GetSystemStatus | ReleaseSurf | LoadMovie | MSinit | BGrelease
        | CHArelease | SetPlayMode | SetEVflag => r.expr(),

        ScriptLoad | ThreadControl | Mwait | DebugPrint | BGswap | CHAswap | BGload => r.exprs(2),
        PadAct | LoadPic => r.exprs(3),
        CopyThreadWork => r.exprs(4),

        UPLmenuUI | SetPlayer | SNDpause | BGMstop | SEstop | MesMain | MesRev
        | SystemDataReset | Option | Unk101B | Help | SoundMenu | Album | MovieMode | ClistInit
        | TitleMenuNew | MovieMain | SFDpause | Save | SystemMenu => r.byte().map(drop),
        // SG0: a type byte (0 then 1 in the console start scripts), none in Chaos;Child.
        SignIn => r.byte().map(drop),

        CreateThread => {
            r.exprs(2)?;
            r.far_label()
        }
        Jump => r.label(),
        JumpTable | LoadJump | Case | SetMesModeFormat | SetTextTable => {
            r.expr()?;
            r.label()
        }
        If | FlagOnJump | ClickOnJump => {
            r.byte()?;
            r.expr()?;
            r.label()
        }
        // Types 2 and 3 test a rectangle: four expressions (`Game.exe` 0x47F793).
        Unk0058 => {
            if matches!(r.byte()?, 2 | 3) {
                r.exprs(4)?;
            } else {
                r.expr()?;
            }
            r.label()
        }
        Call => {
            r.label()?;
            r.return_id()
        }
        JumpFar => {
            r.expr()?;
            r.far_label()
        }
        CallFar => {
            r.expr()?;
            r.far_label()?;
            r.return_id()
        }
        Loop => {
            r.label()?;
            r.expr()
        }
        FlagOnWait | Presence | VoiceStop => {
            r.byte()?;
            r.expr()
        }
        KeyOnJump | KeyboardOnJump => {
            r.byte()?;
            r.exprs(2)?;
            r.label()
        }
        MemberWrite => r.exprs(2),
        BGMplay => {
            if r.byte()? == 2 {
                r.exprs(2)
            } else {
                r.expr()
            }
        }
        SEplay => {
            r.byte()?;
            if r.byte()? != 2 {
                r.exprs(2)?;
            }
            Ok(())
        }
        SetAchievement => {
            if r.byte()? == 1 {
                r.expr()?;
            }
            Ok(())
        }
        VoicePlay => {
            r.byte()?;
            r.exprs(2)
        }
        BGMduelPlay => match r.byte()? {
            0 => r.exprs(2),
            1 => Ok(()),
            2 | 3 => r.expr(),
            kind => Err(r.unknown_type(kind)),
        },
        SystemMes => system_mes(r),
        // SG0: two labels for types 0 and 2, three for type 3, none for 1 and 5 (Chaos;Child:
        // one label for types 0 and 3).
        PressStartNew => match r.byte()? {
            0 | 2 => r.labels(2),
            3 => r.labels(3),
            1 | 5 => Ok(()),
            kind => Err(r.unknown_type(kind)),
        },
        GlobalSystemMessage => {
            if r.byte()? == 0 {
                r.expr()?;
            }
            Ok(())
        }
        KeyWait => {
            if r.byte()? == 0 {
                r.expr()?;
            }
            Ok(())
        }
        // `(value, flag, label, return id)`: 525 times `(1, 2620, 0, n)` after a line, flag
        // 2620 being raised by the phone.
        FlagOnCall => {
            r.byte()?;
            r.expr()?;
            r.label()?;
            r.return_id()
        }
        // `(value, flag, buffer, label, return id)`, twice in `SG0_A02_01`.
        FlagOnCallFar => {
            r.byte()?;
            r.exprs(2)?;
            r.far_label()?;
            r.return_id()
        }

        CreateSurf => {
            r.byte()?;
            r.exprs(3)
        }
        Calc => match r.byte()? {
            3 | 5 => r.exprs(4),
            kind => Err(r.unknown_type(kind)),
        },
        MesSync => {
            if r.byte()? == 10 {
                r.expr()?;
            }
            Ok(())
        }
        MesSetID => match r.byte()? & 0x7F {
            0 => r.word(),
            1 => {
                r.word()?;
                r.expr()
            }
            2 => r.expr(),
            kind => Err(r.unknown_type(kind)),
        },
        MesCls => {
            let kind = r.byte()?;
            match kind {
                0 | 2 | 6 | 8 => r.expr(),
                1 | 3 | 4 | 5 | 7 => Ok(()),
                _ => Err(r.unknown_type(kind)),
            }
        }
        Mes => {
            let kind = r.byte()?;
            if kind & 0x01 != 0 {
                r.expr()?; // voice
            }
            r.expr()?; // character
            if kind & 0x02 != 0 {
                r.expr()?; // animation
            }
            if kind & 0x80 != 0 {
                r.expr()
            } else {
                r.string()
            }
        }
        SetNGmoji => {
            r.string()?;
            r.string()
        }
        MessWindow => {
            if matches!(r.byte()?, 5..=7) {
                r.expr()?;
            }
            Ok(())
        }
        Sel => match r.byte()? {
            0 => {
                r.word()?; // save point
                r.expr()
            }
            1 => r.string(),
            2 => {
                r.string()?;
                r.expr()
            }
            0x81 => r.expr(),
            0x82 => r.exprs(2),
            kind => Err(r.unknown_type(kind)),
        },
        Select => {
            if r.byte()? == 2 {
                r.expr()?;
            }
            Ok(())
        }
        SysSel => {
            if r.byte()? >= 2 {
                r.string()?;
            }
            Ok(())
        }
        PlayMovie => {
            if r.byte()? == 99 {
                r.exprs(2)?;
            } else {
                r.byte()?; // view
            }
            r.exprs(2)
        }
        // `Game.exe` 0x47AA90; impacto reads Chaos;Child's layout.
        SetRevMes => match r.byte()? {
            0 | 2 => r.string(),
            1 => {
                r.exprs(2)?;
                r.string()
            }
            3 => {
                r.string()?;
                r.exprs(3)
            }
            _ => Ok(()),
        },
        PlayMovieMemory => {
            if r.byte()? == 99 {
                r.exprs(3)
            } else {
                r.byte()?;
                r.expr()
            }
        }

        BGsetLink => {
            let id = r.byte()?;
            r.exprs(if id >= 4 { 4 } else { 3 })
        }
        CHAload => {
            r.byte()?;
            r.exprs(2)
        }
        SaveMenu => {
            if r.byte()? == 0 {
                r.byte()?;
            }
            Ok(())
        }
        AutoSave => {
            if r.byte()? == 10 {
                r.word()?; // checkpoint id
            }
            Ok(())
        }
        // `Game.exe` 0x485F90: only type 0 has operands (impacto: also type 10).
        LoadData => {
            if r.byte()? == 0 {
                r.exprs(2)?;
            }
            Ok(())
        }
        SetDic => {
            let kind = r.byte()?;
            r.expr()?;
            if kind == 1 {
                r.expr()?;
            }
            Ok(())
        }
        SetCutin => {
            r.byte()?;
            r.exprs(3)
        }
        BGeffectWave => match r.byte()? {
            // SG0: type 10 has no operand (Chaos;Child: five).
            10 => Ok(()),
            11 => r.exprs(5),
            kind => Err(r.unknown_type(kind)),
        },
        Tips => {
            if r.byte()? == 0 {
                r.label()?;
            }
            Ok(())
        }
        // SG0: layouts read off the scripts; type 0 lists the seven data labels of `_phone`.
        Phone => match r.byte()? {
            0 => r.labels(7),
            1..=4 | 11 | 14 | 40 | 41 | 47 => Ok(()),
            10 | 50 => r.word(),
            12 => r.exprs(2),
            13 => {
                r.expr()?;
                r.word()
            }
            15 | 46 => r.exprs(3),
            42..=44 | 48 => r.expr(),
            kind => Err(r.unknown_type(kind)),
        },
    }
}

fn system_mes(r: &mut Reader) -> Result<()> {
    let mode = r.byte()?;
    r.byte()?; // box id, read by Dash and Chaos;Child
    let msb = mode & 0x80 != 0;
    let mut kind = mode & 0x3F;
    if kind > 0x10 {
        kind -= 0x10;
    }
    match kind {
        0 | 1 | 5..=8 => Ok(()),
        2 => r.expr(),
        3 | 4 if msb => {
            if r.byte()? == 1 {
                r.expr()?;
            }
            if mode & 0x40 != 0 {
                r.expr()?;
            }
            r.expr()
        }
        3 | 4 => r.string(),
        _ => Err(r.unknown_type(mode)),
    }
}

/// Displays an instruction with its operands, expressions in infix form.
pub struct Disassembly<'a> {
    pub code: &'a [u8],
    pub ins: &'a Instruction,
}

impl fmt::Display for Disassembly<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ins = self.ins;
        f.write_str(ins.op.name())?;
        f.write_str("(")?;
        for (i, operand) in ins.operands().iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            match *operand {
                Operand::Byte(b) => write!(f, "{b}")?,
                Operand::Word(w) => write!(f, "{w}")?,
                Operand::Label(l) => write!(f, "label {l}")?,
                Operand::FarLabel(l) => write!(f, "far label {l}")?,
                Operand::String(s) => write!(f, "string {s}")?,
                Operand::ReturnId(id) => write!(f, "return {id}")?,
                Operand::Expr(at) => write!(
                    f,
                    "{}",
                    expr::Display {
                        code: self.code,
                        at: at as usize
                    }
                )?,
            }
        }
        f.write_str(")")
    }
}
