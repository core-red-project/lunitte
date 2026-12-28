//! Runtime values and heap objects.

use lunitte_core::ResourceId;
use lunitte_gc::{Gc, Trace};
use sha2::Sha256;
use std::rc::Rc;

/// Width and signedness of an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntTy {
    pub bits: u8,
    pub signed: bool,
}

pub const I64: IntTy = IntTy {
    bits: 64,
    signed: true,
};
pub const U8: IntTy = IntTy {
    bits: 8,
    signed: false,
};
pub const U64: IntTy = IntTy {
    bits: 64,
    signed: false,
};

impl IntTy {
    /// `usize`, `Offset`, `Length` and `ByteCount` are 64 bits.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let signed = name.starts_with('i');
        let bits = name.trim_start_matches(['u', 'i']).parse().unwrap_or(64);
        match name {
            "usize" | "Offset" | "Length" | "ByteCount" => U64,
            _ => Self { bits, signed },
        }
    }

    /// Whether `v` is representable. A `u128` is stored as its bit pattern.
    #[must_use]
    pub fn fits(self, v: i128) -> bool {
        if self.bits >= 128 {
            return true;
        }
        if self.signed {
            let half = 1_i128 << (self.bits - 1);
            (-half..half).contains(&v)
        } else {
            v >= 0 && v < (1_i128 << self.bits)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Void,
    None,
    Bool(bool),
    /// Up to 64 bits, unsigned ones as their bit pattern.
    Int(i64, IntTy),
    /// `u128` and `i128`, the former as its bit pattern.
    Wide(Rc<i128>, IntTy),
    /// The flag marks `f32`.
    Float(f64, bool),
    /// A binary128, which holds `f80` and `f128` exactly.
    Quad(Rc<u128>),
    Str(Rc<String>),
    /// `[]u8`. Copied when written while shared.
    Bytes(Rc<Vec<u8>>),
    /// An enum variant without data: type and variant.
    Tag(u32, u32),
    Obj(Gc),
    /// A `&` to one slot of a heap object.
    Ref(Gc, u32),
    /// A `&` to one byte of the `[]u8` in a slot.
    ByteRef(Rc<(Gc, u32, u64)>),
    Format(Rc<String>),
    /// What a `defer` handler receives while a trap unwinds.
    Unwinding,
}

impl Value {
    #[must_use]
    pub fn u64(v: u64) -> Self {
        Self::Int(v.cast_signed(), U64)
    }

    /// An integer of type `ty`, which `v` must fit.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn int(v: i128, ty: IntTy) -> Self {
        if ty.bits > 64 {
            Self::Wide(Rc::new(v), ty)
        } else {
            Self::Int(v as i64, ty)
        }
    }

    #[must_use]
    pub fn as_int(&self) -> Option<(i128, IntTy)> {
        match self {
            &Self::Int(v, t) if t.signed => Some((i128::from(v), t)),
            &Self::Int(v, t) => Some((i128::from(v.cast_unsigned()), t)),
            Self::Wide(v, t) => Some((**v, *t)),
            _ => None,
        }
    }

    #[must_use]
    pub fn string(s: &str) -> Self {
        Self::Str(Rc::new(s.to_owned()))
    }

    pub(crate) fn handle(&self) -> Option<Gc> {
        match self {
            Self::Obj(h) | Self::Ref(h, _) => Some(*h),
            Self::ByteRef(r) => Some(r.0),
            _ => None,
        }
    }

    /// Heap bytes this value owns outside the heap.
    pub(crate) fn payload(&self) -> usize {
        match self {
            Self::Bytes(b) => b.len(),
            Self::Str(s) => s.len(),
            _ => 0,
        }
    }
}

/// Where the bytes of a `File` come from.
#[derive(Debug)]
pub enum Source {
    /// Found by `walk`: opened for each operation, so none stays open.
    Lazy,
    Open(ResourceId),
    /// An entry of an `Archive`, decompressed on first use.
    Entry(Box<Entry>),
}

#[derive(Debug)]
pub struct Entry {
    pub archive: Gc,
    pub method: u16,
    pub encrypted: bool,
    /// Offset of the local header in the archive.
    pub position: u64,
    pub packed: u64,
    pub size: u64,
    /// CRC32 of the uncompressed bytes.
    pub crc: u32,
}

