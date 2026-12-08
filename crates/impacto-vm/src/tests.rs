//! Behavior of the VM on small hand-assembled scripts.

use crate::decode::DecodeError;
use crate::expr::tests::{expr, imm, op};
use crate::script::tests::build;
use crate::{Input, MoviePosition, ScriptId, ScriptSource, Vm, VmError, VmEvent, pad, vars};

mod phone;
mod save;

const START: ScriptId = ScriptId(6);

/// Scripts by id, as `script.mpk` would give them.
struct Source(Vec<(u32, Vec<u8>)>);

impl ScriptSource for Source {
    type Error = std::io::Error;

    fn read(&mut self, id: ScriptId, buf: &mut Vec<u8>) -> std::io::Result<()> {
        let (_, bytes) = self
            .0
            .iter()
            .find(|(i, _)| *i == id.0)
            .ok_or_else(|| std::io::Error::other("no such script"))?;
        buf.extend_from_slice(bytes);
        Ok(())
    }
}

/// A tiny assembler: instructions with their operand bytes, labels as code offsets.
#[derive(Default)]
struct Asm {
    code: Vec<u8>,
    labels: Vec<u32>,
    returns: Vec<u32>,
}

impl Asm {
    fn label(&mut self) -> u16 {
        self.labels.push(self.code.len() as u32);
        (self.labels.len() - 1) as u16
    }

    /// Marks the current address as return id `n`, the next one in the table.
    fn return_here(&mut self) -> u16 {
        self.returns.push(self.code.len() as u32);
        (self.returns.len() - 1) as u16
    }

    fn ins(&mut self, group: u8, opcode: u8, operands: &[&[u8]]) -> &mut Self {
        self.code.extend_from_slice(&[group, opcode]);
        for o in operands {
            self.code.extend_from_slice(o);
        }
        self
    }

    /// `$W[index] = value` as an expression statement.
    fn set_global(&mut self, index: i32, value: i32) -> &mut Self {
        self.code.push(0xFE);
        self.code
            .extend_from_slice(&expr(&[op(0x28, 9), imm(index), op(0x14, 1), imm(value)]));
        self
    }

    fn script(&self, strings: &[&[u8]]) -> Vec<u8> {
        build(&self.code, &self.labels, strings, &self.returns)
    }
}

fn e(v: i32) -> Vec<u8> {
    expr(&[imm(v)])
}

fn w(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}

struct Run {
    vm: Vm,
    source: Source,
}

impl Run {
    fn new(scripts: Vec<(u32, Vec<u8>)>) -> Self {
        let mut source = Source(scripts);
        let vm = Vm::new(&mut source, START, 1).unwrap();
        Self { vm, source }
    }

    /// Runs one frame; returns the events, rendered as text.
    fn frame(&mut self, input: Input) -> Vec<String> {
        let mut seen = Vec::new();
        self.vm
            .frame(&input, &mut self.source, &mut |event| {
                seen.push(render(&event))
            })
            .unwrap();
        seen
    }

    fn global(&self, i: usize) -> i32 {
        self.vm.global(i).unwrap()
    }
}

fn render(event: &VmEvent<'_>) -> String {
    match event {
        VmEvent::Line(line) => {
            let (name, text) = line.text.split_name().unwrap();
            let name = name.map(|n| n.display().to_string()).unwrap_or_default();
            format!("line {name}: {}", text.display())
        }
        VmEvent::Choices(choices) => {
            let texts: Vec<String> = choices.iter().map(|c| c.display().to_string()).collect();
            format!("choices {}", texts.join(" / "))
        }
        VmEvent::Backlog { text, voice, .. } => format!("backlog {} {voice:?}", text.display()),
        other => format!("{other:?}"),
    }
}

// Glyphs of "Mayuri" and "Okarin" in the English script.
const MAYURI: &[u8] = &[
    0x80, 0x96, 0x80, 0xA4, 0x80, 0xBC, 0x80, 0xB8, 0x80, 0xB5, 0x80, 0xAC,
];
const OKARIN: &[u8] = &[
    0x80, 0x98, 0x80, 0xAE, 0x80, 0xA4, 0x80, 0xB5, 0x80, 0xAC, 0x80, 0xB1,
];

#[test]
fn waits_count_frames() {
    let mut a = Asm::default();
    a.label();
    a.set_global(10, 1)
        .ins(0x00, 0x05, &[&e(2)])
        .set_global(10, 2)
        .ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.global(10), 1);
    run.frame(Input::default());
    assert_eq!(run.global(10), 1);
    run.frame(Input::default());
    assert_eq!(run.global(10), 2);
}

#[test]
fn calls_return_through_the_return_table() {
    let mut a = Asm::default();
    a.label();
    let sub = 1u16;
    a.ins(0x00, 0x0B, &[&w(sub), &w(0)]);
    a.return_here();
    a.set_global(1, 7).ins(0x00, 0x00, &[]);
    a.label();
    a.set_global(2, 3).ins(0x00, 0x0E, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!((run.global(1), run.global(2)), (7, 3));
}

#[test]
fn a_new_thread_runs_at_once_and_learns_its_parent() {
    let mut a = Asm::default();
    a.label();
    // CreateThread(group 1, buffer 0, label 1), then $W[3] = $T[7] (the new thread's id).
    a.ins(0x00, 0x01, &[&e(1), &e(0), &w(1)]);
    a.code.push(0xFE);
    a.code.extend_from_slice(&expr(&[
        op(0x28, 9),
        imm(3),
        op(0x14, 1),
        op(0x2D, 9),
        imm(7),
    ]));
    a.ins(0x00, 0x06, &[]); // Halt
    a.label();
    a.set_global(4, 5).ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.global(4), 5);
    // A thread pointer: the id with the high bit set.
    assert_eq!(run.global(3), 1 | i32::MIN);
}

#[test]
fn a_line_waits_for_the_player() {
    let mut a = Asm::default();
    a.label();
    // Mes(0, character 0, string 0), MesMain(0), $W[5] = 1.
    a.ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]]);
    a.set_global(5, 1).ins(0x00, 0x00, &[]);
    let string = [&[0x01], MAYURI, &[0x02], OKARIN, &[0x03, 0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&string]))]);
    assert_eq!(run.frame(Input::default()), ["line Mayuri: Okarin"]);
    run.frame(Input::default());
    assert_eq!(run.global(5), 0);
    let advance = Input {
        advance: true,
        ..Input::default()
    };
    run.frame(advance);
    assert_eq!(run.global(5), 0);
    run.frame(Input::default());
    assert_eq!(run.global(5), 1);
}

