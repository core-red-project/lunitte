//! Turns stack sequences into instructions that name their operands and their
//! destination, which removes most of the dispatching and copying.

use crate::bytecode::{Cast, Function, Op, PUSH};
use lunitte_syntax::ast::BinaryOp;

/// The longest sequence replaced.
const WINDOW: usize = 4;
/// Set on an operand that names a constant instead of a local.
pub(crate) const CONST: u16 = 1 << 15;
/// The operand is the top of the stack.
pub(crate) const POP: u16 = u16::MAX;

fn target(op: &mut Op) -> Option<&mut u32> {
    match op {
        Op::Jump(t)
        | Op::JumpIfFalse(t)
        | Op::PushHandler(t)
        | Op::Next { exit: t, .. }
        | Op::Branch { to: t, .. } => Some(t),
        _ => None,
    }
}

fn compares(op: BinaryOp) -> bool {
    use BinaryOp as O;
    matches!(op, O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge)
}

/// A local or a constant, if `op` only pushes one.
fn operand(op: Option<&Op>) -> Option<u16> {
    let (slot, flag) = match *op? {
        Op::Load(s) => (s, 0),
        Op::Const(k) => (k, CONST),
        _ => return None,
    };
    u16::try_from(slot)
        .ok()
        .filter(|s| *s < CONST - 1)
        .map(|s| s | flag)
}

/// Where the result goes, and whether `next` was absorbed.
fn destination(next: Option<&Op>) -> (u16, usize) {
    match next {
        Some(&Op::Store(s)) if s < u32::from(PUSH) => (u16::try_from(s).unwrap_or(PUSH), 1),
        _ => (PUSH, 0),
    }
}

/// `a op b`, followed by a store or a branch.
fn binary(op: BinaryOp, a: u16, b: u16, next: Option<&Op>) -> (Op, usize) {
    if let Some(&Op::JumpIfFalse(to)) = next
        && compares(op)
    {
        return (Op::Branch { op, a, b, to }, 2);
    }
    match next {
        Some(&Op::Call {
            function,
            args: 1,
            catch: false,
        }) => return (Op::CallBin { op, a, b, function }, 2),
        Some(Op::Return) => return (Op::ReturnBin { op, a, b }, 2),
        _ => {}
    }
    let (dst, stored) = destination(next);
    (Op::Bin { op, a, b, dst }, 1 + stored)
}

/// The instruction `code` starts with, and how many it replaces.
fn best(code: &[Op]) -> (Op, usize) {
    let at = |i: usize| code.get(i);
    let first = operand(at(0));
    let second = operand(at(1));
    if let [Op::Load(slot), Op::Return, ..] = *code {
        return (Op::ReturnLocal(slot), 2);
    }
    match (first, second, at(1), at(2)) {
        // Two operands.
        (Some(a), Some(b), _, Some(&Op::Binary(op))) => {
            let (fused, used) = binary(op, a, b, at(3));
            return (fused, used + 2);
        }
        (Some(list), Some(index), _, Some(&Op::Index { catch: false })) if list & CONST == 0 => {
            let (dst, stored) = destination(at(3));
            return (
                Op::IndexL {
                    list,
                    at: index,
                    dst,
                },
                3 + stored,
            );
        }
        // One operand, the other already on the stack.
        (Some(b), _, Some(&Op::Binary(op)), _) => {
            let (fused, used) = binary(op, POP, b, at(2));
            return (fused, used + 1);
        }
        (Some(src), _, Some(&Op::Cast(Cast::Int(to))), _) => {
            let (dst, stored) = destination(at(2));
            return (Op::CastTo { src, to, dst }, 2 + stored);
        }
        (Some(src), _, Some(&Op::Store(s)), _) if s < u32::from(PUSH) => {
            let dst = u16::try_from(s).unwrap_or(PUSH);
            return (Op::Move { src, dst }, 2);
        }
        (Some(local), _, Some(&Op::GetField(f)), _) if local & CONST == 0 => {
            if let Ok(field) = u16::try_from(f) {
                return (Op::FieldL { local, field }, 2);
            }
        }
        _ => {}
    }
    if let Some(&Op::Cast(Cast::Int(to))) = at(0) {
        let (dst, stored) = destination(at(1));
        return (Op::CastTo { src: POP, to, dst }, 1 + stored);
    }
    if let Some(&Op::Binary(op)) = at(0) {
        return binary(op, POP, POP, at(1));
    }
    (code[0], 1)
}

/// Rewrites `function`, keeping jump targets and source positions.
pub(crate) fn fuse(function: &mut Function) {
    let mut code = std::mem::take(&mut function.code);
    let mut entered = vec![false; code.len() + 1];
    for op in &mut code {
        if let Some(to) = target(op) {
            entered[*to as usize] = true;
        }
    }
    for (at, _) in &function.spans {
        entered[*at as usize] = true;
    }
    let mut moved = vec![0_u32; code.len() + 1];
    let mut at = 0;
    while at < code.len() {
        // A sequence stops short of any instruction something jumps to.
        let limit = code.len().min(at + WINDOW);
        let end = (at + 1..limit).find(|i| entered[*i]).unwrap_or(limit);
        let (op, used) = best(&code[at..end]);
        let now = u32::try_from(function.code.len()).unwrap_or(u32::MAX);
        moved[at..at + used].fill(now);
        function.code.push(op);
        at += used;
    }
    moved[code.len()] = u32::try_from(function.code.len()).unwrap_or(u32::MAX);
    for op in &mut function.code {
        if let Some(to) = target(op) {
            *to = moved[*to as usize];
        }
    }
    for (at, _) in &mut function.spans {
        *at = moved[*at as usize];
    }
    rotate(&mut function.code);
}

/// Folds the test at the top of a loop into its last addition.
fn rotate(code: &mut [Op]) {
    for i in 1..code.len() {
        let Op::Jump(top) = code[i] else { continue };
        let Op::Bin {
            op: BinaryOp::Add,
            a,
            b,
            dst,
        } = code[i - 1]
        else {
            continue;
        };
        let Some(&Op::Branch {
            op,
            a: tested,
            b: limit,
            to,
        }) = code.get(top as usize)
        else {
            continue;
        };
        let one_local = a == dst && tested == dst && dst < CONST;
        if one_local && b & CONST != 0 && b != POP && limit != POP && to as usize == i + 1 {
            code[i - 1] = Op::Step {
                op,
                local: dst,
                by: b ^ CONST,
                limit,
                body: top + 1,
            };
        }
    }
}
