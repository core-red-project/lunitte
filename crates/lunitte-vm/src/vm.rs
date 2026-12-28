//! The interpreter loop, unwinding, and operations on values.

// Each instruction reads best as one arm of one `match`. The dispatch loop is
// forced inline: a call per instruction dominates the run time.
#![allow(clippy::too_many_lines, clippy::inline_always)]

use crate::bytecode::{Cast, Module, Op, PUSH, RESULT, Scalar};
use crate::codec::UserCodecs;
use crate::fuse::{CONST, POP};
use crate::value::{Fields, IntTy, Obj, U8, Value};
use lunitte_core::{CapSet, HostAdapter};
use lunitte_formats::quad_to_f64;
use lunitte_gc::{Gc, Heap};
use lunitte_syntax::Span;
use lunitte_syntax::ast::BinaryOp;
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::io::Write;
use std::rc::Rc;

pub(crate) const MAX_FRAMES: usize = 10_000;
/// Bounds recursion over data, which classes can make cyclic.
const MAX_NESTING: usize = 200;

/// Why an instruction did not produce a value.
#[derive(Debug)]
pub(crate) enum Fault {
    /// A Lunitte error, caught by `match` or propagated by `try`.
    Raise(Value),
    /// A defect in the program: it stops.
    Trap(String),
}

pub(crate) type Step<T = Value> = Result<T, Fault>;

pub(crate) fn trap<T>(message: impl Into<String>) -> Step<T> {
    Err(Fault::Trap(message.into()))
}

/// How a run ended when it did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// The arguments do not fit what `main` declares.
    Usage(String),
    /// An error propagated out of `main`.
    Uncaught(String),
    Trap {
        message: String,
        /// Empty for the root file.
        module: String,
        span: Option<Span>,
    },
}

struct Frame {
    function: u32,
    pc: usize,
    base: usize,
    catch: bool,
}

/// A `defer` block to unwind through, in the frame that was `frame` deep.
#[derive(Clone, Copy)]
struct Handler {
    frame: usize,
    target: u32,
    depth: usize,
}

pub(crate) struct Vm<'a> {
    pub module: &'a Module,
    pub heap: Heap<Obj>,
    pub host: &'a mut dyn HostAdapter,
    pub caps: CapSet,
    out: &'a mut dyn Write,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    handlers: Vec<Handler>,
    /// The last archive entry decompressed.
    pub entry_cache: Option<(Gc, Rc<Vec<u8>>)>,
    /// How many codecs this machine is running inside.
    pub(crate) codec_depth: u32,
    /// What the outermost function returned.
    returned: Value,
    /// A value the caller of `call` keeps alive.
    pinned: Value,
    /// Which functions native code has; empty when interpreting.
    pub(crate) compiled: Vec<bool>,
    yielded: Option<u32>,
    /// The trap being unwound, and how many frames it found.
    trapped: Option<(RunError, usize)>,
}

impl<'a> Vm<'a> {
    pub fn new(
        module: &'a Module,
        host: &'a mut dyn HostAdapter,
        caps: CapSet,
        out: &'a mut dyn Write,
    ) -> Self {
        Self {
            module,
            heap: Heap::default(),
            host,
            caps,
            out,
            stack: Vec::with_capacity(1024),
            frames: Vec::with_capacity(64),
            handlers: Vec::new(),
            entry_cache: None,
            compiled: Vec::new(),
            yielded: None,
            trapped: None,
            codec_depth: 0,
            returned: Value::Void,
            pinned: Value::Void,
        }
    }

    /// Runs one function and hands back its result. `keep` is not collected.
    pub fn call(
        &mut self,
        function: u32,
        args: Vec<Value>,
        keep: Value,
    ) -> Result<Value, RunError> {
        self.pinned = keep;
        self.run(function, args)?;
        Ok(std::mem::replace(&mut self.returned, Value::Void))
    }

    /// Writes what codecs emitted, and stops if one trapped.
    pub(crate) fn codec_effects(&mut self, codecs: &UserCodecs) -> Step<()> {
        if self.out.write_all(&codecs.take_output()).is_err() {
            return trap("cannot write output");
        }
        codecs.take_trap().map_or(Ok(()), trap)
    }

    pub fn run(&mut self, main: u32, args: Vec<Value>) -> Result<(), RunError> {
        let count = args.len();
        self.stack.extend(args);
        if let Err(fault) = self.enter(main, count, false) {
            return Err(self.failure(fault));
        }
        while !self.frames.is_empty() {
            if let Err(fault) = self.execute() {
                self.settle(fault)?;
            }
        }
        self.outcome()
    }

    /// Takes a fault to its handler, or ends the run.
    pub(crate) fn settle(&mut self, fault: Fault) -> Result<(), RunError> {
        match fault {
            Fault::Raise(error) => self.unwind(error),
            trap @ Fault::Trap(_) => {
                if self.trapped.is_none() {
                    let found = self.failure(trap);
                    self.trapped = Some((found, self.frames.len()));
                }
                self.unwind_trap()
            }
        }
    }

    /// A trap stays one even if a `defer` run for it ends normally.
    pub(crate) fn outcome(&mut self) -> Result<(), RunError> {
        self.trapped.take().map_or(Ok(()), |(found, _)| Err(found))
    }

    /// Starts `function` with `args`, without running it.
    pub(crate) fn start(&mut self, function: u32, args: Vec<Value>) -> Result<(), RunError> {
        let count = args.len();
        self.stack.extend(args);
        match self.enter(function, count, false) {
            Ok(()) => Ok(()),
            Err(fault) => Err(self.failure(fault)),
        }
    }

    /// Runs until the program ends or calls a function compiled to native
    /// code, whose arguments are then on top of the stack.
    pub(crate) fn resume(&mut self) -> Result<Option<u32>, RunError> {
        while !self.frames.is_empty() {
            if let Err(fault) = self.execute() {
                self.settle(fault)?;
            }
            if let Some(function) = self.yielded.take() {
                return Ok(Some(function));
            }
        }
        self.outcome().map(|()| None)
    }

    /// Whether the call is left to native code.
    #[inline(always)]
    fn hand_over(&mut self, function: u32) -> Step<bool> {
        if self.compiled.get(function as usize) != Some(&true) || !self.holds(function) {
            return Ok(false);
        }
        let spare = if self.trapped.is_some() { 64 } else { 0 };
        if self.frames.len() >= MAX_FRAMES + spare {
            return trap("stack overflow: calls nest too deeply");
        }
        self.yielded = Some(function);
        Ok(true)
    }

    /// Whether the bytes a compiled function would get are in memory: a region
    /// a `format` did not load stays with the interpreter.
    fn holds(&self, function: u32) -> bool {
        let Some((params, _)) = &self.module.functions[function as usize].scalar else {
            return false;
        };
        let from_top = self.stack.iter().rev();
        params.iter().rev().zip(from_top).all(|(param, v)| {
            *param != Scalar::Bytes || matches!(self.deref(v.clone()), Ok(Value::Bytes(_)))
        })
    }

