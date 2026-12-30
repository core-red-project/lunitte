//! Checks `format` declarations and derives the record type a layout produces.

use crate::checker::TypeError;
use crate::types::{Record, Type};
use lunitte_core::PrimitiveType;
use lunitte_syntax::ast::{
    BinaryOp, Expr, ExprKind, FieldSpec, FormatDecl, LayoutField, TypeExpr, UnaryOp,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub(crate) type Formats<'a> = BTreeMap<&'a str, &'a FormatDecl>;

/// Types of nested formats, computed once each. A format that contains itself
/// sees an empty record at the point of recursion.
#[derive(Default)]
pub(crate) struct Memo(BTreeMap<String, Type>);

/// The classes usable as `via Name`, with what each decodes.
pub(crate) type Codecs = BTreeMap<String, Type>;

impl Memo {
    /// A codec stands where a nested format would, with its decoded type.
    pub(crate) fn with_codecs(codecs: &Codecs) -> Self {
        Self(codecs.clone())
    }
}

/// `T` for a codec: what a codec can hand to the format engine.
pub(crate) fn plain(ty: &TypeExpr) -> Option<Type> {
    match ty {
        TypeExpr::Slice(item) => plain(item).map(|t| Type::Slice(Box::new(t))),
        TypeExpr::Path(path) => match path.join("::").as_str() {
            "str" => Some(Type::Str),
            "bool" => Some(Type::Bool),
            "f32" => Some(Type::Float(Some("f32"))),
            "f64" => Some(Type::Float(Some("f64"))),
            "f128" => Some(Type::Float(Some("f128"))),
            name => crate::types::INTS
                .iter()
                .find(|n| **n == name)
                .map(|n| Type::Int(Some(n))),
        },
        _ => None,
    }
}

/// Checks layout types, checksum clauses, and that every name refers to an
/// earlier field. Value types are only checked when a file is inspected.
struct FormatCheck<'a> {
    format: &'a str,
    names: Vec<&'a str>,
    formats: &'a Formats<'a>,
    codecs: &'a Codecs,
    errors: &'a mut Vec<TypeError>,
}

pub(crate) fn check_format<'a>(
    fmt_decl: &'a FormatDecl,
    formats: &'a Formats<'a>,
    codecs: &'a Codecs,
    errors: &'a mut Vec<TypeError>,
) {
    let literal_offset = |o: &Option<Expr>| {
        matches!(
            o,
            None | Some(Expr {
                kind: ExprKind::Int(_),
                ..
            })
        )
    };
    let bad_sig = fmt_decl.sig.as_ref().is_some_and(|sig| {
        !literal_offset(&sig.offset)
            || !sig
                .patterns
                .iter()
                .all(|p| matches!(&p.kind, ExprKind::Bytes(_)))
    });
    let bad_layout = fmt_decl
        .layout
        .as_ref()
        .is_some_and(|l| !literal_offset(&l.offset));
    if bad_sig || bad_layout {
        errors.push(TypeError::NonConstantSignature(fmt_decl.name.clone()));
    }

    let mut check = FormatCheck {
        format: &fmt_decl.name,
        names: Vec::new(),
        formats,
        codecs,
        errors,
    };
    if let Some(layout) = &fmt_decl.layout {
        check.fields(&layout.fields);
    }
    check.names = vec!["layout"];
    for expr in &fmt_decl.require {
        check.expr(expr);
    }
    let mut keys = BTreeSet::new();
    for (key, expr) in &fmt_decl.meta {
        if !keys.insert(key) {
            check.errors.push(TypeError::Invalid {
                code: "E0701",
                context: fmt_decl.name.clone(),
                message: format!("two keys of `meta` are named `{key}`"),
            });
        }
        check.expr(expr);
    }
}

impl<'a> FormatCheck<'a> {
    fn fields(&mut self, fields: &'a [LayoutField]) {
        let outer = self.names.len();
        for field in fields {
            if let Some(offset) = &field.offset {
                self.expr(offset);
            }
            self.spec(&field.spec);
            if lazy(field) && !is_byte_array(&field.spec) {
                self.errors.push(TypeError::Invalid {
                    code: "E0702",
                    context: self.format.to_owned(),
                    message: format!("`@lazy` needs a `[n]u8` field, not `{}`", field.name),
                });
            }
            if let Some(expected) = &field.constraint {
                self.expr(expected);
            }
            self.names.push(&field.name);
        }
        // `derive` sees the whole struct.
        for field in fields {
            if let Some(expr) = &field.derive {
                self.expr(expr);
            }
        }
        for field in fields {
            if let FieldSpec::Typed {
                verify: Some(verify),
                ..
            } = &field.spec
            {
                if verify.algorithm != "CRC32" {
                    self.errors
                        .push(TypeError::InvalidVerifyAlgorithm(verify.algorithm.clone()));
                }
                let covered = match &verify.covers.kind {
                    ExprKind::Range { start, end, .. } => vec![&**start, &**end],
                    _ => vec![&verify.covers],
                };
                for expr in covered {
                    if !matches!(&expr.kind, ExprKind::Ident(n) if fields.iter().any(|f| f.name == *n))
                    {
                        self.errors.push(TypeError::UnknownField {
                            format: self.format.to_owned(),
                            name: "covers".to_owned(),
                        });
                    }
                }
            }
        }
        self.names.truncate(outer);
    }

