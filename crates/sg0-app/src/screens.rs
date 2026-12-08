//! The game's screens ported in `sg0-menus`, stepped from their instructions
//! ([`NativeHost`]) and drawn once a frame into draw lists that the scene paints where the
//! frame's draw list puts them: the title and system menus (draw type 10), the message box
//! (type 11).
//!
//! Screens not ported yet are left to the VM's stand-ins ([`NativeHost::handles`]).

use std::cell::RefCell;

use impacto_vm::save::{SaveKind as VmKind, SlotStatus as VmStatus};
use impacto_vm::{Input, Native, NativeCall, NativeHost, Op, Vm, hud};
use sg0_menus::backlog::{Backlog, BacklogGlyph, LineVoice};
use sg0_menus::clearlist::ClearList;
use sg0_menus::extras::album::seen_progress;
use sg0_menus::extras::{ExtrasData, ExtrasMenu, MusicChannel, MusicStatus};
use sg0_menus::help::{HelpMenu, PadNames};
use sg0_menus::options::{Config, OptionsMenu};
use sg0_menus::phone::widget::{self as phone_widget, PhoneWidget};
use sg0_menus::phone::{PhoneRequest, PhoneScreen, PhoneSound};
use sg0_menus::save::{SaveData, SaveKind, SaveMenu, SaveMode, SlotInfo, SlotStatus};
use sg0_menus::script::{SW_SCREENCT, SW_SYSMENUCT, SW_SYSMENUSHOW, SW_TITLEMODE};
use sg0_menus::sysmenu::{SaveState, SystemMenu};
use sg0_menus::sysmes::{Step, SysMes, SysMesOp};
use sg0_menus::text::{StrRef, Strings};
use sg0_menus::tips::{TipBody, TipsMenu, TipsState, TipsTable, read_progress};
use sg0_menus::title::TitleMenu;
use sg0_menus::{DrawList, GameRand, Language, MenuInput, ScriptVars, Surface};

use crate::assets::LanguageInfo;
use crate::backlog::{BacklogLines, BacklogQueue};
use crate::menu::{Backgrounds, background};
use crate::message_layout::{Format, Layout, TextVars, TipText};
use crate::scene::{Display, HostRequest};

/// The buttons the help's second page names. The app reads no pad yet, so it shows an
/// XInput pad's pictures (the pad's flag, 0x3DE, starts at 1 in `Game.exe` 0x4CA3F0) with
/// the game's default mapping: 0x490E80's bytes at 0x2EE5434, which the launcher's config
/// may replace, put in the pad by 0x4CB120 and read by 0x451940 in the rows' order.
const HELP_PAD: PadNames = PadNames::Xinput([3, 2, 0, 1, 7, 9, 10, 6, 4, 5, 11]);

/// The title screen is up (`Game.exe` 0x4579E0 draws it rather than the system menu); our
/// name.
const SF_TITLE: usize = 1240;
/// The screen opened over the title or the system menu (`Game.exe` 0x4579E0): 0, 3 and 4
/// the save screens, 1 the backlog, 2 TIPS, 5 options, 7 the clear list, 9 to 12 the
/// extras; our name.
const SW_SCREEN: usize = 2148;
/// That screen is drawn even while the system menu is not fully open; our name.
const SW_SCREEN_ALONE: usize = 2151;
/// The title's state while a screen is open over it.
const TITLE_SCREEN_OPEN: i32 = 5;
/// The system menu's counter when it is fully open.
const SYSTEM_MENU_OPEN: i32 = 96;
/// Commands of the busiest screen with room to spare; the lists grow if one needs more.
const LIST_CAPACITY: usize = 512;
const SYSMES_CAPACITY: usize = 128;
/// Where `MesRev(3)` puts the selected line's jump target (`Game.exe` 0x47CF2B); our name.
const SW_BACKLOG_JUMP: usize = 3725;
/// TIPS rows a draw marks seen, with room to spare.
const TIP_SETS_CAPACITY: usize = 32;
/// Writes of one step, with room to spare.
const WRITES_CAPACITY: usize = 16;

