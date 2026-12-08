//! The phone's data on small scripts.

use super::*;
use crate::phone::{Member, MessageKind, Reply, Typing};
use crate::save::SaveKind;

fn phone(a: &mut Asm, kind: u8, operands: &[&[u8]]) {
    a.ins(0x10, 0x37, &[&[kind]]);
    for o in operands {
        a.code.extend_from_slice(o);
    }
}

#[test]
fn tables_and_a_conversation_are_read_from_the_script() {
    let mut a = Asm::default();
    a.label();
    phone(
        &mut a,
        0,
        &[&w(1), &w(2), &w(3), &w(4), &w(5), &w(6), &w(7)],
    );
    phone(&mut a, 50, &[&w(8)]);
    phone(&mut a, 10, &[&w(9)]);
    a.ins(0x00, 0x06, &[]);
    let data: [&[u8]; 8] = [
        &[5, 0],
        // Title 113, then a contact: icon 1, strings 114 and 115, flags 2700 and 2730.
        &[113, 0, 1, 114, 0, 115, 0, 0x8C, 0x0A, 0xAA, 0x0A, 0xFF],
        &[62, 0, 0x22, 1, 30, 0, 0, 0, 0xFF, 0xFF],
        &[1, 0, 2, 0, 3, 0, 0xFF, 0xFF],
        &[0, 136, 0, 0xFF],
        &[0x48, 6, 8, 0, 192, 0, 168, 0, 0xFF, 0xFF],
        &[152, 0],
        &[160, 0],
    ];
    for bytes in data {
        a.label();
        a.code.extend_from_slice(bytes);
    }
    // The conversation: Phone(12, 3, 0), two replies to labels 20 and 21, Phone(14).
    a.label();
    phone(&mut a, 12, &[&e(3), &e(0)]);
    phone(&mut a, 13, &[&e(1), &w(20)]);
    phone(&mut a, 13, &[&e(2), &w(21)]);
    phone(&mut a, 14, &[]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    let t = &run.vm.phone().tables;
    assert_eq!((t.word, t.contacts_title, t.text_base), (5, 113, 152));
    let c = t.contacts[0];
    assert_eq!((c.icon, c.name, c.flag_a, c.flag_b), (1, 114, 2700, 2730));
    assert_eq!(t.folders, [[62, 290, 30, 0]]);
    assert_eq!((t.table5.len(), &t.table6[..]), (1, &[(0, 136)][..]));
    assert_eq!((t.stamps[0].x, t.stamps[0].h), (1608, 168));
    assert_eq!(run.global(6655), 8);
    assert_eq!(run.global(6656), 1);
    let talk = run.vm.phone().state.conversation.unwrap();
    assert_eq!((talk.label, talk.sender, talk.reply_count), (9, 3, 2));
    assert_eq!(
        talk.replies[..2],
        [Reply { text: 1, label: 20 }, Reply { text: 2, label: 21 }]
    );
}

#[test]
fn rine_messages_keep_their_readers_and_survive_a_save() {
    let mut a = Asm::default();
    a.label();
    a.set_global(4300, 1);
    phone(&mut a, 42, &[&e(1)]); // the player is member 1
    phone(&mut a, 43, &[&e(2)]);
    phone(&mut a, 44, &[&e(3)]);
    phone(&mut a, 46, &[&e(2), &e(0), &e(5)]); // member 2 writes text 5
    phone(&mut a, 46, &[&e(1), &e(1), &e(0)]); // the player sends stamp 0
    phone(&mut a, 41, &[]); // the exchange ends
    phone(&mut a, 46, &[&e(3), &e(0), &e(6)]); // a new one opens with a gap
    a.ins(0x10, 0x22, &[&[5]]) // AutoSave(5): a save point
        .ins(0x10, 0x22, &[&[3]]) // AutoSave(3): quick save
        .ins(0x00, 0x06, &[]);
    let mut game = Run::new(vec![(6, a.script(&[]))]);
    game.frame(Input::default());
    let state = &game.vm.phone().state;
    let kinds: Vec<_> = state.messages.iter().map(|m| (m.kind, m.mine)).collect();
    use MessageKind::*;
    assert_eq!(
        kinds,
        [(Text, false), (Stamp, true), (Gap, false), (Text, false)]
    );
    let first = &state.messages[0];
    let readers = &first.members[..usize::from(first.member_count)];
    assert_eq!(
        readers,
        [
            Member {
                id: 0xFFFF,
                active: true
            },
            Member {
                id: 3,
                active: false
            }
        ]
    );
    let blob = game.vm.slot_bytes(SaveKind::Quick, 0).unwrap().to_vec();

    let mut b = Asm::default();
    b.label();
    b.ins(0x10, 0x24, &[&[0], &e(2), &e(0)]) // LoadData(0, quick, 0)
        .ins(0x00, 0x06, &[]);
    let mut load = Run::new(vec![(6, b.script(&[]))]);
    load.vm.load_slot_bytes(SaveKind::Quick, 0, &blob).unwrap();
    load.frame(Input::default());
    assert_eq!(load.vm.phone().state, game.vm.phone().state);
}

/// A conversation at label 1: Phone(12, 1, 0) offers two text replies, the first leading
/// to label 2: a message, SetFlag(2000), then Phone(12, 1, 1) offers a stamp leading to
/// label 3: a message, Phone(11).
fn conversation(a: &mut Asm) {
    a.label();
    phone(a, 12, &[&e(1), &e(0)]);
    phone(a, 13, &[&e(1), &w(2)]);
    phone(a, 13, &[&e(2), &w(3)]);
    phone(a, 14, &[]);
    a.label();
    phone(a, 15, &[&e(3), &e(0), &e(4)]);
    a.ins(0x00, 0x12, &[&e(2000)]);
    phone(a, 12, &[&e(1), &e(1)]);
    phone(a, 13, &[&e(7), &w(3)]);
    phone(a, 14, &[]);
    a.label();
    phone(a, 15, &[&e(3), &e(0), &e(5)]);
    phone(a, 11, &[]);
}

fn contents(run: &Run) -> Vec<(i32, MessageKind, i32)> {
    let m = &run.vm.phone().state.messages;
    m.iter().map(|m| (m.sender, m.kind, m.content)).collect()
}

#[test]
fn a_picked_reply_plays_its_records_one_accept_at_a_time() {
    let mut a = Asm::default();
    a.label();
    phone(&mut a, 42, &[&e(1)]);
    phone(&mut a, 10, &[&w(1)]);
    a.ins(0x00, 0x06, &[]);
    conversation(&mut a);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.global(6656), 1);
    assert_eq!(run.vm.phone().state.typing, Typing::Text(1));
    run.vm.phone_select_reply(1).unwrap();
    assert_eq!(run.vm.phone().state.typing, Typing::Text(2));
    assert!(run.vm.phone_pick_reply(2).is_err());

    run.vm.phone_pick_reply(0).unwrap();
    assert_eq!((run.global(6656), run.vm.flag(1205)), (3, Some(true)));
    assert_eq!(run.vm.phone().state.typing, Typing::Empty);
    run.vm.phone_conversation_step(false).unwrap();
    run.vm.phone_conversation_step(true).unwrap();
    run.vm.phone_conversation_step(true).unwrap();
    assert_eq!(run.vm.flag(2000), Some(true));
    run.vm.phone_conversation_step(true).unwrap();
    assert_eq!((run.global(6656), run.vm.flag(1205)), (2, Some(false)));
    assert_eq!(run.vm.phone().state.typing, Typing::Stamps);

    run.vm.phone_pick_reply(0).unwrap();
    run.vm.phone_conversation_step(true).unwrap();
    run.vm.phone_conversation_step(true).unwrap();
    use MessageKind::*;
    assert_eq!(
        contents(&run),
        [(1, Text, 1), (3, Text, 4), (1, Stamp, 7), (3, Text, 5)]
    );
    assert_eq!(run.vm.phone().state.conversation, None);
    assert_eq!((run.global(6602), run.global(6656)), (1, 0));
}

