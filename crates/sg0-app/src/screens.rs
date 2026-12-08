//! The game's screens ported in `sg0-menus`, stepped from their instructions
//! ([`NativeHost`]) and drawn once a frame into draw lists that the scene paints where the
//! frame's draw list puts them: the title and system menus (draw type 10), the message box
//! (type 11).
//!
//! Screens not ported yet are left to the VM's stand-ins ([`NativeHost::handles`]).

use std::cell::RefCell;

use impacto_vm::{Native, NativeCall, NativeHost, Op, Vm};
use sg0_menus::script::{SW_SYSMENUCT, SW_SYSMENUSHOW};
use sg0_menus::sysmenu::{SaveState, SystemMenu};
use sg0_menus::sysmes::{Step, SysMes, SysMesOp};
use sg0_menus::text::{StrRef, Strings};
use sg0_menus::title::TitleMenu;
use sg0_menus::{DrawList, GameRand, MenuInput, ScriptVars};

/// The title screen is up (`Game.exe` 0x4579E0 draws it rather than the system menu); our
/// name.
const SF_TITLE: usize = 1240;
/// Commands of the busiest screen with room to spare; the lists grow if one needs more.
const LIST_CAPACITY: usize = 512;
const SYSMES_CAPACITY: usize = 128;
/// Writes of one step, with room to spare.
const WRITES_CAPACITY: usize = 16;

pub struct Screens {
    title: TitleMenu,
    system: SystemMenu,
    sysmes: SysMes,
    /// The system menu was drawn this frame: it shows the frame under it in its monitor.
    shows_scene: bool,
    /// This frame's input for the menus; the steps clear what they act on.
    input: MenuInput,
    /// What the menus and the message box drew this frame; their hit rectangles are what
    /// the next frame's steps test the pointer against, as the game does.
    menus: DrawList,
    message_box: DrawList,
    /// A step's writes to script memory, applied when it is over.
    writes: Vec<Write>,
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            title: TitleMenu::default(),
            system: SystemMenu::default(),
            sysmes: SysMes::default(),
            shows_scene: false,
            input: MenuInput::default(),
            menus: DrawList::with_capacity(LIST_CAPACITY),
            message_box: DrawList::with_capacity(SYSMES_CAPACITY),
            writes: Vec::with_capacity(WRITES_CAPACITY),
        }
    }
}

impl Screens {
    /// The input the next frame's steps read.
    pub fn set_input(&mut self, input: MenuInput) {
        self.input = input;
    }

    /// Draws the menus of this frame from the scripts' state (`Game.exe` 0x4579E0, run by
    /// the threads of draw type 10), advancing their animations: once per frame, after the
    /// VM's, and only when a thread of that type is drawn.
    pub fn draw_menus(&mut self, vm: &mut Vm) {
        self.menus.clear();
        self.shows_scene = false;
        let vars = Vars(RefCell::new(vm));
        let word = |i| vars.work(i);
        if word(SW_SYSMENUSHOW) == 0 && word(SW_SYSMENUCT) == 0 && !vars.flag(SF_TITLE) {
            return;
        }
        if vars.flag(SF_TITLE) {
            self.title.draw(&vars, &mut &vars, &mut self.menus);
        } else {
            self.system.draw(&vars, &mut self.menus);
            // 0x48BE50 runs 0x456F70, the monitor, only while the layer is shown.
            self.shows_scene = word(SW_SYSMENUSHOW) != 0;
        }
        // TEMP: the screen opened over the menus ($W[2148]: save, backlog, TIPS, options,
        // extras) (waits for: those screens wired in, one by one)
    }

    /// Draws the message box of this frame (`Game.exe` 0x458200, run by the threads of draw
    /// type 11): once per frame, after the VM's, when a thread of that type is drawn.
    pub fn draw_message_box(&mut self, vm: &Vm) {
        self.message_box.clear();
        let vars = Staged {
            vm,
            writes: &mut self.writes,
        };
        self.sysmes.draw(&vars, &Texts(vm), &mut self.message_box);
    }

    /// The system menu shows the frame drawn under it ([`sg0_menus::Surface::SCENE`]).
    pub fn shows_scene(&self) -> bool {
        self.shows_scene
    }

    /// What the menus drew this frame.
    pub fn menus(&self) -> &DrawList {
        &self.menus
    }

    /// What the message box drew this frame.
    pub fn message_box(&self) -> &DrawList {
        &self.message_box
    }
}

impl NativeHost for Screens {
    fn handles(&self, op: Op, _kind: u8) -> bool {
        // TEMP: the other screens (waits for: each one wired in, in turn)
        matches!(op, Op::TitleMenuNew | Op::SystemMenu | Op::SystemMes)
    }