pub struct Screens {
    title: TitleMenu,
    system: SystemMenu,
    sysmes: SysMes,
    save: SaveMenu,
    options: OptionsMenu,
    clear_list: ClearList,
    help: HelpMenu,
    extras: ExtrasMenu,
    backlog: Backlog,
    backlog_lines: BacklogLines,
    /// What the backlog asked of its voice channel during the frame.
    rev: Option<RevRequest>,
    tips: TipsMenu,
    /// `Tips(0)`'s table, read when the screen opens.
    tips_table: Option<TipsTable>,
    /// The TIP shown, laid out, and the bits the TIPS' draw set, applied with the next
    /// step's writes.
    tip_layout: Layout,
    tip_text: TipText,
    tip_sets: Vec<usize>,
    /// The backgrounds' surfaces and pictures: the CG viewer shows one.
    backgrounds: Backgrounds,
    /// The music channel as it was before the frame, and what the extras' player asked of
    /// it during the frame, for the sound to carry out.
    music_status: MusicStatus,
    music: Option<MusicRequest>,
    /// The settings while the options screen is open; written back to the VM after each
    /// step.
    config: Config,
    /// What the display is now, which the options start from.
    display: Display,
    /// The display the options asked for, for the platform.
    request: Option<HostRequest>,
    /// The system menu was drawn this frame: it shows the frame under it in its monitor.
    shows_scene: bool,
    /// The extras were drawn this frame: the gallery's movie goes over them.
    shows_extras: bool,
    /// The clear list was drawn this frame: a tap on its footer "back" hint becomes a right
    /// click for its script's `Unk0058(1, 2)`.
    shows_clear_list: bool,
    phone: PhoneScreen,
    phone_widget: PhoneWidget,
    phone_widget_hovered: bool,
    phone_ring: Option<PhoneRingRequest>,
    /// This frame's input for the menus; the steps clear what they act on.
    input: MenuInput,
    /// What the menus, message box, phone handset, and over-scene phone widget drew this
    /// frame; their hit rectangles are what the next frame's steps test the pointer against.
    menus: DrawList,
    message_box: DrawList,
    phone_list: DrawList,
    phone_widget_list: DrawList,
    /// A step's writes to script memory and to the slots' protection, applied when it
    /// is over.
    writes: Vec<Write>,
    locks: Vec<Lock>,
}

impl Default for Screens {
    fn default() -> Self {
        Self {
            title: TitleMenu::default(),
            system: SystemMenu::default(),
            sysmes: SysMes::default(),
            save: SaveMenu::default(),
            options: OptionsMenu::default(),
            // The Steam build runs in English, which the French patch keeps (`launcher.exe
            // EN`): the screens that differ take the English layout.
            clear_list: ClearList::new(Language::English),
            help: HelpMenu::default(),
            extras: ExtrasMenu::default(),
            backlog: Backlog::default(),
            backlog_lines: BacklogLines::default(),
            rev: None,
            tips: TipsMenu::new(Language::English),
            tips_table: None,
            tip_layout: Layout::default(),
            tip_text: TipText::default(),
            // A draw marks a few rows seen at most.
            tip_sets: Vec::with_capacity(TIP_SETS_CAPACITY),
            backgrounds: [(-1, None); 8],
            music_status: MusicStatus::default(),
            music: None,
            config: Config::default(),
            display: Display {
                full_screen: false,
                resolution: 1,
            },
            request: None,
            shows_scene: false,
            shows_extras: false,
            shows_clear_list: false,
            phone: PhoneScreen::new(Language::English),
            phone_widget: PhoneWidget::default(),
            phone_widget_hovered: false,
            phone_ring: None,
            input: MenuInput::default(),
            menus: DrawList::with_capacity(LIST_CAPACITY),
            message_box: DrawList::with_capacity(SYSMES_CAPACITY),
            phone_list: DrawList::with_capacity(LIST_CAPACITY),
            phone_widget_list: DrawList::with_capacity(32),
            writes: Vec::with_capacity(WRITES_CAPACITY),
            // A step changes one protection at most.
            locks: Vec::with_capacity(1),
        }
    }
}

impl Screens {
    /// The input the next frame's steps read.
    pub fn set_input(&mut self, input: MenuInput) {
        self.input = input;
    }

    /// Applies touch footer-back taps for screens without their own `update` step (currently
    /// the clear list, whose script reads `Unk0058(1, 2)` for right-click).
    pub fn prepare_input(&mut self, vm_input: &mut Input, menu: &mut MenuInput) {
        if self.shows_clear_list {
            let had_right = menu.right_click;
            menu.tap_footer_back(self.menus.hits());
            if !had_right && menu.right_click {
                vm_input.mouse_pressed = (vm_input.mouse_pressed & !1) | 2;
            }
        }
    }

    /// Returns [`hud::PHONE`] if `pointer` is over the over-scene phone widget's hit area.
    pub fn phone_widget_hover(&self, pointer: Option<[f32; 2]>) -> u8 {
        let probe = MenuInput {
            pointer,
            ..MenuInput::default()
        };
        if probe.over(
            self.phone_widget_list.hits(),
            phone_widget::LAYER,
            phone_widget::INDEX,
        ) {
            hud::PHONE
        } else {
            0
        }
    }

