//! Renders the menus headless with the game's own textures, to compare with the game.
//!
//! ```text
//! cargo run --release -p sg0-menus --example shots -- <USRDIR> <out-dir>
//! ```
//!
//! A small CPU rasteriser for the draw list (bilinear sampling, alpha blending, the mask
//! threshold), written for checking, not speed. Nothing it writes goes in the repository.

use std::collections::HashMap;
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use impacto_assets::{Dds, RgbaImage, decode_png};

/// A decoded texture: straight RGBA8.
struct Tex {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl From<RgbaImage> for Tex {
    fn from(img: RgbaImage) -> Self {
        let (w, h) = (img.width(), img.height());
        Self {
            w,
            h,
            px: img.into_pixels(),
        }
    }
}
use impacto_io::MpkArchive;
use impacto_vm::phone::Phone;
use impacto_vm::{Script, Text};
use sg0_menus::backlog::{Backlog, BacklogData, BacklogGlyph, LineVoice};
use sg0_menus::clearlist::{ClearList, Progress};
use sg0_menus::draw::Blend;
use sg0_menus::extras::{ExtrasData, ExtrasMenu, MusicChannel, MusicStatus};
use sg0_menus::help::{HelpMenu, PadNames};
use sg0_menus::input::{ACCEPT, DOWN};
use sg0_menus::options::{Config, OptionsMenu};
use sg0_menus::phone::PhoneScreen;
use sg0_menus::save::{SaveData, SaveKind, SaveMenu, SaveMode, SlotInfo, SlotStatus};
use sg0_menus::script::{self as vars, GameRand, ScriptVars};
use sg0_menus::sysmenu::{SaveState, SystemMenu};
use sg0_menus::sysmes::{Step, SysMes, SysMesOp};
use sg0_menus::text::{StrRef, Strings};
use sg0_menus::tips::{TipBody, TipsMenu, TipsState, TipsTable};
use sg0_menus::title::TitleMenu;
use sg0_menus::{DrawCmd, DrawList, MenuInput, Rect, Surface};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const W: usize = 1920;
const H: usize = 1080;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [usrdir, out] = args.as_slice() else {
        return Err("usage: shots <USRDIR> <out-dir>".into());
    };
    let usrdir = Path::new(usrdir);
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out)?;
    let mut textures = load_textures(usrdir)?;
    let strings = ScriptStrings::load(usrdir)?;
    let mut shots = Shots {
        textures: &mut textures,
        out,
    };

    // Title screen.
    let mut vars = Vars::new();
    let mut rng = Msvc(12345);
    let mut title = TitleMenu::default();
    let mut list = DrawList::with_capacity(512);
    title.init(&mut vars);
    vars.set_work(vars::SW_TITLEMODE, 1);
    vars.set_work(vars::SW_TITLEDISPCT, 60);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 40, 0);
    shots.save("title-press-start", &list)?;

    vars.set_flag(vars::SF_EXTRA, true);
    vars.set_work(vars::SW_TITLEMODE, 3);
    vars.set_work(vars::SW_TITLEDISPCT, 16);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, 0);
    shots.save("title-menu-fading-in", &list)?;
    vars.set_work(vars::SW_TITLEDISPCT, 32);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 30, 0);
    shots.save("title-menu", &list)?;

    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, DOWN);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, ACCEPT);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 14, 0);
    shots.save("title-continue-opening", &list)?;
    run_title(&mut title, &mut vars, &mut rng, &mut list, 30, 0);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, DOWN);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 2, 0);
    shots.save("title-continue", &list)?;

    // Extra: back, down, open.
    let cancel = sg0_menus::input::CANCEL;
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, cancel);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 40, 0);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, DOWN);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 1, ACCEPT);
    run_title(&mut title, &mut vars, &mut rng, &mut list, 40, 0);
    for _ in 0..3 {
        run_title(&mut title, &mut vars, &mut rng, &mut list, 1, DOWN);
    }
    run_title(&mut title, &mut vars, &mut rng, &mut list, 2, 0);
    shots.save("title-extra", &list)?;

    // A message box over a scene: "quit the game?" from _Startup_win.scx.
    let scene = load_png(usrdir, "bg.mpk", "BG01A.png")?;
    shots.textures.insert(Surface::SCENE, scene);
    let mut vars = Vars::new();
    let mut sysmes = SysMes::default();
    let mut input = MenuInput::default();
    let s = |index| StrRef { buffer: 0, index };
    for op in [
        SysMesOp::Init,
        SysMesOp::AddLine(s(28)),
        SysMesOp::AddLine(s(29)),
        SysMesOp::AddChoice(s(30)),
        SysMesOp::AddChoice(s(31)),
        SysMesOp::Layout,
    ] {
        sysmes.run(op, 0, &mut vars, &strings, &mut input, &[]);
    }
    for frame in 0.. {
        let step = sysmes.run(SysMesOp::FadeIn, 0, &mut vars, &strings, &mut input, &[]);
        if frame == 6 {
            list.clear();
            scene_under(&mut list);
            sysmes.draw(&vars, &strings, &mut list);
            shots.save("sysmes-fading-in", &list)?;
        }
        if step == Step::Done {
            break;
        }
    }
    let mut cancel_input = MenuInput {
        pressed: cancel,
        ..MenuInput::default()
    };
    sysmes.run(
        SysMesOp::Main,
        0,
        &mut vars,
        &strings,
        &mut cancel_input,
        &[],
    );
    list.clear();
    scene_under(&mut list);
    sysmes.draw(&vars, &strings, &mut list);
    shots.save("sysmes-quit", &list)?;

    // System menu over the same scene.
    let mut vars = Vars::new();
    let mut menu = SystemMenu::default();
    let saves = SaveState {
        quick_saves_full: false,
    };
    menu.init(&mut vars, saves);
    vars.set_flag(vars::SF_QUICKSAVE, true);
    vars.set_flag(vars::SF_NOBACKLOG1, true);
    vars.set_work(vars::SW_SYSMENUSHOW, 256);
    vars.set_work(vars::SW_SYSMENUCUR, 6);
    for count in (0..=96).step_by(3) {
        vars.set_work(vars::SW_SYSMENUCT, count);
        list.clear();
        menu.draw(&vars, &mut list);
        if count == 30 {
            shots.save("sysmenu-opening", &list)?;
        }
    }
    for _ in 0..8 {
        list.clear();
        menu.draw(&vars, &mut list);
    }
    shots.save("sysmenu", &list)?;

    // Save and load screens over the system menu, with a few saves whose thumbnails are
    // scaled backgrounds.
    let mut saves = Saves::default();
    for (slot, bg, date, seconds, chapter, locked) in [
        (0, "BG01A.png", [2026, 12, 7, 21, 4, 9], 3725, 1, false),
        (1, "BG01N.png", [2026, 12, 6, 9, 30, 0], 13_000, 3, true),
        (
            4,
            "BG01E.png",
            [2026, 11, 30, 23, 59, 59],
            400_000,
            7,
            false,
        ),
    ] {
        saves.normal[slot] = SlotInfo {
            status: SlotStatus::Saved,
            date,
            play_seconds: seconds,
            chapter,
            locked,
        };
        let thumb = load_png(usrdir, "bg.mpk", bg)?;
        shots
            .textures
            .insert(Surface::thumbnail(false, slot), thumb);
    }
    saves.normal[6].status = SlotStatus::Broken;
    saves.last = Some(1);
    let mut vars = Vars::new();
    vars.set_work(vars::SW_SYSMENUSHOW, 256);
    vars.set_work(vars::SW_SYSMENUCT, 96);
    vars.set_work(vars::SW_SCREENCT, 16);
    for (mode, name) in [(SaveMode::Save, "save"), (SaveMode::Load, "load")] {
        let mut screen = SaveMenu::default();
        screen.init(mode, &mut vars, &saves);
        for frame in 0..20 {
            let mut input = MenuInput::default();
            if frame == 0 {
                input.fast = sg0_menus::input::UP;
            }
            screen.update(&mut vars, &mut saves, &mut input, list.hits());
            list.clear();
            menu.draw(&vars, &mut list);
            screen.draw(&vars, &saves, &strings, &mut list);
        }
        shots.save(name, &list)?;
    }

    // Options, each page, then halfway through a page change.
    let mut config = Config::default();
    let mut options = OptionsMenu::default();
    options.init(&mut vars, &mut config);
    vars.set_work(vars::SW_SCREENCT, 32);
    config.voice_on[2] = 0;
    for page in 0..4 {
        for frame in 0..40 {
            let mut input = MenuInput::default();
            if frame == 0 && page > 0 {
                input.pressed = impacto_vm::pad::R1;
            }
            if frame == 34 {
                input.repeated = sg0_menus::input::DOWN;
            }
            options.update(&mut vars, &mut config, &mut input, list.hits());
            list.clear();
            menu.draw(&vars, &mut list);
            options.draw(&vars, &config, &mut list);
        }
        shots.save(&format!("options-{page}"), &list)?;
    }
    let mut input = MenuInput {
        pressed: impacto_vm::pad::R1,
        ..MenuInput::default()
    };
    options.update(&mut vars, &mut config, &mut input, list.hits());
    for _ in 0..15 {
        let mut input = MenuInput::default();
        options.update(&mut vars, &mut config, &mut input, list.hits());
    }
    list.clear();
    menu.draw(&vars, &mut list);
    options.draw(&vars, &config, &mut list);
    shots.save("options-changing-page", &list)?;

    // Page 0 with two languages offered (this port's row), the cursor on it.
    let mut options = OptionsMenu::default();
    options.set_languages(&["ENGLISH", "FRANÇAIS"], 1);
    options.init(&mut vars, &mut config);
    for frame in 0..40 {
        let mut input = MenuInput::default();
        if frame == 34 {
            input.repeated = sg0_menus::input::UP;
        }
        options.update(&mut vars, &mut config, &mut input, list.hits());
        list.clear();
        menu.draw(&vars, &mut list);
        options.draw(&vars, &config, &mut list);
    }
    shots.save("options-lang", &list)?;

    // The backlog, with the first lines of SG0_A01_02.scx laid out simply.
    let story = load_script(usrdir, "SG0_A01_02.scx")?;
    let lines = Lines::lay_out(&story, 40);
    let mut backlog = Backlog::default();
    backlog.open(&lines);
    vars.set_work(vars::SW_LAYERALPHA, 256);
    for frame in 0..3 {
        let mut input = MenuInput::default();
        if frame == 1 {
            input.repeated = sg0_menus::input::UP;
        }
        backlog.update(&vars, &config, &mut input, list.hits(), &lines);
        list.clear();
        menu.draw(&vars, &mut list);
        backlog.draw(&vars, &lines, &mut list);
    }
    shots.save("backlog", &list)?;

    // TIPS: a few unlocked, one read, two new; then one shown.
    let tips_script = &strings.scripts[2];
    let at = tips_script.label(2).ok_or("no TIPS label")? as usize;
    let table = TipsTable::load(2, &tips_script.bytes()[at..]);
    println!("{} TIPS", table.len());
    let mut state = Bits::default();
    for k in [0, 1, 2, 3, 5, 8, 13, 21, 34, 40, 41, 42] {
        state.set_bit(3 * k);
        state.set_bit(3 * k + 1);
    }
    state.set_bit(3 + 2);
    state.order = vec![40, 41, 42];
    state.bits[3 * 41 + 1] = false;
    state.bits[3 * 42 + 1] = false;
    let mut body = TipLines {
        script: tips_script,
        glyphs: Vec::new(),
        height: 0,
    };
    let mut tips = TipsMenu::new(sg0_menus::Language::English);
    vars.set_work(2316, 99999);
    vars.set_work(vars::SW_SCREENCT, 32);
    tips.open(&vars, &table, &strings, &mut state, &mut body);
    for frame in 0..4 {
        let mut input = MenuInput::default();
        if frame == 1 {
            input.pressed = impacto_vm::pad::L1;
            input.repeated = impacto_vm::pad::L1;
        }
        tips.update(
            &mut vars,
            &table,
            &mut state,
            &mut body,
            &mut input,
            list.hits(),
        );
        list.clear();
        tips.draw(&vars, &table, &strings, &mut state, &body, &mut list);
    }
    shots.save("tips", &list)?;
    for frame in 0..6 {
        let mut input = MenuInput::default();
        if frame < 3 {
            input.repeated = sg0_menus::input::DOWN | impacto_vm::pad::CUSTOM[29];
        }
        if frame == 3 {
            input.pressed = ACCEPT;
        }
        tips.update(
            &mut vars,
            &table,
            &mut state,
            &mut body,
            &mut input,
            list.hits(),
        );
        list.clear();
        tips.draw(&vars, &table, &strings, &mut state, &body, &mut list);
    }
    shots.save("tips-shown", &list)?;

    // The clear list with three routes cleared, 4 h 05 min 09 s played.
    let mut clear = ClearList::new(sg0_menus::Language::English);
    let tips_read = sg0_menus::tips::read_progress(&table, &state);
    clear.init(
        Progress {
            done: 37,
            total: 112,
        },
        tips_read,
    );
    let mut vars = Vars::new();
    for flag in [801, 803, 805] {
        vars.set_flag(flag, true);
    }
    vars.set_work(vars::SW_LAYERALPHA, 256);
    vars.set_work(vars::SW_PLAYTIME, 4 * 3600 + 5 * 60 + 9);
    for (count, name) in [(30, "clearlist-opening"), (64, "clearlist")] {
        vars.set_work(vars::SW_SCREENCT, count);
        list.clear();
        clear.draw(&vars, &strings, &mut list);
        shots.save(name, &list)?;
    }

    // The help screen: page one, the slide, then page two with an XInput pad's buttons.
    let mut manual = open(usrdir, "manual.mpk")?;
    for (slot, name) in [(165, "help00.dds"), (166, "help01.dds")] {
        let data = read(&mut manual, name)?;
        shots
            .textures
            .insert(Surface(slot), Dds::parse(&data)?.decode()?.into());
    }
    let pad = PadNames::Xinput([3, 2, 0, 1, 7, 9, 10, 6, 4, 5, 11]);
    let mut help = HelpMenu::default();
    let mut vars = Vars::new();
    help.open(&mut vars);
    vars.set_flag(1345, true);
    vars.set_work(vars::SW_SCREENCT, 32);
    let frame = |help: &HelpMenu, vars: &Vars, list: &mut DrawList| {
        list.clear();
        scene_under(list);
        help.draw(vars, &pad, list);
    };
    frame(&help, &vars, &mut list);
    shots.save("help", &list)?;
    let mut turn = MenuInput {
        held: impacto_vm::pad::R1,
        ..MenuInput::default()
    };
    help.update(&mut vars, &mut turn);
    vars.set_flag(1345, true);
    for _ in 0..8 {
        help.update(&mut vars, &mut MenuInput::default());
    }
    frame(&help, &vars, &mut list);
    shots.save("help-turning", &list)?;
    for _ in 0..8 {
        help.update(&mut vars, &mut MenuInput::default());
    }
    frame(&help, &vars, &mut list);
    shots.save("help-controller", &list)?;

    // The extras: a few CG seen and tracks heard; the viewer on a background.
    let cg = load_png(usrdir, "bg.mpk", "BG01A.png")?;
    let cg_size = [cg.w as f32, cg.h as f32];
    shots.textures.insert(Surface(300), cg);
    let extras_data = Extras {
        seen: vec![20, 21, 22, 24, 31, 34, 35, 36, 41, 46, 47, 50, 154],
        heard: vec![1, 3, 7, 9, 17, 58],
        cg: cg_size,
    };
    let mut vars = Vars::new();
    vars.set_work(2148, 8);
    vars.set_work(vars::SW_SCREENCT, 32);
    let mut channel = Channel;
    let mut rng = Msvc(7);
    let mut extras = ExtrasMenu::default();
    extras.open(&mut vars, &extras_data, &mut channel, &mut rng);
    let mut frame =
        |extras: &mut ExtrasMenu, vars: &mut Vars, list: &mut DrawList, input: MenuInput| {
            let mut input = input;
            extras.update(
                vars,
                &extras_data,
                &mut channel,
                &mut rng,
                &mut input,
                list.hits(),
            );
            list.clear();
            extras.draw(vars, &extras_data, &strings, list);
        };
    let press = |bits: u32| MenuInput {
        pressed: bits,
        repeated: bits,
        fast: bits,
        ..MenuInput::default()
    };
    frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    frame(
        &mut extras,
        &mut vars,
        &mut list,
        press(sg0_menus::input::RIGHT),
    );
    frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    shots.save("extras-album", &list)?;
    frame(&mut extras, &mut vars, &mut list, press(ACCEPT));
    for _ in 0..17 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    vars.set_flag(1342, true);
    vars.set_work(3401, 300);
    for _ in 0..20 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    shots.save("extras-viewer", &list)?;
    frame(
        &mut extras,
        &mut vars,
        &mut list,
        press(sg0_menus::input::CANCEL),
    );
    for _ in 0..40 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    frame(
        &mut extras,
        &mut vars,
        &mut list,
        press(impacto_vm::pad::R1),
    );
    for _ in 0..8 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    shots.save("extras-changing-tab", &list)?;
    for _ in 0..10 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    frame(&mut extras, &mut vars, &mut list, press(DOWN));
    frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    shots.save("extras-music", &list)?;
    frame(
        &mut extras,
        &mut vars,
        &mut list,
        press(impacto_vm::pad::R1),
    );
    for _ in 0..20 {
        frame(&mut extras, &mut vars, &mut list, MenuInput::default());
    }
    shots.save("extras-movies", &list)?;

    // The phone over a scene: the WOXIA sliding in and at rest, the red phone turning in
    // and at rest, on the home screen.
    let phone_script = load_script(usrdir, "_phone.scx")?;
    let mut phone = Phone::default();
    let at = phone_script.label(5).ok_or("no phone label 5")? as usize;
    for rec in phone_script.bytes()[at..].chunks_exact(6) {
        let w = |i: usize| u16::from_le_bytes([rec[2 * i], rec[2 * i + 1]]);
        if w(0) == 0xFFFF {
            break;
        }
        phone.tables.table5.push([w(0), w(1), w(2)]);
    }
    // The base word (label 2) and the contacts (label 3: a title word, then an icon byte
    // and four words each, up to 0xFF), as `Phone(0)` reads them.
    phone.tables.buffer = 3;
    let word_at = |label| -> Result<usize> {
        Ok(phone_script.label(label).ok_or("no phone label")? as usize)
    };
    let bytes = phone_script.bytes();
    let le = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    phone.tables.word = le(word_at(2)?);
    let mut at = word_at(3)? + 2;
    while bytes[at] != 0xFF {
        phone.tables.contacts.push(impacto_vm::phone::Contact {
            icon: bytes[at],
            name: le(at + 1),
            detail: le(at + 3),
            flag_a: le(at + 5),
            flag_b: le(at + 7),
        });
        at += 9;
    }
    let mut screen = PhoneScreen::new(sg0_menus::Language::English);
    for (handset, slide, name) in [
        (1, 15, "phone-woxia-sliding"),
        (1, 29, "phone-woxia-home"),
        (0, 17, "phone-red-turning"),
        (0, 29, "phone-red-home"),
    ] {
        let mut vars = Vars::new();
        vars.set_work(6611, handset);
        vars.set_work(6601, slide);
        vars.set_work(6602, 1);
        vars.set_work(6605, 1);
        vars.set_work(6603, 0xFF);
        vars.set_work(6610, 0xFF);
        vars.set_work(2010, 2);
        vars.set_flag(2602, true);
        list.clear();
        scene_under(&mut list);
        screen.draw(&mut vars, &phone, &strings, &mut list);
        shots.save(name, &list)?;
    }
    // The contacts, every one shown, from the home's first icon; then the call question.
    let mut vars = Vars::new();
    for (k, v) in [
        (6611, 0),
        (6601, 29),
        (6602, 1),
        (6605, 0),
        (6603, 0xFF),
        (6610, 0xFF),
    ] {
        vars.set_work(k, v);
    }
    for c in &phone.tables.contacts {
        vars.set_flag(usize::from(c.flag_a), true);
        vars.set_flag(usize::from(c.flag_b), true);
    }
    let mut accept = MenuInput {
        pressed: ACCEPT,
        ..MenuInput::default()
    };
    screen.update(&mut vars, &phone, &mut Silent, &mut accept, &[]);
    let mut down = MenuInput {
        repeated: impacto_vm::pad::DOWN,
        ..MenuInput::default()
    };
    screen.update(&mut vars, &phone, &mut Silent, &mut down, &[]);
    list.clear();
    scene_under(&mut list);
    screen.draw(&mut vars, &phone, &strings, &mut list);
    shots.save("phone-contacts", &list)?;
    let mut accept = MenuInput {
        pressed: ACCEPT,
        ..MenuInput::default()
    };
    screen.update(&mut vars, &phone, &mut Silent, &mut accept, &[]);
    let mut left = MenuInput {
        repeated: sg0_menus::input::LEFT,
        ..MenuInput::default()
    };
    screen.update(&mut vars, &phone, &mut Silent, &mut left, &[]);
    list.clear();
    scene_under(&mut list);
    screen.draw(&mut vars, &phone, &strings, &mut list);
    shots.save("phone-call", &list)?;

    // RINE: names and pictures (label 6: a byte and a word each, up to 0xFF), stamps
    // (label 7: five words each, up to 0xFFFF), the messages' base (label 8), and a few
    // messages made up from the script's texts.
    let mut at = word_at(6)?;
    while bytes[at] != 0xFF {
        phone.tables.table6.push((bytes[at], le(at + 1)));
        at += 3;
    }
    let mut at = word_at(7)?;
    while le(at) != 0xFFFF {
        phone.tables.stamps.push(impacto_vm::phone::Rect {
            x: le(at),
            y: le(at + 2),
            w: le(at + 4),
            h: le(at + 6),
        });
        at += 8;
    }
    phone.tables.text_base = le(word_at(8)?);
    use impacto_vm::phone::{Member, Message, MessageKind};
    let members = |ids: &[i32]| {
        let mut m = [Member::default(); 10];
        for (slot, &id) in m.iter_mut().zip(ids) {
            *slot = Member { id, active: true };
        }
        m
    };
    phone.state.me = 0;
    let mut say = |sender: i32, mine: bool, kind, content| {
        phone.state.messages.push(Message {
            sender,
            mine,
            kind,
            content,
            members: members(&[0xFFFF, 2]),
            member_count: 2,
        });
    };
    say(1, false, MessageKind::Text, 0);
    say(1, false, MessageKind::Text, 1);
    say(0, true, MessageKind::Text, 2);
    say(0, false, MessageKind::Gap, 9);
    say(2, false, MessageKind::Stamp, 4);
    say(2, false, MessageKind::Text, 3);
    let mut vars = Vars::new();
    for (k, v) in [(6611, 0), (6601, 29), (6602, 7), (6603, 0xFF), (6610, 0xFF)] {
        vars.set_work(k, v);
    }
    vars.set_flag(2610, true);
    list.clear();
    scene_under(&mut list);
    screen.draw(&mut vars, &phone, &strings, &mut list);
    shots.save("phone-rine", &list)?;

    // Options: wallpapers and ringtones (label 4: four words each, up to 0xFFFF).
    let mut at = word_at(4)?;
    while le(at) != 0xFFFF {
        phone
            .tables
            .folders
            .push([le(at), le(at + 2), le(at + 4), le(at + 6)]);
        at += 8;
    }
    let mut vars = Vars::new();
    for (k, v) in [
        (6611, 0),
        (6601, 29),
        (6602, 1),
        (6605, 3),
        (6603, 0xFF),
        (6610, 0xFF),
        (2010, 2),
    ] {
        vars.set_work(k, v);
    }
    let step = |vars: &mut Vars, screen: &mut PhoneScreen, input: MenuInput| {
        let mut input = input;
        screen.update(vars, &phone, &mut Silent, &mut input, &[]);
    };
    let key = |pressed: u32, repeated: u32| MenuInput {
        pressed,
        repeated,
        ..MenuInput::default()
    };
    let frame = |vars: &mut Vars, screen: &mut PhoneScreen, list: &mut DrawList| {
        list.clear();
        scene_under(list);
        screen.draw(vars, &phone, &strings, list);
    };
    step(&mut vars, &mut screen, key(ACCEPT, 0));
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-options", &list)?;
    step(&mut vars, &mut screen, key(ACCEPT, 0));
    step(&mut vars, &mut screen, key(0, impacto_vm::pad::RIGHT));
    for _ in 0..7 {
        step(&mut vars, &mut screen, MenuInput::default());
    }
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-wallpapers", &list)?;
    for _ in 0..9 {
        step(&mut vars, &mut screen, MenuInput::default());
    }
    step(&mut vars, &mut screen, key(ACCEPT, 0));
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-wallpaper-set", &list)?;
    step(&mut vars, &mut screen, key(ACCEPT, 0));
    step(&mut vars, &mut screen, key(0, impacto_vm::pad::DOWN));
    step(&mut vars, &mut screen, key(ACCEPT, 0));
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-ringtones", &list)?;

    // Amadeus: its logo halfway, then still.
    vars.set_flag(2602, true);
    vars.set_work(6602, 19);
    for _ in 0..36 {
        frame(&mut vars, &mut screen, &mut list);
    }
    shots.save("phone-amadeus-logo", &list)?;
    for _ in 0..40 {
        frame(&mut vars, &mut screen, &mut list);
    }
    shots.save("phone-amadeus", &list)?;

    // The screens in place of the home screen: a call from contact 1 with both answers,
    // Amadeus calling with two answers, then asking a question.
    vars.set_work(6602, 1);
    vars.set_work(6613, 1);
    vars.set_work(6614, 0);
    vars.set_flag(2740, true);
    vars.set_flag(2744, true);
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-incoming", &list)?;
    vars.set_flag(2740, false);
    vars.set_flag(2743, true);
    vars.set_flag(2745, true);
    vars.set_work(6645, 1);
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-amadeus-calls", &list)?;
    vars.set_flag(2749, true);
    vars.set_work(6606, 0);
    frame(&mut vars, &mut screen, &mut list);
    shots.save("phone-amadeus-question", &list)?;

    // The screens only the script sets.
    for flag in [2743, 2745, 2749] {
        vars.set_flag(flag, false);
    }
    vars.set_work(6606, 1);
    for (mode, name) in [
        (2, "phone-power-off"),
        (6, "phone-message-tone"),
        (21, "phone-stamps"),
        (14, "phone-call-14"),
        (15, "phone-call-15"),
        (16, "phone-call-16"),
        (20, "phone-amadeus-waiting"),
        (11, "phone-frozen"),
    ] {
        vars.set_work(6602, mode);
        frame(&mut vars, &mut screen, &mut list);
        shots.save(name, &list)?;
    }

    // RINE's conversation: two text replies offered, the second under the cursor, then
    // three stamps to pick.
    use impacto_vm::phone::{Conversation, Reply, Typing};
    use sg0_menus::phone::PhoneRequest;
    let reply = |text| Reply { text, label: 0 };
    let mut c = Conversation {
        sender: 0,
        reply_count: 2,
        selected: 1,
        ..Conversation::default()
    };
    c.replies[0] = reply(5);
    c.replies[1] = reply(6);
    phone.state.conversation = Some(c);
    phone.state.typing = Typing::Text(6);
    vars.set_work(6602, 8);
    vars.set_work(6656, 1);
    screen.measure_after(&mut vars, &phone, &strings, PhoneRequest::Select(1));
    list.clear();
    scene_under(&mut list);
    screen.draw(&mut vars, &phone, &strings, &mut list);
    shots.save("phone-rine-reply", &list)?;
    c.mode = 1;
    c.reply_count = 3;
    c.replies = [reply(0), reply(4), reply(5)];
    phone.state.conversation = Some(c);
    phone.state.typing = Typing::Stamps;
    list.clear();
    scene_under(&mut list);
    screen.draw(&mut vars, &phone, &strings, &mut list);
    shots.save("phone-rine-stamps", &list)?;

    // The widget over the scene: 28 July 2010 with a new message, then a call ringing.
    let mut widget = sg0_menus::phone::widget::PhoneWidget::default();
    let mut vars = Vars::new();
    vars.set_work(1029, 100728);
    vars.set_flag(2608, true);
    vars.set_flag(2741, true);
    for _ in 0..20 {
        list.clear();
        scene_under(&mut list);
        widget.draw(&mut vars, false, false, &mut list);
    }
    shots.save("phone-widget", &list)?;
    vars.set_flag(2740, true);
    for _ in 0..10 {
        list.clear();
        scene_under(&mut list);
        widget.draw(&mut vars, false, true, &mut list);
    }
    shots.save("phone-widget-call", &list)?;
    Ok(())
}

