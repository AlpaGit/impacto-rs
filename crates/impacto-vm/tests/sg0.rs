//! Tests on the real game: set `SG0_USRDIR` to the `USRDIR` folder of STEINS;GATE 0 (Steam).
//! Without it they print why and pass, since the game cannot ship with the sources.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;

use impacto_io::{FileId, MpkArchive};
use impacto_vm::analysis::{self, BlockKind};
use impacto_vm::save::{SaveKind, SlotStatus};
use impacto_vm::text::Token;
use impacto_vm::vars::{self, TITLE_MAIN, TITLE_PRESS_TO_START};
use impacto_vm::{
    Input, MoviePosition, START_SCRIPT, Script, ScriptId, ScriptSource, Vm, VmEvent, charset, pad,
};

struct Archive(MpkArchive<BufReader<File>>);

impl ScriptSource for Archive {
    type Error = io::Error;

    fn read(&mut self, id: ScriptId, buf: &mut Vec<u8>) -> io::Result<()> {
        let index = self
            .0
            .find_by_id(FileId(id.0))
            .ok_or(io::ErrorKind::NotFound)?;
        self.0
            .open_entry(index)
            .map_err(io::Error::other)?
            .read_to_end(buf)?;
        Ok(())
    }
}

fn open() -> Option<Archive> {
    let Some(dir) = std::env::var_os("SG0_USRDIR").map(PathBuf::from) else {
        eprintln!("SG0_USRDIR is not set: skipped");
        return None;
    };
    let file = File::open(dir.join("script.mpk")).expect("script.mpk in SG0_USRDIR");
    Some(Archive(
        MpkArchive::open(BufReader::new(file)).expect("a valid script.mpk"),
    ))
}

fn scripts(archive: &mut Archive) -> Vec<(String, Script)> {
    let entries: Vec<(u32, String)> = archive
        .0
        .entries()
        .iter()
        .map(|e| (e.id.0, e.name.clone()))
        .collect();
    entries
        .into_iter()
        .map(|(id, name)| {
            let mut bytes = Vec::new();
            archive.read(ScriptId(id), &mut bytes).unwrap();
            (name, Script::new(bytes).unwrap())
        })
        .collect()
}

#[test]
fn every_label_of_every_script_decodes() {
    let Some(mut archive) = open() else { return };
    // Only these scripts hold tables that no instruction names (reached through other
    // tables or computed labels); anywhere else, an undecodable block is a decoding bug.
    let with_tables = [
        "_phone.scx",
        "_rndrine.scx",
        "macrosys.scx",
        "macrosys2.scx",
    ];
    let mut wrong = Vec::new();
    let mut code = 0;
    for (name, script) in scripts(&mut archive) {
        for block in analysis::blocks(&script) {
            match block.kind {
                BlockKind::Code => code += 1,
                BlockKind::Data => {}
                BlockKind::ProbablyData(_) if with_tables.contains(&name.as_str()) => {}
                other => wrong.push(format!("{name} label {:?}: {other:?}", block.labels)),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(code > 4000, "only {code} code blocks");
}

#[test]
fn every_glyph_of_every_string_has_a_character() {
    let Some(mut archive) = open() else { return };
    for (name, script) in scripts(&mut archive) {
        for n in 0..u16::try_from(script.string_count()).unwrap() {
            let at = script.string(n).unwrap() as usize;
            for token in impacto_vm::Text::new(&script.bytes()[at..]).tokens() {
                if let Token::Glyph(g) = token.unwrap() {
                    let glyph = charset::glyph(g).map(|c| c.to_string());
                    assert!(
                        glyph.as_deref().is_some_and(|c| c != "\u{FFFD}"),
                        "{name} string {n}: glyph {g:#x} has no character"
                    );
                }
            }
        }
    }
}

#[test]
fn boots_through_the_title_into_the_prologue() {
    let Some(mut archive) = open() else { return };
    let mut vm = Vm::new(&mut archive, START_SCRIPT, 1).unwrap();
    let mut input = Input::default();
    let mut speakers: Vec<String> = Vec::new();
    let mut lines = Vec::new();
    let mut slots = Vec::new();
    let mut title_modes = Vec::new();
    while speakers.len() < 20 {
        assert!(vm.frame_count() < 10_000, "no prologue after 10 000 frames");
        let mut next = Input::default();
        vm.frame(&input, &mut archive, &mut |event| match event {
            VmEvent::Line(line) => {
                let (name, text) = line.text.split_name().unwrap();
                assert!(!text.display().to_string().trim().is_empty());
                speakers.push(name.map(|n| n.display().to_string()).unwrap_or_default());
                lines.push((line.script, line.line, line.read));
                next.advance = true;
            }
            VmEvent::SlotWritten { kind, slot, .. } => slots.push((kind, slot)),
            // No player here: one frame shown, then over.
            VmEvent::Movie { .. } => {
                next.movie = Some(MoviePosition {
                    frame: 1,
                    frames: 1,
                });
            }
            VmEvent::TitleMenu { mode } => {
                title_modes.push(mode);
                if mode == TITLE_PRESS_TO_START {
                    next.pressed = pad::A;
                } else {
                    next.answer = Some(0);
                }
            }
            _ => {}
        })
        .unwrap();
        input = next;
    }
    assert_eq!(title_modes, [TITLE_PRESS_TO_START, TITLE_MAIN]);
    // The prologue of SG0_00_01: nine lines of narration, then Itaru and Mayuri.
    let expected = [
        "", "", "", "", "", "", "", "", "", "Itaru", "Mayuri", "", "", "Mayuri", "", "", "", "",
        "Itaru", "Suzuha",
    ];
    assert_eq!(speakers, expected);
    // A new game reads nothing twice; every line advanced past is read now.
    assert!(lines.iter().all(|&(_, _, read)| !read));
    let (last, done) = lines.split_last().unwrap();
    assert!(done.iter().all(|&(s, l, _)| vm.line_read(s, l)));
    assert!(!vm.line_read(last.0, last.1));
    // The prologue takes save points (AutoSave 5, then each line) but saves no slot: its
    // first automatic save is in the next scene.
    assert_eq!(vm.flag(vars::SF_SAVEMEMORY), Some(true));
    assert!(slots.is_empty());
    assert_eq!(
        vm.slot(SaveKind::Quick, 0).unwrap().status,
        SlotStatus::Empty
    );
    // The boot read `_phone.scx`'s tables (Phone 0): contacts, stamps, the text base.
    let t = &vm.phone().tables;
    assert_eq!(
        (t.contacts.len(), t.stamps.len(), t.text_base),
        (11, 42, 152)
    );
}