    /// The instructions that push or pop a frame. `false` for any other.
    #[inline(always)]
    fn call_op(&mut self, op: Op, base: usize) -> Step<bool> {
        match op {
            Op::Call {
                function,
                args,
                catch,
            } => {
                if catch || !self.hand_over(function)? {
                    self.enter(function, args as usize, catch)?;
                }
            }
            Op::Method { name, args, catch } => self.invoke(name, args as usize, catch)?,
            Op::Return => self.leave(None)?,
            Op::ReturnLocal(slot) => self.leave(Some(slot))?,
            Op::CallBin { op, a, b, function } => {
                let v = self.bin(op, a, b, base)?;
                self.stack.push(v);
                if !self.hand_over(function)? {
                    self.enter(function, 1, false)?;
                }
            }
            Op::ReturnBin { op, a, b } => {
                let v = self.bin(op, a, b, base)?;
                self.stack.push(v);
                self.leave(None)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The innermost handler of the current frame, if it has one.
    fn handler(&mut self) -> Option<Handler> {
        let depth = self.frames.len();
        match self.handlers.last() {
            Some(h) if h.frame == depth => self.handlers.pop(),
            _ => None,
        }
    }

    /// Jumps to a handler, which receives `value`.
    fn catch_at(&mut self, handler: Handler, value: Value) {
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = handler.target as usize;
        }
        self.stack.truncate(handler.depth);
        self.stack.push(value);
    }

    /// Runs the pending `defer`s, innermost first; the program still stops.
    fn unwind_trap(&mut self) -> Result<(), RunError> {
        while let Some(frame) = self.frames.last() {
            let base = frame.base;
            if let Some(handler) = self.handler() {
                let alive = self.frames.len();
                if let Some((_, floor)) = &mut self.trapped {
                    *floor = alive;
                }
                self.catch_at(handler, Value::Unwinding);
                return Ok(());
            }
            self.frames.pop();
            self.stack.truncate(base);
        }
        self.trapped.take().map_or(Ok(()), |(found, _)| Err(found))
    }

    fn failure(&mut self, fault: Fault) -> RunError {
        let message = match fault {
            Fault::Raise(error) => return RunError::Uncaught(self.show(&error)),
            Fault::Trap(message) => message,
        };
        let (mut module, mut span) = (String::new(), None);
        if let Some(frame) = self.frames.last() {
            let f = &self.module.functions[frame.function as usize];
            let at = frame.pc.saturating_sub(1);
            span = f
                .spans
                .iter()
                .rfind(|(pc, _)| *pc as usize <= at)
                .map(|s| s.1);
            module.clone_from(&f.module);
        }
        RunError::Trap {
            message,
            module,
            span,
        }
    }

    #[inline(always)]
    fn enter(&mut self, function: u32, args: usize, catch: bool) -> Step<()> {
        // Room for the `defer`s of a stack that overflowed.
        let spare = if self.trapped.is_some() { 64 } else { 0 };
        if self.frames.len() >= MAX_FRAMES + spare {
            return trap("stack overflow: calls nest too deeply");
        }
        let f = &self.module.functions[function as usize];
        if args != f.params as usize {
            return trap(format!("`{}` called with {args} arguments", f.name));
        }
        let base = self.stack.len() - args;
        if f.locals > f.params {
            self.stack.resize(base + f.locals as usize, Value::Void);
        }
        if f.copies_self && f.params > 0 {
            let me = self.stack[base].clone();
            let me = self.deref(me)?;
            self.stack[base] = self.copy(me, 0)?;
        }
        self.frames.push(Frame {
            function,
            pc: 0,
            base,
            catch,
        });
        Ok(())
    }

    fn unwind(&mut self, error: Value) -> Result<(), RunError> {
        loop {
            // An error may not escape the `defer` a trap is running.
            if let Some((_, floor)) = &self.trapped
                && self.frames.len() <= *floor
            {
                return self.unwind_trap();
            }
            let Some(&Frame { base, catch, .. }) = self.frames.last() else {
                break;
            };
            if let Some(handler) = self.handler() {
                self.catch_at(handler, error);
                return Ok(());
            }
            self.frames.pop();
            self.stack.truncate(base);
            if catch {
                let wrapped = self.result(1, error);
                self.stack.push(wrapped);
                return Ok(());
            }
        }
        Err(RunError::Uncaught(self.show(&error)))
    }

    /// `Ok(value)` for variant 0, `Err(value)` for variant 1.
    fn result(&mut self, variant: u32, value: Value) -> Value {
        Value::Obj(self.heap.alloc(Obj::Enum(RESULT, variant, vec![value])))
    }

    /// The outcome of a native operation as the call site asked for it.
    fn finish(&mut self, outcome: Step, catch: bool) -> Step<()> {
        let value = match outcome {
            Ok(v) if catch => self.result(0, v),
            Err(Fault::Raise(e)) if catch => self.result(1, e),
            other => other?,
        };
        self.stack.push(value);
        Ok(())
    }

    pub fn alloc(&mut self, object: Obj) -> Value {
        Value::Obj(self.heap.alloc(object))
    }

    pub fn object(&self, handle: Gc) -> Step<&Obj> {
        self.heap
            .get(handle)
            .ok_or_else(|| Fault::Trap("collector bug: dangling reference".to_owned()))
    }

    pub fn object_mut(&mut self, handle: Gc) -> Step<&mut Obj> {
        self.heap
            .get_mut(handle)
            .ok_or_else(|| Fault::Trap("collector bug: dangling reference".to_owned()))
    }

    fn slot(&self, handle: Gc, at: usize) -> Step<&Value> {
        let found = match self.object(handle)? {
            Obj::Struct(_, v) | Obj::Instance(_, v) => v.get(at),
            Obj::Enum(_, _, v) | Obj::Array(v) | Obj::Tuple(v) => v.get(at),
            Obj::Record(f) => f.get(at).map(|f| &f.1),
            Obj::Cell(v) | Obj::Some(v) => Some(v),
            _ => None,
        };
        found.ok_or_else(|| Fault::Trap("no such element".to_owned()))
    }

    fn slot_mut(&mut self, handle: Gc, at: usize) -> Step<&mut Value> {
        let found = match self.object_mut(handle)? {
            Obj::Struct(_, v) | Obj::Instance(_, v) => v.get_mut(at),
            Obj::Enum(_, _, v) | Obj::Array(v) | Obj::Tuple(v) => v.get_mut(at),
            Obj::Cell(v) => Some(v),
            _ => None,
        };
        found.ok_or_else(|| Fault::Trap(format!("index {at} is out of bounds")))
    }

    pub(crate) fn scalar(&mut self, from_top: usize) -> i64 {
        let at = self.stack.len().saturating_sub(from_top + 1);
        match self.stack.get(at).cloned().map(|v| self.deref(v)) {
            Some(Ok(Value::Int(v, _))) => v,
            Some(Ok(Value::Bool(b))) => i64::from(b),
            _ => 0,
        }
    }

    /// The address and length of the bytes `from_top` places below the top.
    /// They stay put while the stack does.
    pub(crate) fn bytes_at(&self, from_top: usize) -> (usize, usize) {
        let at = self.stack.len().saturating_sub(from_top + 1);
        match self.stack.get(at).cloned().map(|v| self.deref(v)) {
            // The stack or the heap holds another `Rc` to the same buffer.
            Some(Ok(Value::Bytes(b))) => (b.as_ptr().expose_provenance(), b.len()),
            _ => (0, 0),
        }
    }

    /// Writes one line of the values a compiled `emit` handed over.
    pub(crate) fn emit_items(&mut self, items: Vec<Value>, tuple: bool) -> Step {
        let value = match <[Value; 1]>::try_from(items) {
            Ok([one]) if !tuple => one,
            Ok(one) => self.alloc(Obj::Tuple(one.into())),
            Err(items) => self.alloc(Obj::Tuple(items)),
        };
        let text = self.show(&value);
        writeln!(self.out, "{text}").or_else(|_| trap("cannot write output"))?;
        Ok(Value::Void)
    }

    pub(crate) fn returned(&mut self, args: usize, value: Value) {
        self.stack.truncate(self.stack.len().saturating_sub(args));
        self.stack.push(value);
    }

    pub(crate) fn depth(&self) -> usize {
        let spare = if self.trapped.is_some() { 64 } else { 0 };
        self.frames.len().saturating_sub(spare)
    }

    pub(crate) fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }

    /// Runs the operation of `op` on two values, for its trap message.
    pub(crate) fn replay(&mut self, op: Op, a: Value, b: Value) -> Step {
        match op {
            Op::Bin { op, .. }
            | Op::CallBin { op, .. }
            | Op::ReturnBin { op, .. }
            | Op::Binary(op) => self.binary(op, a, b),
            Op::Step { .. } => self.binary(BinaryOp::Add, a, b),
            Op::Cast(to) => cast(&a, to),
            Op::CastTo { to, .. } => cast(&a, Cast::Int(to)),
            Op::Neg => trap("arithmetic overflow"),
            Op::Emit => trap("cannot write output"),
            // `a` is the index that was out of bounds.
            Op::Index { .. } | Op::IndexL { .. } | Op::SetLocal(_) => {
                let at = self.integer(a)?;
                trap(format!("index {at} is out of bounds"))
            }
            _ => Ok(Value::Void),
        }
    }

    pub(crate) fn unwind_native(&mut self, found: RunError) -> Result<(), RunError> {
        if self.trapped.is_none() {
            self.trapped = Some((found, self.frames.len()));
        }
        self.unwind_trap()
    }

    /// Follows `&` references to the value.
    #[inline]
    pub fn deref(&self, mut value: Value) -> Step {
        loop {
            value = match value {
                Value::Ref(handle, at) => self.slot(handle, at as usize)?.clone(),
                Value::ByteRef(r) => self.byte(&r)?,
                other => return Ok(other),
            };
        }
    }

    fn byte(&self, &(handle, slot, at): &(Gc, u32, u64)) -> Step {
        let found = match self.slot(handle, slot as usize)? {
            Value::Bytes(bytes) => usize::try_from(at).ok().and_then(|at| bytes.get(at)),
            _ => None,
        };
        match found {
            Some(&byte) => Ok(Value::Int(i64::from(byte), U8)),
            None => trap(format!("index {at} is out of bounds")),
        }
    }

    #[inline(always)]
    fn set_local(&mut self, slot: usize, at: &Value, value: Value) -> Step<()> {
        if let &Value::Int(index, _) = at
            && let Value::Int(byte, _) = value
            && let Value::Bytes(bytes) = &mut self.stack[slot]
            && let Some(target) = usize::try_from(index)
                .ok()
                .and_then(|i| Rc::make_mut(bytes).get_mut(i))
        {
            *target = u8::try_from(byte).unwrap_or(0);
            return Ok(());
        }
        let at = self.integer(at.clone())?;
        let list = self.stack[slot].clone();
        self.set_element(slot, &list, at, value)
    }

    /// Lists, references, byte strings held behind them, and the failures.
    fn set_element(&mut self, slot: usize, list: &Value, at: u64, value: Value) -> Step<()> {
        let out_of_bounds = || trap(format!("index {at} is out of bounds"));
        let index = usize::try_from(at).unwrap_or(usize::MAX);
        match *list {
            Value::Obj(h) => {
                self.heap.charge(value.payload());
                *self.slot_mut(h, index)? = value;
            }
            Value::Ref(h, field) => {
                let inner = self.slot(h, field as usize)?;
                if let Value::Bytes(_) = inner {
                    let Some((byte, _)) = self.deref(value)?.as_int() else {
                        return trap("expected a byte");
                    };
                    if let Value::Bytes(bytes) = self.slot_mut(h, field as usize)? {
                        let Some(target) = Rc::make_mut(bytes).get_mut(index) else {
                            return out_of_bounds();
                        };
                        *target = u8::try_from(byte).unwrap_or(0);
                    }
                } else {
                    let inner = inner.clone();
                    self.set_element(slot, &inner, at, value)?;
                }
            }
            Value::Bytes(_) => {
                let Some((byte, _)) = self.deref(value)?.as_int() else {
                    return trap("expected a byte");
                };
                let Value::Bytes(bytes) = &mut self.stack[slot] else {
                    return trap("this value cannot be changed by index");
                };
                let Some(target) = Rc::make_mut(bytes).get_mut(index) else {
                    return out_of_bounds();
                };
                *target = u8::try_from(byte).unwrap_or(0);
            }
            _ => return trap("this value cannot be changed by index"),
        }
        Ok(())
    }

    #[inline(always)]
    fn push_local(&mut self, at: usize, item: Value) -> Step<()> {
        if let Value::Int(byte, _) = item
            && let Value::Bytes(bytes) = &mut self.stack[at]
        {
            Rc::make_mut(bytes).push(u8::try_from(byte).unwrap_or(0));
            self.heap.charge(1);
            return Ok(());
        }
        let list = self.stack[at].clone();
        if let Value::Bytes(_) = list {
            // A byte that arrived behind a reference.
            let byte = self.deref(item)?;
            return self.push_local(at, byte);
        }
        self.push_to(&list, item)
    }

    fn push_to(&mut self, list: &Value, item: Value) -> Step<()> {
        match *list {
            Value::Obj(h) => {
                self.heap
                    .charge(std::mem::size_of::<Value>() + item.payload());
                match self.object_mut(h)? {
                    Obj::Array(items) => items.push(item),
                    _ => return trap("only a list can grow"),
                }
            }
            Value::Ref(h, at) => {
                let byte = self.deref(item.clone())?.as_int();
                let slot = self.slot_mut(h, at as usize)?;
                if let Value::Bytes(bytes) = slot {
                    let byte = byte.and_then(|b| u8::try_from(b.0).ok()).unwrap_or(0);
                    Rc::make_mut(bytes).push(byte);
                    self.heap.charge(1);
                } else {
                    let inner = slot.clone();
                    self.push_to(&inner, item)?;
                }
            }
            _ => return trap("only a list can grow"),
        }
        Ok(())
    }

    fn store_through(&mut self, reference: Value, value: Value) -> Step<()> {
        match reference {
            Value::Ref(handle, at) => {
                self.heap.charge(value.payload());
                *self.slot_mut(handle, at as usize)? = value;
            }
            Value::ByteRef(r) => {
                let (handle, slot, at) = *r;
                let byte = self.deref(value)?.as_int().map_or(0, |v| v.0);
                let found = match self.slot_mut(handle, slot as usize)? {
                    Value::Bytes(bytes) => usize::try_from(at)
                        .ok()
                        .and_then(|at| Rc::make_mut(bytes).get_mut(at)),
                    _ => None,
                };
                let Some(target) = found else {
                    return trap(format!("index {at} is out of bounds"));
                };
                *target = u8::try_from(byte).unwrap_or(0);
            }
            _ => return trap("this is not a reference"),
        }
        Ok(())
    }

    #[inline]
    fn pop(&mut self) -> Step {
        self.stack
            .pop()
            .ok_or_else(|| Fault::Trap("empty stack".to_owned()))
    }

    fn take_top(&mut self, count: usize) -> Vec<Value> {
        self.stack.split_off(self.stack.len().saturating_sub(count))
    }

    #[inline]
    fn pop_value(&mut self) -> Step {
        let v = self.pop()?;
        self.deref(v)
    }

    fn pop_handle(&mut self) -> Step<Gc> {
        match self.pop_value()? {
            Value::Obj(h) => Ok(h),
            _ => trap("there is no value here"),
        }
    }

    #[inline]
    fn pop_bool(&mut self) -> Step<bool> {
        match self.pop_value()? {
            Value::Bool(b) => Ok(b),
            _ => trap("expected a boolean"),
        }
    }

    pub fn integer(&self, value: Value) -> Step<u64> {
        match self.deref(value)? {
            v @ (Value::Int(..) | Value::Wide(..)) => {
                let v = v.as_int().map_or(0, |i| i.0);
                u64::try_from(v).or_else(|_| trap(format!("`{v}` is not a valid position")))
            }
            _ => trap("expected an integer"),
        }
    }

    /// Duplicates value types; classes and resources stay shared.
    pub fn copy(&mut self, value: Value, depth: usize) -> Step {
        let Value::Obj(handle) = value else {
            return Ok(value);
        };
        if depth > MAX_NESTING {
            return trap("value nests too deeply to copy");
        }
        let (kind, mut fields) = match self.object(handle)? {
            Obj::Struct(t, v) => ((0, *t, 0), v.to_vec()),
            Obj::Array(v) => ((1, 0, 0), v.clone()),
            Obj::Tuple(v) => ((2, 0, 0), v.clone()),
            Obj::Enum(t, n, v) => ((3, *t, *n), v.clone()),
            Obj::Some(v) => ((4, 0, 0), vec![v.clone()]),
            _ => return Ok(value),
        };
        for field in &mut fields {
            *field = self.copy(field.clone(), depth + 1)?;
        }
        Ok(self.alloc(match kind {
            (0, t, _) => {
                let count = fields.len();
                Obj::Struct(t, Fields::take(&mut fields, count))
            }
            (1, ..) => Obj::Array(fields),
            (2, ..) => Obj::Tuple(fields),
            (3, t, n) => Obj::Enum(t, n, fields),
            _ => Obj::Some(fields.pop().unwrap_or(Value::None)),
        }))
    }

    /// Between instructions every live value is on the stack.
    #[inline(always)]
    fn collect(&mut self) {
        if self.heap.should_collect() {
            self.collect_now();
        }
    }

    #[cold]
    fn collect_now(&mut self) {
        let Self {
            heap,
            stack,
            pinned,
            ..
        } = self;
        heap.collect(stack.iter().chain([&*pinned]).filter_map(Value::handle));
    }

    /// Runs until the current frame changes or an instruction needs more than
    /// the stack. Only those allocate, so collection is checked on entry.
    fn execute(&mut self) -> Step<()> {
        loop {
            self.collect();
            let Some((mut code, mut pc, mut base)) = self.current() else {
                return Ok(());
            };
            let op = loop {
                let Some(&op) = code.get(pc) else {
                    self.save(pc);
                    return trap("ran past the end of a function");
                };
                pc += 1;
                match self.fast(op, base, &mut pc) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(fault) => {
                        self.save(pc);
                        return Err(fault);
                    }
                }
                // Calls stay here: `slow` has a large stack frame.
                self.save(pc);
                if !self.call_op(op, base)? {
                    break op;
                }
                if self.yielded.is_some() {
                    return Ok(());
                }
                self.collect();
                let Some(next) = self.current() else {
                    return Ok(());
                };
                (code, pc, base) = next;
            };
            self.slow(op, base)?;
        }
    }

