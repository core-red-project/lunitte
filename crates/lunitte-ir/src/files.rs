//! The file operations of a program, the same for the VM and for compiled
//! code. An operation runs first and writes its result afterwards, once the
//! caller has made the room it asks for: nothing it read can move meanwhile.

use crate::decode::{Form, Region, Wire};
use crate::heap::Heap;
use crate::ir::Native;
use lunitte_binary::BinarySession;
use lunitte_core::{
    CapSet, HostAdapter, IoError, LunitteError, Offset, OpenMode, ParseError, ResourceId,
};
use lunitte_formats::{FormatRegistry, NoCodecs, Value, decode_at, inspect_with};
use lunitte_syntax::ast::{Expr, FieldSpec, FormatDecl, TypeExpr};
use std::sync::Arc;

/// What the engine decodes for a wire type.
fn field_spec(wire: &TypeExpr) -> FieldSpec {
    match wire {
        TypeExpr::Array { len, elem } => FieldSpec::Array {
            len: (**len).clone(),
            elem: Box::new(field_spec(elem)),
        },
        _ => FieldSpec::Typed {
            ty: wire.clone(),
            verify: None,
        },
    }
}

/// What the compiler tells the runtime about the program.
#[derive(Debug, Clone, Default)]
pub struct Tables {
    pub errors: Vec<Raisable>,
    pub grants: Vec<Grant>,
    pub wires: Vec<Wire>,
    pub forms: Vec<Form>,
}

/// An `enum` value the runtime can raise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raisable {
    /// As `IoError::NotFound`.
    pub name: String,
    pub layout: u32,
    pub tag: u64,
}

/// What `main` declares it may touch: whether to write, and which argument, or
/// all of them.
pub type Grant = (bool, Option<u32>);

struct File {
    id: ResourceId,
    closed: bool,
}

struct Stream {
    file: usize,
    chunk: u64,
    position: u64,
}

/// How an operation ended.
pub enum Outcome {
    /// Words that need no room.
    Words(Vec<u64>),
    /// `[0, bytes]`.
    Bytes(Vec<u8>),
    /// `[0, more, bytes]` of a stream.
    Chunk(Option<Vec<u8>>),
    /// A list of this layout holding the arguments of the program.
    Arguments(u32, Vec<String>),
    /// `[0, value]`.
    Built(Form, Value),
    /// An error, then as many zeros as the value would take.
    Raise(Raisable, usize),
    Trap(String),
}

impl Outcome {
    /// Room in the heap to write the result.
    #[must_use]
    pub fn need(&self) -> usize {
        let text = |len: usize| Heap::NEW_LIST + 1 + len.div_ceil(8);
        match self {
            Self::Words(_) | Self::Trap(_) => 0,
            Self::Bytes(b) => text(b.len()),
            Self::Chunk(b) => text(b.as_ref().map_or(0, Vec::len)),
            // The list and its data grow by doubling.
            Self::Arguments(_, all) => {
                Heap::NEW_LIST
                    + 8 * (all.len() + 4)
                    + all.iter().map(|a| text(a.len())).sum::<usize>()
            }
            Self::Built(form, value) => form.need(value),
            Self::Raise(..) => 2,
        }
    }

    /// The words of the result. Call with `need` words free.
    #[must_use]
    pub fn write(self, heap: &mut Heap) -> Vec<u64> {
        match self {
            Self::Words(words) => words,
            Self::Bytes(b) => vec![0, heap.new_bytes(1, &b)],
            Self::Chunk(Some(b)) => vec![0, 1, heap.new_bytes(1, &b)],
            Self::Chunk(None) => vec![0, 0, 0],
            Self::Arguments(layout, all) => {
                let list = heap.new_list(layout);
                for (at, argument) in all.iter().enumerate() {
                    let text = heap.new_bytes(1, argument.as_bytes());
                    heap.extend(list);
                    heap.set(list, at, 0, text);
                }
                vec![list]
            }
            Self::Built(form, value) => {
                let mut out = vec![0];
                form.write(heap, &value, &mut out);
                out
            }
            Self::Raise(error, zeros) => {
                let object = heap.new_fixed(error.layout);
                heap.words[object as usize + 1] = error.tag;
                let mut out = vec![0; 1 + zeros];
                out[0] = object;
                out
            }
            Self::Trap(_) => Vec::new(),
        }
    }
}