#[test]
fn choices_fade_in_save_wait_for_an_answer_and_fade_out() {
    let mut a = Asm::default();
    a.label();
    // No save point before the choices ($W[4300] = 0xFFFF).
    a.set_global(4300, 0xFFFF);
    a.ins(0x01, 0x12, &[&[0], &w(0), &e(0)]) // Sel init
        .ins(0x01, 0x12, &[&[1], &w(0)])
        .ins(0x01, 0x12, &[&[1], &w(1)])
        .ins(0x01, 0x13, &[&[0]]) // Select: show, fade in, quick save
        .ins(0x01, 0x13, &[&[1]]) // wait
        .ins(0x01, 0x13, &[&[2], &e(20)]) // fade out, $W[20] = picked
        .ins(0x00, 0x00, &[]);
    let one = [MAYURI, &[0xFF]].concat();
    let two = [OKARIN, &[0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&one, &two]))]);
    assert_eq!(run.frame(Input::default()), ["choices Mayuri / Okarin"]);
    let answer = Input {
        answer: Some(1),
        ..Input::default()
    };
    let mut events = Vec::new();
    for _ in 1..33 {
        events.extend(run.frame(answer));
    }
    // 16 frames of fade in, the save "at events" of the default settings, the answer, then
    // 16 frames of fade out.
    assert_eq!(events, ["SlotWritten { kind: Quick, slot: 0, icon: true }"]);
    assert_eq!(run.global(20), 0);
    run.frame(answer);
    assert_eq!(run.global(20), 1);
}

#[test]
fn a_script_load_takes_a_frame_and_ends_the_threads_of_its_buffer() {
    let mut a = Asm::default();
    a.label();
    // ScriptLoad(1, 7), CreateThread(1, 1, far label 0), Wait(3), ScriptLoad(1, 7), End.
    a.ins(0x00, 0x04, &[&e(1), &e(7)])
        .ins(0x00, 0x01, &[&e(1), &e(1), &w(0)])
        .ins(0x00, 0x05, &[&e(3)])
        .ins(0x00, 0x04, &[&e(1), &e(7)])
        .ins(0x00, 0x00, &[]);
    // Script 7: $W[9] += 1, Wait(1), Jump(label 0), counting the frames it runs.
    let mut b = Asm::default();
    let top = b.label();
    b.code.push(0xFE);
    b.code
        .extend_from_slice(&expr(&[op(0x28, 10), imm(9), op(0x17, 0), imm(1)]));
    b.ins(0x00, 0x05, &[&e(1)]).ins(0x00, 0x07, &[&w(top)]);
    let mut run = Run::new(vec![(6, a.script(&[])), (7, b.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.vm.script_in(1), None);
    assert_eq!(run.vm.flag(vars::SF_SYSTEMMENUDISABLE2), Some(true));
    run.frame(Input::default());
    assert_eq!(run.vm.script_in(1), Some(ScriptId(7)));
    assert_eq!(run.global(vars::SW_SCRIPTNO0 + 1), 7);
    assert_eq!(run.vm.flag(vars::SF_SYSTEMMENUDISABLE2), Some(false));
    assert_eq!(run.global(9), 1);
    for _ in 0..4 {
        run.frame(Input::default());
    }
    // It ran in frames 2 to 4; the second load ended it in frame 5.
    assert_eq!(run.global(9), 3);
}

#[test]
fn the_title_prompt_waits_for_a() {
    let mut a = Asm::default();
    a.label();
    a.set_global(vars::SW_TITLEMODE as i32, vars::TITLE_PRESS_TO_START);
    let wait = a.label();
    // Wait(1), TitleMenuNew(1), FlagOnJump(0, SF_TITLEEND, wait), End.
    a.ins(0x00, 0x05, &[&e(1)])
        .ins(0x10, 0x34, &[&[1]])
        .ins(0x00, 0x10, &[&[0], &e(vars::SF_TITLEEND as i32), &w(wait)])
        .ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.frame(Input::default()), ["TitleMenu { mode: 1 }"]);
    run.frame(Input::default());
    assert_eq!(run.vm.flag(vars::SF_TITLEEND), Some(false));
    run.frame(Input {
        pressed: pad::A,
        ..Input::default()
    });
    assert_eq!(run.vm.flag(vars::SF_TITLEEND), Some(true));
    assert_eq!(run.global(vars::SW_TITLEMODE), vars::TITLE_START_TRANSITION);
}

#[test]
fn movies_follow_the_player() {
    let mut a = Asm::default();
    a.label();
    // PlayMovie(1, view 0, movie 4, not cancelable), MovieMain(0), $W[7] = $W[6343].
    a.ins(0x01, 0x22, &[&[1], &[0], &e(4), &e(0)])
        .ins(0x01, 0x23, &[&[0]]);
    a.code.push(0xFE);
    a.code.extend_from_slice(&expr(&[
        op(0x28, 9),
        imm(7),
        op(0x14, 1),
        op(0x28, 9),
        imm(vars::SW_MOVIEFRAME as i32),
    ]));
    a.ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    let events = run.frame(Input::default());
    // Effects and voices stop dead first (`Game.exe` 0x47DDB5).
    assert_eq!(
        events,
        [
            "SoundCut { effects: true }",
            "Movie { id: 4, mode: 1, view: 0, cancelable: false }"
        ]
    );
    assert_eq!(run.vm.flag(vars::SF_MOVIEPLAY), Some(true));
    // No frame decoded yet: the movie waits to be drawn, it has not ended.
    run.frame(Input::default());
    assert_eq!(run.vm.flag(vars::SF_MOVIE_DRAWWAIT), Some(true));
    assert_eq!(run.global(vars::SW_MOVIEFRAME), 0);
    assert_eq!(run.global(vars::SW_MOVIETOTALFRAME), i32::MAX);
    assert_eq!(run.vm.flag(vars::SF_MOVIEPLAY), Some(true));
    let playing = Input {
        movie: Some(MoviePosition {
            frame: 300,
            frames: 300,
        }),
        ..Input::default()
    };
    run.frame(playing);
    assert_eq!(run.vm.flag(vars::SF_MOVIE_DRAWWAIT), Some(false));
    assert_eq!(run.global(7), 0, "still waiting for the end");
    run.frame(Input::default());
    assert_eq!(run.vm.flag(vars::SF_MOVIEPLAY), Some(false));
    assert_eq!(run.global(7), 300);
}

#[test]
fn the_phone_opens_in_29_frames() {
    let mut a = Asm::default();
    a.label();
    a.ins(0x00, 0x12, &[&e(vars::SF_PHONEOPEN as i32)])
        .ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    for _ in 0..40 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(vars::SW_PHONEANIM), vars::PHONE_OPENED);
}

