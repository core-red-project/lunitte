//! Evaluates `sig`, `layout`, `verify`, and `meta` blocks over a lazy `BinarySession`.

use crate::registry::FormatRegistry;
use lunitte_binary::{BinarySession, Crc32, PAGE_SIZE};
use lunitte_core::{
    BoundsError, ByteCount, Endianness, HostAdapter, Length, LunitteError, Offset, ParseError,
    PrimitiveType, TextEncoding,
};
use lunitte_syntax::ast::{BinaryOp, Expr, FieldSpec, FormatDecl, LayoutField, TypeExpr, UnaryOp};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Byte strings longer than this stay in the file as a `Value::Blob`.
const INLINE_BYTES: u64 = 256;
/// Every parsed value is kept in memory, about 120 bytes each.
const MAX_VALUES: usize = 4_000_000;
/// Bounds recursion driven by the file's contents.
const MAX_DEPTH: usize = 64;
/// Total output of `via Deflate`/`via Zlib`, against decompression bombs.
const MAX_DECOMPRESSED: usize = 256 * 1024 * 1024;

/// Runtime value produced while evaluating `layout` and `meta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i128),
    /// The bytes of a `@lazy` field, which stay in the file.
    Range {
        offset: u64,
        len: u64,
    },
    /// A `u128` too large for `Int`.
    Wide(u128),
    /// IEEE-754 bits of an `f64`.
    Float(u64),
    /// IEEE-754 bits of a binary128. Holds `f80` and `f128` without loss.
    Quad(u128),
    Bytes(Arc<Vec<u8>>),
    /// A large byte region that was not loaded.
    Blob {
        offset: u64,
        len: u64,
    },
    Str(Arc<String>),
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
    /// Keys of `meta` that could not be computed. The other layers stand.
    pub meta_errors: BTreeMap<String, LunitteError>,
}

/// Runs a 3-layer inspection (`identity`, `structure`, `meta`) over a `BinarySession`.
///
/// Problems with the file are reported inside `StructureReport`; `Err` means
/// the inspection itself could not be carried out (I/O or a wrong format).
pub fn inspect_format(
    host: &mut dyn HostAdapter,
    session: &mut BinarySession,
    format: &FormatDecl,
    registry: &FormatRegistry,
) -> Result<InspectReport, LunitteError> {
    inspect_with(host, session, format, registry, &NoCodecs)
}

/// Decoders written by the user, for `[n]u8 via Name`.
pub trait Codecs {
    fn has(&self, name: &str) -> bool;
    /// Must consume all of `input`.
    fn decode(&self, name: &str, input: &[u8]) -> Result<Value, LunitteError>;

    /// Whether `decode` failed only because it cannot answer yet, and the
    /// read will be asked for again.
    fn paused(&self) -> bool {
        false
    }

    /// Keeps where a container was when the read paused, innermost first.
    fn save(&self, _: Saved) {}

    /// What the next container of a resumed read had kept, outermost first.
    fn resume(&self) -> Option<Saved> {
        None
    }
}

/// Where a paused read was inside one struct, array or `repeat`, so that the
/// next pass does not read again what came before.
pub struct Saved {
    at: Mark,
    done: Done,
}

enum Done {
    /// The fields read, and where each started and ended.
    Fields(Vec<(Arc<str>, Value)>, Vec<(u64, u64)>),
    Items(Vec<Value>),
}

/// The state of the evaluator before the field or item that paused.
#[derive(Clone, Copy)]
struct Mark {
    pos: u64,
    limit: u64,
    values: usize,
    decompressed: usize,
}

/// Only the built-in codecs.
pub struct NoCodecs;

impl Codecs for NoCodecs {
    fn has(&self, _: &str) -> bool {
        false
    }

    fn decode(&self, name: &str, _: &[u8]) -> Result<Value, LunitteError> {
        Err(spec_error(format!("unknown codec `{name}`")))
    }
}

/// [`inspect_format`] for specs that use codecs of their own.
pub fn inspect_with(
    host: &mut dyn HostAdapter,
    session: &mut BinarySession,
    format: &FormatDecl,
    registry: &FormatRegistry,
    codecs: &dyn Codecs,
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
        registry,
        codecs,
        starts: vec![0],
        decompressed: 0,
    };

    let identity = eval.identity(format)?;
    let outcome = match &format.layout {
        Some(layout) => {
            eval.pos = const_offset(layout.offset.as_ref())?;
            eval.starts = vec![eval.pos];
            eval.fields(&layout.fields, false)
        }
        None => Ok(()),
    };
    let outcome = outcome.and_then(|()| eval.require_all(&format.require));
    let error = match outcome {
        Ok(()) => None,
        Err(err @ (LunitteError::Io(_) | LunitteError::Spec(_))) => return Err(err),
        Err(err) => Some(err),
    };
    let failed_at = error.as_ref().map(|_| eval.path.join("."));
    let fields = eval.scopes.swap_remove(0);
    // When `meta` runs, the fields are lent to it as `layout`.
    let (fields, unevaluated) = if error.is_none() {
        (fields, Vec::new())
    } else {
        (Vec::new(), fields)
    };

    let mut meta = BTreeMap::new();
    let mut meta_errors = BTreeMap::new();
    if error.is_none() {
        // Moved, not cloned: large files have large value trees.
        eval.scopes = vec![vec![(Arc::from("layout"), Value::Struct(fields))]];
        eval.limit = size.0;
        for (key, expr) in &format.meta {
            match eval.expr(expr) {
                Ok(value) => {
                    meta.insert(key.clone(), value);
                }
                Err(err @ (LunitteError::Io(_) | LunitteError::Spec(_))) => return Err(err),
                Err(err) => {
                    meta_errors.insert(key.clone(), err);
                }
            }
        }
    }
    let fields = match eval.scopes.pop().and_then(|mut s| s.pop()) {
        Some((_, Value::Struct(fields))) if error.is_none() => fields,
        _ => unevaluated,
    };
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
        meta_errors,
    })
}

