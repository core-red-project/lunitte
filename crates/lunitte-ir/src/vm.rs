//! Runs the IR over one stack of registers.

use crate::files::{Files, Outcome};
use crate::heap::Heap;
use crate::ir::{BinOp, CmpOp, Convert, FloatOp, Function, Inst, IntTy, Program, Term};
use crate::limits;
use crate::tidy::{Code, prepare};
use std::io::Write;
use std::rc::Rc;
use std::time::Instant;

/// How deep calls may nest.
pub const MAX_FRAMES: usize = 10_000;

/// Why a program stopped, and the site it happened at.
#[derive(Debug, PartialEq, Eq)]
pub struct Trap {
    /// What went wrong, for a person to read.
    pub message: String,
    /// The place in the source a trap here reports.
    pub site: u32,
    /// The sites of the calls it happened under, the innermost first.
    pub calls: Vec<u32>,
    /// `main` returned an error: `message` shows it.
    pub uncaught: bool,
}

/// One line of a traceback: the call at `place`, made by `function`. Empty
/// for a call the compiler wrote, which has no function to name.
#[must_use]
pub fn called_from(place: &str, function: &str) -> String {
    if function.is_empty() {
        return String::new();
    }
    format!(
        "  called from {} in `{function}`",
        place.trim_end_matches(':')
    )
}

/// The lines under a trap, leaving out the middle of a deep recursion.
#[must_use]
pub fn traceback(calls: &[&str]) -> String {
    const FIRST: usize = 8;
    const LAST: usize = 3;
    let calls: Vec<&str> = calls.iter().copied().filter(|c| !c.is_empty()).collect();
    let line = |call: &&str| format!("\n{call}");
    if calls.len() <= FIRST + LAST + 1 {
        return calls.iter().map(line).collect();
    }
    let (first, last) = (&calls[..FIRST], &calls[calls.len() - LAST..]);
    let left = calls.len() - FIRST - LAST;
    let first: String = first.iter().map(line).collect();
    let last: String = last.iter().map(line).collect();
    format!("{first}\n  … {left} more calls{last}")
}

/// The result of an operation on integers, or why there is none. Compiled code
/// does the same with machine instructions.
#[inline]
pub fn binary(op: BinOp, ty: IntTy, a: u64, b: u64) -> Result<u64, &'static str> {
    const OVERFLOW: &str = "arithmetic overflow";
    // The usual case, without the work of narrow widths.
    if ty.bits == 64 && !ty.signed {
        match op {
            BinOp::Add => return a.checked_add(b).ok_or(OVERFLOW),
            BinOp::Sub => return a.checked_sub(b).ok_or(OVERFLOW),
            BinOp::Rem if b != 0 => return Ok(a % b),
            _ => {}
        }
    }
    let spare = 64 - u32::from(ty.bits);
    // Keeps the low bits of the type, extending the sign of signed ones.
    let cut = |v: u64| {
        if ty.signed {
            ((v << spare).cast_signed() >> spare).cast_unsigned()
        } else {
            v << spare >> spare
        }
    };
    let (sa, sb) = (a.cast_signed(), b.cast_signed());
    let exact = |found: Option<u64>| found.filter(|v| cut(*v) == *v).ok_or(OVERFLOW);
    match op {
        BinOp::Div | BinOp::Rem if b == 0 => Err("division by zero"),
        BinOp::Shl | BinOp::Shr if b >= u64::from(ty.bits) => {
            Err("shift by the width of the number or more")
        }
        BinOp::Shl => Ok(cut(a << b)),
        BinOp::Shr if ty.signed => Ok((sa >> b).cast_unsigned()),
        BinOp::Shr => Ok(a >> b),
        BinOp::And => Ok(a & b),
        BinOp::Or => Ok(a | b),
        BinOp::Xor => Ok(cut(a ^ b)),
        _ if ty.signed => exact(
            match op {
                BinOp::Add => sa.checked_add(sb),
                BinOp::Sub => sa.checked_sub(sb),
                BinOp::Mul => sa.checked_mul(sb),
                BinOp::Div => sa.checked_div(sb),
                // `MIN % -1` is 0, not an overflow.
                _ => Some(sa.wrapping_rem(sb)),
            }
            .map(i64::cast_unsigned),
        ),
        _ => exact(match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            BinOp::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        }),
    }
}

