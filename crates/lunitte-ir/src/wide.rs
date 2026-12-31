//! Operations on values of two words: `u128`, `i128` and `f128`. The VM and
//! the runtime of compiled programs share them.

use crate::ir::{BinOp, CmpOp, IntTy};
use lunitte_formats::{quad_from_f64, quad_from_int, quad_to_f64};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// An operation on 128-bit values.
pub enum WideOp {
    /// Two words and two words, to two. The `bool` says whether it is signed.
    Bin(BinOp, bool),
    /// A comparison.
    Cmp(CmpOp, bool),
    /// Between integers; a side of 64 bits or less is one word.
    Cast {
        /// The type converted from.
        from: IntTy,
        /// The type converted to.
        to: IntTy,
    },
    /// From an `f64` word to a 128-bit integer.
    FromFloat(IntTy),
    /// To a float.
    ToFloat {
        /// Whether the integer has a sign.
        signed: bool,
    },
    /// Into an `f128`.
    QuadFromInt(IntTy),
    /// To a quadruple precision float.
    QuadFromFloat,
    /// From a quadruple precision float.
    QuadToFloat,
}

/// The numbers of the traps, as `lunitte-rt` writes them.
pub const TRAPS: [&str; 4] = [
    "arithmetic overflow",
    "division by zero",
    "shift by the width of the number or more",
    "the value does not fit the target type",
];
const OVERFLOW: usize = 0;
const DIVISION: usize = 1;
const SHIFT: usize = 2;
const FIT: usize = 3;

const BINS: [BinOp; 10] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Rem,
    BinOp::And,
    BinOp::Or,
    BinOp::Xor,
    BinOp::Shl,
    BinOp::Shr,
];
const CMPS: [CmpOp; 6] = [
    CmpOp::Eq,
    CmpOp::Ne,
    CmpOp::Lt,
    CmpOp::Le,
    CmpOp::Gt,
    CmpOp::Ge,
];

fn ty(n: u64) -> IntTy {
    IntTy {
        bits: n as u8,
        signed: n & 0x100 != 0,
    }
}

fn code(t: IntTy) -> u64 {
    u64::from(t.bits) | u64::from(t.signed) << 8
}

impl WideOp {
    /// Its number in compiled code, and back.
    #[must_use]
    pub fn number(self) -> u64 {
        match self {
            Self::Bin(op, signed) => (op as u64) << 8 | u64::from(signed) << 16,
            Self::Cmp(op, signed) => 1 | (op as u64) << 8 | u64::from(signed) << 16,
            Self::Cast { from, to } => 2 | code(from) << 8 | code(to) << 24,
            Self::FromFloat(to) => 3 | code(to) << 8,
            Self::ToFloat { signed } => 4 | u64::from(signed) << 8,
            Self::QuadFromInt(from) => 5 | code(from) << 8,
            Self::QuadFromFloat => 6,
            Self::QuadToFloat => 7,
        }
    }

    #[must_use]
    /// The operation that `n` stands for in compiled code.
    pub fn numbered(n: u64) -> Self {
        let (a, b) = ((n >> 8) & 0xFFFF, n >> 24);
        let op = (a & 0xFF) as usize;
        match n & 0xFF {
            0 => Self::Bin(BINS[op.min(9)], n >> 16 & 1 != 0),
            1 => Self::Cmp(CMPS[op.min(5)], n >> 16 & 1 != 0),
            2 => Self::Cast {
                from: ty(a),
                to: ty(b),
            },
            3 => Self::FromFloat(ty(a)),
            4 => Self::ToFloat { signed: a != 0 },
            5 => Self::QuadFromInt(ty(a)),
            6 => Self::QuadFromFloat,
            _ => Self::QuadToFloat,
        }
    }

    /// How many words the result takes.
    #[must_use]
    pub fn results(self) -> usize {
        match self {
            Self::Bin(..) | Self::FromFloat(_) | Self::QuadFromInt(_) | Self::QuadFromFloat => 2,
            Self::Cast { to, .. } => 1 + usize::from(to.bits == 128),
            Self::Cmp(..) | Self::ToFloat { .. } | Self::QuadToFloat => 1,
        }
    }
}