#[test]
fn a_conversation_without_replies_breaks_off_with_a_message() {
    let mut a = Asm::default();
    a.label();
    phone(&mut a, 42, &[&e(1)]);
    phone(&mut a, 10, &[&w(1)]);
    a.ins(0x00, 0x06, &[]);
    a.label();
    phone(&mut a, 15, &[&e(3), &e(0), &e(4)]);
    let mut run = Run::new(vec![(6, a.script(&[]))]);
    run.frame(Input::default());
    assert_eq!(run.global(6656), 99);
    run.vm.phone_conversation_step(false).unwrap();
    assert_eq!(run.global(6656), 100);
    assert_eq!(contents(&run), [(1, MessageKind::Text, 0)]);
    run.vm.phone_conversation_step(false).unwrap();
    assert_eq!(run.global(6656), 100);
    run.vm.phone_conversation_step(true).unwrap();
    assert_eq!(run.global(6656), 0);
    assert_eq!(run.vm.phone().state.conversation, None);
}

#[test]
fn a_load_reads_the_replies_again_and_keeps_the_messages() {
    let mut a = Asm::default();
    a.label();
    a.set_global(4300, 1);
    phone(&mut a, 10, &[&w(1)]);
    a.ins(0x00, 0x05, &[&e(1)]) // Wait(1): the player replies
        .ins(0x10, 0x22, &[&[5]]) // AutoSave(5): a save point
        .ins(0x10, 0x22, &[&[3]]) // AutoSave(3): quick save
        .ins(0x00, 0x06, &[]);
    conversation(&mut a);
    let mut game = Run::new(vec![(6, a.script(&[]))]);
    game.frame(Input::default());
    game.vm.phone_pick_reply(0).unwrap();
    game.vm.phone_conversation_step(true).unwrap();
    game.frame(Input::default());
    let blob = game.vm.slot_bytes(SaveKind::Quick, 0).unwrap().to_vec();

    let mut b = Asm::default();
    b.label();
    b.ins(0x10, 0x24, &[&[0], &e(2), &e(0)]) // LoadData(0, quick, 0)
        .ins(0x00, 0x06, &[]);
    // The same labels, at other addresses: the save keeps the label.
    conversation(&mut b);
    let mut load = Run::new(vec![(6, b.script(&[]))]);
    load.vm.load_slot_bytes(SaveKind::Quick, 0, &blob).unwrap();
    load.frame(Input::default());
    assert_eq!(contents(&load), contents(&game));
    assert_eq!((load.global(6656), load.vm.flag(2614)), (1, Some(true)));
    let talk = load.vm.phone().state.conversation.unwrap();
    assert_eq!((talk.label, talk.reply_count), (1, 2));
}