    fn spec(&mut self, spec: &'a FieldSpec) {
        match spec {
            FieldSpec::Chunk { fields, .. } | FieldSpec::Struct { fields } => self.fields(fields),
            FieldSpec::Array { len, elem } => {
                self.expr(len);
                self.spec(elem);
            }
            FieldSpec::Repeat {
                inner,
                binding,
                until,
            } => {
                self.spec(inner);
                if matches!(&until.kind, ExprKind::Ident(n) if n == "end") {
                    return;
                }
                let chunk_binding = match &**inner {
                    FieldSpec::Chunk { binding, .. } => binding.as_deref(),
                    _ => None,
                };
                self.names
                    .push(binding.as_deref().or(chunk_binding).unwrap_or("current"));
                self.expr(until);
                self.names.pop();
            }
            FieldSpec::Bits { .. } => {}
            FieldSpec::Value(expr) => self.expr(expr),
            FieldSpec::Match { on, arms } => {
                self.expr(on);
                for (pattern, arm) in arms {
                    if let Some(pattern) = pattern {
                        self.expr(pattern);
                    }
                    self.spec(arm);
                }
            }
            FieldSpec::Via { input, codec } => {
                self.spec(input);
                if !is_byte_array(input) {
                    self.errors.push(TypeError::UnsupportedCall(
                        "via on a non-`[n]u8`".to_owned(),
                    ));
                }
                if !matches!(codec.as_str(), "Deflate" | "Zlib")
                    && !self.formats.contains_key(codec.as_str())
                    && !self.codecs.contains_key(codec.as_str())
                {
                    self.errors.push(TypeError::NotACodec(codec.clone()));
                }
            }
            FieldSpec::Typed { ty, .. } => {
                let known = matches!(ty, TypeExpr::Path(p)
                    if p.last().is_some_and(|n| PrimitiveType::from_name(n).is_some()
                        || (p.len() == 1 && self.formats.contains_key(n.as_str()))));
                if !known {
                    let name = match ty {
                        TypeExpr::Path(p) => p.join("::"),
                        other => format!("{other:?}"),
                    };
                    self.errors.push(TypeError::UnknownType(name));
                }
            }
        }
    }

    /// Only the root of `a.b.c` is resolved here.
    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Call { callee, args, .. } => {
                let name = match &callee.kind {
                    ExprKind::Ident(n) => n.as_str(),
                    _ => "",
                };
                match (name, args.as_slice()) {
                    ("len", [arg]) => self.expr(arg),
                    // The condition sees the element's fields, checked at run time.
                    ("find", [list, _]) => self.expr(list),
                    (
                        "find_last",
                        [
                            Expr {
                                kind: ExprKind::Bytes(_),
                                ..
                            },
                        ],
                    )
                    | ("peek", []) => {}
                    _ => self
                        .errors
                        .push(TypeError::UnsupportedCall(format!("{name}(..)"))),
                }
            }
            ExprKind::Ident(name) => {
                if name != "self" && name != "remaining" && !self.names.contains(&name.as_str()) {
                    self.errors.push(TypeError::UnknownField {
                        format: self.format.to_owned(),
                        name: name.clone(),
                    });
                }
            }
            ExprKind::Field { target, .. } => self.expr(target),
            ExprKind::Index { target, index } => {
                self.expr(target);
                self.expr(index);
            }
            ExprKind::As { expr, .. } => self.expr(expr),
            ExprKind::Binary { op, left, right } if *op != BinaryOp::Same => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Unary { op, expr } if !matches!(op, UnaryOp::Ref | UnaryOp::RefMut) => {
                self.expr(expr);
            }
            ExprKind::Int(_) | ExprKind::Bytes(_) | ExprKind::Str(_) | ExprKind::Bool(_) => {}
            // What the engine cannot evaluate is refused here, not on a file.
            _ => self.errors.push(TypeError::Invalid {
                code: "E0703",
                context: self.format.to_owned(),
                message: "a `format` cannot use this kind of expression".to_owned(),
            }),
        }
    }
}