    /// The code, position and locals of the innermost frame.
    #[inline(always)]
    fn current(&self) -> Option<(&'a [Op], usize, usize)> {
        let module: &'a Module = self.module;
        self.frames.last().map(|f| {
            let code = &*module.functions[f.function as usize].code;
            (code, f.pc, f.base)
        })
    }

    fn save(&mut self, pc: usize) {
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = pc;
        }
    }

    /// The operand `x`, where `top` counts the values not popped yet.
    #[inline(always)]
    fn operand(&self, x: u16, base: usize, top: &mut usize) -> &Value {
        if x == POP {
            *top -= 1;
            &self.stack[*top]
        } else if x & CONST == 0 {
            &self.stack[base + x as usize]
        } else {
            &self.module.consts[(x ^ CONST) as usize]
        }
    }

    /// Both operands, if they are integers of up to 64 bits.
    #[inline(always)]
    fn ints_of(&self, a: u16, b: u16, base: usize) -> Option<(i64, i64, IntTy, usize)> {
        let mut top = self.stack.len();
        let &Value::Int(b, _) = self.operand(b, base, &mut top) else {
            return None;
        };
        let &Value::Int(a, t) = self.operand(a, base, &mut top) else {
            return None;
        };
        Some((a, b, t, top))
    }

    #[inline(always)]
    fn put(&mut self, dst: u16, base: usize, value: Value) {
        if dst == PUSH {
            self.stack.push(value);
        } else {
            self.stack[base + dst as usize] = value;
        }
    }

    /// Instructions on integers and locals. `false` leaves `op` to `slow`.
    #[inline(always)]
    fn fast(&mut self, op: Op, base: usize, pc: &mut usize) -> Step<bool> {
        match op {
            Op::Load(s) => {
                let v = self.stack[base + s as usize].clone();
                self.stack.push(v);
            }
            Op::Const(k) => self.stack.push(self.module.consts[k as usize].clone()),
            Op::Store(s) => {
                let v = self.pop()?;
                self.stack[base + s as usize] = v;
            }
            Op::Jump(to) => *pc = to as usize,
            Op::JumpIfFalse(to) => match self.stack.last() {
                Some(&Value::Bool(b)) => {
                    self.stack.pop();
                    if !b {
                        *pc = to as usize;
                    }
                }
                _ => return Ok(false),
            },
            Op::Bin { op, a, b, dst } => {
                let Some((a, b, t, top)) = self.ints_of(a, b, base) else {
                    return Ok(false);
                };
                let Some(v) = ints(op, a, b, t)? else {
                    return Ok(false);
                };
                self.stack.truncate(top);
                self.put(dst, base, v);
            }
            Op::Step {
                op,
                local,
                by,
                limit,
                body,
            } => {
                let &Value::Int(by, _) = &self.module.consts[by as usize] else {
                    return Ok(false);
                };
                let mut top = self.stack.len();
                let &Value::Int(limit, _) = self.operand(limit, base, &mut top) else {
                    return Ok(false);
                };
                let Value::Int(a, t) = &mut self.stack[base + local as usize] else {
                    return Ok(false);
                };
                *a = arithmetic64(BinaryOp::Add, *a, by, *t)?;
                // Past the `Jump` that follows when the loop is over.
                *pc = if compare(op, *a, limit, *t) {
                    body as usize
                } else {
                    *pc + 1
                };
            }
            Op::Branch { op, a, b, to } => {
                let Some((a, b, t, top)) = self.ints_of(a, b, base) else {
                    return Ok(false);
                };
                self.stack.truncate(top);
                if !compare(op, a, b, t) {
                    *pc = to as usize;
                }
            }
            Op::Move { src, dst } => {
                let mut top = self.stack.len();
                let v = self.operand(src, base, &mut top).clone();
                self.put(dst, base, v);
            }
            Op::CastTo { src, to, dst } => {
                let mut top = self.stack.len();
                let &Value::Int(v, from) = self.operand(src, base, &mut top) else {
                    return Ok(false);
                };
                // Non-negative values that fit are the common case.
                if to.bits > 64 || from.bits > 64 || v < 0 || !to.fits(i128::from(v)) {
                    return Ok(false);
                }
                self.stack.truncate(top);
                self.put(dst, base, Value::Int(v, to));
            }
            Op::IndexL { list, at, dst } => {
                let mut top = self.stack.len();
                let &Value::Int(at, _) = self.operand(at, base, &mut top) else {
                    return Ok(false);
                };
                let Ok(at) = usize::try_from(at) else {
                    return Ok(false);
                };
                let v = match &self.stack[base + list as usize] {
                    Value::Obj(h) => match self.heap.get(*h) {
                        Some(Obj::Array(items)) => items.get(at).cloned(),
                        _ => None,
                    },
                    Value::Bytes(b) => b.get(at).map(|b| Value::Int(i64::from(*b), U8)),
                    _ => None,
                };
                let Some(v) = v else {
                    return Ok(false);
                };
                self.stack.truncate(top);
                self.put(dst, base, v);
            }
            Op::SetLocal(s) => {
                let at = self.pop()?;
                let value = self.pop()?;
                self.set_local(base + s as usize, &at, value)?;
            }
            Op::PushLocal(s) => {
                let item = self.pop()?;
                self.push_local(base + s as usize, item)?;
            }
            Op::GetField(at) => {
                let Some(&Value::Obj(h)) = self.stack.last() else {
                    return Ok(false);
                };
                let v = self.slot(h, at as usize)?.clone();
                if let Some(top) = self.stack.last_mut() {
                    *top = v;
                }
            }
            Op::FieldL { local, field } => {
                let Value::Obj(h) = self.stack[base + local as usize] else {
                    return Ok(false);
                };
                let v = self.slot(h, field as usize)?.clone();
                self.stack.push(v);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    #[inline(always)]
    fn leave(&mut self, local: Option<u32>) -> Step<()> {
        let value = match local {
            Some(slot) => {
                let base = self.frames.last().map_or(0, |f| f.base);
                self.stack[base + slot as usize].clone()
            }
            None => self.pop()?,
        };
        let Some(frame) = self.frames.pop() else {
            return Ok(());
        };
        self.stack.truncate(frame.base);
        if self.frames.is_empty() {
            self.returned = value;
            return Ok(());
        }
        if frame.catch {
            return self.finish(Ok(value), true);
        }
        self.stack.push(value);
        Ok(())
    }

    /// An operand for the general path, popping it if it is on the stack.
    fn fetch(&mut self, x: u16, base: usize) -> Step {
        if x == POP {
            return self.pop_value();
        }
        let mut top = 0;
        let v = self.operand(x, base, &mut top).clone();
        self.deref(v)
    }

    fn operate(&mut self, op: BinaryOp, a: u16, b: u16, base: usize) -> Step {
        let right = self.fetch(b, base)?;
        let left = self.fetch(a, base)?;
        self.binary(op, left, right)
    }

    /// `a op b`, with the operands popped.
    #[inline(always)]
    fn bin(&mut self, op: BinaryOp, a: u16, b: u16, base: usize) -> Step {
        if let Some((x, y, t, top)) = self.ints_of(a, b, base)
            && let Some(v) = ints(op, x, y, t)?
        {
            self.stack.truncate(top);
            return Ok(v);
        }
        self.operate(op, a, b, base)
    }

    /// The general forms of the superinstructions.
    fn general(&mut self, op: Op, base: usize) -> Step<()> {
        match op {
            Op::Bin { op, a, b, dst } => {
                let v = self.operate(op, a, b, base)?;
                self.put(dst, base, v);
            }
            Op::Step { local, by, .. } => {
                let v = self.operate(BinaryOp::Add, local, by | CONST, base)?;
                self.put(local, base, v);
            }
            Op::Branch { op, a, b, to } => {
                if self.operate(op, a, b, base)? != Value::Bool(true) {
                    self.jump(to);
                }
            }
            Op::CastTo { src, to, dst } => {
                let v = self.fetch(src, base)?;
                let v = cast(&v, Cast::Int(to))?;
                self.put(dst, base, v);
            }
            Op::IndexL { list, at, dst } => {
                let at = self.fetch(at, base)?;
                let at = self.integer(at)?;
                let container = self.fetch(list, base)?;
                let v = self.index(&container, at)?;
                self.put(dst, base, v);
            }
            Op::FieldL { local, field } => {
                let Value::Obj(h) = self.fetch(local, base)? else {
                    return trap("there is no value here");
                };
                let v = self.slot(h, field as usize)?.clone();
                self.stack.push(v);
            }
            _ => return trap("not an instruction of the general path"),
        }
        Ok(())
    }

    fn slow(&mut self, op: Op, base: usize) -> Step<()> {
        let module = self.module;
        let local = |slot: u32| base + slot as usize;
        match op {
            Op::PushLocal(_) | Op::SetLocal(_) => return trap("local writes stay in the loop"),
            Op::Bin { .. }
            | Op::Branch { .. }
            | Op::Step { .. }
            | Op::CastTo { .. }
            | Op::IndexL { .. }
            | Op::FieldL { .. } => self.general(op, base)?,
            Op::Move { .. } => return trap("moves never fail"),
            Op::Const(at) => self.stack.push(module.consts[at as usize].clone()),
            Op::Pop => {
                self.pop()?;
            }
            Op::Load(s) => self.stack.push(self.stack[local(s)].clone()),
            Op::Store(s) => self.stack[local(s)] = self.pop()?,
            Op::Take(s) => {
                let v = std::mem::replace(&mut self.stack[local(s)], Value::Void);
                self.stack.push(v);
            }
            Op::NewCell(s) => {
                let v = self.pop()?;
                self.stack[local(s)] = self.alloc(Obj::Cell(v));
            }
            Op::LoadCell(s) | Op::TakeCell(s) => {
                let Value::Obj(cell) = self.stack[local(s)] else {
                    return trap("missing cell");
                };
                let v = if matches!(op, Op::TakeCell(_)) {
                    std::mem::replace(self.slot_mut(cell, 0)?, Value::Void)
                } else {
                    self.slot(cell, 0)?.clone()
                };
                self.stack.push(v);
            }
            Op::StoreCell(s) => {
                let v = self.pop()?;
                let Value::Obj(cell) = self.stack[local(s)] else {
                    return trap("missing cell");
                };
                self.heap.charge(v.payload());
                *self.slot_mut(cell, 0)? = v;
            }
            Op::RefCell(s) => {
                let Value::Obj(cell) = self.stack[local(s)] else {
                    return trap("missing cell");
                };
                self.stack.push(Value::Ref(cell, 0));
            }
            Op::GetField(at) | Op::TupleGet(at) | Op::Payload(at) => {
                let h = self.pop_handle()?;
                let v = self.slot(h, at as usize)?.clone();
                self.stack.push(v);
            }
            Op::GetNamed(name) => {
                let h = self.pop_handle()?;
                let name = &module.names[name as usize];
                let found = match self.object(h)? {
                    Obj::Record(fields) => {
                        fields.iter().find(|f| f.0 == *name).map(|f| f.1.clone())
                    }
                    Obj::Identity { sig, .. } if &**name == "sig" => Some(sig.clone()),
                    _ => None,
                };
                match found {
                    Some(Value::Void) | None => return trap(format!("there is no `{name}` here")),
                    Some(v) => self.stack.push(v),
                }
            }
            Op::SetField(at) => {
                let v = self.pop()?;
                let h = self.pop_handle()?;
                self.heap.charge(v.payload());
                *self.slot_mut(h, at as usize)? = v;
            }
            Op::SetNamed(name) => {
                return trap(format!(
                    "`{}` cannot be assigned",
                    module.names[name as usize]
                ));
            }
            Op::TakeField(at) => {
                let h = self.pop_handle()?;
                let v = std::mem::replace(self.slot_mut(h, at as usize)?, Value::Void);
                self.stack.push(v);
            }
            Op::TakeIndex => {
                let at = self.pop()?;
                let at = self.integer(at)?;
                let h = self.pop_handle()?;
                let at = usize::try_from(at).unwrap_or(usize::MAX);
                let v = std::mem::replace(self.slot_mut(h, at)?, Value::Void);
                self.stack.push(v);
            }
            Op::RefField(at) => {
                let h = self.pop_handle()?;
                self.stack.push(Value::Ref(h, at));
            }
            Op::RefIndex => {
                let at = self.pop()?;
                let at = self.integer(at)?;
                let h = self.pop_handle()?;
                self.slot(h, usize::try_from(at).unwrap_or(usize::MAX))?;
                let at = u32::try_from(at).or_else(|_| trap("index is too large"))?;
                self.stack.push(Value::Ref(h, at));
            }
            Op::Push => {
                let item = self.pop()?;
                let mut list = self.pop()?;
                if let Value::Bytes(bytes) = &mut list {
                    let byte = self
                        .deref(item)?
                        .as_int()
                        .and_then(|b| u8::try_from(b.0).ok());
                    Rc::make_mut(bytes).push(byte.unwrap_or(0));
                    self.heap.charge(1);
                } else {
                    self.push_to(&list, item)?;
                }
                self.stack.push(list);
            }
            Op::RefByte => {
                let at = self.pop()?;
                let at = self.integer(at)?;
                let Value::Ref(handle, slot) = self.pop()? else {
                    return trap("this byte cannot be referred to");
                };
                let target = (handle, slot, at);
                // Out of bounds fails here, not where it is first used.
                self.byte(&target)?;
                self.stack.push(Value::ByteRef(Rc::new(target)));
            }
            Op::StoreRef => {
                let value = self.pop()?;
                let reference = self.pop()?;
                self.store_through(reference, value)?;
            }
            Op::Index { catch } => {
                let at = self.pop()?;
                let at = self.integer(at)?;
                let container = self.pop_value()?;
                let outcome = self.index(&container, at);
                self.finish(outcome, catch)?;
            }
            Op::Slice { inclusive, catch } => {
                let end = self.pop()?;
                let end = self.integer(end)?;
                let start = self.pop()?;
                let start = self.integer(start)?;
                let container = self.pop_value()?;
                let end = if inclusive {
                    end.saturating_add(1)
                } else {
                    end
                };
                let outcome = self.slice(&container, start, end);
                self.finish(outcome, catch)?;
            }
            Op::SetIndex => {
                let v = self.pop()?;
                let at = self.pop()?;
                let at = self.integer(at)?;
                let at = usize::try_from(at).unwrap_or(usize::MAX);
                let mut list = self.pop()?;
                // Through references, to the bytes themselves.
                while let Value::Ref(h, slot) = list {
                    match self.slot_mut(h, slot as usize)? {
                        Value::Bytes(_) => break,
                        inner => list = inner.clone(),
                    }
                }
                match list {
                    Value::Ref(h, slot) => {
                        let Some((byte, _)) = self.deref(v)?.as_int() else {
                            return trap("expected a byte");
                        };
                        if let Value::Bytes(bytes) = self.slot_mut(h, slot as usize)? {
                            let Some(target) = Rc::make_mut(bytes).get_mut(at) else {
                                return trap(format!("index {at} is out of bounds"));
                            };
                            *target = u8::try_from(byte).unwrap_or(0);
                        }
                        self.stack.push(Value::Ref(h, slot));
                    }
                    Value::Bytes(mut bytes) => {
                        let Some((byte, _)) = self.deref(v)?.as_int() else {
                            return trap("expected a byte");
                        };
                        let Some(target) = Rc::make_mut(&mut bytes).get_mut(at) else {
                            return trap(format!("index {at} is out of bounds"));
                        };
                        *target = u8::try_from(byte).unwrap_or(0);
                        self.stack.push(Value::Bytes(bytes));
                    }
                    Value::Obj(h) => {
                        self.heap.charge(v.payload());
                        *self.slot_mut(h, at)? = v;
                        self.stack.push(Value::Obj(h));
                    }
                    _ => return trap("this value cannot be changed by index"),
                }
            }
            Op::Copy => {
                let v = self.pop()?;
                let v = self.copy(v, 0)?;
                self.stack.push(v);
            }
            Op::Deref => {
                let v = self.pop_value()?;
                self.stack.push(v);
            }
            Op::WrapSome => {
                let v = self.pop()?;
                let v = self.alloc(Obj::Some(v));
                self.stack.push(v);
            }
            Op::Struct(t, n) => {
                let fields = Fields::take(&mut self.stack, n as usize);
                let v = self.alloc(Obj::Struct(t, fields));
                self.stack.push(v);
            }
            Op::Instance(t, n) => {
                let fields = Fields::take(&mut self.stack, n as usize);
                let v = self.alloc(Obj::Instance(t, fields));
                self.stack.push(v);
            }
            Op::Enum { ty, variant, count } => {
                let v = if count == 0 {
                    Value::Tag(ty, variant)
                } else {
                    let payload = self.take_top(count as usize);
                    self.alloc(Obj::Enum(ty, variant, payload))
                };
                self.stack.push(v);
            }
            Op::Array(n) => {
                let items = self.take_top(n as usize);
                let v = self.alloc(Obj::Array(items));
                self.stack.push(v);
            }
            Op::Tuple(n) => {
                let items = self.take_top(n as usize);
                let v = self.alloc(Obj::Tuple(items));
                self.stack.push(v);
            }
            Op::Bytes(n) => {
                let items = self.take_top(n as usize);
                let mut bytes = Vec::with_capacity(items.len());
                for item in items {
                    let Some((b, _)) = self.deref(item)?.as_int() else {
                        return trap("expected a byte");
                    };
                    bytes.push(u8::try_from(b).unwrap_or(0));
                }
                self.stack.push(Value::Bytes(Rc::new(bytes)));
            }
            Op::Binary(op) => {
                let right = self.pop_value()?;
                let left = self.pop_value()?;
                let v = self.binary(op, left, right)?;
                self.stack.push(v);
            }
            Op::Not => {
                let b = self.pop_bool()?;
                self.stack.push(Value::Bool(!b));
            }
            Op::BitNot => {
                let v = self.pop_value()?;
                let Some((v, t)) = v.as_int() else {
                    return trap("`~` needs an integer");
                };
                self.stack.push(Value::int(truncate(!v, t), t));
            }
            Op::Neg => {
                let v = match self.pop_value()? {
                    Value::Float(f, s) => Value::Float(-f, s),
                    other => match other.as_int() {
                        Some((v, t)) => match v.checked_neg() {
                            Some(n) if t.fits(n) => Value::int(n, t),
                            _ => return trap("arithmetic overflow"),
                        },
                        None => return trap("cannot negate this value"),
                    },
                };
                self.stack.push(v);
            }
            Op::Cast(to) => {
                let v = self.pop_value()?;
                self.stack.push(cast(&v, to)?);
            }
            Op::Jump(to) => self.jump(to),
            Op::JumpIfFalse(to) => {
                if !self.pop_bool()? {
                    self.jump(to);
                }
            }
            Op::IsVariant { ty, name } => {
                let v = self.pop_value()?;
                let found = match &v {
                    Value::Tag(t, n) => Some((*t, *n)),
                    Value::Obj(h) => match self.object(*h)? {
                        Obj::Enum(t, n, _) => Some((*t, *n)),
                        _ => None,
                    },
                    // `true` and `false` are variants of `bool`.
                    Value::Bool(b) => {
                        let wanted = &*module.names[name as usize] == "true";
                        self.stack.push(Value::Bool(*b == wanted));
                        return Ok(());
                    }
                    _ => None,
                };
                let is = found.is_some_and(|(t, n)| {
                    ty.is_none_or(|wanted| wanted == t)
                        && module.types[t as usize].variants.get(n as usize)
                            == Some(&module.names[name as usize])
                });
                self.stack.push(Value::Bool(is));
            }
            Op::IsSome => {
                let v = self.pop_value()?;
                self.stack.push(Value::Bool(v != Value::None));
            }
            Op::Unwrap => {
                let h = self.pop_handle()?;
                let v = self.slot(h, 0)?.clone();
                self.stack.push(v);
            }
            Op::Static { name, args, catch } => {
                let args = self.take_top(args as usize);
                let outcome = self.static_call(&module.names[name as usize], args);
                self.finish(outcome, catch)?;
            }
            Op::Read {
                wire,
                ty,
                advance,
                sized,
                catch,
            } => {
                let len = if sized {
                    let len = self.pop()?;
                    Some(self.integer(len)?)
                } else {
                    None
                };
                let cursor = self.pop_handle()?;
                let outcome = self.read_cursor(cursor, wire, ty, advance, len);
                self.finish(outcome, catch)?;
            }
            Op::Inspect { format, ty, catch } => {
                let file = self.pop_handle()?;
                let outcome = self.inspect(file, format, ty);
                self.finish(outcome, catch)?;
            }
            Op::InspectClauses(at) => {
                let file = self.pop_handle()?;
                let v = self.inspect_clauses(file, at)?;
                self.stack.push(v);
            }
            Op::Call { .. }
            | Op::Method { .. }
            | Op::Return
            | Op::ReturnLocal(_)
            | Op::CallBin { .. }
            | Op::ReturnBin { .. } => {
                return trap("calls are handled by the loop");
            }
            Op::Raise => return Err(Fault::Raise(self.pop()?)),
            Op::Rethrow => {
                return match self.pop()? {
                    Value::Unwinding => trap("a `defer` finished unwinding"),
                    error => Err(Fault::Raise(error)),
                };
            }
            Op::PushHandler(target) => self.handlers.push(Handler {
                frame: self.frames.len(),
                target,
                depth: self.stack.len(),
            }),
            Op::PopHandler => {
                self.handlers.pop();
            }
            Op::Next {
                source,
                index,
                exit,
            } => {
                let container = self.deref(self.stack[local(source)].clone())?;
                let at = self.integer(self.stack[local(index)].clone())?;
                match self.next(&container, at)? {
                    Some(item) => {
                        self.stack[local(index)] = Value::u64(at + 1);
                        self.stack.push(item);
                    }
                    None => self.jump(exit),
                }
            }
            Op::Emit => {
                let v = self.pop()?;
                let text = self.show(&v);
                if writeln!(self.out, "{text}").is_err() {
                    return trap("cannot write output");
                }
            }
            Op::Assert => {
                if !self.pop_bool()? {
                    return trap("assertion failed");
                }
            }
            Op::Unreachable => return trap("no `match` arm applies"),
        }
        Ok(())
    }

    fn jump(&mut self, to: u32) {
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = to as usize;
        }
    }

    /// Enters a method of a user type straight from its table; anything else
    /// goes the long way.
    #[inline(always)]
    fn invoke(&mut self, name: u32, args: usize, catch: bool) -> Step<()> {
        let at = self.stack.len().saturating_sub(args + 1);
        if let Value::Obj(h) = self.stack[at]
            && let Obj::Struct(t, _) | Obj::Instance(t, _) | Obj::Enum(t, ..) = self.object(h)?
            && let Some(&function) = self.module.types[*t as usize].vtable.get(name as usize)
            && function != u32::MAX
        {
            return self.enter(function, args + 1, catch);
        }
        self.method(name, args, catch)
    }

    fn method(&mut self, name: u32, args: usize, catch: bool) -> Step<()> {
        let module = self.module;
        let name = &module.names[name as usize];
        let at = self.stack.len().saturating_sub(args + 1);
        let receiver = self.deref(self.stack[at].clone())?;
        // Methods of user types are bytecode; the rest are native.
        let ty = match &receiver {
            Value::Obj(h) => match self.object(*h)? {
                Obj::Struct(t, _) | Obj::Instance(t, _) | Obj::Enum(t, ..) => Some(*t),
                _ => None,
            },
            Value::Tag(t, _) => Some(*t),
            _ => None,
        };
        if let Some(function) = ty.and_then(|t| module.types[t as usize].methods.get(name)) {
            self.stack[at] = receiver;
            return self.enter(*function, args + 1, catch);
        }
        let args = self.take_top(args);
        self.pop()?;
        let outcome = self.native(&receiver, name, args);
        self.finish(outcome, catch)
    }

    fn binary(&mut self, op: BinaryOp, left: Value, right: Value) -> Step {
        use BinaryOp as O;
        Ok(match op {
            O::Eq => Value::Bool(self.equal(&left, &right, 0)?),
            O::Ne => Value::Bool(!self.equal(&left, &right, 0)?),
            O::Same => Value::Bool(left == right),
            O::Lt | O::Le | O::Gt | O::Ge => {
                let order = self.order(&left, &right, 0)?;
                Value::Bool(order.is_some_and(|o| match op {
                    O::Lt => o.is_lt(),
                    O::Le => o.is_le(),
                    O::Gt => o.is_gt(),
                    _ => o.is_ge(),
                }))
            }
            O::And | O::Or => return trap("`&&` and `||` are jumps"),
            O::BitAnd | O::BitOr | O::BitXor | O::Shl | O::Shr => {
                let (Some((a, t)), Some((b, _))) = (left.as_int(), right.as_int()) else {
                    return trap("bit operators need integers");
                };
                let found = match op {
                    O::BitAnd => a & b,
                    O::BitOr => a | b,
                    O::BitXor => a ^ b,
                    _ => shift(op, a, b, t)?,
                };
                Value::int(found, t)
            }
            O::Add | O::Sub | O::Mul | O::Div | O::Rem => match (left, right) {
                (
                    lhs @ (Value::Int(..) | Value::Wide(..)),
                    rhs @ (Value::Int(..) | Value::Wide(..)),
                ) => {
                    let ((a, t), (b, _)) = (number(&lhs), number(&rhs));
                    Value::int(arithmetic(op, a, b, t)?, t)
                }
                (Value::Float(a, single), Value::Float(b, _)) => {
                    let v = match op {
                        O::Add => a + b,
                        O::Sub => a - b,
                        O::Mul => a * b,
                        O::Div => a / b,
                        _ => a % b,
                    };
                    float(v, single)
                }
                _ => return trap("arithmetic needs two numbers of one type"),
            },
        })
    }

    #[allow(clippy::many_single_char_names)]
    pub fn equal(&self, left: &Value, right: &Value, depth: usize) -> Step<bool> {
        if depth > MAX_NESTING {
            return trap("values nest too deeply to compare");
        }
        let all = |a: &[Value], b: &[Value]| -> Step<bool> {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (a, b) in a.iter().zip(b.iter()) {
                if !self.equal(a, b, depth + 1)? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        Ok(match (left, right) {
            (Value::Ref(..) | Value::ByteRef(_), _) => {
                self.equal(&self.deref(left.clone())?, right, depth)?
            }
            (_, Value::Ref(..) | Value::ByteRef(_)) => {
                self.equal(left, &self.deref(right.clone())?, depth)?
            }
            (Value::Int(..) | Value::Wide(..), Value::Int(..) | Value::Wide(..)) => {
                number(left).0 == number(right).0
            }
            (Value::Obj(a), Value::Obj(b)) => match (self.object(*a)?, self.object(*b)?) {
                (Obj::Struct(t, a), Obj::Struct(u, b))
                | (Obj::Instance(t, a), Obj::Instance(u, b)) => t == u && all(a, b)?,
                (Obj::Enum(t, n, a), Obj::Enum(u, m, b)) => t == u && n == m && all(a, b)?,
                (Obj::Array(a), Obj::Array(b)) | (Obj::Tuple(a), Obj::Tuple(b)) => all(a, b)?,
                (Obj::Some(a), Obj::Some(b)) => self.equal(a, b, depth + 1)?,
                (Obj::Record(x), Obj::Record(y)) => {
                    x.len() == y.len()
                        && x.iter().zip(y).all(|(x, y)| {
                            x.0 == y.0 && self.equal(&x.1, &y.1, depth + 1).unwrap_or(false)
                        })
                }
                _ => a == b,
            },
            _ => left == right,
        })
    }

    /// Numbers, text, and then field by field.
    fn order(&self, left: &Value, right: &Value, depth: usize) -> Step<Option<Ordering>> {
        if depth > MAX_NESTING {
            return trap("values nest too deeply to compare");
        }
        Ok(match (left, right) {
            (Value::Int(..) | Value::Wide(..), Value::Int(..) | Value::Wide(..)) => {
                let ((a, t), (b, _)) = (number(left), number(right));
                if t.bits >= 128 && !t.signed {
                    Some(a.cast_unsigned().cmp(&b.cast_unsigned()))
                } else {
                    Some(a.cmp(&b))
                }
            }
            (Value::Float(a, _), Value::Float(b, _)) => a.partial_cmp(b),
            (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
            (Value::Bytes(a), Value::Bytes(b)) => Some(a.cmp(b)),
            (Value::Obj(a), Value::Obj(b)) => {
                let (
                    Obj::Struct(_, a) | Obj::Instance(_, a),
                    Obj::Struct(_, b) | Obj::Instance(_, b),
                ) = (self.object(*a)?, self.object(*b)?)
                else {
                    return trap("these values have no order");
                };
                for (a, b) in a.iter().zip(b.iter()) {
                    let found = self.order(a, b, depth + 1)?;
                    if found != Some(Ordering::Equal) {
                        return Ok(found);
                    }
                }
                Some(Ordering::Equal)
            }
            _ => return trap("these values have no order"),
        })
    }

    /// What `emit` prints.
    pub fn show(&self, value: &Value) -> String {
        let mut out = String::new();
        self.write_value(&mut out, value, 0);
        out
    }

    fn write_value(&self, out: &mut String, value: &Value, depth: usize) {
        if depth > 16 || out.len() > 1 << 20 {
            out.push_str("...");
            return;
        }
        let list = |out: &mut String, items: &[Value], open: &str, close: &str| {
            out.push_str(open);
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                if out.len() > 1 << 20 {
                    break;
                }
                self.write_value(out, item, depth + 1);
            }
            out.push_str(close);
        };
        let _ = match value {
            Value::Void | Value::Unwinding => write!(out, "void"),
            Value::None => write!(out, "None"),
            Value::Bool(b) => write!(out, "{b}"),
            Value::Int(..) | Value::Wide(..) => match number(value) {
                (v, t) if t.bits >= 128 && !t.signed => write!(out, "{}", v.cast_unsigned()),
                (v, _) => write!(out, "{v}"),
            },
            Value::Float(f, _) => write!(out, "{f}"),
            Value::Quad(q) => write!(out, "{}", quad_to_f64(**q)),
            Value::Str(s) if depth == 0 => write!(out, "{s}"),
            Value::Str(s) => write!(out, "{s:?}"),
            Value::Bytes(b) if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => {
                write!(out, "b\"{}\"", String::from_utf8_lossy(b))
            }
            Value::Bytes(b) if b.len() <= 64 => {
                b.iter().try_for_each(|byte| write!(out, "{byte:02x}"))
            }
            Value::Bytes(b) => write!(out, "{} bytes", b.len()),
            Value::Tag(t, n) => {
                let ty = &self.module.types[*t as usize];
                write!(out, "{}::{}", short(&ty.name), ty.variants[*n as usize])
            }
            Value::Format(name) => write!(out, "{name}"),
            Value::Ref(..) | Value::ByteRef(_) => {
                if let Ok(v) = self.deref(value.clone()) {
                    self.write_value(out, &v, depth + 1);
                }
                Ok(())
            }
            Value::Obj(h) => {
                let Ok(object) = self.object(*h) else {
                    return;
                };
                match object {
                    Obj::Struct(t, fields) | Obj::Instance(t, fields) => {
                        let ty = &self.module.types[*t as usize];
                        out.push_str(short(&ty.name));
                        out.push_str(" { ");
                        for (i, (name, v)) in ty.fields.iter().zip(fields.iter()).enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            let _ = write!(out, "{name}: ");
                            self.write_value(out, v, depth + 1);
                        }
                        out.push_str(" }");
                    }
                    Obj::Enum(t, n, payload) => {
                        let ty = &self.module.types[*t as usize];
                        // `Ok` and `Err` are written without a type.
                        if *t != RESULT {
                            let _ = write!(out, "{}::", short(&ty.name));
                        }
                        out.push_str(&ty.variants[*n as usize]);
                        list(out, payload, "(", ")");
                    }
                    Obj::Array(items) => list(out, items, "[", "]"),
                    Obj::Tuple(items) => list(out, items, "(", ")"),
                    Obj::Some(v) => list(out, std::slice::from_ref(v), "Some(", ")"),
                    Obj::Cell(v) => self.write_value(out, v, depth + 1),
                    Obj::Record(fields) => {
                        out.push_str("{ ");
                        for (i, (name, v)) in fields.iter().enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            let _ = write!(out, "{name}: ");
                            self.write_value(out, v, depth + 1);
                        }
                        out.push_str(" }");
                    }
                    Obj::File(f) => out.push_str(&f.path),
                    Obj::Directory { path, .. } => out.push_str(path),
                    Obj::Blob { len, .. } => {
                        let _ = write!(out, "{len} bytes");
                    }
                    Obj::Identity { sig, .. } => self.write_value(out, sig, depth + 1),
                    Obj::Binary(_) => out.push_str("Binary"),
                    Obj::Cursor { .. } => out.push_str("Cursor"),
                    Obj::Stream { .. } => out.push_str("Stream"),
                    Obj::Digest(_) => out.push_str("Digest"),
                    Obj::Archive { .. } => out.push_str("Archive"),
                }
                Ok(())
            }
        };
    }
}

fn float(v: f64, single: bool) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    let v = if single { f64::from(v as f32) } else { v };
    Value::Float(v, single)
}

