//! Drops the copies lowering makes to and from temporary registers.

use crate::ir::{Function, Inst, Reg};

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
