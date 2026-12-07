//! `disasm`: prints a script block by block; data blocks as bytes.

use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result};
use impacto_vm::analysis::{self, BlockKind};
use impacto_vm::{Disassembly, decode};

use crate::archive::Scripts;

pub fn run(usrdir: &Path, name: &str, only_label: Option<u16>) -> Result<()> {
    let mut scripts = Scripts::open(usrdir)?;
    let id = scripts
        .find(name)
        .with_context(|| format!("no script {name:?} in script.mpk"))?;
    let script = scripts.load(id)?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "; {} ({id}): {} labels, {} strings, {} return ids",
        scripts.name(id),
        script.label_count(),
        script.string_count(),
        script.return_count()
    )?;
    for block in analysis::blocks(&script) {
        if only_label.is_some_and(|l| !block.labels.contains(&l)) {
            continue;
        }
        let labels: Vec<String> = block.labels.iter().map(u16::to_string).collect();
        writeln!(out, "\nlabel {}:  ; {:#x}", labels.join(", "), block.start)?;
        let code = script.bytes();
        match block.kind {
            BlockKind::Code | BlockKind::Broken(_) => {
                let mut at = block.start;
                while at < block.end {
                    match decode(code, at) {
                        Ok(ins) => {
                            writeln!(out, "  {at:05x}  {}", Disassembly { code, ins: &ins })?;
                            at = ins.end;
                        }
                        Err(e) => {
                            writeln!(out, "  {at:05x}  ; {e}")?;
                            break;
                        }
                    }
                }
            }
            BlockKind::Data | BlockKind::ProbablyData(_) => {
                let what = if block.kind == BlockKind::Data {
                    "data"
                } else {
                    "probably data"
                };
                writeln!(out, "  ; {what}")?;
                for (row, chunk) in code[block.start as usize..block.end as usize]
                    .chunks(16)
                    .enumerate()
                {
                    let bytes: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
                    writeln!(
                        out,
                        "  {:05x}  {}",
                        block.start as usize + 16 * row,
                        bytes.join(" ")
                    )?;
                }
            }
        }
    }
    Ok(())
}