#[test]
fn unknown_opcodes_are_errors_with_script_and_address() {
    let mut a = Asm::default();
    a.label();
    a.set_global(1, 1);
    let at = 12 + 4 + a.code.len() as u32;
    a.ins(0x10, 0x99, &[]);
    let mut source = Source(vec![(6, a.script(&[]))]);
    let mut vm = Vm::new(&mut source, START, 1).unwrap();
    let error = vm
        .frame(&Input::default(), &mut source, &mut |_| {})
        .unwrap_err();
    match error {
        VmError::Decode {
            script,
            at: where_,
            source,
        } => {
            assert_eq!((script, where_), (START, at));
            assert_eq!(
                source,
                DecodeError::UnknownOpcode {
                    group: 0x10,
                    opcode: 0x99,
                    at
                }
            );
        }
        other => panic!("expected an unknown opcode, got {other}"),
    }
    assert_eq!(vm.global(1), Some(1));
}

#[test]
fn key_on_jump_type_0_jumps_while_the_button_is_up() {
    let mut a = Asm::default();
    a.label();
    let up = 1u16;
    // KeyOnJump(0, A, held, up), $W[1] = 1, End; up: $W[1] = 2, End.
    a.ins(0x00, 0x15, &[&[0], &e(pad::A as i32), &e(0), &w(up)]);
    a.set_global(1, 1).ins(0x00, 0x00, &[]);
    a.label();
    a.set_global(1, 2).ins(0x00, 0x00, &[]);
    let script = a.script(&[]);
    let mut run = Run::new(vec![(6, script.clone())]);
    run.frame(Input::default());
    assert_eq!(run.global(1), 2);
    let mut run = Run::new(vec![(6, script)]);
    run.frame(Input {
        held: pad::A,
        ..Input::default()
    });
    assert_eq!(run.global(1), 1);
}

#[test]
fn flag_on_call_calls_only_when_the_flag_matches() {
    let mut a = Asm::default();
    a.label();
    let sub = 1u16;
    // FlagOnCall(1, flag 30, sub) twice, the flag set in between, then End.
    a.ins(0x00, 0x54, &[&[1], &e(30), &w(sub), &w(0)]);
    a.return_here();
    a.ins(0x00, 0x12, &[&e(30)]);
    a.ins(0x00, 0x54, &[&[1], &e(30), &w(sub), &w(1)]);
    a.return_here();
    a.ins(0x00, 0x00, &[]);
    // sub: $W[2] += 1, Return.
    a.label();
    a.code.push(0xFE);
    a.code
        .extend_from_slice(&expr(&[op(0x28, 10), imm(2), op(0x17, 0), imm(1)]));
    a.ins(0x00, 0x0E, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.global(2), 1);
}

#[test]
fn calc_uses_the_games_sine_and_rounding() {
    let mut a = Asm::default();
    a.label();
    // Calc(3, dst, base, angle, offset): offset + base * sin, in 16.16.
    a.ins(0x01, 0x05, &[&[3], &e(1), &e(2), &e(0x2000), &e(5)])
        .ins(0x01, 0x05, &[&[3], &e(2), &e(1), &e(0xC000), &e(0)])
        // Calc(5, dst, value, multiplier, divider): rounded value * multiplier / divider.
        .ins(0x01, 0x05, &[&[5], &e(3), &e(5), &e(3), &e(2)])
        .ins(0x01, 0x05, &[&[5], &e(4), &e(1), &e(1), &e(0)])
        .ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    // floor(65536 * sin(pi / 4)) = 46340.
    assert_eq!(run.global(1), 5 + 2 * 46340);
    assert_eq!(run.global(2), -0x10000);
    assert_eq!(run.global(3), 8);
    // Division by zero: infinity, which x86 truncates to i32::MIN.
    assert_eq!(run.global(4), i32::MIN);
}

#[test]
fn a_key_wait_ends_on_advance_or_after_its_auto_time() {
    let mut a = Asm::default();
    a.label();
    // Messages may advance: $W[SW_GAMESTATE] = 1, no system message.
    a.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    // KeyWait(0, 0), KeyWait(1), $W[1] = 1, End.
    a.ins(0x00, 0x4C, &[&[0], &e(0)]).ins(0x00, 0x4C, &[&[1]]);
    a.set_global(1, 1).ins(0x00, 0x00, &[]);
    let script = a.script(&[]);
    let mut run = Run::new(vec![(6, script.clone())]);
    for _ in 0..300 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(1), 0);
    run.frame(Input {
        advance: true,
        ..Input::default()
    });
    assert_eq!(run.global(1), 1);
    // X turns auto mode on where the scripts allow it (flag 1842): 180 frames of counter
    // then last 60 frames at the default speed.
    let mut b = Asm::default();
    b.label();
    b.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    b.ins(0x00, 0x12, &[&e(1842)])
        .ins(0x00, 0x4C, &[&[0], &e(0)])
        .ins(0x00, 0x4C, &[&[1]]);
    b.set_global(1, 1).ins(0x00, 0x00, &[]);
    let mut run = Run::new(vec![(6, b.script(&[]))]);
    run.frame(Input::default());
    run.frame(Input {
        pressed: pad::X,
        ..Input::default()
    });
    assert_eq!(run.vm.play_mode(), crate::play_mode::AUTO);
    for _ in 2..60 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(1), 0);
    run.frame(Input::default());
    assert_eq!(run.global(1), 1);
}