/// The type `inspect file using Format` yields.
pub(crate) fn record(decl: &FormatDecl, formats: &Formats, memo: &mut Memo) -> Type {
    let mut root = decl
        .layout
        .as_ref()
        .map(|l| record_fields(&l.fields, formats, memo))
        .unwrap_or_default();
    let layout = Type::Record(Rc::new(root.clone()));
    let meta = decl
        .meta
        .iter()
        .map(|(name, expr)| (name.clone(), meta_type(expr, &layout)))
        .collect();
    root.fields.push(("meta".to_owned(), untracked(meta)));
    Type::Record(Rc::new(root))
}

/// A record no annotation can reach.
fn untracked(fields: Vec<(String, Type)>) -> Type {
    Type::Record(Rc::new(Record {
        fields,
        deprecated: BTreeMap::new(),
    }))
}

fn record_fields(fields: &[LayoutField], formats: &Formats, memo: &mut Memo) -> Record {
    let mut out = Record::default();
    for field in fields {
        let ty = match &field.spec {
            _ if lazy(field) => Type::Named("Binary".to_owned(), Vec::new()),
            FieldSpec::Value(expr) => value_type(expr, &out),
            spec => spec_type(spec, formats, memo),
        };
        if let Some(mark) = field.annotations.iter().find(|a| a.name == "deprecated") {
            let why = match mark.args.first() {
                Some(Expr {
                    kind: ExprKind::Str(why),
                    ..
                }) => Some(why.clone()),
                _ => None,
            };
            out.deprecated.insert(field.name.clone(), why);
        }
        out.fields.push((field.name.clone(), ty));
    }
    out
}

/// A computed field takes the type of what it names; other expressions are
/// integers or booleans.
fn value_type(expr: &Expr, earlier: &[(String, Type)]) -> Type {
    match &expr.kind {
        ExprKind::Ident(name) => earlier
            .iter()
            .find(|f| &f.0 == name)
            .map_or(Type::Int(Some("u64")), |f| f.1.clone()),
        _ => Type::Int(Some("u64")),
    }
}

fn nested(name: &str, formats: &Formats, memo: &mut Memo) -> Type {
    if let Some(known) = memo.0.get(name) {
        return known.clone();
    }
    let empty = untracked(Vec::new());
    memo.0.insert(name.to_owned(), empty.clone());
    let layout = formats.get(name).and_then(|f| f.layout.as_ref());
    let ty = layout.map_or(empty, |l| {
        Type::Record(Rc::new(record_fields(&l.fields, formats, memo)))
    });
    memo.0.insert(name.to_owned(), ty.clone());
    ty
}

/// Whether the bytes of the field stay in the file, as a `Binary`.
fn lazy(field: &LayoutField) -> bool {
    field.annotations.iter().any(|a| a.name == "lazy")
}

fn is_byte_array(spec: &FieldSpec) -> bool {
    matches!(spec, FieldSpec::Array { elem, .. }
        if matches!(&**elem, FieldSpec::Typed { ty: TypeExpr::Path(p), .. }
            if p.last().is_some_and(|n| n == "u8")))
}

fn spec_type(spec: &FieldSpec, formats: &Formats, memo: &mut Memo) -> Type {
    let bytes = || Type::Slice(Box::new(Type::Int(Some("u8"))));
    match spec {
        FieldSpec::Struct { fields } | FieldSpec::Chunk { fields, .. } => {
            Type::Record(Rc::new(record_fields(fields, formats, memo)))
        }
        FieldSpec::Array { elem, .. } => match spec_type(elem, formats, memo) {
            // `[n]utf8` is one string of `n` bytes.
            Type::Str
                if matches!(&**elem, FieldSpec::Typed { ty: TypeExpr::Path(p), .. }
                    if matches!(p.last().and_then(|n| PrimitiveType::from_name(n)),
                        Some(PrimitiveType::Text(_, false)))) =>
            {
                Type::Str
            }
            item => Type::Slice(Box::new(item)),
        },
        FieldSpec::Repeat { inner, .. } => Type::Slice(Box::new(spec_type(inner, formats, memo))),
        FieldSpec::Value(expr) => value_type(expr, &[]),
        FieldSpec::Bits { fields, .. } => untracked(
            fields
                .iter()
                .map(|(name, width)| {
                    let ty = match width {
                        0..=8 => "u8",
                        9..=16 => "u16",
                        17..=32 => "u32",
                        _ => "u64",
                    };
                    (name.clone(), Type::Int(Some(ty)))
                })
                .collect(),
        ),
        FieldSpec::Match { arms, .. } => {
            let types: Vec<Type> = arms
                .iter()
                .map(|a| spec_type(&a.1, formats, memo))
                .collect();
            common(types.into_iter())
        }
        FieldSpec::Via { codec, .. } => match codec.as_str() {
            "Deflate" | "Zlib" => bytes(),
            format => nested(format, formats, memo),
        },
        FieldSpec::Typed { ty, .. } => {
            let TypeExpr::Path(path) = ty else {
                return Type::Unknown;
            };
            let name = path.last().map_or("", String::as_str);
            PrimitiveType::from_name(name)
                .map_or_else(|| nested(name, formats, memo), primitive_type)
        }
    }
}