    /// What the phone's ringtone picker asked of the sound channel since the last call.
    pub fn take_phone_ring(&mut self) -> Option<PhoneRingRequest> {
        self.phone_ring.take()
    }

    /// Remeasures RINE messages and offered replies after loading a save (`Game.exe` 0x470900).
    pub fn on_save_loaded(&mut self, vm: &mut Vm) {
        let Self { phone, writes, .. } = self;
        let mut vars = Staged { vm, writes };
        phone.measure_loaded(&mut vars, vm.phone(), &Texts(vm));
        self.flush_writes(vm);
    }

    /// Configures the Options language selector when two or more languages are available.
    pub fn set_languages(&mut self, languages: &[LanguageInfo], current: usize) {
        // Temporary slice of borrowed labels, built once at startup.
        let labels: Vec<&str> = languages.iter().map(|l| l.label.as_str()).collect();
        self.options.set_languages(&labels, current);
    }

    /// Returns the newly chosen language index if the player switched languages in Options.
    pub fn take_language_change(&mut self) -> Option<usize> {
        self.options.take_language_change()
    }

    /// Configures the Options voice language selector when two or more voice tracks are available.
    pub fn set_voice_languages(&mut self, languages: &[LanguageInfo], current: usize) {
        // Temporary slice of borrowed labels, built once at startup.
        let labels: Vec<&str> = languages.iter().map(|l| l.label.as_str()).collect();
        self.options.set_voice_languages(&labels, current);
    }

    /// Returns the newly chosen voice language index if the player switched voices in Options.
    pub fn take_voice_language_change(&mut self) -> Option<usize> {
        self.options.take_voice_language_change()
    }

    /// Refreshes cached script-derived tables and layouts after hot-reloading a new language.
    pub fn on_language_reloaded(&mut self, vm: &mut Vm) {
        self.tips_table = None;
        self.tip_text.clear();
        self.on_save_loaded(vm);
    }

    fn flush_writes(&mut self, vm: &mut Vm) {
        for write in self.writes.drain(..) {
            let done = match write {
                Write::Work(index, value) => vm.put_global(index, value),
                Write::Flag(index, on) => vm.put_flag(index, on),
            };
            debug_assert!(done, "{write:?} out of range");
        }
    }

    /// The backgrounds and the music channel as the next frame's steps see them.
    pub fn set_world(&mut self, backgrounds: Backgrounds, music: MusicStatus) {
        self.backgrounds = backgrounds;
        self.music_status = music;
    }

    /// Lays out the lines that entered the backlog during the frame.
    pub fn take_backlog(&mut self, vm: &Vm, queue: &mut BacklogQueue) {
        self.backlog_lines.take(vm, queue);
    }

    /// What the backlog asked of its voice channel since the last call.
    pub fn take_rev(&mut self) -> Option<RevRequest> {
        self.rev.take()
    }

    /// What the extras' music player asked of the music channel since the last call.
    pub fn take_music(&mut self) -> Option<MusicRequest> {
        self.music.take()
    }

    /// What the display is now.
    pub fn set_display(&mut self, display: Display) {
        self.display = display;
    }

    /// The extras were drawn this frame (`Game.exe` 0x42BF10, which ends with the gallery's
    /// movie).
    pub fn draws_extras(&self) -> bool {
        self.shows_extras
    }

    /// The display the options asked for since the last call.
    pub fn take_request(&mut self) -> Option<HostRequest> {
        self.request.take()
    }