#[test]
fn the_hud_buttons_and_the_mouse_drive_auto_and_skip() {
    let mut a = Asm::default();
    a.label();
    a.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    a.ins(0x00, 0x12, &[&e(1842)]);
    let top = a.label();
    // Wait(1), Jump(top).
    a.ins(0x00, 0x05, &[&e(1)]).ins(0x00, 0x07, &[&w(top)]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    // A click on SKIP starts the skip mode of read text and advances nothing.
    run.frame(Input {
        mouse_pressed: 1,
        hud_hover: crate::hud::SKIP,
        ..Input::default()
    });
    assert_eq!(run.vm.play_mode(), 1);
    assert_eq!(run.vm.flag(1233), Some(false));
    // The secondary button presses START, which opens the system menu.
    run.frame(Input {
        mouse_pressed: 2,
        ..Input::default()
    });
    assert_ne!(run.vm.input_mut().pressed & pad::CUSTOM[10], 0);
    // Ctrl held skips and stops the mode.
    run.frame(Input {
        keys_held: 1 << 0x32,
        ..Input::default()
    });
    assert!(run.vm.skipping());
    assert_eq!(run.vm.play_mode(), 0);
}

#[test]
fn swapping_layers_exchanges_their_flags_records_and_surfaces() {
    let mut a = Asm::default();
    a.label();
    // Character layer 1 (bit 2) is built and shown, then swapped with layer 0 (bit 1).
    a.set_global(5100 + 40, 7)
        .set_global(5100 + 40 + 39, 8)
        .set_global(3451, 9);
    a.ins(0x00, 0x12, &[&e(2411)]) // SetFlag(SF_CHA1DISP + 1)
        .ins(0x10, 0x06, &[&e(2), &e(1)]) // CHAswap(2, 1)
        .ins(0x10, 0x10, &[&e(4)]) // BGrelease(4): layer 2
        .ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    let events = run.frame(Input::default());
    assert_eq!(
        events,
        [
            "CharacterSwap { a: 1, b: 0 }",
            "BackgroundRelease { slot: 2 }"
        ]
    );
    assert_eq!(
        [5100, 5139, 3450, 5140, 3451].map(|i| run.global(i)),
        [7, 8, 9, 0, 0]
    );
    assert_eq!(
        (run.vm.flag(2410), run.vm.flag(2411)),
        (Some(true), Some(false))
    );
    assert_eq!(run.global(vars::SW_BG1NO + 2 * vars::BG_STRUCT), 0xFFFF);
}

#[test]
fn music_follows_the_game_and_takes_its_fade() {
    let mut a = Asm::default();
    a.label();
    a.set_global(vars::SW_BGMFADE as i32, 32);
    a.ins(0x00, 0x21, &[&[4], &e(12)]) // BGMplay(4, 12): crossfade, looping
        .ins(0x00, 0x21, &[&[1], &e(12)]) // the same track: nothing
        .ins(0x00, 0x21, &[&[1], &e(10_000)]) // past 9999: a stop
        .ins(0x00, 0x22, &[&[0]]) // BGMstop(0): fades, ends the frame
        .ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    assert_eq!(
        run.frame(Input::default()),
        [
            "Bgm { track: 12, mode: 4, fade: 32 }",
            "BgmStop { immediate: false, fade: 0 }",
            "BgmStop { immediate: false, fade: 0 }"
        ]
    );
    assert_eq!(run.global(vars::SW_BGMFADE), 0);
    assert_eq!(run.global(vars::SW_BGMREQNO), 0xFFFF);
    assert!(run.vm.track_heard(12));
    assert_eq!(run.vm.flag(vars::SF_BGMMODE), Some(true));
}

#[test]
fn a_loop_asked_for_again_goes_on_until_stopped() {
    let mut a = Asm::default();
    a.label();
    // SEplay(1, play, 5, looped) twice, each ending the frame, then SEstop(11) at once.
    a.ins(0x00, 0x23, &[&[1], &[0], &e(5), &e(1)])
        .ins(0x00, 0x23, &[&[1], &[0], &e(5), &e(1)])
        .ins(0x00, 0x24, &[&[11]])
        .ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    assert_eq!(
        run.frame(Input::default()),
        ["Se { channel: 1, id: 5, looped: true, prepare: false, fade: 0 }"]
    );
    assert_eq!(run.global(vars::SW_SEREQNO + 1), 5);
    assert_eq!(
        run.frame(Input::default()),
        ["SeStop { channel: 11, fade: 0 }"]
    );
    assert_eq!(run.global(vars::SW_SEREQNO + 1), 0xFFFF);
}

#[test]
fn a_muted_speaker_says_the_line_without_a_voice() {
    let mut a = Asm::default();
    a.label();
    // Character 3 follows voice switch 40, past the saved ones: on; character 4 follows
    // switch 2, turned off below.
    a.set_global(vars::SW_VOICEMAP as i32 + 3, 40)
        .set_global(vars::SW_VOICEMAP as i32 + 4, 2);
    a.ins(0x01, 0x0C, &[&[1], &e(77), &e(3), &w(0)]) // Mes(voice 77, character 3)
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x01, 0x0C, &[&[1], &e(78), &e(4), &w(0)])
        .ins(0x00, 0x06, &[]);
    let line = [MAYURI, &[0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&line]))]);
    let mut config = *run.vm.config();
    config.0[crate::save::config::VOICE_ON + 2] = 0;
    run.vm.set_config(config);
    let mut voices = Vec::new();
    let mut frame = |run: &mut Run, input: Input| {
        run.vm
            .frame(&input, &mut run.source, &mut |event| {
                if let VmEvent::Line(line) = event {
                    voices.push(line.voice);
                }
            })
            .unwrap();
    };
    frame(&mut run, Input::default());
    frame(
        &mut run,
        Input {
            advance: true,
            ..Input::default()
        },
    );
    frame(&mut run, Input::default());
    assert_eq!(voices, [Some(77), None]);
}

#[test]
fn a_waiting_line_moves_its_speakers_mouth_and_turns_the_wait_icon_until_it_ends() {
    let mut a = Asm::default();
    a.label();
    // Mes(character 32) on page 0, then MesMain.
    a.ins(0x01, 0x0C, &[&[0], &e(32), &w(0)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x00, 0x06, &[]);
    let line = [MAYURI, &[0x03, 0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&line]))]);
    run.frame(Input::default());
    assert_eq!(run.global(vars::SW_ANIME0CHANO), 32);
    assert_eq!(run.vm.flag(vars::SF_CHAANIME), Some(true));
    assert_eq!(run.vm.flag(vars::SF_SHOWWAITICON), Some(true));
    run.frame(Input {
        advance: true,
        ..Input::default()
    });
    assert_eq!(run.vm.flag(vars::SF_CHAANIME), Some(false));
    assert_eq!(run.vm.flag(vars::SF_SHOWWAITICON), Some(false));

    // A line that goes on by itself (code 0x1A, its own wait 0) turns no icon.
    let line = [MAYURI, &[0x1A, 0, 0, 0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&line]))]);
    run.frame(Input::default());
    assert_eq!(run.vm.flag(vars::SF_SHOWWAITICON), Some(false));
}