/// Decodes one field starting at `offset`, returning it with where it ends.
pub fn decode_at(
    host: &mut dyn HostAdapter,
    session: &mut BinarySession,
    spec: &FieldSpec,
    offset: u64,
    registry: &FormatRegistry,
    codecs: &dyn Codecs,
) -> Result<(Value, u64), LunitteError> {
    let limit = session.size().0;
    let mut eval = Evaluator {
        host,
        session,
        pos: offset,
        limit,
        scopes: vec![Vec::new()],
        names: BTreeSet::new(),
        values: 0,
        path: Vec::new(),
        registry,
        codecs,
        starts: vec![offset],
        decompressed: 0,
    };
    let value = eval.spec(spec)?;
    Ok((value, eval.pos))
}

fn length(value: &Value) -> Option<u64> {
    match value {
        Value::Bytes(b) => Some(b.len() as u64),
        Value::Str(s) => Some(s.len() as u64),
        Value::Blob { len, .. } | Value::Range { len, .. } => Some(*len),
        Value::List(items) => Some(items.len() as u64),
        _ => None,
    }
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
    registry: &'a FormatRegistry,
    codecs: &'a dyn Codecs,
    /// Start offset of each struct being built, for `self`.
    starts: Vec<u64>,
    decompressed: usize,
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

    fn mark(&self) -> Mark {
        Mark {
            pos: self.pos,
            limit: self.limit,
            values: self.values,
            decompressed: self.decompressed,
        }
    }

    /// Goes back to where this container paused, if it did.
    fn resume(&mut self) -> Option<Done> {
        let saved = self.codecs.resume()?;
        let at = saved.at;
        (self.pos, self.limit) = (at.pos, at.limit);
        (self.values, self.decompressed) = (at.values, at.decompressed);
        Some(saved.done)
    }

    fn resume_items(&mut self) -> Vec<Value> {
        match self.resume() {
            Some(Done::Items(items)) => items,
            _ => Vec::new(),
        }
    }

    /// Keeps the items read so far if `item` is only waiting for a codec.
    fn pausing(
        &mut self,
        item: Result<Value, LunitteError>,
        at: Mark,
        items: &mut Vec<Value>,
    ) -> Result<Value, LunitteError> {
        if item.is_err() && self.codecs.paused() {
            let done = Done::Items(std::mem::take(items));
            self.codecs.save(Saved { at, done });
        }
        item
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
        if let Some(Done::Fields(scope, read)) = self.resume() {
            if let Some(last) = self.scopes.last_mut() {
                *last = scope;
            }
            spans = read;
        }
        let depth = self.scopes.len();
        for field in fields.iter().skip(spans.len()) {
            let at = self.mark();
            if let Err(err) = self.field(field, chunk, &mut spans) {
                if self.codecs.paused() {
                    // Structs below this one that paused left theirs behind.
                    self.scopes.truncate(depth);
                    let scope = self.scopes.last_mut().map(std::mem::take);
                    let done = Done::Fields(scope.unwrap_or_default(), spans);
                    self.codecs.save(Saved { at, done });
                }
                return Err(err);
            }
        }
        let spans: Vec<(&str, u64, u64)> = fields
            .iter()
            .zip(spans)
            .map(|(f, (start, end))| (f.name.as_str(), start, end))
            .collect();
        self.verify(fields, &spans)?;
        self.derived(fields)
    }

    /// Reads one field into the innermost scope.
    fn field(
        &mut self,
        field: &LayoutField,
        chunk: bool,
        spans: &mut Vec<(u64, u64)>,
    ) -> Result<(), LunitteError> {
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
                let resume = (self.pos, self.limit);
                self.limit = self.session.size().0;
                self.pos = self.integer(expr)?;
                Some(resume)
            }
            None => None,
        };
        let start = self.pos;
        let value = if field.annotations.iter().any(|a| a.name == "lazy") {
            self.range(&field.spec)?
        } else {
            self.spec(&field.spec)?
        };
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
                    (Value::Bytes(expected), Value::Bytes(actual)) => ParseError::UnexpectedTag {
                        expected: expected.to_vec(),
                        actual: actual.to_vec(),
                    },
                    _ => ParseError::ConstraintFailed,
                }
                .into());
            }
        }

        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name, value));
        }
        spans.push((start, end));
        self.path.pop();
        Ok(())
    }

    /// `derive` runs after the struct, so it may refer to later fields.
    fn derived(&mut self, fields: &[LayoutField]) -> Result<(), LunitteError> {
        for field in fields {
            let Some(expr) = &field.derive else {
                continue;
            };
            let name = self.intern(&field.name);
            self.path.push(name);
            let expected = self.expr(expr)?;
            let actual = self.expr(&Expr::Ident(field.name.clone()))?;
            if !self.equal(&actual, &expected)? {
                return Err(ParseError::ConstraintFailed.into());
            }
            self.path.pop();
        }
        Ok(())
    }

    /// `require` conditions see `layout`, like `meta`.
    fn require_all(&mut self, conditions: &[Expr]) -> Result<(), LunitteError> {
        if conditions.is_empty() {
            return Ok(());
        }
        // Lent to the conditions as `layout` and taken back: not copied.
        let fields = self.scopes.pop().unwrap_or_default();
        self.scopes
            .push(vec![(Arc::from("layout"), Value::Struct(fields))]);
        let mut outcome = Ok(());
        for condition in conditions {
            match self.expr(condition) {
                Ok(Value::Bool(true)) => continue,
                Ok(Value::Bool(false)) => {
                    self.path = vec![Arc::from("require")];
                    outcome = Err(ParseError::ConstraintFailed.into());
                }
                Ok(_) => outcome = Err(spec_error("`require` takes comparisons")),
                Err(err) => outcome = Err(err),
            }
            break;
        }
        let fields = match self.scopes.pop().and_then(|mut s| s.pop()) {
            Some((_, Value::Struct(fields))) => fields,
            _ => Vec::new(),
        };
        self.scopes = vec![fields];
        outcome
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
        if self.starts.len() > MAX_DEPTH {
            return Err(ParseError::LimitExceeded.into());
        }
        self.starts.push(self.pos);
        self.scopes.push(Vec::with_capacity(fields.len()));
        // On error the scope is left behind; only the outermost one is reported.
        self.fields(fields, chunk)?;
        self.starts.pop();
        Ok(Value::Struct(self.scopes.pop().unwrap_or_default()))
    }

    /// The layout of another format, placed here.
    fn nested(&mut self, name: &str) -> Result<Value, LunitteError> {
        let registry = self.registry;
        let layout = registry
            .get(name)
            .and_then(|f| f.layout.as_ref())
            .ok_or_else(|| spec_error(format!("unknown layout type `{name}`")))?;
        self.structure(&layout.fields, false)
    }

    fn spec(&mut self, spec: &FieldSpec) -> Result<Value, LunitteError> {
        match spec {
            FieldSpec::Struct { fields } => self.structure(fields, false),
            FieldSpec::Chunk { fields, .. } => self.structure(fields, true),
            FieldSpec::Typed { ty, .. } => match ty {
                TypeExpr::Path(p) if p.len() == 1 && PrimitiveType::from_name(&p[0]).is_none() => {
                    self.nested(&p[0])
                }
                _ => self.primitive(ty),
            },
            FieldSpec::Bits { lsb_first, fields } => self.bits(*lsb_first, fields),
            FieldSpec::Match { on, arms } => {
                let value = self.expr(on)?;
                for (pattern, arm) in arms {
                    let hit = match pattern {
                        Some(pattern) => {
                            let pattern = self.expr(pattern)?;
                            self.equal(&value, &pattern)?
                        }
                        None => true,
                    };
                    if hit {
                        return self.spec(arm);
                    }
                }
                Err(ParseError::ConstraintFailed.into())
            }
            FieldSpec::Via { input, codec } => self.via(input, codec),
            FieldSpec::Value(expr) => self.expr(expr),
            FieldSpec::Array { len, elem } => self.array(len, elem),
            FieldSpec::Repeat {
                inner,
                binding,
                until,
            } => self.repeat(inner, binding.as_deref(), until),
        }
    }

    fn array(&mut self, len: &Expr, elem: &FieldSpec) -> Result<Value, LunitteError> {
        let len = self.integer(len)?;
        if let FieldSpec::Typed { ty, verify: None } = elem {
            if is_u8(ty) {
                return self.bytes(len);
            }
            if let Some(PrimitiveType::Text(encoding, false)) = named(ty) {
                let raw = self.load(len)?;
                return decode_text(encoding, raw);
            }
        }
        let mut items = self.resume_items();
        while (items.len() as u64) < len {
            let at = self.mark();
            let before = self.pos;
            let item = self.count().and_then(|()| self.spec(elem));
            let item = self.pausing(item, at, &mut items)?;
            items.push(item);
            if self.pos == before {
                return Err(ParseError::NoProgress.into());
            }
        }
        Ok(Value::List(items))
    }

    fn repeat(
        &mut self,
        inner: &FieldSpec,
        binding: Option<&str>,
        until: &Expr,
    ) -> Result<Value, LunitteError> {
        let chunk_binding = match inner {
            FieldSpec::Chunk { binding, .. } => binding.as_deref(),
            _ => None,
        };
        let name = binding.or(chunk_binding).unwrap_or("current");
        let name = self.intern(name);
        // `until end` fills the current region, and may hold nothing.
        let to_end = matches!(until, Expr::Ident(n) if n == "end") && self.lookup(until).is_none();
        let mut items = self.resume_items();
        while !(to_end && self.pos >= self.limit) {
            let at = self.mark();
            let before = self.pos;
            let item = self.count().and_then(|()| self.spec(inner));
            let item = self.pausing(item, at, &mut items)?;
            let done = if to_end {
                items.push(item);
                Value::Bool(false)
            } else {
                self.scopes.push(vec![(Arc::clone(&name), item)]);
                let done = self.expr(until)?;
                items.extend(self.scopes.pop().into_iter().flatten().map(|(_, v)| v));
                done
            };
            match done {
                Value::Bool(true) => break,
                Value::Bool(false) if self.pos > before => {}
                Value::Bool(false) => return Err(ParseError::NoProgress.into()),
                _ => return Err(spec_error("`until` must be a comparison")),
            }
        }
        Ok(Value::List(items))
    }

    fn bits(&mut self, lsb_first: bool, fields: &[(String, u8)]) -> Result<Value, LunitteError> {
        let total: u32 = fields.iter().map(|f| u32::from(f.1)).sum();
        let bytes = self.load(u64::from(total / 8))?;
        let push = |acc: u64, b: &u8| (acc << 8) | u64::from(*b);
        let word = if lsb_first {
            bytes.iter().rev().fold(0, push)
        } else {
            bytes.iter().fold(0, push)
        };
        let mut used = 0;
        let mut out = Vec::with_capacity(fields.len());
        for (name, width) in fields {
            let width = u32::from(*width);
            let shift = if lsb_first {
                used
            } else {
                total - used - width
            };
            let value = (word >> shift) & (u64::MAX >> (64 - width));
            used += width;
            self.count()?;
            out.push((self.intern(name), Value::Int(i128::from(value))));
        }
        Ok(Value::Struct(out))
    }

    /// Decodes the bytes `input` covers.
    fn via(&mut self, input: &FieldSpec, codec: &str) -> Result<Value, LunitteError> {
        let FieldSpec::Array { len, elem } = input else {
            return Err(spec_error("`via` needs a `[n]u8` input"));
        };
        if !matches!(&**elem, FieldSpec::Typed { ty, .. } if is_u8(ty)) {
            return Err(spec_error("`via` needs a `[n]u8` input"));
        }
        let len = self.integer(len)?;
        self.require(len)?;
        let zlib = match codec {
            "Deflate" => false,
            "Zlib" => true,
            user if self.codecs.has(user) => {
                if len > MAX_DECOMPRESSED as u64 {
                    return Err(ParseError::LimitExceeded.into());
                }
                let input = self.load(len)?;
                return self.codecs.decode(user, &input);
            }
            format => {
                // A format parses exactly these bytes, no more.
                let outer = self.limit;
                self.limit = self.pos + len;
                let value = self.nested(format)?;
                if self.pos != self.limit {
                    return Err(ParseError::InvalidLength(Length(len)).into());
                }
                self.limit = outer;
                return Ok(value);
            }
        };
        let packed = self.load(len)?;
        let room = MAX_DECOMPRESSED - self.decompressed;
        let out = if zlib {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, room)
        } else {
            miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, room)
        }
        .map_err(|err| {
            if err.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput {
                ParseError::LimitExceeded
            } else {
                ParseError::InvalidValue
            }
        })?;
        self.decompressed += out.len();
        Ok(Value::Bytes(Arc::new(out)))
    }

    /// Reads `len` bytes into memory and moves past them.
    fn load(&mut self, len: u64) -> Result<Vec<u8>, LunitteError> {
        self.require(len)?;
        let offset = Offset(self.pos);
        let bytes = if len > PAGE_SIZE {
            let size = usize::try_from(len).map_err(|_| ParseError::LimitExceeded)?;
            let mut bytes = vec![0; size];
            self.session.read_into(self.host, offset, &mut bytes)?;
            bytes
        } else {
            let view = self.session.read_view(self.host, offset, Length(len))?;
            view.as_bytes().to_vec()
        };
        self.pos += len;
        Ok(bytes)
    }

    fn bytes(&mut self, len: u64) -> Result<Value, LunitteError> {
        self.require(len)?;
        let value = if len <= INLINE_BYTES {
            let view = self
                .session
                .read_view(self.host, Offset(self.pos), Length(len))?;
            Value::Bytes(Arc::new(view.as_bytes().to_vec()))
        } else {
            Value::Blob {
                offset: self.pos,
                len,
            }
        };
        self.pos += len;
        Ok(value)
    }

    /// Moves past the `[n]u8` of a `@lazy` field, reading none of it.
    fn range(&mut self, spec: &FieldSpec) -> Result<Value, LunitteError> {
        let FieldSpec::Array { len, .. } = spec else {
            return Err(spec_error("`@lazy` needs a `[n]u8` field"));
        };
        let len = self.integer(len)?;
        self.require(len)?;
        let offset = self.pos;
        self.pos += len;
        Ok(Value::Range { offset, len })
    }

    fn byte(&mut self) -> Result<u8, LunitteError> {
        self.require(1)?;
        let view = self
            .session
            .read_view(self.host, Offset(self.pos), Length(1))?;
        let byte = view.as_bytes()[0];
        self.pos += 1;
        Ok(byte)
    }

    fn primitive(&mut self, ty: &TypeExpr) -> Result<Value, LunitteError> {
        use PrimitiveType as P;
        let primitive =
            named(ty).ok_or_else(|| spec_error(format!("unknown layout type {ty:?}")))?;

        let Some(Length(width)) = primitive.fixed_byte_width() else {
            return match primitive {
                P::Uleb128 => self.leb128(false),
                P::Sleb128 => self.leb128(true),
                P::Zigzag => match self.leb128(false)? {
                    Value::Int(n) => Ok(Value::Int((n >> 1) ^ -(n & 1))),
                    other => Ok(other),
                },
                P::Vlq => self.vlq(),
                P::Text(encoding, true) => self.terminated(encoding),
                _ => Err(spec_error("text needs a length, as in `[n]utf8`")),
            };
        };
        let mut raw = self.load(width)?;
        // Normalize numbers to little-endian; identifiers keep file order.
        let order = match primitive {
            P::Uint(_, o)
            | P::Sint(_, o)
            | P::F16(o)
            | P::Bf16(o)
            | P::F32(o)
            | P::F64(o)
            | P::F80(o)
            | P::F128(o)
            | P::Fixed(_, _, o)
            | P::Unix32(o)
            | P::Unix64(o) => o,
            P::HfsTime => Endianness::Big,
            _ => Endianness::Little,
        };
        if order == Endianness::Big {
            raw.reverse();
        }
        let mut wide = [0_u8; 16];
        wide[..raw.len().min(16)].copy_from_slice(&raw[..raw.len().min(16)]);
        let unsigned = u128::from_le_bytes(wide);
        let bits = u32::try_from(width * 8).unwrap_or(128).min(128);
        let signed = if bits == 128 {
            unsigned.cast_signed()
        } else {
            (unsigned.cast_signed() << (128 - bits)) >> (128 - bits)
        };
        let int = |v: u128| i128::try_from(v).map_or(Value::Wide(v), Value::Int);
        let float = |v: f64| Value::Float(v.to_bits());
        Ok(match primitive {
            P::Uint(..) => int(unsigned),
            P::Sint(..) | P::Unix32(_) | P::Unix64(_) => Value::Int(signed),
            P::F16(_) => float(half_to_f64(unsigned)),
            P::Bf16(_) => float(f64::from(f32::from_bits(low32(unsigned) << 16))),
            P::F32(_) => float(f64::from(f32::from_bits(low32(unsigned)))),
            P::F64(_) => float(f64::from_bits(low64(unsigned))),
            P::F80(_) => Value::Quad(quad_from_f80(unsigned)),
            P::F128(_) => Value::Quad(unsigned),
            #[allow(clippy::cast_precision_loss)]
            P::Fixed(_, frac, _) => float(signed as f64 / 2_f64.powi(i32::from(frac))),
            P::Bool => match unsigned {
                0 | 1 => Value::Bool(unsigned == 1),
                _ => return Err(ParseError::InvalidValue.into()),
            },
            P::Bcd => match (unsigned >> 4, unsigned & 0xF) {
                (high @ 0..=9, low @ 0..=9) => int(high * 10 + low),
                _ => return Err(ParseError::InvalidValue.into()),
            },
            P::Synchsafe => {
                // `raw` was read in file order: most significant byte first.
                if raw.iter().any(|b| b & 0x80 != 0) {
                    return Err(ParseError::InvalidValue.into());
                }
                int(raw.iter().fold(0, |acc, b| (acc << 7) | u128::from(*b)))
            }
            P::Fourcc => Value::Bytes(Arc::new(raw)),
            P::Uuid => Value::Str(Arc::new(uuid_text(&raw))),
            P::Guid => {
                raw[..4].reverse();
                raw[4..6].reverse();
                raw[6..8].reverse();
                Value::Str(Arc::new(uuid_text(&raw)))
            }
            P::DosDatetime => Value::Int(dos_time(low32(unsigned))?),
            P::Filetime => Value::Int(i128::from(low64(unsigned) / 10_000_000) - 11_644_473_600),
            P::HfsTime => int(unsigned).minus(2_082_844_800),
            P::Uleb128 | P::Sleb128 | P::Vlq | P::Zigzag | P::Text(..) => {
                return Err(spec_error("variable-size type read as fixed"));
            }
        })
    }

    fn vlq(&mut self) -> Result<Value, LunitteError> {
        let mut out = 0_u128;
        for _ in 0..10 {
            let byte = self.byte()?;
            out = (out << 7) | u128::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return u64::try_from(out)
                    .map(|v| Value::Int(i128::from(v)))
                    .map_err(|_| ParseError::InvalidValue.into());
            }
        }
        Err(ParseError::InvalidValue.into())
    }

    fn terminated(&mut self, encoding: TextEncoding) -> Result<Value, LunitteError> {
        let unit = if matches!(encoding, TextEncoding::Utf16(_)) {
            2
        } else {
            1
        };
        let mut raw = Vec::new();
        loop {
            let next = self.load(unit)?;
            if next.iter().all(|b| *b == 0) {
                return decode_text(encoding, raw);
            }
            raw.extend(next);
            if raw.len() > 1 << 20 {
                return Err(ParseError::LimitExceeded.into());
            }
        }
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

    /// First struct of `list` for which `condition` holds.
    fn find(&mut self, list: &Expr, condition: &Expr) -> Result<Value, LunitteError> {
        let Value::List(items) = self.expr(list)? else {
            return Err(spec_error("`find` needs a list"));
        };
        for item in items {
            let Value::Struct(fields) = &item else {
                return Err(spec_error("`find` needs a list of structs"));
            };
            self.count()?;
            self.scopes.push(fields.clone());
            let hit = self.expr(condition);
            self.scopes.pop();
            if hit? == Value::Bool(true) {
                return Ok(item);
            }
        }
        Err(ParseError::ConstraintFailed.into())
    }

    /// Last position of `needle`, scanning backwards from the end of the file.
    fn find_last(&mut self, needle: &[u8]) -> Result<u64, LunitteError> {
        let size = self.session.size().0;
        let n = needle.len() as u64;
        if n == 0 || n > PAGE_SIZE {
            return Err(spec_error("`find_last` needs a short, non-empty pattern"));
        }
        let mut end = size;
        while end >= n {
            let start = end.saturating_sub(PAGE_SIZE);
            let view = self
                .session
                .read_view(self.host, Offset(start), Length(end - start))?;
            if let Some(at) = view
                .as_bytes()
                .windows(needle.len())
                .rposition(|w| w == needle)
            {
                return Ok(start + at as u64);
            }
            if start == 0 {
                break;
            }
            // Overlap windows so a match across the boundary is not missed.
            end = start + n - 1;
        }
        Err(ParseError::UnexpectedTag {
            expected: needle.to_vec(),
            actual: Vec::new(),
        }
        .into())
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
            (Value::Wide(a), Value::Wide(b)) => Ok(a == b),
            (Value::Int(_), Value::Wide(_)) | (Value::Wide(_), Value::Int(_)) => Ok(false),
            (Value::Bytes(a), Value::Bytes(b)) => Ok(a == b),
            (Value::Str(a), Value::Str(b)) => Ok(a == b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
            (Value::Blob { offset, len } | Value::Range { offset, len }, Value::Bytes(b))
            | (Value::Bytes(b), Value::Blob { offset, len } | Value::Range { offset, len }) => {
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

    // One arm per expression form.
    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr) -> Result<Value, LunitteError> {
        match expr {
            Expr::Int(v) => Ok(Value::Int(i128::from(*v))),
            Expr::Bytes(b) => Ok(Value::Bytes(Arc::new(b.clone()))),
            Expr::Str(s) => Ok(Value::Str(Arc::new(s.clone()))),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Ident(name) if name == "self" => Ok(Value::Int(i128::from(
                self.starts.last().copied().unwrap_or(0),
            ))),
            Expr::Call { callee, args, .. }
                if matches!(&**callee, Expr::Ident(n) if n == "len") && args.len() == 1 =>
            {
                // A field is measured where it is: a long list is not copied.
                let len = match self.lookup(&args[0]) {
                    Some(value) => length(value),
                    None => length(&self.expr(&args[0])?),
                };
                let len = len.ok_or_else(|| spec_error("`len` needs bytes, text, or a list"))?;
                Ok(Value::Int(i128::from(len)))
            }
            Expr::Call { callee, args, .. } if matches!(&**callee, Expr::Ident(n) if n == "find_last") =>
            {
                let [Expr::Bytes(needle)] = args.as_slice() else {
                    return Err(spec_error("use `find_last(b\"...\")`"));
                };
                Ok(Value::Int(i128::from(self.find_last(needle)?)))
            }
            // Bytes left in the current region, unless a field has that name.
            Expr::Ident(name) if name == "remaining" && self.lookup(expr).is_none() => {
                Ok(Value::Int(i128::from(self.limit.saturating_sub(self.pos))))
            }
            Expr::Index { target, index } => {
                let index = usize::try_from(self.integer(index)?)
                    .map_err(|_| ParseError::ConstraintFailed)?;
                let item = match self.expr(target)? {
                    Value::List(mut items) if index < items.len() => items.swap_remove(index),
                    Value::Bytes(bytes) => bytes
                        .get(index)
                        .map(|b| Value::Int(i128::from(*b)))
                        .ok_or(ParseError::ConstraintFailed)?,
                    Value::Blob { offset, len } | Value::Range { offset, len }
                        if (index as u64) < len =>
                    {
                        let at = Offset(offset + index as u64);
                        let view = self.session.read_view(self.host, at, Length(1))?;
                        Value::Int(i128::from(view.as_bytes()[0]))
                    }
                    Value::List(_) | Value::Blob { .. } | Value::Range { .. } => {
                        return Err(ParseError::ConstraintFailed.into());
                    }
                    _ => return Err(spec_error("only lists and bytes can be indexed")),
                };
                Ok(item)
            }
            Expr::Field { target, field } if self.lookup(expr).is_none() => self
                .expr(target)?
                .field(field)
                .cloned()
                .ok_or_else(|| ParseError::ConstraintFailed.into()),
            Expr::Call { callee, args, .. }
                if matches!(&**callee, Expr::Ident(n) if n == "find") && args.len() == 2 =>
            {
                self.find(&args[0], &args[1])
            }
            Expr::Ident(_) | Expr::Field { .. } => self
                .lookup(expr)
                .cloned()
                .ok_or_else(|| spec_error(format!("unknown field `{}`", path_of(expr)))),
            Expr::As { expr, .. } => self.expr(expr),
            Expr::Unary { op, expr } => match (op, self.expr(expr)?) {
                (UnaryOp::Not, Value::Bool(v)) => Ok(Value::Bool(!v)),
                (UnaryOp::BitNot, Value::Int(v)) => Ok(Value::Int(!v)),
                (UnaryOp::Neg, Value::Int(v)) => v
                    .checked_neg()
                    .map(Value::Int)
                    .ok_or_else(|| ParseError::InvalidValue.into()),
                _ => Err(spec_error("`!` needs a boolean, `-` and `~` an integer")),
            },
            Expr::Binary { op, left, right } => {
                let (left, right) = (self.expr(left)?, self.expr(right)?);
                let math = |f: fn(i128, i128) -> Option<i128>| match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => f(*a, *b)
                        .map(Value::Int)
                        .ok_or_else(|| ParseError::InvalidValue.into()),
                    _ => Err(spec_error("arithmetic needs integers")),
                };
                let order = |f: fn(std::cmp::Ordering) -> bool| match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => Ok(Value::Bool(f(a.cmp(b)))),
                    _ => Err(spec_error("ordering needs integers")),
                };
                let logic = |f: fn(bool, bool) -> bool| match (&left, &right) {
                    (Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(f(*a, *b))),
                    _ => Err(spec_error("`&&` and `||` need booleans")),
                };
                match op {
                    BinaryOp::Eq => Ok(Value::Bool(self.equal(&left, &right)?)),
                    BinaryOp::Ne => Ok(Value::Bool(!self.equal(&left, &right)?)),
                    BinaryOp::Add => math(i128::checked_add),
                    BinaryOp::Sub => math(i128::checked_sub),
                    BinaryOp::Mul => math(i128::checked_mul),
                    BinaryOp::Div => math(i128::checked_div),
                    BinaryOp::Rem => math(i128::checked_rem),
                    BinaryOp::BitAnd => math(|a, b| Some(a & b)),
                    BinaryOp::BitOr => math(|a, b| Some(a | b)),
                    BinaryOp::BitXor => math(|a, b| Some(a ^ b)),
                    // A shift that loses bits is a bad value, as an overflow is.
                    BinaryOp::Shl => math(|a, b| {
                        let n = u32::try_from(b).ok()?;
                        a.checked_shl(n).filter(|v| v >> n == a)
                    }),
                    BinaryOp::Shr => math(|a, b| a.checked_shr(u32::try_from(b).ok()?)),
                    BinaryOp::Lt => order(std::cmp::Ordering::is_lt),
                    BinaryOp::Le => order(std::cmp::Ordering::is_le),
                    BinaryOp::Gt => order(std::cmp::Ordering::is_gt),
                    BinaryOp::Ge => order(std::cmp::Ordering::is_ge),
                    BinaryOp::And => logic(|a, b| a && b),
                    BinaryOp::Or => logic(|a, b| a || b),
                    BinaryOp::Same => Err(spec_error("`===` has no meaning in a format")),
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
                    return Ok(Value::Bytes(Arc::default()));
                }
                let view = self
                    .session
                    .read_view(self.host, Offset(self.pos), Length(len))?;
                Ok(Value::Bytes(Arc::new(view.as_bytes().to_vec())))
            }
            _ => Err(spec_error("unsupported expression")),
        }
    }
}

