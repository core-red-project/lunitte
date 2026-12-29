//! Which functions native code can run on its own, and their machine code.
//! Those are the ones over integers, `bool`, byte strings and lists of those,
//! and structs of integers and `bool`, which are a register per field.
//! Every check the interpreter makes is made here too; to report a failure, the
//! runtime repeats the operation that found it.
//!
//! A byte string or list is memory a function owns, held in one of its locals,
//! or a view of one: an argument, or a second local. Only the owner changes it,
//! and a change ends every view, so a view never sees memory that moved and no
//! difference with copying can show. A function that needs more than that is
//! left to the interpreter.

// As in the interpreter, each instruction reads best as one arm of one `match`.
#![allow(clippy::too_many_lines)]

use crate::{Body, Gen};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, InstBuilder, MemFlags, Value, types};
use cranelift_frontend::Variable;
use cranelift_module::FuncId;
use lunitte_syntax::ast::{BinaryOp, Receiver};
use lunitte_vm::bytecode::{Cast, Op, PUSH, Scalar};
use lunitte_vm::{IntTy, Module, Value as Constant};
use std::collections::{BTreeMap, BTreeSet};

const BYTE: Scalar = Scalar::Int(IntTy {
    bits: 8,
    signed: false,
});
const LENGTH: Scalar = Scalar::Int(IntTy {
    bits: 64,
    signed: false,
});

/// What a local or a place on the stack holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Scalar(Scalar),
    /// A byte string or list in the local `origin`, or a view of it.
    Buffer {
        origin: usize,
        list: bool,
        owner: bool,
    },
    /// One just made, on its way to the local that will own it.
    Fresh {
        list: bool,
        elem: Option<Scalar>,
    },
    /// The values of a tuple `emit` is about to write.
    Tuple,
    /// A plain struct: a value of its own, or (`view`) what a local holds.
    Struct {
        ty: u32,
        view: Option<usize>,
    },
}

/// What is in the locals and on the stack before an instruction.
#[derive(Debug, Clone, PartialEq)]
struct State {
    locals: Vec<Option<Kind>>,
    stack: Vec<Option<Kind>>,
}

impl State {
    fn pop(&mut self) -> Option<Kind> {
        self.stack.pop()?
    }

    fn scalar(&mut self) -> Option<Scalar> {
        match self.pop()? {
            Kind::Scalar(t) => Some(t),
            _ => None,
        }
    }

    /// Ends every view of what `origin` owns.
    fn end_views(&mut self, origin: usize) {
        for kind in self.locals.iter_mut().chain(&mut self.stack) {
            if matches!(kind, Some(Kind::Buffer { origin: o, owner: false, .. }) if *o == origin)
                || matches!(kind, Some(Kind::Struct { view: Some(o), .. }) if *o == origin)
            {
                *kind = None;
            }
        }
    }
}

/// What is known to be in a buffer.
enum Elem {
    Unknown,
    Of(Scalar),
}

/// What the flow of a function says about it.
pub(crate) struct Flow {
    /// The state before every instruction that can run.
    states: BTreeMap<usize, State>,
    /// What the buffer a local owns or was given holds.
    elems: BTreeMap<usize, Scalar>,
}

/// `None` for a function that needs the runtime.
pub(crate) fn analyze(module: &Module) -> Vec<Option<Flow>> {
    let mut eligible: Vec<bool> = module
        .functions
        .iter()
        .map(|f| f.scalar.is_some())
        .collect();
    loop {
        let flows: Vec<Option<Flow>> = (0..module.functions.len())
            .map(|at| eligible[at].then(|| flow(module, at, &eligible)).flatten())
            .collect();
        // Losing one function can disqualify its callers.
        let next: Vec<bool> = flows.iter().map(Option::is_some).collect();
        if next == eligible {
            return flows;
        }
        eligible = next;
    }
}

struct Check<'a> {
    module: &'a Module,
    eligible: &'a [bool],
    code: &'a [Op],
    ret: Scalar,
    receiver: Option<Receiver>,
    elems: BTreeMap<usize, Scalar>,
    /// Instructions that read from a list nothing is known to be in yet.
    blind: BTreeSet<usize>,
}

fn flow(module: &Module, at: usize, eligible: &[bool]) -> Option<Flow> {
    let f = &module.functions[at];
    let (params, ret) = f.scalar.as_ref()?;
    let mut locals = vec![None; f.locals as usize];
    let mut elems = BTreeMap::new();
    for (slot, (local, ty)) in locals.iter_mut().zip(params).enumerate() {
        *local = Some(if *ty == Scalar::Bytes {
            elems.insert(slot, BYTE);
            Kind::Buffer {
                origin: slot,
                list: false,
                owner: false,
            }
        } else {
            held(*ty)
        });
    }
    let start = State {
        locals,
        stack: Vec::new(),
    };
    let mut check = Check {
        module,
        eligible,
        code: &f.code,
        ret: *ret,
        receiver: f.receiver,
        elems,
        blind: BTreeSet::new(),
    };
    // What a list holds may be learned after it is read: then start over.
    loop {
        let known = check.elems.len();
        check.blind.clear();
        let states = check.states(start.clone())?;
        if check.elems.len() == known {
            let elems = check.elems;
            return check.blind.is_empty().then_some(Flow { states, elems });
        }
    }
}

/// What a parameter or a result of type `ty` is once a function has it.
fn held(ty: Scalar) -> Kind {
    match ty {
        Scalar::Struct(ty) => Kind::Struct { ty, view: None },
        other => Kind::Scalar(other),
    }
}

/// The fields of the plain struct `ty`.
fn fields(module: &Module, ty: u32) -> &[Scalar] {
    module.types[ty as usize].plain.as_deref().unwrap_or(&[])
}