#[test]
fn exit_game_and_screen_change_reach_the_host() {
    let mut a = Asm::default();
    a.label();
    // ScreenChange(), ExitGame(), Halt.
    a.ins(0x10, 0x40, &[])
        .ins(0x10, 0x41, &[])
        .ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    let events = run.frame(Input::default());
    assert_eq!(events, ["ScreenChange", "Exit"]);
}

#[test]
fn a_resumed_movie_can_be_cancelled_and_an_empty_slot_plays_nothing() {
    let mut a = Asm::default();
    a.label();
    // PlayMovie(slot 35, empty), then the resume form: PlayMovie(99, mode 0, view 2,
    // movie 6, cancelable), MovieMain(0), $W[7] = 1.
    a.ins(0x01, 0x22, &[&[0], &[0], &e(35), &e(1)])
        .ins(0x01, 0x22, &[&[99], &e(0), &e(2), &e(6), &e(1)])
        .ins(0x01, 0x23, &[&[0]]);
    a.set_global(7, 1).ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    let events = run.frame(Input::default());
    assert_eq!(
        events.last().map(String::as_str),
        Some("Movie { id: 6, mode: 0, view: 2, cancelable: true }")
    );
    assert_eq!(run.global(vars::SW_MOVIE_PLAYVIEW), 2);
    assert_eq!(run.vm.flag(vars::SF_MOVIEFL), Some(true));
    let playing = Input {
        movie: Some(MoviePosition {
            frame: 10,
            frames: 300,
        }),
        ..Input::default()
    };
    run.frame(playing);
    assert_eq!(run.global(7), 0);
    // B ends it: the player is told to stop, the script goes on next frame.
    let cancel = Input {
        pressed: pad::B,
        ..playing
    };
    assert_eq!(run.frame(cancel), ["MovieStop"]);
    assert_eq!(run.vm.flag(vars::SF_MOVIECANCEL), Some(true));
    assert_eq!(run.global(vars::SW_MOVIE_PLAYNO), 0xFFFF);
    run.frame(Input::default());
    assert_eq!(run.global(7), 1);
}

/// A host's screens: the system menu repeats once, then raises flag 1311.
#[derive(Default)]
struct Screens {
    calls: Vec<String>,
    repeated: bool,
}

impl crate::NativeHost for Screens {
    // The message box is not ported yet: the VM's stand-in shows it.
    fn handles(&self, op: crate::Op, _: u8) -> bool {
        op != crate::Op::SystemMes
    }

    fn native(&mut self, vm: &mut Vm, call: &crate::NativeCall<'_>) -> crate::Native {
        self.calls.push(format!(
            "{} {} {:?} {:?} {:?}",
            call.op, call.kind, call.bytes, call.args, call.string
        ));
        if call.op == crate::Op::SystemMenu && !self.repeated {
            self.repeated = true;
            return crate::Native::Repeat;
        }
        vm.put_flag(1311, true);
        crate::Native::Done
    }
}

#[test]
fn a_hosts_screen_answers_inside_its_instruction() {
    let mut a = Asm::default();
    a.label();
    // SystemMes(3, 0, string 0), SystemMenu(1), FlagOnJump(1, 1311, label 1), Halt.
    a.ins(0x00, 0x43, &[&[3], &[0], &w(0)])
        .ins(0x00, 0x44, &[&[1]])
        .ins(0x00, 0x10, &[&[1], &e(1311), &w(1)])
        .ins(0x00, 0x06, &[]);
    a.label();
    a.set_global(5, 1).ins(0x00, 0x06, &[]);
    let line = [MAYURI, &[0xFF]].concat();
    let mut source = Source(vec![(6, a.script(&[&line]))]);
    let mut vm = Vm::new(&mut source, START, 1).unwrap();
    let mut screens = Screens::default();
    let mut frame = |vm: &mut Vm, screens: &mut Screens| {
        vm.frame_with(&Input::default(), &mut source, &mut |_| {}, screens)
            .unwrap();
    };
    frame(&mut vm, &mut screens);
    assert_eq!(vm.global(5), Some(0), "the menu repeats");
    frame(&mut vm, &mut screens);
    assert_eq!(vm.global(5), Some(1), "read in the same frame");
    assert_eq!(
        screens.calls,
        ["SystemMenu 1 [] [] None", "SystemMenu 1 [] [] None"]
    );
}

#[test]
fn the_draw_list_keeps_shown_threads_of_shown_groups_by_priority() {
    let member = |a: &mut Asm, index: i32, value: i32| {
        a.ins(0x00, 0x18, &[&e(index), &e(value)]);
    };
    let mut a = Asm::default();
    a.label();
    member(&mut a, 0, 0x2000_0000); // shown
    member(&mut a, 32, 30);
    member(&mut a, 33, 1); // the scene
    a.ins(0x00, 0x01, &[&e(2), &e(0), &w(1)])
        .ins(0x00, 0x01, &[&e(3), &e(0), &w(2)])
        .ins(0x00, 0x01, &[&e(4), &e(0), &w(3)])
        .ins(0x00, 0x19, &[&e(4), &e(3)]) // group 4 hidden
        .ins(0x00, 0x06, &[]);
    a.label();
    member(&mut a, 0, 0x2000_0000);
    member(&mut a, 32, 10);
    member(&mut a, 33, 3); // a fill
    member(&mut a, 47, 0xFF_0000);
    a.ins(0x00, 0x06, &[]);
    a.label();
    member(&mut a, 32, 5); // not shown
    a.ins(0x00, 0x06, &[]);
    a.label();
    member(&mut a, 0, 0x2000_0000);
    member(&mut a, 32, 20);
    a.ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    let mut out = [crate::DrawItem::default(); crate::MAX_THREADS];
    let list = run.vm.draw_list(&mut out);
    let order: Vec<_> = list
        .iter()
        .map(|d| (d.priority, d.kind, d.colour))
        .collect();
    assert_eq!(order, [(10, 3, 0xFF_0000), (30, 1, 0)]);
}

