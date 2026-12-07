//! The game's screens ported in `sg0-menus`, stepped from their instructions
//! ([`NativeHost`]) and drawn once a frame into a [`DrawList`] that the scene paints where
//! the draw list puts the menus.
//!
//! Screens not ported yet are left to the VM's stand-ins ([`NativeHost::handles`]).

use std::cell::RefCell;

use impacto_vm::{Native, NativeCall, NativeHost, Op, Vm};
use sg0_menus::script::{SW_SYSMENUCT, SW_SYSMENUSHOW};
use sg0_menus::sysmenu::{SaveState, SystemMenu};
use sg0_menus::title::TitleMenu;
use sg0_menus::{DrawList, GameRand, MenuInput, ScriptVars};

/// The title screen is up (`Game.exe` 0x4579E0 draws it rather than the system menu); our
/// name.
const SF_TITLE: usize = 1240;
/// Commands of the busiest screen with room to spare; the list grows if one needs more.
const LIST_CAPACITY: usize = 512;

pub struct Screens {
    title: TitleMenu,
    system: SystemMenu,
    /// The system menu was drawn this frame: it shows the frame under it in its monitor.
    shows_scene: bool,
    /// This frame's input for the menus; the steps clear what they act on.
    input: MenuInput,
    /// What the menus drew this frame; its hit rectangles are what the next frame's steps
    /// test the pointer against, as the game does.
    list: DrawList,
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            title: TitleMenu::default(),
            system: SystemMenu::default(),
            shows_scene: false,
            input: MenuInput::default(),
            list: DrawList::with_capacity(LIST_CAPACITY),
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
    pub fn draw(&mut self, vm: &mut Vm) {
        self.list.clear();
        self.shows_scene = false;
        let vars = Vars(RefCell::new(vm));
        let word = |i| vars.work(i);
        if word(SW_SYSMENUSHOW) == 0 && word(SW_SYSMENUCT) == 0 && !vars.flag(SF_TITLE) {
            return;
        }
        if vars.flag(SF_TITLE) {
            self.title.draw(&vars, &mut &vars, &mut self.list);
        } else {
            self.system.draw(&vars, &mut self.list);
            // 0x48BE50 runs 0x456F70, the monitor, only while the layer is shown.
            self.shows_scene = word(SW_SYSMENUSHOW) != 0;
        }
        // TEMP: the screen opened over the menus ($W[2148]: save, backlog, TIPS, options,
        // extras) (waits for: those screens wired in, one by one)
    }

    /// The system menu shows the frame drawn under it ([`sg0_menus::Surface::SCENE`]).
    pub fn shows_scene(&self) -> bool {
        self.shows_scene
    }

    /// What the menus drew this frame.
    pub fn list(&self) -> &DrawList {
        &self.list
    }
}

impl NativeHost for Screens {
    fn handles(&self, op: Op, _kind: u8) -> bool {
        // TEMP: the other screens (waits for: each one wired in, in turn)
        matches!(op, Op::TitleMenuNew | Op::SystemMenu)
    }

    fn native(&mut self, vm: &mut Vm, call: &NativeCall<'_>) -> Native {
        let before = self.input;
        let mut vars = Vars(RefCell::new(vm));
        match (call.op, call.kind) {
            (Op::TitleMenuNew, 0) => self.title.init(&mut vars),
            (Op::SystemMenu, 0) => {
                let saves = save_state(vars.0.get_mut());
                self.system.init(&mut vars, saves);
            }
            (Op::SystemMenu, 1) => {
                let saves = save_state(vars.0.get_mut());
                let hits = self.list.hits();
                self.system.update(&mut vars, saves, &mut self.input, hits);
            }
            (Op::TitleMenuNew, 1) => {
                self.title
                    .update(&mut vars, &mut self.input, self.list.hits())
            }
            // `Game.exe` 0x482DA0 does nothing for the other types.
            _ => {}
        }
        // The scripts after the step do not see what it acted on (`Game.exe` 0x45C477).
        let input = vars.0.get_mut().input_mut();
        input.pressed &= !(before.pressed & !self.input.pressed);
        Native::Done
    }
}

/// What the system menu reads of the saves.
fn save_state(vm: &Vm) -> SaveState {
    SaveState {
        quick_saves_full: vm.quick_saves_locked(),
    }
}

/// The VM as the menus see it: script memory, and the scripts' `rand()`. In a cell because
/// the menus' draws take the variables and the generator as two arguments; they never
/// hold one while using the other.
struct Vars<'a>(RefCell<&'a mut Vm>);

impl ScriptVars for Vars<'_> {
    // The menus' indices are constants of the game, all in range: an index out of range is
    // a bug of the port, loud in debug builds; release builds read it as the game's zeroed
    // memory would.
    fn work(&self, index: usize) -> i32 {
        let value = self.0.borrow().global(index);
        debug_assert!(value.is_some(), "work variable {index} out of range");
        value.unwrap_or(0)
    }

    fn set_work(&mut self, index: usize, value: i32) {
        let written = self.0.get_mut().put_global(index, value);
        debug_assert!(written, "work variable {index} out of range");
    }

    fn flag(&self, index: usize) -> bool {
        let value = self.0.borrow().flag(index);
        debug_assert!(value.is_some(), "flag {index} out of range");
        value.unwrap_or(false)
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