/// `a.b` as written, for messages.
fn path_of(expr: &Expr) -> String {
    match expr {
        Expr::Ident(name) => name.clone(),
        Expr::Field { target, field } => format!("{}.{field}", path_of(target)),
        _ => "?".to_owned(),
    }
}

fn named(ty: &TypeExpr) -> Option<PrimitiveType> {
    match ty {
        TypeExpr::Path(p) => p.last().and_then(|n| PrimitiveType::from_name(n)),
        _ => None,
    }
}

fn low32(v: u128) -> u32 {
    u32::try_from(v & u128::from(u32::MAX)).unwrap_or(0)
}

fn low64(v: u128) -> u64 {
    u64::try_from(v & u128::from(u64::MAX)).unwrap_or(0)
}

impl Value {
    fn minus(self, n: i128) -> Self {
        match self {
            Self::Int(v) => Self::Int(v - n),
            other => other,
        }
    }
}

fn half_to_f64(raw: u128) -> f64 {
    let bits = low32(raw);
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::try_from((bits >> 10) & 0x1F).unwrap_or(0);
    let mantissa = f64::from(bits & 0x3FF);
    sign * match exponent {
        0 => mantissa * 2_f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2_f64.powi(exponent - 15),
    }
}

/// The binary128 closest to `magnitude`, exact up to 113 significant bits.
#[must_use]
pub fn quad_from_int(negative: bool, magnitude: u128) -> u128 {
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

#[must_use]
pub fn quad_from_f64(v: f64) -> u128 {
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

/// Widens an 80-bit extended float to binary128. Exact: same exponent, and the
/// 63 fraction bits fit in 112. The explicit integer bit is implied there.
fn quad_from_f80(raw: u128) -> u128 {
    let sign_exponent = raw >> 64;
    let fraction = raw & ((1 << 63) - 1);
    (sign_exponent << 112) | (fraction << 49)
}

/// Nearest `f64`, for display.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn quad_to_f64(raw: u128) -> f64 {
    let exponent = i32::try_from((raw >> 112) & 0x7FFF).unwrap_or(0);
    let sign = if raw >> 127 == 0 { 1.0 } else { -1.0 };
    let fraction = raw & ((1 << 112) - 1);
    if exponent == 0x7FFF {
        return if fraction == 0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        };
    }
    let significand = fraction as f64 * 2_f64.powi(-112) + f64::from(u8::from(exponent != 0));
    let power = exponent.max(1) - 16383;
    // Two steps, so a huge exponent does not overflow before scaling.
    sign * significand * 2_f64.powi(power / 2) * 2_f64.powi(power - power / 2)
}

