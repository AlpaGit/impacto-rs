//! SC3 virtual machine of the MAGES. engine, limited to what STEINS;GATE 0 (Steam) needs.
//!
//! Mapped from the `vm` module of impacto (Committee of Zero), but the reference is the
//! game: where impacto differs from `Game.exe` (Steam build, checked in its decrypted code),
//! this crate does what the game does, and says so where it happens ("`Game.exe` 0x...").
//! The VM reads no file, draws nothing and owns no clock:
//!
//! - scripts come from a [`ScriptSource`] when an instruction loads one;
//! - time advances one [`Vm::frame`] (1/60 s) at a time;
//! - graphics, sound and video instructions become [`VmEvent`]s;
//! - what the player does arrives as the frame's [`Input`];
//! - saves are byte slices the host stores where its platform keeps data ([`save`]).
//!
//! ```text
//! let mut vm = Vm::new(&mut scripts, START_SCRIPT, seed)?;
//! loop {
//!     vm.frame(&input, &mut scripts, &mut |event| presenter.handle(event))?;
//!     input = presenter.input();
//! }
//! ```

pub mod analysis;
mod backlog;
pub mod charset;
pub mod decode;
mod event;
mod exec;
pub mod expr;
mod input;
mod movie;
mod msinit;
pub mod native;
pub mod phone;
mod picture;
pub mod save;
pub mod script;
mod sound;
pub mod text;
pub mod vars;
mod vm;

#[cfg(test)]
mod tests;

pub use decode::{DecodeError, Disassembly, Instruction, Op, Operand, decode};
pub use event::{Input, KEY_ACTIONS, Line, MoviePosition, VmEvent, hud, pad};
pub use input::play_mode;
pub use native::{Native, NativeCall, NativeHost};
pub use script::{Script, ScriptError, ScriptId};
pub use text::{Text, TextError};
pub use vm::{
    DrawItem, Fault, MAX_BUFFERS, MAX_GROUPS, MAX_PAGES, MAX_THREADS, MES_FORMAT_WORDS,
    MES_FORMATS, ScriptSource, TEXT_TABLES, Vm, VmError,
};

/// The script STEINS;GATE 0 (Windows) boots from: `_Startup_win.scx`.
pub const START_SCRIPT: ScriptId = ScriptId(6);
