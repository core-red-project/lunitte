//! Evaluates `sig`, `layout`, `verify`, and `meta` blocks over a lazy `BinarySession`.

use lunitte_binary::{BinarySession, Crc32, PAGE_SIZE};
use lunitte_core::{
    BoundsError, ByteCount, Endianness, HostAdapter, Length, LunitteError, Offset, ParseError,
    PrimitiveType,
};
use lunitte_syntax::ast::{BinaryOp, Expr, FieldSpec, FormatDecl, LayoutField, TypeExpr};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Byte strings longer than this stay in the file as a `Value::Blob`.
const INLINE_BYTES: u64 = 256;
// shortcut: every parsed value is kept in memory; a lazy report would lift this cap.
const MAX_VALUES: usize = 4_000_000;

/// Runtime value produced while evaluating `layout` and `meta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i128),
    /// IEEE-754 bits of an `f64`.
    Float(u64),
    Bytes(Vec<u8>),
    /// A large byte region that was not loaded.
    Blob {
        offset: u64,
        len: u64,
    },
    Str(String),
    Bool(bool),
    Struct(Vec<(Arc<str>, Self)>),
    List(Vec<Self>),
}

impl Value {
    /// Looks up a field of a `Struct`.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&Self> {
        match self {
            Self::Struct(fields) => find(fields, name),
            _ => None,
        }
    }
}

fn find<'v>(fields: &'v [(Arc<str>, Value)], name: &str) -> Option<&'v Value> {
    fields.iter().find(|(n, _)| &**n == name).map(|(_, v)| v)
}

/// Result of the `identity` layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityReport {
    pub format_name: String,
    pub matched: bool,
    pub signature: Vec<u8>,
}

/// Result of the `structure` layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureReport {
    pub ok: bool,
    pub fields: BTreeMap<String, Value>,
    pub error: Option<LunitteError>,
    /// Dotted path of the field that failed.
    pub failed_at: Option<String>,
}

/// Combined `inspect` report keeping identity, structure, and metadata independent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectReport {
    pub size: ByteCount,
    pub identity: IdentityReport,
    pub structure: StructureReport,
    pub meta: BTreeMap<String, Value>,
}

/// Runs a 3-layer inspection (`identity`, `structure`, `meta`) over a `BinarySession`.
///
/// Problems with the file are reported inside `StructureReport`; `Err` means
/// the inspection itself could not be carried out (I/O or a wrong format).
pub fn inspect_format(
    host: &mut dyn HostAdapter,
    session: &mut BinarySession,
    format: &FormatDecl,
) -> Result<InspectReport, LunitteError> {
    let size = session.size();
    let mut eval = Evaluator {
        host,
        session,
        pos: 0,
        limit: size.0,
        scopes: vec![Vec::new()],
        names: BTreeSet::new(),
        values: 0,
        path: Vec::new(),
    };

    let identity = eval.identity(format)?;
    let outcome = match &format.layout {
        Some(layout) => {
            eval.pos = const_offset(layout.offset.as_ref())?;
            eval.fields(&layout.fields, false)
        }
        None => Ok(()),
    };
    let error = match outcome {
        Ok(()) => None,
        Err(err @ (LunitteError::Io(_) | LunitteError::Spec(_))) => return Err(err),
        Err(err) => Some(err),
    };
    let failed_at = error.as_ref().map(|_| eval.path.join("."));
    let fields = eval.scopes.swap_remove(0);

    let mut meta = BTreeMap::new();
    if error.is_none() {
        eval.scopes = vec![vec![(Arc::from("layout"), Value::Struct(fields.clone()))]];
        eval.limit = size.0;
        for (key, expr) in &format.meta {
            let value = eval.expr(expr)?;
            meta.insert(key.clone(), value);
        }
    }
    eval.session.ensure_unchanged(&*eval.host)?;

    Ok(InspectReport {
        size,
        identity,
        structure: StructureReport {
            ok: error.is_none(),
            fields: fields
                .into_iter()
                .map(|(n, v)| (n.to_string(), v))
                .collect(),
            error,
            failed_at,
        },
        meta,
    })
}