/// Measures every message 10 pixels past the screen.
#[derive(Default)]
struct Layout {
    calls: Vec<(u8, usize)>,
}

impl crate::NativeHost for Layout {
    fn native(&mut self, _: &mut Vm, _: &crate::NativeCall<'_>) -> crate::Native {
        crate::Native::Done
    }

    fn phone_layout(&mut self, vm: &mut Vm, call: &crate::NativeCall<'_>) {
        self.calls.push((call.kind, call.args.len()));
        let n = vm.phone().state.messages.len() as i32;
        vm.put_global(6653, 10 * n);
    }
}

#[test]
fn the_host_measures_inside_the_phone_instruction() {
    let mut a = Asm::default();
    a.label();
    phone(&mut a, 1, &[]);
    phone(&mut a, 46, &[&e(2), &e(0), &e(5)]);
    // $W[1] = $W[6653], as macrosys2.scx scrolls right after.
    a.code.push(0xFE);
    a.code.extend_from_slice(&expr(&[
        op(0x28, 9),
        imm(1),
        op(0x14, 1),
        op(0x28, 9),
        imm(6653),
    ]));
    phone(&mut a, 48, &[&e(9)]);
    phone(&mut a, 40, &[]);
    a.ins(0x00, 0x06, &[]);
    let mut source = Source(vec![(6, a.script(&[]))]);
    let mut vm = Vm::new(&mut source, START, 1).unwrap();
    let mut layout = Layout::default();
    vm.frame_with(&Input::default(), &mut source, &mut |_| {}, &mut layout)
        .unwrap();
    assert_eq!(vm.global(1), Some(10));
    assert_eq!(vm.global(6653), Some(0));
    assert_eq!(vm.global(6606), Some(0xFFFF));
    assert_eq!(vm.global(6605), Some(0x100));
    assert_eq!(layout.calls, [(1, 0), (46, 3), (48, 1), (40, 0)]);
    assert_eq!(vm.phone().state.typing, Typing::Text(9));
}

#[test]
fn a_waiting_line_lets_the_phone_open_when_the_host_runs_its_screens() {
    let mut a = Asm::default();
    a.label();
    // Mes on page 0, then MesMain.
    a.ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x00, 0x06, &[]);
    let line = [MAYURI, &[0xFF]].concat();
    let script = a.script(&[&line]);
    let mut source = Source(vec![(6, script.clone())]);
    let mut vm = Vm::new(&mut source, START, 1).unwrap();
    let mut host = Layout::default();
    let mut frame = |vm: &mut Vm, advance: bool| {
        let input = Input {
            advance,
            ..Input::default()
        };
        vm.frame_with(&input, &mut source, &mut |_| {}, &mut host)
            .unwrap();
        vm.flag(vars::SF_PHONEKEY)
    };
    assert_eq!(frame(&mut vm, false), Some(true));
    assert_eq!(frame(&mut vm, true), Some(false));

    let mut run = Run::new(vec![(6, script)]);
    run.frame(Input::default());
    assert_eq!(run.vm.flag(vars::SF_PHONEKEY), Some(false));
}