/// The open files of a program and what it may open.
pub struct Files {
    host: Box<dyn HostAdapter>,
    caps: CapSet,
    arguments: Vec<String>,
    tables: Tables,
    formats: FormatRegistry,
    format_names: Vec<String>,
    /// The file of each cursor and where it is.
    cursors: Vec<(u64, u64)>,
    open: Vec<File>,
    streams: Vec<Stream>,
}

impl Files {
    /// Fails when `main` names an argument that was not given.
    pub fn new(
        host: Box<dyn HostAdapter>,
        arguments: Vec<String>,
        tables: Tables,
        formats: Vec<FormatDecl>,
    ) -> Result<Self, String> {
        let mut caps = CapSet::new();
        for (write, index) in &tables.grants {
            let paths = match index {
                None => &arguments[..],
                Some(i) => arguments
                    .get(*i as usize..=*i as usize)
                    .ok_or_else(|| format!("`main` needs argument {}", i + 1))?,
            };
            for path in paths {
                if *write {
                    caps.grant_write(path);
                } else {
                    caps.grant_read(path);
                }
            }
        }
        Ok(Self {
            host,
            caps,
            arguments,
            tables,
            format_names: formats.iter().map(|f| f.name.clone()).collect(),
            formats: formats
                .into_iter()
                .fold(FormatRegistry::new(), |mut all, f| {
                    all.register(f);
                    all
                }),
            cursors: Vec::new(),
            open: Vec::new(),
            streams: Vec::new(),
        })
    }

    fn raise(&self, name: &str, zeros: usize) -> Outcome {
        match self.tables.errors.iter().find(|e| e.name == name) {
            Some(error) => Outcome::Raise(error.clone(), zeros),
            None => Outcome::Trap(name.to_owned()),
        }
    }

    fn io(&self, error: &IoError, zeros: usize) -> Outcome {
        let name = match error {
            IoError::NotFound(_) => "IoError::NotFound",
            IoError::PermissionDenied(_) => "IoError::PermissionDenied",
            IoError::UnexpectedEof => "IoError::UnexpectedEof",
            IoError::ConcurrentModification => "IoError::ConcurrentModification",
            IoError::ClosedResource => "IoError::ClosedResource",
            IoError::Other(_) => "IoError::Other",
        };
        self.raise(name, zeros)
    }

    /// The host's handle of an open file.
    fn id(&self, file: u64) -> Option<ResourceId> {
        self.open
            .get(file as usize)
            .filter(|f| !f.closed)
            .map(|f| f.id)
    }

    fn size(&self, id: ResourceId) -> Result<u64, IoError> {
        Ok(self.host.stat(id)?.size.0)
    }

    fn read(&mut self, id: ResourceId, offset: u64, len: u64) -> Result<Vec<u8>, IoError> {
        let mut out = vec![0; usize::try_from(len).map_err(|_| IoError::UnexpectedEof)?];
        let mut done = 0;
        while done < out.len() {
            let n = self
                .host
                .read_at(id, Offset(offset + done as u64), &mut out[done..])?;
            if n.0 == 0 {
                return Err(IoError::UnexpectedEof);
            }
            done += n.0 as usize;
        }
        Ok(out)
    }

