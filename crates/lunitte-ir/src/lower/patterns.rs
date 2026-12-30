//! `match` and patterns.

use super::{
    CmpOp, Decl, Expr, ExprKind, HashMap, Inst, IntTy, Lower, Reg, Result, Stmt, Term, Ty, Val,
    WideOp, ast, int_of, variant_of,
};

impl<'p> Lower<'p> {
    /// A `match`; with `out`, the registers that take the value of its arm.
    pub(super) fn match_arms(
        &mut self,
        scrutinee: &'p Expr,
        arms: &'p [ast::MatchArm],
        out: Option<&Val>,
    ) -> Result {
        let value = self.owned(scrutinee)?;
        let value = self.follow(value)?;
        let after = self.block_new();
        for arm in arms {
            let no = self.block_new();
            self.frame.scopes.push(HashMap::new());
            self.pattern(&value, &arm.pattern, no)?;
            if let Some(guard) = &arm.guard {
                let holds = self.value_of(guard)?.regs[0];
                self.require(holds, no);
            }
            match (&arm.body, out) {
                (Stmt::Expr(e), Some(out)) => {
                    let val = self.owned(e)?;
                    self.copy_into(&out.regs, &val.regs);
                }
                (body, _) => self.stmt(body)?,
            }
            self.leave_scope()?;
            self.end(Term::Jump(after));
            self.goto(no);
        }
        self.end(Term::Unreachable(self.frame.site));
        self.goto(after);
        Ok(())
    }

    /// Goes on in the current block if `cond` holds, and to `no` otherwise.
    pub(super) fn require(&mut self, cond: Reg, no: u32) {
        let yes = self.block_new();
        self.end(Term::Branch(cond, yes, no));
        self.goto(yes);
    }

    /// Goes on if the reference or tag in `r` is zero, and to `no` otherwise.
    pub(super) fn require_zero(&mut self, r: Reg, no: u32) {
        let yes = self.block_new();
        self.end(Term::Branch(r, no, yes));
        self.goto(yes);
    }

    /// Goes on if `left` comes before `right` as `op` asks, and to `no`
    /// otherwise. Both are integers of one type.
    pub(super) fn require_order(&mut self, op: CmpOp, left: &Val, right: &Val, no: u32) {
        let c = self.reg(false);
        if let Ty::Int(128, signed) = left.ty {
            let mut args = left.regs.clone();
            args.extend(&right.regs);
            let site = self.frame.site;
            self.emit(Inst::Wide {
                dsts: vec![c],
                op: WideOp::Cmp(op, signed),
                args,
                site,
            });
        } else {
            let int = int_of(&left.ty);
            self.emit(Inst::Cmp(c, op, int, left.regs[0], right.regs[0]));
        }
        self.require(c, no);
    }

