//! Functions of basic blocks over registers. A register is one word: a number,
//! or a reference into the heap (0 refers to nothing).

use crate::heap::{Layout, Shape};
use lunitte_syntax::Span;

pub type Reg = u32;

/// Width and signedness of an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntTy {
    pub bits: u8,
    pub signed: bool,
}

impl IntTy {
    /// The floats `low..high` are those whose integer part fits.
    #[must_use]
    pub fn float_bounds(self) -> (f64, f64) {
        let span = 2_f64.powi(i32::from(self.bits));
        if self.signed {
            (-span / 2.0, span / 2.0)
        } else {
            (0.0, span)
        }
    }

    pub const BOOL: Self = Self {
        bits: 8,
        signed: false,
    };
    pub const U8: Self = Self {
        bits: 8,
        signed: false,
    };
    pub const U64: Self = Self {
        bits: 64,
        signed: false,
    };
    pub const I64: Self = Self {
        bits: 64,
        signed: true,
    };

    /// Whether every value of `from` is one of `self`.
    #[must_use]
    pub fn covers(self, from: Self) -> bool {
        if self.signed == from.signed {
            self.bits >= from.bits
        } else {
            self.signed && self.bits > from.bits
        }
    }

    /// Whether the word holding a value of `from` also is one of `self`.
    #[must_use]
    pub fn holds(self, from: Self, word: u64) -> bool {
        let value = if from.signed {
            i128::from(word.cast_signed())
        } else {
            i128::from(word)
        };
        let span = 1_i128 << self.bits;
        if self.signed {
            (-(span / 2)..span / 2).contains(&value)
        } else {
            (0..span).contains(&value)
        }
    }
}

/// What `Inst::Scan` finds out about a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scan {
    /// The sum as a `u64`; it has none when it does not fit.
    Sum,
    /// The sum as an `i64`.
    SignedSum,
    /// How many elements are the value.
    Count,
    /// The first position of the value, `u64::MAX` when it is not there.
    Find,
}

impl Scan {
    #[must_use]
    pub fn number(self) -> u64 {
        match self {
            Self::Sum => 0,
            Self::SignedSum => 1,
            Self::Count => 2,
            Self::Find => 3,
        }
    }

    #[must_use]
    pub fn numbered(n: u64) -> Self {
        match n {
            0 => Self::Sum,
            1 => Self::SignedSum,
            2 => Self::Count,
            _ => Self::Find,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Operations on `f64` words. An `f32` is one too, rounded after each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Cmp(CmpOp),
}

/// Conversions into or out of a float.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Convert {
    FromInt {
        signed: bool,
    },
    ToInt(IntTy),
    /// To the nearest `f32`.
    Round,
}

/// An operation the runtime performs on files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Native {
    /// The arguments of the program, in a list of this layout.
    Arguments(u32),
    Open,
    Close,
    Flush,
    WriteAll,
    Read,
    Len,
    Stream,
    Next,
    Cursor,
    Position,
    Remaining,
    Seek,
    Skip,
    Align,
    /// Whether the signature of this `format` is there.
    Matches(u32),
    Inspect {
        format: u32,
        form: u32,
    },
    /// Reads and moves past what it read; `Peek` stays.
    Decode {
        wire: u32,
        form: u32,
    },
    Peek {
        wire: u32,
        form: u32,
    },
    /// The path of a file.
    Path,
    /// A new SHA-256, what it takes in and what it comes to.
    Sha256,
    Update,
    Finalize,
    /// Bytes as text, in one of the `Encoding`s.
    Encode,
    DirOpen,
    DirClose,
    /// The files under a directory, in a list of this layout.
    Walk(u32),
    ArchiveOpen,
    ArchiveClose,
    /// The entries of an archive, in a list of this layout.
    Entries(u32),
    /// The first `format` whose signature is there, or `unknown`.
    Identify,
    /// What `inspect file { .. }` asks of one `format`: the `FormatError`, or
    /// 0, and `meta`.
    Report {
        format: u32,
        form: u32,
    },
    /// Starts an operation that may need codecs of the program.
    CodecBegin,
    /// Which codec the last read needs, counting from 1, and the cursor over
    /// its input. 0 ends the operation.
    CodecWanted,
    /// What that codec returned, as this kind of value.
    CodecSupply(u32),
    /// Stops: a slice asked for more than its list has.
    BadRange,
    /// A negative index or size.
    BadPosition,
}

