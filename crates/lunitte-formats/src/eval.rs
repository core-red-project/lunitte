//! Evaluates `sig`, `layout`, `verify`, and `meta` blocks over a lazy `BinarySession`.

mod convert;
mod expr;
mod fields;
mod read;
use crate::registry::FormatRegistry;
use convert::{decode_text, dos_time, half_to_f64, is_u8, low32, low64, quad_from_f80, uuid_text};
pub use convert::{quad_from_f64, quad_from_int, quad_to_f64};
use lunitte_binary::{BinarySession, Crc32, PAGE_SIZE};
use lunitte_core::{
    BoundsError, ByteCount, Endianness, HostAdapter, Length, LunitteError, Offset, ParseError,
    PrimitiveType, TextEncoding,
};
use lunitte_syntax::ast::{
    BinaryOp, Expr, ExprKind, FieldSpec, FormatDecl, LayoutField, TypeExpr, UnaryOp,
};
use read::find;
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
    /// An integer.
    Int(i128),
    /// The bytes of a `@lazy` field, which stay in the file.
    Range {
        /// Where the bytes left in the file start.
        offset: u64,
        /// How many there are.
        len: u64,
    },
    /// A `u128` too large for `Int`.
    Wide(u128),
    /// IEEE-754 bits of an `f64`.
    Float(u64),
    /// IEEE-754 bits of a binary128. Holds `f80` and `f128` without loss.
    Quad(u128),
    /// Bytes read.
    Bytes(Arc<Vec<u8>>),
    /// A large byte region that was not loaded.
    Blob {
        /// Where they start in the file.
        offset: u64,
        /// How many there are.
        len: u64,
    },
    /// Text.
    Str(Arc<String>),
    /// A boolean.
    Bool(bool),
    /// A record of named values.
    Struct(Vec<(Arc<str>, Self)>),
    /// A list of values.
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

/// Result of the `identity` layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityReport {
    /// The format asked about.
    pub format_name: String,
    /// Whether the file starts as the format does.
    pub matched: bool,
    /// The bytes that were looked at.
    pub signature: Vec<u8>,
}

/// Result of the `structure` layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureReport {
    /// Whether the whole `layout` could be read and verified.
    pub ok: bool,
    /// What was read, by name.
    pub fields: BTreeMap<String, Value>,
    /// The first thing found wrong.
    pub error: Option<LunitteError>,
    /// Dotted path of the field that failed.
    pub failed_at: Option<String>,
}

/// Combined `inspect` report keeping identity, structure, and metadata independent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectReport {
    /// Its size in bytes.
    pub size: ByteCount,
    /// What the file looks like.
    pub identity: IdentityReport,
    /// Whether its bytes have the format's layout.
    pub structure: StructureReport,
    /// What `meta` computed.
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
    /// Whether a format of this name is registered.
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
        Some(Expr {
            kind: ExprKind::Int(v),
            ..
        }) => Ok(*v),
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
            let ExprKind::Bytes(expected) = &pattern.kind else {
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
}

fn named(ty: &TypeExpr) -> Option<PrimitiveType> {
    match ty {
        TypeExpr::Path(p) => p.last().and_then(|n| PrimitiveType::from_name(n)),
        _ => None,
    }
}

impl Value {
    fn minus(self, n: i128) -> Self {
        match self {
            Self::Int(v) => Self::Int(v - n),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests;
