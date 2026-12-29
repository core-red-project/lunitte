//! Collects declarations, validates their relationships, then checks bodies.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::body::Body;
use crate::facts::Facts;
use crate::formats;
use crate::reflect::{self, Reflected};
use crate::types::{Def, DefKind, FLOATS, Field, INTS, Sig, Table, Type};
use lunitte_syntax::ast::{
    Annotation, Expr, FieldDecl, FieldSpec, FnDecl, GenericParam, Item, LayoutField, Program,
    TypeExpr, Visibility,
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
    MissingCapability { function: String, required: String },
    TryWithoutErrorSpec { function: String },
    InvalidVerifyAlgorithm(String),
    UnknownType(String),
    UnknownField { format: String, name: String },
    NonConstantSignature(String),
    UnsupportedCall(String),
    Invalid { context: String, message: String },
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
    let prelude = lex(PRELUDE)
        .map_err(|e| e.to_string())
        .and_then(|t| parse(&t).map_err(|e| e.to_string()));
    let prelude = match prelude {
        Ok(prelude) => prelude,
        Err(message) => {
            return Err(vec![Diagnostic {
                module: "std".to_owned(),
                span: None,
                error: TypeError::Invalid {
                    context: "std".to_owned(),
                    message,
                },
            }]);
        }
    };

    let mut checker = Checker::default();
    checker.declare(&prelude, true);
    checker.declare(program, false);
    checker.resolve(&prelude, true);
    checker.resolve(program, false);
    checker.hierarchy(program);
    checker.reflected = reflect::collect(program);
    checker.bodies(program);
    checker.locate(None);
    checker.report_holes();
    checker.locate(None);
    if checker.errors.is_empty() {
        return Ok(checker.facts);
    }
    let sites = checker.sites;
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

#[derive(Default)]
pub(crate) struct Checker {
    pub table: Table,
    pub facts: Facts,
    pub reflected: std::collections::BTreeMap<String, Reflected>,
    pub errors: Vec<TypeError>,
    /// The module of the item being checked, empty for the root file.
    pub module: String,
    /// The item and span that errors reported from now on belong to.
    item: Option<usize>,
    pub at: Option<Span>,
    sites: Vec<(Option<usize>, Option<Span>)>,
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

    fn taken(&self, name: &str) -> bool {
        self.table.defs.contains_key(name) || self.table.formats.contains_key(name)
    }

    /// Turns a written type into a semantic one, reporting unknown names.
    pub fn ty(&mut self, expr: &TypeExpr, generics: &BTreeSet<String>) -> Type {
        match expr {
            TypeExpr::Void => Type::Void,
            TypeExpr::Ref { mutable, inner } => {
                Type::Ref(*mutable, Box::new(self.ty(inner, generics)))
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
        let resolved = params
            .iter()
            .map(|p| {
                let bounds: Vec<Type> = p.bounds.iter().map(|b| self.ty(b, &scope)).collect();
                for bound in &bounds {
                    let interface = matches!(bound, Type::Named(n, _)
                        if self.table.defs.get(n).is_some_and(|d| d.kind == DefKind::Interface));
                    // Unresolved names were already reported; forward ones are checked later.
                    let pending = matches!(bound, Type::Unknown | Type::Named(..));
                    if !interface && !pending {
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
                    let params: Vec<Type> =
                        d.params.iter().map(|p| self.ty(&p.ty, &none)).collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.fields = d
                            .params
                            .iter()
                            .zip(&params)
                            .map(|(p, ty)| Field {
                                name: p.name.clone(),
                                ty: ty.clone(),
                                visibility: Visibility::Public,
                                mutable: false,
                            })
                            .collect();
                    }
                    if self
                        .table
                        .annotations
                        .insert(d.name.clone(), params)
                        .is_some()
                        || matches!(
                            d.name.as_str(),
                            "override" | "test" | "deprecated" | "endian"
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
                    && self.table.defs.get(i).map(|d| d.kind) != Some(DefKind::Interface)
                {
                    self.report(name, format!("`{i}` is not an interface"));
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
            map.insert("Self".to_owned(), me.clone());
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

    pub fn annotations(&mut self, context: &str, list: &[Annotation], allowed: &[&str]) {
        for a in list {
            let builtin = matches!(
                a.name.as_str(),
                "override" | "test" | "deprecated" | "endian"
            );
            if builtin {
                let args_ok = match a.name.as_str() {
                    "deprecated" => matches!(a.args.as_slice(), [] | [Expr::Str(_)]),
                    _ => a.args.is_empty(),
                };
                if !allowed.contains(&a.name.as_str()) || !args_ok {
                    self.report(context, format!("`@{}` is not valid here", a.name));
                }
                continue;
            }
            let Some(params) = self.table.annotations.get(&a.name).cloned() else {
                self.report(context, format!("unknown annotation `@{}`", a.name));
                continue;
            };
            let fits = params.len() == a.args.len()
                && a.args.iter().zip(&params).all(|(arg, ty)| match (arg, ty) {
                    (Expr::Int(v), Type::Int(name)) => {
                        name.is_none_or(|name| crate::body::fits(name, *v, false))
                    }
                    (Expr::Str(_), Type::Str) | (Expr::Bool(_), Type::Bool) => true,
                    _ => false,
                });
            if !fits {
                self.report(context, format!("wrong arguments for `@{}`", a.name));
            }
        }
    }

    fn bodies(&mut self, program: &Program) {
        let layouts = layouts(program);
        let codecs = codecs(program);
        for (index, item) in program.items.iter().enumerate() {
            self.enter(program, index);
            match item {
                Item::Format(d) => {
                    if let Some(layout) = &d.layout {
                        self.layout_annotations(&layout.fields);
                    }
                    formats::check_format(d, &layouts, &codecs, &mut self.errors);
                }
                Item::Fn(d) => {
                    let allowed: &[&str] = if d.params.is_empty() {
                        &["test", "deprecated"]
                    } else {
                        &["deprecated"]
                    };
                    self.annotations(&d.name, &d.annotations, allowed);
                    let Some(sig) = self.table.fns.get(&d.name).cloned() else {
                        continue;
                    };
                    if d.body.is_none() {
                        self.report(&d.name, "a function needs a body");
                    }
                    Body::check(self, d, &sig, None);
                }
                Item::Struct(d) => {
                    self.annotations(&d.name, &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                }
                Item::Enum(d) => self.annotations(&d.name, &d.annotations, &["deprecated"]),
                Item::Class(d) => {
                    self.annotations(&d.name, &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Interface(d) => {
                    self.annotations(&d.name, &d.annotations, &["deprecated"]);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Impl(d) => {
                    if let TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } = &d.target {
                        self.method_bodies(&p.join("::"), &d.methods);
                    }
                }
                Item::Use(..) | Item::Annotation(_) => {}
            }
        }
    }

    fn field_annotations(&mut self, fields: &[FieldDecl]) {
        for field in fields {
            self.annotations(&field.name, &field.annotations, &["deprecated"]);
        }
    }

    fn layout_annotations(&mut self, fields: &[LayoutField]) {
        for field in fields {
            self.annotations(&field.name, &field.annotations, &["deprecated"]);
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
            self.annotations(&decl.name, &decl.annotations, &["override", "deprecated"]);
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
