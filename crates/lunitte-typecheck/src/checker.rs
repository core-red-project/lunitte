//! Collects declarations, validates their relationships, then checks bodies.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::body::Body;
use crate::facts::Facts;
use crate::formats;
use crate::reflect::{self, Reflected};
use crate::types::Member;
use crate::types::{AnnotationParam, Bounds, Def, DefKind, FLOATS, Field, INTS, Sig, Table, Type};
use lunitte_syntax::ast::{
    Annotation, AnnotationDecl, Expr, FieldDecl, FieldSpec, FnDecl, GenericParam, Item,
    LayoutField, Program, TypeExpr, UnaryOp, Visibility,
};
use lunitte_syntax::{Span, lex, parse};
use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// Source of the standard library signatures.
pub const PRELUDE: &str = include_str!("std.lun");

/// Static semantic or type error reported by `lunitte-typecheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeError {
    DuplicateFormat(String),
    DuplicateFunction(String),
    UnknownFormat(String),
    UndefinedIdent(String),
    ImmutableMutation(String),
    MissingCapability {
        function: String,
        required: String,
    },
    TryWithoutErrorSpec {
        function: String,
    },
    InvalidVerifyAlgorithm(String),
    UnknownType(String),
    /// What a `via` names is no codec.
    NotACodec(String),
    UnknownField {
        format: String,
        name: String,
    },
    NonConstantSignature(String),
    UnsupportedCall(String),
    Invalid {
        context: String,
        message: String,
    },
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFormat(name) => write!(f, "duplicate format `{name}`"),
            Self::DuplicateFunction(name) => write!(f, "duplicate function `{name}`"),
            Self::UnknownFormat(name) => write!(f, "unknown format `{name}`"),
            Self::UndefinedIdent(name) => write!(f, "undefined identifier `{name}`"),
            Self::ImmutableMutation(name) => {
                write!(f, "cannot mutate immutable binding `{name}`")
            }
            Self::MissingCapability { function, required } => {
                write!(f, "function `{function}` missing capability `{required}`")
            }
            Self::TryWithoutErrorSpec { function } => {
                write!(
                    f,
                    "`try` used in `{function}`, which does not declare `! Error`"
                )
            }
            Self::InvalidVerifyAlgorithm(alg) => {
                write!(f, "unsupported verify algorithm `{alg}`")
            }
            Self::UnknownType(ty) => write!(f, "unknown type `{ty}`"),
            Self::NotACodec(name) => write!(
                f,
                "`{name}` is not a codec: one is a `format`, `Deflate`, `Zlib` or a class \
                 without fields or generics that implements `Codec<T>` for a plain `T`"
            ),
            Self::UnknownField { format, name } => {
                write!(f, "format `{format}` has no field `{name}` in scope here")
            }
            Self::NonConstantSignature(format) => write!(
                f,
                "format `{format}`: `sig` takes literal offsets and byte patterns"
            ),
            Self::UnsupportedCall(call) => write!(f, "`{call}` is not supported"),
            Self::Invalid { context, message } => write!(f, "in `{context}`: {message}"),
        }
    }
}

/// An error and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Empty for the root file.
    pub module: String,
    /// The statement, or else the declaration, that the error is in.
    pub span: Option<Span>,
    pub error: TypeError,
}

/// Validates every declaration and function body in `program`.
pub fn check_program(program: &Program) -> Result<(), Vec<TypeError>> {
    check_located(program).map_err(|all| all.into_iter().map(|d| d.error).collect())
}

/// Like [`check_program`], keeping the position of each error.
pub fn check_located(program: &Program) -> Result<(), Vec<Diagnostic>> {
    analyze(program).map(|_| ())
}

/// Like [`check_located`], returning what was inferred. The facts are keyed by
/// node address, so they are only valid while `program` is alive and unchanged.
pub fn analyze(program: &Program) -> Result<Facts, Vec<Diagnostic>> {
    let mut checker = run(program).map_err(|diagnostic| vec![diagnostic])?;
    if checker.errors.is_empty() {
        return Ok(checker.facts);
    }
    let sites = std::mem::take(&mut checker.sites);
    Err(checker
        .errors
        .into_iter()
        .zip(sites)
        .map(|(error, (item, span))| Diagnostic {
            module: item
                .and_then(|i| program.modules.get(i).cloned())
                .unwrap_or_default(),
            span,
            error,
        })
        .collect())
}

/// The field or method name that stands for what is being typed after a `.`.
pub const PROBE: &str = "lunitte_probe";

/// The members of the value in front of the [`PROBE`] of `program`, each with
/// whether it is a method. Whatever else is wrong with it does not matter.
#[must_use]
pub fn members(program: &Program) -> Option<std::collections::BTreeMap<String, Member>> {
    run(program).ok()?.probed
}

/// Checks the whole program. It fails only if the standard library does.
fn run(program: &Program) -> Result<Checker, Diagnostic> {
    let prelude = lex(PRELUDE)
        .map_err(|e| e.to_string())
        .and_then(|t| parse(&t).map_err(|e| e.to_string()));
    let prelude = match prelude {
        Ok(prelude) => prelude,
        Err(message) => {
            return Err(Diagnostic {
                module: "std".to_owned(),
                span: None,
                error: TypeError::Invalid {
                    context: "std".to_owned(),
                    message,
                },
            });
        }
    };

    let mut checker = Checker {
        item_names: program.items.iter().map(item_name).collect(),
        ..Checker::default()
    };
    checker.declare(&prelude, true);
    checker.declare(program, false);
    checker.reflected = reflect::collect(program);
    checker.writing_std = true;
    checker.resolve(&prelude, true);
    checker.writing_std = false;
    checker.resolve(program, false);
    checker.hierarchy(program);
    checker.bodies(program);
    checker.endless_generics(program);
    checker.locate(None);
    checker.report_holes();
    checker.locate(None);
    Ok(checker)
}

fn item_name(item: &Item) -> String {
    match item {
        Item::Format(d) => d.name.clone(),
        Item::Fn(d) => d.name.clone(),
        Item::Struct(d) => d.name.clone(),
        Item::Class(d) => d.name.clone(),
        Item::Enum(d) => d.name.clone(),
        Item::Interface(d) => d.name.clone(),
        Item::Annotation(d) => d.name.clone(),
        Item::Impl(_) | Item::Use(..) => String::new(),
    }
}