impl Native {
    /// Its number in compiled code, and back: the kind, then what it carries.
    #[must_use]
    pub fn number(self) -> u64 {
        let pack = |kind: u64, a: u32, b: u32| kind | u64::from(a) << 8 | u64::from(b) << 32;
        match self {
            Self::Open => 0,
            Self::Close => 1,
            Self::Flush => 2,
            Self::WriteAll => 3,
            Self::Read => 4,
            Self::Len => 5,
            Self::Stream => 6,
            Self::Next => 7,
            Self::Cursor => 8,
            Self::Position => 9,
            Self::Remaining => 10,
            Self::Seek => 11,
            Self::Skip => 12,
            Self::Align => 13,
            Self::Arguments(layout) => pack(14, 0, layout),
            Self::Matches(format) => pack(15, 0, format),
            Self::Inspect { format, form } => pack(16, format, form),
            Self::Decode { wire, form } => pack(17, wire, form),
            Self::Peek { wire, form } => pack(18, wire, form),
            Self::Path => 19,
            Self::Sha256 => 20,
            Self::Update => 21,
            Self::Finalize => 22,
            Self::Encode => 23,
            Self::DirOpen => 24,
            Self::DirClose => 25,
            Self::Walk(layout) => pack(26, 0, layout),
            Self::ArchiveOpen => 27,
            Self::ArchiveClose => 28,
            Self::Entries(layout) => pack(29, 0, layout),
            Self::Identify => 30,
            Self::Report { format, form } => pack(31, format, form),
            Self::CodecBegin => 32,
            Self::CodecWanted => 33,
            Self::CodecSupply(kind) => pack(34, 0, kind),
            Self::BadRange => 35,
            Self::BadPosition => 36,
        }
    }