    fn native(&mut self, vm: &mut Vm, call: &NativeCall<'_>) -> Native {
        let before = self.input;
        let Self {
            title,
            system,
            sysmes,
            input,
            menus,
            message_box,
            writes,
            ..
        } = self;
        let mut vars = Staged { vm, writes };
        let step = match (call.op, call.kind) {
            (Op::TitleMenuNew, 0) => {
                title.init(&mut vars);
                Native::Done
            }
            (Op::TitleMenuNew, 1) => {
                title.update(&mut vars, input, menus.hits());
                Native::Done
            }
            (Op::SystemMenu, 0) => {
                system.init(&mut vars, save_state(vm));
                Native::Done
            }
            (Op::SystemMenu, 1) => {
                system.update(&mut vars, save_state(vm), input, menus.hits());
                Native::Done
            }
            (Op::SystemMes, kind) => {
                let string = call
                    .string
                    .map_or(NO_STRING, |(buffer, index)| StrRef { buffer, index });
                match SysMesOp::from_mode(sysmes_mode(kind), string) {
                    Some(op) => {
                        let second = call.bytes.first().copied().unwrap_or(0);
                        let hits = message_box.hits();
                        match sysmes.run(op, second, &mut vars, &Texts(vm), input, hits) {
                            Step::Done => Native::Done,
                            Step::Wait => Native::Repeat,
                        }
                    }
                    None => Native::Done,
                }
            }
            // `Game.exe` 0x482DA0 and 0x457B40 do nothing for the other types.
            _ => Native::Done,
        };
        for write in self.writes.drain(..) {
            let done = match write {
                Write::Work(index, value) => vm.put_global(index, value),
                Write::Flag(index, on) => vm.put_flag(index, on),
            };
            debug_assert!(done, "{write:?} out of range");
        }
        // The scripts after the step do not see what it acted on (`Game.exe` 0x45C477).
        vm.input_mut().pressed &= !(before.pressed & !self.input.pressed);
        step
    }
}

/// The step of `SystemMes`'s type byte, as the VM's stand-in decodes it: the low 6 bits,
/// with 0x10 added for the nested forms.
fn sysmes_mode(kind: u8) -> u8 {
    let mode = kind & 0x3F;
    if mode > 0x10 { mode - 0x10 } else { mode }
}

/// No string: the operand of the steps that take none.
const NO_STRING: StrRef = StrRef {
    buffer: 0,
    index: 0,
};

/// What the system menu reads of the saves.
fn save_state(vm: &Vm) -> SaveState {
    SaveState {
        quick_saves_full: vm.quick_saves_locked(),
    }
}

/// A write to script memory waiting for the end of a step.
#[derive(Debug, Clone, Copy)]
enum Write {
    Work(usize, i32),
    Flag(usize, bool),
}

/// Script memory as a step sees it: reads go to the VM, writes wait until the step is over,
/// so that the step can read the scripts' strings from the VM at the same time.
struct Staged<'a> {
    vm: &'a Vm,
    writes: &'a mut Vec<Write>,
}

impl ScriptVars for Staged<'_> {
    fn work(&self, index: usize) -> i32 {
        let staged = self.writes.iter().rev().find_map(|w| match *w {
            Write::Work(i, value) if i == index => Some(value),
            _ => None,
        });
        staged.unwrap_or_else(|| read_word(self.vm, index))
    }

    fn set_work(&mut self, index: usize, value: i32) {
        self.writes.push(Write::Work(index, value));
    }

    fn flag(&self, index: usize) -> bool {
        let staged = self.writes.iter().rev().find_map(|w| match *w {
            Write::Flag(i, on) if i == index => Some(on),
            _ => None,
        });
        staged.unwrap_or_else(|| read_flag(self.vm, index))
    }

    fn set_flag(&mut self, index: usize, on: bool) {
        self.writes.push(Write::Flag(index, on));
    }
}

// The menus' indices are constants of the game, all in range: an index out of range is a
// bug of the port, loud in debug builds; release builds read it as the game's zeroed memory
// would.
fn read_word(vm: &Vm, index: usize) -> i32 {
    let value = vm.global(index);
    debug_assert!(value.is_some(), "work variable {index} out of range");
    value.unwrap_or(0)
}

fn read_flag(vm: &Vm, index: usize) -> bool {
    let value = vm.flag(index);
    debug_assert!(value.is_some(), "flag {index} out of range");
    value.unwrap_or(false)
}

/// The scripts' strings and text tables.
struct Texts<'a>(&'a Vm);

impl Strings for Texts<'_> {
    fn bytes(&self, s: StrRef) -> Option<&[u8]> {
        self.0.string(usize::from(s.buffer), s.index)
    }

    fn eval(&self, s: StrRef, at: usize) -> i32 {
        match self.0.string_expr(usize::from(s.buffer), s.index, at) {
            Ok(value) => value,
            Err(fault) => {
                // A colour code the VM cannot read: the text keeps its default colour.
                tracing::warn!(?s, at, %fault, "colour code of a system text");
                0
            }
        }
    }

    fn table(&self, table: usize, index: u16) -> Option<StrRef> {
        let (buffer, index) = self.0.text_table(table, index)?;
        Some(StrRef { buffer, index })
    }
}

/// The VM as the title's draw sees it: script memory and the scripts' `rand()`, which it
/// takes as two arguments. In a cell: it never holds one while using the other.
struct Vars<'a>(RefCell<&'a mut Vm>);

impl ScriptVars for Vars<'_> {
    fn work(&self, index: usize) -> i32 {
        read_word(&self.0.borrow(), index)
    }

    fn set_work(&mut self, index: usize, value: i32) {
        let written = self.0.get_mut().put_global(index, value);
        debug_assert!(written, "work variable {index} out of range");
    }

    fn flag(&self, index: usize) -> bool {
        read_flag(&self.0.borrow(), index)
    }

    fn set_flag(&mut self, index: usize, on: bool) {
        let written = self.0.get_mut().put_flag(index, on);
        debug_assert!(written, "flag {index} out of range");
    }
}

impl GameRand for &Vars<'_> {
    fn rand(&mut self) -> u32 {
        self.0.borrow_mut().rand()
    }
}