#[derive(Debug)]
pub struct FileObj {
    pub path: Rc<str>,
    pub source: Source,
    pub closed: bool,
}

/// Fields an object holds without a second allocation.
const INLINE: usize = 3;

/// The fields of a `struct` or `class`.
#[derive(Debug, Clone)]
pub enum Fields {
    Few(u8, [Value; INLINE]),
    Many(Vec<Value>),
}

impl Fields {
    /// Takes the last `count` values of `stack`.
    pub fn take(stack: &mut Vec<Value>, count: usize) -> Self {
        let from = stack.len().saturating_sub(count);
        if count > INLINE {
            return Self::Many(stack.split_off(from));
        }
        let mut few = [Value::Void, Value::Void, Value::Void];
        for (slot, value) in few.iter_mut().zip(stack.drain(from..)) {
            *slot = value;
        }
        Self::Few(u8::try_from(count).unwrap_or(0), few)
    }
}

impl std::ops::Deref for Fields {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        match self {
            Self::Few(n, values) => &values[..usize::from(*n)],
            Self::Many(values) => values,
        }
    }
}

impl std::ops::DerefMut for Fields {
    fn deref_mut(&mut self) -> &mut [Value] {
        match self {
            Self::Few(n, values) => &mut values[..usize::from(*n)],
            Self::Many(values) => values,
        }
    }
}

#[derive(Debug)]
pub enum Obj {
    Struct(u32, Fields),
    /// A `class` instance: always shared, never copied.
    Instance(u32, Fields),
    Enum(u32, u32, Vec<Value>),
    Array(Vec<Value>),
    Tuple(Vec<Value>),
    /// A value produced by a `format` or an `inspect`.
    Record(Vec<(Rc<str>, Value)>),
    Some(Value),
    /// A local whose address is taken.
    Cell(Value),
    File(Box<FileObj>),
    Binary(Gc),
    Cursor {
        file: Gc,
        position: u64,
    },
    Stream {
        file: Gc,
        chunk: u64,
        position: u64,
    },
    Digest(Box<Sha256>),
    Directory {
        path: Rc<str>,
        closed: bool,
    },
    Archive {
        file: Gc,
        entries: Vec<Value>,
        closed: bool,
    },
    /// A large region a `format` did not load.
    Blob {
        file: Gc,
        offset: u64,
        len: u64,
    },
    Identity {
        file: Gc,
        sig: Value,
    },
}

impl Trace for Obj {
    fn trace(&self, visit: &mut dyn FnMut(Gc)) {
        let mut values = |all: &[Value]| all.iter().filter_map(Value::handle).for_each(&mut *visit);
        match self {
            Self::Struct(_, v) | Self::Instance(_, v) => values(v),
            Self::Enum(_, _, v) | Self::Array(v) | Self::Tuple(v) => values(v),
            Self::Record(fields) => fields.iter().filter_map(|f| f.1.handle()).for_each(visit),
            Self::Some(v) | Self::Cell(v) | Self::Identity { sig: v, .. } => {
                values(std::slice::from_ref(v));
                if let Self::Identity { file, .. } = self {
                    visit(*file);
                }
            }
            Self::File(f) => {
                if let Source::Entry(e) = &f.source {
                    visit(e.archive);
                }
            }
            Self::Archive { file, entries, .. } => {
                values(entries);
                visit(*file);
            }
            Self::Binary(file)
            | Self::Cursor { file, .. }
            | Self::Stream { file, .. }
            | Self::Blob { file, .. } => visit(*file),
            Self::Digest(_) | Self::Directory { .. } => {}
        }
    }

    fn size(&self) -> usize {
        let many = |v: &[Value]| {
            v.iter()
                .map(|v| size_of::<Value>() + v.payload())
                .sum::<usize>()
        };
        size_of::<Self>()
            + match self {
                Self::Struct(_, v) | Self::Instance(_, v) => many(v),
                Self::Enum(_, _, v)
                | Self::Array(v)
                | Self::Tuple(v)
                | Self::Archive { entries: v, .. } => many(v),
                Self::Record(f) => f.len() * (size_of::<(Rc<str>, Value)>()),
                Self::Some(v) | Self::Cell(v) => v.payload(),
                _ => 0,
            }
    }
}
