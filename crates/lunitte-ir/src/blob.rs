//! What a built program keeps of its source: how objects are laid out and
//! shown, its byte strings, and where its traps are.

use crate::decode::{Form, Wire};
use crate::files::{Grant, Raisable, Tables};
use crate::heap::{Layout, Shape};
use crate::ir::IntTy;

#[derive(Debug, Default)]
/// What a built executable carries besides its code.
pub struct Data {
    /// The layout of each kind of heap object.
    pub layouts: Vec<Layout>,
    /// How each kind of value is shown and compared.
    pub shapes: Vec<Shape>,
    /// The bytes.
    pub bytes: Vec<Vec<u8>>,
    /// `file:line:column` of each site.
    pub places: Vec<String>,
    /// The line a traceback has for a call made at each site.
    pub callers: Vec<String>,
    /// The tables native operations look things up in.
    pub tables: Tables,
    /// The `format` declarations, as written: the runtime parses them.
    pub formats: String,
    /// What each test of a test build may touch; empty in any other.
    pub tests: Vec<Vec<crate::files::Grant>>,
}

fn number(out: &mut Vec<u8>, n: usize) {
    out.extend(u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

fn text(out: &mut Vec<u8>, s: &[u8]) {
    number(out, s.len());
    out.extend(s);
}

fn flags(out: &mut Vec<u8>, all: &[bool]) {
    number(out, all.len());
    out.extend(all.iter().map(|f| u8::from(*f)));
}

fn form(out: &mut Vec<u8>, f: &Form) {
    match f {
        Form::Word => out.push(0),
        Form::Handle => out.push(6),
        Form::Wide => out.push(5),
        Form::Str => out.push(1),
        Form::Bytes => out.push(2),
        Form::List(layout, item) => {
            out.push(3);
            number(out, *layout as usize);
            form(out, item);
        }
        Form::Held(inner) => {
            out.push(7);
            form(out, inner);
        }
        Form::Record(fields) => {
            out.push(4);
            number(out, fields.len());
            for (name, item) in fields {
                text(out, name.as_bytes());
                form(out, item);
            }
        }
    }
}

fn shape(out: &mut Vec<u8>, s: &Shape) {
    match s {
        Shape::Int(t) => out.extend([0, t.bits, u8::from(t.signed)]),
        Shape::Bool => out.push(1),
        Shape::Float => out.push(10),
        Shape::Quad => out.push(11),
        Shape::Identity => out.push(12),
        Shape::File => out.push(16),
        Shape::Directory => out.push(17),
        Shape::Handle(name) => {
            out.push(18);
            text(out, name.as_bytes());
        }
        Shape::Behind(inner) => {
            out.push(15);
            shape(out, inner);
        }
        Shape::Held(inner) => {
            out.push(19);
            shape(out, inner);
        }
        Shape::Maybe(inner) => {
            out.push(14);
            shape(out, inner);
        }
        Shape::Str => out.push(2),
        Shape::Bytes => out.push(3),
        Shape::List(item) => {
            out.push(4);
            shape(out, item);
        }
        Shape::Option(inner, niche) => {
            out.extend([5, u8::from(*niche)]);
            shape(out, inner);
        }
        Shape::Tuple(items) => {
            out.push(6);
            number(out, items.len());
            for item in items {
                shape(out, item);
            }
        }
        Shape::Struct(name, fields) => {
            out.push(7);
            text(out, name.as_bytes());
            number(out, fields.len());
            for (field, s) in fields {
                text(out, field.as_bytes());
                shape(out, s);
            }
        }
        Shape::Object => out.push(8),
        Shape::Variant(name, items) => {
            out.push(9);
            text(out, name.as_bytes());
            number(out, items.len());
            for item in items {
                shape(out, item);
            }
        }
    }
}

fn grants(out: &mut Vec<u8>, list: &[Grant]) {
    number(out, list.len());
    for (write, which) in list {
        out.push(u8::from(*write));
        number(out, which.map_or(0, |i| i as usize + 1));
    }
}

impl Data {
    #[must_use]
    /// The bytes that are embedded in the executable.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        number(&mut out, self.layouts.len());
        for layout in &self.layouts {
            match layout {
                Layout::Fixed { refs, shape } => {
                    out.push(0);
                    flags(&mut out, refs);
                    number(&mut out, *shape as usize);
                }
                Layout::List { data, stride } => {
                    out.push(1);
                    number(&mut out, *data as usize);
                    number(&mut out, *stride as usize);
                }
                Layout::Data { refs } => {
                    out.push(2);
                    flags(&mut out, refs);
                }
                Layout::Bytes => out.push(3),
            }
        }
        number(&mut out, self.shapes.len());
        for item in &self.shapes {
            shape(&mut out, item);
        }
        number(&mut out, self.bytes.len());
        for item in &self.bytes {
            text(&mut out, item);
        }
        number(&mut out, self.places.len());
        self.places
            .iter()
            .for_each(|p| text(&mut out, p.as_bytes()));
        number(&mut out, self.callers.len());
        self.callers
            .iter()
            .for_each(|p| text(&mut out, p.as_bytes()));
        number(&mut out, self.tables.errors.len());
        for error in &self.tables.errors {
            text(&mut out, error.name.as_bytes());
            number(&mut out, error.layout as usize);
            out.extend(error.tag.to_le_bytes());
        }
        grants(&mut out, &self.tables.grants);
        number(&mut out, self.tests.len());
        for test in &self.tests {
            grants(&mut out, test);
        }
        number(&mut out, self.tables.wires.len());
        for wire in &self.tables.wires {
            text(&mut out, wire.name.as_bytes());
            number(&mut out, wire.lengths.len());
            for length in &wire.lengths {
                out.push(u8::from(length.is_some()));
                out.extend(length.unwrap_or_default().to_le_bytes());
            }
        }
        number(&mut out, self.tables.forms.len());
        for item in &self.tables.forms {
            form(&mut out, item);
        }
        number(&mut out, self.tables.codecs.len());
        for name in &self.tables.codecs {
            text(&mut out, name.as_bytes());
        }
        text(&mut out, self.formats.as_bytes());
        out
    }

    /// `None` when `input` was not written by `encode`.
    #[must_use]
    pub fn decode(input: &[u8]) -> Option<Self> {
        let mut r = Reader(input);
        let layouts = r.all(|r| {
            Some(match r.byte()? {
                0 => Layout::Fixed {
                    refs: r.all(Reader::flag)?,
                    shape: r.number()?,
                },
                1 => Layout::List {
                    data: r.number()?,
                    stride: r.number()?,
                },
                2 => Layout::Data {
                    refs: r.all(Reader::flag)?,
                },
                3 => Layout::Bytes,
                _ => return None,
            })
        })?;
        let shapes = r.all(Reader::shape)?;
        let bytes = r.all(Reader::text)?;
        let places = r.all(|r| String::from_utf8(r.text()?).ok())?;
        let callers = r.all(|r| String::from_utf8(r.text()?).ok())?;
        let errors = r.all(|r| {
            Some(Raisable {
                name: String::from_utf8(r.text()?).ok()?,
                layout: r.number()?,
                tag: r.long()?,
            })
        })?;
        let grants = r.grants()?;
        let tests = r.all(Reader::grants)?;
        let tables = Tables {
            errors,
            grants,
            wires: r.all(|r| {
                Some(Wire {
                    name: r.string()?,
                    lengths: r.all(|r| {
                        let known = r.flag()?;
                        Some(known.then_some(r.long()?))
                    })?,
                })
            })?,
            forms: r.all(Reader::form)?,
            codecs: r.all(Reader::string)?,
        };
        Some(Self {
            layouts,
            shapes,
            bytes,
            places,
            callers,
            tables,
            formats: r.string()?,
            tests,
        })
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn grants(&mut self) -> Option<Vec<Grant>> {
        self.all(|r| {
            let write = r.flag()?;
            let which = r.number()?;
            Some((write, which.checked_sub(1)))
        })
    }

    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    fn flag(&mut self) -> Option<bool> {
        self.byte().map(|b| b != 0)
    }

    fn number(&mut self) -> Option<u32> {
        let (four, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*four))
    }

    fn long(&mut self) -> Option<u64> {
        let (eight, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_le_bytes(*eight))
    }

    fn all<T>(&mut self, mut one: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let count = self.number()?;
        (0..count).map(|_| one(self)).collect()
    }

    fn text(&mut self) -> Option<Vec<u8>> {
        self.all(Self::byte)
    }

    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.text()?).ok()
    }

    fn form(&mut self) -> Option<Form> {
        Some(match self.byte()? {
            0 => Form::Word,
            6 => Form::Handle,
            5 => Form::Wide,
            1 => Form::Str,
            2 => Form::Bytes,
            7 => Form::Held(Box::new(self.form()?)),
            3 => Form::List(self.number()?, Box::new(self.form()?)),
            4 => Form::Record(self.all(|r| Some((r.string()?, r.form()?)))?),
            _ => return None,
        })
    }

    fn shape(&mut self) -> Option<Shape> {
        Some(match self.byte()? {
            0 => Shape::Int(IntTy {
                bits: self.byte()?,
                signed: self.flag()?,
            }),
            1 => Shape::Bool,
            10 => Shape::Float,
            11 => Shape::Quad,
            12 => Shape::Identity,
            14 => Shape::Maybe(Box::new(self.shape()?)),
            19 => Shape::Held(Box::new(self.shape()?)),
            15 => Shape::Behind(Box::new(self.shape()?)),
            16 => Shape::File,
            17 => Shape::Directory,
            18 => Shape::Handle(self.string()?),
            2 => Shape::Str,
            3 => Shape::Bytes,
            4 => Shape::List(Box::new(self.shape()?)),
            5 => {
                let niche = self.flag()?;
                Shape::Option(Box::new(self.shape()?), niche)
            }
            6 => Shape::Tuple(self.all(Self::shape)?),
            7 => Shape::Struct(
                self.string()?,
                self.all(|r| Some((r.string()?, r.shape()?)))?,
            ),
            8 => Shape::Object,
            9 => Shape::Variant(self.string()?, self.all(Self::shape)?),
            _ => return None,
        })
    }
}