#[test]
fn rand_draws_the_c_runtimes_sequence() {
    let mut a = Asm::default();
    a.label();
    a.ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    // srand(1) then rand(), as the Microsoft C runtime gives them.
    assert_eq!([0; 3].map(|_| run.vm.rand()), [41, 18467, 6334]);
}

#[test]
fn a_hosts_text_reads_text_tables_and_colour_codes_from_the_scripts() {
    let mut a = Asm::default();
    a.label();
    // SetTextTable(3, label 1), $W[5] = 7, Halt; label 1: the table starts at string 1.
    a.ins(0x01, 0x21, &[&e(3), &w(1)]);
    a.set_global(5, 7).ins(0x00, 0x06, &[]);
    a.label();
    a.code.extend_from_slice(&[1, 0]);
    // Colour $W[5], then colour ($W[5] = 1), which may not be read.
    let colour = [
        &[0x04][..],
        &expr(&[op(0x28, 9), imm(5)]),
        &[0x81, 0x00, 0xFF],
    ]
    .concat();
    let write = [
        &[0x04][..],
        &expr(&[op(0x28, 9), imm(5), op(0x14, 1), imm(1)]),
        &[0xFF],
    ]
    .concat();
    let mut run = Run::new(vec![(6, a.script(&[&[0xFF], &colour, &write]))]);
    run.frame(Input::default());
    assert_eq!(run.vm.text_table(3, 1), Some((0, 2)));
    assert_eq!(run.vm.text_table(4, 0), None);
    let (buffer, string) = run.vm.text_table(3, 0).unwrap();
    let bytes = run.vm.string(usize::from(buffer), string).unwrap();
    assert_eq!(&bytes[..colour.len()], colour);
    assert_eq!(run.vm.string_expr(0, 1, 1).unwrap(), 7);
    assert!(run.vm.string_expr(0, 2, 1).is_err());
    assert_eq!(run.global(5), 7);
}

#[test]
fn keyboard_shortcuts_and_clicks_jump_and_a_press_is_taken_once() {
    let mut a = Asm::default();
    a.label();
    // KeyboardOnJump(3, F4's action 54, pressed, label 1), Halt.
    a.ins(0x00, 0x59, &[&[3], &e(54), &e(1), &w(1)])
        .ins(0x00, 0x06, &[]);
    a.label();
    // $W[1] = 1, the same test again (label 2), Unk0058(1, secondary click, label 3), Halt.
    a.set_global(1, 1)
        .ins(0x00, 0x59, &[&[3], &e(54), &e(1), &w(2)])
        .ins(0x00, 0x58, &[&[1], &e(2), &w(3)])
        .ins(0x00, 0x06, &[]);
    a.label();
    a.set_global(2, 1).ins(0x00, 0x06, &[]);
    a.label();
    a.set_global(3, 1).ins(0x00, 0x06, &[]);
    let script = a.script(&[]);

    let mut run = Run::new(vec![(6, script.clone())]);
    run.frame(Input {
        keys_pressed: 1 << 54,
        mouse_pressed: 2,
        ..Input::default()
    });
    assert_eq!((run.global(1), run.global(2), run.global(3)), (1, 0, 1));

    let mut idle = Run::new(vec![(6, script)]);
    idle.frame(Input {
        keys_held: 1 << 54,
        ..Input::default()
    });
    assert_eq!(idle.global(1), 0);
}

#[test]
fn a_picture_load_holds_its_thread_until_the_host_has_it() {
    let mut a = Asm::default();
    a.label();
    // BGload(1, 5), $W[1] = 1, CHAload(0, 1, 7) twice, $W[2] = 1, Halt.
    a.ins(0x10, 0x01, &[&e(1), &e(5)]);
    a.set_global(1, 1);
    a.ins(0x10, 0x05, &[&[0], &e(1), &e(7)])
        .ins(0x10, 0x05, &[&[0], &e(1), &e(7)]);
    a.set_global(2, 1).ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    let loading = Input {
        loading: true,
        ..Input::default()
    };
    let asked =
        |events: &[String], what: &str| events.iter().filter(|e| e.starts_with(what)).count();
    let events = run.frame(Input::default());
    assert_eq!(asked(&events, "Background"), 1);
    assert_eq!(run.global(vars::SW_LOADEND), 1);
    assert_eq!(run.vm.flag(vars::SF_BGLOADING), Some(true));
    run.frame(loading);
    assert_eq!(run.global(1), 0, "the background is still on its way");
    let events = run.frame(Input::default());
    assert_eq!(
        (run.global(1), run.vm.flag(vars::SF_BGLOADING)),
        (1, Some(false))
    );
    assert_eq!(asked(&events, "Character"), 1);
    // The second CHAload names the character the layer has: nothing to load.
    let events = run.frame(Input::default());
    assert_eq!(asked(&events, "Character"), 0);
    assert_eq!((run.global(2), run.global(vars::SW_LOADEND)), (1, 0));
}

#[test]
fn a_line_ends_on_the_advance_button_or_when_auto_mode_has_waited_it_out() {
    let mut a = Asm::default();
    a.label();
    // Messages may advance; Mes on page 0, MesMain, $W[1] = 1, Halt.
    a.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    a.ins(0x00, 0x12, &[&e(1842)])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]]);
    a.set_global(1, 1).ins(0x00, 0x06, &[]);
    let line = [MAYURI, &[0x03, 0xFF]].concat();
    let script = a.script(&[&line]);

    let mut run = Run::new(vec![(6, script.clone())]);
    for _ in 0..3 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(1), 0);
    run.frame(Input {
        pressed: pad::A,
        ..Input::default()
    });
    assert_eq!(run.global(1), 0);
    run.frame(Input::default());
    assert_eq!(run.global(1), 1);

    // Six glyphs wait the shortest, 0x1A400: 140 frames at the default speed, then as
    // long as the voice plays.
    let mut run = Run::new(vec![(6, script)]);
    run.frame(Input::default());
    run.vm.set_play_mode(crate::play_mode::AUTO);
    for _ in 0..139 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(1), 0);
    run.frame(Input {
        voices: 1,
        ..Input::default()
    });
    assert_eq!(run.global(1), 0, "the wait is out, the voice is not");
    run.frame(Input::default());
    assert_eq!(run.global(1), 0);
    run.frame(Input::default());
    assert_eq!(run.global(1), 1);
}

