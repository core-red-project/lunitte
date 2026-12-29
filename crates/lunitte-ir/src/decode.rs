//! What a cursor and `inspect` read: the format engine decodes a tree of
//! values, and the static type says how to hold it in the heap.

use crate::heap::Heap;
use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Offset, OpenMode, ResourceId, ResourceStat,
};
use lunitte_formats::Value;
use lunitte_syntax::ast::{Expr, TypeExpr};

/// How to hold a decoded value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    /// A number or a `bool`: one word.
    Word,
    /// A 128-bit number: two words.
    Wide,
    Str,
    Bytes,
    /// A list of this layout.
    List(u32, Box<Form>),
    /// The fields, one after another.
    Record(Vec<(String, Form)>),
}

impl Form {
    /// Words of the value itself.
    #[must_use]
    pub fn words(&self) -> usize {
        match self {
            Self::Record(fields) => fields.iter().map(|f| f.1.words()).sum(),
            Self::Wide => 2,
            _ => 1,
        }
    }

    /// Room `value` takes in the heap, apart from its own words.
    #[must_use]
    pub fn need(&self, value: &Value) -> usize {
        match (self, value) {
            (Self::Str, Value::Str(s)) => text(s.len()),
            (Self::Bytes, Value::Bytes(b)) => text(b.len()),
            (Self::Bytes, Value::List(items)) => text(items.len()),
            (Self::List(_, item), Value::List(items)) => {
                // The data grows by doubling.
                Heap::NEW_LIST
                    + 4 * (items.len() + 4) * (item.words() + 1)
                    + items.iter().map(|v| item.need(v)).sum::<usize>()
            }
            (Self::Record(fields), _) => fields
                .iter()
                .map(|(name, form)| value.field(name).map_or(0, |v| form.need(v)))
                .sum(),
            _ => 0,
        }
    }

    /// Appends the words of `value`. Call with `need` words free.
    pub fn write(&self, heap: &mut Heap, value: &Value, out: &mut Vec<u64>) {
        match (self, value) {
            (Self::Word, Value::Int(v)) => out.push(*v as u64),
            (Self::Word, Value::Wide(v)) => out.push(*v as u64),
            (Self::Word, Value::Float(bits)) => out.push(*bits),
            (Self::Word, Value::Bool(b)) => out.push(u64::from(*b)),
            (Self::Wide, Value::Int(v)) => out.extend([*v as u64, (*v >> 64) as u64]),
            (Self::Wide, Value::Wide(v) | Value::Quad(v)) => {
                out.extend([*v as u64, (*v >> 64) as u64]);
            }
            (Self::Str, Value::Str(s)) => out.push(heap.new_bytes(1, s.as_bytes())),
            (Self::Bytes, Value::Bytes(b)) => out.push(heap.new_bytes(1, b)),
            (Self::Bytes, Value::List(items)) => {
                let bytes: Vec<u8> = items
                    .iter()
                    .filter_map(|v| match v {
                        Value::Int(v) => u8::try_from(*v).ok(),
                        _ => None,
                    })
                    .collect();
                out.push(heap.new_bytes(1, &bytes));
            }
            (Self::List(layout, item), Value::List(items)) => {
                let list = heap.new_list(*layout);
                for (at, v) in items.iter().enumerate() {
                    let mut words = Vec::new();
                    item.write(heap, v, &mut words);
                    heap.extend(list);
                    for (n, word) in words.into_iter().enumerate() {
                        heap.set(list, at, n, word);
                    }
                }
                out.push(list);
            }
            (Self::Record(fields), _) => {
                for (name, form) in fields {
                    match value.field(name) {
                        Some(v) => form.write(heap, v, out),
                        None => out.extend(std::iter::repeat_n(0, form.words())),
                    }
                }
            }
            _ => out.extend(std::iter::repeat_n(0, self.words())),
        }
    }
}

fn text(len: usize) -> usize {
    Heap::NEW_LIST + 1 + len.div_ceil(8)
}

/// What a cursor is asked to read: a primitive or a `format`, and the lengths
/// of the arrays of it, outermost first. `None` is given at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    pub name: String,
    pub lengths: Vec<Option<u64>>,
}

impl Wire {
    /// The type the format engine decodes, with `length` for the unknown one.
    #[must_use]
    pub fn ty(&self, length: u64) -> TypeExpr {
        let path = self.name.split("::").map(str::to_owned).collect();
        self.lengths
            .iter()
            .rev()
            .fold(TypeExpr::Path(path), |elem, len| TypeExpr::Array {
                len: Box::new(Expr::Int(len.unwrap_or(length))),
                elem: Box::new(elem),
            })
    }
}

/// The file from `base` on: offsets a `format` names are relative to where the
/// cursor is.
pub(crate) struct Region<'h> {
    pub(crate) host: &'h mut dyn HostAdapter,
    pub(crate) base: u64,
}

impl HostAdapter for Region<'_> {
    fn open(&mut self, path: &str, _: OpenMode, _: &CapSet) -> Result<ResourceId, IoError> {
        Err(IoError::PermissionDenied(path.to_owned()))
    }

    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError> {
        let at = self.base.saturating_add(offset.0);
        self.host.read_at(id, Offset(at), buf)
    }

    fn write_all_at(&mut self, _: ResourceId, _: Offset, _: &[u8]) -> Result<(), IoError> {
        Err(IoError::PermissionDenied("cursor".to_owned()))
    }

    fn flush(&mut self, _: ResourceId) -> Result<(), IoError> {
        Ok(())
    }

    fn close(&mut self, _: ResourceId) -> Result<(), IoError> {
        Ok(())
    }

    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError> {
        let stat = self.host.stat(id)?;
        Ok(ResourceStat {
            size: ByteCount(stat.size.0.saturating_sub(self.base)),
            generation: stat.generation,
        })
    }

    fn list_dir(&self, path: &str, _: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        Err(IoError::NotFound(path.to_owned()))
    }
}
