//! What a cursor and `inspect` read: the format engine decodes a tree of
//! values, and the static type says how to hold it in the heap.

use crate::heap::{Heap, Kind};
use lunitte_formats::Value;
use lunitte_syntax::ast::{Expr, ExprKind, TypeExpr};

/// How to hold a decoded value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    /// A number or a `bool`: one word.
    Word,
    /// A 128-bit number: two words.
    Wide,
    /// Text.
    Str,
    /// Bytes.
    Bytes,
    /// A list of this layout.
    List(u32, Box<Form>),
    /// The fields, one after another.
    Record(Vec<(String, Form)>),
    /// A handle of a file, for the number of one.
    Handle,
    /// 1 and the value, or all zeros when there is none.
    Held(Box<Form>),
}

impl Form {
    /// Words of the value itself.
    #[must_use]
    pub fn words(&self) -> usize {
        match self {
            Self::Record(fields) => fields.iter().map(|f| f.1.words()).sum(),
            Self::Wide => 2,
            Self::Held(inner) => 1 + inner.words(),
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
            (Self::Handle, _) => Heap::HANDLE,
            (Self::Held(inner), _) => inner.need(value),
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

    /// Appends the words of `value`, dropping its bytes as they are copied so
    /// that they are not held twice. Call with `need` words free.
    pub fn write(&self, heap: &mut Heap, value: &mut Value, out: &mut Vec<u64>) {
        match (self, &mut *value) {
            (Self::Word, Value::Int(v)) => out.push(*v as u64),
            (Self::Word, Value::Wide(v)) => out.push(*v as u64),
            (Self::Word, Value::Float(bits)) => out.push(*bits),
            (Self::Word, Value::Bool(b)) => out.push(u64::from(*b)),
            (Self::Wide, Value::Int(v)) => out.extend([*v as u64, (*v >> 64) as u64]),
            (Self::Wide, Value::Wide(v) | Value::Quad(v)) => {
                out.extend([*v as u64, (*v >> 64) as u64]);
            }
            (Self::Str, Value::Str(s)) => out.push(heap.new_bytes(1, s.as_bytes())),
            (Self::Handle, Value::Int(v)) => out.push(heap.new_handle(Kind::File, *v as u64)),
            (Self::Bytes, Value::Bytes(b)) => out.push(heap.new_bytes(1, &std::mem::take(b))),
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
                for (at, v) in items.iter_mut().enumerate() {
                    let mut words = Vec::new();
                    item.write(heap, v, &mut words);
                    heap.extend(list);
                    for (n, word) in words.into_iter().enumerate() {
                        heap.set(list, at, n, word);
                    }
                }
                out.push(list);
            }
            (Self::Held(inner), _) => {
                out.push(1);
                inner.write(heap, value, out);
            }
            (Self::Record(fields), _) => {
                for (name, form) in fields {
                    let found = match &mut *value {
                        Value::Struct(all) => all.iter_mut().find(|f| &*f.0 == name.as_str()),
                        _ => None,
                    };
                    match found {
                        Some((_, v)) => form.write(heap, v, out),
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
    /// Its name.
    pub name: String,
    /// The length of each `[n]`, outermost first; `None` when computed at run time.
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
                len: Box::new(Expr::from(ExprKind::Int(len.unwrap_or(length)))),
                elem: Box::new(elem),
            })
    }
}