impl Check<'_> {
    fn states(&mut self, start: State) -> Option<BTreeMap<usize, State>> {
        let mut states = BTreeMap::from([(0, start)]);
        let mut pending = vec![0];
        while let Some(pc) = pending.pop() {
            let mut state = states.get(&pc)?.clone();
            let op = *self.code.get(pc)?;
            let successors = self.effect(pc, op, &mut state)?;
            for (branch, next) in successors.into_iter().enumerate() {
                let Some(next) = next else {
                    continue;
                };
                // The way out of a loop has no item on the stack.
                if matches!(op, Op::Next { .. }) && branch == 1 {
                    state.stack.pop();
                }
                let merged = match states.get(&next) {
                    None => state.clone(),
                    Some(old) => {
                        if old.stack.len() != state.stack.len() {
                            return None;
                        }
                        let join = |a: &[Option<Kind>], b: &[Option<Kind>]| {
                            let pairs = a.iter().zip(b);
                            pairs.map(|(a, b)| if a == b { *a } else { None }).collect()
                        };
                        State {
                            locals: join(&old.locals, &state.locals),
                            stack: join(&old.stack, &state.stack),
                        }
                    }
                };
                if states.get(&next) != Some(&merged) {
                    states.insert(next, merged);
                    pending.push(next);
                }
            }
        }
        Some(states)
    }

    fn read(&self, x: Operand, state: &mut State) -> Option<Kind> {
        match x {
            Operand::Pop => state.pop(),
            // Reading a local that owns gives a view of it.
            Operand::Local(at) => match (*state.locals.get(at)?)? {
                Kind::Buffer { origin, list, .. } => Some(Kind::Buffer {
                    origin,
                    list,
                    owner: false,
                }),
                Kind::Struct { ty, .. } => Some(Kind::Struct { ty, view: Some(at) }),
                other => Some(other),
            },
            Operand::Const(at) => match self.module.consts.get(at)? {
                Constant::Bytes(_) => Some(Kind::Fresh {
                    list: false,
                    elem: Some(BYTE),
                }),
                other => Scalar::of(other).map(Kind::Scalar),
            },
        }
    }

    fn scalar(&self, x: Operand, state: &mut State) -> Option<Scalar> {
        match self.read(x, state)? {
            Kind::Scalar(t) => Some(t),
            _ => None,
        }
    }

    /// Records what the buffer of `origin` holds; all of it is of one type.
    fn learn(&mut self, origin: usize, elem: Scalar) -> Option<()> {
        (*self.elems.entry(origin).or_insert(elem) == elem).then_some(())
    }

    fn assign(&mut self, state: &mut State, local: usize, kind: Kind) -> Option<()> {
        match kind {
            // Two names for one struct: the compiler copies before it stores.
            Kind::Struct { view: Some(_), .. } => return None,
            Kind::Struct { .. } => state.end_views(local),
            _ => {}
        }
        let kind = if let Kind::Fresh { list, elem } = kind {
            state.end_views(local);
            if let Some(elem) = elem {
                self.learn(local, elem)?;
            }
            Kind::Buffer {
                origin: local,
                list,
                owner: true,
            }
        } else {
            kind
        };
        *state.locals.get_mut(local)? = Some(kind);
        Some(())
    }

    fn store(&mut self, state: &mut State, dst: u16, kind: Kind) -> Option<()> {
        if dst == PUSH {
            state.stack.push(Some(kind));
            Some(())
        } else {
            self.assign(state, dst as usize, kind)
        }
    }

    /// The type of an element of `buffer`; `Some(Elem::Unknown)` when nothing is
    /// known to be in it yet.
    fn elem(&mut self, pc: usize, buffer: Kind) -> Option<Elem> {
        let Kind::Buffer { origin, .. } = buffer else {
            return None;
        };
        let elem = self.elems.get(&origin).copied();
        Some(elem.map_or_else(
            || {
                self.blind.insert(pc);
                Elem::Unknown
            },
            Elem::Of,
        ))
    }

    /// Puts `elem` into the buffer the local `at` owns.
    fn change(&mut self, state: &mut State, at: usize, elem: Scalar) -> Option<()> {
        let Some(Kind::Buffer {
            origin,
            list,
            owner: true,
        }) = *state.locals.get(at)?
        else {
            return None;
        };
        if !list && elem != BYTE {
            return None;
        }
        self.learn(origin, elem)?;
        state.end_views(origin);
        Some(())
    }

    fn call(&self, state: &mut State, function: u32, args: usize) -> Option<()> {
        let callee = &self.module.functions[function as usize];
        let (params, ret) = callee.scalar.as_ref()?;
        let from = state.stack.len().checked_sub(args)?;
        if params.len() != args || !self.eligible[function as usize] {
            return None;
        }
        for (n, (param, arg)) in params.iter().zip(state.stack.drain(from..)).enumerate() {
            let fits = match arg? {
                Kind::Scalar(t) => t == *param,
                Kind::Buffer { list, .. } => !list && *param == Scalar::Bytes,
                // Only `self` may be what the caller holds: the rest are copies.
                Kind::Struct { ty, view } => {
                    *param == Scalar::Struct(ty)
                        && (view.is_none() || (n == 0 && callee.receiver.is_some()))
                }
                _ => false,
            };
            if !fits {
                return None;
            }
        }
        state.stack.push(Some(held(*ret)));
        Some(())
    }

    /// Whether `kind` is what this function returns, and may leave it.
    fn returns(&self, kind: Kind) -> bool {
        match kind {
            Kind::Scalar(t) => t == self.ret,
            // A borrowed `self` stays the caller's: returning it would share it.
            Kind::Struct { ty, view } => {
                let lent = matches!(self.receiver, Some(Receiver::Ref | Receiver::RefMut));
                self.ret == Scalar::Struct(ty) && !(lent && view == Some(0))
            }
            _ => false,
        }
    }

    /// Applies `op` to `state` and says where it can go. `None` if it needs the
    /// runtime.
    fn effect(&mut self, pc: usize, op: Op, state: &mut State) -> Option<[Option<usize>; 2]> {
        let next = [Some(pc + 1), None];
        let stop = [None, None];
        let pop = Operand::Pop;
        let push = |state: &mut State, t: Scalar| state.stack.push(Some(Kind::Scalar(t)));
        match op {
            Op::Const(k) => {
                let kind = self.read(Operand::Const(k as usize), state)?;
                state.stack.push(Some(kind));
            }
            Op::Pop => {
                if !matches!(state.pop()?, Kind::Scalar(_) | Kind::Struct { .. }) {
                    return None;
                }
            }
            Op::Load(s) => {
                let kind = self.read(Operand::Local(s as usize), state)?;
                state.stack.push(Some(kind));
            }
            Op::Store(s) => {
                let kind = state.pop()?;
                self.assign(state, s as usize, kind)?;
            }
            Op::Move { src, dst } => {
                let kind = self.read(Operand::of(src), state)?;
                self.store(state, dst, kind)?;
            }
            // A view will do for a copy: nothing changes what it sees.
            Op::Copy => match state.stack.last_mut()? {
                Some(Kind::Scalar(_) | Kind::Buffer { owner: false, .. }) => {}
                Some(Kind::Struct { view, .. }) => *view = None,
                _ => return None,
            },
            // A move out of a temporary.
            Op::Take(s) => {
                let Some(kind @ (Kind::Scalar(_) | Kind::Struct { .. })) =
                    *state.locals.get(s as usize)?
                else {
                    return None;
                };
                state.stack.push(Some(kind));
            }
            Op::Struct(t, n) => {
                let wanted = self.module.types[t as usize].plain.as_deref()?;
                if wanted.len() != n as usize {
                    return None;
                }
                for field in wanted.iter().rev() {
                    if state.scalar()? != *field {
                        return None;
                    }
                }
                state.stack.push(Some(Kind::Struct { ty: t, view: None }));
            }
            Op::GetField(at) => {
                let Kind::Struct { ty, .. } = state.pop()? else {
                    return None;
                };
                push(state, *fields(self.module, ty).get(at as usize)?);
            }
            Op::FieldL { local, field } => {
                let Kind::Struct { ty, .. } = (*state.locals.get(local as usize)?)? else {
                    return None;
                };
                push(state, *fields(self.module, ty).get(field as usize)?);
            }
            Op::SetField(at) => {
                let value = state.scalar()?;
                // Changing a temporary would be lost.
                let Kind::Struct { ty, view: Some(_) } = state.pop()? else {
                    return None;
                };
                if *fields(self.module, ty).get(at as usize)? != value {
                    return None;
                }
            }
            Op::Not => {
                if state.scalar()? != Scalar::Bool {
                    return None;
                }
                push(state, Scalar::Bool);
            }
            Op::Neg | Op::BitNot => {
                let t = integer(state.scalar())?;
                push(state, Scalar::Int(t));
            }
            Op::Cast(Cast::Int(to)) => {
                integer(state.scalar())?;
                let to = integer(Some(Scalar::Int(to)))?;
                push(state, Scalar::Int(to));
            }
            Op::CastTo { src, to, dst } => {
                integer(self.scalar(Operand::of(src), state))?;
                let to = integer(Some(Scalar::Int(to)))?;
                self.store(state, dst, Kind::Scalar(Scalar::Int(to)))?;
            }
            Op::Binary(op) => {
                let b = state.scalar()?;
                let a = state.scalar()?;
                push(state, result_of(op, a, b)?);
            }
            Op::Bin { op, a, b, dst } => {
                let b = self.scalar(Operand::of(b), state)?;
                let a = self.scalar(Operand::of(a), state)?;
                self.store(state, dst, Kind::Scalar(result_of(op, a, b)?))?;
            }
            Op::Array(n) => {
                let mut elem = None;
                for _ in 0..n {
                    let t = state.scalar()?;
                    if elem.is_some_and(|e| e != t) {
                        return None;
                    }
                    elem = Some(t);
                }
                state.stack.push(Some(Kind::Fresh { list: true, elem }));
            }
            Op::Bytes(n) => {
                for _ in 0..n {
                    if state.scalar()? != BYTE {
                        return None;
                    }
                }
                let elem = Some(BYTE);
                state.stack.push(Some(Kind::Fresh { list: false, elem }));
            }
            Op::PushLocal(s) => {
                let t = state.scalar()?;
                self.change(state, s as usize, t)?;
            }
            Op::SetLocal(s) => {
                integer(state.scalar())?;
                let t = state.scalar()?;
                self.change(state, s as usize, t)?;
            }
            Op::IndexL { list, at, dst } => {
                integer(self.scalar(Operand::of(at), state))?;
                let buffer = self.read(Operand::Local(list as usize), state)?;
                let Elem::Of(elem) = self.elem(pc, buffer)? else {
                    return Some(stop);
                };
                self.store(state, dst, Kind::Scalar(elem))?;
            }
            Op::Index { catch: false } => {
                integer(state.scalar())?;
                let buffer = state.pop()?;
                let Elem::Of(elem) = self.elem(pc, buffer)? else {
                    return Some(stop);
                };
                push(state, elem);
            }
            Op::Method {
                name,
                args: 0,
                catch: false,
            } => {
                let name = &*self.module.names[name as usize];
                let buffer = matches!(state.pop()?, Kind::Buffer { .. });
                if !(buffer && (name == "len" || name == "count")) {
                    return None;
                }
                push(state, LENGTH);
            }
            Op::Next {
                source,
                index,
                exit,
            } => {
                integer(self.scalar(Operand::Local(index as usize), state))?;
                let buffer = self.read(Operand::Local(source as usize), state)?;
                let Elem::Of(elem) = self.elem(pc, buffer)? else {
                    // Nothing is in it: only the way out can be taken.
                    push(state, Scalar::Void);
                    return Some([None, Some(exit as usize)]);
                };
                push(state, elem);
                return Some([Some(pc + 1), Some(exit as usize)]);
            }
            Op::Tuple(n) => {
                // Only to write it: a tuple is not kept.
                if !matches!(self.code.get(pc + 1), Some(Op::Emit)) {
                    return None;
                }
                for _ in 0..n {
                    state.scalar()?;
                }
                state.stack.push(Some(Kind::Tuple));
            }
            Op::Emit => {
                if !matches!(state.pop()?, Kind::Scalar(_) | Kind::Tuple) {
                    return None;
                }
            }
            Op::Jump(to) => return Some([Some(to as usize), None]),
            Op::JumpIfFalse(to) => {
                if state.scalar()? != Scalar::Bool {
                    return None;
                }
                return Some([Some(pc + 1), Some(to as usize)]);
            }
            Op::Branch { op, a, b, to } => {
                let b = self.scalar(Operand::of(b), state)?;
                let a = self.scalar(Operand::of(a), state)?;
                if result_of(op, a, b)? != Scalar::Bool {
                    return None;
                }
                return Some([Some(pc + 1), Some(to as usize)]);
            }
            Op::Step {
                local,
                by,
                limit,
                body,
                ..
            } => {
                integer(self.scalar(Operand::Const(by as usize), state))?;
                integer(self.scalar(Operand::of(limit), state))?;
                integer(self.scalar(Operand::Local(local as usize), state))?;
                return Some([Some(body as usize), Some(pc + 2)]);
            }
            Op::Call {
                function,
                args,
                catch: false,
            } => self.call(state, function, args as usize)?,
            Op::CallBin { op, a, b, function } => {
                let b = self.scalar(Operand::of(b), state)?;
                let a = self.scalar(Operand::of(a), state)?;
                push(state, result_of(op, a, b)?);
                self.call(state, function, 1)?;
            }
            Op::Return => {
                let kind = self.read(pop, state)?;
                return self.returns(kind).then_some(stop);
            }
            Op::ReturnLocal(s) => {
                let kind = self.read(Operand::Local(s as usize), state)?;
                return self.returns(kind).then_some(stop);
            }
            Op::ReturnBin { op, a, b } => {
                let b = self.scalar(Operand::of(b), state)?;
                let a = self.scalar(Operand::of(a), state)?;
                return (result_of(op, a, b)? == self.ret).then_some(stop);
            }
            _ => return None,
        }
        Some(next)
    }
}

