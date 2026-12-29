//! Type, mutability, capability, and error checking inside function bodies.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::checker::{Checker, TypeError};
use crate::exhaustive::{Pat, exhaustive};
use crate::reflect::Reflect;
use crate::types::{DefKind, Sig, Type};
use lunitte_core::PrimitiveType;
use lunitte_syntax::ast::{
    Annotation, BinaryOp, Block, Expr, FnDecl, MatchArm, Receiver, Stmt, TypeExpr, UnaryOp,
    Visibility,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Body<'c> {
    checker: &'c mut Checker,
    name: String,
    ret: Type,
    errors: Vec<String>,
    /// `(is_write, target)` capabilities this function declares.
    caps: BTreeSet<(bool, String)>,
    owner: Option<(String, Type)>,
    generics: BTreeMap<String, Vec<Type>>,
    scopes: Vec<BTreeMap<String, (Type, bool)>>,
    loops: usize,
}

/// A stable spelling for the things a capability can name.
fn place_key(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name) => Some(name.clone()),
        Expr::Str(s) => Some(format!("\"{s}\"")),
        Expr::Field { target, field } => Some(format!("{}.{field}", place_key(target)?)),
        Expr::Index { target, index } => match &**index {
            Expr::Int(i) => Some(format!("{}[{i}]", place_key(target)?)),
            _ => None,
        },
        _ => None,
    }
}

/// Rewrites a callee's `with` target in terms of the caller's arguments.
fn rebase(expr: &Expr, args: &BTreeMap<&str, &Expr>) -> Option<String> {
    match expr {
        Expr::Ident(name) => place_key(args.get(name.as_str()).copied().unwrap_or(expr)),
        Expr::Str(_) => place_key(expr),
        Expr::Field { target, field } => Some(format!("{}.{field}", rebase(target, args)?)),
        Expr::Index { target, index } => match &**index {
            Expr::Int(i) => Some(format!("{}[{i}]", rebase(target, args)?)),
            _ => None,
        },
        _ => None,
    }
}

fn root(expr: &Expr) -> String {
    match expr {
        Expr::Ident(name) => name.clone(),
        Expr::Field { target, .. } | Expr::Index { target, .. } => root(target),
        _ => "value".to_owned(),
    }
}

fn leaves(stmt: &Stmt) -> bool {
    let block = |b: &Block| b.stmts.iter().any(leaves);
    match stmt {
        Stmt::Return(_) => true,
        Stmt::Block(b) => block(b),
        Stmt::If {
            then_branch,
            else_branch: Some(other),
            ..
        } => block(then_branch) && block(other),
        Stmt::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| leaves(&a.body)),
        Stmt::While { cond, body } => *cond == Expr::Bool(true) && !breaks(body),
        _ => false,
    }
}

fn breaks(block: &Block) -> bool {
    block.stmts.iter().any(|s| match s {
        Stmt::Break => true,
        Stmt::Block(b) => breaks(b),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => breaks(then_branch) || else_branch.as_ref().is_some_and(breaks),
        Stmt::Match { arms, .. } => arms.iter().any(|a| {
            breaks(&Block {
                stmts: vec![a.body.clone()],
                spans: Vec::new(),
            })
        }),
        _ => false,
    })
}

impl<'c> Body<'c> {
    pub fn check(checker: &'c mut Checker, decl: &FnDecl, sig: &Sig, owner: Option<(&str, Type)>) {
        let Some(body) = &decl.body else {
            return;
        };
        let mut generics: BTreeMap<String, Vec<Type>> = sig.generics.iter().cloned().collect();
        if let Some((name, me)) = &owner {
            if let Some(def) = checker.table.defs.get(*name) {
                generics.extend(def.generics.iter().cloned());
            }
            if let Type::Param(p) = me {
                generics.insert(p.clone(), vec![Type::named(name)]);
            }
        }
        let mut scope = BTreeMap::new();
        if let (Some(receiver), Some((_, me))) = (sig.receiver, &owner) {
            let ty = match receiver {
                Receiver::Value => me.clone(),
                Receiver::Ref => Type::Ref(false, Box::new(me.clone())),
                Receiver::RefMut => Type::Ref(true, Box::new(me.clone())),
            };
            scope.insert("self".to_owned(), (ty, false));
        }
        for (name, ty) in &sig.params {
            scope.insert(name.clone(), (ty.clone(), false));
        }
        let mut this = Self {
            name: decl.name.clone(),
            ret: sig.ret.clone(),
            errors: sig.errors.clone(),
            caps: sig
                .caps
                .iter()
                .filter_map(|(w, e)| Some((*w, place_key(e)?)))
                .collect(),
            owner: owner.map(|(n, t)| (n.to_owned(), t)),
            generics,
            scopes: vec![scope],
            loops: 0,
            checker,
        };
        this.block(body);
        if this.ret != Type::Void && !body.stmts.iter().any(leaves) {
            this.report("not every path returns a value");
        }
    }

    fn report(&mut self, message: impl Into<String>) {
        self.checker.report(&self.name, message);
    }

    fn lookup(&self, name: &str) -> Option<&(Type, bool)> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn is_capability_root(&self, name: &str) -> bool {
        self.caps
            .iter()
            .any(|(_, key)| key.split(['.', '[']).next() == Some(name))
    }