    /// Draws the menus of this frame from the scripts' state (`Game.exe` 0x4579E0, run by
    /// the threads of draw type 10), advancing their animations: once per frame, after the
    /// VM's, and only when a thread of that type is drawn.
    pub fn draw_menus(&mut self, vm: &mut Vm) {
        self.menus.clear();
        self.shows_scene = false;
        self.shows_extras = false;
        self.shows_clear_list = false;
        let shown = read_word(vm, SW_SYSMENUSHOW);
        let count = read_word(vm, SW_SYSMENUCT);
        let title = read_flag(vm, SF_TITLE);
        if shown == 0 && count == 0 && !title {
            return;
        }
        let alone = read_word(vm, SW_SCREEN_ALONE) != 0;
        let opening = read_word(vm, SW_SCREENCT) != 0;
        if title {
            let vars = Vars(RefCell::new(&mut *vm));
            self.title.draw(&&vars, &mut &vars, &mut self.menus);
            if !((opening && read_word(vm, SW_TITLEMODE) == TITLE_SCREEN_OPEN) || alone) {
                return;
            }
        } else {
            let vars = Staged {
                vm,
                writes: &mut self.writes,
            };
            self.system.draw(&vars, &mut self.menus);
            // 0x48BE50 runs 0x456F70, the monitor, only while the layer is shown.
            self.shows_scene = shown != 0;
        }
        if !((count == SYSTEM_MENU_OPEN && opening) || alone) {
            return;
        }
        let vm: &Vm = vm;
        let vars = Staged {
            vm,
            writes: &mut self.writes,
        };
        let saves = Saves {
            vm,
            locks: &mut self.locks,
        };
        match read_word(vm, SW_SCREEN) {
            0 | 3 | 4 => self.save.draw(&vars, &saves, &Texts(vm), &mut self.menus),
            5 => self.options.draw(&vars, &self.config, &mut self.menus),
            1 => self
                .backlog
                .draw(&vars, &self.backlog_lines, &mut self.menus),
            2 => {
                if let Some(table) = &self.tips_table {
                    let mut state = Tips {
                        vm,
                        sets: &mut self.tip_sets,
                    };
                    let body = Bodies {
                        vm,
                        layout: &mut self.tip_layout,
                        text: &mut self.tip_text,
                    };
                    let strings = Texts(vm);
                    self.tips
                        .draw(&vars, table, &strings, &mut state, &body, &mut self.menus);
                }
            }
            7 => {
                self.clear_list.draw(&vars, &Texts(vm), &mut self.menus);
                self.shows_clear_list = true;
            }
            11 => self.help.draw(&vars, &HELP_PAD, &mut self.menus),
            12 => {
                let data = Unlocks {
                    vm,
                    backgrounds: &self.backgrounds,
                };
                self.extras.draw(&vars, &data, &Texts(vm), &mut self.menus);
                self.shows_extras = true;
            }
            // The extras' own screens 9 and 10 (`MovieMode`, `SoundMenu`) are never opened:
            // `_Startup_win.scx` jumps over them to `Album`.
            _ => {}
        }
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

    /// Draws the over-scene phone widget (`Game.exe` 0x475860) and the phone handset
    /// (`Game.exe` 0x46BC00). Returns whether the screen should be redrawn.
    pub fn draw_phone(&mut self, vm: &mut Vm, pointer: Option<[f32; 2]>) -> bool {
        let was_widget = !self.phone_widget_list.cmds().is_empty();
        let was_phone = !self.phone_list.cmds().is_empty();
        let hovered = self.phone_widget_hover(pointer) != 0;
        let hover_changed = hovered != self.phone_widget_hovered;
        self.phone_widget_hovered = hovered;
        let skipping = vm.play_mode() & 3 != 0;

        self.phone_widget_list.clear();
        self.phone_list.clear();
        let (widget_anim, phone_anim) = {
            let Self {
                phone,
                phone_widget,
                phone_list,
                phone_widget_list,
                writes,
                ..
            } = self;
            let mut vars = Staged { vm, writes };
            phone_widget.draw(&mut vars, skipping, hovered, phone_widget_list);
            phone.draw(&mut vars, vm.phone(), &Texts(vm), phone_list);
            (phone_widget.is_animating(&vars), phone.is_animating(&vars))
        };
        self.flush_writes(vm);

        let now_widget = !self.phone_widget_list.cmds().is_empty();
        let now_phone = !self.phone_list.cmds().is_empty();
        widget_anim
            || phone_anim
            || hover_changed
            || was_widget != now_widget
            || was_phone != now_phone
            || now_phone
    }

    /// What the phone handset drew this frame.
    pub fn phone(&self) -> &DrawList {
        &self.phone_list
    }

    /// What the over-scene phone widget drew this frame.
    pub fn phone_widget(&self) -> &DrawList {
        &self.phone_widget_list
    }

    /// What the message box drew this frame.
    pub fn message_box(&self) -> &DrawList {
        &self.message_box
    }
}

impl NativeHost for Screens {
    fn handles(&self, op: Op, _kind: u8) -> bool {
        // `SoundMenu` and `MovieMode` never run (see `draw_menus`).
        matches!(
            op,
            Op::TitleMenuNew
                | Op::SystemMenu
                | Op::SystemMes
                | Op::SaveMenu
                | Op::Option
                | Op::ClistInit
                | Op::Help
                | Op::Album
                | Op::Tips
                | Op::MesRev
                | Op::Phone
        )
    }

    fn phone_layout(&mut self, vm: &mut Vm, call: &NativeCall<'_>) {
        let Self { phone, writes, .. } = self;
        let mut vars = Staged { vm, writes };
        phone.measure(&mut vars, vm.phone(), &Texts(vm), call);
        self.flush_writes(vm);
    }