fn uuid_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(36);
    for (i, byte) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        for nibble in [byte >> 4, byte & 0xF] {
            out.extend(char::from_digit(u32::from(nibble), 16));
        }
    }
    out
}

/// Seconds since 1970 for a DOS date and time. All zeros means "unset".
fn dos_time(raw: u32) -> Result<i128, ParseError> {
    if raw == 0 {
        return Ok(0);
    }
    let (time, date) = (i64::from(raw & 0xFFFF), i64::from(raw >> 16));
    let (second, minute, hour) = ((time & 31) * 2, (time >> 5) & 63, time >> 11);
    let (day, month, year) = (date & 31, (date >> 5) & 15, 1980 + (date >> 9));
    if !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 {
        return Err(ParseError::InvalidValue);
    }
    // Days from 1970-01-01 in the proleptic Gregorian calendar.
    let y = year - i64::from(month <= 2);
    let era = y / 400;
    let year_of_era = y - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Ok(i128::from(
        days * 86_400 + hour * 3600 + minute * 60 + second,
    ))
}

fn decode_text(encoding: TextEncoding, raw: Vec<u8>) -> Result<Value, LunitteError> {
    let bad = || LunitteError::from(ParseError::InvalidValue);
    let text = match encoding {
        TextEncoding::Utf8 => String::from_utf8(raw).map_err(|_| bad())?,
        TextEncoding::Ascii if raw.is_ascii() => String::from_utf8(raw).map_err(|_| bad())?,
        TextEncoding::Ascii => return Err(bad()),
        TextEncoding::Latin1 => raw.iter().map(|b| char::from(*b)).collect(),
        TextEncoding::Utf16(order) => {
            if !raw.len().is_multiple_of(2) {
                return Err(bad());
            }
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| match order {
                    Endianness::Little => u16::from_le_bytes([c[0], c[1]]),
                    Endianness::Big => u16::from_be_bytes([c[0], c[1]]),
                })
                .collect();
            String::from_utf16(&units).map_err(|_| bad())?
        }
    };
    Ok(Value::Str(Arc::new(text)))
}