/// What the extras read, in memory.
struct Extras {
    seen: Vec<u16>,
    heard: Vec<u8>,
    cg: [f32; 2],
}

impl ExtrasData for Extras {
    fn cg_seen(&self, flag: u16) -> bool {
        self.seen.contains(&flag)
    }
    fn track_heard(&self, id: u8) -> bool {
        self.heard.contains(&id)
    }
    fn texture_size(&self, surface: Surface) -> Option<[f32; 2]> {
        (surface == Surface(300)).then_some(self.cg)
    }
}

/// A phone that rings silently.
struct Silent;

impl sg0_menus::phone::PhoneSound for Silent {
    fn ring(&mut self, _: u16) {}
    fn stop_ring(&mut self) {}
}

/// A music channel that always plays.
struct Channel;

impl MusicChannel for Channel {
    fn play(&mut self, _: u8, _: bool, _: bool) {}
    fn stop(&mut self, _: bool) {}
    fn status(&self) -> MusicStatus {
        MusicStatus {
            playing: true,
            ..MusicStatus::default()
        }
    }
}

/// Lines of a script laid out at size 28, wrapped at 900 units: a stand-in for the
/// message window's own layout, enough to look at the backlog.
struct Lines {
    glyphs: Vec<Vec<BacklogGlyph>>,
    heights: Vec<i32>,
}