    fn bind(&mut self, name: &str, ty: Type, mutable: bool) {
        // A literal that got this far is stored as `i64` or `f64`; left open,
        // the name would pass for any width.
        let ty = settle(ty);
        // Otherwise a new value would inherit the parameter's capability.
        if self.is_capability_root(name) {
            self.report(format!(
                "`{name}` is a capability target and cannot be rebound"
            ));
        }
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_owned(), (ty, mutable));
        }
    }

    fn resolve(&mut self, ty: &TypeExpr) -> Type {
        let names = self.generics.keys().cloned().collect();
        self.checker.ty(ty, &names)
    }

    /// The type read off the wire: multi-byte numbers must name a byte order.
    fn wire_type(&mut self, ty: &TypeExpr) -> Type {
        let path = match ty {
            TypeExpr::Array { len, elem } => {
                let found = self.expr(len, None);
                if !matches!(found, Type::Int(_) | Type::Unknown) {
                    self.report(format!("a length is an integer, not `{found}`"));
                }
                return Type::Array(Box::new(self.wire_type(elem)));
            }
            TypeExpr::Path(path) => path,
            _ => {
                self.report("a cursor reads primitives, `format`s, and `[n]` of them");
                return Type::Unknown;
            }
        };
        let name = path.join("::");
        // Every `format` primitive can be read, not only the ones code can name.
        if let Some(primitive) = PrimitiveType::from_name(&name) {
            return crate::formats::primitive_type(primitive);
        }
        let found = self.resolve(ty);
        if matches!(found, Type::Int(Some(n)) | Type::Float(Some(n)) if n != "u8" && n != "i8") {
            self.report(format!(
                "`{name}` needs a byte order: `{name}le` or `{name}be`"
            ));
        }
        found
    }

    fn block(&mut self, block: &Block) {
        self.scopes.push(BTreeMap::new());
        let outer = self.checker.at;
        for (i, stmt) in block.stmts.iter().enumerate() {
            self.checker.locate(block.spans.get(i).copied().or(outer));
            self.stmt(stmt);
        }
        self.checker.locate(outer);
        self.scopes.pop();
    }

    fn mismatch(&mut self, expected: &Type, found: &Type) {
        let hint = if matches!(found, Type::Fallible(..)) {
            " (handle the error with `try` or `match`)"
        } else {
            ""
        };
        self.report(format!("expected `{expected}`, found `{found}`{hint}"));
    }

    /// Checks `expr` against a required type.
    fn expect(&mut self, expr: &Expr, expected: &Type) {
        let found = self.expr(expr, Some(expected));
        if !self.checker.table.assignable(&found, expected) {
            self.mismatch(expected, &found);
        }
    }

    /// A value assigned to a `&mut` of a scalar goes into what it refers to;
    /// another reference takes its place.
    fn assign(&mut self, target: &Expr, ty: &Type, value: &Expr) {
        let scalar = |t: &Type| match t {
            Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str => true,
            Type::Slice(e) => **e == Type::Int(Some("u8")),
            _ => false,
        };
        match ty {
            Type::Ref(true, inner)
                if scalar(inner)
                    && !matches!(value, Expr::Unary { op, .. }
                    if matches!(op, UnaryOp::Ref | UnaryOp::RefMut)) =>
            {
                let found = self.expr(value, Some(inner));
                if let Type::Ref(..) = found {
                    if !self.checker.table.assignable(&found, ty) {
                        self.mismatch(ty, &found);
                    }
                } else {
                    self.checker.facts.write_through(target);
                    if !self.checker.table.assignable(&found, inner) {
                        self.mismatch(inner, &found);
                    }
                }
            }
            _ => self.expect(value, ty),
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let before = self.checker.errors.len();
                let ty = if let Some(ty) = ty {
                    let ty = self.resolve(ty);
                    self.expect(value, &ty);
                    ty
                } else {
                    match self.expr(value, None) {
                        // Unsuffixed literals settle on the widest common types.
                        Type::Int(None) => Type::Int(Some("i64")),
                        Type::Float(None) => Type::Float(Some("f64")),
                        found @ (Type::Void | Type::Fallible(..)) => {
                            self.report(format!(
                                "cannot bind `{name}` to `{found}`; use `try` or `match`"
                            ));
                            Type::Unknown
                        }
                        Type::Optional(inner) if *inner == Type::Unknown => {
                            self.report(format!("`{name}` needs a type annotation"));
                            Type::Unknown
                        }
                        found if found.is_partial() && self.checker.errors.len() == before => {
                            self.report(format!("`{name}` needs a type annotation"));
                            Type::Unknown
                        }
                        found => found,
                    }
                };
                self.bind(name, ty, *mutable);
            }
            Stmt::Assign { target, value } => {
                let ty = self.expr(target, None);
                if !matches!(
                    target,
                    Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. }
                ) {
                    self.report("cannot assign to this expression");
                } else if !self.assignable_place(target) {
                    self.checker
                        .errors
                        .push(TypeError::ImmutableMutation(root(target)));
                }
                if self.is_capability_root(&root(target)) {
                    let name = root(target);
                    self.report(format!("`{name}` is a capability target and cannot change"));
                }
                self.assign(target, &ty, value);
            }
            // `defer` runs on the way out and drops the error, by design.
            Stmt::Defer(expr) => {
                self.expr(expr, None);
            }
            Stmt::Expr(expr) => {
                if let found @ Type::Fallible(..) = self.expr(expr, None) {
                    self.report(format!("unhandled error from `{found}`"));
                }
            }
            Stmt::Emit(expr) => {
                if let found @ (Type::Void | Type::Fallible(..)) = self.expr(expr, None) {
                    self.report(format!("cannot emit `{found}`"));
                }
            }
            Stmt::Return(value) => self.ret_stmt(value.as_ref()),
            Stmt::Block(block) => self.block(block),
            Stmt::Break | Stmt::Continue => {
                if self.loops == 0 {
                    self.report("`break` and `continue` only work inside a loop");
                }
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expect(cond, &Type::Bool);
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.block(other);
                }
            }
            Stmt::While { cond, body } => {
                self.expect(cond, &Type::Bool);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
            }
            Stmt::For {
                binding,
                ty,
                iter,
                body,
            } => {
                let ty = ty.as_ref().map(|t| self.resolve(t));
                let item = self.iterate(iter, ty.as_ref());
                let item = match ty {
                    Some(ty) => {
                        if !self.checker.table.assignable(&item, &ty) {
                            self.mismatch(&ty, &item);
                        }
                        ty
                    }
                    None => item,
                };
                self.scopes.push(BTreeMap::new());
                self.bind(binding, item, false);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scopes.pop();
            }
            Stmt::Match { scrutinee, arms } => self.match_stmt(scrutinee, arms),
        }
    }

    fn ret_stmt(&mut self, value: Option<&Expr>) {
        let ret = self.ret.clone();
        let Some(value) = value else {
            if ret != Type::Void {
                self.mismatch(&ret, &Type::Void);
            }
            return;
        };
        if let Expr::Call { callee, args, .. } = value
            && let Expr::Ident(n) = &**callee
            && (n == "Err" || n == "Ok")
            && let [arg] = args.as_slice()
        {
            if n == "Ok" {
                self.expect(arg, &ret);
            } else {
                let found = self.expr(arg, None);
                let listed = match found.peeled() {
                    Type::Named(e, _) => self.errors.contains(e),
                    Type::ErrorSet(all) => all.iter().all(|e| self.errors.contains(e)),
                    _ => false,
                };
                if !listed && found != Type::Unknown {
                    self.report(format!("`{found}` is not in the `!` list of this function"));
                }
            }
            return;
        }
        self.expect(value, &ret);
    }

    fn iterate(&mut self, iter: &Expr, wanted: Option<&Type>) -> Type {
        let (inner, tried) = match iter {
            Expr::Try(inner) => (&**inner, true),
            other => (other, false),
        };
        if let Expr::Range { start, end, .. } = inner {
            return settle(self.bounds(start, end, wanted));
        }
        let mut found = self.expr(inner, None);
        if let Type::Fallible(ok, errors) = found.clone()
            && tried
        {
            self.propagate(&errors);
            found = *ok;
        }
        if tried {
            self.checker.facts.record(iter, &found, None);
        }
        match found.peeled() {
            Type::Slice(item) | Type::Array(item) => (**item).clone(),
            Type::Named(n, _) if n == "Stream" => {
                if tried {
                    self.propagate(&["IoError".to_owned()]);
                } else {
                    self.report("reading a stream can fail: iterate with `for … in try`");
                }
                Type::Slice(Box::new(Type::Int(Some("u8"))))
            }
            Type::Unknown => Type::Unknown,
            _ => {
                self.report(format!("cannot iterate over `{found}`"));
                Type::Unknown
            }
        }
    }

    fn propagate(&mut self, errors: &[String]) {
        if self.errors.is_empty() {
            self.checker.errors.push(TypeError::TryWithoutErrorSpec {
                function: self.name.clone(),
            });
            return;
        }
        for error in errors {
            if !self.errors.contains(error) {
                self.report(format!(
                    "`try` can raise `{error}`, which is not in the `!` list"
                ));
            }
        }
    }

    fn assignable_place(&mut self, expr: &Expr) -> bool {
        match expr {
            Expr::Ident(name) => self
                .lookup(name)
                .is_some_and(|(t, mutable)| *mutable || matches!(t, Type::Ref(true, _))),
            Expr::Field { target, field } => {
                let owner = self.expr(target, None);
                let field_mutable = self
                    .checker
                    .table
                    .field(owner.peeled(), field)
                    .is_none_or(|(_, f)| f.mutable);
                field_mutable && self.through(target, &owner)
            }
            Expr::Index { target, .. } => {
                let owner = self.expr(target, None);
                self.through(target, &owner)
            }
            _ => false,
        }
    }

    /// Whether the value behind `expr` may be changed.
    fn through(&mut self, expr: &Expr, ty: &Type) -> bool {
        match ty {
            Type::Ref(mutable, _) => *mutable,
            _ => match expr {
                Expr::Ident(name) => self.lookup(name).is_some_and(|(_, m)| *m),
                Expr::Field { .. } | Expr::Index { .. } => self.assignable_place(expr),
                // A freshly returned value has no other observer.
                _ => true,
            },
        }
    }

    /// `declared` is the module a method comes from; fields come from the
    /// module of their type.
    fn visible(
        &mut self,
        owner: &str,
        visibility: Visibility,
        member: &str,
        declared: Option<&str>,
    ) {
        let Some(def) = self.checker.table.defs.get(owner) else {
            return;
        };
        if def.prelude || visibility == Visibility::Public {
            return;
        }
        let allowed = match def.kind {
            DefKind::Class => {
                let here = self.owner.as_ref().map(|(n, t)| (n.as_str(), t));
                match (here, visibility) {
                    (Some((n, _)), _) if n == owner => true,
                    (Some((_, me)), Visibility::Protected) => {
                        self.checker.table.chain(me).iter().any(|(n, _)| n == owner)
                    }
                    _ => false,
                }
            }
            DefKind::Struct => {
                let home = owner.rsplit_once("::").map_or("", |p| p.0);
                declared.unwrap_or(home) == self.checker.module
            }
            _ => true,
        };
        if !allowed {
            self.report(format!("`{owner}.{member}` is not visible here"));
        }
    }

    fn field_type(&mut self, target: &Type, field: &str) -> Type {
        let target = target.peeled();
        match target {
            Type::Unknown => return Type::Unknown,
            Type::Record(fields) => {
                if let Some((_, t)) = fields.iter().find(|(n, _)| n == field) {
                    return t.clone();
                }
            }
            _ => {
                if let Some((owner, found)) = self.checker.table.field(target, field) {
                    self.visible(&owner, found.visibility, field, None);
                    return found.ty;
                }
            }
        }
        self.report(format!("`{target}` has no field `{field}`"));
        Type::Unknown
    }

    fn expr(&mut self, expr: &Expr, expected: Option<&Type>) -> Type {
        let found = self.infer(expr, expected);
        self.checker.facts.record(expr, &found, expected);
        if let Some(expected) = expected {
            let bare = |mut ty: &Type| {
                while let Type::Ref(_, inner) | Type::Optional(inner) = ty {
                    ty = inner;
                }
                ty.clone()
            };
            let kind = |ty: &Type| match bare(ty) {
                Type::Named(name, _) => self.checker.table.defs.get(&name).map(|d| d.kind),
                _ => None,
            };
            if kind(expected) == Some(DefKind::Interface)
                && matches!(kind(&found), Some(DefKind::Struct | DefKind::Enum))
            {
                self.checker.facts.use_as_interface(expr, bare(expected));
            }
        }
        self.checker.typed(expr, &found, &self.name);
        found
    }

    fn infer(&mut self, expr: &Expr, expected: Option<&Type>) -> Type {
        match expr {
            Expr::Int(v) => self.literal(*v, false, expected),
            Expr::Float(_) => match expected.map(Type::peeled) {
                Some(t @ Type::Float(Some(_))) => t.clone(),
                _ => Type::Float(None),
            },
            Expr::Str(_) => Type::Str,
            Expr::Bytes(_) => Type::Slice(Box::new(Type::Int(Some("u8")))),
            Expr::Bool(_) => Type::Bool,
            Expr::Wildcard => {
                self.report("`_` is only a pattern");
                Type::Unknown
            }
            Expr::Ident(name) => self.ident(name, expected),
            Expr::Path(path) => self.path(path, expected),
            Expr::Field { target, field } => {
                let owner = self.expr(target, None);
                self.field_type(&owner, field)
            }
            Expr::Call {
                callee,
                turbofish,
                args,
            } => {
                let reads = matches!(&**callee, Expr::Field { field, .. }
                    if field == "read" || field == "peek");
                let turbofish: Vec<Type> = turbofish
                    .iter()
                    .map(|t| {
                        if reads {
                            self.wire_type(t)
                        } else {
                            self.resolve(t)
                        }
                    })
                    .collect();
                self.call(callee, &turbofish, args, expected)
            }
            Expr::Index { target, index } => self.index(target, index),
            Expr::Range { start, end, .. } => {
                self.bounds(start, end, None);
                Type::Unknown
            }
            Expr::Try(inner) => match self.expr(inner, None) {
                Type::Fallible(ok, errors) => {
                    self.propagate(&errors);
                    *ok
                }
                found => {
                    if found != Type::Unknown {
                        self.report(format!("`try` on `{found}`, which cannot fail"));
                    }
                    found
                }
            },
            Expr::As { expr, ty } => {
                let to = self.resolve(ty);
                // A literal takes the target's width: it may not fit `i64`.
                let hint = matches!(**expr, Expr::Int(_)).then_some(&to);
                let from = self.expr(expr, hint);
                let ok = (from.is_numeric() || from == Type::Unknown)
                    && (to.is_numeric() || to == Type::Unknown);
                if !ok {
                    self.report(format!("cannot cast `{from}` to `{to}`"));
                }
                to
            }
            Expr::Unary { op, expr } => self.unary(*op, expr, expected),
            Expr::Binary { op, left, right } => self.binary(*op, left, right, expected),
            Expr::Tuple(items) => {
                let wanted = match expected {
                    Some(Type::Tuple(t)) if t.len() == items.len() => t.clone(),
                    _ => Vec::new(),
                };
                Type::Tuple(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, e)| self.expr(e, wanted.get(i)))
                        .collect(),
                )
            }
            Expr::Array(items) => {
                let mut item = match expected {
                    Some(Type::Slice(t) | Type::Array(t)) => (**t).clone(),
                    _ => Type::Unknown,
                };
                for e in items {
                    if item == Type::Unknown {
                        item = self.expr(e, None);
                    } else {
                        self.expect(e, &item);
                    }
                }
                Type::Array(Box::new(item))
            }
            Expr::StructLit { name, fields } => {
                self.construct(name.as_deref().unwrap_or(""), fields, expected)
            }
            Expr::Inspect { target, clauses } => {
                self.expr(target, None);
                for clause in clauses {
                    let Some(format) = &clause.using_format else {
                        continue;
                    };
                    match self.checker.table.formats.get(format) {
                        Some(record) => {
                            let record = record.clone();
                            self.checker.facts.declare_format(format, record);
                        }
                        None => self
                            .checker
                            .errors
                            .push(TypeError::UnknownFormat(format.clone())),
                    }
                }
                Type::named("InspectReport")
            }
            Expr::InspectAs { target, format } => {
                self.expect(target, &Type::named("File"));
                let Some(record) = self.checker.table.formats.get(format).cloned() else {
                    self.checker
                        .errors
                        .push(TypeError::UnknownFormat(format.clone()));
                    return Type::Unknown;
                };
                Type::Fallible(
                    Box::new(record),
                    vec!["FormatError".to_owned(), "IoError".to_owned()],
                )
            }
        }
    }

    /// The one integer type of the bounds of a range.
    fn bounds(&mut self, start: &Expr, end: &Expr, wanted: Option<&Type>) -> Type {
        let mut found = self.expr(start, wanted);
        // In `0..n` the bound with a type decides it.
        if found == Type::Int(None) {
            let other = self.expr(end, wanted);
            if matches!(other.peeled(), Type::Int(Some(_))) {
                found = self.expr(start, Some(other.peeled()));
            }
        }
        self.expect(end, &found);
        if !matches!(found.peeled(), Type::Int(_) | Type::Unknown) {
            self.report(format!("a range is over integers, not `{found}`"));
        }
        found.peeled().clone()
    }

    fn literal(&mut self, value: u64, negative: bool, expected: Option<&Type>) -> Type {
        let mut wanted = expected.map(Type::peeled);
        if let Some(Type::Optional(inner)) = wanted {
            wanted = Some(inner);
        }
        let Some(Type::Int(Some(name))) = wanted else {
            return Type::Int(None);
        };
        if !fits(name, value, negative) {
            let sign = if negative { "-" } else { "" };
            self.report(format!("`{sign}{value}` does not fit in `{name}`"));
        }
        Type::Int(Some(name))
    }

    fn ident(&mut self, name: &str, expected: Option<&Type>) -> Type {
        if let Some((ty, _)) = self.lookup(name) {
            return ty.clone();
        }
        if name == "None" {
            return match expected {
                Some(t @ Type::Optional(_)) => t.clone(),
                _ => Type::Optional(Box::new(Type::Unknown)),
            };
        }
        if self.checker.table.formats.contains_key(name) {
            return Type::named("Format");
        }
        self.checker
            .errors
            .push(TypeError::UndefinedIdent(name.to_owned()));
        Type::Unknown
    }

    /// `Enum::Variant` used as a value.
    fn path(&mut self, path: &[String], expected: Option<&Type>) -> Type {
        if let [owner, variant] = path
            && let Some(def) = self.checker.table.defs.get(owner)
            && let Some((_, payload)) = def.variants.iter().find(|v| v.0 == *variant)
            && payload.is_empty()
        {
            let args = match expected {
                Some(Type::Named(n, a)) if n == owner => a.clone(),
                _ => vec![Type::Unknown; def.generics.len()],
            };
            return Type::Named(owner.clone(), args);
        }
        self.report(format!("unknown value `{}`", path.join("::")));
        Type::Unknown
    }

    fn unary(&mut self, op: UnaryOp, expr: &Expr, expected: Option<&Type>) -> Type {
        match op {
            UnaryOp::Not => {
                self.expect(expr, &Type::Bool);
                Type::Bool
            }
            UnaryOp::BitNot => {
                let found = self.expr(expr, expected.map(unwrapped)).peeled().clone();
                if !matches!(found, Type::Int(_) | Type::Unknown) {
                    self.report(format!("`~` needs an integer, not `{found}`"));
                }
                found
            }
            UnaryOp::Neg => {
                if let Expr::Int(v) = expr {
                    return self.literal(*v, true, expected);
                }
                let found = self.expr(expr, expected.map(unwrapped));
                if !found.is_numeric() && found != Type::Unknown {
                    self.report(format!("cannot negate `{found}`"));
                }
                found
            }
            UnaryOp::Ref | UnaryOp::RefMut => {
                let wanted = match expected {
                    Some(Type::Ref(_, inner)) => Some(&**inner),
                    _ => None,
                };
                let inner = self.expr(expr, wanted);
                let mutable = op == UnaryOp::RefMut;
                if mutable
                    && !matches!(
                        expr,
                        Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. }
                    )
                {
                    self.report("`&mut` needs a variable, field, or element");
                }
                if mutable && !self.through(expr, &inner) {
                    self.checker
                        .errors
                        .push(TypeError::ImmutableMutation(root(expr)));
                }
                Type::Ref(mutable, Box::new(inner))
            }
        }
    }

    fn binary(&mut self, op: BinaryOp, left: &Expr, right: &Expr, expected: Option<&Type>) -> Type {
        use BinaryOp as O;
        if matches!(op, O::And | O::Or) {
            self.expect(left, &Type::Bool);
            self.expect(right, &Type::Bool);
            return Type::Bool;
        }
        if matches!(op, O::Shl | O::Shr) {
            // The count may be of any integer type.
            let l = self.expr(left, expected.map(unwrapped)).peeled().clone();
            let r = self.expr(right, None).peeled().clone();
            let integer = |t: &Type| matches!(t, Type::Int(_) | Type::Unknown);
            if !integer(&l) || !integer(&r) {
                self.report(format!("cannot shift `{l}` by `{r}`"));
            }
            return l;
        }
        let bitwise = matches!(op, O::BitAnd | O::BitOr | O::BitXor);
        let arithmetic = bitwise || matches!(op, O::Add | O::Sub | O::Mul | O::Div | O::Rem);
        // The result converts to `T?`, not the operands.
        let hint = if arithmetic {
            expected.map(unwrapped)
        } else {
            None
        };
        let before = self.checker.errors.len();
        let mut l = self.expr(left, hint).peeled().clone();
        let r = self.expr(right, Some(&l)).peeled().clone();
        // What the left side leaves open, the right may decide: `1 == x`, `None == x`.
        let open = matches!(l, Type::Int(None) | Type::Float(None))
            || (l.is_partial() && self.checker.errors.len() == before);
        if open && l != r {
            l = self.expr(left, Some(&r));
        }
        let table = &self.checker.table;
        let same = table.assignable(&r, &l) || table.assignable(&l, &r);
        let ok = match op {
            O::Eq | O::Ne => same && !matches!(l, Type::Fallible(..) | Type::Void),
            O::Same => {
                same && matches!(&l, Type::Named(n, _) if table.defs.get(n)
                    .is_some_and(|d| matches!(d.kind, DefKind::Class | DefKind::Interface)))
            }
            O::Lt | O::Le | O::Gt | O::Ge => {
                same && (l.is_numeric() || l == Type::Str || self.bounded(&l, "Ord"))
            }
            O::BitAnd | O::BitOr | O::BitXor => same && matches!(l, Type::Int(_)),
            _ => same && l.is_numeric() && l != Type::Float(Some("f128")),
        };
        if !ok && l != Type::Unknown && r != Type::Unknown {
            self.report(format!("operator {op:?} cannot combine `{l}` and `{r}`"));
        }
        if arithmetic {
            if matches!(l, Type::Int(None)) { r } else { l }
        } else {
            Type::Bool
        }
    }

    /// Whether `ty` satisfies the interface `bound`.
    fn bounded(&self, ty: &Type, bound: &str) -> bool {
        let is = |t: &Type| matches!(t, Type::Named(n, _) if n == bound);
        match ty {
            Type::Unknown => true,
            Type::Int(_) | Type::Float(_) | Type::Str | Type::Bool
                if bound == "Ord" || bound == "Eq" =>
            {
                *ty != Type::Bool || bound == "Eq"
            }
            Type::Param(p) => self.generics.get(p).is_some_and(|bounds| {
                bounds
                    .iter()
                    .any(|b| self.checker.table.supertypes(b).iter().any(is))
            }),
            _ => self.checker.table.supertypes(ty).iter().any(is),
        }
    }

    fn index(&mut self, target: &Expr, index: &Expr) -> Type {
        let owner = self.expr(target, None);
        let binary = matches!(owner.peeled(), Type::Named(n, _) if n == "Binary");
        let item = match owner.peeled() {
            Type::Slice(t) | Type::Array(t) => (**t).clone(),
            Type::Unknown => Type::Unknown,
            _ if binary => Type::Int(Some("u8")),
            other => {
                let message = format!("cannot index `{other}`");
                self.report(message);
                Type::Unknown
            }
        };
        let result = if let Expr::Range { start, end, .. } = index {
            let bound = Type::Int(Some(if binary { "Offset" } else { "usize" }));
            for side in [start, end] {
                let found = self.expr(side, Some(&bound));
                if !matches!(found, Type::Int(_) | Type::Unknown) {
                    self.mismatch(&bound, &found);
                }
            }
            Type::Slice(Box::new(item))
        } else {
            let found = self.expr(index, None);
            if !matches!(found, Type::Int(_) | Type::Unknown) {
                self.report(format!("index must be an integer, found `{found}`"));
            }
            item
        };
        // Reading from a file can run past its end.
        if binary {
            Type::Fallible(Box::new(result), vec!["BoundsError".to_owned()])
        } else {
            result
        }
    }

    fn construct(
        &mut self,
        name: &str,
        given: &[(String, Option<Expr>)],
        expected: Option<&Type>,
    ) -> Type {
        let Some(def) = self.checker.table.defs.get(name).cloned() else {
            self.checker
                .errors
                .push(TypeError::UnknownType(name.to_owned()));
            return Type::Unknown;
        };
        if !matches!(def.kind, DefKind::Struct | DefKind::Class) || def.prelude {
            self.report(format!("`{name}` cannot be built with `{{ }}`"));
            return Type::Unknown;
        }
        if def.is_abstract {
            self.report(format!("`{name}` is abstract"));
        }
        let mut bindings = match expected.map(Type::peeled) {
            Some(Type::Named(n, args)) if n == name => def.bindings(args),
            _ => BTreeMap::new(),
        };
        // An open argument of the hint is left for the fields to decide.
        bindings.retain(|_, t| *t != Type::Unknown);
        let me = Type::Named(
            name.to_owned(),
            def.generics
                .iter()
                .map(|(n, _)| Type::Param(n.clone()))
                .collect(),
        );
        let mut fields = Vec::new();
        for (owner, args) in self.checker.table.chain(&me) {
            if let Some(d) = self.checker.table.defs.get(&owner) {
                let map = d.bindings(&args);
                for f in &d.fields {
                    let mut f = f.clone();
                    f.ty = f.ty.substitute(&map);
                    fields.push((owner.clone(), f));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for (field, value) in given {
            let shorthand = Expr::Ident(field.clone());
            let value = value.as_ref().unwrap_or(&shorthand);
            let Some((owner, info)) = fields.iter().find(|f| f.1.name == *field) else {
                self.report(format!("`{name}` has no field `{field}`"));
                continue;
            };
            if !seen.insert(field.as_str()) {
                self.report(format!("field `{field}` is set twice"));
            }
            self.visible(owner, info.visibility, field, None);
            let wanted = info.ty.substitute(&bindings);
            let found = self.expr(value, Some(&wanted));
            unify(&info.ty, &found, &mut bindings);
            let wanted = info.ty.substitute(&bindings);
            if !self.checker.table.assignable(&found, &wanted) {
                self.mismatch(&wanted, &found);
            }
        }
        for (_, f) in &fields {
            if !seen.contains(f.name.as_str()) {
                self.report(format!("missing field `{}` of `{name}`", f.name));
            }
        }
        let args = def
            .generics
            .iter()
            .map(|(n, _)| bindings.get(n).cloned().unwrap_or(Type::Unknown))
            .collect();
        Type::Named(name.to_owned(), args)
    }

    fn require(&mut self, write: bool, target: Option<String>) {
        let kind = if write { "write" } else { "read" };
        let held = target
            .as_ref()
            .is_some_and(|t| self.caps.contains(&(write, t.clone())));
        if !held {
            self.checker.errors.push(TypeError::MissingCapability {
                function: self.name.clone(),
                required: format!("cap::{kind}({})", target.unwrap_or_default()),
            });
        }
    }

    /// Checks arguments, infers generics, and enforces the callee's capabilities.
    fn apply(
        &mut self,
        label: &str,
        sig: &Sig,
        turbofish: &[Type],
        args: &[Expr],
        receiver: Option<&Expr>,
        expected: Option<&Type>,
    ) -> Type {
        if args.len() != sig.params.len() {
            self.report(format!(
                "`{label}` takes {} arguments, got {}",
                sig.params.len(),
                args.len()
            ));
        }
        let mut bindings: BTreeMap<String, Type> = sig
            .generics
            .iter()
            .map(|(n, _)| n.clone())
            .zip(turbofish.iter().cloned())
            .collect();
        if turbofish.len() > sig.generics.len() {
            self.report(format!("`{label}` takes fewer type arguments"));
        }
        let own: BTreeSet<&str> = sig.generics.iter().map(|g| g.0.as_str()).collect();
        if let Some(wanted) = expected {
            unify(&sig.ret, wanted, &mut bindings);
            bindings.retain(|k, _| own.contains(k.as_str()));
        }
        for (arg, (_, param)) in args.iter().zip(&sig.params) {
            // A generic of the callee that is still open hints at nothing.
            let mut open = bindings.clone();
            for name in &own {
                open.entry((*name).to_owned()).or_insert(Type::Unknown);
            }
            let found = self.expr(arg, Some(&param.substitute(&open)));
            unify(param, &found, &mut bindings);
            let wanted = param.substitute(&bindings);
            if !self.checker.table.assignable(&found, &wanted) {
                self.mismatch(&wanted, &found);
            }
        }
        for (name, bounds) in &sig.generics {
            let Some(ty) = bindings.get(name).cloned() else {
                self.report(format!("cannot infer `{name}` for `{label}`"));
                bindings.insert(name.clone(), Type::Unknown);
                continue;
            };
            for bound in bounds {
                if let Type::Named(bound, _) = bound
                    && !self.bounded(&ty, bound)
                {
                    self.report(format!("`{ty}` does not implement `{bound}`"));
                }
            }
        }

        let mut by_name: BTreeMap<&str, &Expr> =
            sig.params.iter().map(|p| p.0.as_str()).zip(args).collect();
        if let Some(receiver) = receiver {
            by_name.insert("self", receiver);
        }
        for (write, target) in &sig.caps {
            let key = rebase(target, &by_name);
            self.require(*write, key);
        }
        // Anything but a literal `ReadOnly` may write.
        if label == "File::open" {
            let read_only = matches!(args.get(1), Some(Expr::Path(p)) if p.last().is_some_and(|m| m == "ReadOnly"));
            if !read_only {
                self.require(true, args.first().and_then(place_key));
            }
        }
        sig.result(sig.ret.substitute(&bindings))
    }

    fn call(
        &mut self,
        callee: &Expr,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        match callee {
            Expr::Ident(name) => self.call_function(name, turbofish, args, expected),
            Expr::Path(path) => self.call_path(path, turbofish, args, expected),
            Expr::Field { target, field } => {
                self.call_method(target, field, turbofish, args, expected)
            }
            _ => {
                self.report("this expression cannot be called");
                Type::Unknown
            }
        }
    }

    fn call_function(
        &mut self,
        name: &str,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        match (name, args) {
            ("Some", [value]) => {
                let wanted = match expected {
                    Some(Type::Optional(t)) => Some(&**t),
                    _ => None,
                };
                Type::Optional(Box::new(self.expr(value, wanted)))
            }
            ("assert", [condition]) => {
                self.expect(condition, &Type::Bool);
                Type::Void
            }
            ("Ok" | "Err", _) => {
                self.report(format!(
                    "`{name}` is only valid after `return` or in `match`"
                ));
                Type::Unknown
            }
            _ => {
                if let Some(sig) = self.checker.table.fns.get(name).cloned() {
                    return self.apply(name, &sig, turbofish, args, None, expected);
                }
                self.checker
                    .errors
                    .push(TypeError::UndefinedIdent(name.to_owned()));
                for arg in args {
                    self.expr(arg, None);
                }
                Type::Unknown
            }
        }
    }

    /// `ann::on(..)` and `ann::members(..)`.
    fn reflect(&mut self, annotation: &str, on: bool, args: &[Expr]) -> Type {
        let value = Type::named(annotation);
        let result = if on {
            Type::Optional(Box::new(value.clone()))
        } else {
            Type::Slice(Box::new(Type::Tuple(vec![Type::Str, value.clone()])))
        };
        let (subject, member) = match args {
            [subject @ Expr::Ident(name)] => (Some((subject, name)), None),
            [subject @ Expr::Ident(name), Expr::Str(member)] if on => {
                (Some((subject, name)), Some(member))
            }
            _ => (None, None),
        };
        let Some((subject, name)) = subject else {
            self.report(format!(
                "`{annotation}::{}` takes a declaration{}",
                if on { "on" } else { "members" },
                if on {
                    " and, optionally, a member's name in quotes"
                } else {
                    ""
                }
            ));
            return result;
        };
        if !self.checker.reflected.contains_key(name) {
            self.report(format!("`{name}` is not a declaration"));
            return result;
        }
        // Inherited members come first; a redeclared one replaces them.
        let mut members: Vec<(String, Vec<Annotation>)> = Vec::new();
        let mut chain = Vec::new();
        let mut next = Some(name.clone());
        while let Some(found) = next.as_ref().and_then(|n| self.checker.reflected.get(n)) {
            if chain.len() > self.checker.reflected.len() {
                break;
            }
            chain.push(found);
            next.clone_from(&found.base);
        }
        for declaration in chain.iter().rev() {
            for (member, list) in &declaration.members {
                match members.iter_mut().find(|m| &m.0 == member) {
                    Some(m) => m.1.clone_from(list),
                    None => members.push((member.clone(), list.clone())),
                }
            }
        }
        let own = chain.first().map(|d| d.own.clone()).unwrap_or_default();
        let types = self
            .checker
            .table
            .annotations
            .get(annotation)
            .cloned()
            .unwrap_or_default();
        let arguments = |list: &[Annotation]| {
            let found = list.iter().find(|a| a.name == annotation)?;
            Some(
                found
                    .args
                    .iter()
                    .cloned()
                    .zip(types.iter().cloned())
                    .collect(),
            )
        };
        let reflected = if !on {
            Reflect::Members(
                members
                    .iter()
                    .filter_map(|(n, list)| Some((n.clone(), arguments(list)?)))
                    .collect(),
            )
        } else if let Some(member) = member {
            let Some((_, list)) = members.iter().find(|m| &m.0 == member) else {
                self.report(format!("`{name}` has no member `{member}`"));
                return result;
            };
            Reflect::On(arguments(list))
        } else {
            Reflect::On(arguments(&own))
        };
        self.checker.facts.reflect(subject, reflected);
        result
    }

    /// `Enum::Variant(..)` or a method without `self`.
    fn call_path(
        &mut self,
        path: &[String],
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        let label = path.join("::");
        if let [owner, member] = path
            && matches!(member.as_str(), "on" | "members")
            && self.checker.table.annotations.contains_key(owner)
        {
            return self.reflect(owner, member == "on", args);
        }
        if let [owner, member] = path
            && let Some(def) = self.checker.table.defs.get(owner).cloned()
        {
            if let Some((_, payload)) = def.variants.iter().find(|v| v.0 == *member) {
                let mut bindings = match expected.map(Type::peeled) {
                    Some(Type::Named(n, a)) if n == owner => def.bindings(a),
                    _ => BTreeMap::new(),
                };
                if payload.len() != args.len() {
                    self.report(format!("`{label}` takes {} values", payload.len()));
                }
                for (arg, ty) in args.iter().zip(payload) {
                    let found = self.expr(arg, Some(&ty.substitute(&bindings)));
                    unify(ty, &found, &mut bindings);
                    let wanted = ty.substitute(&bindings);
                    if !self.checker.table.assignable(&found, &wanted) {
                        self.mismatch(&wanted, &found);
                    }
                }
                let args = def
                    .generics
                    .iter()
                    .map(|(n, _)| bindings.get(n).cloned().unwrap_or(Type::Unknown))
                    .collect();
                return Type::Named(owner.clone(), args);
            }
            let params = def.generics.iter().map(|g| Type::Param(g.0.clone()));
            let me = Type::Named(owner.clone(), params.collect());
            if let Some(mut sig) = self.checker.table.method(&me, member)
                && sig.receiver.is_none()
            {
                sig.generics.extend(def.generics.iter().cloned());
                self.visible(&sig.owner, sig.visibility, member, Some(&sig.module));
                return self.apply(&label, &sig, turbofish, args, None, expected);
            }
        }
        self.checker.errors.push(TypeError::UnsupportedCall(label));
        for arg in args {
            self.expr(arg, None);
        }
        Type::Unknown
    }

    fn call_method(
        &mut self,
        target: &Expr,
        method: &str,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        let is_super = *target == Expr::Ident("super".to_owned());
        let owner = if is_super {
            let base = self
                .owner
                .as_ref()
                .and_then(|(n, _)| self.checker.table.defs.get(n).and_then(|d| d.base.clone()));
            let Some(base) = base else {
                self.report("`super` needs a base class");
                return Type::Unknown;
            };
            base
        } else {
            self.expr(target, None)
        };
        let plain = owner.peeled().clone();

        if method == "push"
            && let Type::Slice(item) = &plain
            && let [value] = args
        {
            if !self.through(target, &owner) {
                self.report("`push` needs a `mut` list");
            }
            self.expect(value, item);
            return Type::Void;
        }

        if method == "matches"
            && let Some(Expr::Ident(format)) = args.first()
            && self.lookup(format).is_none()
            && !self.checker.table.formats.contains_key(format)
        {
            self.checker
                .errors
                .push(TypeError::UnknownFormat(format.clone()));
            return Type::Bool;
        }
        if matches!(plain, Type::Slice(_) | Type::Array(_) | Type::Str) {
            match (method, args) {
                ("len" | "count", []) => return Type::Int(Some("usize")),
                ("encode", [encoding]) if plain != Type::Str => {
                    self.expect(encoding, &Type::named("Encoding"));
                    return Type::Str;
                }
                _ => {}
            }
        }
        let found = match &plain {
            Type::Param(p) => self
                .generics
                .get(p)
                .cloned()
                .unwrap_or_default()
                .iter()
                .find_map(|bound| self.checker.table.method(bound, method))
                .map(|mut sig| {
                    let map = BTreeMap::from([("Self".to_owned(), plain.clone())]);
                    sig.ret = sig.ret.substitute(&map);
                    for param in &mut sig.params {
                        param.1 = param.1.substitute(&map);
                    }
                    sig
                }),
            other => self.checker.table.method(other, method),
        };
        let Some(sig) = found.filter(|s| s.receiver.is_some()) else {
            if plain != Type::Unknown {
                self.report(format!("`{plain}` has no method `{method}`"));
            }
            for arg in args {
                self.expr(arg, None);
            }
            return Type::Unknown;
        };
        if is_super && !sig.has_body {
            self.report(format!("`super.{method}` is abstract"));
        }
        self.visible(&sig.owner, sig.visibility, method, Some(&sig.module));
        if sig.receiver == Some(Receiver::RefMut) {
            let allowed = if is_super {
                matches!(self.lookup("self"), Some((Type::Ref(true, _), _)))
            } else {
                self.through(target, &owner)
            };
            if !allowed {
                self.checker
                    .errors
                    .push(TypeError::ImmutableMutation(root(target)));
            }
        }
        let receiver = if is_super {
            Expr::Ident("self".to_owned())
        } else {
            target.clone()
        };
        let label = format!("{plain}::{method}");
        self.apply(&label, &sig, turbofish, args, Some(&receiver), expected)
    }

    /// The constructors of `ty`, for exhaustiveness.
    fn constructors(&self, ty: &Type) -> Option<Vec<(String, Vec<Type>)>> {
        let ctor = |n: &str, a: Vec<Type>| (n.to_owned(), a);
        match ty.peeled() {
            Type::Bool => Some(vec![ctor("true", vec![]), ctor("false", vec![])]),
            Type::Optional(t) => Some(vec![
                ctor("Some", vec![(**t).clone()]),
                ctor("None", vec![]),
            ]),
            Type::Fallible(ok, errors) => Some(vec![
                ctor("Ok", vec![(**ok).clone()]),
                ctor(
                    "Err",
                    vec![match errors.as_slice() {
                        [one] => Type::named(one),
                        many => Type::ErrorSet(many.to_vec()),
                    }],
                ),
            ]),
            Type::Tuple(items) => Some(vec![ctor("()", items.clone())]),
            Type::Named(name, args) => {
                let def = self.checker.table.defs.get(name)?;
                if def.kind != DefKind::Enum {
                    return None;
                }
                let map = def.bindings(args);
                Some(
                    def.variants
                        .iter()
                        .map(|(v, ts)| (v.clone(), ts.iter().map(|t| t.substitute(&map)).collect()))
                        .collect(),
                )
            }
            _ => None,
        }
    }

    /// Checks a pattern against `ty`, binding the names it introduces.
    fn pattern(&mut self, pattern: &Expr, ty: &Type) -> Pat {
        let (name, qualifier, args): (&str, Option<&str>, &[Expr]) = match pattern {
            Expr::Wildcard => return Pat::Wild,
            Expr::Ident(n) => (n, None, &[]),
            Expr::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), &[]),
            Expr::Bool(b) => (if *b { "true" } else { "false" }, None, &[]),
            Expr::Int(_) | Expr::Str(_) | Expr::Bytes(_) => {
                self.expect(pattern, ty);
                return Pat::Literal;
            }
            Expr::Tuple(items) => ("()", None, items),
            Expr::Call { callee, args, .. } => match &**callee {
                Expr::Ident(n) => (n, None, args),
                Expr::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), args),
                _ => ("?", None, args),
            },
            _ => ("?", None, &[]),
        };
        // `Err(FormatError::Signature)` when a call can fail in several ways.
        if let (Type::ErrorSet(errors), Some(q)) = (ty, qualifier)
            && errors.iter().any(|e| e == q)
        {
            self.pattern(pattern, &Type::named(q));
            return Pat::Literal;
        }
        let ctors = self.constructors(ty).unwrap_or_default();
        let owner_ok = qualifier.is_none_or(|q| matches!(ty.peeled(), Type::Named(n, _) if n == q));
        if owner_ok && let Some((_, types)) = ctors.iter().find(|c| c.0 == name) {
            if types.len() != args.len() {
                self.report(format!("`{name}` holds {} values", types.len()));
                return Pat::Wild;
            }
            let sub = args
                .iter()
                .zip(types)
                .map(|(a, t)| self.pattern(a, t))
                .collect();
            return Pat::Ctor(name.to_owned(), sub);
        }
        if let Expr::Ident(n) = pattern {
            self.checker.facts.bind(pattern);
            self.bind(n, ty.clone(), false);
            return Pat::Wild;
        }
        if *ty != Type::Unknown {
            self.report(format!("pattern does not match `{ty}`"));
        }
        Pat::Wild
    }

    fn match_stmt(&mut self, scrutinee: &Expr, arms: &[MatchArm]) {
        let ty = self.expr(scrutinee, None).peeled().clone();
        let mut rows = Vec::new();
        for arm in arms {
            self.scopes.push(BTreeMap::new());
            rows.push(vec![self.pattern(&arm.pattern, &ty)]);
            self.stmt(&arm.body);
            self.scopes.pop();
        }
        if ty != Type::Unknown
            && !exhaustive(&rows, std::slice::from_ref(&ty), &|t| self.constructors(t))
        {
            self.report(format!("`match` on `{ty}` does not cover every case"));
        }
    }
}