/// What an operand names.
#[derive(Clone, Copy)]
enum Operand {
    Pop,
    Local(usize),
    Const(usize),
}

impl Operand {
    fn of(x: u16) -> Self {
        // The encoding `fuse` produces.
        match x {
            u16::MAX => Self::Pop,
            x if x & 0x8000 == 0 => Self::Local(x as usize),
            x => Self::Const((x ^ 0x8000) as usize),
        }
    }
}

fn integer(ty: Option<Scalar>) -> Option<IntTy> {
    match ty? {
        Scalar::Int(t) if t.bits <= 64 => Some(t),
        _ => None,
    }
}

fn result_of(op: BinaryOp, a: Scalar, b: Scalar) -> Option<Scalar> {
    use BinaryOp as O;
    let ints = integer(Some(a)).is_some() && integer(Some(b)).is_some();
    match op {
        O::Add
        | O::Sub
        | O::Mul
        | O::Div
        | O::Rem
        | O::BitAnd
        | O::BitOr
        | O::BitXor
        | O::Shl
        | O::Shr => ints.then_some(a),
        O::Eq | O::Ne => (ints || (a == Scalar::Bool && b == Scalar::Bool)).then_some(Scalar::Bool),
        O::Lt | O::Le | O::Gt | O::Ge => ints.then_some(Scalar::Bool),
        O::And | O::Or | O::Same => None,
    }
}

