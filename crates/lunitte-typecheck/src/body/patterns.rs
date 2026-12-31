//! `match` and patterns.

use super::{
    BTreeMap, BinaryOp, Body, Expr, ExprKind, MatchArm, Pat, Shape, Stmt, Type, UnaryOp, integer,
    is_bare, settle, useful,
};

impl Body<'_> {
    /// Checks a pattern against `ty`, binding the names it introduces.
    pub(super) fn pattern(&mut self, pattern: &Expr, ty: &Type) -> Pat {
        match &pattern.kind {
            ExprKind::Int(_)
            | ExprKind::Str(_)
            | ExprKind::Bytes(_)
            | ExprKind::Unary {
                op: UnaryOp::Neg, ..
            } => return self.literal_pattern(pattern, ty),
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => return self.range_pattern(start, end, *inclusive, ty),
            ExprKind::Binary {
                op: BinaryOp::BitOr,
                left,
                right,
            } => return self.or_pattern(left, right, ty),
            _ => {}
        }
        let (name, qualifier, args): (&str, Option<&str>, &[Expr]) = match &pattern.kind {
            ExprKind::Wildcard => return Pat::Wild,
            ExprKind::Ident(n) => (n, None, &[]),
            ExprKind::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), &[]),
            ExprKind::Bool(b) => (if *b { "true" } else { "false" }, None, &[]),
            ExprKind::Tuple(items) => ("()", None, items),
            ExprKind::Call { callee, args, .. } => match &callee.kind {
                ExprKind::Ident(n) => (n.as_str(), None, args),
                ExprKind::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), args),
                _ => ("?", None, args),
            },
            _ => ("?", None, &[]),
        };
        // `Err(FormatError::Signature)` when a call can fail in several ways.
        if let (Type::ErrorSet(errors), Some(q)) = (ty, qualifier)
            && errors.iter().any(|e| e == q)
        {
            // One of several errors: it never completes a `match`.
            self.pattern(pattern, &Type::named(q));
            return Pat::Text(format!("{pattern:?}"));
        }
        let ctors = self.constructors(ty).unwrap_or_default();
        let owner_ok = qualifier.is_none_or(|q| matches!(ty.peeled(), Type::Named(n, _) if n == q));
        if owner_ok && let Some((_, types)) = ctors.iter().find(|c| c.0 == name) {
            if types.len() != args.len() {
                self.report("E0601", format!("`{name}` holds {} values", types.len()));
                return Pat::Wild;
            }
            let sub = args
                .iter()
                .zip(types)
                .map(|(a, t)| self.pattern(a, t))
                .collect();
            // Which enum a bare `Variant` is of, only the type says.
            if let Type::Named(owner, _) = ty.peeled() {
                self.checker.facts.uses.push(crate::facts::MemberUse {
                    module: self.checker.module.clone(),
                    span: pattern.span,
                    owner: owner.clone(),
                    name: name.to_owned(),
                });
            }
            return Pat::Ctor(name.to_owned(), sub);
        }
        if let ExprKind::Ident(n) = &pattern.kind {
            // A misspelled variant would otherwise match everything.
            if !ctors.is_empty() && n.starts_with(char::is_uppercase) {
                self.report("E0602", format!("`{ty}` has no variant `{n}`"));
            }
            if self.scopes.last().is_some_and(|s| s.contains_key(n)) {
                self.report("E0603", format!("`{n}` is bound twice in one pattern"));
            }
            self.checker.facts.bind(pattern);
            self.bind(n, ty.clone(), false);
            return Pat::Wild;
        }
        if *ty != Type::Unknown {
            self.report("E0604", format!("pattern does not match `{ty}`"));
        }
        Pat::Wild
    }

    pub(super) fn literal_pattern(&mut self, pattern: &Expr, ty: &Type) -> Pat {
        let number = integer(pattern);
        let fits = match ty {
            Type::Unknown => true,
            Type::Int(_) => number.is_some(),
            Type::Str => matches!(&pattern.kind, ExprKind::Str(_)),
            Type::Slice(_) | Type::Array(_) => matches!(&pattern.kind, ExprKind::Bytes(_)),
            _ => false,
        };
        if !fits {
            self.report("E0604", format!("pattern does not match `{ty}`"));
            return Pat::Wild;
        }
        self.expect(pattern, ty);
        number.map_or_else(|| Pat::Text(format!("{pattern:?}")), |n| Pat::Int(n, n))
    }

    pub(super) fn range_pattern(
        &mut self,
        start: &Expr,
        end: &Expr,
        inclusive: bool,
        ty: &Type,
    ) -> Pat {
        let (Some(lo), Some(hi)) = (integer(start), integer(end)) else {
            self.report("E0605", "a range pattern takes two integer literals");
            return Pat::Wild;
        };
        if !matches!(ty, Type::Int(_) | Type::Unknown) {
            self.report("E0604", format!("pattern does not match `{ty}`"));
            return Pat::Wild;
        }
        self.expect(start, ty);
        self.expect(end, ty);
        let hi = if inclusive { hi } else { hi - 1 };
        if lo > hi {
            self.report("E0606", "this range holds no value");
            return Pat::Wild;
        }
        Pat::Int(lo, hi)
    }

    pub(super) fn or_pattern(&mut self, left: &Expr, right: &Expr, ty: &Type) -> Pat {
        let bound = |s: &Self| s.scopes.last().map_or(0, BTreeMap::len);
        let before = bound(self);
        let both = vec![self.pattern(left, ty), self.pattern(right, ty)];
        if bound(self) != before {
            self.report("E0607", "the alternatives of `|` cannot bind names");
        }
        Pat::Or(both)
    }

    /// What the patterns of a value of `ty` can tell apart.
    pub(super) fn shape(&self, ty: &Type) -> Shape<Type> {
        if let Type::Int(name) = ty.peeled() {
            let name = name.unwrap_or("i64");
            let bits: u32 = name.trim_start_matches(['u', 'i']).parse().unwrap_or(64);
            // Wider than any literal can reach.
            if bits > 64 {
                return Shape::Open;
            }
            return if name.starts_with('i') {
                Shape::Ints(-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
            } else {
                Shape::Ints(0, (1 << bits) - 1)
            };
        }
        self.constructors(ty).map_or(Shape::Open, Shape::Ctors)
    }

    /// Checks a `match`. With `value`, every arm gives a value or returns, and
    /// their type is the `match`'s.
    pub(super) fn match_arms(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        value: bool,
        expected: Option<&Type>,
    ) -> Type {
        let ty = settle(self.expr(scrutinee, None).peeled().clone());
        let mut result = expected.cloned().unwrap_or(Type::Unknown);
        // An arm that is only a literal takes its type from the others.
        let mut order: Vec<usize> = (0..arms.len()).collect();
        if value {
            order.sort_by_key(|i| matches!(&arms[*i].body, Stmt::Expr(e) if is_bare(e)));
        }
        let mut rows: Vec<Option<Vec<Pat>>> = vec![None; arms.len()];
        for at in order {
            let arm = &arms[at];
            self.scopes.push(BTreeMap::new());
            let before = self.checker.errors.len();
            let row = vec![self.pattern(&arm.pattern, &ty)];
            if self.checker.errors.len() == before {
                rows[at] = Some(row);
            }
            if let Some(guard) = &arm.guard {
                self.expect(guard, &Type::Bool);
            }
            match &arm.body {
                Stmt::Expr(e) if value => {
                    if result == Type::Unknown {
                        result = match self.expr(e, None) {
                            Type::Int(None) => Type::Int(Some("i64")),
                            Type::Float(None) => Type::Float(Some("f64")),
                            found => found,
                        };
                    } else {
                        self.expect(e, &result);
                    }
                }
                body => {
                    self.stmt(body);
                    if value && !self.exits(body, true) {
                        self.report(
                            "E0608",
                            "each arm of a `match` used as a value gives one, or leaves",
                        );
                    }
                }
            }
            self.scopes.pop();
        }
        if ty == Type::Unknown {
            return result;
        }
        // In the order written; a guarded arm may not be taken, so it covers
        // nothing.
        let mut covered: Vec<Vec<Pat>> = Vec::new();
        for (number, (arm, row)) in arms.iter().zip(rows).enumerate() {
            let Some(row) = row else { continue };
            if !useful(&covered, &row, std::slice::from_ref(&ty), &|t| {
                self.shape(t)
            }) {
                self.checker.warning(
                    "W0002",
                    format!("arm {} of this `match` can never run", number + 1),
                );
            }
            if arm.guard.is_none() {
                covered.push(row);
            }
        }
        if useful(&covered, &[Pat::Wild], std::slice::from_ref(&ty), &|t| {
            self.shape(t)
        }) {
            self.report(
                "E0609",
                format!("`match` on `{ty}` does not cover every case"),
            );
        }
        result
    }
}