/// What every arm of a `match` guarantees: its type, or the shared fields.
fn common(types: impl Iterator<Item = Type>) -> Type {
    types.reduce(unite).unwrap_or(Type::Unknown)
}

fn unite(a: Type, b: Type) -> Type {
    match (a, b) {
        (a, b) if a == b => a,
        (Type::Int(Some(a)), Type::Int(Some(b))) => {
            let rank = |n| crate::types::INTS.iter().position(|i| *i == n);
            Type::Int(Some(if rank(a) > rank(b) { a } else { b }))
        }
        (Type::Record(a), Type::Record(b)) => {
            let fields = a
                .iter()
                .filter_map(|(name, ty)| {
                    let other = b.iter().find(|f| &f.0 == name)?;
                    let ty = unite(ty.clone(), other.1.clone());
                    Some((name.clone(), ty))
                })
                .collect();
            let mut deprecated = b.deprecated.clone();
            deprecated.extend(a.deprecated.clone());
            Type::Record(Rc::new(Record { fields, deprecated }))
        }
        _ => untracked(Vec::new()),
    }
}

pub(crate) fn primitive_type(primitive: PrimitiveType) -> Type {
    use PrimitiveType as P;
    let int = |n| Type::Int(Some(n));
    match primitive {
        P::Uint(1, _) | P::Bcd => int("u8"),
        P::Uint(2, _) => int("u16"),
        P::Uint(3 | 4, _) | P::Synchsafe => int("u32"),
        P::Uint(16, _) => int("u128"),
        P::Uint(..) | P::Uleb128 | P::Vlq => int("u64"),
        P::Sint(1, _) => int("i8"),
        P::Sint(2, _) => int("i16"),
        P::Sint(3 | 4, _) => int("i32"),
        P::Sint(16, _) => int("i128"),
        P::Sint(..)
        | P::Sleb128
        | P::Zigzag
        | P::Unix32(_)
        | P::Unix64(_)
        | P::DosDatetime
        | P::Filetime
        | P::HfsTime => int("i64"),
        P::F32(_) => Type::Float(Some("f32")),
        P::F16(_) | P::Bf16(_) | P::F64(_) | P::Fixed(..) => Type::Float(Some("f64")),
        P::F80(_) | P::F128(_) => Type::Float(Some("f128")),
        P::Bool => Type::Bool,
        P::Fourcc => Type::Slice(Box::new(int("u8"))),
        P::Uuid | P::Guid | P::Text(..) => Type::Str,
    }
}

/// What one item of a list is.
fn element(list: Type) -> Type {
    match list {
        Type::Slice(item) | Type::Array(item) => *item,
        _ => Type::Unknown,
    }
}

fn meta_type(expr: &Expr, layout: &Type) -> Type {
    match &expr.kind {
        ExprKind::Field { target, field } => match meta_type(target, layout) {
            Type::Record(fields) => fields
                .iter()
                .find(|(n, _)| n == field)
                .map_or(Type::Unknown, |(_, t)| t.clone()),
            _ => Type::Unknown,
        },
        ExprKind::Ident(name) if name == "layout" => layout.clone(),
        ExprKind::Index { target, .. } => element(meta_type(target, layout)),
        ExprKind::Call { callee, args, .. }
            if matches!(&callee.kind, ExprKind::Ident(n) if n == "find") && !args.is_empty() =>
        {
            element(meta_type(&args[0], layout))
        }
        ExprKind::Int(_) => Type::Int(Some("u64")),
        ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(n) if n == "len") => {
            Type::Int(Some("usize"))
        }
        ExprKind::Bool(_) => Type::Bool,
        ExprKind::Str(_) => Type::Str,
        ExprKind::Bytes(_) => Type::Slice(Box::new(Type::Int(Some("u8")))),
        ExprKind::As { expr, .. } | ExprKind::Unary { expr, .. } => meta_type(expr, layout),
        ExprKind::Binary { op, left, .. } => match op {
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => meta_type(left, layout),
            _ => Type::Bool,
        },
        _ => Type::Unknown,
    }
}
