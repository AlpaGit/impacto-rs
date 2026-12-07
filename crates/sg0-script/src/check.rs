//! `check`: decodes every label of every script and reports what does not decode cleanly,
//! with statistics on the instructions used.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use impacto_vm::analysis::{self, BlockKind, Broken};
use impacto_vm::{Disassembly, Operand, Script};

use crate::archive::Scripts;

/// With `show`, also prints every use of the instruction of that name and the bytes it starts
/// with, to study an operand layout.
pub fn run(usrdir: &Path, show: Option<&str>) -> Result<()> {
    let mut scripts = Scripts::open(usrdir)?;
    let mut ops: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut kinds: BTreeMap<(&'static str, u8), usize> = BTreeMap::new();
    let (mut labels, mut data, mut probable, mut problems) = (0, 0, 0, 0);
    for id in scripts.ids() {
        let script = scripts.load(id)?;
        let name = scripts.name(id).to_owned();
        for block in analysis::blocks(&script) {
            labels += block.labels.len();
            let label = block.labels[0];
            match &block.kind {
                BlockKind::Data => data += block.labels.len(),
                // Listed by `disasm`; too many here to read the problems among them.
                BlockKind::ProbablyData(_) => probable += block.labels.len(),
                BlockKind::Broken(why) => {
                    problems += 1;
                    println!(
                        "{name} label {label} ({:#x}..{:#x}): {}",
                        block.start,
                        block.end,
                        describe(&script, why)
                    );
                }
                BlockKind::Code => {
                    let _ = analysis::walk(&script, block.start, block.end, |ins| {
                        *ops.entry(ins.op.name()).or_default() += 1;
                        if let Some(Operand::Byte(kind)) = ins.operands().first() {
                            *kinds.entry((ins.op.name(), *kind)).or_default() += 1;
                        }
                        if show == Some(ins.op.name()) {
                            let from = ins.at as usize;
                            let raw = &script.bytes()[from..(from + 28).min(script.bytes().len())];
                            println!(
                                "{name} {label} {:#x}: {}\n    {}",
                                ins.at,
                                Disassembly {
                                    code: script.bytes(),
                                    ins
                                },
                                hex(raw)
                            );
                        }
                    });
                }
            }
        }
    }
    println!("{labels} labels ({data} data, {probable} probably data), {problems} problems");
    println!("instructions used:");
    for (op, n) in &ops {
        println!("  {op:<20} {n}");
    }
    println!("first operand byte of each instruction:");
    for ((op, kind), n) in &kinds {
        println!("  {op:<20} {kind:>3}  {n}");
    }
    Ok(())
}

fn describe(script: &Script, broken: &Broken) -> String {
    match broken {
        Broken::Decode { error, after } => {
            let after = after
                .and_then(|at| impacto_vm::decode(script.bytes(), at).ok())
                .map(|ins| {
                    format!(
                        ", after {:#x} {}",
                        ins.at,
                        Disassembly {
                            code: script.bytes(),
                            ins: &ins
                        }
                    )
                })
                .unwrap_or_default();
            format!("{error}{after}")
        }
        Broken::Overrun { to } => format!("the last instruction runs to {to:#x}"),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}