    fn native(&mut self, vm: &mut Vm, call: &NativeCall<'_>) -> Native {
        if (call.op, call.kind) == (Op::Phone, 2) {
            // `Vm::read_message_input` turns a click/tap on `PhoneWidget` into `CUSTOM[22]`;
            // pull that bit into `self.input` so `PhoneScreen::close_keys` closes the phone
            // instead of letting `rine::update_replies` treat the click as a reply pick.
            self.input.pressed |= vm.input_mut().pressed & impacto_vm::pad::CUSTOM[22];
        }
        let before = self.input;
        let mut phone_request: Option<PhoneRequest> = None;
        let Self {
            title,
            system,
            sysmes,
            input,
            menus,
            message_box,
            phone,
            phone_list,
            phone_ring,
            save,
            options,
            config,
            display,
            help,
            extras,
            backlog,
            backlog_lines,
            rev,
            tips,
            tips_table,
            tip_layout,
            tip_text,
            tip_sets,
            backgrounds,
            music_status,
            music,
            writes,
            locks,
            ..
        } = self;
        let mut vars = Staged { vm, writes };
        let mut saves = Saves { vm, locks };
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
            // `Game.exe` 0x485F10 reads the mode byte for types 0 and 10.
            (Op::SaveMenu, 0 | 10) => {
                match call.bytes.first().copied().and_then(SaveMode::from_byte) {
                    Some(mode) => save.init(mode, &mut vars, &saves),
                    None => tracing::warn!(?call, "save screen of an unknown mode"),
                }
                Native::Done
            }
            (Op::SaveMenu, 1) => {
                save.update(&mut vars, &mut saves, input, menus.hits());
                Native::Done
            }
            // `Game.exe` 0x4858C0.
            (Op::Option, 0) => {
                *config = Config::from_bytes(vm.config());
                config.full_screen_applied = i32::from(display.full_screen);
                config.resolution_applied = i32::from(display.resolution);
                options.init(&mut vars, config);
                Native::Done
            }
            (Op::Option, 1) => {
                options.update(&mut vars, config, input, menus.hits());
                Native::Done
            }
            (Op::Option, 2 | 3) => {
                OptionsMenu::apply_voice_volume(config);
                Native::Done
            }
            (Op::Option, 4) => {
                options.reset_page(config);
                Native::Done
            }
            // `Game.exe` 0x485B80 counts for types 0 and 3 (0x451000): the CG seen and the
            // TIPS read.
            (Op::ClistInit, 0 | 3) => {
                let tips = match vm.tips_table() {
                    Some((buffer, words)) => {
                        let table = TipsTable::load(buffer, words);
                        read_progress(
                            &table,
                            &Tips {
                                vm,
                                sets: &mut Vec::new(),
                            },
                        )
                    }
                    None => sg0_menus::clearlist::Progress { done: 0, total: 0 },
                };
                let data = Unlocks {
                    vm,
                    backgrounds: &self.backgrounds,
                };
                self.clear_list.init(seen_progress(&data), tips);
                Native::Done
            }
            // `Game.exe` 0x485A40.
            (Op::Help, 0) => {
                help.open(&mut vars);
                Native::Done
            }
            (Op::Help, 1) => {
                input.tap_footer_back(menus.hits());
                help.update(&mut vars, input);
                Native::Done
            }
            // `Game.exe` 0x485B00. The script's thread loads the CG asked for and plays the
            // movie picked.
            (Op::Album, kind @ (0 | 1 | 3)) => {
                let shared = Vars(RefCell::new(&mut *vm));
                let data = SharedUnlocks {
                    vars: &shared,
                    backgrounds,
                };
                let mut channel = Channel {
                    status: *music_status,
                    request: music,
                };
                let (mut vars, mut rand) = (&shared, &shared);
                match kind {
                    0 => extras.open(&mut vars, &data, &mut channel, &mut rand),
                    // The Steam achievement a tab unlocks (0x477B20): this port has no Steam.
                    1 => {
                        _ = extras.update(
                            &mut vars,
                            &data,
                            &mut channel,
                            &mut rand,
                            input,
                            menus.hits(),
                        )
                    }
                    _ => extras.resume_music(&mut channel),
                }
                Native::Done
            }
            // `Game.exe` 0x47CED0.
            (Op::MesRev, 0 | 10) => {
                backlog.open(backlog_lines);
                Native::Done
            }
            (Op::MesRev, 1) => {
                let config = Config::from_bytes(vm.config());
                let hits = menus.hits();
                if let Some(voice) = backlog.update(&vars, &config, input, hits, backlog_lines) {
                    *rev = Some(RevRequest::Play(voice));
                }
                Native::Done
            }
            (Op::MesRev, 3) => {
                let target = backlog.jump_target(backlog_lines);
                // INVARIANT: a line number or 0xFFFF.
                vars.set_work(SW_BACKLOG_JUMP, target as i32);
                Native::Done
            }
            (Op::MesRev, 5) => {
                *rev = Some(RevRequest::Stop);
                Native::Done
            }
            // `Game.exe` 0x486540; the VM keeps the table of `Tips(0)`. The achievements
            // the TIPS unlock are Steam's, which this port has not.
            (Op::Tips, 1 | 2 | 4) => {
                if call.kind != 2 || tips_table.is_none() {
                    *tips_table = vm
                        .tips_table()
                        .map(|(buffer, words)| TipsTable::load(buffer, words));
                }
                if let Some(table) = tips_table {
                    let mut state = Tips { vm, sets: tip_sets };
                    let mut body = Bodies {
                        vm,
                        layout: tip_layout,
                        text: tip_text,
                    };
                    match call.kind {
                        1 => _ = tips.open(&vars, table, &Texts(vm), &mut state, &mut body),
                        2 => {
                            let hits = menus.hits();
                            _ = tips.update(&mut vars, table, &mut state, &mut body, input, hits);
                        }
                        _ => tips.refresh(&state, table.len()),
                    }
                }
                Native::Done
            }
            (Op::Phone, 2) => {
                let mut ring = RingSink { out: phone_ring };
                phone_request =
                    phone.update(&mut vars, vm.phone(), &mut ring, input, phone_list.hits());
                Native::Done
            }
            (Op::Phone, 4) => {
                phone.scroll_rine(&mut vars, input);
                Native::Done
            }
            // `Game.exe` 0x482DA0, 0x457B40, 0x485F10, 0x4858C0, 0x485B80, 0x485A40,
            // 0x485B00 and 0x486540 do nothing for the other types. `MesRev(2)` clears a
            // page of the message window (0x468E80) from an argument the call never sets;
            // `MesRev(4)` jumps to the line's target, which on PC is always none, so the
            // script never runs it.
            _ => Native::Done,
        };
        if call.op == Op::Option {
            // The settings live in the VM's system data, which the scripts save on leaving,
            // and which the sound and the text read every frame.
            let mut bytes = *vm.config();
            self.config.write_bytes(&mut bytes);
            vm.set_config(bytes);
            let applied = Display {
                full_screen: self.config.full_screen_applied != 0,
                resolution: u8::try_from(self.config.resolution_applied.clamp(0, 2)).unwrap_or(1),
            };
            if applied != self.display {
                self.display = applied;
                self.request = Some(HostRequest::Display(applied));
            }
        }
        for n in self.tip_sets.drain(..) {
            vm.set_tip_state(n / 3, n % 3);
        }
        for lock in self.locks.drain(..) {
            vm.set_slot_locked(vm_kind(lock.kind), lock.slot, lock.locked);
        }
        self.flush_writes(vm);
        if let Some(req) = phone_request {
            let res = match req {
                PhoneRequest::Select(k) => vm.phone_select_reply(k),
                PhoneRequest::Pick(k) => vm.phone_pick_reply(k),
                PhoneRequest::Step { accept } => vm.phone_conversation_step(accept),
            };
            if let Err(error) = res {
                tracing::warn!(%error, ?req, "phone request failed");
            }
            let Self { phone, writes, .. } = self;
            let mut vars = Staged { vm, writes };
            phone.measure_after(&mut vars, vm.phone(), &Texts(vm), req);
            self.flush_writes(vm);
        }
        // Propagate both cleared and added pressed/mouse bits back to the VM:
        // - Cleared bits keep scripts from acting twice (`Game.exe` 0x45C477) and let the
        //   phone handset swallow clicks on it.
        // - Added bits deliver touch actions (options' "defaults" -> RESET, footer back ->
        //   CANCEL / right_click) to the scripts that follow.
        let cleared = before.pressed & !self.input.pressed;
        let added = self.input.pressed & !before.pressed;
        let vm_input = vm.input_mut();
        vm_input.pressed = (vm_input.pressed & !cleared) | added;
        let mouse_bits = |m: &MenuInput| {
            u8::from(m.click) | (u8::from(m.right_click) << 1) | (u8::from(m.middle_click) << 2)
        };
        let before_mouse = mouse_bits(&before);
        let after_mouse = mouse_bits(&self.input);
        vm_input.mouse_pressed = (vm_input.mouse_pressed & !(before_mouse & !after_mouse))
            | (after_mouse & !before_mouse);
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

/// A slot's protection changed by a step, applied when it is over.
#[derive(Debug, Clone, Copy)]
struct Lock {
    kind: SaveKind,
    slot: usize,
    locked: bool,
}

/// The VM's save slots as the save screens see them; protections changed by a step wait
/// until it is over, like its writes.
struct Saves<'a> {
    vm: &'a Vm,
    locks: &'a mut Vec<Lock>,
}

impl SaveData for Saves<'_> {
    fn slot(&self, kind: SaveKind, index: usize) -> SlotInfo {
        let Some(info) = self.vm.slot(vm_kind(kind), index) else {
            return SlotInfo::EMPTY;
        };
        let t = info.time;
        let locked = self
            .locks
            .iter()
            .rev()
            .find(|l| l.kind == kind && l.slot == index)
            .map_or(info.locked, |l| l.locked);
        SlotInfo {
            status: match info.status {
                VmStatus::Empty => SlotStatus::Empty,
                VmStatus::Saved => SlotStatus::Saved,
                VmStatus::Broken => SlotStatus::Broken,
            },
            date: [
                t.year,
                t.month.into(),
                t.day.into(),
                t.hour.into(),
                t.minute.into(),
                t.second.into(),
            ],
            play_seconds: info.play_seconds,
            chapter: info.chapter,
            locked,
        }
    }