fn is_u8(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Path(p) if p.last().is_some_and(|n| n == "u8"))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let src = include_str!("../../../examples/tour.lun");
        let Ok(count) = registry.register_source(src) else {
            panic!("tour.lun should register cleanly");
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
        let Ok(report) = inspect_format(&mut host, &mut session, png_fmt, &registry) else {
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
        let Ok(_) = registry.register_source(include_str!("../../../examples/tour.lun")) else {
            panic!("tour.lun should register");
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
        let Ok(report) = inspect_format(&mut host, &mut session, png_fmt, &registry) else {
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

        // External write bumps generation.
        assert_eq!(
            host.write_all_at(id, Offset(8), b"\x00\x00\x00\x00"),
            Ok(())
        );
        // A page already read is still what the file held, and asking the file
        // again, as `inspect` does when it ends, aborts.
        let Ok(cached) = session.read_view(&mut host, Offset(8), Length(4)) else {
            panic!("a cached read should succeed");
        };
        assert_eq!(cached.as_bytes(), [0, 0, 0, 13]);
        assert_eq!(
            session.ensure_unchanged(&host),
            Err(IoError::ConcurrentModification)
        );
        let past = session.read_into(&mut host, Offset(8), &mut [0; 4]);
        assert_eq!(past, Err(LunitteError::Io(IoError::ConcurrentModification)));
    }
}