fn spec_error(message: impl Into<String>) -> LunitteError {
    LunitteError::Spec(message.into())
}

fn const_offset(expr: Option<&Expr>) -> Result<u64, LunitteError> {
    match expr {
        None => Ok(0),
        Some(Expr::Int(v)) => Ok(*v),
        Some(_) => Err(spec_error(
            "`sig` and `layout` offsets must be integer literals",
        )),
    }
}

struct Evaluator<'a> {
    host: &'a mut dyn HostAdapter,
    session: &'a mut BinarySession,
    /// Sequential read position.
    pos: u64,
    /// End of the region reads may not cross (the file, or a chunk's `data`).
    limit: u64,
    /// Fields of each struct being built, innermost last.
    scopes: Vec<Vec<(Arc<str>, Value)>>,
    names: BTreeSet<Arc<str>>,
    values: usize,
    path: Vec<Arc<str>>,
}

impl Evaluator<'_> {
    fn identity(&mut self, format: &FormatDecl) -> Result<IdentityReport, LunitteError> {
        let mut report = IdentityReport {
            format_name: format.name.clone(),
            matched: false,
            signature: Vec::new(),
        };
        let Some(sig) = &format.sig else {
            return Ok(report);
        };
        let offset = const_offset(sig.offset.as_ref())?;
        for pattern in &sig.patterns {
            let Expr::Bytes(expected) = pattern else {
                return Err(spec_error("`sig` patterns must be byte literals"));
            };
            match self
                .session
                .read_view(self.host, Offset(offset), Length(expected.len() as u64))
            {
                Ok(view) => {
                    report.signature = view.as_bytes().to_vec();
                    if view.as_bytes() == expected.as_slice() {
                        report.matched = true;
                        break;
                    }
                }
                Err(LunitteError::Bounds(_)) => {}
                Err(other) => return Err(other),
            }
        }
        Ok(report)
    }

    /// Fails unless `len` more bytes fit in the current region.
    fn require(&self, len: u64) -> Result<(), LunitteError> {
        match self.pos.checked_add(len) {
            Some(end) if end <= self.limit => Ok(()),
            _ if self.limit < self.session.size().0 => {
                Err(ParseError::InvalidLength(Length(len)).into())
            }
            _ => Err(BoundsError {
                offset: Offset(self.pos),
                requested: Length(len),
                available: self.session.size(),
            }
            .into()),
        }
    }

    fn intern(&mut self, name: &str) -> Arc<str> {
        if let Some(found) = self.names.get(name) {
            return Arc::clone(found);
        }
        let new: Arc<str> = Arc::from(name);
        self.names.insert(Arc::clone(&new));
        new
    }

    fn count(&mut self) -> Result<(), LunitteError> {
        self.values += 1;
        if self.values > MAX_VALUES {
            return Err(ParseError::LimitExceeded.into());
        }
        Ok(())
    }

    /// Reads `fields` into the innermost scope, then runs their checksums.
    /// With `chunk`, `data` is confined to exactly `len` bytes.
    fn fields(&mut self, fields: &[LayoutField], chunk: bool) -> Result<(), LunitteError> {
        let mut spans = Vec::with_capacity(fields.len());
        for field in fields {
            let name = self.intern(&field.name);
            self.path.push(Arc::clone(&name));
            self.count()?;

            let outer = self.limit;
            let sized = chunk && field.name == "data";
            if sized {
                let len = self.integer(&Expr::Ident("len".to_owned()))?;
                self.require(len)?;
                self.limit = self.pos + len;
            }

            let resume = match &field.offset {
                Some(expr) => {
                    let target = self.integer(expr)?;
                    let resume = (self.pos, self.limit);
                    self.pos = target;
                    self.limit = self.session.size().0;
                    Some(resume)
                }
                None => None,
            };
            let start = self.pos;
            let value = self.spec(&field.spec)?;
            let end = self.pos;
            if let Some((pos, limit)) = resume {
                (self.pos, self.limit) = (pos, limit);
            }
            if sized {
                if end != self.limit {
                    return Err(ParseError::InvalidLength(Length(end - start)).into());
                }
                self.limit = outer;
            }

            if let Some(expected) = &field.constraint {
                let expected = self.expr(expected)?;
                if !self.equal(&value, &expected)? {
                    return Err(match (expected, value) {
                        (Value::Bytes(expected), Value::Bytes(actual)) => {
                            ParseError::UnexpectedTag { expected, actual }
                        }
                        _ => ParseError::ConstraintFailed,
                    }
                    .into());
                }
            }

            if let Some(scope) = self.scopes.last_mut() {
                scope.push((name, value));
            }
            spans.push((field.name.as_str(), start, end));
            self.path.pop();
        }
        self.verify(fields, &spans)
    }

    /// Checksums run after the whole struct, so they may cover later fields.
    fn verify(
        &mut self,
        fields: &[LayoutField],
        spans: &[(&str, u64, u64)],
    ) -> Result<(), LunitteError> {
        for field in fields {
            let FieldSpec::Typed {
                verify: Some(verify),
                ..
            } = &field.spec
            else {
                continue;
            };
            let name = self.intern(&field.name);
            self.path.push(name);
            if verify.algorithm != "CRC32" {
                return Err(spec_error(format!(
                    "unsupported verify algorithm `{}`",
                    verify.algorithm
                )));
            }
            let span = |expr: &Expr| match expr {
                Expr::Ident(n) => spans.iter().find(|s| s.0 == n),
                _ => None,
            };
            let bad_covers = || spec_error("`covers` must name fields of the same struct");
            let (start, end) = match &verify.covers {
                // Field ranges include both named fields.
                Expr::Range { start, end, .. } => (
                    span(start).ok_or_else(bad_covers)?.1,
                    span(end).ok_or_else(bad_covers)?.2,
                ),
                one => {
                    let s = span(one).ok_or_else(bad_covers)?;
                    (s.1, s.2)
                }
            };
            let stored = self.integer(&Expr::Ident(field.name.clone()))?;
            let stored = u32::try_from(stored).map_err(|_| ParseError::InvalidValue)?;

            let mut crc = Crc32::default();
            let mut at = start;
            while at < end {
                let step = (end - at).min(PAGE_SIZE - at % PAGE_SIZE);
                let view = self
                    .session
                    .read_view(self.host, Offset(at), Length(step))?;
                crc.update(view.as_bytes());
                at += step;
            }
            crc.verify(stored)?;
            self.path.pop();
        }
        Ok(())
    }

    fn structure(&mut self, fields: &[LayoutField], chunk: bool) -> Result<Value, LunitteError> {
        self.scopes.push(Vec::with_capacity(fields.len()));
        // On error the scope is left behind; only the outermost one is reported.
        self.fields(fields, chunk)?;
        Ok(Value::Struct(self.scopes.pop().unwrap_or_default()))
    }

    fn spec(&mut self, spec: &FieldSpec) -> Result<Value, LunitteError> {
        match spec {
            FieldSpec::Struct { fields } => self.structure(fields, false),
            FieldSpec::Chunk { fields, .. } => self.structure(fields, true),
            FieldSpec::Typed { ty, .. } => self.primitive(ty),
            FieldSpec::Array { len, elem } => {
                let len = self.integer(len)?;
                if matches!(&**elem, FieldSpec::Typed { ty, verify: None } if is_u8(ty)) {
                    return self.bytes(len);
                }
                let mut items = Vec::new();
                for _ in 0..len {
                    let before = self.pos;
                    self.count()?;
                    items.push(self.spec(elem)?);
                    if self.pos == before {
                        return Err(ParseError::NoProgress.into());
                    }
                }
                Ok(Value::List(items))
            }
            FieldSpec::Repeat {
                inner,
                binding,
                until,
            } => {
                let chunk_binding = match &**inner {
                    FieldSpec::Chunk { binding, .. } => binding.as_deref(),
                    _ => None,
                };
                let name = binding.as_deref().or(chunk_binding).unwrap_or("current");
                let name = self.intern(name);
                let mut items = Vec::new();
                loop {
                    let before = self.pos;
                    self.count()?;
                    let item = self.spec(inner)?;
                    self.scopes.push(vec![(Arc::clone(&name), item)]);
                    let done = self.expr(until)?;
                    items.extend(self.scopes.pop().into_iter().flatten().map(|(_, v)| v));
                    match done {
                        Value::Bool(true) => break,
                        Value::Bool(false) if self.pos > before => {}
                        Value::Bool(false) => return Err(ParseError::NoProgress.into()),
                        _ => return Err(spec_error("`until` must be a comparison")),
                    }
                }
                Ok(Value::List(items))
            }
        }
    }

    fn bytes(&mut self, len: u64) -> Result<Value, LunitteError> {
        self.require(len)?;
        let value = if len <= INLINE_BYTES {
            let view = self
                .session
                .read_view(self.host, Offset(self.pos), Length(len))?;
            Value::Bytes(view.as_bytes().to_vec())
        } else {
            Value::Blob {
                offset: self.pos,
                len,
            }
        };
        self.pos += len;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8, LunitteError> {
        Ok(self.word(1)?[0])
    }

    /// Reads up to 8 bytes into the front of a fixed buffer.
    fn word(&mut self, width: u64) -> Result<[u8; 8], LunitteError> {
        self.require(width)?;
        let view = self
            .session
            .read_view(self.host, Offset(self.pos), Length(width))?;
        let mut out = [0_u8; 8];
        for (slot, byte) in out.iter_mut().zip(view.as_bytes()) {
            *slot = *byte;
        }
        self.pos += width;
        Ok(out)
    }

    fn primitive(&mut self, ty: &TypeExpr) -> Result<Value, LunitteError> {
        use PrimitiveType as P;
        let primitive = match ty {
            TypeExpr::Path(p) => p.last().and_then(|n| P::from_name(n)),
            _ => None,
        }
        .ok_or_else(|| spec_error(format!("unknown layout type {ty:?}")))?;

        let Some(Length(width)) = primitive.fixed_byte_width() else {
            return self.leb128(primitive == P::Sleb128);
        };
        let mut bytes = self.word(width)?;
        let order = match primitive {
            P::U16(o)
            | P::I16(o)
            | P::U32(o)
            | P::I32(o)
            | P::F32(o)
            | P::U64(o)
            | P::I64(o)
            | P::F64(o) => o,
            _ => Endianness::Little,
        };
        if order == Endianness::Big {
            bytes[..usize::try_from(width).unwrap_or(8)].reverse();
        }
        let raw = u64::from_le_bytes(bytes);
        Ok(match primitive {
            P::I8 | P::I16(_) | P::I32(_) | P::I64(_) => {
                let shift = 128 - width * 8;
                Value::Int((i128::from(raw) << shift) >> shift)
            }
            P::F32(_) => {
                let single = f32::from_bits(u32::try_from(raw).unwrap_or(0));
                Value::Float(f64::from(single).to_bits())
            }
            P::F64(_) => Value::Float(raw),
            _ => Value::Int(i128::from(raw)),
        })
    }

    fn leb128(&mut self, signed: bool) -> Result<Value, LunitteError> {
        let mut out = 0_i128;
        for shift in (0..70).step_by(7) {
            let byte = self.byte()?;
            out |= i128::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                if signed && byte & 0x40 != 0 {
                    out -= 1_i128 << (shift + 7);
                }
                let range = if signed {
                    i128::from(i64::MIN)..=i128::from(i64::MAX)
                } else {
                    0..=i128::from(u64::MAX)
                };
                if !range.contains(&out) {
                    break;
                }
                return Ok(Value::Int(out));
            }
        }
        Err(ParseError::InvalidValue.into())
    }

    /// Resolves `a.b.c` without cloning the intermediate structs.
    fn lookup(&self, expr: &Expr) -> Option<&Value> {
        match expr {
            Expr::Ident(name) => self.scopes.iter().rev().find_map(|s| find(s, name)),
            Expr::Field { target, field } => self.lookup(target)?.field(field),
            _ => None,
        }
    }

    /// A non-negative integer usable as a length or offset.
    fn integer(&mut self, expr: &Expr) -> Result<u64, LunitteError> {
        match self.expr(expr)? {
            Value::Int(v) => u64::try_from(v).map_err(|_| ParseError::InvalidValue.into()),
            _ => Err(spec_error("expected an integer expression")),
        }
    }

    fn equal(&mut self, left: &Value, right: &Value) -> Result<bool, LunitteError> {
        match (left, right) {
            (Value::Int(a), Value::Int(b)) => Ok(a == b),
            (Value::Bytes(a), Value::Bytes(b)) => Ok(a == b),
            (Value::Str(a), Value::Str(b)) => Ok(a == b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
            (Value::Blob { offset, len }, Value::Bytes(b))
            | (Value::Bytes(b), Value::Blob { offset, len }) => {
                if *len != b.len() as u64 {
                    return Ok(false);
                }
                let view = self
                    .session
                    .read_view(self.host, Offset(*offset), Length(*len))?;
                Ok(view.as_bytes() == b.as_slice())
            }
            _ => Err(spec_error("cannot compare values of different types")),
        }
    }

    fn expr(&mut self, expr: &Expr) -> Result<Value, LunitteError> {
        match expr {
            Expr::Int(v) => Ok(Value::Int(i128::from(*v))),
            Expr::Bytes(b) => Ok(Value::Bytes(b.clone())),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Ident(_) | Expr::Field { .. } => self
                .lookup(expr)
                .cloned()
                .ok_or_else(|| spec_error(format!("unknown field in {expr:?}"))),
            Expr::As { expr, .. } => self.expr(expr),
            Expr::Binary { op, left, right } => {
                let (left, right) = (self.expr(left)?, self.expr(right)?);
                let math = |f: fn(i128, i128) -> Option<i128>| match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => f(*a, *b)
                        .map(Value::Int)
                        .ok_or_else(|| ParseError::InvalidValue.into()),
                    _ => Err(spec_error("arithmetic needs integers")),
                };
                match op {
                    BinaryOp::Eq => Ok(Value::Bool(self.equal(&left, &right)?)),
                    BinaryOp::Ne => Ok(Value::Bool(!self.equal(&left, &right)?)),
                    BinaryOp::Add => math(i128::checked_add),
                    BinaryOp::Sub => math(i128::checked_sub),
                    BinaryOp::Mul => math(i128::checked_mul),
                }
            }
            // `peek::<[N]u8>()` looks ahead; past the end it matches nothing.
            Expr::Call {
                callee,
                turbofish,
                args,
            } if matches!(&**callee, Expr::Ident(n) if n == "peek") && args.is_empty() => {
                let Some(TypeExpr::Array { len, elem }) = turbofish.first() else {
                    return Err(spec_error("use `peek::<[N]u8>()`"));
                };
                if !is_u8(elem) {
                    return Err(spec_error("use `peek::<[N]u8>()`"));
                }
                let len = self.integer(len)?;
                if len > INLINE_BYTES || self.require(len).is_err() {
                    return Ok(Value::Bytes(Vec::new()));
                }
                let view = self
                    .session
                    .read_view(self.host, Offset(self.pos), Length(len))?;
                Ok(Value::Bytes(view.as_bytes().to_vec()))
            }
            _ => Err(spec_error(format!("unsupported expression {expr:?}"))),
        }
    }
}