impl Lines {
    fn lay_out(script: &Script, count: u16) -> Self {
        let (mut glyphs, mut heights) = (Vec::new(), Vec::new());
        for index in 0..count {
            let Some(at) = script.string(index) else {
                break;
            };
            let text = Text::new(&script.bytes()[at as usize..]);
            let mut line = Vec::new();
            // The backlog's message format (`_system.scx` label 102, `SetMesModeFormat(9)`):
            // 924 units wide at size 28.
            heights.push(lay_out(&text, 28, 924, &mut line));
            glyphs.push(line);
        }
        Self { glyphs, heights }
    }
}

/// Lays `text` out at `size`, wrapped at `wrap` units on spaces, into `out`; returns its
/// height. A stand-in for the message engine's layout, enough to look at the screens.
fn lay_out(text: &Text, size: u32, wrap: i32, out: &mut Vec<BacklogGlyph>) -> i32 {
    let (mut x, mut y) = (0i32, 0i32);
    let step = size as i32 + 4;
    // Where the current line's last space is in `out`, to move the word after it down.
    let mut space: Option<usize> = None;
    for token in text.tokens() {
        match token {
            Ok(impacto_vm::text::Token::NameStart) => out.push(BacklogGlyph::Marker(1)),
            Ok(impacto_vm::text::Token::LineStart) => {
                out.push(BacklogGlyph::Marker(2));
                x = 0;
                y += step;
                space = None;
            }
            Ok(impacto_vm::text::Token::Glyph(code)) => {
                let w = sg0_menus::text::glyph_width(code);
                let advance = ((w * size) >> 5) as i32;
                let is_space = matches!(
                    impacto_vm::charset::glyph(code),
                    Some(impacto_vm::charset::Glyph::Char(' ' | '\u{3000}'))
                );
                if x + advance > wrap && !is_space {
                    y += step;
                    x = 0;
                    if let Some(at) = space.take() {
                        // The word after the last space goes down whole.
                        for g in &mut out[at + 1..] {
                            if let BacklogGlyph::Glyph {
                                x: gx, y: gy, size, ..
                            } = g
                            {
                                *gx = x as i16;
                                *gy = y as i16;
                                x += i32::from(size[0]);
                            }
                        }
                    }
                }
                if is_space {
                    space = Some(out.len());
                }
                out.push(BacklogGlyph::Glyph {
                    code,
                    x: x as i16,
                    y: y as i16,
                    src: [w as u8, 30],
                    size: [advance as u8, size as u8],
                    color: 0,
                });
                x += advance;
            }
            _ => {}
        }
    }
    y + step
}