    fn set_locked(&mut self, kind: SaveKind, slot: usize, locked: bool) {
        self.locks.push(Lock { kind, slot, locked });
    }

    fn quick_slot(&self, position: usize) -> usize {
        // INVARIANT: the screens ask for positions below 48, the length of the order.
        usize::from(self.vm.quick_order()[position])
    }

    fn quick_saves_full(&self) -> bool {
        self.vm.quick_saves_locked()
    }

    /// The PC build never sets the slot it would open on (`Game.exe` 0x5C8CC0 is only reset
    /// to 0xFFFF, at 0x4524DE): the screens open on the newest save.
    fn last_saved(&self) -> Option<usize> {
        None
    }
}

fn vm_kind(kind: SaveKind) -> VmKind {
    match kind {
        SaveKind::Normal => VmKind::Normal,
        SaveKind::Quick => VmKind::Quick,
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

/// What the extras and the clear list read of the system data.
struct Unlocks<'a> {
    vm: &'a Vm,
    backgrounds: &'a Backgrounds,
}

impl ExtrasData for Unlocks<'_> {
    fn cg_seen(&self, flag: u16) -> bool {
        self.vm.cg_seen(usize::from(flag))
    }

    fn track_heard(&self, id: u8) -> bool {
        self.vm.track_heard(usize::from(id))
    }

    /// The CG viewer only asks for the backgrounds' surfaces.
    fn texture_size(&self, surface: Surface) -> Option<[f32; 2]> {
        let (_, width, height) = background(self.backgrounds, surface)?;
        Some([width as f32, height as f32])
    }
}

