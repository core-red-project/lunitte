//! Arithmetic, comparisons and conversions.

use super::{Lower, Result, Ty, Val, int_of};
use crate::ir::{BinOp, CmpOp, Convert, FloatOp, Inst, IntTy, Native, Term};
use crate::wide::WideOp;
use lunitte_syntax::ast::{BinaryOp, Expr, ExprKind, UnaryOp};

pub(super) fn bin_op(op: BinaryOp) -> Option<BinOp> {
    Some(match op {
        BinaryOp::Add => BinOp::Add,
        BinaryOp::Sub => BinOp::Sub,
        BinaryOp::Mul => BinOp::Mul,
        BinaryOp::Div => BinOp::Div,
        BinaryOp::Rem => BinOp::Rem,
        BinaryOp::BitAnd => BinOp::And,
        BinaryOp::BitOr => BinOp::Or,
        BinaryOp::BitXor => BinOp::Xor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        _ => return None,
    })
}

pub(super) fn cmp_op(op: BinaryOp) -> Option<CmpOp> {
    Some(match op {
        BinaryOp::Eq | BinaryOp::Same => CmpOp::Eq,
        BinaryOp::Ne => CmpOp::Ne,
        BinaryOp::Lt => CmpOp::Lt,
        BinaryOp::Le => CmpOp::Le,
        BinaryOp::Gt => CmpOp::Gt,
        BinaryOp::Ge => CmpOp::Ge,
        _ => return None,
    })
}

impl<'p> Lower<'p> {
    /// An integer literal, negated if `negative`.
    pub(super) fn number(&mut self, ty: Ty, value: u64, negative: bool) -> Val {
        if matches!(ty, Ty::Quad) {
            let v = lunitte_formats::quad_from_int(negative, u128::from(value));
            let regs = vec![self.constant(v as u64), self.constant((v >> 64) as u64)];
            return Val { ty, regs };
        }
        let low = if negative {
            value.wrapping_neg()
        } else {
            value
        };
        let mut regs = vec![self.constant(low)];
        if matches!(ty, Ty::Int(128, _)) {
            let high = if negative && value != 0 { u64::MAX } else { 0 };
            regs.push(self.constant(high));
        }
        Val { ty, regs }
    }

    pub(super) fn wide(&mut self, op: WideOp, args: Vec<u32>, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        let site = self.frame.site;
        self.emit(Inst::Wide {
            dsts: out.regs.clone(),
            op,
            args,
            site,
        });
        Ok(out)
    }

    pub(super) fn unary(&mut self, whole: &'p Expr, op: UnaryOp, inner: &'p Expr) -> Result<Val> {
        if let (
            UnaryOp::Neg,
            Expr {
                kind: ExprKind::Int(v),
                ..
            },
        ) = (op, inner)
        {
            let ty = self.type_of(whole)?;
            return Ok(self.number(ty, *v, true));
        }
        if matches!(op, UnaryOp::Ref | UnaryOp::RefMut) {
            return self.refer(inner);
        }
        let val = self.value_of(inner)?;
        if let Ty::Int(128, signed) = val.ty {
            let (op, other) = match op {
                UnaryOp::Neg => (BinOp::Sub, self.number(val.ty.clone(), 0, false)),
                UnaryOp::BitNot => (BinOp::Xor, self.number(val.ty.clone(), 1, true)),
                _ => return Err(self.unsupported("this operator")),
            };
            // `0 - v`, or `v` with the bits of -1.
            let mut args = other.regs;
            args.extend(&val.regs);
            return self.wide(WideOp::Bin(op, signed), args, &val.ty);
        }
        let out = self.result(val.ty.clone(), false);
        let (dst, src) = (out.regs[0], val.regs[0]);
        let site = self.frame.site;
        match (op, &val.ty) {
            (UnaryOp::Not, _) => self.emit(Inst::Not(dst, src)),
            (UnaryOp::Neg, Ty::Int(..)) => {
                let zero = self.constant(0);
                self.emit(Inst::Bin(dst, BinOp::Sub, int_of(&val.ty), zero, src, site));
            }
            // Flipping the sign bit is right for zero and NaN too.
            (UnaryOp::Neg, Ty::Float(_)) => {
                let sign = self.constant(1 << 63);
                self.emit(Inst::Bin(dst, BinOp::Xor, IntTy::U64, src, sign, site));
            }
            (UnaryOp::BitNot, Ty::Int(bits, signed)) => {
                let ones = if *signed {
                    u64::MAX
                } else {
                    u64::MAX >> (64 - bits)
                };
                let ones = self.constant(ones);
                self.emit(Inst::Bin(dst, BinOp::Xor, int_of(&val.ty), src, ones, site));
            }
            _ => return Err(self.unsupported("this operator")),
        }
        Ok(out)
    }

