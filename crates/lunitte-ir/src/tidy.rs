//! Drops the copies lowering makes to and from temporary registers.

use crate::ir::{CmpOp, Function, Inst, Reg, Term};

/// How often each register is read and written.
fn counts(f: &mut Function) -> (Vec<u32>, Vec<u32>) {
    let mut reads = vec![0; f.refs.len()];
    let mut writes = vec![0; f.refs.len()];
    for block in &mut f.blocks {
        for inst in &mut block.code {
            inst.each_read(|r| reads[*r as usize] += 1);
            for w in inst.writes() {
                writes[w as usize] += 1;
            }
        }
        block.end.each_read(|r| reads[*r as usize] += 1);
    }
    (reads, writes)
}

/// Whether `r` is a temporary: written once, read once, not a parameter.
fn temporary(f: &Function, (reads, writes): &(Vec<u32>, Vec<u32>), r: Reg) -> bool {
    r >= f.params && reads[r as usize] == 1 && writes[r as usize] == 1
}

pub(crate) fn tidy(f: &mut Function) {
    let counts = counts(f);
    for b in 0..f.blocks.len() {
        // `t = s; … use t` reads `s`, while nothing writes it in between.
        let mut n = 0;
        while n < f.blocks[b].code.len() {
            let Inst::Move(t, s) = f.blocks[b].code[n] else {
                n += 1;
                continue;
            };
            let mut replaced = false;
            if temporary(f, &counts, t) {
                let block = &mut f.blocks[b];
                let mut use_it = |r: &mut Reg| {
                    if *r == t {
                        *r = s;
                        replaced = true;
                    }
                };
                let mut written = false;
                for inst in &mut block.code[n + 1..] {
                    inst.each_read(&mut use_it);
                    if inst.writes().contains(&s) {
                        written = true;
                        break;
                    }
                }
                if !written {
                    block.end.each_read(&mut use_it);
                }
            }
            if replaced {
                f.blocks[b].code.remove(n);
            } else {
                n += 1;
            }
        }
        // `t = a + b; x = t` writes `x` at once.
        let code = &mut f.blocks[b].code;
        let mut n = 1;
        while n < code.len() {
            if let Inst::Move(x, t) = code[n]
                && counts.0[t as usize] == 1
                && counts.1[t as usize] == 1
                && let Some(result) = code[n - 1].result()
                && *result == t
            {
                *result = x;
                code.remove(n);
            } else {
                n += 1;
            }
        }
    }
}

/// A function as the VM runs it.
pub(crate) struct Code {
    /// The registers a call starts with: the constants are already in theirs,
    /// so no instruction loads them.
    pub start: Vec<u64>,
    pub blocks: Vec<Run>,
}

pub(crate) struct Run {
    pub code: Vec<Inst>,
    /// How the block ends, once the jumps after it are joined to it.
    pub end: Term,
    /// The comparison that decides the `Branch` the block ends in: its
    /// operator, whether signed, and what it compares.
    pub test: Option<(CmpOp, bool, Reg, Reg)>,
}

/// What only helps the interpreter: compiled code folds these by itself.
pub(crate) fn prepare(f: &Function) -> Code {
    let mut f = f.clone();
    let (reads, writes) = counts(&mut f);
    let mut start = vec![0; f.refs.len()];
    let params = f.params;
    let pads: Vec<_> = f.blocks.iter().map(|b| b.pad).collect();
    let mut blocks: Vec<Run> = f
        .blocks
        .into_iter()
        .map(|mut block| {
            block.code.retain(|inst| match inst {
                Inst::Const(r, value) if *r >= params && writes[*r as usize] == 1 => {
                    start[*r as usize] = *value;
                    false
                }
                _ => true,
            });
            let mut test = None;
            if let (Some(Inst::Cmp(d, op, ty, a, b)), Term::Branch(c, ..)) =
                (block.code.last(), &block.end)
                && d == c
                && reads[*d as usize] == 1
            {
                test = Some((*op, ty.signed, *a, *b));
                block.code.pop();
            }
            Run {
                code: block.code,
                end: block.end,
                test,
            }
        })
        .collect();
    join(&mut blocks, &pads);
    Code { start, blocks }
}

/// Longest block that is copied to where a jump leads to it.
const SHORT: usize = 4;

/// Copies a short block to the end of the one that jumps to it, so that a loop
/// does not go around through blocks that are empty or hold one instruction.
/// Both have to run the same `defer`s on a trap.
fn join(blocks: &mut [Run], pads: &[Option<u32>]) {
    for at in 0..blocks.len() {
        // Bounded: blocks may jump in a circle.
        for _ in 0..4 {
            let Term::Jump(to) = blocks[at].end else {
                break;
            };
            let to = to as usize;
            if to == at || pads[to] != pads[at] || blocks[to].code.len() > SHORT {
                break;
            }
            let (code, end, test) = (
                blocks[to].code.clone(),
                blocks[to].end.clone(),
                blocks[to].test,
            );
            blocks[at].code.extend(code);
            (blocks[at].end, blocks[at].test) = (end, test);
        }
    }
}