#[derive(Default)]
pub(crate) struct Checker {
    /// The types of the standard library are being read, not a program's.
    writing_std: bool,
    pub table: Table,
    pub facts: Facts,
    pub reflected: std::collections::BTreeMap<String, Reflected>,
    pub flows: crate::flow::Flows,
    pub errors: Vec<TypeError>,
    /// The members found in front of the [`PROBE`].
    pub probed: Option<std::collections::BTreeMap<String, Member>>,
    /// The module of the item being checked, empty for the root file.
    pub module: String,
    /// The item and span that errors reported from now on belong to.
    item: Option<usize>,
    pub at: Option<Span>,
    sites: Vec<(Option<usize>, Option<Span>)>,
    /// The name each item of the program declares, empty if none.
    item_names: Vec<String>,
    /// Expressions left without a type, with where they were seen.
    holes: HashMap<*const Expr, Hole>,
}

struct Hole {
    name: String,
    item: Option<usize>,
    at: Option<Span>,
}

impl Checker {
    /// Attributes pending errors to the current position, then moves to `at`.
    pub fn locate(&mut self, at: Option<Span>) {
        self.sites.resize(self.errors.len(), (self.item, self.at));
        self.at = at;
    }

    pub fn current_item(&self) -> usize {
        self.item.unwrap_or_default()
    }

    fn enter(&mut self, program: &Program, item: usize) {
        self.locate(program.spans.get(item).copied());
        self.item = Some(item);
        self.module = program.modules.get(item).cloned().unwrap_or_default();
    }

    /// Whatever passes has a type for every expression: a gap no rule
    /// explained is an error of its own.
    pub fn typed(&mut self, expr: &Expr, found: &Type, context: &str) {
        if !found.is_partial() {
            self.holes.remove(&std::ptr::from_ref(expr));
            return;
        }
        let hole = Hole {
            name: context.to_owned(),
            item: self.item,
            at: self.at,
        };
        self.holes.insert(std::ptr::from_ref(expr), hole);
    }

    /// Reports the first hole, unless another error may have caused it.
    fn report_holes(&mut self) {
        if !self.errors.is_empty() {
            return;
        }
        let holes = std::mem::take(&mut self.holes);
        let order = |h: &Hole| (h.item, h.at.map(|s| (s.start, s.end)));
        if let Some(hole) = holes.into_values().min_by_key(order) {
            (self.item, self.at) = (hole.item, hole.at);
            self.report(
                &hole.name,
                "the type of an expression here cannot be told: annotate it",
            );
        }
    }

    /// Warns when a declaration, or a member of one, is marked `@deprecated`,
    /// unless what uses it is deprecated too.
    pub fn used(&mut self, name: &str, member: Option<&str>) {
        let Some(found) = self.reflected.get(name) else {
            return;
        };
        let annotations = match member {
            None => Some(&found.own),
            Some(member) => found.members.iter().find(|m| m.0 == member).map(|m| &m.1),
        };
        let Some(mark) = annotations.and_then(|l| l.iter().find(|a| a.name == "deprecated")) else {
            return;
        };
        let what = member.map_or_else(|| name.to_owned(), |m| format!("{name}::{m}"));
        let why = match mark.args.first() {
            Some(Expr::Str(why)) => Some(why.clone()),
            _ => None,
        };
        self.warn(&what, why.as_deref());
    }

    /// `what` is deprecated and is used here.
    pub fn warn(&mut self, what: &str, why: Option<&str>) {
        let item = self.item.and_then(|i| self.item_names.get(i));
        if item
            .and_then(|n| self.reflected.get(n))
            .is_some_and(|d| d.own.iter().any(|a| a.name == "deprecated"))
        {
            return;
        }
        self.warning(match why {
            Some(why) => format!("`{what}` is deprecated: {why}"),
            None => format!("`{what}` is deprecated"),
        });
    }

    /// Something allowed here that should not stay.
    pub fn warning(&mut self, message: String) {
        let warning = crate::facts::Warning {
            module: self.module.clone(),
            span: self.at,
            message,
        };
        if !self.facts.warnings.contains(&warning) {
            self.facts.warnings.push(warning);
        }
    }

    pub fn report(&mut self, context: &str, message: impl Into<String>) {
        self.errors.push(TypeError::Invalid {
            context: context.to_owned(),
            message: message.into(),
        });
    }

