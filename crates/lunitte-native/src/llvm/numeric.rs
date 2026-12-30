//! Integers with their checks, and floats.

use super::Code;
use crate::{DIVISION, FIT, OVERFLOW, SHIFT};
use lunitte_ir::ir::{BinOp, CmpOp, Convert, FloatOp, IntTy};

/// The predicate of an integer comparison.
fn predicate(op: CmpOp, signed: bool) -> &'static str {
    match (op, signed) {
        (CmpOp::Eq, _) => "eq",
        (CmpOp::Ne, _) => "ne",
        (CmpOp::Lt, true) => "slt",
        (CmpOp::Lt, false) => "ult",
        (CmpOp::Le, true) => "sle",
        (CmpOp::Le, false) => "ule",
        (CmpOp::Gt, true) => "sgt",
        (CmpOp::Gt, false) => "ugt",
        (CmpOp::Ge, true) => "sge",
        (CmpOp::Ge, false) => "uge",
    }
}

/// A constant of type `double`, written as its bits.
fn double(value: f64) -> String {
    format!("0x{:016X}", value.to_bits())
}

impl Code<'_> {
    /// An `i1` as the word 0 or 1.
    pub(super) fn word(&mut self, bit: &str) -> String {
        self.v(&format!("zext i1 {bit} to i64"))
    }

    pub(super) fn compare(&mut self, op: CmpOp, t: IntTy, x: &str, y: &str) -> String {
        let code = predicate(op, t.signed);
        let bit = self.v(&format!("icmp {code} i64 {x}, {y}"));
        self.word(&bit)
    }

    /// `value` cut to the width of `t` and extended back.
    fn narrow(&mut self, value: &str, t: IntTy) -> String {
        if t.bits == 64 {
            return value.to_owned();
        }
        let ty = format!("i{}", t.bits);
        let low = self.v(&format!("trunc i64 {value} to {ty}"));
        let extend = if t.signed { "sext" } else { "zext" };
        self.v(&format!("{extend} {ty} {low} to i64"))
    }

    /// Stops the program when a result did not fit its width.
    fn narrowed(&mut self, result: &str, t: IntTy, site: u32) {
        if t.bits < 64 {
            let cut = self.narrow(result, t);
            let outside = self.v(&format!("icmp ne i64 {cut}, {result}"));
            self.check(&outside, site, OVERFLOW, None);
        }
    }

    pub(super) fn binary(&mut self, op: BinOp, t: IntTy, x: &str, y: &str, site: u32) -> String {
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let sign = if t.signed { 's' } else { 'u' };
                let name = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                };
                let pair = self.v(&format!(
                    "call {{i64, i1}} @llvm.{sign}{name}.with.overflow.i64(i64 {x}, i64 {y})"
                ));
                let r = self.v(&format!("extractvalue {{i64, i1}} {pair}, 0"));
                let overflow = self.v(&format!("extractvalue {{i64, i1}} {pair}, 1"));
                self.check(&overflow, site, OVERFLOW, None);
                // A 64-bit result that did not overflow fits.
                self.narrowed(&r, t, site);
                r
            }
            BinOp::Div | BinOp::Rem => {
                let zero = self.v(&format!("icmp eq i64 {y}, 0"));
                self.check(&zero, site, DIVISION, None);
                let name = if op == BinOp::Div { "div" } else { "rem" };
                if !t.signed {
                    return self.v(&format!("u{name} i64 {x}, {y}"));
                }
                let minus_one = self.v(&format!("icmp eq i64 {y}, -1"));
                if op == BinOp::Rem {
                    // `x % -1` is 0, and `MIN % -1` has no value in LLVM.
                    let safe = self.v(&format!("select i1 {minus_one}, i64 1, i64 {y}"));
                    return self.v(&format!("srem i64 {x}, {safe}"));
                }
                let smallest = self.v(&format!("icmp eq i64 {x}, {}", i64::MIN));
                let over = self.v(&format!("and i1 {minus_one}, {smallest}"));
                self.check(&over, site, OVERFLOW, None);
                let r = self.v(&format!("sdiv i64 {x}, {y}"));
                self.narrowed(&r, t, site);
                r
            }
            BinOp::And => self.v(&format!("and i64 {x}, {y}")),
            BinOp::Or => self.v(&format!("or i64 {x}, {y}")),
            BinOp::Xor => {
                let r = self.v(&format!("xor i64 {x}, {y}"));
                self.narrow(&r, t)
            }
            BinOp::Shl | BinOp::Shr => {
                let wide = self.v(&format!("icmp uge i64 {y}, {}", t.bits));
                self.check(&wide, site, SHIFT, None);
                if op == BinOp::Shl {
                    let r = self.v(&format!("shl i64 {x}, {y}"));
                    self.narrow(&r, t)
                } else {
                    let shift = if t.signed { "ashr" } else { "lshr" };
                    self.v(&format!("{shift} i64 {x}, {y}"))
                }
            }
        }
    }

    /// Stops the program when a value of `from` does not fit `to`.
    pub(super) fn cast(&mut self, v: &str, from: IntTy, to: IntTy, site: u32) {
        // Widening an unsigned number always fits.
        if !from.signed && from.bits < to.bits {
            return;
        }
        if to.bits == 64 {
            if to.signed != from.signed && !(to.signed && from.bits < 64) {
                let negative = self.v(&format!("icmp slt i64 {v}, 0"));
                self.check(&negative, site, FIT, None);
            }
            return;
        }
        let cut = self.narrow(v, to);
        let mut bad = self.v(&format!("icmp ne i64 {cut}, {v}"));
        // The high bit of a 64-bit word means different things on each side.
        if from.signed != to.signed && from.bits == 64 {
            let high = self.v(&format!("icmp slt i64 {v}, 0"));
            bad = self.v(&format!("or i1 {bad}, {high}"));
        }
        self.check(&bad, site, FIT, None);
    }

    fn as_float(&mut self, v: &str) -> String {
        self.v(&format!("bitcast i64 {v} to double"))
    }

    fn as_word(&mut self, v: &str) -> String {
        self.v(&format!("bitcast double {v} to i64"))
    }

    pub(super) fn float(&mut self, op: FloatOp, x: &str, y: &str) -> String {
        if op == FloatOp::Rem {
            return self.rt("lir_frem", &[x.to_owned(), y.to_owned()]);
        }
        let (x, y) = (self.as_float(x), self.as_float(y));
        let name = match op {
            FloatOp::Add => "fadd",
            FloatOp::Sub => "fsub",
            FloatOp::Mul => "fmul",
            FloatOp::Div | FloatOp::Rem => "fdiv",
            FloatOp::Cmp(cmp) => {
                let code = match cmp {
                    CmpOp::Eq => "oeq",
                    CmpOp::Ne => "une",
                    CmpOp::Lt => "olt",
                    CmpOp::Le => "ole",
                    CmpOp::Gt => "ogt",
                    CmpOp::Ge => "oge",
                };
                let bit = self.v(&format!("fcmp {code} double {x}, {y}"));
                return self.word(&bit);
            }
        };
        let r = self.v(&format!("{name} double {x}, {y}"));
        self.as_word(&r)
    }

    pub(super) fn convert(&mut self, how: Convert, v: &str, site: u32) -> String {
        match how {
            Convert::FromInt { signed } => {
                let name = if signed { "sitofp" } else { "uitofp" };
                let r = self.v(&format!("{name} i64 {v} to double"));
                self.as_word(&r)
            }
            Convert::Round => {
                let wide = self.as_float(v);
                let narrow = self.v(&format!("fptrunc double {wide} to float"));
                let r = self.v(&format!("fpext float {narrow} to double"));
                self.as_word(&r)
            }
            Convert::ToInt(to) => {
                let v = self.as_float(v);
                let whole = self.v(&format!("call double @llvm.trunc.f64(double {v})"));
                let (low, high) = to.float_bounds();
                // True also for a NaN.
                let under = self.v(&format!("fcmp ult double {whole}, {}", double(low)));
                let over = self.v(&format!("fcmp uge double {whole}, {}", double(high)));
                let bad = self.v(&format!("or i1 {under}, {over}"));
                self.check(&bad, site, FIT, None);
                let name = if to.signed { "fptosi" } else { "fptoui" };
                self.v(&format!("{name} double {whole} to i64"))
            }
        }
    }
}