fn float(op: FloatOp, a: u64, b: u64) -> u64 {
    let (a, b) = (f64::from_bits(a), f64::from_bits(b));
    match op {
        FloatOp::Add => (a + b).to_bits(),
        FloatOp::Sub => (a - b).to_bits(),
        FloatOp::Mul => (a * b).to_bits(),
        FloatOp::Div => (a / b).to_bits(),
        FloatOp::Rem => (a % b).to_bits(),
        // Nothing is ordered with a NaN, and it differs from everything.
        FloatOp::Cmp(op) => u64::from(match op {
            CmpOp::Eq => a == b,
            CmpOp::Ne => a != b,
            CmpOp::Lt => a < b,
            CmpOp::Le => a <= b,
            CmpOp::Gt => a > b,
            CmpOp::Ge => a >= b,
        }),
    }
}

/// `None` if the number does not fit.
fn convert(how: Convert, word: u64) -> Option<u64> {
    Some(match how {
        Convert::FromInt { signed: true } => (word.cast_signed() as f64).to_bits(),
        Convert::FromInt { signed: false } => (word as f64).to_bits(),
        Convert::Round => f64::from(f64::from_bits(word) as f32).to_bits(),
        Convert::ToInt(to) => {
            let whole = f64::from_bits(word).trunc();
            let (low, high) = to.float_bounds();
            if !(whole >= low && whole < high) {
                return None;
            }
            if to.signed {
                (whole as i64).cast_unsigned()
            } else {
                whole as u64
            }
        }
    })
}

fn compare(op: CmpOp, signed: bool, a: u64, b: u64) -> bool {
    let order = if signed {
        a.cast_signed().cmp(&b.cast_signed())
    } else {
        a.cmp(&b)
    };
    match op {
        CmpOp::Eq => order.is_eq(),
        CmpOp::Ne => order.is_ne(),
        CmpOp::Lt => order.is_lt(),
        CmpOp::Le => order.is_le(),
        CmpOp::Gt => order.is_gt(),
        CmpOp::Ge => order.is_ge(),
    }
}

struct Frame {
    function: u32,
    /// Where it was called from.
    site: u32,
    block: u32,
    at: usize,
    base: usize,
}

/// A limit ends the program where it is: nothing more of it runs.
fn exceeded(message: &str) -> Trap {
    Trap {
        message: message.to_owned(),
        site: 0,
        calls: Vec::new(),
        uncaught: true,
    }
}

/// The interpreter of `run` and `test`.
pub struct Vm<'a> {
    program: &'a Program,
    code: Rc<[Code]>,
    heap: Heap,
    stack: Vec<u64>,
    frames: Vec<Frame>,
    /// The trap the `defer`s are running for.
    trapped: Option<Trap>,
    files: Option<Files>,
    out: &'a mut dyn Write,
    /// When the program has to have ended.
    deadline: Option<Instant>,
    /// Blocks run, to look at the clock now and then.
    ticks: u16,
}

impl<'a> Vm<'a> {
    /// A machine ready to run `program`.
    pub fn new(program: &'a Program, out: &'a mut dyn Write) -> Self {
        Self {
            program,
            code: program.functions.iter().map(prepare).collect(),
            heap: Heap::new(program.layouts.clone()),
            stack: Vec::new(),
            frames: Vec::new(),
            trapped: None,
            files: None,
            out,
            deadline: limits::deadline(),
            ticks: 0,
        }
    }

    /// What the program reaches files through.
    pub fn files(&mut self, files: Files) {
        self.files = Some(files);
    }

    pub(crate) fn into_files(self) -> Option<Files> {
        self.files
    }

    /// Collects before every allocation: a root that is missed shows at once.
    pub fn stress(&mut self) {
        self.heap.stress = true;
    }

    /// Makes room for `need` words. The roots are the references of every
    /// register of every call in progress.
    fn reserve(&mut self, need: usize) -> Result<(), Trap> {
        if self.heap.fits(need) {
            return Ok(());
        }
        let program = self.program;
        let mut kinds: Vec<bool> = Vec::with_capacity(self.stack.len());
        for frame in &self.frames {
            kinds.extend(&program.functions[frame.function as usize].refs);
        }
        let roots = self
            .stack
            .iter_mut()
            .zip(kinds)
            .filter_map(|(word, is_ref)| is_ref.then_some(word));
        if self.heap.collect(need, roots) {
            Ok(())
        } else {
            Err(exceeded(limits::MEMORY_EXCEEDED))
        }
    }

