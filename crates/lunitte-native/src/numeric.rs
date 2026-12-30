//! Arithmetic and conversions.

use super::{
    BinOp, CmpOp, Code, Convert, DIVISION, FIT, FloatCC, FloatOp, InstBuilder, IntCC, IntTy,
    MemFlags, OVERFLOW, SHIFT, Value, types,
};

impl Code<'_, '_> {
    pub(super) fn narrow(&mut self, v: Value, t: IntTy) -> Value {
        let spare = i64::from(64 - t.bits);
        if spare == 0 {
            return v;
        }
        let up = self.b.ins().ishl_imm(v, spare);
        if t.signed {
            self.b.ins().sshr_imm(up, spare)
        } else {
            self.b.ins().ushr_imm(up, spare)
        }
    }

    pub(super) fn binary(&mut self, op: BinOp, t: IntTy, x: Value, y: Value, site: u32) -> Value {
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                // An unsigned sum wrapped if it came out below a term, and
                // the machine compares and branches in one go.
                if op == BinOp::Add && !t.signed && t.bits == 64 {
                    let r = self.b.ins().iadd(x, y);
                    let wrapped = self.b.ins().icmp(IntCC::UnsignedLessThan, r, x);
                    self.check(wrapped, site, OVERFLOW, None);
                    return r;
                }
                let ins = self.b.ins();
                let (r, overflow) = match (op, t.signed) {
                    (BinOp::Add, true) => ins.sadd_overflow(x, y),
                    (BinOp::Add, false) => ins.uadd_overflow(x, y),
                    (BinOp::Sub, true) => ins.ssub_overflow(x, y),
                    (BinOp::Sub, false) => ins.usub_overflow(x, y),
                    (_, true) => ins.smul_overflow(x, y),
                    (_, false) => ins.umul_overflow(x, y),
                };
                self.check(overflow, site, OVERFLOW, None);
                // A 64-bit result that did not overflow fits.
                if t.bits < 64 {
                    let cut = self.narrow(r, t);
                    let outside = self.b.ins().icmp(IntCC::NotEqual, cut, r);
                    self.check(outside, site, OVERFLOW, None);
                }
                r
            }
            BinOp::Div | BinOp::Rem => {
                let zero = self.b.ins().icmp_imm(IntCC::Equal, y, 0);
                self.check(zero, site, DIVISION, None);
                if !t.signed {
                    return if op == BinOp::Div {
                        self.b.ins().udiv(x, y)
                    } else {
                        self.b.ins().urem(x, y)
                    };
                }
                let minus_one = self.b.ins().icmp_imm(IntCC::Equal, y, -1);
                if op == BinOp::Rem {
                    // `x % -1` is 0, and the machine may trap on `MIN % -1`.
                    let one = self.int(1);
                    let safe = self.b.ins().select(minus_one, one, y);
                    return self.b.ins().srem(x, safe);
                }
                let smallest = self.b.ins().icmp_imm(IntCC::Equal, x, i64::MIN);
                let over = self.b.ins().band(minus_one, smallest);
                self.check(over, site, OVERFLOW, None);
                let r = self.b.ins().sdiv(x, y);
                let cut = self.narrow(r, t);
                let outside = self.b.ins().icmp(IntCC::NotEqual, cut, r);
                self.check(outside, site, OVERFLOW, None);
                r
            }
            BinOp::And => self.b.ins().band(x, y),
            BinOp::Or => self.b.ins().bor(x, y),
            BinOp::Xor => {
                let r = self.b.ins().bxor(x, y);
                self.narrow(r, t)
            }
            BinOp::Shl | BinOp::Shr => {
                let wide =
                    self.b
                        .ins()
                        .icmp_imm(IntCC::UnsignedGreaterThanOrEqual, y, i64::from(t.bits));
                self.check(wide, site, SHIFT, None);
                if op == BinOp::Shl {
                    let r = self.b.ins().ishl(x, y);
                    self.narrow(r, t)
                } else if t.signed {
                    self.b.ins().sshr(x, y)
                } else {
                    self.b.ins().ushr(x, y)
                }
            }
        }
    }

    /// Whether a value of `from` does not fit `to`.
    pub(super) fn unfit(&mut self, v: Value, from: IntTy, to: IntTy) -> Value {
        if to.bits == 64 {
            return if to.signed == from.signed || (to.signed && from.bits < 64) {
                self.b.ins().iconst(types::I8, 0)
            } else {
                self.b.ins().icmp_imm(IntCC::SignedLessThan, v, 0)
            };
        }
        let cut = self.narrow(v, to);
        let changed = self.b.ins().icmp(IntCC::NotEqual, cut, v);
        if from.signed == to.signed || from.bits < 64 {
            return changed;
        }
        // The high bit of a 64-bit word means different things on each side.
        let high = self.b.ins().icmp_imm(IntCC::SignedLessThan, v, 0);
        self.b.ins().bor(changed, high)
    }

    pub(super) fn as_float(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(types::F64, MemFlags::new(), v)
    }

    pub(super) fn as_word(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(types::I64, MemFlags::new(), v)
    }

    pub(super) fn float(&mut self, op: FloatOp, x: Value, y: Value) -> Value {
        if op == FloatOp::Rem {
            return self.rt("lir_frem", &[x, y]);
        }
        let (x, y) = (self.as_float(x), self.as_float(y));
        let r = match op {
            FloatOp::Add => self.b.ins().fadd(x, y),
            FloatOp::Sub => self.b.ins().fsub(x, y),
            FloatOp::Mul => self.b.ins().fmul(x, y),
            FloatOp::Div | FloatOp::Rem => self.b.ins().fdiv(x, y),
            FloatOp::Cmp(cmp) => {
                let code = match cmp {
                    CmpOp::Eq => FloatCC::Equal,
                    CmpOp::Ne => FloatCC::NotEqual,
                    CmpOp::Lt => FloatCC::LessThan,
                    CmpOp::Le => FloatCC::LessThanOrEqual,
                    CmpOp::Gt => FloatCC::GreaterThan,
                    CmpOp::Ge => FloatCC::GreaterThanOrEqual,
                };
                let r = self.b.ins().fcmp(code, x, y);
                return self.b.ins().uextend(types::I64, r);
            }
        };
        self.as_word(r)
    }

    pub(super) fn convert(&mut self, how: Convert, v: Value, site: u32) -> Value {
        match how {
            Convert::FromInt { signed } => {
                let r = if signed {
                    self.b.ins().fcvt_from_sint(types::F64, v)
                } else {
                    self.b.ins().fcvt_from_uint(types::F64, v)
                };
                self.as_word(r)
            }
            Convert::Round => {
                let wide = self.as_float(v);
                let narrow = self.b.ins().fdemote(types::F32, wide);
                let r = self.b.ins().fpromote(types::F64, narrow);
                self.as_word(r)
            }
            Convert::ToInt(to) => {
                let v = self.as_float(v);
                let whole = self.b.ins().trunc(v);
                let (low, high) = to.float_bounds();
                let low = self.b.ins().f64const(low);
                let high = self.b.ins().f64const(high);
                // True also for a NaN.
                let under = self.b.ins().fcmp(FloatCC::UnorderedOrLessThan, whole, low);
                let over = self
                    .b
                    .ins()
                    .fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, whole, high);
                let bad = self.b.ins().bor(under, over);
                self.check(bad, site, FIT, None);
                if to.signed {
                    self.b.ins().fcvt_to_sint(types::I64, whole)
                } else {
                    self.b.ins().fcvt_to_uint(types::I64, whole)
                }
            }
        }
    }
}