/// One value and its type.
type Typed = (Value, Scalar);

/// A buffer as registers: address, length and room.
type Parts = [Value; 3];

/// A value being moved: a number, a buffer or a struct.
#[derive(Clone)]
enum Item {
    Scalar(Typed),
    Buffer(Parts, Kind),
    /// The fields, left empty by a view: they are read where they are.
    Struct(Vec<Value>, Kind),
}

/// The variables behind a local or a place on the stack.
#[derive(Clone)]
struct Slot {
    value: Variable,
    parts: [Variable; 3],
    fields: Vec<Variable>,
}

struct Emit<'e, 'a, 'b> {
    body: &'e mut Body<'a, 'b>,
    module: &'e Module,
    code: &'e [Op],
    calls: &'e [Option<FuncId>],
    locals: Vec<Slot>,
    stack: Vec<Slot>,
    /// The memory each local is responsible for freeing, null at first.
    owned: Vec<Variable>,
    elems: &'e BTreeMap<usize, Scalar>,
    /// The types at the instruction being emitted.
    state: State,
    /// How many registers this function gives back, the failure flag aside.
    returns: usize,
    function: usize,
    pc: usize,
}

impl Emit<'_, '_, '_> {
    fn top(&self) -> Slot {
        self.stack[self.state.stack.len()].clone()
    }

    fn read_vars(&mut self, vars: &[Variable]) -> Vec<Value> {
        vars.iter().map(|v| self.body.b.use_var(*v)).collect()
    }

    fn write_vars(&mut self, vars: &[Variable], values: &[Value]) {
        for (var, v) in vars.iter().zip(values) {
            self.body.b.def_var(*var, *v);
        }
    }

    /// The fields of a struct, wherever they are.
    fn fields_of(&mut self, values: Vec<Value>, kind: Kind) -> Vec<Value> {
        let Kind::Struct {
            ty,
            view: Some(origin),
        } = kind
        else {
            return values;
        };
        let vars = self.locals[origin].fields[..fields(self.module, ty).len()].to_vec();
        self.read_vars(&vars)
    }

    fn load(&mut self, slot: &Slot, kind: Option<Kind>) -> Item {
        match kind {
            Some(Kind::Scalar(t)) => Item::Scalar((self.body.b.use_var(slot.value), t)),
            Some(kind @ Kind::Struct { ty, view }) => {
                let count = if view.is_some() {
                    0
                } else {
                    fields(self.module, ty).len()
                };
                Item::Struct(self.read_vars(&slot.fields[..count]), kind)
            }
            Some(kind) => {
                let parts = slot.parts.map(|v| self.body.b.use_var(v));
                Item::Buffer(parts, kind)
            }
            None => Item::Scalar((self.body.int(0), Scalar::Bool)),
        }
    }

    fn keep(&mut self, slot: &Slot, item: &Item) {
        match item {
            Item::Scalar((v, _)) => self.body.b.def_var(slot.value, *v),
            Item::Buffer(parts, _) => self.write_vars(&slot.parts, parts),
            Item::Struct(values, _) => self.write_vars(&slot.fields, values),
        }
    }

    fn pop_item(&mut self) -> Item {
        let kind = self.state.stack.pop().flatten();
        let top = self.top();
        self.load(&top, kind)
    }

    fn pop(&mut self) -> Typed {
        match self.pop_item() {
            Item::Scalar(t) => t,
            // `flow` rejects a buffer where a number goes.
            Item::Buffer(parts, _) => (parts[0], Scalar::Bool),
            Item::Struct(..) => (self.body.int(0), Scalar::Bool),
        }
    }

    fn item(&mut self, x: Operand) -> Item {
        match x {
            Operand::Pop => self.pop_item(),
            Operand::Local(at) => {
                let kind = match self.state.locals[at] {
                    Some(Kind::Buffer { origin, list, .. }) => Some(Kind::Buffer {
                        origin,
                        list,
                        owner: false,
                    }),
                    Some(Kind::Struct { ty, .. }) => Some(Kind::Struct { ty, view: Some(at) }),
                    other => other,
                };
                let slot = self.locals[at].clone();
                self.load(&slot, kind)
            }
            Operand::Const(at) => {
                let module = self.module;
                match &module.consts[at] {
                    Constant::Bytes(bytes) => {
                        let values: Vec<Value> =
                            bytes.iter().map(|b| self.body.int(i64::from(*b))).collect();
                        self.make(false, &values)
                    }
                    other => {
                        let ty = Scalar::of(other).unwrap_or(Scalar::Bool);
                        let bits = match other {
                            Constant::Int(v, _) => *v,
                            Constant::Bool(b) => i64::from(*b),
                            _ => 0,
                        };
                        Item::Scalar((self.body.int(bits), ty))
                    }
                }
            }
        }
    }

    fn operand(&mut self, x: Operand) -> Typed {
        match self.item(x) {
            Item::Scalar(t) => t,
            Item::Buffer(parts, _) => (parts[0], Scalar::Bool),
            Item::Struct(..) => (self.body.int(0), Scalar::Bool),
        }
    }

    fn push_item(&mut self, item: &Item) {
        let kind = match *item {
            Item::Scalar((_, t)) => Kind::Scalar(t),
            Item::Buffer(_, kind) | Item::Struct(_, kind) => kind,
        };
        let top = self.top();
        self.keep(&top, item);
        self.state.stack.push(Some(kind));
    }

    fn push(&mut self, value: Typed) {
        self.push_item(&Item::Scalar(value));
    }

    fn set_item(&mut self, local: usize, item: &Item) {
        let kind = match *item {
            Item::Scalar((_, t)) => Kind::Scalar(t),
            Item::Buffer(parts, Kind::Fresh { list, .. }) => {
                // The local takes charge of it.
                self.body.b.def_var(self.owned[local], parts[0]);
                self.state.end_views(local);
                Kind::Buffer {
                    origin: local,
                    list,
                    owner: true,
                }
            }
            Item::Buffer(_, kind) => kind,
            Item::Struct(_, kind) => {
                self.state.end_views(local);
                kind
            }
        };
        let slot = self.locals[local].clone();
        self.keep(&slot, item);
        self.state.locals[local] = Some(kind);
    }

    fn set(&mut self, local: usize, value: Typed) {
        self.set_item(local, &Item::Scalar(value));
    }

    fn put_item(&mut self, dst: u16, item: &Item) {
        if dst == PUSH {
            self.push_item(item);
        } else {
            self.set_item(dst as usize, item);
        }
    }

    fn put(&mut self, dst: u16, value: Typed) {
        self.put_item(dst, &Item::Scalar(value));
    }

    /// `realloc`, which ends the program when there is no memory left.
    fn resize(&mut self, old: Value, bytes: Value) -> Value {
        let new = self.body.rt("realloc", &[old, bytes]).unwrap_or(old);
        let got = self.body.b.ins().icmp_imm(IntCC::NotEqual, new, 0);
        let empty = self.body.unless(got);
        let after = self.body.b.current_block();
        self.body.b.switch_to_block(empty);
        self.body.rt("abort", &[]);
        self.give_up();
        if let Some(after) = after {
            self.body.b.switch_to_block(after);
        }
        new
    }

    /// A buffer holding `values`, in the memory the instruction's destination
    /// already had, if it had any.
    fn make(&mut self, list: bool, values: &[Value]) -> Item {
        let elem = None;
        let size = if list { 8 } else { 1 };
        let room = values.len().max(8);
        let old = match self.destination() {
            Some(local) => self.body.b.use_var(self.owned[local]),
            None => self.body.int(0),
        };
        let bytes = self.body.index(room * size);
        let at = self.resize(old, bytes);
        for (n, v) in values.iter().enumerate() {
            let offset = i32::try_from(n * size).unwrap_or(i32::MAX);
            if list {
                self.body.b.ins().store(MemFlags::new(), *v, at, offset);
            } else {
                self.body.b.ins().istore8(MemFlags::new(), *v, at, offset);
            }
        }
        let (len, cap) = (self.body.index(values.len()), self.body.index(room));
        Item::Buffer([at, len, cap], Kind::Fresh { list, elem })
    }

    /// The local that takes what this instruction makes.
    fn destination(&self) -> Option<usize> {
        match self.code[self.pc] {
            Op::Move { dst, .. } if dst != PUSH => Some(dst as usize),
            // Made on the stack: the next instruction stores it.
            _ => match self.code.get(self.pc + 1) {
                Some(Op::Store(s)) => Some(*s as usize),
                _ => None,
            },
        }
    }

    /// Where the element `index` of a buffer is, after checking that it is one.
    fn element(&mut self, parts: Parts, list: bool, index: Typed) -> Value {
        // A negative index is a huge one.
        let out = self
            .body
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index.0, parts[1]);
        self.check(out, index, index);
        self.address(parts[0], list, index.0)
    }

    fn address(&mut self, at: Value, list: bool, index: Value) -> Value {
        let offset = if list {
            self.body.b.ins().ishl_imm(index, 3)
        } else {
            index
        };
        self.body.b.ins().iadd(at, offset)
    }

    fn read_at(&mut self, at: Value, list: bool, origin: usize) -> Typed {
        let ty = self.elems.get(&origin).copied().unwrap_or(Scalar::Void);
        let flags = MemFlags::new();
        let value = if list {
            self.body.b.ins().load(types::I64, flags, at, 0)
        } else {
            self.body.b.ins().uload8(types::I64, flags, at, 0)
        };
        (value, ty)
    }

    fn write_at(&mut self, at: Value, list: bool, value: Value) {
        if list {
            self.body.b.ins().store(MemFlags::new(), value, at, 0);
        } else {
            self.body.b.ins().istore8(MemFlags::new(), value, at, 0);
        }
    }

    /// The buffer the local `at` owns, and whether it is a list.
    fn owner(&mut self, at: usize) -> (Parts, bool) {
        let parts = self.locals[at].parts.map(|v| self.body.b.use_var(v));
        let list = matches!(self.state.locals[at], Some(Kind::Buffer { list: true, .. }));
        (parts, list)
    }

    fn append(&mut self, local: usize, value: Value) {
        let ([at, len, cap], list) = self.owner(local);
        let slot = self.locals[local].clone();
        let full = self.body.b.ins().icmp(IntCC::Equal, len, cap);
        let (grow, ready) = (self.body.b.create_block(), self.body.b.create_block());
        self.body.b.ins().brif(full, grow, &[], ready, &[]);
        self.body.b.switch_to_block(grow);
        // Never zero: `make` leaves room for eight.
        let room = self.body.b.ins().ishl_imm(cap, 1);
        let bytes = if list {
            self.body.b.ins().ishl_imm(room, 3)
        } else {
            room
        };
        let moved = self.resize(at, bytes);
        self.body.b.def_var(slot.parts[0], moved);
        self.body.b.def_var(slot.parts[2], room);
        self.body.b.def_var(self.owned[local], moved);
        self.body.b.ins().jump(ready, &[]);
        self.body.b.switch_to_block(ready);
        let at = self.body.b.use_var(slot.parts[0]);
        let end = self.address(at, list, len);
        self.write_at(end, list, value);
        let longer = self.body.b.ins().iadd_imm(len, 1);
        self.body.b.def_var(slot.parts[1], longer);
    }

    /// Hands a value to what `emit` writes next.
    fn hand(&mut self, value: Typed) {
        let code = self.body.int(i64::from(value.1.code()));
        self.body.rt("lrt_item", &[code, value.0]);
    }

    /// Returns with the failure flag set.
    fn give_up(&mut self) {
        let mut values = vec![self.body.int(0); self.returns];
        values.push(self.body.int(1));
        self.body.b.ins().return_(&values);
    }

    /// Stops the function when `bad` holds.
    fn check(&mut self, bad: Value, a: Typed, b: Typed) {
        let (failed, good) = (self.body.b.create_block(), self.body.b.create_block());
        self.body.b.ins().brif(bad, failed, &[], good, &[]);
        self.body.b.set_cold_block(failed);
        self.body.b.switch_to_block(good);
        let after = self.body.b.current_block();
        self.body.b.switch_to_block(failed);
        let values = [
            self.body.index(self.function),
            self.body.index(self.pc),
            self.body.int(i64::from(a.1.code())),
            a.0,
            self.body.int(i64::from(b.1.code())),
            b.0,
        ];
        self.body.rt("lrt_fault", &values);
        self.give_up();
        if let Some(after) = after {
            self.body.b.switch_to_block(after);
        }
    }

    /// `v` cut to the width of `t`, with its sign extended or cleared.
    fn narrow(&mut self, v: Value, t: IntTy) -> Value {
        let spare = i64::from(64 - t.bits.min(64));
        if spare == 0 {
            return v;
        }
        let up = self.body.b.ins().ishl_imm(v, spare);
        if t.signed {
            self.body.b.ins().sshr_imm(up, spare)
        } else {
            self.body.b.ins().ushr_imm(up, spare)
        }
    }

    fn compare(&mut self, op: BinaryOp, a: Typed, b: Typed) -> Value {
        use BinaryOp as O;
        let signed = matches!(a.1, Scalar::Int(t) if t.signed);
        let code = match (op, signed) {
            (O::Eq, _) => IntCC::Equal,
            (O::Ne, _) => IntCC::NotEqual,
            (O::Lt, true) => IntCC::SignedLessThan,
            (O::Lt, false) => IntCC::UnsignedLessThan,
            (O::Le, true) => IntCC::SignedLessThanOrEqual,
            (O::Le, false) => IntCC::UnsignedLessThanOrEqual,
            (O::Gt, true) => IntCC::SignedGreaterThan,
            (O::Gt, false) => IntCC::UnsignedGreaterThan,
            (_, true) => IntCC::SignedGreaterThanOrEqual,
            (_, false) => IntCC::UnsignedGreaterThanOrEqual,
        };
        let flag = self.body.b.ins().icmp(code, a.0, b.0);
        self.body.b.ins().uextend(types::I64, flag)
    }

    // `a`, `b` for operands and `x`, `y` for their registers.
    #[allow(clippy::many_single_char_names)]
    fn binary(&mut self, op: BinaryOp, a: Typed, b: Typed) -> Typed {
        use BinaryOp as O;
        let Scalar::Int(t) = a.1 else {
            return (self.compare(op, a, b), Scalar::Bool);
        };
        let (x, y) = (a.0, b.0);
        let value = match op {
            O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::And | O::Or | O::Same => {
                return (self.compare(op, a, b), Scalar::Bool);
            }
            O::Add | O::Sub | O::Mul => {
                let ins = self.body.b.ins();
                let (r, overflow) = match (op, t.signed) {
                    (O::Add, true) => ins.sadd_overflow(x, y),
                    (O::Add, false) => ins.uadd_overflow(x, y),
                    (O::Sub, true) => ins.ssub_overflow(x, y),
                    (O::Sub, false) => ins.usub_overflow(x, y),
                    (_, true) => ins.smul_overflow(x, y),
                    (_, false) => ins.umul_overflow(x, y),
                };
                self.check(overflow, a, b);
                // A 64-bit result that did not overflow fits.
                if t.bits < 64 {
                    let cut = self.narrow(r, t);
                    let outside = self.body.b.ins().icmp(IntCC::NotEqual, cut, r);
                    self.check(outside, a, b);
                }
                r
            }
            O::Div | O::Rem => {
                let zero = self.body.b.ins().icmp_imm(IntCC::Equal, y, 0);
                self.check(zero, a, b);
                if !t.signed {
                    if op == O::Div {
                        self.body.b.ins().udiv(x, y)
                    } else {
                        self.body.b.ins().urem(x, y)
                    }
                } else if op == O::Div {
                    let low = self.body.b.ins().icmp_imm(IntCC::Equal, x, i64::MIN);
                    let minus = self.body.b.ins().icmp_imm(IntCC::Equal, y, -1);
                    let both = self.body.b.ins().band(low, minus);
                    self.check(both, a, b);
                    let r = self.body.b.ins().sdiv(x, y);
                    let cut = self.narrow(r, t);
                    let outside = self.body.b.ins().icmp(IntCC::NotEqual, cut, r);
                    self.check(outside, a, b);
                    r
                } else {
                    // `x % -1` is 0, and the machine may fault on it.
                    let minus = self.body.b.ins().icmp_imm(IntCC::Equal, y, -1);
                    let one = self.body.int(1);
                    let safe = self.body.b.ins().select(minus, one, y);
                    self.body.b.ins().srem(x, safe)
                }
            }
            O::BitAnd => self.body.b.ins().band(x, y),
            O::BitOr => self.body.b.ins().bor(x, y),
            O::BitXor => self.body.b.ins().bxor(x, y),
            O::Shl | O::Shr => {
                let wide = self.body.b.ins().icmp_imm(
                    IntCC::UnsignedGreaterThanOrEqual,
                    y,
                    i64::from(t.bits),
                );
                self.check(wide, a, b);
                if op == O::Shl {
                    let r = self.body.b.ins().ishl(x, y);
                    self.narrow(r, t)
                } else if t.signed {
                    self.body.b.ins().sshr(x, y)
                } else {
                    self.body.b.ins().ushr(x, y)
                }
            }
        };
        (value, a.1)
    }

    fn cast(&mut self, a: Typed, to: IntTy) -> Typed {
        let Scalar::Int(from) = a.1 else {
            return a;
        };
        let x = a.0;
        // The bits above what `to` can hold, which must all be zero.
        let above = i64::from(to.bits) - i64::from(to.signed);
        let bad = if from.signed && to.signed {
            let cut = self.narrow(x, to);
            Some(self.body.b.ins().icmp(IntCC::NotEqual, cut, x))
        } else {
            let negative = from
                .signed
                .then(|| self.body.b.ins().icmp_imm(IntCC::SignedLessThan, x, 0));
            let large = (above < 64).then(|| {
                let rest = self.body.b.ins().ushr_imm(x, above);
                self.body.b.ins().icmp_imm(IntCC::NotEqual, rest, 0)
            });
            match (negative, large) {
                (Some(n), Some(l)) => Some(self.body.b.ins().bor(n, l)),
                (n, l) => n.or(l),
            }
        };
        if let Some(bad) = bad {
            self.check(bad, a, a);
        }
        (x, Scalar::Int(to))
    }

    /// Calls a compiled function on the `args` values at the top of the stack.
    fn invoke(&mut self, function: usize, args: usize, depth: Value) {
        let limit = i64::try_from(lunitte_vm::native_depth()).unwrap_or(0);
        let room = self
            .body
            .b
            .ins()
            .icmp_imm(IntCC::SignedLessThan, depth, limit);
        let deep = self.body.unless(room);
        let after = self.body.b.current_block();
        self.body.b.switch_to_block(deep);
        let (at, pc, none) = (
            self.body.index(self.function),
            self.body.index(self.pc),
            self.body.int(-1),
        );
        self.body.rt("lrt_fault", &[at, pc, none, none, none, none]);
        self.give_up();
        if let Some(after) = after {
            self.body.b.switch_to_block(after);
        }
        let mut values = vec![self.body.b.ins().iadd_imm(depth, 1)];
        let from = self.state.stack.len() - args;
        for n in from..self.state.stack.len() {
            let slot = self.stack[n].clone();
            match self.load(&slot, self.state.stack[n]) {
                Item::Scalar((v, _)) => values.push(v),
                Item::Buffer(parts, _) => values.extend([parts[0], parts[1]]),
                Item::Struct(own, kind) => values.extend(self.fields_of(own, kind)),
            }
        }
        let module = self.module;
        let callee = &module.functions[function];
        // What a `&mut self` method changed goes back to where `self` came from.
        let changed = match self.state.stack.get(from) {
            Some(Some(Kind::Struct {
                view: Some(origin), ..
            })) if callee.receiver == Some(Receiver::RefMut) => Some(*origin),
            _ => None,
        };
        self.state.stack.truncate(from);
        let Some(id) = self.calls[function] else {
            return;
        };
        let results = self.body.call(id, &values);
        let flag = results[results.len() - 1];
        let ok = self.body.b.ins().icmp_imm(IntCC::Equal, flag, 0);
        let failed = self.body.unless(ok);
        let after = self.body.b.current_block();
        self.body.b.switch_to_block(failed);
        self.give_up();
        if let Some(after) = after {
            self.body.b.switch_to_block(after);
        }
        let ret = callee.scalar.as_ref().map_or(Scalar::Bool, |s| s.1);
        let width = crate::width(module, ret);
        if let Some(origin) = changed {
            let own = self.locals[origin].fields.clone();
            self.write_vars(&own, &results[width..results.len() - 1]);
        }
        if let Scalar::Struct(ty) = ret {
            let kind = Kind::Struct { ty, view: None };
            self.push_item(&Item::Struct(results[..width].to_vec(), kind));
        } else {
            self.push((results[0], ret));
        }
    }

    fn leave(&mut self, value: Item) {
        let mut values = match value {
            Item::Scalar((v, _)) => vec![v],
            Item::Buffer(parts, _) => vec![parts[0]],
            Item::Struct(own, kind) => self.fields_of(own, kind),
        };
        let f = &self.module.functions[self.function];
        if f.receiver == Some(Receiver::RefMut)
            && let Some(Scalar::Struct(ty)) = f.scalar.as_ref().and_then(|s| s.0.first())
        {
            let count = fields(self.module, *ty).len();
            let own = self.locals[0].fields[..count].to_vec();
            values.extend(self.read_vars(&own));
        }
        for local in self.elems.keys().copied().collect::<Vec<_>>() {
            let memory = self.body.b.use_var(self.owned[local]);
            self.body.rt("free", &[memory]);
        }
        values.push(self.body.int(0));
        self.body.b.ins().return_(&values);
    }

    /// The code of one instruction, ending its block.
    fn op(&mut self, op: Op, depth: Value, block: &dyn Fn(usize) -> Block) {
        let pc = self.pc;
        match op {
            Op::Const(k) => {
                let v = self.item(Operand::Const(k as usize));
                self.push_item(&v);
            }
            Op::Pop => {
                self.pop();
            }
            Op::Load(s) => {
                let v = self.item(Operand::Local(s as usize));
                self.push_item(&v);
            }
            Op::Store(s) => {
                let v = self.pop_item();
                self.set_item(s as usize, &v);
            }
            Op::Move { src, dst } => {
                let v = self.item(Operand::of(src));
                self.put_item(dst, &v);
            }
            Op::Array(n) | Op::Bytes(n) => {
                let mut values: Vec<Value> = (0..n).map(|_| self.pop().0).collect();
                values.reverse();
                let v = self.make(matches!(op, Op::Array(_)), &values);
                self.push_item(&v);
            }
            Op::Copy => {
                if let Some(Some(Kind::Struct { view: Some(_), ty })) = self.state.stack.last() {
                    let ty = *ty;
                    let item = self.pop_item();
                    if let Item::Struct(own, kind) = item {
                        let values = self.fields_of(own, kind);
                        self.push_item(&Item::Struct(values, Kind::Struct { ty, view: None }));
                    }
                }
            }
            Op::Take(s) => {
                let slot = self.locals[s as usize].clone();
                let v = self.load(&slot, self.state.locals[s as usize]);
                self.push_item(&v);
            }
            Op::Struct(t, n) => {
                let mut values: Vec<Value> = (0..n).map(|_| self.pop().0).collect();
                values.reverse();
                let kind = Kind::Struct { ty: t, view: None };
                self.push_item(&Item::Struct(values, kind));
            }
            Op::GetField(at) => {
                if let Item::Struct(own, kind @ Kind::Struct { ty, .. }) = self.pop_item() {
                    let value = self.fields_of(own, kind)[at as usize];
                    self.push((value, fields(self.module, ty)[at as usize]));
                }
            }
            Op::FieldL { local, field } => {
                if let Item::Struct(own, kind @ Kind::Struct { ty, .. }) =
                    self.item(Operand::Local(local as usize))
                {
                    let value = self.fields_of(own, kind)[field as usize];
                    self.push((value, fields(self.module, ty)[field as usize]));
                }
            }
            Op::SetField(at) => {
                let value = self.pop();
                if let Item::Struct(
                    _,
                    Kind::Struct {
                        view: Some(origin), ..
                    },
                ) = self.pop_item()
                {
                    let var = self.locals[origin].fields[at as usize];
                    self.body.b.def_var(var, value.0);
                }
            }
            Op::PushLocal(s) => {
                let v = self.pop();
                self.append(s as usize, v.0);
                self.state.end_views(s as usize);
            }
            Op::SetLocal(s) => {
                let index = self.pop();
                let v = self.pop();
                let (parts, list) = self.owner(s as usize);
                let at = self.element(parts, list, index);
                self.write_at(at, list, v.0);
                self.state.end_views(s as usize);
            }
            Op::IndexL { list, at, dst } => {
                let index = self.operand(Operand::of(at));
                if let Item::Buffer(parts, Kind::Buffer { origin, list, .. }) =
                    self.item(Operand::Local(list as usize))
                {
                    let at = self.element(parts, list, index);
                    let v = self.read_at(at, list, origin);
                    self.put(dst, v);
                }
            }
            Op::Index { .. } => {
                let index = self.pop();
                if let Item::Buffer(parts, Kind::Buffer { origin, list, .. }) = self.pop_item() {
                    let at = self.element(parts, list, index);
                    let v = self.read_at(at, list, origin);
                    self.push(v);
                }
            }
            Op::Method { .. } => {
                if let Item::Buffer(parts, _) = self.pop_item() {
                    self.push((parts[1], LENGTH));
                }
            }
            Op::Next {
                source,
                index,
                exit,
            } => {
                let position = self.operand(Operand::Local(index as usize));
                let Item::Buffer(parts, Kind::Buffer { origin, list, .. }) =
                    self.item(Operand::Local(source as usize))
                else {
                    return;
                };
                let more = self
                    .body
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedLessThan, position.0, parts[1]);
                let take = self.body.b.create_block();
                self.body
                    .b
                    .ins()
                    .brif(more, take, &[], block(exit as usize), &[]);
                self.body.b.switch_to_block(take);
                // A list nothing was ever put in has no next instruction.
                if self.elems.contains_key(&origin) {
                    let next = self.body.b.ins().iadd_imm(position.0, 1);
                    self.set(index as usize, (next, position.1));
                    let at = self.address(parts[0], list, position.0);
                    let v = self.read_at(at, list, origin);
                    self.push(v);
                    self.body.b.ins().jump(block(pc + 1), &[]);
                } else {
                    let exit = block(exit as usize);
                    self.body.b.ins().jump(exit, &[]);
                }
                return;
            }
            Op::Tuple(n) => {
                let mut values: Vec<Typed> = (0..n).map(|_| self.pop()).collect();
                values.reverse();
                for v in values {
                    self.hand(v);
                }
                // Stands for the tuple the next instruction writes.
                let none = self.body.int(0);
                self.push_item(&Item::Buffer([none; 3], Kind::Tuple));
            }
            Op::Emit => {
                let tuple = match self.pop_item() {
                    Item::Scalar(v) => {
                        self.hand(v);
                        0
                    }
                    Item::Buffer(..) | Item::Struct(..) => 1,
                };
                let tuple = self.body.int(tuple);
                let failed = self.body.rt("lrt_emit", &[tuple]).unwrap_or(tuple);
                let none = (tuple, Scalar::Bool);
                self.check(failed, none, none);
            }
            Op::Not => {
                let v = self.pop();
                let flipped = self.body.b.ins().bxor_imm(v.0, 1);
                self.push((flipped, v.1));
            }
            Op::Neg => {
                let v = self.pop();
                if let Scalar::Int(t) = v.1 {
                    let bad = if t.signed {
                        let lowest = i64::MIN >> (64 - u32::from(t.bits));
                        self.body.b.ins().icmp_imm(IntCC::Equal, v.0, lowest)
                    } else {
                        self.body.b.ins().icmp_imm(IntCC::NotEqual, v.0, 0)
                    };
                    self.check(bad, v, v);
                }
                let negated = self.body.b.ins().ineg(v.0);
                self.push((negated, v.1));
            }
            Op::BitNot => {
                let v = self.pop();
                if let Scalar::Int(t) = v.1 {
                    let flipped = self.body.b.ins().bnot(v.0);
                    let cut = self.narrow(flipped, t);
                    self.push((cut, v.1));
                }
            }
            Op::Cast(Cast::Int(to)) => {
                let v = self.pop();
                let v = self.cast(v, to);
                self.push(v);
            }
            Op::CastTo { src, to, dst } => {
                let v = self.operand(Operand::of(src));
                let v = self.cast(v, to);
                self.put(dst, v);
            }
            Op::Binary(op) => {
                let b = self.pop();
                let a = self.pop();
                let v = self.binary(op, a, b);
                self.push(v);
            }
            Op::Bin { op, a, b, dst } => {
                let b = self.operand(Operand::of(b));
                let a = self.operand(Operand::of(a));
                let v = self.binary(op, a, b);
                self.put(dst, v);
            }
            Op::Jump(to) => {
                self.body.b.ins().jump(block(to as usize), &[]);
                return;
            }
            Op::JumpIfFalse(to) => {
                let v = self.pop();
                let (yes, no) = (block(pc + 1), block(to as usize));
                self.body.b.ins().brif(v.0, yes, &[], no, &[]);
                return;
            }
            Op::Branch { op, a, b, to } => {
                let b = self.operand(Operand::of(b));
                let a = self.operand(Operand::of(a));
                let holds = self.compare(op, a, b);
                let (yes, no) = (block(pc + 1), block(to as usize));
                self.body.b.ins().brif(holds, yes, &[], no, &[]);
                return;
            }
            Op::Step {
                op,
                local,
                by,
                limit,
                body,
            } => {
                let by = self.operand(Operand::Const(by as usize));
                let limit = self.operand(Operand::of(limit));
                let old = self.operand(Operand::Local(local as usize));
                let new = self.binary(BinaryOp::Add, old, by);
                self.set(local as usize, new);
                let holds = self.compare(op, new, limit);
                let (yes, no) = (block(body as usize), block(pc + 2));
                self.body.b.ins().brif(holds, yes, &[], no, &[]);
                return;
            }
            Op::Call { function, args, .. } => {
                self.invoke(function as usize, args as usize, depth);
            }
            Op::CallBin { op, a, b, function } => {
                let b = self.operand(Operand::of(b));
                let a = self.operand(Operand::of(a));
                let v = self.binary(op, a, b);
                self.push(v);
                self.invoke(function as usize, 1, depth);
            }
            Op::Return => {
                let v = self.pop_item();
                self.leave(v);
                return;
            }
            Op::ReturnLocal(s) => {
                let v = self.item(Operand::Local(s as usize));
                self.leave(v);
                return;
            }
            Op::ReturnBin { op, a, b } => {
                let b = self.operand(Operand::of(b));
                let a = self.operand(Operand::of(a));
                let v = self.binary(op, a, b);
                self.leave(Item::Scalar(v));
                return;
            }
            // `flow` rejects the rest.
            _ => {}
        }
        self.body.b.ins().jump(block(pc + 1), &[]);
    }
}