    /// Registers names, so declarations can refer to each other in any order.
    fn declare(&mut self, program: &Program, prelude: bool) {
        let layouts = layouts(program);
        let mut memo = formats::Memo::with_codecs(&codecs(program));
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            let (name, kind) = match item {
                Item::Struct(d) => (&d.name, DefKind::Struct),
                Item::Class(d) => (&d.name, DefKind::Class),
                Item::Enum(d) => (&d.name, DefKind::Enum),
                Item::Interface(d) => (&d.name, DefKind::Interface),
                // An annotation is also the struct reflection hands back.
                Item::Annotation(d) => (&d.name, DefKind::Struct),
                Item::Format(d) => {
                    if self.taken(&d.name) {
                        self.errors.push(TypeError::DuplicateFormat(d.name.clone()));
                    }
                    self.table
                        .formats
                        .insert(d.name.clone(), formats::record(d, &layouts, &mut memo));
                    continue;
                }
                _ => continue,
            };
            if self.taken(name) {
                self.report(name, "a type with this name already exists");
                continue;
            }
            self.table
                .defs
                .insert(name.clone(), Def::new(kind, prelude));
        }
    }

    /// The type of a parameter of an annotation: `type` and `[]type` take the
    /// name of a declared type.
    fn annotation_type(&mut self, written: &TypeExpr) -> Type {
        match written {
            TypeExpr::Path(p) if p == &["type"] => Type::named("type"),
            TypeExpr::Slice(item) => Type::Slice(Box::new(self.annotation_type(item))),
            other => self.ty(other, &BTreeSet::new()),
        }
    }

    /// Whether `value` can be an argument of type `ty`. A nested annotation
    /// takes its own arguments, `depth` bounding one that defaults to itself.
    fn fits(&mut self, value: &Expr, ty: &Type, depth: u8) -> bool {
        match (value, ty) {
            (Expr::Array(items), Type::Slice(item)) => {
                items.iter().all(|v| self.fits(v, item, depth))
            }
            (Expr::Int(v), Type::Int(name)) => {
                name.is_none_or(|name| crate::body::fits(name, *v, false))
            }
            (Expr::Str(_), Type::Str) | (Expr::Bool(_), Type::Bool) => true,
            // Whether it is declared is asked where the annotation is written.
            (Expr::Ident(_), Type::Named(kind, _)) => kind == "type",
            (
                Expr::Unary {
                    op: UnaryOp::Neg,
                    expr,
                },
                Type::Int(name),
            ) => match &**expr {
                Expr::Int(v) => name.is_none_or(|name| crate::body::fits(name, *v, true)),
                _ => false,
            },
            (Expr::Annotation(a), Type::Named(wanted, _)) if a.name == *wanted => {
                self.used(&a.name, None);
                let Some(params) = self.table.annotations.get(&a.name).cloned() else {
                    return false;
                };
                depth < 32
                    && reflect::bind(&params, a).is_some_and(|values| {
                        values
                            .iter()
                            .zip(&params)
                            .all(|(v, p)| self.fits(v, &p.ty, depth + 1))
                    })
            }
            _ => false,
        }
    }

    /// The names a `type` argument gives that are no declared type.
    fn unknown_types(&self, value: &Expr, ty: &Type) -> Vec<String> {
        match (value, ty) {
            (Expr::Array(items), Type::Slice(item)) => items
                .iter()
                .flat_map(|v| self.unknown_types(v, item))
                .collect(),
            (Expr::Annotation(a), _) => {
                let params = self.table.annotations.get(&a.name).cloned();
                let params = params.unwrap_or_default();
                // Its own defaults are asked where it is declared.
                a.args
                    .iter()
                    .zip(&a.names)
                    .enumerate()
                    .filter_map(|(at, (v, name))| {
                        let p = match name {
                            Some(name) => params.iter().find(|p| &p.name == name)?,
                            None => params.get(at)?,
                        };
                        Some(self.unknown_types(v, &p.ty))
                    })
                    .flatten()
                    .collect()
            }
            (Expr::Ident(name), Type::Named(kind, _)) if kind == "type" => {
                let declared =
                    self.table.defs.contains_key(name) || self.table.formats.contains_key(name);
                (!declared).then(|| name.clone()).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    fn unique<'n>(&mut self, what: &str, names: impl Iterator<Item = &'n str>) {
        let mut seen = BTreeSet::new();
        for name in names {
            if name != "_" && !seen.insert(name) {
                self.report(name, format!("the {what} `{name}` is declared twice"));
            }
        }
    }

    fn taken(&self, name: &str) -> bool {
        self.table.defs.contains_key(name) || self.table.formats.contains_key(name)
    }

    /// Turns a written type into a semantic one, reporting unknown names.
    pub fn ty(&mut self, expr: &TypeExpr, generics: &BTreeSet<String>) -> Type {
        match expr {
            TypeExpr::Void => Type::Void,
            TypeExpr::Tuple(items) => {
                Type::Tuple(items.iter().map(|t| self.ty(t, generics)).collect())
            }
            TypeExpr::Ref { mutable, inner } => {
                // The one place a `Writer` is named: what `encode` writes to.
                let inner = match &**inner {
                    TypeExpr::Path(p) if p.len() == 1 && p[0] == "Writer" => Type::named("Writer"),
                    inner => self.ty(inner, generics),
                };
                Type::Ref(*mutable, Box::new(inner))
            }
            TypeExpr::Array { elem, .. } => Type::Array(Box::new(self.ty(elem, generics))),
            TypeExpr::Slice(elem) => Type::Slice(Box::new(self.ty(elem, generics))),
            TypeExpr::Optional(inner) => Type::Optional(Box::new(self.ty(inner, generics))),
            TypeExpr::Path(path) => self.named_type(&path.join("::"), &[], generics),
            TypeExpr::Generic { path, args } => {
                let args: Vec<Type> = args.iter().map(|a| self.ty(a, generics)).collect();
                self.named_type(&path.join("::"), &args, generics)
            }
        }
    }

    fn named_type(&mut self, name: &str, args: &[Type], generics: &BTreeSet<String>) -> Type {
        if !generics.contains(name) {
            self.used(name, None);
        }
        if args.is_empty() {
            if generics.contains(name) {
                return Type::Param(name.to_owned());
            }
            if let Some(n) = INTS.iter().find(|n| **n == name) {
                return Type::Int(Some(n));
            }
            if let Some(n) = FLOATS.iter().find(|n| **n == name) {
                return Type::Float(Some(n));
            }
            match name {
                "bool" => return Type::Bool,
                "str" => return Type::Str,
                "ByteView" => return Type::Slice(Box::new(Type::Int(Some("u8")))),
                _ => {}
            }
            if let Some(record) = self.table.formats.get(name) {
                return record.clone();
            }
        }
        // Values a program may hold but has no way to keep under a type.
        if !self.writing_std
            && matches!(name, "Format" | "Writer")
            && self.table.defs.get(name).is_some_and(|d| d.prelude)
        {
            self.report(name, format!("`{name}` cannot be written as a type"));
            return Type::Unknown;
        }
        match self.table.defs.get(name) {
            Some(def) if def.generics.len() == args.len() => {
                Type::Named(name.to_owned(), args.to_vec())
            }
            Some(def) => {
                let expected = def.generics.len();
                self.report(
                    name,
                    format!("takes {expected} type arguments, got {}", args.len()),
                );
                Type::Unknown
            }
            None => {
                self.errors.push(TypeError::UnknownType(name.to_owned()));
                Type::Unknown
            }
        }
    }

    fn generics(
        &mut self,
        params: &[GenericParam],
        outer: &BTreeSet<String>,
    ) -> (Vec<(String, Vec<Type>)>, BTreeSet<String>) {
        let mut scope = outer.clone();
        scope.extend(params.iter().map(|p| p.name.clone()));
        self.unique("type parameter", params.iter().map(|p| p.name.as_str()));
        let resolved = params
            .iter()
            .map(|p| {
                let bounds: Vec<Type> = p.bounds.iter().map(|b| self.ty(b, &scope)).collect();
                for bound in &bounds {
                    let interface = matches!(bound, Type::Named(n, _)
                        if self.table.defs.get(n).is_some_and(|d| d.kind == DefKind::Interface));
                    // Unresolved names were already reported.
                    if !interface && *bound != Type::Unknown {
                        self.report(&p.name, format!("bound `{bound}` is not an interface"));
                    }
                }
                (p.name.clone(), bounds)
            })
            .collect();
        (resolved, scope)
    }

    fn signature(&mut self, decl: &FnDecl, owner: &str, outer: &BTreeSet<String>) -> Sig {
        let (generics, scope) = self.generics(&decl.generics, outer);
        self.unique("parameter", decl.params.iter().map(|p| p.name.as_str()));
        let params = decl
            .params
            .iter()
            .map(|p| (p.name.clone(), self.ty(&p.ty, &scope)))
            .collect();
        let ret = self.ty(&decl.ret, &scope);
        let errors = decl
            .errors
            .iter()
            .map(|e| match self.ty(e, &scope) {
                Type::Named(name, _)
                    if self.table.defs.get(&name).map(|d| d.kind) == Some(DefKind::Enum) =>
                {
                    name
                }
                Type::Unknown => "?".to_owned(),
                other => {
                    self.report(&decl.name, format!("error type `{other}` must be an enum"));
                    "?".to_owned()
                }
            })
            .collect();
        let mut caps = Vec::new();
        for cap in &decl.caps {
            match cap {
                Expr::Call { callee, args, .. }
                    if args.len() == 1
                        && matches!(&**callee, Expr::Path(p) if p.len() == 2 && p[0] == "cap"
                            && (p[1] == "read" || p[1] == "write")) =>
                {
                    let write = matches!(&**callee, Expr::Path(p) if p[1] == "write");
                    caps.push((write, args[0].clone()));
                }
                _ => self.report(&decl.name, "expected `cap::read(x)` or `cap::write(x)`"),
            }
        }
        Sig {
            generics,
            receiver: decl.receiver,
            params,
            ret,
            errors,
            caps,
            visibility: decl.visibility,
            open: decl.open,
            is_abstract: decl.is_abstract,
            has_body: decl.body.is_some(),
            owner: owner.to_owned(),
            module: self.module.clone(),
        }
    }

    fn methods(&mut self, owner: &str, methods: &[FnDecl], outer: &BTreeSet<String>) {
        for decl in methods {
            let sig = self.signature(decl, owner, outer);
            if let Some(def) = self.table.defs.get_mut(owner)
                && def.methods.insert(decl.name.clone(), sig).is_some()
            {
                self.report(owner, format!("duplicate method `{}`", decl.name));
            }
        }
    }

    /// Fills in fields, variants, and signatures.
    fn resolve(&mut self, program: &Program, prelude: bool) {
        let none = BTreeSet::new();
        // Generic arity must be known before any type mentions these names.
        for item in &program.items {
            let (name, params) = match item {
                Item::Struct(d) => (&d.name, &d.generics),
                Item::Class(d) => (&d.name, &d.generics),
                Item::Enum(d) => (&d.name, &d.generics),
                Item::Interface(d) => (&d.name, &d.generics),
                _ => continue,
            };
            if let Some(def) = self.table.defs.get_mut(name) {
                def.generics = params
                    .iter()
                    .map(|p| (p.name.clone(), Vec::new()))
                    .collect();
            }
        }
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            match item {
                Item::Annotation(d) => {
                    self.unique("parameter", d.params.iter().map(|p| p.name.as_str()));
                    let params: Vec<AnnotationParam> = d
                        .params
                        .iter()
                        .zip(&d.defaults)
                        .map(|(p, default)| AnnotationParam {
                            name: p.name.clone(),
                            ty: self.annotation_type(&p.ty),
                            default: default.clone(),
                        })
                        .collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.fields = params
                            .iter()
                            .map(|p| Field {
                                name: p.name.clone(),
                                ty: crate::reflect::read_as(&p.ty),
                                visibility: Visibility::Public,
                                mutable: false,
                            })
                            .collect();
                    }
                    self.targets(d);
                    if d.annotations.iter().any(|a| a.name == "inherited") {
                        self.table.inherited.insert(d.name.clone());
                    }
                    if self
                        .table
                        .annotations
                        .insert(d.name.clone(), params)
                        .is_some()
                        || matches!(
                            d.name.as_str(),
                            "override"
                                | "test"
                                | "deprecated"
                                | "endian"
                                | "target"
                                | "inherited"
                                | "lazy"
                        )
                    {
                        self.report(&d.name, "duplicate annotation");
                    }
                }
                Item::Struct(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let fields = self.fields(&d.name, &d.fields, &scope);
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.fields = fields;
                    }
                }
                Item::Enum(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let variants: Vec<(String, Vec<Type>)> = d
                        .variants
                        .iter()
                        .map(|(n, ts)| (n.clone(), ts.iter().map(|t| self.ty(t, &scope)).collect()))
                        .collect();
                    let unique: BTreeSet<&String> = variants.iter().map(|v| &v.0).collect();
                    if unique.len() != variants.len() {
                        self.report(&d.name, "duplicate variant");
                    }
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.variants = variants;
                    }
                }
                Item::Class(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let fields = self.fields(&d.name, &d.fields, &scope);
                    let base = d.extends.as_ref().map(|t| self.ty(t, &scope));
                    let interfaces = d.implements.iter().map(|t| self.ty(t, &scope)).collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.fields = fields;
                        def.base = base;
                        def.interfaces = interfaces;
                        def.open = d.open || d.is_abstract;
                        def.is_abstract = d.is_abstract;
                    }
                    self.methods(&d.name, &d.methods, &scope);
                }
                Item::Interface(d) => {
                    let (generics, mut scope) = self.generics(&d.generics, &none);
                    let interfaces = d.extends.iter().map(|t| self.ty(t, &scope)).collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.interfaces = interfaces;
                    }
                    scope.insert("Self".to_owned());
                    self.methods(&d.name, &d.methods, &scope);
                }
                Item::Fn(d) => {
                    let sig = self.signature(d, "", &none);
                    if self.table.fns.insert(d.name.clone(), sig).is_some() {
                        self.errors
                            .push(TypeError::DuplicateFunction(d.name.clone()));
                    }
                }
                Item::Use(path, _) => {
                    let known = path.first().is_some_and(|p| p == "std")
                        && path
                            .last()
                            .is_some_and(|n| self.table.defs.get(n).is_some_and(|d| d.prelude));
                    if !known && !prelude {
                        self.report(
                            "use",
                            format!(
                                "cannot import `{}`: only `std` is available",
                                path.join("::")
                            ),
                        );
                    }
                }
                Item::Impl(_) | Item::Format(_) => {}
            }
        }
        // `impl` blocks come last: their targets must already be filled in.
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            let Item::Impl(d) = item else {
                continue;
            };
            let (_, scope) = self.generics(&d.generics, &none);
            let interface = d.interface.as_ref().map(|t| self.ty(t, &scope));
            let target = self.ty(&d.target, &scope);
            let Type::Named(name, _) = &target else {
                if target != Type::Unknown {
                    self.report("impl", format!("cannot add methods to `{target}`"));
                }
                continue;
            };
            if self.table.defs.get(name).is_none_or(|d| d.prelude) {
                self.report("impl", format!("cannot add methods to `{name}`"));
                continue;
            }
            if let Some(interface) = interface
                && let Some(def) = self.table.defs.get_mut(name)
            {
                def.interfaces.push(interface);
            }
            self.methods(name, &d.methods, &scope);
            // What an interface asks for is as visible as the interface.
            if d.interface.is_some()
                && let Some(def) = self.table.defs.get_mut(name)
            {
                for method in &d.methods {
                    if let Some(sig) = def.methods.get_mut(&method.name) {
                        sig.visibility = Visibility::Public;
                    }
                }
            }
        }
    }

    fn fields(
        &mut self,
        owner: &str,
        fields: &[FieldDecl],
        scope: &BTreeSet<String>,
    ) -> Vec<Field> {
        let mut seen = BTreeSet::new();
        fields
            .iter()
            .map(|f| {
                if !seen.insert(&f.name) {
                    self.report(owner, format!("duplicate field `{}`", f.name));
                }
                Field {
                    name: f.name.clone(),
                    ty: self.ty(&f.ty, scope),
                    visibility: f.visibility,
                    mutable: f.mutable,
                }
            })
            .collect()
    }

    /// Inheritance, overrides, and interface obligations.
    fn hierarchy(&mut self, program: &Program) {
        let names: Vec<String> = self
            .table
            .defs
            .iter()
            .filter(|(_, d)| !d.prelude)
            .map(|(n, _)| n.clone())
            .collect();
        // Break cycles first, so later walks terminate.
        for name in &names {
            if self.reaches(name, name, &mut BTreeSet::new()) {
                self.report(name, "inheritance cycle");
                if let Some(def) = self.table.defs.get_mut(name) {
                    def.base = None;
                    def.interfaces.clear();
                }
            }
        }
        for name in &names {
            let Some(def) = self.table.defs.get(name).cloned() else {
                continue;
            };
            let item = program.items.iter().position(|i| match i {
                Item::Struct(d) => d.name == *name,
                Item::Class(d) => d.name == *name,
                Item::Enum(d) => d.name == *name,
                _ => false,
            });
            if let Some(item) = item {
                self.enter(program, item);
            }
            if let Some(Type::Named(base, _)) = &def.base {
                let ok = self
                    .table
                    .defs
                    .get(base)
                    .is_some_and(|b| b.kind == DefKind::Class && b.open);
                if !ok {
                    self.report(name, format!("`{base}` is not an `open` class"));
                }
            }
            for interface in &def.interfaces {
                if let Type::Named(i, _) = interface
                    && i == "Eq"
                {
                    self.report(name, format!("`{i}` is built in and cannot be implemented"));
                }
                if let Type::Named(i, _) = interface
                    && self.table.defs.get(i).map(|d| d.kind) != Some(DefKind::Interface)
                {
                    self.report(name, format!("`{i}` is not an interface"));
                }
            }
            if def.kind == DefKind::Struct {
                let me = def.generics.iter().map(|g| Type::Param(g.0.clone()));
                let me = Type::Named(name.clone(), me.collect());
                if self.endless(&me, &mut Vec::new()) {
                    self.report(
                        name,
                        "a `struct` cannot contain itself: its size would be infinite; use a `class`",
                    );
                }
            }
            if def.kind == DefKind::Class {
                self.class_rules(name, &def, program);
            }
            if def.kind != DefKind::Interface {
                self.obligations(name, &def);
            }
        }
    }

    /// Whether a value of `ty` would hold another of its own inside it. What a
    /// list, a `class` or an `enum` holds is elsewhere in memory.
    fn endless(&self, ty: &Type, outer: &mut Vec<Type>) -> bool {
        match ty {
            Type::Optional(inner) => self.endless(inner, outer),
            Type::Tuple(all) => all.iter().any(|t| self.endless(t, outer)),
            Type::Named(name, args) => {
                let Some(def) = self.table.defs.get(name) else {
                    return false;
                };
                if def.kind != DefKind::Struct {
                    return false;
                }
                // The depth bound stops `S<T>` holding `S<S<T>>`.
                if outer.contains(ty) || outer.len() > 32 {
                    return true;
                }
                outer.push(ty.clone());
                let map = def.bindings(args);
                let found = def
                    .fields
                    .iter()
                    .any(|f| self.endless(&f.ty.substitute(&map), outer));
                outer.pop();
                found
            }
            _ => false,
        }
    }

    fn reaches(&self, from: &str, goal: &str, seen: &mut BTreeSet<String>) -> bool {
        let Some(def) = self.table.defs.get(from) else {
            return false;
        };
        def.base.iter().chain(&def.interfaces).any(|parent| {
            matches!(parent, Type::Named(n, _)
                if n == goal || (seen.insert(n.clone()) && self.reaches(n, goal, seen)))
        })
    }

    fn class_rules(&mut self, name: &str, def: &Def, program: &Program) {
        let inherited = def.base.clone();
        if let Some(base) = &inherited {
            for field in &def.fields {
                if self.table.field(base, &field.name).is_some() {
                    self.report(name, format!("field `{}` is already inherited", field.name));
                }
            }
        }
        let decls = program.items.iter().find_map(|i| match i {
            Item::Class(c) if c.name == name => Some(&c.methods),
            _ => None,
        });
        for decl in decls.into_iter().flatten() {
            let Some(sig) = def.methods.get(&decl.name) else {
                continue;
            };
            let overrides = decl.annotations.iter().any(|a| a.name == "override");
            let parent = inherited
                .as_ref()
                .and_then(|b| self.table.method(b, &decl.name));
            match parent {
                Some(parent) => {
                    if !overrides {
                        self.report(name, format!("`{}` needs `@override`", decl.name));
                    }
                    if !(parent.open || parent.is_abstract) {
                        self.report(name, format!("`{}` is not `open` in the base", decl.name));
                    }
                    if !same_signature(sig, &parent) {
                        self.report(
                            name,
                            format!("`{}` does not match the base signature", decl.name),
                        );
                    }
                }
                None if overrides
                    && !def
                        .interfaces
                        .iter()
                        .any(|i| self.table.method(i, &decl.name).is_some()) =>
                {
                    self.report(name, format!("`{}` overrides nothing", decl.name));
                }
                None => {}
            }
            if sig.is_abstract && (!def.is_abstract || sig.has_body) {
                self.report(
                    name,
                    format!(
                        "abstract `{}` needs an abstract class and no body",
                        decl.name
                    ),
                );
            }
        }
    }

    /// Concrete types must provide every abstract and interface method.
    fn obligations(&mut self, name: &str, def: &Def) {
        if def.is_abstract {
            return;
        }
        let args = def
            .generics
            .iter()
            .map(|(n, _)| Type::Param(n.clone()))
            .collect();
        let me = Type::Named(name.to_owned(), args);
        for parent in self.table.supertypes(&me) {
            let Type::Named(owner, owner_args) = &parent else {
                continue;
            };
            let Some(owner_def) = self.table.defs.get(owner) else {
                continue;
            };
            let mut map = owner_def.bindings(owner_args);
            map.insert("Self".to_owned(), self.table.self_type(&me, owner));
            let required: Vec<(String, Sig)> = owner_def
                .methods
                .iter()
                .filter(|(_, s)| {
                    s.is_abstract || (owner_def.kind == DefKind::Interface && !s.has_body)
                })
                .map(|(n, s)| (n.clone(), s.clone()))
                .collect();
            for (method, mut wanted) in required {
                wanted.ret = wanted.ret.substitute(&map);
                for param in &mut wanted.params {
                    param.1 = param.1.substitute(&map);
                }
                match self.table.method(&me, &method) {
                    Some(found) if found.has_body => {
                        if !same_signature(&found, &wanted) {
                            self.report(
                                name,
                                format!("`{method}` does not match `{owner}::{method}`"),
                            );
                        }
                    }
                    _ => self.report(name, format!("missing `{owner}::{method}`")),
                }
            }
        }
    }

    pub fn annotations(
        &mut self,
        context: &str,
        kind: &str,
        list: &[Annotation],
        allowed: &[&str],
    ) {
        for (at, a) in list.iter().enumerate() {
            // Reflection would only ever see the first.
            if list[..at].iter().any(|b| b.name == a.name) {
                self.report(context, format!("`@{}` is written twice", a.name));
            }
            let builtin = matches!(
                a.name.as_str(),
                "override" | "test" | "deprecated" | "endian" | "target" | "inherited" | "lazy"
            );
            if builtin {
                let args_ok = a.names.iter().all(Option::is_none)
                    && match a.name.as_str() {
                        "deprecated" => matches!(a.args.as_slice(), [] | [Expr::Str(_)]),
                        "endian" => a.args.len() == 1,
                        _ => a.args.is_empty(),
                    }
                    // The arguments of `@test` are read by `test_rules`.
                    || a.name == "test";
                if !allowed.contains(&a.name.as_str()) || !args_ok {
                    self.report(context, format!("`@{}` is not valid here", a.name));
                }
                continue;
            }
            self.used(&a.name, None);
            let Some(params) = self.table.annotations.get(&a.name).cloned() else {
                self.report(context, format!("unknown annotation `@{}`", a.name));
                continue;
            };
            if self
                .table
                .targets
                .get(&a.name)
                .is_some_and(|kinds| !kinds.iter().any(|k| k == kind))
            {
                self.report(context, format!("`@{}` cannot annotate a {kind}", a.name));
            }
            let fits = reflect::bind(&params, a).is_some_and(|values| {
                values
                    .iter()
                    .zip(&params)
                    .all(|(v, p)| self.fits(v, &p.ty, 0))
            });
            if !fits {
                self.report(context, format!("wrong arguments for `@{}`", a.name));
            }
            let values = reflect::bind(&params, a).unwrap_or_default();
            for (value, p) in values.iter().zip(&params) {
                for name in self.unknown_types(value, &p.ty) {
                    self.report(context, format!("`{name}` is not a type"));
                }
            }
        }
    }

    fn defaults(&mut self, annotation: &str) {
        let params = self.table.annotations.get(annotation).cloned();
        for p in params.unwrap_or_default() {
            let Some(value) = &p.default else { continue };
            if !self.fits(value, &p.ty, 0) {
                self.report(annotation, format!("wrong default for `{}`", p.name));
            }
            for name in self.unknown_types(value, &p.ty) {
                self.report(annotation, format!("`{name}` is not a type"));
            }
        }
    }

    /// `@test`, or `@test(args: [..])` on a function that takes `args` as
    /// `main` does. A test can only name files beside its own.
    fn test_rules(&mut self, d: &FnDecl) {
        let Some(test) = d.annotations.iter().find(|a| a.name == "test") else {
            return;
        };
        let given = match (test.args.as_slice(), test.names.as_slice()) {
            ([], _) => Some(&[] as &[Expr]),
            ([Expr::Array(items)], [Some(name)]) if name == "args" => Some(items.as_slice()),
            _ => None,
        };
        let Some(given) = given else {
            self.report(&d.name, "write `@test` or `@test(args: [\"file\", ..])`");
            return;
        };
        for path in given {
            let inside = matches!(path, Expr::Str(p) if !p.is_empty()
                && !p.starts_with(['/', '\\'])
                && !p.contains(':')
                && p.split(['/', '\\']).all(|part| part != ".."));
            if !inside {
                self.report(
                    &d.name,
                    "the files of a test are named in quotes, relative and without `..`",
                );
            }
        }
        if d.params.is_empty() != given.is_empty() {
            self.report(
                &d.name,
                "a test takes `args: []Path` exactly when `@test` names them",
            );
        }
    }

    /// `@target(field, variant)` on an annotation: where it may be written.
    fn targets(&mut self, decl: &AnnotationDecl) {
        const KINDS: [&str; 11] = [
            "annotation",
            "class",
            "enum",
            "field",
            "format",
            "function",
            "interface",
            "method",
            "param",
            "struct",
            "variant",
        ];
        let mut found = decl.annotations.iter().filter(|a| a.name == "target");
        let Some(target) = found.next() else {
            return;
        };
        if found.next().is_some() {
            self.report(&decl.name, "`@target` is written twice");
        }
        let kinds: Vec<String> = target
            .args
            .iter()
            .zip(&target.names)
            .filter_map(|(arg, name)| match (arg, name) {
                (Expr::Ident(kind), None) if KINDS.contains(&kind.as_str()) => Some(kind.clone()),
                _ => None,
            })
            .collect();
        if kinds.is_empty() || kinds.len() != target.args.len() {
            self.report(
                &decl.name,
                format!("`@target` takes some of {}", KINDS.join(", ")),
            );
        }
        self.table.targets.insert(decl.name.clone(), kinds);
    }

    fn param_annotations(&mut self, decl: &FnDecl) {
        for param in &decl.params {
            self.annotations(&param.name, "param", &param.annotations, &[]);
        }
    }

    /// The bounds of the types a declaration writes: its fields, variants,
    /// supertypes and signatures. Those in a body are asked where they are.
    fn written_bounds(&mut self, item: &Item) {
        let name = match item {
            Item::Fn(d) => &d.name,
            Item::Struct(d) => &d.name,
            Item::Class(d) => &d.name,
            Item::Enum(d) => &d.name,
            Item::Interface(d) => &d.name,
            _ => return,
        };
        let mut found: Vec<(Type, Bounds)> = Vec::new();
        let mut signature = |sig: &Sig, outer: &Bounds| {
            let mut scope = outer.clone();
            scope.extend(sig.generics.iter().cloned());
            let written = sig.generics.iter().flat_map(|g| &g.1);
            for ty in written
                .chain(sig.params.iter().map(|p| &p.1))
                .chain([&sig.ret])
            {
                found.push((ty.clone(), scope.clone()));
            }
        };
        if let Item::Fn(_) = item {
            if let Some(sig) = self.table.fns.get(name) {
                signature(sig, &Bounds::new());
            }
        } else if let Some(def) = self.table.defs.get(name) {
            let scope: Bounds = def.generics.iter().cloned().collect();
            for sig in def.methods.values() {
                signature(sig, &scope);
            }
            let written = def.generics.iter().flat_map(|g| &g.1);
            for ty in written
                .chain(def.fields.iter().map(|f| &f.ty))
                .chain(def.variants.iter().flat_map(|v| &v.1))
                .chain(&def.base)
                .chain(&def.interfaces)
            {
                found.push((ty.clone(), scope.clone()));
            }
        }
        let name = name.clone();
        for (ty, scope) in found {
            for message in self.table.unmet(&ty, &scope) {
                self.report(&name, message);
            }
        }
    }

    /// The type parameters that reach others without a call: through what a
    /// type holds, and through the methods a value can be asked for.
    fn type_flows(&mut self, item: &Item) {
        let name = match item {
            Item::Struct(d) => &d.name,
            Item::Class(d) => &d.name,
            Item::Enum(d) => &d.name,
            _ => return,
        };
        let Some(def) = self.table.defs.get(name) else {
            return;
        };
        let at = self.item.unwrap_or_default();
        let mut held: Vec<&Type> = def.fields.iter().map(|f| &f.ty).collect();
        held.extend(def.variants.iter().flat_map(|v| &v.1));
        held.extend(&def.base);
        while let Some(ty) = held.pop() {
            match ty {
                Type::Named(to, args) => {
                    if let Some(target) = self.table.defs.get(to) {
                        for ((param, _), arg) in target.generics.iter().zip(args) {
                            let open = def.generics.iter().map(|g| &g.0);
                            let to = (to.clone(), param.clone());
                            self.flows.record(name, open, &to, arg, at);
                        }
                    }
                    held.extend(args);
                }
                Type::Tuple(all) => held.extend(all),
                Type::Array(t) | Type::Slice(t) | Type::Optional(t) => held.push(t),
                _ => {}
            }
        }
        // A method that is dispatched is compiled for every type the value is
        // made with, called or not.
        let me = def.generics.iter().map(|g| Type::Param(g.0.clone()));
        let me = Type::Named(name.clone(), me.collect());
        for parent in self.table.supertypes(&me) {
            let Type::Named(owner, _) = &parent else {
                continue;
            };
            let Some(above) = self.table.defs.get(owner).filter(|_| owner != name) else {
                continue;
            };
            for (method, wanted) in &above.methods {
                let Some(own) = def.methods.get(method) else {
                    continue;
                };
                let key = format!("{name}::{method}");
                for (param, _) in &def.generics {
                    self.flows
                        .alias((name.clone(), param.clone()), (key.clone(), param.clone()));
                }
                for ((asked, _), (given, _)) in wanted.generics.iter().zip(&own.generics) {
                    let from = (format!("{owner}::{method}"), asked.clone());
                    self.flows.alias(from, (key.clone(), given.clone()));
                }
            }
        }
    }

    fn endless_generics(&mut self, program: &Program) {
        let found: Vec<(usize, String)> = self
            .flows
            .endless()
            .into_iter()
            .map(|(item, name)| (item, name.to_owned()))
            .collect();
        for (item, name) in found {
            self.enter(program, item);
            self.report(
                &name,
                "generic code would be compiled without end: it comes back to itself with a larger type",
            );
        }
    }

    fn bodies(&mut self, program: &Program) {
        let layouts = layouts(program);
        let codecs = codecs(program);
        for (index, item) in program.items.iter().enumerate() {
            self.enter(program, index);
            self.written_bounds(item);
            self.type_flows(item);
            match item {
                Item::Format(d) => {
                    if let Some(base) = &d.extends {
                        self.used(base, None);
                    }
                    self.annotations(&d.name, "format", &d.annotations, &["deprecated", "endian"]);
                    if let Some(layout) = &d.layout {
                        self.layout_annotations(&layout.fields);
                    }
                    formats::check_format(d, &layouts, &codecs, &mut self.errors);
                }
                Item::Fn(d) => {
                    self.annotations(&d.name, "function", &d.annotations, &["test", "deprecated"]);
                    self.test_rules(d);
                    self.param_annotations(d);
                    let Some(sig) = self.table.fns.get(&d.name).cloned() else {
                        continue;
                    };
                    if d.body.is_none() {
                        self.report(&d.name, "a function needs a body");
                    }
                    Body::check(self, d, &sig, None);
                }
                Item::Struct(d) => {
                    self.annotations(&d.name, "struct", &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                }
                Item::Enum(d) => {
                    self.annotations(&d.name, "enum", &d.annotations, &["deprecated"]);
                    for (variant, list) in d.variants.iter().zip(&d.variant_annotations) {
                        self.annotations(&variant.0, "variant", list, &["deprecated"]);
                    }
                }
                Item::Class(d) => {
                    self.annotations(&d.name, "class", &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Interface(d) => {
                    self.annotations(&d.name, "interface", &d.annotations, &["deprecated"]);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Impl(d) => {
                    if let TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } = &d.target {
                        self.method_bodies(&p.join("::"), &d.methods);
                    }
                }
                Item::Annotation(d) => {
                    // `@target` is read where the declaration is collected.
                    let rest: Vec<Annotation> = d
                        .annotations
                        .iter()
                        .filter(|a| a.name != "target")
                        .cloned()
                        .collect();
                    self.annotations(&d.name, "annotation", &rest, &["deprecated", "inherited"]);
                    self.defaults(&d.name);
                }
                Item::Use(..) => {}
            }
        }
    }

    fn field_annotations(&mut self, fields: &[FieldDecl]) {
        for field in fields {
            self.annotations(&field.name, "field", &field.annotations, &["deprecated"]);
        }
    }

    fn layout_annotations(&mut self, fields: &[LayoutField]) {
        for field in fields {
            let allowed = &["deprecated", "lazy"];
            self.annotations(&field.name, "field", &field.annotations, allowed);
            self.spec_annotations(&field.spec);
        }
    }

    fn spec_annotations(&mut self, spec: &FieldSpec) {
        match spec {
            FieldSpec::Struct { fields } | FieldSpec::Chunk { fields, .. } => {
                self.layout_annotations(fields);
            }
            FieldSpec::Array { elem, .. } => self.spec_annotations(elem),
            FieldSpec::Repeat { inner, .. } => self.spec_annotations(inner),
            FieldSpec::Via { input, .. } => self.spec_annotations(input),
            FieldSpec::Match { arms, .. } => {
                for (_, arm) in arms {
                    self.spec_annotations(arm);
                }
            }
            FieldSpec::Typed { .. } | FieldSpec::Bits { .. } | FieldSpec::Value(_) => {}
        }
    }

    fn method_bodies(&mut self, owner: &str, methods: &[FnDecl]) {
        for decl in methods {
            self.annotations(
                &decl.name,
                "method",
                &decl.annotations,
                &["override", "deprecated"],
            );
            self.param_annotations(decl);
            let Some(def) = self.table.defs.get(owner) else {
                continue;
            };
            let Some(sig) = def.methods.get(&decl.name).cloned() else {
                continue;
            };
            let may_omit = def.kind == DefKind::Interface || sig.is_abstract;
            if !sig.has_body && !may_omit {
                self.report(owner, format!("`{}` has no body", decl.name));
                continue;
            }
            let Some(def) = self.table.defs.get(owner) else {
                continue;
            };
            let args = def
                .generics
                .iter()
                .map(|(n, _)| Type::Param(n.clone()))
                .collect();
            let me = if def.kind == DefKind::Interface {
                Type::Param("Self".to_owned())
            } else {
                Type::Named(owner.to_owned(), args)
            };
            Body::check(self, decl, &sig, Some((owner, me)));
        }
    }
}

/// Classes without state that implement `Codec<T>` for a plain `T`.
fn codecs(program: &Program) -> formats::Codecs {
    program
        .items
        .iter()
        .filter_map(|item| {
            let Item::Class(d) = item else {
                return None;
            };
            if !d.fields.is_empty() || !d.generics.is_empty() || d.is_abstract {
                return None;
            }
            let decoded = d.implements.iter().find_map(|i| match i {
                TypeExpr::Generic { path, args } if path.join("::") == "Codec" => args.first(),
                _ => None,
            })?;
            Some((d.name.clone(), formats::plain(decoded)?))
        })
        .collect()
}

fn layouts(program: &Program) -> formats::Formats<'_> {
    program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Format(f) => Some((f.name.as_str(), f)),
            _ => None,
        })
        .collect()
}

fn same_signature(a: &Sig, b: &Sig) -> bool {
    a.receiver == b.receiver
        && a.ret == b.ret
        && a.params.len() == b.params.len()
        && a.params.iter().zip(&b.params).all(|(x, y)| x.1 == y.1)
        && a.errors.iter().all(|e| b.errors.contains(e))
        // Callers only see `b`, so `a` may not demand capabilities `b` does not.
        && a.caps.iter().all(|cap| {
            b.caps.contains(cap) && a.params.iter().map(|p| &p.0).eq(b.params.iter().map(|p| &p.0))
        })
        && (a.visibility == b.visibility || b.visibility == Visibility::Default)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
