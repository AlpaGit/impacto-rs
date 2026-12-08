//! The save system on small scripts: what a save keeps, what loading restores, and what the
//! host stores.

use super::*;
use crate::save::{SaveError, SaveKind, SaveTime, SlotStatus, StorageRequest, StorageStatus};

const TIME: SaveTime = SaveTime {
    year: 2026,
    month: 12,
    day: 7,
    hour: 21,
    minute: 30,
    second: 5,
};

/// `CreateThread(5, 0, label)`, then `$W[3304] = $T[7]`: a scene thread the saves follow.
fn start_scene(a: &mut Asm, label: u16) {
    a.ins(0x00, 0x01, &[&e(5), &e(0), &w(label)]);
    a.code.push(0xFE);
    a.code.extend_from_slice(&expr(&[
        op(0x28, 9),
        imm(vars::SW_MAINTHREAD as i32),
        op(0x14, 1),
        op(0x2D, 9),
        imm(7),
    ]));
}

fn set_flag(a: &mut Asm, flag: i32) -> &mut Asm {
    a.ins(0x00, 0x12, &[&e(flag)])
}

const HALT: (u8, u8) = (0x00, 0x06);

#[test]
fn a_quick_save_resumes_in_another_vm_at_its_save_point() {
    // The game: a scene thread sets its memory, calls a routine that names save point 1,
    // takes it (AutoSave 5) and quick saves (AutoSave 3), then changes memory again.
    let mut a = Asm::default();
    a.label();
    start_scene(&mut a, 1);
    a.ins(HALT.0, HALT.1, &[]);
    a.label();
    a.ins(0x00, 0x05, &[&e(1)]);
    a.set_global(4300, 3)
        .set_global(1000, 11)
        .set_global(4400, 22);
    set_flag(&mut a, 450);
    a.ins(0x00, 0x0B, &[&w(2), &w(0)]);
    a.return_here();
    a.ins(HALT.0, HALT.1, &[]);
    a.label();
    a.ins(0x01, 0x09, &[&[0], &w(1)]) // MesSetID(0, save point 1)
        .ins(0x10, 0x22, &[&[5]])
        .ins(0x10, 0x22, &[&[3]]);
    a.set_global(1000, 99).ins(HALT.0, HALT.1, &[]);
    a.return_here();
    a.set_global(50, 7).ins(HALT.0, HALT.1, &[]);
    let mut game = Run::new(vec![(6, a.script(&[]))]);
    game.vm.set_local_time(TIME);
    game.frame(Input::default());
    let events = game.frame(Input::default());
    assert_eq!(events, ["SlotWritten { kind: Quick, slot: 0, icon: true }"]);
    let info = game.vm.slot(SaveKind::Quick, 0).unwrap();
    assert_eq!(
        (info.status, info.time, info.chapter, info.origin),
        (SlotStatus::Saved, TIME, 3, 0)
    );
    let dirty = game.vm.take_dirty();
    assert_eq!((dirty.quick, dirty.normal), (1, 0));
    let blob = game.vm.slot_bytes(SaveKind::Quick, 0).unwrap().to_vec();
    assert!(
        blob.len() < 300,
        "an entry of a few words takes {} bytes",
        blob.len()
    );

    // Another VM: a placeholder scene thread, the slot loaded (LoadData 0) and the thread
    // put back at its save point (LoadData 1), as the start script does.
    let mut b = Asm::default();
    b.label();
    start_scene(&mut b, 1);
    b.ins(0x10, 0x24, &[&[0], &e(2), &e(0)])
        .ins(0x10, 0x24, &[&[1]])
        .ins(HALT.0, HALT.1, &[]);
    b.label();
    b.ins(0x00, 0x05, &[&e(1)]).ins(0x00, 0x07, &[&w(1)]);
    b.return_here();
    b.return_here();
    b.set_global(50, 7).ins(HALT.0, HALT.1, &[]);
    let mut load = Run::new(vec![(6, b.script(&[]))]);
    load.vm.load_slot_bytes(SaveKind::Quick, 0, &blob).unwrap();
    load.frame(Input::default());
    load.frame(Input::default());
    assert_eq!(
        [1000, 4400, 4300, 50].map(|i| load.global(i)),
        [11, 22, 3, 7]
    );
    assert_eq!(load.vm.flag(450), Some(true));
}

