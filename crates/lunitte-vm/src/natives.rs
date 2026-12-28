//! The standard library: files, cursors, directories, archives, and `inspect`.

// Each operation reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::codec::UserCodecs;
use crate::value::{Entry, FileObj, I64, IntTy, Obj, Source, U8, U64, Value};
use crate::vm::{Fault, Step, Vm, trap};
use lunitte_binary::{BinarySession, crc32};
use lunitte_core::{
    BoundsError, ByteCount, CapSet, DirEntry, HostAdapter, IoError, LunitteError, Offset, OpenMode,
    ParseError, ResourceId, ResourceStat,
};
use lunitte_formats::{
    FormatRegistry, InspectReport, NoCodecs, decode_at, inspect_format, inspect_with,
};
use lunitte_gc::Gc;
use lunitte_syntax::ast::{Expr, FieldSpec, FormatDecl, TypeExpr};
use lunitte_typecheck::Type;
use sha2::{Digest, Sha256};
use std::rc::Rc;

/// The format `Archive` reads ZIP files with.
const ZIP: &str = include_str!("../../../formats/zip.lun");
/// Largest archive entry that is decompressed, against zip bombs.
const MAX_ENTRY: u64 = 256 * 1024 * 1024;

/// A region already in memory, seen as a host resource.
pub(crate) struct Slice<'d>(pub(crate) &'d [u8]);

impl HostAdapter for Slice<'_> {
    fn open(&mut self, path: &str, _: OpenMode, _: &CapSet) -> Result<ResourceId, IoError> {
        Err(IoError::NotFound(path.to_owned()))
    }

    fn read_at(
        &mut self,
        _: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError> {
        let start = usize::try_from(offset.0).map_or(self.0.len(), |o| o.min(self.0.len()));
        let n = buf.len().min(self.0.len() - start);
        buf[..n].copy_from_slice(&self.0[start..start + n]);
        Ok(ByteCount(n as u64))
    }

    fn write_all_at(&mut self, _: ResourceId, _: Offset, _: &[u8]) -> Result<(), IoError> {
        Err(IoError::PermissionDenied("archive entry".to_owned()))
    }

    fn flush(&mut self, _: ResourceId) -> Result<(), IoError> {
        Ok(())
    }

    fn close(&mut self, _: ResourceId) -> Result<(), IoError> {
        Ok(())
    }

    fn stat(&self, _: ResourceId) -> Result<ResourceStat, IoError> {
        Ok(ResourceStat {
            size: ByteCount(self.0.len() as u64),
            generation: 0,
        })
    }

    fn list_dir(&self, path: &str, _: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        Err(IoError::NotFound(path.to_owned()))
    }
}

/// Where a region that a `format` left unloaded can be read from.
#[derive(Clone, Copy)]
enum Blobs {
    File(Gc),
    /// Offsets count from here, and the bytes are copied out.
    Copy(Gc, u64),
}

fn read_exact(
    host: &mut dyn HostAdapter,
    id: ResourceId,
    offset: u64,
    len: u64,
) -> Result<Vec<u8>, LunitteError> {
    let size = host.stat(id)?.size;
    let out = BoundsError {
        offset: Offset(offset),
        requested: lunitte_core::Length(len),
        available: size,
    };
    if offset.checked_add(len).is_none_or(|end| end > size.0) {
        return Err(out.into());
    }
    let mut buf = vec![0; usize::try_from(len).map_err(|_| out)?];
    if host.read_at(id, Offset(offset), &mut buf)?.0 < len {
        return Err(IoError::UnexpectedEof.into());
    }
    Ok(buf)
}

/// A file seen from `base` on, so that the offsets a `format` names are
/// relative to the cursor.
struct Region<'h> {
    host: &'h mut dyn HostAdapter,
    base: u64,
}