/// Operators on two integers of up to 64 bits. `None` for `&&`, `||`, `===`.
#[inline(always)]
fn ints(op: BinaryOp, a: i64, b: i64, t: IntTy) -> Step<Option<Value>> {
    use BinaryOp as O;
    Ok(Some(match op {
        O::Add | O::Sub | O::Mul | O::Div | O::Rem => Value::Int(arithmetic64(op, a, b, t)?, t),
        O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge => Value::Bool(compare(op, a, b, t)),
        O::BitAnd | O::BitOr | O::BitXor | O::Shl | O::Shr => bit_ints(op, a, b, t)?,
        O::And | O::Or | O::Same => return Ok(None),
    }))
}

/// Kept out of line: inside the loop it slows every other instruction.
#[inline(never)]
fn bit_ints(op: BinaryOp, a: i64, b: i64, t: IntTy) -> Step<Value> {
    use BinaryOp as O;
    Ok(match op {
        O::BitAnd => Value::Int(a & b, t),
        O::BitOr => Value::Int(a | b, t),
        O::BitXor => Value::Int(a ^ b, t),
        _ => {
            let wide = if t.signed {
                i128::from(a)
            } else {
                i128::from(a.cast_unsigned())
            };
            // A negative count reads as a huge one, which traps.
            Value::int(shift(op, wide, i128::from(b.cast_unsigned()), t)?, t)
        }
    })
}