impl BacklogData for Lines {
    fn len(&self) -> usize {
        self.glyphs.len()
    }
    fn height(&self, i: usize) -> i32 {
        self.heights[i]
    }
    fn glyph_count(&self, i: usize) -> usize {
        self.glyphs[i].len()
    }
    fn glyph(&self, i: usize, g: usize) -> BacklogGlyph {
        self.glyphs[i][g]
    }
    fn voice(&self, i: usize) -> Option<LineVoice> {
        let named = self.glyphs[i].first() == Some(&BacklogGlyph::Marker(1));
        named.then_some(LineVoice {
            voice: 0,
            character: Some(0),
        })
    }
    fn jump(&self, _: usize) -> u32 {
        0
    }
    fn gap(&self) -> i32 {
        12
    }
}

/// A TIP's bodies laid out one under the other by [`lay_out`], a stand-in for the message
/// engine.
struct TipLines<'a> {
    script: &'a Script,
    glyphs: Vec<BacklogGlyph>,
    height: i32,
}

impl TipBody for TipLines<'_> {
    fn clear(&mut self) {
        self.glyphs.clear();
        self.height = 0;
    }
    fn lay_out(&mut self, body: StrRef) -> i32 {
        let Some(at) = self.script.string(body.index) else {
            return self.height;
        };
        let text = Text::new(&self.script.bytes()[at as usize..]);
        let first = self.glyphs.len();
        // The TIPS body's message format (`_system.scx` label 100, `SetMesModeFormat(7)`):
        // 640 units wide at size 28.
        let h = lay_out(&text, 28, 640, &mut self.glyphs);
        for g in &mut self.glyphs[first..] {
            if let BacklogGlyph::Glyph { y, .. } = g {
                *y += self.height as i16;
            }
        }
        self.height += h;
        self.height
    }
    fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }
    fn glyph(&self, i: usize) -> BacklogGlyph {
        self.glyphs[i]
    }
}