#[test]
fn the_text_layouts_formats_and_line_break_glyphs_are_kept() {
    let mut a = Asm::default();
    a.label();
    // SetMesModeFormat(2, label 1), SetNGmoji(string 0, string 1), Halt.
    a.ins(0x01, 0x0E, &[&e(2), &w(1)])
        .ins(0x01, 0x0F, &[&w(0), &w(1)])
        .ins(0x00, 0x06, &[]);
    a.label();
    for k in 0..24u16 {
        a.code.extend_from_slice(&(k * 3).to_le_bytes());
    }
    // A glyph, a control pair that is left out, then a second glyph.
    let first = [0x80, 0x96, 0x03, 0x00, 0x81, 0x01, 0xFF];
    let second = [0x80, 0xC4, 0xFF];
    let mut run = Run::new(vec![(6, a.script(&[&first, &second]))]);
    run.frame(Input::default());
    let format = run.vm.mes_format(2).unwrap();
    assert_eq!((format[0], format[23]), (0, 69));
    assert_eq!(run.vm.mes_format(3), None);
    assert_eq!(run.vm.ng_moji(), (&[0x96, 0x101][..], &[0xC4][..]));
}

#[test]
fn a_forwarding_line_waits_its_own_time_then_goes_on() {
    let mut a = Asm::default();
    a.label();
    // Mes on page 0, MesMain, $W[1] = 1, Halt.
    a.ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]]);
    a.set_global(1, 1).ins(0x00, 0x06, &[]);
    // Code 0x19 with a wait of 0x900: one Showing frame, then three wait frames at the
    // default auto speed, yielding the frame on end.
    let line = [MAYURI, &[0x19, 0x09, 0x00, 0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&line]))]);
    for _ in 0..4 {
        run.frame(Input::default());
    }
    assert_eq!(run.global(1), 0);
    run.frame(Input::default());
    assert_eq!(run.global(1), 1);
}

#[test]
fn lines_enter_the_backlog_when_their_page_is_committed() {
    let mut a = Asm::default();
    a.label();
    // Format 0 keeps its lines (flag bit 1), page 0 uses it. Line 0 ends with 0x03 and
    // stays in the page; line 1 ends with 0x08, which commits both; then SetRevMes adds
    // a third at once.
    a.ins(0x01, 0x0E, &[&e(0), &w(1)])
        .ins(0x01, 0x0C, &[&[1], &e(7), &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(1)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x01, 0x25, &[&[0], &w(2)])
        .ins(0x00, 0x06, &[]);
    a.label();
    a.code.extend_from_slice(&[2, 0]);
    a.code.extend_from_slice(&[0; 46]);
    let first = [MAYURI, &[0x03, 0xFF]].concat();
    let second = [OKARIN, &[0x08, 0xFF]].concat();
    let third = [MAYURI, &[0xFF]].concat();
    let mut run = Run::new(vec![(6, a.script(&[&first, &second, &third]))]);
    let advance = Input {
        advance: true,
        ..Input::default()
    };
    let backlog = |events: Vec<String>| -> Vec<String> {
        events
            .into_iter()
            .filter(|e| e.starts_with("backlog"))
            .collect()
    };
    assert!(backlog(run.frame(Input::default())).is_empty());
    assert!(
        backlog(run.frame(advance)).is_empty(),
        "the page keeps line 0"
    );
    assert!(backlog(run.frame(Input::default())).is_empty());
    assert_eq!(
        backlog(run.frame(advance)),
        ["backlog Mayuri Some(7)", "backlog Okarin None"]
    );
    assert_eq!(
        backlog(run.frame(Input::default())),
        ["backlog Mayuri None"]
    );
}

#[test]
fn reload_scripts_keeps_pending_strings_valid_and_stays_atomic_on_error() {
    let mut a = Asm::default();
    a.label();
    // Load script 7 into buffer 1 (`ScriptLoad`, 00:04) so two buffers are active, then show
    // string 1 of buffer 0 and wait in `MesMain`.
    a.ins(0x00, 0x04, &[&e(1), &e(7)])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(1)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x00, 0x06, &[]);
    let mut b = Asm::default();
    b.label();
    b.ins(0x00, 0x06, &[]);

    let pad_short = [0x80, 0x41, 0xFF];
    let pad_long = [0x80, 0x41, 0x80, 0x42, 0x80, 0x43, 0x80, 0x44, 0xFF];
    let s1_en = [MAYURI, &[0xFF]].concat();
    let s1_fr = [OKARIN, &[0xFF]].concat();

    let script0_en = a.script(&[&pad_short, &s1_en]);
    let script0_fr = a.script(&[&pad_long, &s1_fr]);
    let script1 = b.script(&[]);

    let mut run = Run::new(vec![(6, script0_en), (7, script1.clone())]);
    // Two frames for `ScriptLoad` plus one to reach `MesMain` waiting on string 1.
    run.frame(Input::default());
    run.frame(Input::default());

    // A failed reload (script 7 missing after script 6 already read) leaves buffer 0 untouched.
    let mut broken = Source(vec![(6, script0_fr.clone())]);
    assert!(run.vm.reload_scripts(&mut broken).is_err());
    assert_eq!(
        crate::Text::new(run.vm.string(0, 1).unwrap()).as_bytes(),
        s1_en
    );

    // Reloading with longer string 0 shifts string 1's byte offset; committing the waiting
    // line must resolve string 1 in the reloaded script, not the stale byte offset.
    let mut fr = Source(vec![(6, script0_fr), (7, script1)]);
    run.vm.reload_scripts(&mut fr).unwrap();
    let events = run.frame(Input {
        advance: true,
        ..Input::default()
    });
    let backlog: Vec<_> = events
        .into_iter()
        .filter(|e| e.starts_with("backlog"))
        .collect();
    assert_eq!(backlog, ["backlog Okarin None"]);
}