    #[must_use]
    pub fn numbered(n: u64) -> Self {
        let (a, b) = ((n >> 8) as u32 & 0x00FF_FFFF, (n >> 32) as u32);
        match n & 0xFF {
            0 => Self::Open,
            1 => Self::Close,
            2 => Self::Flush,
            3 => Self::WriteAll,
            4 => Self::Read,
            5 => Self::Len,
            6 => Self::Stream,
            7 => Self::Next,
            8 => Self::Cursor,
            9 => Self::Position,
            10 => Self::Remaining,
            11 => Self::Seek,
            12 => Self::Skip,
            13 => Self::Align,
            14 => Self::Arguments(b),
            15 => Self::Matches(b),
            16 => Self::Inspect { format: a, form: b },
            17 => Self::Decode { wire: a, form: b },
            18 => Self::Peek { wire: a, form: b },
            19 => Self::Path,
            20 => Self::Sha256,
            21 => Self::Update,
            22 => Self::Finalize,
            23 => Self::Encode,
            24 => Self::DirOpen,
            25 => Self::DirClose,
            26 => Self::Walk(b),
            27 => Self::ArchiveOpen,
            28 => Self::ArchiveClose,
            29 => Self::Entries(b),
            30 => Self::Identify,
            31 => Self::Report { format: a, form: b },
            32 => Self::CodecBegin,
            33 => Self::CodecWanted,
            34 => Self::CodecSupply(b),
            35 => Self::BadRange,
            _ => Self::BadPosition,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Inst {
    /// Its results are what `files::Outcome` writes. Up to three arguments.
    Native {
        dsts: Vec<Reg>,
        op: Native,
        args: Vec<Reg>,
        site: u32,
    },
    Float(Reg, FloatOp, Reg, Reg),
    Convert {
        dst: Reg,
        src: Reg,
        how: Convert,
        site: u32,
    },
    Const(Reg, u64),
    Move(Reg, Reg),
    /// Checked at the width of the type. The result has that type.
    Bin(Reg, BinOp, IntTy, Reg, Reg, u32),
    Cmp(Reg, CmpOp, IntTy, Reg, Reg),
    Cast {
        dst: Reg,
        src: Reg,
        from: IntTy,
        to: IntTy,
        site: u32,
    },
    /// Stops: `main` failed with the error, shown with the shape.
    Fail(u32, Reg),
    /// `!` of a `bool`.
    Not(Reg, Reg),
    Call {
        dsts: Vec<Reg>,
        function: u32,
        args: Vec<Reg>,
        site: u32,
    },
    /// Calls what the class of `args[0]` has in `method` of the method table.
    Virtual {
        dsts: Vec<Reg>,
        method: u32,
        args: Vec<Reg>,
        site: u32,
    },
    /// A new object of a fixed layout, its words zero.
    New(Reg, u32),
    /// Word `.2` of the object in `.1`.
    Load(Reg, Reg, u32),
    Store(Reg, u32, Reg),
    /// Word `.3` of what a reference names: an object, or a list, and a
    /// position in it.
    RefGet(Reg, Reg, Reg, u32),
    RefSet(Reg, Reg, u32, Reg),
    /// A constant byte string, freshly allocated.
    Bytes(Reg, u32),
    NewList(Reg, u32),
    Len(Reg, Reg),
    /// The words of the element a `for` is at, whose index is below the
    /// length: lists never get shorter.
    Each {
        bytes: bool,
        dsts: Vec<Reg>,
        list: Reg,
        index: Reg,
    },
    /// Where the bytes of a list start, as a plain word that a collection does
    /// not update. Only around a loop that neither allocates nor calls.
    Open(Reg, Reg),
    /// Byte `index` from where `Open` said.
    Byte {
        dst: Reg,
        start: Reg,
        index: Reg,
    },
    /// Adds one to the index of a `for`, which the length bounds.
    Step(Reg),
    /// The words of an element.
    Get {
        /// The list is a byte list.
        bytes: bool,
        dsts: Vec<Reg>,
        list: Reg,
        index: Reg,
        site: u32,
    },
    Set {
        bytes: bool,
        list: Reg,
        index: Reg,
        srcs: Vec<Reg>,
        site: u32,
    },
    Push(Reg, Vec<Reg>),
    /// A copy that shares no list with the original.
    Clone(Reg, Reg),
    /// Whether two byte strings hold the same bytes.
    BytesEq(Reg, Reg, Reg),
    /// Goes through a list of integers: `sum`, or how often or where `value`
    /// is in it. It allocates nothing.
    Scan {
        dst: Reg,
        op: Scan,
        list: Reg,
        value: Reg,
        site: u32,
    },
    Emit(u32, Vec<Reg>),
    Wide {
        dsts: Vec<Reg>,
        op: crate::wide::WideOp,
        args: Vec<Reg>,
        site: u32,
    },
    /// Whether two values of a shape compare as `op`: the words of one, then
    /// of the other.
    Compare {
        dst: Reg,
        shape: u32,
        op: CmpOp,
        args: Vec<Reg>,
    },
    Assert(Reg, u32),
    /// Stops when the register is 0: there is no field of the name that the
    /// constant byte string `.1` holds.
    Present(Reg, u32, u32),
}

impl Inst {
    /// The registers this instruction reads.
    #[must_use]
    pub fn reads(&self) -> Vec<Reg> {
        let mut all = self.clone();
        let mut out = Vec::new();
        all.each_read(|r| out.push(*r));
        out
    }

    /// Visits the registers this instruction reads.
    pub fn each_read(&mut self, mut read: impl FnMut(&mut Reg)) {
        match self {
            Self::Const(..) | Self::New(..) | Self::Bytes(..) | Self::NewList(..) => {}
            Self::Move(_, a)
            | Self::Not(_, a)
            | Self::Load(_, a, _)
            | Self::Len(_, a)
            | Self::Step(a)
            | Self::Clone(_, a)
            | Self::Assert(a, _)
            | Self::Present(a, ..)
            | Self::Fail(_, a)
            | Self::Convert { src: a, .. }
            | Self::Cast { src: a, .. } => read(a),
            Self::Float(_, _, a, b)
            | Self::Bin(_, _, _, a, b, _)
            | Self::Cmp(_, _, _, a, b)
            | Self::Store(a, _, b)
            | Self::BytesEq(_, a, b)
            | Self::RefGet(_, a, b, _) => {
                read(a);
                read(b);
            }
            Self::Call { args, .. }
            | Self::Virtual { args, .. }
            | Self::Native { args, .. }
            | Self::Emit(_, args)
            | Self::Compare { args, .. }
            | Self::Wide { args, .. } => {
                args.iter_mut().for_each(read);
            }
            Self::RefSet(a, b, _, c) => {
                read(a);
                read(b);
                read(c);
            }
            Self::Open(_, list) => read(list),
            Self::Scan { list, value, .. } => {
                read(list);
                read(value);
            }
            Self::Byte { start, index, .. } => {
                read(start);
                read(index);
            }
            Self::Get { list, index, .. } | Self::Each { list, index, .. } => {
                read(list);
                read(index);
            }
            Self::Set {
                list, index, srcs, ..
            } => {
                read(list);
                read(index);
                srcs.iter_mut().for_each(read);
            }
            Self::Push(list, srcs) => {
                read(list);
                srcs.iter_mut().for_each(read);
            }
        }
    }

    /// The registers this instruction writes.
    #[must_use]
    pub fn writes(&self) -> Vec<Reg> {
        match self {
            Self::Const(d, _)
            | Self::Move(d, _)
            | Self::Bin(d, ..)
            | Self::Cmp(d, ..)
            | Self::Cast { dst: d, .. }
            | Self::Float(d, ..)
            | Self::Convert { dst: d, .. }
            | Self::Not(d, _)
            | Self::New(d, _)
            | Self::Load(d, ..)
            | Self::Open(d, _)
            | Self::Byte { dst: d, .. }
            | Self::Bytes(d, _)
            | Self::NewList(d, _)
            | Self::Len(d, _)
            | Self::Step(d)
            | Self::Clone(d, _)
            | Self::BytesEq(d, ..)
            | Self::Scan { dst: d, .. }
            | Self::RefGet(d, ..)
            | Self::Compare { dst: d, .. } => vec![*d],
            Self::Call { dsts, .. }
            | Self::Virtual { dsts, .. }
            | Self::Native { dsts, .. }
            | Self::Get { dsts, .. }
            | Self::Each { dsts, .. }
            | Self::Wide { dsts, .. } => dsts.clone(),
            _ => Vec::new(),
        }
    }

    /// The one register of an instruction that only computes.
    pub fn result(&mut self) -> Option<&mut Reg> {
        match self {
            Self::Const(d, _)
            | Self::Move(d, _)
            | Self::Bin(d, ..)
            | Self::Cmp(d, ..)
            | Self::Cast { dst: d, .. }
            | Self::Float(d, ..)
            | Self::Convert { dst: d, .. }
            | Self::Not(d, _)
            | Self::Load(d, ..)
            | Self::Len(d, _) => Some(d),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Term {
    Jump(u32),
    Branch(Reg, u32, u32),
    Return(Vec<Reg>),
    /// A `match` no arm of which applied.
    Unreachable(u32),
    /// The last `defer` of a function a trap is leaving has run.
    Unwind,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub code: Vec<Inst>,
    pub end: Term,
    /// Where a trap in this block, or in a call it makes, goes on: the block
    /// running the pending `defer`s.
    pub pad: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Function {
    pub name: String,
    /// The first registers are the parameters.
    pub params: u32,
    pub returns: u32,
    /// For each register, whether it holds a reference.
    pub refs: Vec<bool>,
    /// The first block is the entry.
    pub blocks: Vec<Block>,
}

impl Term {
    pub fn each_read(&mut self, read: impl FnMut(&mut Reg)) {
        match self {
            Self::Branch(c, ..) => std::iter::once(c).for_each(read),
            Self::Return(values) => values.iter_mut().for_each(read),
            Self::Jump(_) | Self::Unreachable(_) | Self::Unwind => {}
        }
    }
}

/// Where a trap is reported.
#[derive(Debug, Clone)]
pub struct Site {
    /// Empty for the root file.
    pub module: String,
    pub span: Option<Span>,
    /// The function it is in, as a traceback names it.
    pub function: String,
}

#[derive(Debug, Default)]
pub struct Program {
    /// What `inspect` and cursors read, and how what they read is held.
    pub formats: Vec<lunitte_syntax::ast::FormatDecl>,
    pub wires: Vec<crate::decode::Wire>,
    pub forms: Vec<crate::decode::Form>,
    /// The errors the runtime raises, and what `main` may touch.
    pub errors: Vec<crate::files::Raisable>,
    pub grants: Vec<crate::files::Grant>,
    /// The codecs a `format` names, in the order the runtime counts them.
    pub codecs: Vec<String>,
    /// There is a `defer`, so traps unwind instead of stopping at once.
    pub unwinds: bool,
    pub functions: Vec<Function>,
    pub main: u32,
    /// From `lower_tests`: each test and what it may touch. When there are any,
    /// they are entered instead of `main`.
    pub tests: Vec<(u32, Vec<crate::files::Grant>)>,
    /// From `lower_codecs`: a function that runs each of `codecs`.
    pub codec_entries: Vec<u32>,
    pub layouts: Vec<Layout>,
    pub bytes: Vec<Vec<u8>>,
    pub shapes: Vec<Shape>,
    pub sites: Vec<Site>,
    /// For each layout of a class, the function of each method, or `u32::MAX`.
    pub methods: Vec<Vec<u32>>,
}

impl Program {
    /// What the runtime needs to know to reach files.
    #[must_use]
    pub fn tables(&self) -> crate::files::Tables {
        crate::files::Tables {
            errors: self.errors.clone(),
            grants: self.grants.clone(),
            codecs: self.codecs.clone(),
            wires: self.wires.clone(),
            forms: self.forms.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::IntTy;

    /// A conversion that `covers` drops has no check left, so it has to hold
    /// the smallest and largest value of where it comes from.
    #[test]
    fn what_covers_a_type_holds_its_ends() {
        let all = [8, 16, 32, 64]
            .into_iter()
            .flat_map(|bits| [false, true].map(|signed| IntTy { bits, signed }));
        for from in all.clone() {
            let span = 1_i128 << from.bits;
            let ends = if from.signed {
                [-span / 2, span / 2 - 1]
            } else {
                [0, span - 1]
            };
            for to in all.clone() {
                let holds = ends.iter().all(|v| to.holds(from, *v as u64));
                assert_eq!(to.covers(from), holds, "{from:?} to {to:?}");
            }
        }
    }
}