#[inline(always)]
fn compare(op: BinaryOp, a: i64, b: i64, t: IntTy) -> bool {
    use BinaryOp as O;
    let order = if t.signed {
        a.cmp(&b)
    } else {
        a.cast_unsigned().cmp(&b.cast_unsigned())
    };
    match op {
        O::Eq => order.is_eq(),
        O::Ne => order.is_ne(),
        O::Lt => order.is_lt(),
        O::Le => order.is_le(),
        O::Gt => order.is_gt(),
        _ => order.is_ge(),
    }
}

/// Checked arithmetic at the width of `t`.
#[inline(always)]
fn arithmetic64(op: BinaryOp, a: i64, b: i64, t: IntTy) -> Step<i64> {
    use BinaryOp as O;
    if matches!(op, O::Div | O::Rem) && b == 0 {
        return trap("division by zero");
    }
    let spare = 64 - u32::from(t.bits);
    let found = if t.signed {
        match op {
            O::Add => a.checked_add(b),
            O::Sub => a.checked_sub(b),
            O::Mul => a.checked_mul(b),
            O::Div => a.checked_div(b),
            _ => Some(a.wrapping_rem(b)),
        }
        .filter(|v| (v << spare) >> spare == *v)
    } else {
        let (a, b) = (a.cast_unsigned(), b.cast_unsigned());
        match op {
            O::Add => a.checked_add(b),
            O::Sub => a.checked_sub(b),
            O::Mul => a.checked_mul(b),
            O::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        }
        .filter(|v| (v << spare) >> spare == *v)
        .map(u64::cast_signed)
    };
    found.map_or_else(|| trap("arithmetic overflow"), Ok)
}