impl HostAdapter for Region<'_> {
    fn open(&mut self, path: &str, _: OpenMode, _: &CapSet) -> Result<ResourceId, IoError> {
        Err(IoError::NotFound(path.to_owned()))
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

/// What to decode for `wire`. `len` is the outermost array length if it is not
/// written as a number.
fn wire_spec(wire: &TypeExpr, len: Option<u64>) -> Option<FieldSpec> {
    match wire {
        TypeExpr::Array { len: written, elem } => {
            let ((Some(count), _) | (None, &Expr::Int(count))) = (len, &**written) else {
                return None;
            };
            Some(FieldSpec::Array {
                len: Expr::Int(count),
                elem: Box::new(wire_spec(elem, None)?),
            })
        }
        TypeExpr::Path(_) => Some(FieldSpec::Typed {
            ty: wire.clone(),
            verify: None,
        }),
        _ => None,
    }
}

enum Listing {
    Entries(Vec<(Rc<str>, Entry)>),
    /// It has the ZIP signature and does not parse.
    Broken,
    NotZip,
}

/// Lists a ZIP file. The directory is decoded one entry at a time: one report
/// holding all of them would hit the evaluator's limit on values.
fn zip_entries(
    host: &mut dyn HostAdapter,
    id: ResourceId,
    archive: Gc,
    registry: &FormatRegistry,
) -> Result<Listing, LunitteError> {
    let Some(zip) = registry.get("Zip") else {
        return Err(LunitteError::Spec("the ZIP format is missing".to_owned()));
    };
    let mut end = zip.clone();
    if let Some(layout) = &mut end.layout {
        layout.fields.retain(|f| f.name != "directory");
    }
    end.meta.clear();
    let mut session = BinarySession::new(&*host, id)?;
    let report = inspect_format(host, &mut session, &end, registry)?;
    let broken = if report.identity.matched {
        Listing::Broken
    } else {
        Listing::NotZip
    };
    let number = |v: Option<&lunitte_formats::Value>| match v {
        Some(lunitte_formats::Value::Int(n)) => u64::try_from(*n).unwrap_or(0),
        _ => 0,
    };
    let Some(total) = report.structure.fields.get("total") else {
        return Ok(broken);
    };
    if !report.structure.ok {
        return Ok(broken);
    }
    let spec = FieldSpec::Typed {
        ty: TypeExpr::Path(vec!["ZipEntry".to_owned()]),
        verify: None,
    };
    let mut at = number(total.field("offset"));
    let mut entries = Vec::new();
    // Every entry takes bytes, so a false count ends at the end of the file.
    for _ in 0..number(total.field("count")) {
        let decoded = decode_at(host, &mut session, &spec, at, registry, &NoCodecs);
        let (item, next) = match decoded {
            Ok(found) => found,
            Err(e @ (LunitteError::Io(_) | LunitteError::Spec(_))) => return Err(e),
            Err(_) => return Ok(broken),
        };
        at = next;
        let Some(lunitte_formats::Value::Str(name)) = item.field("name") else {
            continue;
        };
        if name.ends_with('/') {
            continue;
        }
        let local = item.field("local");
        let header = |f: &str| number(local.and_then(|l| l.field(f)));
        let entry = Entry {
            archive,
            method: u16::try_from(number(item.field("compression"))).unwrap_or(u16::MAX),
            encrypted: number(item.field("flags").and_then(|f| f.field("encrypted"))) != 0,
            position: number(item.field("position"))
                + 30
                + header("name_len")
                + header("extra_len"),
            packed: number(item.field("packed_size")),
            size: number(item.field("size")),
            crc: u32::try_from(number(item.field("crc32"))).unwrap_or(0),
        };
        entries.push((Rc::from(name.as_str()), entry));
    }
    session.ensure_unchanged(&*host)?;
    Ok(Listing::Entries(entries))
}

impl<'a> Vm<'a> {
    /// The variant `name` of a standard error enum, as a value.
    fn tag(&self, ty: &str, name: &str) -> Value {
        let id = self.module.type_ids.get(ty).copied().unwrap_or(0);
        let at = self.module.types[id as usize]
            .variants
            .iter()
            .position(|v| &**v == name)
            .and_then(|at| u32::try_from(at).ok());
        Value::Tag(id, at.unwrap_or(0))
    }

    fn raise<T>(&self, ty: &str, name: &str) -> Step<T> {
        Err(Fault::Raise(self.tag(ty, name)))
    }

    fn io(&self, error: &IoError) -> Fault {
        let name = match error {
            IoError::NotFound(_) => "NotFound",
            IoError::PermissionDenied(_) => "PermissionDenied",
            IoError::UnexpectedEof => "UnexpectedEof",
            IoError::ConcurrentModification => "ConcurrentModification",
            IoError::ClosedResource => "ClosedResource",
            IoError::Other(_) => "Other",
        };
        Fault::Raise(self.tag("IoError", name))
    }

    fn fault(&self, error: LunitteError) -> Fault {
        let (ty, name) = match error {
            LunitteError::Io(e) => return self.io(&e),
            LunitteError::Bounds(_) => ("BoundsError", "OutOfRange"),
            LunitteError::Parse(ParseError::TruncatedStructure) => ("ParseError", "Truncated"),
            LunitteError::Parse(
                ParseError::UnexpectedTag { .. } | ParseError::ConstraintFailed,
            ) => ("ParseError", "UnexpectedTag"),
            LunitteError::Parse(_) => ("ParseError", "InvalidLength"),
            LunitteError::Integrity(_) => ("IntegrityError", "ChecksumMismatch"),
            LunitteError::Capability(_) => ("IoError", "PermissionDenied"),
            LunitteError::Spec(message) => return Fault::Trap(message),
        };
        Fault::Raise(self.tag(ty, name))
    }

    /// Turns an error outside `declared` into a stop: no caller can name it.
    fn only<T>(&self, outcome: Step<T>, declared: &[&str]) -> Step<T> {
        match outcome {
            Err(Fault::Raise(Value::Tag(t, n))) => {
                let ty = &self.module.types[t as usize];
                if declared.contains(&&*ty.name) {
                    Err(Fault::Raise(Value::Tag(t, n)))
                } else {
                    trap(format!("{}::{}", ty.name, ty.variants[n as usize]))
                }
            }
            other => other,
        }
    }

    fn file_object(&self, file: Gc) -> Step<&FileObj> {
        match self.object(file)? {
            Obj::File(f) => Ok(f),
            _ => trap("expected a file"),
        }
    }

    fn file_mut(&mut self, file: Gc) -> Step<&mut FileObj> {
        match self.object_mut(file)? {
            Obj::File(f) => Ok(f),
            _ => trap("expected a file"),
        }
    }

    /// Runs `work` on the bytes behind a `File`, wherever they come from.
    fn with_source<T>(
        &mut self,
        file: Gc,
        work: impl FnOnce(&mut dyn HostAdapter, ResourceId) -> Result<T, LunitteError>,
    ) -> Step<T> {
        let found = self.file_object(file)?;
        if found.closed {
            return self.raise("IoError", "ClosedResource");
        }
        let outcome = match &found.source {
            Source::Open(id) => {
                let id = *id;
                work(self.host, id)
            }
            Source::Lazy => {
                let path = Rc::clone(&found.path);
                match self.host.open(&path, OpenMode::ReadOnly, &self.caps) {
                    Ok(id) => {
                        let outcome = work(self.host, id);
                        let _ = self.host.close(id);
                        outcome
                    }
                    Err(e) => Err(e.into()),
                }
            }
            Source::Entry(_) => {
                let data = self.entry_data(file)?;
                work(&mut Slice(&data), ResourceId(0))
            }
        };
        outcome.map_err(|e| self.fault(e))
    }

    /// Decompresses an archive entry the first time it is read.
    fn entry_data(&mut self, file: Gc) -> Step<Rc<Vec<u8>>> {
        let Source::Entry(entry) = &self.file_object(file)?.source else {
            return trap("not an archive entry");
        };
        // shortcut: one entry is cached, so reading two in turns decompresses
        // each time; keep a small LRU if programs do that.
        if let Some((cached, data)) = &self.entry_cache
            && *cached == file
        {
            return Ok(Rc::clone(data));
        }
        let Entry {
            archive,
            method,
            encrypted,
            position,
            packed,
            size,
            crc,
        } = **entry;
        if encrypted || size > MAX_ENTRY || packed > MAX_ENTRY || !matches!(method, 0 | 8) {
            return self.raise("IoError", "Other");
        }
        let raw = self.with_source(archive, |host, id| read_exact(host, id, position, packed))?;
        let limit = usize::try_from(size).unwrap_or(0);
        let data = match method {
            0 => Some(raw),
            _ => miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, limit).ok(),
        };
        let Some(data) = data.filter(|d| d.len() == limit && crc32(d) == crc) else {
            return self.raise("IoError", "Corrupted");
        };
        let data = Rc::new(data);
        self.entry_cache = Some((file, Rc::clone(&data)));
        Ok(data)
    }

    fn size(&mut self, file: Gc) -> Step<u64> {
        self.with_source(file, |host, id| Ok(host.stat(id)?.size.0))
    }

    fn read(&mut self, file: Gc, offset: u64, len: u64) -> Step<Vec<u8>> {
        self.with_source(file, |host, id| read_exact(host, id, offset, len))
    }

    /// The bytes of a `[]u8`, wherever they are kept.
    fn bytes(&mut self, value: &Value) -> Step<Rc<Vec<u8>>> {
        match self.deref(value.clone())? {
            Value::Bytes(b) => Ok(b),
            Value::Str(s) => Ok(Rc::new(s.as_bytes().to_vec())),
            Value::Obj(h) => match self.object(h)? {
                &Obj::Blob { file, offset, len } => {
                    let read = self.read(file, offset, len);
                    Ok(Rc::new(self.only(read, &[])?))
                }
                Obj::Array(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items.clone() {
                        out.push(u8::try_from(self.integer(item)?).unwrap_or(0));
                    }
                    Ok(Rc::new(out))
                }
                _ => trap("expected bytes"),
            },
            _ => trap("expected bytes"),
        }
    }

    fn length(&self, value: &Value) -> Step<u64> {
        Ok(match value {
            Value::Bytes(b) => b.len() as u64,
            Value::Str(s) => s.len() as u64,
            Value::Obj(h) => match self.object(*h)? {
                Obj::Array(v) => v.len() as u64,
                Obj::Blob { len, .. } => *len,
                _ => return trap("this value has no length"),
            },
            _ => return trap("this value has no length"),
        })
    }

    pub(crate) fn index(&mut self, container: &Value, at: u64) -> Step {
        let out = || Fault::Trap(format!("index {at} is out of bounds"));
        let usize_at = usize::try_from(at).map_err(|_| out())?;
        match container {
            Value::Bytes(b) => b
                .get(usize_at)
                .map(|b| Value::int(i128::from(*b), U8))
                .ok_or_else(out),
            Value::Obj(h) => match self.object(*h)? {
                Obj::Array(items) => items.get(usize_at).cloned().ok_or_else(out),
                &Obj::Blob { file, offset, len } if at < len => {
                    let read = self.read(file, offset + at, 1);
                    Ok(Value::int(i128::from(self.only(read, &[])?[0]), U8))
                }
                &Obj::Binary(file) => {
                    let read = self.read(file, at, 1);
                    Ok(Value::int(
                        i128::from(self.only(read, &["BoundsError"])?[0]),
                        U8,
                    ))
                }
                _ => Err(out()),
            },
            _ => Err(out()),
        }
    }

    pub(crate) fn slice(&mut self, container: &Value, start: u64, end: u64) -> Step {
        let out = || Fault::Trap(format!("range {start}..{end} is out of bounds"));
        let len = end.checked_sub(start).ok_or_else(out)?;
        if let Value::Obj(h) = container {
            match self.object(*h)? {
                &Obj::Binary(file) => {
                    let read = self.read(file, start, len);
                    return Ok(Value::Bytes(Rc::new(self.only(read, &["BoundsError"])?)));
                }
                &Obj::Blob {
                    file,
                    offset,
                    len: total,
                } if end <= total => {
                    let read = self.read(file, offset + start, len);
                    return Ok(Value::Bytes(Rc::new(self.only(read, &[])?)));
                }
                Obj::Array(items) => {
                    let range = usize::try_from(start).map_err(|_| out())?
                        ..usize::try_from(end).map_err(|_| out())?;
                    let part = items.get(range).ok_or_else(out)?.to_vec();
                    return Ok(self.alloc(Obj::Array(part)));
                }
                _ => return Err(out()),
            }
        }
        let Value::Bytes(b) = container else {
            return Err(out());
        };
        let range =
            usize::try_from(start).map_err(|_| out())?..usize::try_from(end).map_err(|_| out())?;
        Ok(Value::Bytes(Rc::new(
            b.get(range).ok_or_else(out)?.to_vec(),
        )))
    }

    /// The item at `at` of an array, byte string, or stream.
    pub(crate) fn next(&mut self, container: &Value, at: u64) -> Step<Option<Value>> {
        if let Value::Obj(h) = container {
            let h = *h;
            if let &Obj::Stream {
                file,
                chunk,
                position,
            } = self.object(h)?
            {
                let left = self.size(file)?.saturating_sub(position);
                let len = chunk.min(left);
                if len == 0 {
                    return Ok(None);
                }
                let bytes = self.read(file, position, len);
                let bytes = self.only(bytes, &["IoError"])?;
                if let Obj::Stream { position, .. } = self.object_mut(h)? {
                    *position += len;
                }
                return Ok(Some(Value::Bytes(Rc::new(bytes))));
            }
        }
        if at >= self.length(container)? {
            return Ok(None);
        }
        self.index(container, at).map(Some)
    }

    fn format(&self, name: &str) -> Step<&'a FormatDecl> {
        self.module
            .formats
            .get(name)
            .map_or_else(|| trap(format!("unknown format `{name}`")), Ok)
    }

    /// Whether the signature of `format` is present: identity only.
    fn matches(&mut self, file: Gc, format: &str) -> Step<bool> {
        let decl = self.format(format)?;
        let Some(sig) = &decl.sig else {
            return Ok(false);
        };
        let offset = match &sig.offset {
            Some(Expr::Int(v)) => *v,
            _ => 0,
        };
        let patterns: Vec<Vec<u8>> = sig
            .patterns
            .iter()
            .filter_map(|p| match p {
                Expr::Bytes(b) => Some(b.clone()),
                _ => None,
            })
            .collect();
        let found = self.with_source(file, |host, id| {
            let size = host.stat(id)?.size.0;
            for p in &patterns {
                let len = p.len() as u64;
                if offset + len <= size && read_exact(host, id, offset, len)? == *p {
                    return Ok(true);
                }
            }
            Ok(false)
        });
        // A file that cannot be read matches nothing.
        match found {
            Err(Fault::Raise(_)) => Ok(false),
            other => other,
        }
    }

    /// A value read by the format engine, as a value of static type `ty`.
    fn convert(&mut self, value: &lunitte_formats::Value, ty: &Type, blobs: Blobs) -> Step {
        use lunitte_formats::Value as F;
        let int = match ty {
            Type::Int(Some(name)) => Some(IntTy::from_name(name)),
            _ => None,
        };
        Ok(match value {
            F::Int(v) => {
                let fallback = if u64::try_from(*v).is_ok() { U64 } else { I64 };
                Value::int(*v, int.unwrap_or(fallback))
            }
            F::Wide(v) => Value::int(
                v.cast_signed(),
                IntTy {
                    bits: 128,
                    signed: false,
                },
            ),
            F::Float(bits) => Value::Float(
                f64::from_bits(*bits),
                matches!(ty, Type::Float(Some("f32"))),
            ),
            F::Quad(q) => Value::Quad(Rc::new(*q)),
            F::Bool(b) => Value::Bool(*b),
            F::Str(s) => Value::string(s),
            F::Bytes(b) => Value::Bytes(Rc::new(b.to_vec())),
            &F::Blob { offset, len } => match blobs {
                Blobs::Copy(file, base) => {
                    let read = self.read(file, base + offset, len);
                    Value::Bytes(Rc::new(self.only(read, &[])?))
                }
                Blobs::File(file) => self.alloc(Obj::Blob { file, offset, len }),
            },
            F::Struct(fields) => {
                let mut out = Vec::with_capacity(fields.len());
                for (name, v) in fields {
                    let v = self.convert(v, field_type(ty, name), blobs)?;
                    out.push((Rc::from(&**name), v));
                }
                self.alloc(Obj::Record(out))
            }
            F::List(items) => {
                let item = match ty {
                    Type::Slice(t) | Type::Array(t) => &**t,
                    _ => &Type::Unknown,
                };
                if *item == Type::Int(Some("u8")) {
                    let bytes = items
                        .iter()
                        .filter_map(|v| match v {
                            F::Int(v) => u8::try_from(*v).ok(),
                            _ => None,
                        })
                        .collect();
                    Value::Bytes(Rc::new(bytes))
                } else {
                    let mut out = Vec::with_capacity(items.len());
                    for v in items {
                        out.push(self.convert(v, item, blobs)?);
                    }
                    self.alloc(Obj::Array(out))
                }
            }
        })
    }

    fn report(&mut self, file: Gc, format: &str) -> Step<InspectReport> {
        let module = self.module;
        let decl = self.format(format)?;
        let codecs = UserCodecs::nested(module, self.heap.is_stressed(), self.codec_depth);
        let report = self.with_source(file, |host, id| {
            let mut session = BinarySession::new(host, id)?;
            inspect_with(host, &mut session, decl, &module.formats, &codecs)
        });
        self.codec_effects(&codecs)?;
        report
    }

    /// The `FormatError` a report amounts to, if the file is not valid.
    fn invalid(&self, format: &str, report: &InspectReport) -> Step<Option<Value>> {
        let name = if self.format(format)?.sig.is_some() && !report.identity.matched {
            "Signature"
        } else {
            match &report.structure.error {
                None => return Ok(None),
                Some(LunitteError::Bounds(_)) => "Bounds",
                Some(LunitteError::Integrity(_)) => "Integrity",
                Some(_) => "Parse",
            }
        };
        Ok(Some(self.tag("FormatError", name)))
    }

    /// `inspect file using Format`.
    pub(crate) fn inspect(&mut self, file: Gc, format: u32, ty: u32) -> Step {
        let module = self.module;
        let format = &module.names[format as usize];
        let ty = &module.statics[ty as usize];
        let report = self.report(file, format);
        let report = self.only(report, &["FormatError", "IoError"])?;
        if let Some(error) = self.invalid(format, &report)? {
            return Err(Fault::Raise(error));
        }
        let mut out = Vec::new();
        for (name, v) in &report.structure.fields {
            let v = self.convert(v, field_type(ty, name), Blobs::File(file))?;
            out.push((Rc::from(name.as_str()), v));
        }
        let meta_ty = field_type(ty, "meta");
        let mut meta = Vec::new();
        for (name, v) in &report.meta {
            let v = self.convert(v, field_type(meta_ty, name), Blobs::File(file))?;
            meta.push((Rc::from(name.as_str()), v));
        }
        let meta = self.alloc(Obj::Record(meta));
        out.push((Rc::from("meta"), meta));
        Ok(self.alloc(Obj::Record(out)))
    }

    /// `inspect file { identity, structure using F, meta using F }`.
    pub(crate) fn inspect_clauses(&mut self, file: Gc, clauses: u32) -> Step {
        let module = self.module;
        let clauses = &module.clauses[clauses as usize];
        let mut identity = Value::Void;
        let mut structure = Value::Void;
        let mut meta: Vec<(Rc<str>, Value)> = Vec::new();
        let mut reports: Vec<(&str, InspectReport)> = Vec::new();
        for clause in clauses {
            if clause.name == "identity" {
                let mut found = "unknown";
                for name in &module.format_names {
                    if self.matches(file, name)? {
                        found = name;
                        break;
                    }
                }
                let sig = self.alloc(Obj::Record(vec![(
                    Rc::from("format"),
                    Value::string(found),
                )]));
                identity = self.alloc(Obj::Identity { file, sig });
            }
            if clause.name == "meta" && clause.nested.iter().any(|n| n == "size") {
                let size = self.size(file);
                let size = self.only(size, &[])?;
                meta.push((Rc::from("size"), Value::u64(size)));
            }
            let Some(format) = &clause.using_format else {
                continue;
            };
            if !reports.iter().any(|r| r.0 == format) {
                let report = self.report(file, format);
                let report = self.only(report, &[])?;
                reports.push((format, report));
            }
            let Some((_, report)) = reports.iter().find(|r| r.0 == format) else {
                continue;
            };
            if clause.name == "structure" {
                let error = self.invalid(format, report)?;
                structure = self.alloc(Obj::Record(vec![
                    (Rc::from("ok"), Value::Bool(error.is_none())),
                    (Rc::from("err"), error.unwrap_or(Value::Void)),
                ]));
            } else if clause.name == "meta" {
                let found = report.meta.clone();
                for (name, v) in &found {
                    let v = self.convert(v, &Type::Unknown, Blobs::File(file))?;
                    meta.push((Rc::from(name.as_str()), v));
                }
            }
        }
        let meta = self.alloc(Obj::Record(meta));
        Ok(self.alloc(Obj::Record(vec![
            (Rc::from("identity"), identity),
            (Rc::from("structure"), structure),
            (Rc::from("meta"), meta),
        ])))
    }

    /// `cursor.read::<T>()`: decodes a window of the file and moves past it.
    /// Offsets a `format` names are relative to where the cursor is.
    pub(crate) fn read_cursor(
        &mut self,
        cursor: Gc,
        wire: u32,
        ty: u32,
        advance: bool,
        len: Option<u64>,
    ) -> Step {
        const DECLARED: &[&str] = &["ParseError", "BoundsError"];
        let module = self.module;
        let ty = &module.statics[ty as usize];
        let &Obj::Cursor { file, position } = self.object(cursor)? else {
            return trap("expected a cursor");
        };
        let Some(spec) = wire_spec(&module.wires[wire as usize], len) else {
            return trap("a cursor reads primitives, `format`s, and `[n]` of them");
        };
        let codecs = UserCodecs::nested(module, self.heap.is_stressed(), self.codec_depth);
        let decoded = self.with_source(file, |host, id| {
            let mut region = Region {
                host,
                base: position,
            };
            let mut session = BinarySession::new(&region, id)?;
            Ok(decode_at(
                &mut region,
                &mut session,
                &spec,
                0,
                &module.formats,
                &codecs,
            ))
        });
        self.codec_effects(&codecs)?;
        match self.only(decoded, DECLARED)? {
            Ok((value, used)) => {
                let value = self.convert(&value, ty, Blobs::Copy(file, position))?;
                if advance && let Obj::Cursor { position, .. } = self.object_mut(cursor)? {
                    *position += used;
                }
                Ok(value)
            }
            Err(e) => {
                let fault = Err(self.fault(e));
                self.only(fault, DECLARED)
            }
        }
    }

    pub(crate) fn static_call(&mut self, name: &str, args: Vec<Value>) -> Step {
        let mut args = args.into_iter().map(|a| self.deref(a));
        let first = args.next().transpose()?;
        let second = args.next().transpose()?;
        match (name, first) {
            ("Digest::sha256", None) => Ok(self.alloc(Obj::Digest(Box::default()))),
            ("File::open", Some(Value::Str(path))) => {
                let path: Rc<str> = Rc::from(path.as_str());
                let mode = match second {
                    Some(Value::Tag(t, v))
                        if &*self.module.types[t as usize].variants[v as usize] == "ReadWrite" =>
                    {
                        OpenMode::ReadWrite
                    }
                    _ => OpenMode::ReadOnly,
                };
                let id = self
                    .host
                    .open(&path, mode, &self.caps)
                    .map_err(|e| self.io(&e))?;
                Ok(self.alloc(Obj::File(Box::new(FileObj {
                    path,
                    source: Source::Open(id),
                    closed: false,
                }))))
            }
            ("Directory::open", Some(Value::Str(path))) => {
                let path: Rc<str> = Rc::from(path.as_str());
                self.host
                    .list_dir(&path, &self.caps)
                    .map_err(|e| self.io(&e))?;
                Ok(self.alloc(Obj::Directory {
                    path,
                    closed: false,
                }))
            }
            ("Archive::open", Some(Value::Str(path))) => self.open_archive(path.as_str().into()),
            _ => trap(format!("`{name}` is not available")),
        }
    }

    fn open_archive(&mut self, path: Rc<str>) -> Step {
        let mut registry = FormatRegistry::new();
        if let Err(e) = registry.register_source(ZIP) {
            return trap(e);
        }
        let id = self
            .host
            .open(&path, OpenMode::ReadOnly, &self.caps)
            .map_err(|e| self.io(&e))?;
        let file = self.heap.alloc(Obj::File(Box::new(FileObj {
            path,
            source: Source::Open(id),
            closed: false,
        })));
        let listed = zip_entries(self.host, id, file, &registry);
        let listed = match listed {
            Ok(Listing::Entries(listed)) => listed,
            other => {
                let _ = self.host.close(id);
                return Err(match other {
                    Err(e) => self.fault(e),
                    Ok(Listing::Broken) => Fault::Raise(self.tag("IoError", "Corrupted")),
                    Ok(_) => Fault::Raise(self.tag("IoError", "Other")),
                });
            }
        };
        let entries = listed
            .into_iter()
            .map(|(path, entry)| {
                self.alloc(Obj::File(Box::new(FileObj {
                    path,
                    source: Source::Entry(Box::new(entry)),
                    closed: false,
                })))
            })
            .collect();
        Ok(self.alloc(Obj::Archive {
            file,
            entries,
            closed: false,
        }))
    }

    fn close_file(&mut self, file: Gc) -> Step {
        let found = self.file_mut(file)?;
        if found.closed {
            return self.raise("IoError", "ClosedResource");
        }
        found.closed = true;
        if let Source::Open(id) = found.source {
            self.host.close(id).map_err(|e| self.io(&e))?;
        }
        Ok(Value::Void)
    }

    fn file_method(&mut self, file: Gc, method: &str, args: &[Value]) -> Step {
        match (method, args) {
            ("close", []) => self.close_file(file),
            ("flush", []) => {
                let found = self.file_object(file)?;
                if found.closed {
                    return self.raise("IoError", "ClosedResource");
                }
                if let Source::Open(id) = found.source {
                    self.host.flush(id).map_err(|e| self.io(&e))?;
                }
                Ok(Value::Void)
            }
            // A patch never grows the file: `format` writing does that.
            ("write_all_at", [offset, data]) => {
                let offset = self.integer(offset.clone())?;
                let data = self.bytes(data)?;
                let found = self.file_object(file)?;
                if found.closed {
                    return self.raise("IoError", "ClosedResource");
                }
                let Source::Open(id) = found.source else {
                    return self.raise("IoError", "PermissionDenied");
                };
                let size = self.host.stat(id).map_err(|e| self.io(&e))?.size.0;
                if offset
                    .checked_add(data.len() as u64)
                    .is_none_or(|end| end > size)
                {
                    return self.raise("BoundsError", "OutOfRange");
                }
                self.host
                    .write_all_at(id, Offset(offset), &data)
                    .map_err(|e| self.io(&e))?;
                Ok(Value::Void)
            }
            ("binary", []) => Ok(self.alloc(Obj::Binary(file))),
            ("stream", [chunk]) => {
                let chunk = self.integer(chunk.clone())?;
                if chunk == 0 {
                    return trap("a stream needs a chunk size above zero");
                }
                Ok(self.alloc(Obj::Stream {
                    file,
                    chunk,
                    position: 0,
                }))
            }
            ("path", []) => Ok(Value::string(&self.file_object(file)?.path)),
            ("matches", [Value::Format(format)]) => Ok(Value::Bool(self.matches(file, format)?)),
            _ => trap(format!("`File` has no method `{method}`")),
        }
    }

    fn walk(&mut self, root: &str) -> Step {
        let mut pending = vec![root.to_owned()];
        let mut files = Vec::new();
        while let Some(dir) = pending.pop() {
            let entries = self
                .host
                .list_dir(&dir, &self.caps)
                .map_err(|e| self.io(&e))?;
            for entry in entries {
                // What a granted directory contains is readable too.
                self.caps.grant_read(&entry.path);
                if entry.is_dir {
                    pending.push(entry.path);
                } else {
                    files.push(entry.path);
                }
            }
        }
        files.sort();
        let files = files
            .into_iter()
            .map(|path| {
                self.alloc(Obj::File(Box::new(FileObj {
                    path: path.into(),
                    source: Source::Lazy,
                    closed: false,
                })))
            })
            .collect();
        Ok(self.alloc(Obj::Array(files)))
    }

    /// A method of a built-in type.
    pub(crate) fn native(&mut self, receiver: &Value, method: &str, args: Vec<Value>) -> Step {
        let args = args
            .into_iter()
            .map(|a| self.deref(a))
            .collect::<Step<Vec<_>>>()?;
        match (method, args.as_slice()) {
            ("len" | "count", [])
                if !matches!(receiver, Value::Obj(h)
                    if matches!(self.object(*h)?, Obj::Binary(_))) =>
            {
                let n = self.length(receiver)?;
                return Ok(Value::u64(n));
            }
            ("encode", [Value::Tag(t, v)]) => {
                let encoding = Rc::clone(&self.module.types[*t as usize].variants[*v as usize]);
                let bytes = self.bytes(receiver)?;
                let text = match &*encoding {
                    "Hex" => lunitte_binary::ByteView::new(&bytes).encode_hex(),
                    "Base64" => base64(&bytes),
                    _ => String::from_utf8_lossy(&bytes).into_owned(),
                };
                return Ok(Value::string(&text));
            }
            _ => {}
        }
        let &Value::Obj(h) = receiver else {
            return trap(format!("no method `{method}` here"));
        };
        match self.object(h)? {
            Obj::File(_) => self.file_method(h, method, &args),
            &Obj::Binary(file) => match method {
                "cursor" => Ok(self.alloc(Obj::Cursor { file, position: 0 })),
                "len" => {
                    let size = self.size(file);
                    Ok(Value::u64(self.only(size, &[])?))
                }
                _ => trap(format!("`Binary` has no method `{method}`")),
            },
            &Obj::Cursor { file, position } => {
                let size = self.size(file);
                let size = self.only(size, &["BoundsError"])?;
                let to = match (method, args.as_slice()) {
                    ("position", []) => return Ok(Value::u64(position)),
                    ("remaining", []) => return Ok(Value::u64(size.saturating_sub(position))),
                    ("seek", [to]) => Some(self.integer(to.clone())?),
                    ("skip", [n]) => position.checked_add(self.integer(n.clone())?),
                    ("align", [n]) => match self.integer(n.clone())? {
                        0 => return trap("cannot align to zero"),
                        n => position.checked_next_multiple_of(n),
                    },
                    _ => return trap(format!("`Cursor` has no method `{method}`")),
                };
                let Some(to) = to.filter(|to| *to <= size) else {
                    return self.raise("BoundsError", "OutOfRange");
                };
                if let Obj::Cursor { position, .. } = self.object_mut(h)? {
                    *position = to;
                }
                Ok(Value::Void)
            }
            Obj::Digest(_) => match (method, args.as_slice()) {
                ("update", [data]) => {
                    let data = self.bytes(data)?;
                    if let Obj::Digest(d) = self.object_mut(h)? {
                        d.update(data.as_slice());
                    }
                    Ok(Value::Void)
                }
                ("finalize", []) => {
                    let Obj::Digest(d) = self.object(h)? else {
                        return trap("expected a digest");
                    };
                    let out = Sha256::clone(d).finalize();
                    Ok(Value::Bytes(Rc::new(out.to_vec())))
                }
                _ => trap(format!("`Digest` has no method `{method}`")),
            },
            Obj::Directory { path, closed } => {
                let (path, closed) = (Rc::clone(path), *closed);
                match method {
                    _ if closed => self.raise("IoError", "ClosedResource"),
                    "close" => {
                        if let Obj::Directory { closed, .. } = self.object_mut(h)? {
                            *closed = true;
                        }
                        Ok(Value::Void)
                    }
                    "walk" => self.walk(&path),
                    _ => trap(format!("`Directory` has no method `{method}`")),
                }
            }
            Obj::Archive {
                file,
                entries,
                closed,
            } => {
                let (file, entries, closed) = (*file, entries.clone(), *closed);
                match method {
                    _ if closed => self.raise("IoError", "ClosedResource"),
                    "close" => {
                        if let Obj::Archive { closed, .. } = self.object_mut(h)? {
                            *closed = true;
                        }
                        self.close_file(file)
                    }
                    "entries" => Ok(self.alloc(Obj::Array(entries))),
                    _ => trap(format!("`Archive` has no method `{method}`")),
                }
            }
            &Obj::Identity { file, .. } => match (method, args.as_slice()) {
                ("matches", [Value::Format(format)]) => {
                    Ok(Value::Bool(self.matches(file, format)?))
                }
                _ => trap(format!("`Identity` has no method `{method}`")),
            },
            _ => trap(format!("no method `{method}` here")),
        }
    }
}

/// The type of field `name` of a record type.
fn field_type<'t>(ty: &'t Type, name: &str) -> &'t Type {
    match ty {
        Type::Record(fields) => fields
            .iter()
            .find(|f| f.0 == name)
            .map_or(&Type::Unknown, |f| &f.1),
        _ => &Type::Unknown,
    }
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0_u8; 3];
        word[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, word[0], word[1], word[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                let index = (bits >> (18 - 6 * i)) & 63;
                out.push(char::from(ALPHABET[index as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
