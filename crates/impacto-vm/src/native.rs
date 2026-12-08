//! Screens stepped inside their instruction. In `Game.exe` the title, the system menu, the
//! message box, the save, options, backlog, TIPS, clear list, extras and phone screens run
//! a step from their instruction's handler, and the script reads the results on its next
//! instructions of the same frame (`Album(1)` then `FlagOnJump(1, 1311, ...)`). A host that
//! ports those screens implements [`NativeHost`] and runs frames with [`Vm::frame_with`]: the
//! VM then calls it from the instruction instead of sending [`VmEvent::Screen`] and stepping
//! its own stand-ins (the title menu, the message box).
//!
//! [`VmEvent::Screen`]: crate::VmEvent::Screen

use crate::decode::{Instruction, Op, Operand};
use crate::vm::{Fault, Flow, Vm};

/// The host's screens, called from their instructions.
pub trait NativeHost {
    /// Whether the host runs the screen of `op` with type byte `kind`; asked before the
    /// operands are evaluated. When it does not, the VM runs its stand-in as
    /// [`Vm::frame`] would, so screens can move to the host one at a time.
    fn handles(&self, op: Op, kind: u8) -> bool {
        let _ = (op, kind);
        true
    }

    /// Runs one step of the screen `call` drives. `vm` is the VM between two instructions:
    /// script memory ([`Vm::global`], [`Vm::put_global`], [`Vm::flag`], [`Vm::put_flag`]),
    /// saves, settings and phone. Running frames from here is not allowed.
    fn native(&mut self, vm: &mut Vm, call: &NativeCall<'_>) -> Native;

    /// Updates the phone screen's own state and font-measured words right after a phone
    /// instruction runs, as the game does inside it; the scripts read these words on their
    /// next instruction:
    /// - `Phone(1)`: resets the handset's offset and opacity (0x4705D0);
    /// - `Phone(10)`, no expression: the text replies' lines, the first's into `$W[6650]`
    ///   and `$W[6651]` (0x477040, 0x4772A0);
    /// - `Phone(40)`: clears RINE's measured messages (0x4757A0);
    /// - `Phone(46, sender, kind, content)`: the message's height, the scroll range
    ///   `$W[6653]`, and `$W[6652]` while flag 2610 is set (0x473560);
    /// - `Phone(48, text)`: the input box's lines into `$W[6651]` (0x475000);
    /// - `Phone(49, sender, kind)`: the scroll to that message into `$W[6654]` (0x4745E0).
    ///
    /// The host measures the same way after its own calls that add messages or replies
    /// ([`Vm::phone_pick_reply`], [`Vm::phone_select_reply`],
    /// [`Vm::phone_conversation_step`]) and after a load.
    fn phone_layout(&mut self, vm: &mut Vm, call: &NativeCall<'_>) {
        let _ = (vm, call);
    }
}

/// What the screen's step asks of the script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Native {
    /// Go on with the next instruction, this frame.
    Done,
    /// Stay on the instruction and run it again next frame (a fade, a wait).
    Repeat,
}

/// An instruction for the host's screens, its operands as the game reads them.
#[derive(Debug, Clone, Copy)]
pub struct NativeCall<'a> {
    pub op: Op,
    /// The instruction's type byte.
    pub kind: u8,
    /// Its other byte operands (`SystemMes`'s second byte, `SaveMenu(0)`'s mode).
    pub bytes: &'a [u8],
    /// Its expressions, evaluated in order.
    pub args: &'a [i32],
    /// Its string operand: the script buffer and the string's number (`SystemMes` 3, 4).
    pub string: Option<(u8, u16)>,
    /// The thread running it.
    pub thread: usize,
}

/// Most expressions and bytes of the instructions that go to the host.
const MAX_ARGS: usize = 8;

/// Whether `ins` runs on the host's screens.
pub(crate) fn is_native(ins: &Instruction, host: &dyn NativeHost) -> bool {
    use Op::*;
    let kind = match ins.operands().first() {
        Some(Operand::Byte(b)) => Some(*b),
        _ => None,
    };
    let screen = match ins.op {
        TitleMenuNew | SystemMenu | SystemMes | SaveMenu | Option | MesRev | ClistInit | Album
        | SoundMenu | MovieMode | Help => true,
        // Tips(0) registers the table, a VM matter (0x458CB0).
        Tips => kind != Some(0),
        // The phone's screens; its other types are data (`phone.rs`).
        Phone => matches!(kind, Some(2 | 4)),
        _ => false,
    };
    screen && host.handles(ins.op, kind.unwrap_or(0))
}

impl Vm {
    /// Runs a native instruction on the host's screens.
    pub(crate) fn run_native(
        &mut self,
        id: usize,
        ins: &Instruction,
        host: &mut dyn NativeHost,
    ) -> Result<Flow, Fault> {
        let mut kind = None;
        let (mut bytes, mut nbytes) = ([0u8; MAX_ARGS], 0);
        let (mut args, mut nargs) = ([0i32; MAX_ARGS], 0);
        let mut string = None;
        for operand in ins.operands() {
            match *operand {
                Operand::Byte(b) if kind.is_none() => kind = Some(b),
                Operand::Byte(b) => {
                    *bytes.get_mut(nbytes).ok_or(Fault::TooManyItems)? = b;
                    nbytes += 1;
                }
                Operand::Expr(at) => {
                    let value = self.eval(id, at)?;
                    *args.get_mut(nargs).ok_or(Fault::TooManyItems)? = value;
                    nargs += 1;
                }
                // Lossless: a thread's buffer is below MAX_BUFFERS.
                Operand::String(s) => string = Some((self.threads[id].buffer() as u8, s)),
                _ => return Err(Fault::BadOperand(0)),
            }
        }
        let call = NativeCall {
            op: ins.op,
            kind: kind.unwrap_or(0),
            bytes: &bytes[..nbytes],
            args: &args[..nargs],
            string,
            thread: id,
        };
        Ok(match host.native(self, &call) {
            Native::Done => Flow::Next,
            Native::Repeat => Flow::Retry,
        })
    }
}