    pub(super) fn binary(
        &mut self,
        whole: &'p Expr,
        op: BinaryOp,
        left: &'p Expr,
        right: &'p Expr,
    ) -> Result<Val> {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let out = self.result(Ty::Bool, false);
            let l = self.value_of(left)?.regs[0];
            self.emit(Inst::Move(out.regs[0], l));
            let (more, after) = (self.block_new(), self.block_new());
            self.end(if op == BinaryOp::And {
                Term::Branch(l, more, after)
            } else {
                Term::Branch(l, after, more)
            });
            self.goto(more);
            let r = self.value_of(right)?.regs[0];
            self.emit(Inst::Move(out.regs[0], r));
            self.jump_to(after);
            return Ok(out);
        }
        if matches!(
            op,
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        ) && let Some(cmp) = cmp_op(op)
        {
            let mut ty = self.type_of(left)?;
            if let Ty::Ref(inner) = ty {
                ty = *inner;
            }
            if matches!(ty, Ty::Struct(..) | Ty::Enum(..) | Ty::Class(..)) {
                return self.ordered(whole, cmp, left, right);
            }
        }
        let l = self.value_of(left)?;
        let r = self.value_of(right)?;
        self.apply(op, &l, &r)
    }

    /// `-1`, `0` or `1` as `left` comes before, with or after `right`: the
    /// `compare` of the types the language orders.
    pub(super) fn sign(&mut self, left: &Val, right: &Val) -> Result<Val> {
        let above = self.apply(BinaryOp::Gt, left, right)?.regs[0];
        let below = self.apply(BinaryOp::Lt, left, right)?.regs[0];
        let out = self.result(Ty::Int(64, true), false);
        let site = self.frame.site;
        self.emit(Inst::Bin(
            out.regs[0],
            BinOp::Sub,
            int_of(&out.ty),
            above,
            below,
            site,
        ));
        Ok(out)
    }

    /// A type's own order, from its `compare`.
    pub(super) fn ordered(
        &mut self,
        whole: &'p Expr,
        op: CmpOp,
        left: &'p Expr,
        right: &'p Expr,
    ) -> Result<Val> {
        let args = std::slice::from_ref(right);
        let sign = self.method_call(whole, left, "compare", &[], args)?.regs[0];
        let zero = self.constant(0);
        let out = self.result(Ty::Bool, false);
        let int = int_of(&Ty::Int(64, true));
        self.emit(Inst::Cmp(out.regs[0], op, int, sign, zero));
        Ok(out)
    }

    pub(super) fn apply(&mut self, op: BinaryOp, l: &Val, r: &Val) -> Result<Val> {
        let site = self.frame.site;
        if let Ty::Float(single) = l.ty {
            return self.float(op, single, l.regs[0], r.regs[0]);
        }
        if let Ty::Int(128, signed) = l.ty {
            let mut args = l.regs.clone();
            // A shift counts in a narrower type.
            args.extend(&r.regs);
            if r.regs.len() == 1 {
                args.push(self.constant(0));
            }
            return match (bin_op(op), cmp_op(op)) {
                (Some(op), _) => self.wide(WideOp::Bin(op, signed), args, &l.ty),
                (None, Some(op)) => self.wide(WideOp::Cmp(op, signed), args, &Ty::Bool),
                _ => Err(self.unsupported("this operator")),
            };
        }
        if let Some(op) = bin_op(op) {
            if !matches!(l.ty, Ty::Int(..)) {
                return Err(self.unsupported("this operator on these values"));
            }
            let out = self.result(l.ty.clone(), false);
            self.emit(Inst::Bin(
                out.regs[0],
                op,
                int_of(&l.ty),
                l.regs[0],
                r.regs[0],
                site,
            ));
            return Ok(out);
        }
        let Some(cmp) = cmp_op(op) else {
            return Err(self.unsupported("this operator"));
        };
        let out = self.result(Ty::Bool, false);
        let dst = out.regs[0];
        let identity = op == BinaryOp::Same;
        match &l.ty {
            Ty::Int(..) | Ty::Bool => {
                self.emit(Inst::Cmp(dst, cmp, int_of(&l.ty), l.regs[0], r.regs[0]));
            }
            Ty::Class(..) if identity => {
                self.emit(Inst::Cmp(dst, cmp, IntTy::U64, l.regs[0], r.regs[0]));
            }
            Ty::Str | Ty::Bytes if matches!(cmp, CmpOp::Eq | CmpOp::Ne) => {
                self.emit(Inst::BytesEq(dst, l.regs[0], r.regs[0]));
                if cmp == CmpOp::Ne {
                    self.emit(Inst::Not(dst, dst));
                }
            }
            ty if !identity
                && (matches!(cmp, CmpOp::Eq | CmpOp::Ne) || matches!(ty, Ty::Str | Ty::Bytes)) =>
            {
                let shape = self.shape(ty, 0)?;
                let shape = self.shape_id(shape);
                let mut args = l.regs.clone();
                args.extend(&r.regs);
                self.emit(Inst::Compare {
                    dst,
                    shape,
                    op: cmp,
                    args,
                });
            }
            _ => return Err(self.unsupported("comparing these values")),
        }
        Ok(out)
    }

    /// One operation of the runtime. A read that may need codecs is repeated,
    /// calling the next one each time, until it has all their answers.
    pub(super) fn operation(&mut self, dsts: Vec<u32>, op: Native, args: Vec<u32>) -> Result {
        let site = self.frame.site;
        let reads = matches!(
            op,
            Native::Decode { .. }
                | Native::Peek { .. }
                | Native::Inspect { .. }
                | Native::Report { .. }
        );
        let native = |dsts, op, args| Inst::Native {
            dsts,
            op,
            args,
            site,
        };
        if !reads || self.codecs.is_empty() {
            self.emit(native(dsts, op, args));
            return Ok(());
        }
        self.emit(native(Vec::new(), Native::CodecBegin, Vec::new()));
        let again = self.block_new();
        self.jump_to(again);
        self.emit(native(dsts, op, args));
        let (which, cursor) = (self.reg(false), self.reg(true));
        self.emit(native(vec![which, cursor], Native::CodecWanted, Vec::new()));
        for (number, codec) in self.codecs.clone().into_iter().enumerate() {
            let (call, next) = (self.block_new(), self.block_new());
            let wanted = self.constant(number as u64 + 1);
            let is = self.reg(false);
            self.emit(Inst::Cmp(is, CmpOp::Eq, IntTy::U64, which, wanted));
            self.end(Term::Branch(is, call, next));
            self.goto(call);
            let object = self.reg(true);
            self.emit(Inst::New(object, codec.layout));
            let answer = self.regs(&codec.ret)?;
            self.emit(Inst::Call {
                dsts: answer.regs.clone(),
                function: codec.decode,
                args: vec![object, cursor],
                site,
            });
            let mut supplied = answer.regs;
            if !matches!(codec.ret, Ty::Fallible(..)) {
                supplied.insert(0, self.constant(0));
            }
            self.emit(native(
                Vec::new(),
                Native::CodecSupply(codec.kind),
                supplied,
            ));
            self.end(Term::Jump(again));
            self.goto(next);
        }
        Ok(())
    }

    pub(super) fn float(&mut self, op: BinaryOp, single: bool, a: u32, b: u32) -> Result<Val> {
        let (op, ty) = match (bin_op(op), cmp_op(op)) {
            (Some(BinOp::Add), _) => (FloatOp::Add, Ty::Float(single)),
            (Some(BinOp::Sub), _) => (FloatOp::Sub, Ty::Float(single)),
            (Some(BinOp::Mul), _) => (FloatOp::Mul, Ty::Float(single)),
            (Some(BinOp::Div), _) => (FloatOp::Div, Ty::Float(single)),
            (Some(BinOp::Rem), _) => (FloatOp::Rem, Ty::Float(single)),
            (None, Some(cmp)) => (FloatOp::Cmp(cmp), Ty::Bool),
            _ => return Err(self.unsupported("this operator on floats")),
        };
        let out = self.result(ty, false);
        self.emit(Inst::Float(out.regs[0], op, a, b));
        if out.ty == Ty::Float(true) {
            self.round(out.regs[0]);
        }
        Ok(out)
    }

    pub(super) fn round(&mut self, r: u32) {
        let site = self.frame.site;
        self.emit(Inst::Convert {
            dst: r,
            src: r,
            how: Convert::Round,
            site,
        });
    }

    /// `as` between a float and a number.
    pub(super) fn convert(&mut self, from: &Val, to: Ty) -> Result<Val> {
        match (&from.ty, &to) {
            (Ty::Quad, Ty::Quad) => return Ok(from.clone()),
            (Ty::Int(..), Ty::Quad) => {
                let op = WideOp::QuadFromInt(int_of(&from.ty));
                return self.wide(op, from.regs.clone(), &to);
            }
            (Ty::Float(_), Ty::Quad) => {
                return self.wide(WideOp::QuadFromFloat, from.regs.clone(), &to);
            }
            // Through the nearest `f64`.
            (Ty::Quad, _) => {
                let near = self.wide(WideOp::QuadToFloat, from.regs.clone(), &Ty::Float(false))?;
                return if to == Ty::Float(false) {
                    Ok(near)
                } else {
                    self.convert(&near, to)
                };
            }
            (Ty::Int(128, signed), Ty::Float(single)) => {
                let op = WideOp::ToFloat { signed: *signed };
                let out = self.wide(op, from.regs.clone(), &to.clone())?;
                if *single {
                    self.round(out.regs[0]);
                }
                return Ok(out);
            }
            (Ty::Float(_), Ty::Int(128, _)) => {
                let op = WideOp::FromFloat(int_of(&to));
                return self.wide(op, from.regs.clone(), &to);
            }
            _ => {}
        }
        let how = match (&from.ty, &to) {
            (Ty::Int(_, signed), Ty::Float(_)) => Some(Convert::FromInt { signed: *signed }),
            (Ty::Float(_), Ty::Int(..)) => Some(Convert::ToInt(int_of(&to))),
            (Ty::Float(_), Ty::Float(_)) => None,
            _ => return Err(self.unsupported("this cast")),
        };
        let out = self.result(to, false);
        let site = self.frame.site;
        match how {
            Some(how) => self.emit(Inst::Convert {
                dst: out.regs[0],
                src: from.regs[0],
                how,
                site,
            }),
            None => self.emit(Inst::Move(out.regs[0], from.regs[0])),
        }
        if out.ty == Ty::Float(true) {
            self.round(out.regs[0]);
        }
        Ok(out)
    }
}
