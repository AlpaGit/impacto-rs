//! The system menus of STEINS;GATE 0 (Steam), ported from `Game.exe` rather than from
//! impacto, which has none of them for this game.
//!
//! In SG0 the scripts drive the menus: they open and close them, count their fades in work
//! variables and act on what was picked. The executable's part is what this crate ports,
//! function by function (each one names its address in the decrypted `Game.exe`):
//!
//! - an instruction's native step (`TitleMenuNew(1)`, `SystemMenu(1)`, `SystemMes(n)`),
//!   which reads the input and the script's variables and writes them back;
//! - the drawing the engine does every frame from that state, into a [`DrawList`] of the
//!   game's own terms: texture slots, source rectangles, the 1920x1080 screen.
//!
//! Nothing here allocates per frame, reads files or keeps a clock: frames are 1/60 s steps,
//! randomness comes from the VM ([`script::GameRand`]), textures from the caller. Input is
//! pad buttons plus a pointer ([`MenuInput`]): the mouse, or a finger on Android and the web,
//! hit-tested against the rectangles registered by the previous draw, as the game does.
//!
//! The menus: [`title::TitleMenu`], [`sysmes::SysMes`] (message boxes),
//! [`sysmenu::SystemMenu`], [`save::SaveMenu`], [`options::OptionsMenu`],
//! [`backlog::Backlog`], [`tips::TipsMenu`], [`clearlist::ClearList`] and
//! [`extras::ExtrasMenu`] (CG album, sound and movie libraries).

pub mod backlog;
pub mod clearlist;
pub mod draw;
pub mod emblem;
pub mod extras;
pub mod help;
pub mod input;
pub mod options;
pub mod phone;
pub mod save;
pub mod script;
pub mod sysmenu;
pub mod sysmes;
pub mod text;
pub mod tips;
pub mod title;

pub use draw::{DrawCmd, DrawList, HitRect, Rect, Surface};
pub use input::MenuInput;
pub use script::{GameRand, ScriptVars};

/// The language `Game.exe` was started in, from its command line (`Game.exe` 0x490E60 reads
/// it, 0x5909xx names them). The Steam build starts in English (`launcher.exe EN`), which the
/// French patch keeps; a few screens lay out differently in Japanese.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Japanese,
    English,
    SimplifiedChinese,
    TraditionalChinese,
}