/// [`Unlocks`] for a step that holds the VM in [`Vars`].
struct SharedUnlocks<'a, 'b> {
    vars: &'a Vars<'b>,
    backgrounds: &'a Backgrounds,
}

impl SharedUnlocks<'_, '_> {
    fn read<R>(&self, f: impl FnOnce(&Unlocks<'_>) -> R) -> R {
        let vm = self.vars.0.borrow();
        f(&Unlocks {
            vm: &vm,
            backgrounds: self.backgrounds,
        })
    }
}

impl ExtrasData for SharedUnlocks<'_, '_> {
    fn cg_seen(&self, flag: u16) -> bool {
        self.read(|u| u.cg_seen(flag))
    }

    fn track_heard(&self, id: u8) -> bool {
        self.read(|u| u.track_heard(id))
    }

    fn texture_size(&self, surface: Surface) -> Option<[f32; 2]> {
        self.read(|u| u.texture_size(surface))
    }
}

/// What the backlog asks of its voice channel ([`sg0_audio::Channel::Rev`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevRequest {
    /// Play a line's voice again (`MesRev(1)`).
    Play(LineVoice),
    /// Stop it (`MesRev(5)`).
    Stop,
}

/// What the extras' music player asked of the music channel during a frame. The game
/// writes the channel's fields at once, so the last request of the frame wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicRequest {
    Play {
        id: u8,
        looped: bool,
        after_fade: bool,
    },
    Stop {
        fade: bool,
    },
}

/// The music channel as the extras' player sees it during a step.
struct Channel<'a> {
    status: MusicStatus,
    request: &'a mut Option<MusicRequest>,
}

impl MusicChannel for Channel<'_> {
    fn play(&mut self, id: u8, looped: bool, after_fade: bool) {
        *self.request = Some(MusicRequest::Play {
            id,
            looped,
            after_fade,
        });
    }

    fn stop(&mut self, fade: bool) {
        *self.request = Some(MusicRequest::Stop { fade });
    }

    /// A track asked for this frame keeps the channel busy, and the sound before it no
    /// longer counts as ended, as the game's request fields do at once.
    fn status(&self) -> MusicStatus {
        match self.request {
            Some(MusicRequest::Play { .. }) => MusicStatus {
                busy: true,
                ended: false,
                ..self.status
            },
            _ => self.status,
        }
    }
}