fn is_u8(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Path(p) if p.last().is_some_and(|n| n == "u8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::FormatRegistry;
    use lunitte_binary::crc32;
    use lunitte_core::{CapSet, HostAdapter, IoError, OpenMode};
    use lunitte_host_memory::MemoryHost;

    fn build_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let len = u32::try_from(data.len()).unwrap_or(0);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        let mut covered = Vec::with_capacity(4 + data.len());
        covered.extend_from_slice(&kind);
        covered.extend_from_slice(data);
        out.extend_from_slice(&crc32(&covered).to_be_bytes());
        out
    }

    fn build_valid_png(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&build_chunk(*b"IHDR", &ihdr));
        png.extend_from_slice(&build_chunk(*b"IEND", &[]));
        png
    }

    #[test]
    fn inspects_valid_png_and_extracts_meta() {
        let mut registry = FormatRegistry::new();
        let src = include_str!("../../../example.txt");
        let Ok(count) = registry.register_source(src) else {
            panic!("example.txt should register cleanly");
        };
        assert_eq!(count, 1);
        let Some(png_fmt) = registry.get("Png") else {
            panic!("Png format should be registered");
        };

        let mut host = MemoryHost::new();
        host.insert_file("valid.png", build_valid_png(1920, 1080));
        let mut caps = CapSet::new();
        caps.grant_read("valid.png");
        let Ok(id) = host.open("valid.png", OpenMode::ReadOnly, &caps) else {
            panic!("open should succeed");
        };

        let Ok(mut session) = BinarySession::new(&host, id) else {
            panic!("session should open");
        };
        let Ok(report) = inspect_format(&mut host, &mut session, png_fmt) else {
            panic!("inspect should succeed");
        };

        assert!(report.identity.matched);
        assert!(report.structure.ok);
        assert_eq!(report.meta.get("width"), Some(&Value::Int(1920)));
        assert_eq!(report.meta.get("height"), Some(&Value::Int(1080)));
        assert_eq!(report.meta.get("bit_depth"), Some(&Value::Int(8)));
    }

    #[test]
    fn separates_valid_signature_from_corrupt_crc() {
        let mut registry = FormatRegistry::new();
        let Ok(_) = registry.register_source(include_str!("../../../example.txt")) else {
            panic!("example.txt should register");
        };
        let Some(png_fmt) = registry.get("Png") else {
            panic!("Png format missing");
        };

        let mut corrupt = build_valid_png(64, 64);
        // Corrupt the last byte of IHDR CRC (offset 8 + 4 + 4 + 13 + 3 = 32)
        corrupt[32] ^= 0xFF;

        let mut host = MemoryHost::new();
        host.insert_file("corrupt.png", corrupt);
        let mut caps = CapSet::new();
        caps.grant_read("corrupt.png");
        let Ok(id) = host.open("corrupt.png", OpenMode::ReadOnly, &caps) else {
            panic!("open should succeed");
        };
        let Ok(mut session) = BinarySession::new(&host, id) else {
            panic!("session should open");
        };
        let Ok(report) = inspect_format(&mut host, &mut session, png_fmt) else {
            panic!("inspect should return structured report");
        };

        assert!(report.identity.matched);
        assert!(!report.structure.ok);
        assert!(matches!(
            report.structure.error,
            Some(LunitteError::Integrity(_))
        ));
    }

    #[test]
    fn detects_concurrent_modification_during_inspect() {
        let mut host = MemoryHost::new();
        host.insert_file("mutating.png", build_valid_png(10, 10));
        let mut caps = CapSet::new();
        caps.grant_read("mutating.png");
        caps.grant_write("mutating.png");
        let Ok(id) = host.open("mutating.png", OpenMode::ReadWrite, &caps) else {
            panic!("open should succeed");
        };
        let Ok(mut session) = BinarySession::new(&host, id) else {
            panic!("session should open");
        };

        // First read succeeds
        assert!(session.read_view(&mut host, Offset(0), Length(8)).is_ok());

        // External write bumps generation; next uncached read must abort
        assert_eq!(
            host.write_all_at(id, Offset(8), b"\x00\x00\x00\x00"),
            Ok(())
        );
        assert_eq!(
            session.read_view(&mut host, Offset(8), Length(8)),
            Err(LunitteError::Io(IoError::ConcurrentModification))
        );
    }
}