/// TIPS state bits in memory.
#[derive(Default)]
struct Bits {
    bits: Vec<bool>,
    order: Vec<u16>,
}

impl TipsState for Bits {
    fn bit(&self, n: usize) -> bool {
        self.bits.get(n).copied().unwrap_or(false)
    }
    fn set_bit(&mut self, n: usize) {
        if self.bits.len() <= n {
            self.bits.resize(n + 1, false);
        }
        self.bits[n] = true;
    }
    fn unlock_order(&self) -> &[u16] {
        &self.order
    }
}

/// Save slots in memory.
struct Saves {
    normal: [SlotInfo; 48],
    last: Option<usize>,
}

impl Default for Saves {
    fn default() -> Self {
        Self {
            normal: [SlotInfo::EMPTY; 48],
            last: None,
        }
    }
}

impl SaveData for Saves {
    fn slot(&self, kind: SaveKind, index: usize) -> SlotInfo {
        match kind {
            SaveKind::Normal => self.normal[index],
            SaveKind::Quick => SlotInfo::EMPTY,
        }
    }
    fn set_locked(&mut self, _: SaveKind, index: usize, locked: bool) {
        self.normal[index].locked = locked;
    }
    fn quick_slot(&self, position: usize) -> usize {
        position
    }
    fn quick_saves_full(&self) -> bool {
        false
    }
    fn last_saved(&self) -> Option<usize> {
        self.last
    }
}