    fn enter(&mut self, function: u32, site: u32) -> Result<(), Trap> {
        // Room for the `defer`s of a stack that overflowed.
        let spare = if self.trapped.is_some() { 64 } else { 0 };
        if self.frames.len() >= MAX_FRAMES + spare {
            return Err(Trap {
                calls: Vec::new(),
                uncaught: false,
                message: "stack overflow: calls nest too deeply".to_owned(),
                site,
            });
        }
        let base = self.stack.len();
        self.stack
            .extend_from_slice(&self.code[function as usize].start);
        self.frames.push(Frame {
            function,
            site,
            block: 0,
            at: 0,
            base,
        });
        Ok(())
    }

    /// Runs `main` until it returns or stops.
    pub fn run(&mut self) -> Result<(), Trap> {
        self.call(self.program.main)
    }

    /// Runs a function that takes nothing.
    pub(crate) fn call(&mut self, function: u32) -> Result<(), Trap> {
        let out = self.steps(function);
        out.map_err(|mut trap| {
            if let Some(files) = self.files.as_ref().filter(|_| !trap.uncaught) {
                trap.message.insert_str(0, &files.blame());
            }
            trap
        })
    }

    fn steps(&mut self, entry: u32) -> Result<(), Trap> {
        let program = self.program;
        let codes = Rc::clone(&self.code);
        self.enter(entry, 0)?;
        'frames: while let Some(frame) = self.frames.last() {
            let function: &'a Function = &program.functions[frame.function as usize];
            let runs = &codes[frame.function as usize].blocks;
            let (mut block, mut at, base) = (frame.block as usize, frame.at, frame.base);
            loop {
                let code = &runs[block].code;
                while at < code.len() {
                    let inst = &code[at];
                    at += 1;
                    if let Inst::Call { args, site, .. } | Inst::Virtual { args, site, .. } = inst {
                        let callee = match inst {
                            Inst::Call { function, .. } => *function,
                            Inst::Virtual { method, .. } => {
                                let receiver = self.stack[base + args[0] as usize];
                                let class = self.heap.class(receiver) as usize;
                                program.methods[class][*method as usize]
                            }
                            _ => unreachable!(),
                        };
                        if let Some(frame) = self.frames.last_mut() {
                            (frame.block, frame.at) = (block as u32, at);
                        }
                        let from = base;
                        if let Err(trap) = self.enter(callee, *site) {
                            self.unwind(trap)?;
                            continue 'frames;
                        }
                        let to = from + function.refs.len();
                        for (n, arg) in args.iter().enumerate() {
                            self.stack[to + n] = self.stack[from + *arg as usize];
                        }
                        continue 'frames;
                    }
                    if let Err(trap) = self.step(inst, base) {
                        if let Some(frame) = self.frames.last_mut() {
                            (frame.block, frame.at) = (block as u32, at);
                        }
                        self.unwind(trap)?;
                        continue 'frames;
                    }
                }
                self.ticks = self.ticks.wrapping_add(1);
                if self.ticks == 0 && self.deadline.is_some_and(|d| Instant::now() >= d) {
                    return Err(exceeded(limits::TIME_EXCEEDED));
                }
                match &runs[block].end {
                    Term::Jump(to) => (block, at) = (*to as usize, 0),
                    Term::Branch(c, yes, no) => {
                        let holds = match runs[block].test {
                            Some((op, signed, a, b)) => {
                                let (a, b) = (base + a as usize, base + b as usize);
                                compare(op, signed, self.stack[a], self.stack[b])
                            }
                            None => self.stack[base + *c as usize] != 0,
                        };
                        let to = if holds { yes } else { no };
                        (block, at) = (*to as usize, 0);
                    }
                    Term::Return(values) => {
                        self.frames.pop();
                        if let Some(caller) = self.frames.last() {
                            let waiting = &codes[caller.function as usize].blocks;
                            let (Inst::Call { dsts, .. } | Inst::Virtual { dsts, .. }) =
                                &waiting[caller.block as usize].code[caller.at - 1]
                            else {
                                unreachable!("a frame waits at a call");
                            };
                            for (dst, value) in dsts.iter().zip(values) {
                                self.stack[caller.base + *dst as usize] =
                                    self.stack[base + *value as usize];
                            }
                        }
                        self.stack.truncate(base);
                        continue 'frames;
                    }
                    Term::Unreachable(site) => {
                        let trap = Trap {
                            message: "no `match` arm applies".to_owned(),
                            site: *site,
                            calls: Vec::new(),
                            uncaught: false,
                        };
                        if let Some(frame) = self.frames.last_mut() {
                            frame.block = block as u32;
                        }
                        self.unwind(trap)?;
                        continue 'frames;
                    }
                    Term::Unwind => {
                        self.frames.pop();
                        self.stack.truncate(base);
                        self.land()?;
                        continue 'frames;
                    }
                }
            }
        }
        self.trapped.take().map_or(Ok(()), Err)
    }

    /// Goes to where the pending `defer`s are run. The first trap is reported.
    fn unwind(&mut self, mut trap: Trap) -> Result<(), Trap> {
        // The first call is the one the program started with.
        trap.calls = self.frames.iter().skip(1).rev().map(|f| f.site).collect();
        if !self.program.unwinds || trap.uncaught {
            return Err(trap);
        }
        self.trapped.get_or_insert(trap);
        self.land()
    }

    fn land(&mut self) -> Result<(), Trap> {
        while let Some(frame) = self.frames.last_mut() {
            let function = &self.program.functions[frame.function as usize];
            if let Some(pad) = function.blocks[frame.block as usize].pad {
                (frame.block, frame.at) = (pad, 0);
                return Ok(());
            }
            let base = frame.base;
            self.frames.pop();
            self.stack.truncate(base);
        }
        self.trapped.take().map_or(Ok(()), Err)
    }

    /// One instruction other than a call.
    #[inline]
    fn step(&mut self, inst: &Inst, base: usize) -> Result<(), Trap> {
        macro_rules! reg {
            ($r:expr) => {
                self.stack[base + *$r as usize]
            };
        }
        let trap = |message: &str, site: &u32| Trap {
            message: message.to_owned(),
            site: *site,
            calls: Vec::new(),
            uncaught: false,
        };
        match inst {
            Inst::Const(dst, v) => reg!(dst) = *v,
            Inst::Float(dst, op, a, b) => reg!(dst) = float(*op, reg!(a), reg!(b)),
            Inst::Convert {
                dst,
                src,
                how,
                site,
            } => {
                reg!(dst) = convert(*how, reg!(src))
                    .ok_or_else(|| trap("the value does not fit the target type", site))?;
            }
            Inst::Move(dst, src) => reg!(dst) = reg!(src),
            Inst::Bin(dst, op, ty, a, b, site) => {
                reg!(dst) = binary(*op, *ty, reg!(a), reg!(b)).map_err(|m| trap(m, site))?;
            }
            Inst::Cmp(dst, op, ty, a, b) => {
                reg!(dst) = u64::from(compare(*op, ty.signed, reg!(a), reg!(b)));
            }
            Inst::Cast {
                dst,
                src,
                from,
                to,
                site,
            } => {
                let word = reg!(src);
                if !to.holds(*from, word) {
                    return Err(trap("the value does not fit the target type", site));
                }
                reg!(dst) = word;
            }
            Inst::Not(dst, src) => reg!(dst) = u64::from(reg!(src) == 0),
            Inst::Call { .. } | Inst::Virtual { .. } => unreachable!("`run` makes calls"),
            Inst::New(dst, layout) => {
                let words = match &self.heap.layouts[*layout as usize] {
                    crate::heap::Layout::Fixed { refs, .. } => refs.len(),
                    _ => 0,
                };
                self.reserve(1 + words)?;
                reg!(dst) = self.heap.new_fixed(*layout);
            }
            Inst::Load(dst, object, word) => {
                reg!(dst) = self.heap.words[reg!(object) as usize + 1 + *word as usize];
            }
            Inst::Store(object, word, src) => {
                let at = reg!(object) as usize + 1 + *word as usize;
                self.heap.words[at] = reg!(src);
            }
            Inst::Wide {
                dsts,
                op,
                args,
                site,
            } => {
                let words: Vec<u64> = args.iter().map(|r| reg!(r)).collect();
                let found = crate::wide::apply(*op, &words)
                    .map_err(|n| trap(crate::wide::TRAPS[n], site))?;
                for (dst, word) in dsts.iter().zip(found) {
                    reg!(dst) = word;
                }
            }
            Inst::Compare {
                dst,
                shape,
                op,
                args,
            } => {
                let words: Vec<u64> = args.iter().map(|r| reg!(r)).collect();
                let found = self.heap.compare(&self.program.shapes, *shape, *op, &words);
                reg!(dst) = u64::from(found);
            }
            Inst::RefGet(dst, object, at, word) => {
                let at = reg!(at) as usize + *word as usize;
                reg!(dst) = self.heap.ref_get(reg!(object), at);
            }
            Inst::RefSet(object, at, word, src) => {
                let at = reg!(at) as usize + *word as usize;
                self.heap.ref_set(reg!(object), at, reg!(src));
            }
            Inst::Bytes(dst, id) => {
                let content = &self.program.bytes[*id as usize];
                self.reserve(Heap::NEW_LIST + 1 + content.len().div_ceil(8))?;
                reg!(dst) = self.heap.new_bytes(1, content);
            }
            Inst::NewList(dst, layout) => {
                self.reserve(Heap::NEW_LIST)?;
                reg!(dst) = self.heap.new_list(*layout);
            }
            Inst::Len(dst, list) => reg!(dst) = self.heap.len(reg!(list)) as u64,
            Inst::Each {
                bytes: _,
                dsts,
                list,
                index,
            } => {
                let (list, at) = (reg!(list), reg!(index) as usize);
                for (word, dst) in dsts.iter().enumerate() {
                    reg!(dst) = self.heap.get(list, at, word);
                }
            }
            // Here the start of the bytes is the object that holds them.
            Inst::Open(dst, list) => reg!(dst) = self.heap.data(reg!(list)),
            Inst::Byte { dst, start, index } => {
                reg!(dst) = self.heap.byte_at(reg!(start), reg!(index) as usize);
            }
            Inst::Step(at) => reg!(at) += 1,
            Inst::Get {
                bytes: _,
                dsts,
                list,
                index,
                site,
            } => {
                let (list, index) = (reg!(list), reg!(index));
                let at = self.within(list, index, *site)?;
                for (word, dst) in dsts.iter().enumerate() {
                    reg!(dst) = self.heap.get(list, at, word);
                }
            }
            Inst::Set {
                bytes: _,
                list,
                index,
                srcs,
                site,
            } => {
                let (list, index) = (reg!(list), reg!(index));
                let at = self.within(list, index, *site)?;
                for (word, src) in srcs.iter().enumerate() {
                    self.heap.set(list, at, word, reg!(src));
                }
            }
            Inst::Push(list, srcs) => {
                self.reserve(self.heap.push_needs(reg!(list)))?;
                let list = reg!(list);
                let at = self.heap.len(list);
                self.heap.extend(list);
                for (word, src) in srcs.iter().enumerate() {
                    self.heap.set(list, at, word, reg!(src));
                }
            }
            Inst::Clone(dst, src) => {
                self.reserve(self.heap.clone_needs(reg!(src)))?;
                reg!(dst) = self.heap.deep_clone(reg!(src));
            }
            Inst::BytesEq(dst, a, b) => {
                reg!(dst) = u64::from(self.heap.same_bytes(reg!(a), reg!(b)));
            }
            Inst::Scan {
                dst,
                op,
                list,
                value,
                site,
            } => {
                reg!(dst) = self
                    .heap
                    .scan(*op, reg!(list), reg!(value))
                    .ok_or_else(|| trap("arithmetic overflow", site))?;
            }
            Inst::Emit(shape, regs) => {
                let words: Vec<u64> = regs.iter().map(|r| reg!(r)).collect();
                let text = self.heap.show(&self.program.shapes, *shape, &words);
                if writeln!(self.out, "{text}").is_err() {
                    return Err(trap("cannot write output", &0));
                }
            }
            Inst::Fail(shape, error) => {
                let message = self.heap.show(&self.program.shapes, *shape, &[reg!(error)]);
                return Err(Trap {
                    message,
                    site: 0,
                    calls: Vec::new(),
                    uncaught: true,
                });
            }
            Inst::Native {
                dsts,
                op,
                args,
                site,
            } => {
                let words: Vec<u64> = args.iter().map(|r| reg!(r)).collect();
                let Some(files) = &mut self.files else {
                    return Err(trap("there are no files here", site));
                };
                let outcome = files.run(*op, &mut self.heap, &words);
                if let Outcome::Trap(message) = &outcome {
                    return Err(trap(message, site));
                }
                files.name(&mut self.heap);
                self.reserve(outcome.need())?;
                for (dst, word) in dsts.iter().zip(outcome.write(&mut self.heap)) {
                    reg!(dst) = word;
                }
            }
            Inst::Present(c, name, site) => {
                if reg!(c) == 0 {
                    let name = &self.program.bytes[*name as usize];
                    let name = String::from_utf8_lossy(name);
                    return Err(trap(&format!("there is no `{name}` here"), site));
                }
            }
            Inst::Assert(c, site) => {
                if reg!(c) == 0 {
                    return Err(trap("assertion failed", site));
                }
            }
        }
        Ok(())
    }

    fn within(&self, list: u64, index: u64, site: u32) -> Result<usize, Trap> {
        usize::try_from(index)
            .ok()
            .filter(|at| *at < self.heap.len(list))
            .ok_or_else(|| Trap {
                message: format!("index {index} is out of bounds"),
                site,
                calls: Vec::new(),
                uncaught: false,
            })
    }
}