/// `v` cut to the width of `t`, as `<<` and `~` leave it.
fn truncate(v: i128, t: IntTy) -> i128 {
    if t.bits >= 128 {
        return v;
    }
    let spare = 128 - u32::from(t.bits);
    if t.signed {
        (v << spare) >> spare
    } else {
        ((v.cast_unsigned() << spare) >> spare).cast_signed()
    }
}

/// `>>` keeps the sign of signed numbers. A count of the width or more traps.
fn shift(op: BinaryOp, a: i128, count: i128, t: IntTy) -> Step<i128> {
    let Some(n) = u32::try_from(count).ok().filter(|n| *n < u32::from(t.bits)) else {
        return trap("shift by the width of the number or more");
    };
    Ok(match op {
        BinaryOp::Shl => truncate(a << n, t),
        _ if t.signed => a >> n,
        _ => (a.cast_unsigned() >> n).cast_signed(),
    })
}

/// For values already matched as integers.
fn number(v: &Value) -> (i128, IntTy) {
    v.as_int().unwrap_or((0, crate::value::I64))
}

fn arithmetic(op: BinaryOp, a: i128, b: i128, ty: IntTy) -> Step<i128> {
    use BinaryOp as O;
    if matches!(op, O::Div | O::Rem) && b == 0 {
        return trap("division by zero");
    }
    let found = if ty.bits >= 128 && !ty.signed {
        let (a, b) = (a.cast_unsigned(), b.cast_unsigned());
        match op {
            O::Add => a.checked_add(b),
            O::Sub => a.checked_sub(b),
            O::Mul => a.checked_mul(b),
            O::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        }
        .map(u128::cast_signed)
    } else {
        match op {
            O::Add => a.checked_add(b),
            O::Sub => a.checked_sub(b),
            O::Mul => a.checked_mul(b),
            O::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        }
        .filter(|v| ty.fits(*v))
    };
    found.map_or_else(|| trap("arithmetic overflow"), Ok)
}