fn unwrapped(ty: &Type) -> &Type {
    match ty {
        Type::Optional(inner) => unwrapped(inner),
        other => other,
    }
}

/// Binds generic parameters in `param` from the type actually supplied.
/// `ty` with the width of its unsuffixed literals chosen.
fn settle(ty: Type) -> Type {
    let each = |all: Vec<Type>| all.into_iter().map(settle).collect();
    let boxed = |t: Box<Type>| Box::new(settle(*t));
    match ty {
        Type::Int(None) => Type::Int(Some("i64")),
        Type::Float(None) => Type::Float(Some("f64")),
        Type::Array(t) => Type::Array(boxed(t)),
        Type::Slice(t) => Type::Slice(boxed(t)),
        Type::Optional(t) => Type::Optional(boxed(t)),
        Type::Tuple(all) => Type::Tuple(each(all)),
        Type::Named(name, all) => Type::Named(name, each(all)),
        other => other,
    }
}

fn unify(param: &Type, found: &Type, bindings: &mut BTreeMap<String, Type>) {
    use Type as T;
    match (param, found) {
        (T::Param(name), found) if !matches!(found, T::Unknown) => {
            bindings.entry(name.clone()).or_insert_with(|| match found {
                T::Int(None) => T::Int(Some("i64")),
                T::Float(None) => T::Float(Some("f64")),
                other => other.clone(),
            });
        }
        (T::Array(p) | T::Slice(p), T::Array(f) | T::Slice(f))
        | (T::Optional(p), T::Optional(f))
        | (T::Ref(_, p), T::Ref(_, f)) => unify(p, f, bindings),
        (T::Optional(p) | T::Ref(_, p), f) => unify(p, f, bindings),
        (p, T::Ref(_, f)) => unify(p, f, bindings),
        (T::Named(a, p), T::Named(b, f)) if a == b => {
            for (p, f) in p.iter().zip(f) {
                unify(p, f, bindings);
            }
        }
        _ => {}
    }
}

/// Whether the literal is a value of the integer type `name`.
pub(crate) fn fits(name: &str, value: u64, negative: bool) -> bool {
    let bits: u32 = name.trim_start_matches(['u', 'i']).parse().unwrap_or(64);
    let signed = name.starts_with('i');
    let max = if signed {
        (1_u128 << (bits - 1)) - u128::from(!negative)
    } else if bits >= 128 {
        u128::MAX
    } else {
        (1_u128 << bits) - 1
    };
    !(negative && !signed && value != 0) && u128::from(value) <= max
}