#[test]
fn one_press_ends_one_line_at_a_time_and_skip_advances_one_per_frame() {
    let mut a = Asm::default();
    a.label();
    // Back-to-back Mes + MesMain with no Wait between them, as SG0_00_01 has.
    a.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    a.ins(0x00, 0x12, &[&e(1842)])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(1)])
        .ins(0x01, 0x0D, &[&[0]]);
    a.set_global(1, 1).ins(0x00, 0x06, &[]);
    let first = [MAYURI, &[0x03, 0xFF]].concat();
    let second = [OKARIN, &[0x03, 0xFF]].concat();
    let script = a.script(&[&first, &second]);

    // One click ends line 1 and leaves line 2 waiting until a second press (pad::A).
    let mut run = Run::new(vec![(6, script.clone())]);
    assert_eq!(run.frame(Input::default()), ["line : Mayuri"]);
    assert_eq!(
        run.frame(Input {
            mouse_pressed: 1,
            ..Input::default()
        }),
        ["backlog Mayuri None"]
    );
    assert_eq!(run.frame(Input::default()), ["line : Okarin"]);
    assert!(run.frame(Input::default()).is_empty());
    assert_eq!(run.global(1), 0);
    assert_eq!(
        run.frame(Input {
            pressed: pad::A,
            ..Input::default()
        }),
        ["backlog Okarin None"]
    );
    assert_eq!(run.global(1), 0);
    run.frame(Input::default());
    assert_eq!(run.global(1), 1);

    // Fast-forward (Ctrl held, action 0x32) advances cleanly at one line per frame.
    let mut run = Run::new(vec![(6, script)]);
    let skip = Input {
        keys_held: 1 << 0x32,
        ..Input::default()
    };
    assert_eq!(run.frame(skip), ["line : Mayuri", "backlog Mayuri None"]);
    assert_eq!(run.global(1), 0);
    assert_eq!(run.frame(skip), ["line : Okarin", "backlog Okarin None"]);
    assert_eq!(run.global(1), 0);
    run.frame(skip);
    assert_eq!(run.global(1), 1);

    // A click that ends KeyWait(1) does not also skip a brand-new line on the same frame.
    let mut b = Asm::default();
    b.label();
    b.set_global(vars::SW_GAMESTATE as i32, 1)
        .set_global(vars::SW_GLOBALSYSMES as i32, 0xFF);
    b.ins(0x00, 0x12, &[&e(1842)])
        .ins(0x00, 0x4C, &[&[0], &e(10)])
        .ins(0x00, 0x4C, &[&[1]])
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]]);
    b.set_global(1, 1).ins(0x00, 0x06, &[]);
    let mut run = Run::new(vec![(6, b.script(&[&first]))]);
    assert!(run.frame(Input::default()).is_empty());
    assert_eq!(
        run.frame(Input {
            mouse_pressed: 1,
            ..Input::default()
        }),
        ["line : Mayuri"]
    );
    run.frame(Input::default());
    assert_eq!(
        run.global(1),
        0,
        "the new line stays waiting for its own press"
    );
}

#[test]
fn a_loading_movie_does_not_cut_off_the_startup_intro_loop() {
    let mut a = Asm::default();
    // Seed stale counts from an earlier finished movie, then mirror `_Startup_win.scx` 0xcfa:
    //   PlayMovie(1, 0, 32, 1)
    //   label 1: Wait(1); MovieMain(3); If($W[6345] <= $W[6343] + 6, label 2);
    //            FlagOnJump(1, SF_MOVIEPLAY, label 1)
    //   label 2: $W[1] = 1; Halt
    a.label();
    a.set_global(vars::SW_MOVIEFRAME as i32, 120)
        .set_global(vars::SW_MOVIETOTALFRAME as i32, 120)
        .ins(0x01, 0x22, &[&[1], &[0], &e(32), &e(1)]);
    let loop_label = a.label();
    let fade_label = loop_label + 1;
    let near_end = expr(&[
        op(0x28, 9),
        imm(vars::SW_MOVIETOTALFRAME as i32),
        op(0x0E, 4),
        op(0x28, 9),
        imm(vars::SW_MOVIEFRAME as i32),
        op(0x03, 6),
        imm(6),
    ]);
    a.ins(0x00, 0x05, &[&e(1)])
        .ins(0x01, 0x23, &[&[3]])
        .ins(0x00, 0x0A, &[&[1], &near_end, &w(fade_label)])
        .ins(
            0x00,
            0x10,
            &[&[1], &e(vars::SF_MOVIEPLAY as i32), &w(loop_label)],
        );
    assert_eq!(a.label(), fade_label);
    a.set_global(1, 1).ins(0x00, 0x06, &[]);

    let mut run = Run::new(vec![(6, a.script(&[]))]);
    // PlayMovie clears any stale frame/total immediately to 0 and i32::MAX (Game.exe 0x42F0A0/0x42EBB0).
    run.frame(Input::default());
    assert_eq!(run.global(vars::SW_MOVIEFRAME), 0);
    assert_eq!(run.global(vars::SW_MOVIETOTALFRAME), i32::MAX);
    assert_eq!(run.vm.flag(vars::SF_MOVIE_DRAWWAIT), Some(true));

    // Many loading frames with no decoded frame yet must never trip `total <= frame + 6`.
    for _ in 0..10 {
        run.frame(Input::default());
        assert_eq!(run.vm.flag(vars::SF_MOVIE_DRAWWAIT), Some(true));
        assert_eq!(run.vm.flag(vars::SF_MOVIEPLAY), Some(true));
        assert_eq!(run.global(vars::SW_MOVIEFRAME), 0);
        assert_eq!(run.global(vars::SW_MOVIETOTALFRAME), i32::MAX);
        assert_eq!(run.global(1), 0, "intro cut off while still loading");
    }

    // First decoded frame clears DRAWWAIT and fills the real total; still before fade window.
    let at = |frame| Input {
        movie: Some(MoviePosition { frame, frames: 300 }),
        ..Input::default()
    };
    run.frame(at(0));
    assert_eq!(run.vm.flag(vars::SF_MOVIE_DRAWWAIT), Some(false));
    assert_eq!(run.global(vars::SW_MOVIETOTALFRAME), 300);
    assert_eq!(run.global(1), 0);

    // One frame before the 6-frame fade window: still in the loop.
    run.frame(at(293));
    run.frame(at(293));
    assert_eq!(run.global(1), 0);

    // Reaching `frames - 6` (294 + 6 >= 300) jumps to the fade-out label.
    run.frame(at(294));
    run.frame(at(294));
    assert_eq!(run.global(1), 1);
}
