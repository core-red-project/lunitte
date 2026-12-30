//! Walking a layout, field by field.

use super::{
    Arc, Crc32, Done, Evaluator, Expr, ExprKind, FieldSpec, LayoutField, Length, LunitteError,
    MAX_DECOMPRESSED, MAX_DEPTH, Offset, PAGE_SIZE, ParseError, PrimitiveType, Saved, TypeExpr,
    Value, decode_text, is_u8, named, spec_error,
};

impl Evaluator<'_> {
    /// Reads `fields` into the innermost scope, then runs their checksums.
    /// With `chunk`, `data` is confined to exactly `len` bytes.
    pub(super) fn fields(
        &mut self,
        fields: &[LayoutField],
        chunk: bool,
    ) -> Result<(), LunitteError> {
        let mut spans = Vec::with_capacity(fields.len());
        if let Some(Done::Fields(scope, read)) = self.resume() {
            if let Some(last) = self.scopes.last_mut() {
                *last = scope;
            }
            spans = read;
        }
        let depth = self.scopes.len();
        for field in fields.iter().skip(spans.len()) {
            let at = self.mark();
            if let Err(err) = self.field(field, chunk, &mut spans) {
                if self.codecs.paused() {
                    // Structs below this one that paused left theirs behind.
                    self.scopes.truncate(depth);
                    let scope = self.scopes.last_mut().map(std::mem::take);
                    let done = Done::Fields(scope.unwrap_or_default(), spans);
                    self.codecs.save(Saved { at, done });
                }
                return Err(err);
            }
        }
        let spans: Vec<(&str, u64, u64)> = fields
            .iter()
            .zip(spans)
            .map(|(f, (start, end))| (f.name.as_str(), start, end))
            .collect();
        self.verify(fields, &spans)?;
        self.derived(fields)
    }

    /// Reads one field into the innermost scope.
    pub(super) fn field(
        &mut self,
        field: &LayoutField,
        chunk: bool,
        spans: &mut Vec<(u64, u64)>,
    ) -> Result<(), LunitteError> {
        let name = self.intern(&field.name);
        self.path.push(Arc::clone(&name));
        self.count()?;

        let outer = self.limit;
        let sized = chunk && field.name == "data";
        if sized {
            let len = self.integer(&Expr::from(ExprKind::Ident("len".to_owned())))?;
            self.require(len)?;
            self.limit = self.pos + len;
        }

        let resume = match &field.offset {
            Some(expr) => {
                let resume = (self.pos, self.limit);
                self.limit = self.session.size().0;
                self.pos = self.integer(expr)?;
                Some(resume)
            }
            None => None,
        };
        let start = self.pos;
        let value = if field.annotations.iter().any(|a| a.name == "lazy") {
            self.range(&field.spec)?
        } else {
            self.spec(&field.spec)?
        };
        let end = self.pos;
        if let Some((pos, limit)) = resume {
            (self.pos, self.limit) = (pos, limit);
        }
        if sized {
            if end != self.limit {
                return Err(ParseError::InvalidLength(Length(end - start)).into());
            }
            self.limit = outer;
        }

        if let Some(expected) = &field.constraint {
            let expected = self.expr(expected)?;
            if !self.equal(&value, &expected)? {
                return Err(match (expected, value) {
                    (Value::Bytes(expected), Value::Bytes(actual)) => ParseError::UnexpectedTag {
                        expected: expected.to_vec(),
                        actual: actual.to_vec(),
                    },
                    _ => ParseError::ConstraintFailed,
                }
                .into());
            }
        }

        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name, value));
        }
        spans.push((start, end));
        self.path.pop();
        Ok(())
    }

    /// `derive` runs after the struct, so it may refer to later fields.
    pub(super) fn derived(&mut self, fields: &[LayoutField]) -> Result<(), LunitteError> {
        for field in fields {
            let Some(expr) = &field.derive else {
                continue;
            };
            let name = self.intern(&field.name);
            self.path.push(name);
            let expected = self.expr(expr)?;
            let actual = self.expr(&Expr::from(ExprKind::Ident(field.name.clone())))?;
            if !self.equal(&actual, &expected)? {
                return Err(ParseError::ConstraintFailed.into());
            }
            self.path.pop();
        }
        Ok(())
    }

    /// `require` conditions see `layout`, like `meta`.
    pub(super) fn require_all(&mut self, conditions: &[Expr]) -> Result<(), LunitteError> {
        if conditions.is_empty() {
            return Ok(());
        }
        // Lent to the conditions as `layout` and taken back: not copied.
        let fields = self.scopes.pop().unwrap_or_default();
        self.scopes
            .push(vec![(Arc::from("layout"), Value::Struct(fields))]);
        let mut outcome = Ok(());
        for condition in conditions {
            match self.expr(condition) {
                Ok(Value::Bool(true)) => continue,
                Ok(Value::Bool(false)) => {
                    self.path = vec![Arc::from("require")];
                    outcome = Err(ParseError::ConstraintFailed.into());
                }
                Ok(_) => outcome = Err(spec_error("`require` takes comparisons")),
                Err(err) => outcome = Err(err),
            }
            break;
        }
        let fields = match self.scopes.pop().and_then(|mut s| s.pop()) {
            Some((_, Value::Struct(fields))) => fields,
            _ => Vec::new(),
        };
        self.scopes = vec![fields];
        outcome
    }

    /// Checksums run after the whole struct, so they may cover later fields.
    pub(super) fn verify(
        &mut self,
        fields: &[LayoutField],
        spans: &[(&str, u64, u64)],
    ) -> Result<(), LunitteError> {
        for field in fields {
            let FieldSpec::Typed {
                verify: Some(verify),
                ..
            } = &field.spec
            else {
                continue;
            };
            let name = self.intern(&field.name);
            self.path.push(name);
            if verify.algorithm != "CRC32" {
                return Err(spec_error(format!(
                    "unsupported verify algorithm `{}`",
                    verify.algorithm
                )));
            }
            let span = |expr: &Expr| match &expr.kind {
                ExprKind::Ident(n) => spans.iter().find(|s| s.0 == n),
                _ => None,
            };
            let bad_covers = || spec_error("`covers` must name fields of the same struct");
            // Field ranges include both named fields.
            let (start, end) = if let ExprKind::Range { start, end, .. } = &verify.covers.kind {
                (
                    span(start).ok_or_else(bad_covers)?.1,
                    span(end).ok_or_else(bad_covers)?.2,
                )
            } else {
                let s = span(&verify.covers).ok_or_else(bad_covers)?;
                (s.1, s.2)
            };
            let stored = self.integer(&Expr::from(ExprKind::Ident(field.name.clone())))?;
            let stored = u32::try_from(stored).map_err(|_| ParseError::InvalidValue)?;

            let mut crc = Crc32::default();
            let mut at = start;
            while at < end {
                let step = (end - at).min(PAGE_SIZE - at % PAGE_SIZE);
                let view = self
                    .session
                    .read_view(self.host, Offset(at), Length(step))?;
                crc.update(view.as_bytes());
                at += step;
            }
            crc.verify(stored)?;
            self.path.pop();
        }
        Ok(())
    }

    pub(super) fn structure(
        &mut self,
        fields: &[LayoutField],
        chunk: bool,
    ) -> Result<Value, LunitteError> {
        if self.starts.len() > MAX_DEPTH {
            return Err(ParseError::LimitExceeded.into());
        }
        self.starts.push(self.pos);
        self.scopes.push(Vec::with_capacity(fields.len()));
        // On error the scope is left behind; only the outermost one is reported.
        self.fields(fields, chunk)?;
        self.starts.pop();
        Ok(Value::Struct(self.scopes.pop().unwrap_or_default()))
    }

    /// The layout of another format, placed here.
    pub(super) fn nested(&mut self, name: &str) -> Result<Value, LunitteError> {
        let registry = self.registry;
        let layout = registry
            .get(name)
            .and_then(|f| f.layout.as_ref())
            .ok_or_else(|| spec_error(format!("unknown layout type `{name}`")))?;
        self.structure(&layout.fields, false)
    }

    pub(super) fn spec(&mut self, spec: &FieldSpec) -> Result<Value, LunitteError> {
        match spec {
            FieldSpec::Struct { fields } => self.structure(fields, false),
            FieldSpec::Chunk { fields, .. } => self.structure(fields, true),
            FieldSpec::Typed { ty, .. } => match ty {
                TypeExpr::Path(p) if p.len() == 1 && PrimitiveType::from_name(&p[0]).is_none() => {
                    self.nested(&p[0])
                }
                _ => self.primitive(ty),
            },
            FieldSpec::Bits { lsb_first, fields } => self.bits(*lsb_first, fields),
            FieldSpec::Match { on, arms } => {
                let value = self.expr(on)?;
                for (pattern, arm) in arms {
                    let hit = match pattern {
                        Some(pattern) => {
                            let pattern = self.expr(pattern)?;
                            self.equal(&value, &pattern)?
                        }
                        None => true,
                    };
                    if hit {
                        return self.spec(arm);
                    }
                }
                Err(ParseError::ConstraintFailed.into())
            }
            FieldSpec::Via { input, codec } => self.via(input, codec),
            FieldSpec::Value(expr) => self.expr(expr),
            FieldSpec::Array { len, elem } => self.array(len, elem),
            FieldSpec::Repeat {
                inner,
                binding,
                until,
            } => self.repeat(inner, binding.as_deref(), until),
        }
    }

    pub(super) fn array(&mut self, len: &Expr, elem: &FieldSpec) -> Result<Value, LunitteError> {
        let len = self.integer(len)?;
        if let FieldSpec::Typed { ty, verify: None } = elem {
            if is_u8(ty) {
                return self.bytes(len);
            }
            if let Some(PrimitiveType::Text(encoding, false)) = named(ty) {
                let raw = self.load(len)?;
                return decode_text(encoding, raw);
            }
        }
        let mut items = self.resume_items();
        while (items.len() as u64) < len {
            let at = self.mark();
            let before = self.pos;
            let item = self.count().and_then(|()| self.spec(elem));
            let item = self.pausing(item, at, &mut items)?;
            items.push(item);
            if self.pos == before {
                return Err(ParseError::NoProgress.into());
            }
        }
        Ok(Value::List(items))
    }

    pub(super) fn repeat(
        &mut self,
        inner: &FieldSpec,
        binding: Option<&str>,
        until: &Expr,
    ) -> Result<Value, LunitteError> {
        let chunk_binding = match inner {
            FieldSpec::Chunk { binding, .. } => binding.as_deref(),
            _ => None,
        };
        let name = binding.or(chunk_binding).unwrap_or("current");
        let name = self.intern(name);
        // `until end` fills the current region, and may hold nothing.
        let to_end =
            matches!(&until.kind, ExprKind::Ident(n) if n == "end") && self.lookup(until).is_none();
        let mut items = self.resume_items();
        while !(to_end && self.pos >= self.limit) {
            let at = self.mark();
            let before = self.pos;
            let item = self.count().and_then(|()| self.spec(inner));
            let item = self.pausing(item, at, &mut items)?;
            let done = if to_end {
                items.push(item);
                Value::Bool(false)
            } else {
                self.scopes.push(vec![(Arc::clone(&name), item)]);
                let done = self.expr(until)?;
                items.extend(self.scopes.pop().into_iter().flatten().map(|(_, v)| v));
                done
            };
            match done {
                Value::Bool(true) => break,
                Value::Bool(false) if self.pos > before => {}
                Value::Bool(false) => return Err(ParseError::NoProgress.into()),
                _ => return Err(spec_error("`until` must be a comparison")),
            }
        }
        Ok(Value::List(items))
    }

    pub(super) fn bits(
        &mut self,
        lsb_first: bool,
        fields: &[(String, u8)],
    ) -> Result<Value, LunitteError> {
        let total: u32 = fields.iter().map(|f| u32::from(f.1)).sum();
        let bytes = self.load(u64::from(total / 8))?;
        let push = |acc: u64, b: &u8| (acc << 8) | u64::from(*b);
        let word = if lsb_first {
            bytes.iter().rev().fold(0, push)
        } else {
            bytes.iter().fold(0, push)
        };
        let mut used = 0;
        let mut out = Vec::with_capacity(fields.len());
        for (name, width) in fields {
            let width = u32::from(*width);
            let shift = if lsb_first {
                used
            } else {
                total - used - width
            };
            let value = (word >> shift) & (u64::MAX >> (64 - width));
            used += width;
            self.count()?;
            out.push((self.intern(name), Value::Int(i128::from(value))));
        }
        Ok(Value::Struct(out))
    }

    /// Decodes the bytes `input` covers.
    pub(super) fn via(&mut self, input: &FieldSpec, codec: &str) -> Result<Value, LunitteError> {
        let FieldSpec::Array { len, elem } = input else {
            return Err(spec_error("`via` needs a `[n]u8` input"));
        };
        if !matches!(&**elem, FieldSpec::Typed { ty, .. } if is_u8(ty)) {
            return Err(spec_error("`via` needs a `[n]u8` input"));
        }
        let len = self.integer(len)?;
        self.require(len)?;
        let zlib = match codec {
            "Deflate" => false,
            "Zlib" => true,
            user if self.codecs.has(user) => {
                if len > MAX_DECOMPRESSED as u64 {
                    return Err(ParseError::LimitExceeded.into());
                }
                let input = self.load(len)?;
                return self.codecs.decode(user, &input);
            }
            format => {
                // A format parses exactly these bytes, no more.
                let outer = self.limit;
                self.limit = self.pos + len;
                let value = self.nested(format)?;
                if self.pos != self.limit {
                    return Err(ParseError::InvalidLength(Length(len)).into());
                }
                self.limit = outer;
                return Ok(value);
            }
        };
        let packed = self.load(len)?;
        let room = MAX_DECOMPRESSED - self.decompressed;
        let out = if zlib {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, room)
        } else {
            miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, room)
        }
        .map_err(|err| {
            if err.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput {
                ParseError::LimitExceeded
            } else {
                ParseError::InvalidValue
            }
        })?;
        self.decompressed += out.len();
        Ok(Value::Bytes(Arc::new(out)))
    }
}
