//! Type, mutability, capability, and error checking inside function bodies.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

mod calls;
mod patterns;
mod reports;
mod statements;
use crate::checker::PROBE;
use crate::checker::{Checker, TypeError};
use crate::exhaustive::{Pat, Shape, useful};
use crate::reflect::Reflect;
use crate::types::{DefKind, Sig, Type};
use lunitte_core::PrimitiveType;
use lunitte_syntax::ast::{
    Annotation, BinaryOp, Block, Expr, FnDecl, InspectClause, MatchArm, Receiver, Stmt, TypeExpr,
    UnaryOp, Visibility,
};
use reports::without_meta;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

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
    /// The loops around, each saying whether a `break` leaves it.
    loops: Vec<bool>,
    /// The bodies of the `while true` loops that nothing breaks out of.
    endless: HashSet<*const Block>,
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
            loops: Vec::new(),
            endless: HashSet::new(),
            checker,
        };
        this.block(body);
        if this.ret != Type::Void && !body.stmts.iter().any(|s| this.exits(s, false)) {
            this.report("not every path returns a value");
        }
    }

    /// Whether nothing runs after `stmt`; with `jumps`, leaving the loop
    /// around counts too.
    fn exits(&self, stmt: &Stmt, jumps: bool) -> bool {
        let block = |b: &Block| b.stmts.iter().any(|s| self.exits(s, jumps));
        match stmt {
            Stmt::Return(_) => true,
            Stmt::Break | Stmt::Continue => jumps,
            Stmt::Block(b) => block(b),
            Stmt::If {
                then_branch,
                else_branch: Some(other),
                ..
            } => block(then_branch) && block(other),
            Stmt::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|a| self.exits(&a.body, jumps))
            }
            Stmt::While { body, .. } => self.endless.contains(&std::ptr::from_ref(body)),
            _ => false,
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
        let found = self.checker.ty(ty, &names);
        for message in self.checker.table.unmet(&found, &self.generics) {
            self.report(message);
        }
        found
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

    fn field_type(&mut self, target: &Type, field: &str) -> Type {
        let target = target.peeled();
        if field == PROBE {
            self.probe(target);
            return Type::Unknown;
        }
        match target {
            Type::Unknown => return Type::Unknown,
            Type::Record(fields) => {
                if let Some((_, t)) = fields.iter().find(|(n, _)| n == field) {
                    if let Some(why) = fields.deprecated.get(field) {
                        self.checker.warn(field, why.as_deref());
                    }
                    return t.clone();
                }
            }
            _ => {
                if let Some((owner, found)) = self.checker.table.field(target, field) {
                    self.visible(&owner, found.visibility, field, None);
                    self.checker.used(&owner, Some(field));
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
            self.coerce(expr, &found, expected);
        }
        self.checker.typed(expr, &found, &self.name);
        found
    }

    /// Notes where a value that is not an object is used as an interface. Said
    /// again once a generic of `expected` is known.
    fn coerce(&mut self, expr: &Expr, found: &Type, expected: &Type) {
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
            && matches!(kind(found), Some(DefKind::Struct | DefKind::Enum))
        {
            self.checker.facts.use_as_interface(expr, bare(expected));
        }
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
                let found = self.call(callee, &turbofish, args, expected);
                if reads { without_meta(found) } else { found }
            }
            Expr::Index { target, index } => self.index(target, index),
            Expr::Range { start, end, .. } => {
                self.bounds(start, end, None);
                Type::Unknown
            }
            // The parser writes one only inside another annotation.
            Expr::Annotation(_) => {
                self.report("an annotation is only an argument of another");
                Type::Unknown
            }
            Expr::Match { scrutinee, arms } => self.match_arms(scrutinee, arms, true, expected),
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
                for at in informative_first(items.len(), |i| &items[i]) {
                    if item == Type::Unknown {
                        item = self.expr(&items[at], None);
                    } else {
                        self.expect(&items[at], &item);
                    }
                }
                Type::Array(Box::new(item))
            }
            Expr::StructLit { name, fields } => {
                self.construct(name.as_deref().unwrap_or(""), fields, expected)
            }
            Expr::Inspect { target, clauses } => {
                self.expect(target, &Type::named("File"));
                self.clauses(clauses);
                for clause in clauses {
                    let Some(format) = &clause.using_format else {
                        continue;
                    };
                    self.checker.used(format, None);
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
                self.checker.used(format, None);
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
        if let [owner, member] = path {
            self.checker.used(owner, Some(member));
        }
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
                same && self
                    .checker
                    .table
                    .satisfies(&l, &Type::named("Ord"), &self.generics)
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

    /// Binds the generics of `wanted`, an interface or a class, from the one
    /// `found` implements or extends.
    fn unify_supertype(&self, wanted: &Type, found: &Type, bindings: &mut BTreeMap<String, Type>) {
        let Type::Named(name, _) = wanted.peeled() else {
            return;
        };
        if let Some(parent) = self
            .checker
            .table
            .supertypes_of(found.peeled(), &self.generics)
            .iter()
            .find(|t| matches!(t, Type::Named(n, _) if n == name))
        {
            unify(wanted.peeled(), parent, bindings);
        }
    }

    /// Notes that the parameters of `to` are given these types from here.
    fn flows(&mut self, to: &str, bindings: &BTreeMap<String, Type>) {
        let from = match &self.owner {
            Some((owner, _)) => format!("{owner}::{}", self.name),
            None => self.name.clone(),
        };
        let item = self.checker.current_item();
        for (param, arg) in bindings {
            let to = (to.to_owned(), param.clone());
            self.checker
                .flows
                .record(&from, self.generics.keys(), &to, arg, item);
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
}

/// The value of an integer literal, negated or not.
fn integer(expr: &Expr) -> Option<i128> {
    match expr {
        Expr::Int(v) => Some(i128::from(*v)),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => integer(expr).map(|v| -v),
        _ => None,
    }
}

/// Whether `expr` alone does not say what type it is.
fn is_bare(expr: &Expr) -> bool {
    match expr {
        Expr::Int(_) | Expr::Float(_) => true,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => is_bare(expr),
        Expr::Ident(name) => name == "None",
        Expr::Array(items) => items.iter().all(is_bare),
        _ => false,
    }
}

/// The positions `0..len`, those of bare literals last: `pick(1, x)` takes its
/// type from `x`, as `pick(x, 1)` does.
fn informative_first<'e>(len: usize, at: impl Fn(usize) -> &'e Expr) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by_key(|i| is_bare(at(*i)));
    order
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
        (T::Tuple(p), T::Tuple(f)) => {
            for (p, f) in p.iter().zip(f) {
                unify(p, f, bindings);
            }
        }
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

/// Whether a value of `ty` is, or holds, something `emit` cannot show: nothing,
/// or a result nobody handled.
fn holds_nothing_to_show(ty: &Type) -> bool {
    match ty {
        Type::Void | Type::Fallible(..) => true,
        Type::Array(item) | Type::Slice(item) | Type::Optional(item) | Type::Ref(_, item) => {
            holds_nothing_to_show(item)
        }
        Type::Tuple(items) | Type::Named(_, items) => items.iter().any(holds_nothing_to_show),
        _ => false,
    }
}