    /// Raises `error` if its `enum` is one the operation declares, and stops
    /// the program otherwise: no caller can name it.
    fn fault(&self, error: LunitteError, declared: &[&str], zeros: usize) -> Outcome {
        let name = match error {
            LunitteError::Io(e) => {
                return match self.io(&e, zeros) {
                    Outcome::Raise(r, _) if !declared.contains(&"IoError") => Outcome::Trap(r.name),
                    other => other,
                };
            }
            LunitteError::Bounds(_) => "BoundsError::OutOfRange",
            LunitteError::Parse(ParseError::TruncatedStructure) => "ParseError::Truncated",
            LunitteError::Parse(
                ParseError::UnexpectedTag { .. } | ParseError::ConstraintFailed,
            ) => "ParseError::UnexpectedTag",
            LunitteError::Parse(_) => "ParseError::InvalidLength",
            LunitteError::Integrity(_) => "IntegrityError::ChecksumMismatch",
            LunitteError::Capability(_) => "IoError::PermissionDenied",
            LunitteError::Spec(message) => return Outcome::Trap(message),
        };
        if declared.iter().any(|d| name.starts_with(d)) {
            self.raise(name, zeros)
        } else {
            Outcome::Trap(name.to_owned())
        }
    }

    /// Reads the bytes the engine left in the file, `base` bytes into it.
    // shortcut: a large blob is copied at once; hold it as a range of the file
    // when that shows up in memory use.
    fn fetch(&mut self, id: ResourceId, base: u64, value: &mut Value) -> Result<(), IoError> {
        match value {
            Value::Blob { offset, len } => {
                let read = self.read(id, base + *offset, *len)?;
                *value = Value::Bytes(Arc::new(read));
            }
            Value::Struct(fields) => {
                for (_, v) in fields {
                    self.fetch(id, base, v)?;
                }
            }
            Value::List(items) => {
                for v in items {
                    self.fetch(id, base, v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether the signature of the format is there. A file that cannot be
    /// read matches nothing.
    fn matches(&mut self, file: u64, format: u32) -> bool {
        let Some(id) = self.id(file) else {
            return false;
        };
        let sig = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
            .and_then(|f| f.sig.clone());
        let (Some(sig), Ok(size)) = (sig, self.size(id)) else {
            return false;
        };
        let offset = match sig.offset {
            Some(Expr::Int(v)) => v,
            _ => 0,
        };
        sig.patterns.iter().any(|p| {
            let Expr::Bytes(p) = p else { return false };
            let len = p.len() as u64;
            offset.checked_add(len).is_some_and(|end| end <= size)
                && self.read(id, offset, len).is_ok_and(|found| found == *p)
        })
    }

    fn inspect(&mut self, file: u64, format: u32, form: u32) -> Outcome {
        const DECLARED: &[&str] = &["FormatError", "IoError"];
        let Some(form) = self.tables.forms.get(form as usize).cloned() else {
            return Outcome::Trap("no such type".to_owned());
        };
        let zeros = form.words();
        let Some(id) = self.id(file) else {
            return self.raise("IoError::ClosedResource", zeros);
        };
        let Some(decl) = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
        else {
            return Outcome::Trap("unknown format".to_owned());
        };
        let mut session = match BinarySession::new(&*self.host, id) {
            Ok(session) => session,
            Err(e) => return self.io(&e, zeros),
        };
        let report = inspect_with(
            self.host.as_mut(),
            &mut session,
            decl,
            &self.formats,
            &NoCodecs,
        );
        let report = match report {
            Ok(report) => report,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        if decl.sig.is_some() && !report.identity.matched {
            return self.raise("FormatError::Signature", zeros);
        }
        match report.structure.error {
            None => {}
            Some(LunitteError::Bounds(_)) => return self.raise("FormatError::Bounds", zeros),
            Some(LunitteError::Integrity(_)) => {
                return self.raise("FormatError::Integrity", zeros);
            }
            Some(_) => return self.raise("FormatError::Parse", zeros),
        }
        let entry = |(name, value): (String, Value)| (Arc::from(name.as_str()), value);
        let mut fields: Vec<(Arc<str>, Value)> =
            report.structure.fields.into_iter().map(entry).collect();
        let meta = report.meta.into_iter().map(entry).collect();
        fields.push((Arc::from("meta"), Value::Struct(meta)));
        let mut value = Value::Struct(fields);
        match self.fetch(id, 0, &mut value) {
            Ok(()) => Outcome::Built(form, value),
            Err(e) => self.io(&e, zeros),
        }
    }

    /// `cursor.read::<T>()`: decodes a window of the file.
    fn decode(&mut self, cursor: u64, wire: u32, form: u32, length: u64, advance: bool) -> Outcome {
        const DECLARED: &[&str] = &["ParseError", "BoundsError"];
        let (Some(form), Some(wire), Some(&(file, position))) = (
            self.tables.forms.get(form as usize).cloned(),
            self.tables.wires.get(wire as usize),
            self.cursors.get(cursor as usize),
        ) else {
            return Outcome::Trap("no such cursor".to_owned());
        };
        let ty = wire.ty(length);
        let spec = field_spec(&ty);
        let zeros = form.words();
        let Some(id) = self.id(file) else {
            return Outcome::Trap("IoError::ClosedResource".to_owned());
        };
        let mut region = Region {
            host: self.host.as_mut(),
            base: position,
        };
        let mut session = match BinarySession::new(&region, id) {
            Ok(session) => session,
            Err(e) => return self.fault(e.into(), DECLARED, zeros),
        };
        let decoded = decode_at(
            &mut region,
            &mut session,
            &spec,
            0,
            &self.formats,
            &NoCodecs,
        );
        let (mut value, used) = match decoded {
            Ok(found) => found,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        if let Err(e) = self.fetch(id, position, &mut value) {
            return self.fault(e.into(), DECLARED, zeros);
        }
        if advance && let Some(cursor) = self.cursors.get_mut(cursor as usize) {
            cursor.1 += used;
        }
        Outcome::Built(form, value)
    }

    /// The operations of a cursor that only move or look.
    fn cursor(&mut self, op: Native, cursor: u64, n: u64) -> Outcome {
        let Some(&(file, position)) = self.cursors.get(cursor as usize) else {
            return Outcome::Trap("no such cursor".to_owned());
        };
        let Some(Ok(size)) = self.id(file).map(|id| self.size(id)) else {
            return Outcome::Trap("IoError::ClosedResource".to_owned());
        };
        let to = match op {
            Native::Position => return Outcome::Words(vec![position]),
            Native::Remaining => return Outcome::Words(vec![size.saturating_sub(position)]),
            Native::Seek => Some(n),
            Native::Skip => position.checked_add(n),
            _ if n == 0 => return Outcome::Trap("cannot align to zero".to_owned()),
            _ => position.checked_next_multiple_of(n),
        };
        let Some(to) = to.filter(|to| *to <= size) else {
            return self.raise("BoundsError::OutOfRange", 0);
        };
        self.cursors[cursor as usize].1 = to;
        Outcome::Words(vec![0])
    }

    pub fn run(&mut self, op: Native, heap: &Heap, args: &[u64]) -> Outcome {
        let arg = |n: usize| args.get(n).copied().unwrap_or_default();
        let closed = |zeros| self.raise("IoError::ClosedResource", zeros);
        match op {
            Native::Cursor => {
                self.cursors.push((arg(0), 0));
                Outcome::Words(vec![self.cursors.len() as u64 - 1])
            }
            Native::Position | Native::Remaining | Native::Seek | Native::Skip | Native::Align => {
                self.cursor(op, arg(0), arg(1))
            }
            Native::Matches(format) => {
                Outcome::Words(vec![u64::from(self.matches(arg(0), format))])
            }
            Native::Inspect { format, form } => self.inspect(arg(0), format, form),
            Native::Decode { wire, form } => self.decode(arg(0), wire, form, arg(1), true),
            Native::Peek { wire, form } => self.decode(arg(0), wire, form, arg(1), false),
            Native::Arguments(layout) => Outcome::Arguments(layout, self.arguments.clone()),
            Native::Open => {
                let path = String::from_utf8_lossy(&heap.bytes(arg(0))).into_owned();
                let mode = if arg(1) == 0 {
                    OpenMode::ReadOnly
                } else {
                    OpenMode::ReadWrite
                };
                match self.host.open(&path, mode, &self.caps) {
                    Ok(id) => {
                        self.open.push(File { id, closed: false });
                        Outcome::Words(vec![0, self.open.len() as u64 - 1])
                    }
                    Err(e) => self.io(&e, 1),
                }
            }
            Native::Close => {
                let Some(id) = self.id(arg(0)) else {
                    return closed(0);
                };
                if let Some(file) = self.open.get_mut(arg(0) as usize) {
                    file.closed = true;
                }
                match self.host.close(id) {
                    Ok(()) => Outcome::Words(vec![0]),
                    Err(e) => self.io(&e, 0),
                }
            }
            Native::Flush => {
                let Some(id) = self.id(arg(0)) else {
                    return closed(0);
                };
                match self.host.flush(id) {
                    Ok(()) => Outcome::Words(vec![0]),
                    Err(e) => self.io(&e, 0),
                }
            }
            // A patch never grows the file.
            Native::WriteAll => {
                let data = heap.bytes(arg(2));
                let Some(id) = self.id(arg(0)) else {
                    return closed(0);
                };
                match self.size(id) {
                    Ok(size)
                        if arg(1)
                            .checked_add(data.len() as u64)
                            .is_none_or(|e| e > size) =>
                    {
                        self.raise("BoundsError::OutOfRange", 0)
                    }
                    Ok(_) => match self.host.write_all_at(id, Offset(arg(1)), &data) {
                        Ok(()) => Outcome::Words(vec![0]),
                        Err(e) => self.io(&e, 0),
                    },
                    Err(e) => self.io(&e, 0),
                }
            }
            // `[0, start..end]`; a range outside the file is an error to catch.
            Native::Read => {
                let (start, end) = (arg(1), arg(2));
                let Some(id) = self.id(arg(0)) else {
                    return Outcome::Trap("IoError::ClosedResource".to_owned());
                };
                let size = match self.size(id) {
                    Ok(size) => size,
                    Err(e) => return Outcome::Trap(format!("IoError: {e:?}")),
                };
                if end < start {
                    return Outcome::Trap(format!("range {start}..{end} is out of bounds"));
                }
                if end > size {
                    return self.raise("BoundsError::OutOfRange", 1);
                }
                match self.read(id, start, end - start) {
                    Ok(b) => Outcome::Bytes(b),
                    Err(e) => Outcome::Trap(format!("IoError: {e:?}")),
                }
            }
            Native::Len => match self.id(arg(0)).map(|id| self.size(id)) {
                Some(Ok(size)) => Outcome::Words(vec![size]),
                _ => Outcome::Trap("IoError::ClosedResource".to_owned()),
            },
            Native::Stream => {
                if arg(1) == 0 {
                    return Outcome::Trap("a stream needs a chunk size above zero".to_owned());
                }
                self.streams.push(Stream {
                    file: arg(0) as usize,
                    chunk: arg(1),
                    position: 0,
                });
                Outcome::Words(vec![self.streams.len() as u64 - 1])
            }
            Native::Next => {
                let Some(stream) = self.streams.get(arg(0) as usize) else {
                    return closed(2);
                };
                let (file, chunk, position) = (stream.file as u64, stream.chunk, stream.position);
                let Some(id) = self.id(file) else {
                    return closed(2);
                };
                let len = match self.size(id) {
                    Ok(size) => chunk.min(size.saturating_sub(position)),
                    Err(e) => return self.io(&e, 2),
                };
                if len == 0 {
                    return Outcome::Chunk(None);
                }
                match self.read(id, position, len) {
                    Ok(b) => {
                        self.streams[arg(0) as usize].position += len;
                        Outcome::Chunk(Some(b))
                    }
                    Err(e) => self.io(&e, 2),
                }
            }
        }
    }
}
