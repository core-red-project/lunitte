//! The instruction set and the compiled form of a program.

use crate::value::{IntTy, Value};
use lunitte_formats::FormatRegistry;
use lunitte_syntax::Span;
use lunitte_syntax::ast::{BinaryOp, InspectClause, Receiver, TypeExpr};
use lunitte_typecheck::Type;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// The type of the value a fallible call turns into when it is matched.
pub const RESULT: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cast {
    Int(IntTy),
    Float { single: bool },
    Quad,
}

/// `catch` turns the outcome into `Ok(v)` or `Err(e)` instead of raising.
#[derive(Debug, Clone, Copy)]
pub enum Op {
    Const(u32),
    Pop,
    Load(u32),
    Store(u32),
    /// Moves a local out, so it can be changed without copying.
    Take(u32),
    NewCell(u32),
    LoadCell(u32),
    StoreCell(u32),
    TakeCell(u32),
    RefCell(u32),
    GetField(u32),
    GetNamed(u32),
    SetField(u32),
    SetNamed(u32),
    TakeField(u32),
    /// Moves an element out of the list under the index.
    TakeIndex,
    RefField(u32),
    Index {
        catch: bool,
    },
    Slice {
        inclusive: bool,
        catch: bool,
    },
    SetIndex,
    RefIndex,
    /// A reference to `[]u8` and an index, to a reference to that byte.
    RefByte,
    /// Appends to the list or bytes under the value, leaving it there.
    Push,
    /// `Push` straight into a local, popping the value.
    PushLocal(u32),
    /// `local[index] = value`, with `[value, index]` popped.
    SetLocal(u32),
    /// Writes through a reference.
    StoreRef,
    TupleGet(u32),
    Copy,
    Deref,
    WrapSome,
    Struct(u32, u32),
    Instance(u32, u32),
    Enum {
        ty: u32,
        variant: u32,
        count: u32,
    },
    Array(u32),
    Bytes(u32),
    Tuple(u32),
    Binary(BinaryOp),
    Not,
    Neg,
    BitNot,
    Cast(Cast),
    Jump(u32),
    JumpIfFalse(u32),
    /// Pushes whether the value is the variant named; `ty` disambiguates.
    IsVariant {
        ty: Option<u32>,
        name: u32,
    },
    IsSome,
    Unwrap,
    Payload(u32),
    Call {
        function: u32,
        args: u32,
        catch: bool,
    },
    Method {
        name: u32,
        args: u32,
        catch: bool,
    },
    Static {
        name: u32,
        args: u32,
        catch: bool,
    },
    /// `cursor.read::<T>()` and `peek`.
    Read {
        wire: u32,
        ty: u32,
        advance: bool,
        /// The outermost length of an array is on the stack.
        sized: bool,
        catch: bool,
    },
    Inspect {
        format: u32,
        ty: u32,
        catch: bool,
    },
    InspectClauses(u32),
    Return,
    Raise,
    PushHandler(u32),
    PopHandler,
    Rethrow,
    /// Takes the next item of the iterable in `source`, or jumps to `exit`.
    Next {
        source: u32,
        index: u32,
        exit: u32,
    },
    Emit,
    Assert,
    Unreachable,
    // Superinstructions, produced by `fuse` from the ones above. An operand is
    // a local, a constant or the popped top; a `dst` is a local or `PUSH`.
    Bin {
        op: BinaryOp,
        a: u16,
        b: u16,
        dst: u16,
    },
    /// `f(a op b)`: the result is the only argument.
    CallBin {
        op: BinaryOp,
        a: u16,
        b: u16,
        function: u32,
    },
    /// `return a op b`.
    ReturnBin {
        op: BinaryOp,
        a: u16,
        b: u16,
    },
    /// Compares and jumps to `to` when false.
    Branch {
        op: BinaryOp,
        a: u16,
        b: u16,
        to: u32,
    },
    ReturnLocal(u32),
    /// The end of a loop: `local += by`, then `body` while `local op limit`.
    /// Takes the place of the addition before a `Jump` back to a `Branch`.
    Step {
        op: BinaryOp,
        local: u16,
        by: u16,
        limit: u16,
        body: u32,
    },
    Move {
        src: u16,
        dst: u16,
    },
    CastTo {
        src: u16,
        to: IntTy,
        dst: u16,
    },
    IndexL {
        list: u16,
        at: u16,
        dst: u16,
    },
    FieldL {
        local: u16,
        field: u16,
    },
}

/// The `dst` that leaves a result on the stack.
pub const PUSH: u16 = u16::MAX;

/// A value native code can hold in a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Bool,
    /// Up to 64 bits.
    Int(IntTy),
    Void,
    /// `[]u8`, as an address and a length. Only a parameter.
    Bytes,
    /// A plain struct, one register per field. Only between compiled functions.
    Struct(u32),
}

impl Scalar {
    #[must_use]
    pub fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(_) => Some(Self::Bool),
            Value::Int(_, ty) => Some(Self::Int(*ty)),
            Value::Void => Some(Self::Void),
            _ => None,
        }
    }

    /// The number this is passed around as.
    #[must_use]
    pub fn code(self) -> u32 {
        match self {
            Self::Bool => 0,
            Self::Void => 1,
            // Neither is ever passed back.
            Self::Bytes => 2,
            Self::Struct(_) => 3,
            Self::Int(t) => u32::from(t.bits) * 2 + u32::from(t.signed),
        }
    }

    #[must_use]
    pub fn value(code: u32, bits: i64) -> Value {
        match code {
            0 => Value::Bool(bits != 0),
            1 => Value::Void,
            _ => Value::Int(
                bits,
                IntTy {
                    bits: u8::try_from(code / 2).unwrap_or(64),
                    signed: code % 2 == 1,
                },
            ),
        }
    }
}

#[derive(Debug, Default)]
pub struct Function {
    /// Parameter and return types, when native code can hold all of them and
    /// the function can neither fail nor ask for a capability.
    pub scalar: Option<(Vec<Scalar>, Scalar)>,
    pub receiver: Option<Receiver>,
    pub name: String,
    pub params: u32,
    pub locals: u32,
    /// A by-value `self` is a copy.
    pub copies_self: bool,
    pub code: Vec<Op>,
    /// Module the function came from; empty for the root file.
    pub module: String,
    /// `(first instruction, source position)`, in order.
    pub spans: Vec<(u32, Span)>,
}

#[derive(Debug, Default)]
pub struct TypeInfo {
    pub name: Rc<str>,
    /// Inherited fields come first, so an index is valid in every subclass.
    pub fields: Vec<Rc<str>>,
    pub variants: Vec<Rc<str>>,
    pub methods: HashMap<Rc<str>, u32>,
    /// `methods` indexed by name, `u32::MAX` where there is none.
    pub vtable: Vec<u32>,
    /// The field types of a `struct` native code can hold in registers.
    pub plain: Option<Vec<Scalar>>,
}

/// A `(write, parameter, index)` grant from the `with` clause of `main`.
pub type Grant = (bool, Option<usize>);

#[derive(Debug, Default)]
pub struct Module {
    pub functions: Vec<Function>,
    pub types: Vec<TypeInfo>,
    pub type_ids: BTreeMap<String, u32>,
    pub consts: Vec<Value>,
    pub names: Vec<Rc<str>>,
    pub wires: Vec<TypeExpr>,
    pub statics: Vec<Type>,
    pub clauses: Vec<Vec<InspectClause>>,
    pub formats: FormatRegistry,
    pub format_names: Vec<String>,
    pub main: Option<u32>,
    pub grants: Vec<Grant>,
}
