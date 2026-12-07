//! Static analysis of a script: which labels hold code and which hold data, and whether the
//! code decodes up to the next label. A tool for disassemblers and checks, not for the VM.

use crate::decode::{DecodeError, Instruction, Op, Operand, decode};
use crate::expr;
use crate::script::Script;

/// The code from one label address to the next (labels sharing an address share a block).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Labels starting here, in increasing order.
    pub labels: Vec<u16>,
    pub start: u32,
    /// Start of the next block, or the end of the code.
    pub end: u32,
    pub kind: BlockKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// Instructions up to `end`, possibly followed by the zero bytes that align the next
    /// block.
    Code,
    /// A table some instruction reads: a `JumpTable`, `SetMesModeFormat`, `SetTextTable`,
    /// `Tips` or `Phone` label, or one an expression reads with `$L[n]`.
    Data,
    /// Undecodable, aligned and of even length: a table reached through a computed label
    /// or through another table.
    ProbablyData(Broken),
    /// Code that does not decode.
    Broken(Broken),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Broken {
    /// Decoding failed, after the instruction at `after` if any.
    Decode {
        error: DecodeError,
        after: Option<u32>,
    },
    /// The last instruction runs past the next block, to `to`.
    Overrun { to: u32 },
}

/// Splits `script` into blocks and checks each.
pub fn blocks(script: &Script) -> Vec<Block> {
    // Built once per analysis; label numbers fit u16 (they are u16 in the code).
    let count = u16::try_from(script.label_count()).unwrap_or(u16::MAX);
    let mut starts: Vec<(u32, u16)> = (0..count)
        .filter_map(|l| script.label(l).map(|a| (a, l)))
        .collect();
    starts.sort_unstable();
    let mut out: Vec<Block> = Vec::new();
    for (i, &(start, label)) in starts.iter().enumerate() {
        if let Some(last) = out.last_mut().filter(|b| b.start == start) {
            last.labels.push(label);
            continue;
        }
        let end = starts[i + 1..]
            .iter()
            .map(|&(a, _)| a)
            .find(|&a| a > start)
            .unwrap_or_else(|| script.code_end());
        if start >= end {
            continue;
        }
        out.push(Block {
            labels: vec![label],
            start,
            end,
            kind: BlockKind::Code,
        });
    }
    let data = data_labels(script, &out);
    for block in &mut out {
        if block.labels.iter().any(|l| data.contains(l)) {
            block.kind = BlockKind::Data;
        } else if let Err(broken) = walk(script, block.start, block.end, |_| {}) {
            let aligned = block.start % 2 == 0 && (block.end - block.start) % 2 == 0;
            block.kind = if aligned {
                BlockKind::ProbablyData(broken)
            } else {
                BlockKind::Broken(broken)
            };
        }
    }
    out
}

/// Decodes the code block `start..end`, calling `f` with each instruction.
///
/// # Errors
/// What prevents the block from decoding cleanly.
pub fn walk(
    script: &Script,
    start: u32,
    end: u32,
    mut f: impl FnMut(&Instruction),
) -> Result<(), Broken> {
    let code = script.bytes();
    let mut at = start;
    let mut after = None;
    while at < end {
        // Data tables and the string table are 4-byte aligned with zero bytes after the
        // code before them.
        let rest = &code[at as usize..end as usize];
        if end % 4 == 0 && rest.len() < 4 && rest.iter().all(|&b| b == 0) {
            return Ok(());
        }
        let ins = decode(code, at).map_err(|error| Broken::Decode { error, after })?;
        f(&ins);
        after = Some(ins.at);
        at = ins.end;
    }
    if at == end {
        Ok(())
    } else {
        Err(Broken::Overrun { to: at })
    }
}

fn data_labels(script: &Script, blocks: &[Block]) -> Vec<u16> {
    let mut out = Vec::new();
    for block in blocks {
        // Blocks that do not decode simply contribute nothing.
        let _ = walk(script, block.start, block.end, |ins| {
            let table = matches!(
                ins.op,
                Op::JumpTable | Op::SetMesModeFormat | Op::SetTextTable | Op::Tips | Op::Phone
            );
            for operand in ins.operands() {
                match *operand {
                    Operand::Label(l) if table => out.push(l),
                    Operand::Expr(at) => {
                        let _ = expr::for_each_label(script.bytes(), at as usize, |l| {
                            if let Ok(l) = u16::try_from(l) {
                                out.push(l);
                            }
                        });
                    }
                    _ => {}
                }
            }
        });
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::tests::build;

    #[test]
    fn separates_code_data_and_broken_blocks() {
        // Code starts at 0x1C. Label 0: JumpTable(0, label 1), End, zero bytes up to the
        // aligned table. Label 1: the table, one entry (label 2). Label 2: End. Label 3:
        // three bytes starting with an unknown opcode.
        let code = [
            0x00, 0x08, 0x80, 0x00, 0x00, 0x01, 0x00, // JumpTable
            0x00, 0x00, // End
            0x00, 0x00, 0x00, // padding to 0x28
            0x02, 0x00, // label 1: the table
            0x00, 0x00, // label 2: End
            0x7E, 0x00, 0x00, // label 3
        ];
        let script = Script::new(build(&code, &[0, 12, 14, 16], &[], &[])).unwrap();
        let kinds: Vec<_> = blocks(&script)
            .into_iter()
            .map(|b| (b.labels, b.kind))
            .collect();
        assert_eq!(kinds[0], (vec![0], BlockKind::Code));
        assert_eq!(kinds[1], (vec![1], BlockKind::Data));
        assert_eq!(kinds[2], (vec![2], BlockKind::Code));
        assert!(matches!(
            kinds[3],
            (
                _,
                BlockKind::Broken(Broken::Decode {
                    error: DecodeError::UnknownOpcode { .. },
                    ..
                })
            )
        ));
    }
}