    /// Goes on if `value` matches `pattern`, binding its names, and to `no`
    /// otherwise.
    pub(super) fn pattern(&mut self, value: &Val, pattern: &'p Expr, no: u32) -> Result {
        match &pattern.kind {
            ExprKind::Wildcard => return Ok(()),
            ExprKind::Ident(name) if self.facts.binds(pattern) => {
                return self.bind(name, value.clone(), false);
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let below = if *inclusive { CmpOp::Le } else { CmpOp::Lt };
                let first = self.expr(start)?;
                self.require_order(CmpOp::Le, &first, value, no);
                let last = self.expr(end)?;
                self.require_order(below, value, &last, no);
                return Ok(());
            }
            ExprKind::Binary {
                op: ast::BinaryOp::BitOr,
                left,
                right,
            } => {
                let (other, yes) = (self.block_new(), self.block_new());
                self.pattern(value, left, other)?;
                self.end(Term::Jump(yes));
                self.goto(other);
                self.pattern(value, right, no)?;
                self.end(Term::Jump(yes));
                self.goto(yes);
                return Ok(());
            }
            ExprKind::Int(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Bytes(_)
            | ExprKind::Unary {
                op: ast::UnaryOp::Neg,
                ..
            } => {
                let wanted = self.expr(pattern)?;
                let c = self.reg(false);
                if let Ty::Int(128, signed) = value.ty {
                    let mut args = value.regs.clone();
                    args.extend(&wanted.regs);
                    let site = self.frame.site;
                    self.emit(Inst::Wide {
                        dsts: vec![c],
                        op: WideOp::Cmp(CmpOp::Eq, signed),
                        args,
                        site,
                    });
                } else if matches!(value.ty, Ty::Str | Ty::Bytes) {
                    self.emit(Inst::BytesEq(c, value.regs[0], wanted.regs[0]));
                } else {
                    let int = int_of(&value.ty);
                    self.emit(Inst::Cmp(c, CmpOp::Eq, int, value.regs[0], wanted.regs[0]));
                }
                self.require(c, no);
                return Ok(());
            }
            ExprKind::Tuple(items) => {
                let Ty::Tuple(types) = value.ty.clone() else {
                    return Err(self.unsupported("this pattern"));
                };
                let mut at = 0;
                for (ty, item) in types.into_iter().zip(items) {
                    let len = self.kinds(&ty)?.len();
                    let regs = value.regs[at..at + len].to_vec();
                    self.pattern(&Val { ty, regs }, item, no)?;
                    at += len;
                }
                return Ok(());
            }
            _ => {}
        }
        let Some((name, args)) = variant_of(pattern) else {
            return Err(self.unsupported("this pattern"));
        };
        match value.ty.clone() {
            Ty::Fallible(ok, errors) => {
                let [arg] = args else {
                    return Err(self.unsupported("this pattern"));
                };
                let inner = if name == "Ok" {
                    self.require_zero(value.regs[0], no);
                    Val {
                        ty: *ok,
                        regs: value.regs[1..].to_vec(),
                    }
                } else {
                    self.require(value.regs[0], no);
                    // Only its object says which of several errors it is.
                    let ty = match errors.as_slice() {
                        [one] => self.named(one, Vec::new())?,
                        _ => self.error_of(arg, &errors)?,
                    };
                    Val {
                        ty,
                        regs: vec![value.regs[0]],
                    }
                };
                self.pattern(&inner, arg, no)
            }
            Ty::Option(_) if name == "None" => {
                self.require_zero(value.regs[0], no);
                Ok(())
            }
            Ty::Option(inner) if name == "Some" => {
                self.require(value.regs[0], no);
                let skip = usize::from(!self.niche(&inner));
                let payload = Val {
                    ty: *inner,
                    regs: value.regs[skip..].to_vec(),
                };
                match args.first() {
                    Some(sub) => self.pattern(&payload, sub, no),
                    None => Ok(()),
                }
            }
            Ty::Enum(of, _) => {
                let ty = if of.is_empty() {
                    self.error_of(pattern, &[])?
                } else {
                    value.ty.clone()
                };
                let (number, payload) = self.variant(&ty, name)?;
                let tag = self.reg(false);
                self.emit(Inst::Load(tag, value.regs[0], 0));
                let wanted = self.constant(number);
                let same = self.reg(false);
                self.emit(Inst::Cmp(same, CmpOp::Eq, IntTy::U64, tag, wanted));
                self.require(same, no);
                let mut at = 1;
                for (n, ty) in payload.iter().enumerate() {
                    let val = self.regs(ty)?;
                    for (word, r) in val.regs.clone().into_iter().enumerate() {
                        self.emit(Inst::Load(r, value.regs[0], at + word as u32));
                    }
                    at += val.regs.len() as u32;
                    if let Some(sub) = args.get(n) {
                        self.pattern(&val, sub, no)?;
                    }
                }
                Ok(())
            }
            _ => Err(self.unsupported("this pattern")),
        }
    }

    /// The `enum` a pattern over one of several errors names, if it names one.
    pub(super) fn error_of(&self, pattern: &Expr, errors: &[String]) -> Result<Ty> {
        let path = match &pattern.kind {
            ExprKind::Path(p) => Some(p),
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Path(p) => Some(p),
                _ => None,
            },
            _ => None,
        };
        if let Some([owner, _]) = path.map(Vec::as_slice) {
            return self.named(owner, Vec::new());
        }
        let found = variant_of(pattern).and_then(|(variant, _)| {
            errors.iter().find(|e| {
                matches!(self.types.get(*e), Some(Decl::Enum(d)) if d.variants.iter().any(|v| v.0 == variant))
            })
        });
        match found {
            Some(owner) => self.named(owner, Vec::new()),
            None => Ok(Ty::Enum(String::new(), Vec::new())),
        }
    }
}