/// The binary128 closest to `magnitude`, exact up to 113 significant bits.
fn quad_from_int(negative: bool, magnitude: u128) -> u128 {
    let sign = u128::from(negative) << 127;
    if magnitude == 0 {
        return sign;
    }
    let top = 127 - magnitude.leading_zeros();
    let fraction = if top <= 112 {
        magnitude << (112 - top)
    } else {
        magnitude >> (top - 112)
    } & ((1 << 112) - 1);
    sign | (u128::from(16383 + top) << 112) | fraction
}

fn quad_from_f64(v: f64) -> u128 {
    let bits = v.to_bits();
    let sign = u128::from(bits >> 63) << 127;
    let exponent = (bits >> 52) & 0x7FF;
    let fraction = u128::from(bits & ((1 << 52) - 1));
    match exponent {
        0 if fraction == 0 => sign,
        // A subnormal `f64` is normal in binary128.
        0 => {
            let top = 127 - fraction.leading_zeros();
            let rest = (fraction << (112 - top)) & ((1 << 112) - 1);
            sign | (u128::from(16383 - 1074 + top) << 112) | rest
        }
        0x7FF => sign | (0x7FFF << 112) | (fraction << 60),
        e => sign | (u128::from(e + 16383 - 1023) << 112) | (fraction << 60),
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp
)]
fn cast(value: &Value, to: Cast) -> Step {
    let wide = |t: IntTy| t.bits >= 128 && !t.signed;
    if let Some((v, from)) = value.as_int() {
        return Ok(match to {
            Cast::Int(t) => {
                // Negative bits under `u128` mean a value above `i128::MAX`.
                let fits = if wide(from) && v < 0 {
                    wide(t)
                } else {
                    (!wide(t) || v >= 0 || wide(from)) && t.fits(v)
                };
                if !fits {
                    return trap("the value does not fit the target type");
                }
                Value::int(v, t)
            }
            Cast::Float { single } => {
                let f = if wide(from) {
                    v.cast_unsigned() as f64
                } else {
                    v as f64
                };
                float(f, single)
            }
            Cast::Quad => Value::Quad(Rc::new(if wide(from) {
                quad_from_int(false, v.cast_unsigned())
            } else {
                quad_from_int(v < 0, v.unsigned_abs())
            })),
        });
    }
    Ok(match (value, to) {
        (&Value::Float(f, _), Cast::Int(t)) => {
            let whole = f.trunc();
            let limit = 2_f64.powi(127);
            if !(whole >= -limit && whole < limit && t.fits(whole as i128)) {
                return trap("the value does not fit the target type");
            }
            Value::int(whole as i128, t)
        }
        (&Value::Float(f, _), Cast::Float { single }) => float(f, single),
        (&Value::Float(f, _), Cast::Quad) => Value::Quad(Rc::new(quad_from_f64(f))),
        (Value::Quad(q), Cast::Quad) => Value::Quad(Rc::clone(q)),
        (Value::Quad(q), to) => return cast(&Value::Float(quad_to_f64(**q), false), to),
        _ => return trap("only numbers can be cast"),
    })
}

/// A type's name without the module it is declared in.
fn short(name: &str) -> &str {
    name.rsplit_once("::").map_or(name, |p| p.1)
}

#[cfg(test)]
mod tests {
    use super::{quad_from_f64, quad_from_int};
    use lunitte_formats::quad_to_f64;

    #[test]
    fn quads_round_trip() {
        for v in [0.0, 1.0, -2.5, 1e300, 5e-324, f64::INFINITY] {
            assert_eq!(quad_to_f64(quad_from_f64(v)).to_bits(), v.to_bits());
        }
        assert_eq!(quad_from_int(false, 3), quad_from_f64(3.0));
        assert_eq!(
            quad_from_int(true, 1 << 60),
            quad_from_f64(-(2_f64.powi(60)))
        );
    }
}