impl Gen<'_> {
    pub(crate) fn scalar_function(
        &mut self,
        at: usize,
        id: FuncId,
        flow: &Flow,
    ) -> Result<(), String> {
        let module = self.module;
        let calls = self.scalar.clone();
        let f = &module.functions[at];
        let params = f.scalar.as_ref().map_or(&[][..], |s| &s.0);
        let returns = crate::returns(module, at);
        let signature = self.signature(crate::registers(module, at) + 1, returns + 1);
        let widest = module
            .types
            .iter()
            .filter_map(|t| t.plain.as_ref().map(Vec::len))
            .max()
            .unwrap_or(0);
        self.define(id, signature, |body| {
            let entry = body.b.create_block();
            body.b.append_block_params_for_function_params(entry);
            body.b.switch_to_block(entry);
            let args = body.b.block_params(entry).to_vec();
            let zero = body.int(0);
            let variable = |body: &mut Body<'_, '_>| {
                let var = body.b.declare_var(types::I64);
                body.b.def_var(var, zero);
                var
            };
            let slot = |body: &mut Body<'_, '_>| Slot {
                value: variable(body),
                parts: [variable(body), variable(body), variable(body)],
                fields: (0..widest).map(|_| variable(body)).collect(),
            };
            let locals: Vec<Slot> = (0..f.locals).map(|_| slot(body)).collect();
            let deepest = flow.states.values().map(|s| s.stack.len()).max();
            // An instruction pushes at most one value more than it found.
            let stack: Vec<Slot> = (0..=deepest.unwrap_or(0)).map(|_| slot(body)).collect();
            let owned: Vec<Variable> = (0..f.locals).map(|_| variable(body)).collect();
            let mut given = args.iter().skip(1).copied();
            for (param, local) in params.iter().zip(&locals) {
                let vars = match param {
                    Scalar::Bytes => &local.parts[..2],
                    Scalar::Struct(ty) => &local.fields[..fields(module, *ty).len()],
                    _ => std::slice::from_ref(&local.value),
                };
                for (var, value) in vars.iter().zip(given.by_ref()) {
                    body.b.def_var(*var, value);
                }
            }
            let blocks: BTreeMap<usize, Block> = flow
                .states
                .keys()
                .map(|pc| (*pc, body.b.create_block()))
                .collect();
            body.b.ins().jump(blocks[&0], &[]);
            let block = |pc: usize| blocks[&pc];
            let mut emit = Emit {
                body,
                module,
                code: &f.code,
                calls: &calls,
                locals,
                stack,
                owned,
                elems: &flow.elems,
                state: flow.states[&0].clone(),
                returns,
                function: at,
                pc: 0,
            };
            for (pc, state) in &flow.states {
                emit.body.b.switch_to_block(blocks[pc]);
                emit.state = state.clone();
                emit.pc = *pc;
                emit.op(f.code[*pc], args[0], &block);
            }
        })
    }
}
