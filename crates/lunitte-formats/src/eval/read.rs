//! Reading bytes and primitives.

use super::{
    Arc, Endianness, Evaluator, Expr, FieldSpec, INLINE_BYTES, Length, LunitteError, Offset,
    PAGE_SIZE, ParseError, PrimitiveType, TextEncoding, TypeExpr, Value, decode_text, dos_time,
    half_to_f64, low32, low64, named, quad_from_f80, spec_error, uuid_text,
};

pub(super) fn find<'v>(fields: &'v [(Arc<str>, Value)], name: &str) -> Option<&'v Value> {
    fields.iter().find(|(n, _)| &**n == name).map(|(_, v)| v)
}

impl Evaluator<'_> {
    /// Reads `len` bytes into memory and moves past them.
    pub(super) fn load(&mut self, len: u64) -> Result<Vec<u8>, LunitteError> {
        self.require(len)?;
        let offset = Offset(self.pos);
        let bytes = if len > PAGE_SIZE {
            let size = usize::try_from(len).map_err(|_| ParseError::LimitExceeded)?;
            let mut bytes = vec![0; size];
            self.session.read_into(self.host, offset, &mut bytes)?;
            bytes
        } else {
            let view = self.session.read_view(self.host, offset, Length(len))?;
            view.as_bytes().to_vec()
        };
        self.pos += len;
        Ok(bytes)
    }

    pub(super) fn bytes(&mut self, len: u64) -> Result<Value, LunitteError> {
        self.require(len)?;
        let value = if len <= INLINE_BYTES {
            let view = self
                .session
                .read_view(self.host, Offset(self.pos), Length(len))?;
            Value::Bytes(Arc::new(view.as_bytes().to_vec()))
        } else {
            Value::Blob {
                offset: self.pos,
                len,
            }
        };
        self.pos += len;
        Ok(value)
    }

    /// Moves past the `[n]u8` of a `@lazy` field, reading none of it.
    pub(super) fn range(&mut self, spec: &FieldSpec) -> Result<Value, LunitteError> {
        let FieldSpec::Array { len, .. } = spec else {
            return Err(spec_error("`@lazy` needs a `[n]u8` field"));
        };
        let len = self.integer(len)?;
        self.require(len)?;
        let offset = self.pos;
        self.pos += len;
        Ok(Value::Range { offset, len })
    }

    pub(super) fn byte(&mut self) -> Result<u8, LunitteError> {
        self.require(1)?;
        let view = self
            .session
            .read_view(self.host, Offset(self.pos), Length(1))?;
        let byte = view.as_bytes()[0];
        self.pos += 1;
        Ok(byte)
    }

    pub(super) fn primitive(&mut self, ty: &TypeExpr) -> Result<Value, LunitteError> {
        use PrimitiveType as P;
        let primitive =
            named(ty).ok_or_else(|| spec_error(format!("unknown layout type {ty:?}")))?;

        let Some(Length(width)) = primitive.fixed_byte_width() else {
            return match primitive {
                P::Uleb128 => self.leb128(false),
                P::Sleb128 => self.leb128(true),
                P::Zigzag => match self.leb128(false)? {
                    Value::Int(n) => Ok(Value::Int((n >> 1) ^ -(n & 1))),
                    other => Ok(other),
                },
                P::Vlq => self.vlq(),
                P::Text(encoding, true) => self.terminated(encoding),
                _ => Err(spec_error("text needs a length, as in `[n]utf8`")),
            };
        };
        let mut raw = self.load(width)?;
        // Normalize numbers to little-endian; identifiers keep file order.
        let order = match primitive {
            P::Uint(_, o)
            | P::Sint(_, o)
            | P::F16(o)
            | P::Bf16(o)
            | P::F32(o)
            | P::F64(o)
            | P::F80(o)
            | P::F128(o)
            | P::Fixed(_, _, o)
            | P::Unix32(o)
            | P::Unix64(o) => o,
            P::HfsTime => Endianness::Big,
            _ => Endianness::Little,
        };
        if order == Endianness::Big {
            raw.reverse();
        }
        let mut wide = [0_u8; 16];
        wide[..raw.len().min(16)].copy_from_slice(&raw[..raw.len().min(16)]);
        let unsigned = u128::from_le_bytes(wide);
        let bits = u32::try_from(width * 8).unwrap_or(128).min(128);
        let signed = if bits == 128 {
            unsigned.cast_signed()
        } else {
            (unsigned.cast_signed() << (128 - bits)) >> (128 - bits)
        };
        let int = |v: u128| i128::try_from(v).map_or(Value::Wide(v), Value::Int);
        let float = |v: f64| Value::Float(v.to_bits());
        Ok(match primitive {
            P::Uint(..) => int(unsigned),
            P::Sint(..) | P::Unix32(_) | P::Unix64(_) => Value::Int(signed),
            P::F16(_) => float(half_to_f64(unsigned)),
            P::Bf16(_) => float(f64::from(f32::from_bits(low32(unsigned) << 16))),
            P::F32(_) => float(f64::from(f32::from_bits(low32(unsigned)))),
            P::F64(_) => float(f64::from_bits(low64(unsigned))),
            P::F80(_) => Value::Quad(quad_from_f80(unsigned)),
            P::F128(_) => Value::Quad(unsigned),
            #[allow(clippy::cast_precision_loss)]
            P::Fixed(_, frac, _) => float(signed as f64 / 2_f64.powi(i32::from(frac))),
            P::Bool => match unsigned {
                0 | 1 => Value::Bool(unsigned == 1),
                _ => return Err(ParseError::InvalidValue.into()),
            },
            P::Bcd => match (unsigned >> 4, unsigned & 0xF) {
                (high @ 0..=9, low @ 0..=9) => int(high * 10 + low),
                _ => return Err(ParseError::InvalidValue.into()),
            },
            P::Synchsafe => {
                // `raw` was read in file order: most significant byte first.
                if raw.iter().any(|b| b & 0x80 != 0) {
                    return Err(ParseError::InvalidValue.into());
                }
                int(raw.iter().fold(0, |acc, b| (acc << 7) | u128::from(*b)))
            }
            P::Fourcc => Value::Bytes(Arc::new(raw)),
            P::Uuid => Value::Str(Arc::new(uuid_text(&raw))),
            P::Guid => {
                raw[..4].reverse();
                raw[4..6].reverse();
                raw[6..8].reverse();
                Value::Str(Arc::new(uuid_text(&raw)))
            }
            P::DosDatetime => Value::Int(dos_time(low32(unsigned))?),
            P::Filetime => Value::Int(i128::from(low64(unsigned) / 10_000_000) - 11_644_473_600),
            P::HfsTime => int(unsigned).minus(2_082_844_800),
            P::Uleb128 | P::Sleb128 | P::Vlq | P::Zigzag | P::Text(..) => {
                return Err(spec_error("variable-size type read as fixed"));
            }
        })
    }

    pub(super) fn vlq(&mut self) -> Result<Value, LunitteError> {
        let mut out = 0_u128;
        for _ in 0..10 {
            let byte = self.byte()?;
            out = (out << 7) | u128::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return u64::try_from(out)
                    .map(|v| Value::Int(i128::from(v)))
                    .map_err(|_| ParseError::InvalidValue.into());
            }
        }
        Err(ParseError::InvalidValue.into())
    }

    pub(super) fn terminated(&mut self, encoding: TextEncoding) -> Result<Value, LunitteError> {
        let unit = if matches!(encoding, TextEncoding::Utf16(_)) {
            2
        } else {
            1
        };
        let mut raw = Vec::new();
        loop {
            let next = self.load(unit)?;
            if next.iter().all(|b| *b == 0) {
                return decode_text(encoding, raw);
            }
            raw.extend(next);
            if raw.len() > 1 << 20 {
                return Err(ParseError::LimitExceeded.into());
            }
        }
    }

    pub(super) fn leb128(&mut self, signed: bool) -> Result<Value, LunitteError> {
        let mut out = 0_i128;
        for shift in (0..70).step_by(7) {
            let byte = self.byte()?;
            out |= i128::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                if signed && byte & 0x40 != 0 {
                    out -= 1_i128 << (shift + 7);
                }
                let range = if signed {
                    i128::from(i64::MIN)..=i128::from(i64::MAX)
                } else {
                    0..=i128::from(u64::MAX)
                };
                if !range.contains(&out) {
                    break;
                }
                return Ok(Value::Int(out));
            }
        }
        Err(ParseError::InvalidValue.into())
    }

    /// First struct of `list` for which `condition` holds.
    pub(super) fn find(&mut self, list: &Expr, condition: &Expr) -> Result<Value, LunitteError> {
        let Value::List(items) = self.expr(list)? else {
            return Err(spec_error("`find` needs a list"));
        };
        for item in items {
            let Value::Struct(fields) = &item else {
                return Err(spec_error("`find` needs a list of structs"));
            };
            self.count()?;
            self.scopes.push(fields.clone());
            let hit = self.expr(condition);
            self.scopes.pop();
            if hit? == Value::Bool(true) {
                return Ok(item);
            }
        }
        Err(ParseError::ConstraintFailed.into())
    }

    /// Last position of `needle`, scanning backwards from the end of the file.
    pub(super) fn find_last(&mut self, needle: &[u8]) -> Result<u64, LunitteError> {
        let size = self.session.size().0;
        let n = needle.len() as u64;
        if n == 0 || n > PAGE_SIZE {
            return Err(spec_error("`find_last` needs a short, non-empty pattern"));
        }
        let mut end = size;
        while end >= n {
            let start = end.saturating_sub(PAGE_SIZE);
            let view = self
                .session
                .read_view(self.host, Offset(start), Length(end - start))?;
            if let Some(at) = view
                .as_bytes()
                .windows(needle.len())
                .rposition(|w| w == needle)
            {
                return Ok(start + at as u64);
            }
            if start == 0 {
                break;
            }
            // Overlap windows so a match across the boundary is not missed.
            end = start + n - 1;
        }
        Err(ParseError::UnexpectedTag {
            expected: needle.to_vec(),
            actual: Vec::new(),
        }
        .into())
    }
}
