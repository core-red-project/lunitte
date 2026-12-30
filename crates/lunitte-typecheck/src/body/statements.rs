//! Statements and what may be written to.

use super::{
    BTreeMap, Block, Body, DefKind, Expr, ExprKind, Stmt, Type, TypeError, UnaryOp, Visibility,
    holds_nothing_to_show, root, settle, without_meta,
};

impl Body<'_> {
    pub(super) fn block(&mut self, block: &Block) {
        self.scopes.push(BTreeMap::new());
        let outer = self.checker.at;
        let mut left = false;
        for (i, stmt) in block.stmts.iter().enumerate() {
            let span = block.spans.get(i).copied().or(outer);
            self.checker.locate(span);
            // Only the first of them is said.
            if left {
                let message = "nothing reaches this statement".to_owned();
                self.checker.lint("W0103", span, message);
            }
            self.stmt(stmt);
            left = !left && self.exits(stmt, true);
        }
        self.checker.locate(outer);
        self.scopes.pop();
    }

    pub(super) fn mismatch(&mut self, expected: &Type, found: &Type) {
        let hint = if matches!(found, Type::Fallible(..)) {
            " (handle the error with `try` or `match`)"
        } else {
            ""
        };
        // Both show as a record, so the difference has to be said.
        if matches!(expected, Type::Record(_)) && matches!(found, Type::Record(_)) {
            let meta = |t: &Type| without_meta(t.clone()) != *t;
            if meta(expected) != meta(found) {
                self.report("E0540", 
                    "what a cursor reads has no `meta`: it cannot be held with what `inspect` gives",
                );
                return;
            }
        }
        self.report(
            "E0541",
            format!("expected `{expected}`, found `{found}`{hint}"),
        );
    }

    /// Checks `expr` against a required type.
    pub(super) fn expect(&mut self, expr: &Expr, expected: &Type) {
        let found = self.expr(expr, Some(expected));
        if !self.checker.table.assignable(&found, expected) {
            let outer = self.point_at(expr);
            self.mismatch(expected, &found);
            self.checker.locate(outer);
        }
    }

    /// A value assigned to a `&mut` of a scalar goes into what it refers to;
    /// another reference takes its place.
    pub(super) fn assign(&mut self, target: &Expr, ty: &Type, value: &Expr) {
        let scalar = |t: &Type| match t {
            Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str => true,
            Type::Slice(e) => **e == Type::Int(Some("u8")),
            _ => false,
        };
        match ty {
            Type::Ref(true, inner)
                if scalar(inner)
                    && !matches!(&value.kind, ExprKind::Unary { op, .. }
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

    pub(super) fn stmt(&mut self, stmt: &Stmt) {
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
                            self.report(
                                "E0542",
                                format!("cannot bind `{name}` to `{found}`; use `try` or `match`"),
                            );
                            Type::Unknown
                        }
                        Type::Optional(inner) if *inner == Type::Unknown => {
                            self.report("E0543", format!("`{name}` needs a type annotation"));
                            Type::Unknown
                        }
                        found if found.is_partial() && self.checker.errors.len() == before => {
                            self.report("E0543", format!("`{name}` needs a type annotation"));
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
                    &target.kind,
                    ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Index { .. }
                ) {
                    self.report("E0544", "cannot assign to this expression");
                } else if !self.assignable_place(target) {
                    self.checker
                        .errors
                        .push(TypeError::ImmutableMutation(root(target)));
                }
                if self.is_capability_root(&root(target)) {
                    let name = root(target);
                    self.report(
                        "E0545",
                        format!("`{name}` is a capability target and cannot change"),
                    );
                }
                self.assign(target, &ty, value);
            }
            // `defer` runs on the way out and drops the error, by design.
            Stmt::Defer(expr) => {
                self.expr(expr, None);
            }
            Stmt::Expr(expr) => {
                if let found @ Type::Fallible(..) = self.expr(expr, None) {
                    self.report("E0546", format!("unhandled error from `{found}`"));
                }
            }
            Stmt::Emit(expr) => {
                let found = self.expr(expr, None);
                if holds_nothing_to_show(&found) {
                    self.report("E0547", format!("cannot emit `{found}`"));
                }
            }
            Stmt::Return(value) => self.ret_stmt(value.as_ref()),
            Stmt::Block(block) => self.block(block),
            Stmt::Break | Stmt::Continue => {
                if let Some(broken) = self.loops.last_mut() {
                    *broken |= matches!(stmt, Stmt::Break);
                } else {
                    self.report("E0548", "`break` and `continue` only work inside a loop");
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
                self.loops.push(false);
                self.block(body);
                if self.loops.pop() == Some(false) && *cond == Expr::from(ExprKind::Bool(true)) {
                    self.endless.insert(std::ptr::from_ref(body));
                }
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
                self.loops.push(false);
                self.block(body);
                self.loops.pop();
                self.scopes.pop();
            }
            Stmt::Match { scrutinee, arms } => {
                self.match_arms(scrutinee, arms, false, None);
            }
        }
    }

    pub(super) fn ret_stmt(&mut self, value: Option<&Expr>) {
        let ret = self.ret.clone();
        let Some(value) = value else {
            if ret != Type::Void {
                self.mismatch(&ret, &Type::Void);
            }
            return;
        };
        if let ExprKind::Call { callee, args, .. } = &value.kind
            && let ExprKind::Ident(n) = &callee.kind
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
                    self.report(
                        "E0549",
                        format!("`{found}` is not in the `!` list of this function"),
                    );
                }
            }
            return;
        }
        self.expect(value, &ret);
    }

    pub(super) fn iterate(&mut self, iter: &Expr, wanted: Option<&Type>) -> Type {
        let (inner, tried) = match &iter.kind {
            ExprKind::Try(inner) => (&**inner, true),
            _ => (iter, false),
        };
        if let ExprKind::Range { start, end, .. } = &inner.kind {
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
                    self.report(
                        "E0550",
                        "reading a stream can fail: iterate with `for … in try`",
                    );
                }
                Type::Slice(Box::new(Type::Int(Some("u8"))))
            }
            Type::Unknown => Type::Unknown,
            _ => {
                self.report("E0551", format!("cannot iterate over `{found}`"));
                Type::Unknown
            }
        }
    }

    pub(super) fn propagate(&mut self, errors: &[String]) {
        if self.errors.is_empty() {
            self.checker.errors.push(TypeError::TryWithoutErrorSpec {
                function: self.name.clone(),
            });
            return;
        }
        for error in errors {
            if !self.errors.contains(error) {
                self.report(
                    "E0552",
                    format!("`try` can raise `{error}`, which is not in the `!` list"),
                );
            }
        }
    }

    pub(super) fn assignable_place(&mut self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(found) = self.declaration(name) {
                    found.changed = true;
                }
                self.lookup(name)
                    .is_some_and(|(t, mutable)| *mutable || matches!(t, Type::Ref(true, _)))
            }
            ExprKind::Field { target, field } => {
                let owner = self.expr(target, None);
                let field_mutable = self
                    .checker
                    .table
                    .field(owner.peeled(), field)
                    .is_none_or(|(_, f)| f.mutable);
                field_mutable && self.through(target, &owner)
            }
            ExprKind::Index { target, .. } => {
                let owner = self.expr(target, None);
                self.through(target, &owner)
            }
            _ => false,
        }
    }

    /// Whether the value behind `expr` may be changed.
    pub(super) fn through(&mut self, expr: &Expr, ty: &Type) -> bool {
        match ty {
            Type::Ref(mutable, _) => *mutable,
            _ => match &expr.kind {
                ExprKind::Ident(name) => {
                    if let Some(found) = self.declaration(name) {
                        found.changed = true;
                    }
                    self.lookup(name).is_some_and(|(_, m)| *m)
                }
                ExprKind::Field { .. } | ExprKind::Index { .. } => self.assignable_place(expr),
                // A freshly returned value has no other observer.
                _ => true,
            },
        }
    }

    /// `declared` is the module a method comes from; fields come from the
    /// module of their type.
    pub(super) fn visible(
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
            self.report("E0553", format!("`{owner}.{member}` is not visible here"));
        }
    }

    /// Keeps what a value of `ty` offers, for the editor.
    pub(super) fn probe(&mut self, ty: &Type) {
        let mut members = self.checker.table.members(ty);
        if let Type::Param(name) = ty {
            for bound in self.generics.get(name).into_iter().flatten() {
                members.extend(self.checker.table.members(bound));
            }
        }
        self.checker.probed = Some(members);
    }
}