fn run_title(
    title: &mut TitleMenu,
    vars: &mut Vars,
    rng: &mut Msvc,
    list: &mut DrawList,
    frames: u32,
    pressed: u32,
) {
    for frame in 0..frames {
        let pressed = if frame == 0 { pressed } else { 0 };
        let mut input = MenuInput {
            pressed,
            repeated: pressed,
            ..MenuInput::default()
        };
        title.update(vars, &mut input, list.hits());
        list.clear();
        title.draw(vars, rng, list);
    }
}

/// The game's screen under a box: the scene, as the engine would have drawn it.
fn scene_under(list: &mut DrawList) {
    let full = Rect::new(0.0, 0.0, W as f32, H as f32);
    list.stretched(Surface::SCENE, full, full, 0xFF_FFFF, 256);
}

struct Shots<'a> {
    textures: &'a mut HashMap<Surface, Tex>,
    out: PathBuf,
}

impl Shots<'_> {
    fn save(&mut self, name: &str, list: &DrawList) -> Result<()> {
        let mut canvas = Canvas::new([0.0, 0.0, 0.0, 1.0]);
        let mut target: Option<(Surface, Canvas)> = None;
        for cmd in list.cmds() {
            match *cmd {
                DrawCmd::BeginTarget { target: t, clear } => {
                    let c = clear.map(|v| f32::from(v) / 255.0);
                    target = Some((t, Canvas::new(c)));
                }
                DrawCmd::EndTarget => {
                    if let Some((t, c)) = target.take() {
                        self.textures.insert(t, c.to_image());
                    }
                }
                _ => {
                    let dst = target.as_mut().map_or(&mut canvas, |(_, c)| c);
                    dst.draw(cmd, self.textures)?;
                }
            }
        }
        let path = self.out.join(format!("{name}.png"));
        canvas.write_png(&path)?;
        println!("{}", path.display());
        Ok(())
    }
}