fn join(words: &[u64]) -> u128 {
    u128::from(words[0]) | u128::from(words[1]) << 64
}

fn split(v: u128) -> [u64; 2] {
    [v as u64, (v >> 64) as u64]
}

/// A value of an integer type from its words, extended to 128 bits.
fn read(t: IntTy, words: &[u64]) -> u128 {
    if t.bits == 128 {
        join(words)
    } else if t.signed {
        i128::from(words[0].cast_signed()).cast_unsigned()
    } else {
        u128::from(words[0])
    }
}

fn binary(op: BinOp, signed: bool, a: u128, b: u128) -> Result<u128, usize> {
    let (x, y) = (a.cast_signed(), b.cast_signed());
    Ok(match op {
        BinOp::Div | BinOp::Rem if b == 0 => return Err(DIVISION),
        BinOp::Shl | BinOp::Shr if b >= 128 => return Err(SHIFT),
        BinOp::Shl => a << b,
        BinOp::Shr if signed => (x >> b).cast_unsigned(),
        BinOp::Shr => a >> b,
        BinOp::And => a & b,
        BinOp::Or => a | b,
        BinOp::Xor => a ^ b,
        _ if signed => match op {
            BinOp::Add => x.checked_add(y),
            BinOp::Sub => x.checked_sub(y),
            BinOp::Mul => x.checked_mul(y),
            BinOp::Div => x.checked_div(y),
            _ => Some(x.wrapping_rem(y)),
        }
        .ok_or(OVERFLOW)?
        .cast_unsigned(),
        _ => match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            BinOp::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        }
        .ok_or(OVERFLOW)?,
    })
}

/// The words of the result, or the number of the trap.
pub fn apply(op: WideOp, args: &[u64]) -> Result<[u64; 2], usize> {
    Ok(match op {
        WideOp::Bin(op, signed) => split(binary(op, signed, join(args), join(&args[2..]))?),
        WideOp::Cmp(op, signed) => {
            let (a, b) = (join(args), join(&args[2..]));
            let order = if signed {
                a.cast_signed().cmp(&b.cast_signed())
            } else {
                a.cmp(&b)
            };
            let found = match op {
                CmpOp::Eq => order.is_eq(),
                CmpOp::Ne => order.is_ne(),
                CmpOp::Lt => order.is_lt(),
                CmpOp::Le => order.is_le(),
                CmpOp::Gt => order.is_gt(),
                CmpOp::Ge => order.is_ge(),
            };
            [u64::from(found), 0]
        }
        WideOp::Cast { from, to } => {
            let v = read(from, args);
            let negative = from.signed && v.cast_signed() < 0;
            let fits = match (to.signed, to.bits) {
                (false, 128) => !negative,
                (true, 128) => from.signed || v.cast_signed() >= 0,
                (false, bits) => !negative && v >> bits == 0,
                (true, bits) => {
                    let half = 1_i128 << (bits - 1);
                    (from.signed || v.cast_signed() >= 0)
                        && (-half..half).contains(&v.cast_signed())
                }
            };
            if !fits {
                return Err(FIT);
            }
            split(v)
        }
        WideOp::FromFloat(to) => {
            let whole = f64::from_bits(args[0]).trunc();
            let (low, high) = to.float_bounds();
            if !(whole >= low && whole < high) {
                return Err(FIT);
            }
            split(if to.signed {
                (whole as i128).cast_unsigned()
            } else {
                whole as u128
            })
        }
        WideOp::ToFloat { signed } => {
            let v = join(args);
            let f = if signed {
                v.cast_signed() as f64
            } else {
                v as f64
            };
            [f.to_bits(), 0]
        }
        WideOp::QuadFromInt(from) => {
            let v = read(from, args);
            split(if from.signed {
                let v = v.cast_signed();
                quad_from_int(v < 0, v.unsigned_abs())
            } else {
                quad_from_int(false, v)
            })
        }
        WideOp::QuadFromFloat => split(quad_from_f64(f64::from_bits(args[0]))),
        WideOp::QuadToFloat => [quad_to_f64(join(args)).to_bits(), 0],
    })
}