/// The TIPS' state bits in the system data, three per TIP (unlocked, seen, read); bits set
/// by a step wait until it is over.
struct Tips<'a> {
    vm: &'a Vm,
    sets: &'a mut Vec<usize>,
}

impl TipsState for Tips<'_> {
    fn bit(&self, n: usize) -> bool {
        self.sets.contains(&n) || self.vm.tip_state(n / 3, n % 3)
    }

    fn set_bit(&mut self, n: usize) {
        self.sets.push(n);
    }

    fn unlock_order(&self) -> &[u16] {
        self.vm.new_tips()
    }
}

/// The TIPS' bodies, laid out by the message engine in format 7 as `Game.exe` 0x45DCB0
/// does.
struct Bodies<'a> {
    vm: &'a Vm,
    layout: &'a mut Layout,
    text: &'a mut TipText,
}

/// `SetMesModeFormat`'s format for the TIPS' bodies.
const TIPS_FORMAT: usize = 7;

impl TipBody for Bodies<'_> {
    fn clear(&mut self) {
        self.text.clear();
    }

    fn lay_out(&mut self, body: StrRef) -> i32 {
        let (Some(format), Some(bytes)) = (
            self.vm.mes_format(TIPS_FORMAT),
            self.vm.string(usize::from(body.buffer), body.index),
        ) else {
            tracing::warn!(?body, "a TIP's body without its format or its text");
            return self.text.height as i32;
        };
        let mut vars = StringVars { vm: self.vm, body };
        let height = self.layout.tip_body(
            bytes,
            &Format(*format),
            self.vm.ng_moji(),
            &mut vars,
            self.text,
        );
        height as i32
    }

    fn glyph_count(&self) -> usize {
        self.text.glyphs.len()
    }

    fn glyph(&self, i: usize) -> BacklogGlyph {
        self.text.glyphs[i].screen_glyph()
    }
}

/// The script memory a string reads as it is laid out.
struct StringVars<'a> {
    vm: &'a Vm,
    body: StrRef,
}

impl TextVars for StringVars<'_> {
    fn eval(&mut self, _: &[u8], at: usize) -> i32 {
        let StrRef { buffer, index } = self.body;
        match self.vm.string_expr(usize::from(buffer), index, at) {
            Ok(value) => value,
            Err(fault) => {
                tracing::warn!(?self.body, at, %fault, "colour code of a text");
                0
            }
        }
    }

    fn global(&self, index: usize) -> i32 {
        read_word(self.vm, index)
    }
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

/// The VM as the title's draw and the extras' steps see it: script memory and the
/// scripts' `rand()`, which they take as two arguments. In a cell: no call holds one while
/// using the other.
struct Vars<'a>(RefCell<&'a mut Vm>);

impl ScriptVars for &Vars<'_> {
    fn work(&self, index: usize) -> i32 {
        read_word(&self.0.borrow(), index)
    }

    fn set_work(&mut self, index: usize, value: i32) {
        let written = self.0.borrow_mut().put_global(index, value);
        debug_assert!(written, "work variable {index} out of range");
    }

    fn flag(&self, index: usize) -> bool {
        read_flag(&self.0.borrow(), index)
    }

    fn set_flag(&mut self, index: usize, on: bool) {
        let written = self.0.borrow_mut().put_flag(index, on);
        debug_assert!(written, "flag {index} out of range");
    }
}

impl GameRand for &Vars<'_> {
    fn rand(&mut self) -> u32 {
        self.0.borrow_mut().rand()
    }
}

/// What the phone's ringtone picker asked of the secondary BGM channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneRingRequest {
    Ring(u16),
    Stop,
}

struct RingSink<'a> {
    out: &'a mut Option<PhoneRingRequest>,
}

impl PhoneSound for RingSink<'_> {
    fn ring(&mut self, id: u16) {
        *self.out = Some(PhoneRingRequest::Ring(id));
    }

    fn stop_ring(&mut self) {
        *self.out = Some(PhoneRingRequest::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_asked_for_holds_the_channel_until_the_sound_takes_it() {
        let ended = MusicStatus {
            busy: false,
            playing: false,
            ended: true,
            looped: false,
        };
        let mut request = None;
        let mut channel = Channel {
            status: ended,
            request: &mut request,
        };
        assert!(channel.status().ended);
        channel.play(57, true, false);
        // The player must not see the old track's end again and ask once more.
        let status = channel.status();
        assert!(status.busy && !status.ended);
        channel.stop(true);
        assert_eq!(channel.status(), ended);
        assert_eq!(request, Some(MusicRequest::Stop { fade: true }));
    }
}