/// Where `p` falls in the quadrilateral `a b c d` (top left, top right, bottom right,
/// bottom left), as (u, v) in 0..1, if inside.
fn inverse_bilinear(
    p: [f32; 2],
    a: [f32; 2],
    b: [f32; 2],
    c: [f32; 2],
    d: [f32; 2],
) -> Option<[f32; 2]> {
    let sub = |x: [f32; 2], y: [f32; 2]| [x[0] - y[0], x[1] - y[1]];
    let cross = |x: [f32; 2], y: [f32; 2]| x[0] * y[1] - x[1] * y[0];
    let (e, f, h) = (sub(b, a), sub(d, a), sub(p, a));
    let g = [a[0] - b[0] + c[0] - d[0], a[1] - b[1] + c[1] - d[1]];
    let (k2, k1, k0) = (cross(g, f), cross(e, f) + cross(h, g), cross(h, e));
    let u_of = |v: f32| {
        let (dx, dy) = (e[0] + g[0] * v, e[1] + g[1] * v);
        if dx.abs() > dy.abs() {
            (h[0] - f[0] * v) / dx
        } else {
            (h[1] - f[1] * v) / dy
        }
    };
    let inside = |u: f32, v: f32| (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
    if k2.abs() < 1e-6 {
        let v = -k0 / k1;
        let u = u_of(v);
        return inside(u, v).then_some([u, v]);
    }
    let w = k1 * k1 - 4.0 * k0 * k2;
    if w < 0.0 {
        return None;
    }
    let w = w.sqrt();
    for v in [(-k1 - w) / (2.0 * k2), (-k1 + w) / (2.0 * k2)] {
        let u = u_of(v);
        if inside(u, v) {
            return Some([u, v]);
        }
    }
    None
}

/// Straight RGBA in 0..1.
struct Canvas {
    px: Vec<[f32; 4]>,
}

fn texel(img: &Tex, x: i64, y: i64) -> [f32; 4] {
    let (w, h) = (i64::from(img.w), i64::from(img.h));
    let (x, y) = (x.clamp(0, w - 1), y.clamp(0, h - 1));
    let i = ((y * w + x) * 4) as usize;
    let p = &img.px[i..i + 4];
    [p[0], p[1], p[2], p[3]].map(|v| f32::from(v) / 255.0)
}

/// Bilinear sample at texture pixel coordinates (texel centres at .5).
fn sample(img: &Tex, u: f32, v: f32) -> [f32; 4] {
    let (x, y) = (u - 0.5, v - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let mut out = [0.0; 4];
    for (dx, dy, w) in [
        (0, 0, (1.0 - fx) * (1.0 - fy)),
        (1, 0, fx * (1.0 - fy)),
        (0, 1, (1.0 - fx) * fy),
        (1, 1, fx * fy),
    ] {
        let t = texel(img, x0 + dx, y0 + dy);
        // Premultiplied while filtering, so transparent texels do not bleed their colour.
        for c in 0..3 {
            out[c] += t[c] * t[3] * w;
        }
        out[3] += t[3] * w;
    }
    let a = out[3];
    if a > 0.0 {
        for c in &mut out[..3] {
            *c /= a;
        }
    }
    out
}

fn rgb(color: u32) -> [f32; 3] {
    [color >> 16, color >> 8, color].map(|c| (c & 0xFF) as f32 / 255.0)
}

impl Canvas {
    fn new(clear: [f32; 4]) -> Self {
        Self {
            px: vec![clear; W * H],
        }
    }

    fn blend(&mut self, x: i64, y: i64, mode: Blend, src: [f32; 4]) {
        if x < 0 || y < 0 || x >= W as i64 || y >= H as i64 || src[3] <= 0.0 {
            return;
        }
        let d = &mut self.px[y as usize * W + x as usize];
        let a = src[3].min(1.0);
        match mode {
            Blend::Alpha => {
                for c in 0..3 {
                    d[c] = src[c] * a + d[c] * (1.0 - a);
                }
                d[3] = a + d[3] * (1.0 - a);
            }
            Blend::Add => {
                for c in 0..3 {
                    d[c] = (src[c] * a + d[c]).min(1.0);
                }
                d[3] = (a + d[3]).min(1.0);
            }
        }
    }

    fn draw(&mut self, cmd: &DrawCmd, textures: &HashMap<Surface, Tex>) -> Result<()> {
        let tex = |s: Surface| {
            textures
                .get(&s)
                .ok_or_else(|| format!("no texture for surface {}", s.0))
        };
        match *cmd {
            DrawCmd::Sprite {
                surface,
                src,
                dst,
                color,
                alpha,
                blend,
            } => {
                let img = tex(surface)?;
                let (tint, a) = (rgb(color), sg0_menus::draw::opacity(alpha));
                // An empty source is the whole texture.
                let src = if src.w == 0.0 {
                    Rect::new(0.0, 0.0, img.w as f32, img.h as f32)
                } else {
                    src
                };
                self.fill_rect(dst, blend, |px, py| {
                    let u = src.x + (px - dst.x) * src.w / dst.w;
                    let v = src.y + (py - dst.y) * src.h / dst.h;
                    let t = sample(img, u, v);
                    [t[0] * tint[0], t[1] * tint[1], t[2] * tint[2], t[3] * a]
                });
            }
            DrawCmd::Rotated {
                surface,
                src,
                center,
                size,
                angle,
                color,
                alpha,
                blend,
            } => {
                let img = tex(surface)?;
                let (tint, a) = (rgb(color), sg0_menus::draw::opacity(alpha));
                let r = size[0].hypot(size[1]) / 2.0;
                let bounds = Rect::new(center[0] - r, center[1] - r, 2.0 * r, 2.0 * r);
                let (sin, cos) = angle.sin_cos();
                self.fill_rect(bounds, blend, |px, py| {
                    let (dx, dy) = (px - center[0], py - center[1]);
                    let lx = dx * cos + dy * sin + size[0] / 2.0;
                    let ly = -dx * sin + dy * cos + size[1] / 2.0;
                    if lx < 0.0 || ly < 0.0 || lx >= size[0] || ly >= size[1] {
                        return [0.0; 4];
                    }
                    let t = sample(
                        img,
                        src.x + lx * src.w / size[0],
                        src.y + ly * src.h / size[1],
                    );
                    [t[0] * tint[0], t[1] * tint[1], t[2] * tint[2], t[3] * a]
                });
            }
            DrawCmd::Masked {
                surface,
                src,
                mask,
                mask_at,
                dst,
                color,
                level,
                range,
                blend,
            } => {
                let (img, m) = (tex(surface)?, tex(mask)?);
                let tint = rgb(color);
                let k = 256.0 / range as f32;
                let level = level.clamp(0, range + 256);
                let c = (255 - level) as f32 * k / 255.0;
                let rect = Rect::new(dst[0], dst[1], src.w, src.h);
                self.fill_rect(rect, blend, |px, py| {
                    let (ox, oy) = (px - dst[0], py - dst[1]);
                    let t = sample(img, src.x + ox, src.y + oy);
                    let ma = sample(m, mask_at[0] + ox, mask_at[1] + oy)[3];
                    let f = (ma * k - c).clamp(0.0, 1.0);
                    [t[0] * tint[0], t[1] * tint[1], t[2] * tint[2], t[3] * f]
                });
            }
            DrawCmd::Faded {
                surface,
                src,
                dst,
                mask,
                mask_src,
                color,
                alpha,
            } => {
                let (img, m) = (tex(surface)?, tex(mask)?);
                let (tint, a) = (rgb(color), sg0_menus::draw::opacity(alpha));
                self.fill_rect(dst, Blend::Alpha, |px, py| {
                    let (fx, fy) = ((px - dst.x) / dst.w, (py - dst.y) / dst.h);
                    let t = sample(img, src.x + fx * src.w, src.y + fy * src.h);
                    let ma = sample(
                        m,
                        mask_src.x + fx * mask_src.w,
                        mask_src.y + fy * mask_src.h,
                    )[3];
                    [
                        t[0] * tint[0],
                        t[1] * tint[1],
                        t[2] * tint[2],
                        t[3] * a * ma,
                    ]
                });
            }
            DrawCmd::Quad {
                surface,
                src,
                corners,
                color,
                alpha,
            } => {
                let img = textures
                    .get(&surface)
                    .ok_or_else(|| format!("no texture for surface {}", surface.0))?;
                let (tint, a) = (rgb(color), sg0_menus::draw::opacity(alpha));
                let xs = corners.map(|c| c[0]);
                let ys = corners.map(|c| c[1]);
                let lo = [
                    xs.iter().copied().fold(f32::MAX, f32::min),
                    ys.iter().copied().fold(f32::MAX, f32::min),
                ];
                let hi = [
                    xs.iter().copied().fold(f32::MIN, f32::max),
                    ys.iter().copied().fold(f32::MIN, f32::max),
                ];
                let bounds = Rect::new(lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]);
                let [tl, bl, tr, br] = corners;
                self.fill_rect(bounds, Blend::Alpha, |px, py| {
                    let Some([u, v]) = inverse_bilinear([px, py], tl, tr, br, bl) else {
                        return [0.0; 4];
                    };
                    let t = sample(img, src.x + u * src.w, src.y + v * src.h);
                    [t[0] * tint[0], t[1] * tint[1], t[2] * tint[2], t[3] * a]
                });
            }
            DrawCmd::Fill { dst, color, alpha } => {
                let (c, a) = (rgb(color), sg0_menus::draw::opacity(alpha));
                self.fill_rect(dst, Blend::Alpha, |_, _| [c[0], c[1], c[2], a]);
            }
            DrawCmd::BeginTarget { .. } | DrawCmd::EndTarget => {}
        }
        Ok(())
    }

    /// Calls `shade` at the centre of every pixel of `r` and blends the result.
    fn fill_rect(&mut self, r: Rect, blend: Blend, shade: impl Fn(f32, f32) -> [f32; 4]) {
        let x0 = (r.x.floor() as i64).max(0);
        let y0 = (r.y.floor() as i64).max(0);
        let x1 = ((r.x + r.w).ceil() as i64).min(W as i64);
        let y1 = ((r.y + r.h).ceil() as i64).min(H as i64);
        for y in y0..y1 {
            for x in x0..x1 {
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                if cx < r.x || cy < r.y || cx > r.x + r.w || cy > r.y + r.h {
                    continue;
                }
                self.blend(x, y, blend, shade(cx, cy));
            }
        }
    }

    fn to_image(&self) -> Tex {
        let px = self
            .px
            .iter()
            .flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect();
        Tex {
            w: W as u32,
            h: H as u32,
            px,
        }
    }

    fn write_png(&self, path: &Path) -> Result<()> {
        let img = self.to_image();
        let file = BufWriter::new(File::create(path)?);
        let mut encoder = png::Encoder::new(file, W as u32, H as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&img.px)?;
        Ok(())
    }
}

type Archive = MpkArchive<BufReader<File>>;

fn open(usrdir: &Path, archive: &str) -> Result<Archive> {
    let file = File::open(usrdir.join(archive))?;
    Ok(MpkArchive::open(BufReader::new(file))?)
}

fn read(mpk: &mut Archive, name: &str) -> Result<Vec<u8>> {
    let index = mpk.find_by_name(name).ok_or(format!("no {name}"))?;
    Ok(mpk.read_entry(index)?)
}

fn load_textures(usrdir: &Path) -> Result<HashMap<Surface, Tex>> {
    let mut mpk = open(usrdir, "system.mpk")?;
    let mut textures = HashMap::new();
    for slot in [
        4, 5, 6, 7, 74, 76, 77, 80, 78, 79, 96, 150, 151, 152, 153, 170, 172, 175, 176, 179, 154,
        155, 156, 157, 159, 164,
    ] {
        let surface = Surface(slot);
        let name = surface.system_file().ok_or("unnamed slot")?;
        let data = read(&mut mpk, name)?;
        textures.insert(surface, Dds::parse(&data)?.decode()?.into());
    }
    Ok(textures)
}

fn load_png(usrdir: &Path, archive: &str, name: &str) -> Result<Tex> {
    let mut mpk = open(usrdir, archive)?;
    Ok(decode_png(&read(&mut mpk, name)?)?.into())
}

fn load_script(usrdir: &Path, name: &str) -> Result<Script> {
    let mut mpk = open(usrdir, "script.mpk")?;
    Ok(Script::new(read(&mut mpk, name)?)?)
}

/// Loaded scripts by buffer, and the text tables `_system.scx` and `_tips.scx` set up.
struct ScriptStrings {
    scripts: Vec<Script>,
    tables: [Option<StrRef>; 10],
}

impl ScriptStrings {
    /// Buffer 0 `_Startup_win.scx`, 1 `_system.scx`, 2 `_tips.scx`, tables as their
    /// `SetTextTable` calls set them.
    fn load(usrdir: &Path) -> Result<Self> {
        let scripts = vec![
            load_script(usrdir, "_Startup_win.scx")?,
            load_script(usrdir, "_system.scx")?,
            load_script(usrdir, "_tips.scx")?,
            load_script(usrdir, "_phone.scx")?,
        ];
        let mut tables = [None; 10];
        for (table, buffer, label) in [
            (0, 1, 12),
            (1, 1, 13),
            (3, 1, 16),
            (4, 1, 15),
            (5, 1, 14),
            (9, 1, 11),
            (2, 2, 1),
        ] {
            let script: &Script = &scripts[buffer];
            let at = script.label(label).ok_or("no label")? as usize;
            let base = u16::from_le_bytes([script.bytes()[at], script.bytes()[at + 1]]);
            tables[table] = Some(StrRef {
                buffer: buffer as u8,
                index: base,
            });
        }
        Ok(Self { scripts, tables })
    }
}

impl Strings for ScriptStrings {
    fn bytes(&self, s: StrRef) -> Option<&[u8]> {
        let script = self.scripts.get(usize::from(s.buffer))?;
        let at = script.string(s.index)? as usize;
        script.bytes().get(at..)
    }
    fn eval(&self, _: StrRef, _: usize) -> i32 {
        0
    }
    fn table(&self, table: usize, index: u16) -> Option<StrRef> {
        let base = (*self.tables.get(table)?)?;
        Some(StrRef {
            buffer: base.buffer,
            index: base.index + index,
        })
    }
}

struct Vars {
    work: Vec<i32>,
    flags: Vec<bool>,
}

impl Vars {
    fn new() -> Self {
        Self {
            work: vec![0; 8000],
            flags: vec![false; 8000],
        }
    }
}

impl ScriptVars for Vars {
    fn work(&self, index: usize) -> i32 {
        self.work[index]
    }
    fn set_work(&mut self, index: usize, value: i32) {
        self.work[index] = value;
    }
    fn flag(&self, index: usize) -> bool {
        self.flags[index]
    }
    fn set_flag(&mut self, index: usize, on: bool) {
        self.flags[index] = on;
    }
}

/// MSVC's `rand()`.
struct Msvc(u32);

impl GameRand for Msvc {
    fn rand(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
        (self.0 >> 16) & 0x7FFF
    }
}
