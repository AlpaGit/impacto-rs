//! The phone's data on small scripts.

use super::*;
use crate::phone::{Member, MessageKind, Reply};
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