#[test]
fn quick_saves_take_empty_slots_then_the_oldest_unlocked_one() {
    let mut run = Run::new(vec![(6, {
        let mut a = Asm::default();
        a.label();
        a.ins(HALT.0, HALT.1, &[]);
        a.script(&[])
    })]);
    let saves = &mut run.vm.saves;
    for i in 0..SLOTS_USED {
        assert_eq!(saves.write_quick(0), Some(i));
    }
    // The most recent first.
    assert_eq!(run.vm.quick_order()[..3], [47, 46, 45]);
    run.vm.set_slot_locked(SaveKind::Quick, 0, true);
    assert_eq!(run.vm.saves.write_quick(0), Some(1));
    assert_eq!(run.vm.quick_order()[..2], [1, 47]);
    assert!(run.vm.slot(SaveKind::Quick, 0).unwrap().locked);
    for i in 1..SLOTS_USED {
        run.vm.set_slot_locked(SaveKind::Quick, i, true);
    }
    assert!(run.vm.quick_saves_locked());
    assert_eq!(run.vm.saves.write_quick(0), None);
}

const SLOTS_USED: usize = crate::save::SLOTS;

#[test]
fn system_data_round_trips_byte_for_byte() {
    // Unlocks of every kind, a line read, then Save(0).
    let mut a = Asm::default();
    a.label();
    set_flag(&mut a, 900);
    a.set_global(1700, 5)
        .ins(0x10, 0x29, &[&e(7)]) // SetEVflag(7)
        .ins(0x00, 0x2C, &[&e(3)]) // BGMflag(3)
        .ins(0x10, 0x27, &[&[0], &e(12)]) // SetDic(0, 12)
        .ins(0x01, 0x0C, &[&[0], &e(0), &w(0)])
        .ins(0x01, 0x0D, &[&[0]])
        .ins(0x00, 0x2A, &[&[0]])
        .ins(HALT.0, HALT.1, &[]);
    let line = [MAYURI, &[0xFF]].concat();
    let mut game = Run::new(vec![(6, a.script(&[&line]))]);
    game.frame(Input::default());
    game.frame(Input {
        advance: true,
        ..Input::default()
    });
    game.frame(Input::default());
    let image = game.vm.system_bytes().to_vec();
    assert!(game.vm.take_dirty().system);

    // Read back (Save 4) and saved again (Save 0): the same bytes.
    let mut b = Asm::default();
    b.label();
    b.ins(0x00, 0x2A, &[&[4]])
        .ins(0x00, 0x2A, &[&[0]])
        .ins(HALT.0, HALT.1, &[]);
    let mut load = Run::new(vec![(6, b.script(&[]))]);
    load.vm.load_system_bytes(&image);
    load.frame(Input::default());
    let vm = &load.vm;
    assert_eq!(load.global(vars::SW_SAVEERRORCODE), 0);
    assert_eq!((vm.flag(900), load.global(1700)), (Some(true), 5));
    assert!(vm.cg_seen(7) && !vm.cg_seen(6));
    assert!(vm.track_heard(3) && vm.tip_state(12, 0));
    assert_eq!(vm.new_tips(), [12]);
    assert!(vm.line_read(START, 0));
    assert_eq!(vm.system_bytes(), image);
}

#[test]
fn damaged_slot_bytes_leave_the_slot_broken() {
    let mut run = Run::new(vec![(6, {
        let mut a = Asm::default();
        a.label();
        a.ins(HALT.0, HALT.1, &[]);
        a.script(&[])
    })]);
    run.vm.saves.write_quick(0);
    let mut blob = run.vm.slot_bytes(SaveKind::Quick, 0).unwrap().to_vec();
    blob[10] ^= 0x40;
    let refused = run.vm.load_slot_bytes(SaveKind::Normal, 4, &blob);
    assert!(matches!(refused, Err(SaveError::Checksum)));
    assert_eq!(
        run.vm.slot(SaveKind::Normal, 4).unwrap().status,
        SlotStatus::Broken
    );
}

#[test]
fn storage_requests_wait_for_the_host_once_it_takes_them() {
    // Save(80), Save(81), then $W[10] = 1.
    let mut a = Asm::default();
    a.label();
    a.ins(0x00, 0x2A, &[&[80]]).ins(0x00, 0x2A, &[&[81]]);
    a.set_global(10, 1).ins(HALT.0, HALT.1, &[]);
    let script = a.script(&[]);

    // In memory: no save data, at once.
    let mut memory = Run::new(vec![(6, script.clone())]);
    memory.frame(Input::default());
    assert_eq!((memory.global(10), memory.global(3333)), (1, 2));

    let mut host = Run::new(vec![(6, script)]);
    host.vm.set_host_storage(true);
    let request = format!("{:?}", VmEvent::Storage(StorageRequest::Probe));
    assert_eq!(host.frame(Input::default()), [request]);
    host.frame(Input::default());
    assert_eq!((host.global(10), host.global(3333)), (0, 1));
    host.vm.storage_done(StorageStatus::OK);
    host.frame(Input::default());
    assert_eq!((host.global(10), host.global(3333)), (1, 0));
}
