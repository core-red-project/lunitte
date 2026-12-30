//! Expressions inside a `format`.

use super::{
    Arc, BinaryOp, Evaluator, Expr, ExprKind, INLINE_BYTES, Length, LunitteError, Offset,
    ParseError, TypeExpr, UnaryOp, Value, find, is_u8, length, spec_error,
};

/// `a.b` as written, for messages.
pub(super) fn path_of(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Field { target, field } => format!("{}.{field}", path_of(target)),
        _ => "?".to_owned(),
    }
}

impl Evaluator<'_> {
    /// Resolves `a.b.c` without cloning the intermediate structs.
    pub(super) fn lookup(&self, expr: &Expr) -> Option<&Value> {
        match &expr.kind {
            ExprKind::Ident(name) => self.scopes.iter().rev().find_map(|s| find(s, name)),
            ExprKind::Field { target, field } => self.lookup(target)?.field(field),
            _ => None,
        }
    }

    /// A non-negative integer usable as a length or offset.
    pub(super) fn integer(&mut self, expr: &Expr) -> Result<u64, LunitteError> {
        match self.expr(expr)? {
            Value::Int(v) => u64::try_from(v).map_err(|_| ParseError::InvalidValue.into()),
            _ => Err(spec_error("expected an integer expression")),
        }
    }

    pub(super) fn equal(&mut self, left: &Value, right: &Value) -> Result<bool, LunitteError> {
        match (left, right) {
            (Value::Int(a), Value::Int(b)) => Ok(a == b),
            (Value::Wide(a), Value::Wide(b)) => Ok(a == b),
            (Value::Int(_), Value::Wide(_)) | (Value::Wide(_), Value::Int(_)) => Ok(false),
            (Value::Bytes(a), Value::Bytes(b)) => Ok(a == b),
            (Value::Str(a), Value::Str(b)) => Ok(a == b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
            (Value::Blob { offset, len } | Value::Range { offset, len }, Value::Bytes(b))
            | (Value::Bytes(b), Value::Blob { offset, len } | Value::Range { offset, len }) => {
                if *len != b.len() as u64 {
                    return Ok(false);
                }
                let view = self
                    .session
                    .read_view(self.host, Offset(*offset), Length(*len))?;
                Ok(view.as_bytes() == b.as_slice())
            }
            _ => Err(spec_error("cannot compare values of different types")),
        }
    }

    // One arm per expression form.
    #[allow(clippy::too_many_lines)]
    pub(super) fn expr(&mut self, expr: &Expr) -> Result<Value, LunitteError> {
        match &expr.kind {
            ExprKind::Int(v) => Ok(Value::Int(i128::from(*v))),
            ExprKind::Bytes(b) => Ok(Value::Bytes(Arc::new(b.clone()))),
            ExprKind::Str(s) => Ok(Value::Str(Arc::new(s.clone()))),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::Ident(name) if name == "self" => Ok(Value::Int(i128::from(
                self.starts.last().copied().unwrap_or(0),
            ))),
            ExprKind::Call { callee, args, .. }
                if matches!(&callee.kind, ExprKind::Ident(n) if n == "len") && args.len() == 1 =>
            {
                // A field is measured where it is: a long list is not copied.
                let len = match self.lookup(&args[0]) {
                    Some(value) => length(value),
                    None => length(&self.expr(&args[0])?),
                };
                let len = len.ok_or_else(|| spec_error("`len` needs bytes, text, or a list"))?;
                Ok(Value::Int(i128::from(len)))
            }
            ExprKind::Call { callee, args, .. } if matches!(&callee.kind, ExprKind::Ident(n) if n == "find_last") =>
            {
                let [
                    Expr {
                        kind: ExprKind::Bytes(needle),
                        ..
                    },
                ] = args.as_slice()
                else {
                    return Err(spec_error("use `find_last(b\"...\")`"));
                };
                Ok(Value::Int(i128::from(self.find_last(needle)?)))
            }
            // Bytes left in the current region, unless a field has that name.
            ExprKind::Ident(name) if name == "remaining" && self.lookup(expr).is_none() => {
                Ok(Value::Int(i128::from(self.limit.saturating_sub(self.pos))))
            }
            ExprKind::Index { target, index } => {
                let index = usize::try_from(self.integer(index)?)
                    .map_err(|_| ParseError::ConstraintFailed)?;
                let item = match self.expr(target)? {
                    Value::List(mut items) if index < items.len() => items.swap_remove(index),
                    Value::Bytes(bytes) => bytes
                        .get(index)
                        .map(|b| Value::Int(i128::from(*b)))
                        .ok_or(ParseError::ConstraintFailed)?,
                    Value::Blob { offset, len } | Value::Range { offset, len }
                        if (index as u64) < len =>
                    {
                        let at = Offset(offset + index as u64);
                        let view = self.session.read_view(self.host, at, Length(1))?;
                        Value::Int(i128::from(view.as_bytes()[0]))
                    }
                    Value::List(_) | Value::Blob { .. } | Value::Range { .. } => {
                        return Err(ParseError::ConstraintFailed.into());
                    }
                    _ => return Err(spec_error("only lists and bytes can be indexed")),
                };
                Ok(item)
            }
            ExprKind::Field { target, field } if self.lookup(expr).is_none() => self
                .expr(target)?
                .field(field)
                .cloned()
                .ok_or_else(|| ParseError::ConstraintFailed.into()),
            ExprKind::Call { callee, args, .. }
                if matches!(&callee.kind, ExprKind::Ident(n) if n == "find") && args.len() == 2 =>
            {
                self.find(&args[0], &args[1])
            }
            ExprKind::Ident(_) | ExprKind::Field { .. } => self
                .lookup(expr)
                .cloned()
                .ok_or_else(|| spec_error(format!("unknown field `{}`", path_of(expr)))),
            ExprKind::As { expr, .. } => self.expr(expr),
            ExprKind::Unary { op, expr } => match (op, self.expr(expr)?) {
                (UnaryOp::Not, Value::Bool(v)) => Ok(Value::Bool(!v)),
                (UnaryOp::BitNot, Value::Int(v)) => Ok(Value::Int(!v)),
                (UnaryOp::Neg, Value::Int(v)) => v
                    .checked_neg()
                    .map(Value::Int)
                    .ok_or_else(|| ParseError::InvalidValue.into()),
                _ => Err(spec_error("`!` needs a boolean, `-` and `~` an integer")),
            },
            ExprKind::Binary { op, left, right } => {
                let (left, right) = (self.expr(left)?, self.expr(right)?);
                let math = |f: fn(i128, i128) -> Option<i128>| match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => f(*a, *b)
                        .map(Value::Int)
                        .ok_or_else(|| ParseError::InvalidValue.into()),
                    _ => Err(spec_error("arithmetic needs integers")),
                };
                let order = |f: fn(std::cmp::Ordering) -> bool| match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => Ok(Value::Bool(f(a.cmp(b)))),
                    _ => Err(spec_error("ordering needs integers")),
                };
                let logic = |f: fn(bool, bool) -> bool| match (&left, &right) {
                    (Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(f(*a, *b))),
                    _ => Err(spec_error("`&&` and `||` need booleans")),
                };
                match op {
                    BinaryOp::Eq => Ok(Value::Bool(self.equal(&left, &right)?)),
                    BinaryOp::Ne => Ok(Value::Bool(!self.equal(&left, &right)?)),
                    BinaryOp::Add => math(i128::checked_add),
                    BinaryOp::Sub => math(i128::checked_sub),
                    BinaryOp::Mul => math(i128::checked_mul),
                    BinaryOp::Div => math(i128::checked_div),
                    BinaryOp::Rem => math(i128::checked_rem),
                    BinaryOp::BitAnd => math(|a, b| Some(a & b)),
                    BinaryOp::BitOr => math(|a, b| Some(a | b)),
                    BinaryOp::BitXor => math(|a, b| Some(a ^ b)),
                    // A shift that loses bits is a bad value, as an overflow is.
                    BinaryOp::Shl => math(|a, b| {
                        let n = u32::try_from(b).ok()?;
                        a.checked_shl(n).filter(|v| v >> n == a)
                    }),
                    BinaryOp::Shr => math(|a, b| a.checked_shr(u32::try_from(b).ok()?)),
                    BinaryOp::Lt => order(std::cmp::Ordering::is_lt),
                    BinaryOp::Le => order(std::cmp::Ordering::is_le),
                    BinaryOp::Gt => order(std::cmp::Ordering::is_gt),
                    BinaryOp::Ge => order(std::cmp::Ordering::is_ge),
                    BinaryOp::And => logic(|a, b| a && b),
                    BinaryOp::Or => logic(|a, b| a || b),
                    BinaryOp::Same => Err(spec_error("`===` has no meaning in a format")),
                }
            }
            // `peek::<[N]u8>()` looks ahead; past the end it matches nothing.
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } if matches!(&callee.kind, ExprKind::Ident(n) if n == "peek") && args.is_empty() => {
                let Some(TypeExpr::Array { len, elem }) = turbofish.first() else {
                    return Err(spec_error("use `peek::<[N]u8>()`"));
                };
                if !is_u8(elem) {
                    return Err(spec_error("use `peek::<[N]u8>()`"));
                }
                let len = self.integer(len)?;
                if len > INLINE_BYTES || self.require(len).is_err() {
                    return Ok(Value::Bytes(Arc::default()));
                }
                let view = self
                    .session
                    .read_view(self.host, Offset(self.pos), Length(len))?;
                Ok(Value::Bytes(Arc::new(view.as_bytes().to_vec())))
            }
            _ => Err(spec_error("unsupported expression")),
        }
    }
}
