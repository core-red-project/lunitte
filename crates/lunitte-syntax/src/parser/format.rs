//! `format` declarations.

use super::{
    Annotation, Declared, Expr, ExprKind, FieldSpec, FormatDecl, Frame, Keyword, LayoutBlock,
    LayoutField, ParseSyntaxError, Parser, PrimitiveType, Role, SigBlock, Span, TokenKind,
    TypeExpr, VerifyClause,
};

/// `@endian` gives unsuffixed multi-byte types in a format their byte order.
pub(super) fn apply_endian(fields: &mut [LayoutField], order: &str) {
    fn walk(spec: &mut FieldSpec, order: &str) {
        match spec {
            FieldSpec::Struct { fields } | FieldSpec::Chunk { fields, .. } => {
                apply_endian(fields, order);
            }
            FieldSpec::Array { elem, .. } => walk(elem, order),
            FieldSpec::Repeat { inner, .. } => walk(inner, order),
            FieldSpec::Via { input, .. } => walk(input, order),
            FieldSpec::Match { arms, .. } => {
                for arm in arms {
                    walk(&mut arm.1, order);
                }
            }
            FieldSpec::Typed { ty, .. } => {
                if let TypeExpr::Path(path) = ty
                    && let Some(name) = path.last_mut()
                    && PrimitiveType::from_name(name).is_none()
                    && PrimitiveType::from_name(&format!("{name}{order}")).is_some()
                {
                    name.push_str(order);
                }
            }
            FieldSpec::Bits { .. } | FieldSpec::Value(_) => {}
        }
    }
    for field in fields {
        walk(&mut field.spec, order);
    }
}

impl Parser<'_> {
    /// `@endian` changes the layout; the rest is for the checker.
    pub(super) fn apply_format_annotation(
        &self,
        decl: &mut FormatDecl,
        annotation: &Annotation,
    ) -> Result<(), ParseSyntaxError> {
        if annotation.name != "endian" {
            return Ok(());
        }
        let order = match annotation.args.as_slice() {
            [
                Expr {
                    kind: ExprKind::Ident(order),
                    ..
                },
            ] if order == "little" => "le",
            [
                Expr {
                    kind: ExprKind::Ident(order),
                    ..
                },
            ] if order == "big" => "be",
            _ => {
                return Err(
                    self.error_here("E0107", "expected `@endian(little)` or `(big)`".to_owned())
                );
            }
        };
        if let Some(layout) = &mut decl.layout {
            apply_endian(&mut layout.fields, order);
        }
        Ok(())
    }

    pub(super) fn parse_format_decl(&mut self) -> Result<FormatDecl, ParseSyntaxError> {
        let start = self.expect_kw(Keyword::Format, "format")?.span.start;
        let name = self.name(Role::Declaration(Declared::Format))?;
        self.open(Frame::Format);
        let extends = if self.eat_word("extends") {
            Some(self.name(Role::Use)?)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "`{`")?;

        let mut require = Vec::new();
        let mut mime = None;
        let mut ext = Vec::new();
        let mut sig = None;
        let mut layout = None;
        let mut meta = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.eat_kw(Keyword::Sig) {
                sig = Some(self.parse_sig_block()?);
            } else if self.eat_kw(Keyword::Layout) {
                layout = Some(self.parse_layout_block()?);
            } else if self.eat_kw(Keyword::Meta) {
                meta = self.parse_meta_block()?;
            } else if self.eat_word("require") {
                self.expect(&TokenKind::LBrace, "`{`")?;
                while !self.eat(&TokenKind::RBrace) {
                    require.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        self.expect(&TokenKind::RBrace, "`}`")?;
                        break;
                    }
                }
            } else {
                let key = self.expect_ident()?;
                self.expect(&TokenKind::Colon, "`:`")?;
                match key.as_str() {
                    "mime" => mime = Some(self.expect_str()?),
                    "ext" => {
                        self.expect(&TokenKind::LBracket, "`[`")?;
                        while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                            ext.push(self.expect_str()?);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(&TokenKind::RBracket, "`]`")?;
                    }
                    _ => {
                        return Err(
                            self.error_here("E0108", format!("unknown format property `{key}`"))
                        );
                    }
                }
                let _ = self.eat(&TokenKind::Comma);
            }
        }

        let end = self.expect(&TokenKind::RBrace, "`}`")?.span.end;
        self.close();
        Ok(FormatDecl {
            name,
            mime,
            ext,
            sig,
            layout,
            meta,
            extends,
            require,
            span: Span { start, end },
            annotations: Vec::new(),
        })
    }

    pub(super) fn parse_sig_block(&mut self) -> Result<SigBlock, ParseSyntaxError> {
        let offset = if self.eat(&TokenKind::At) {
            Some(self.with_head(true, Self::parse_primary)?)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut patterns = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            patterns.push(self.parse_expr()?);
            let _ = self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(SigBlock { offset, patterns })
    }

    pub(super) fn parse_layout_block(&mut self) -> Result<LayoutBlock, ParseSyntaxError> {
        let offset = if self.eat(&TokenKind::At) {
            Some(self.with_head(true, Self::parse_primary)?)
        } else {
            None
        };
        let fields = self.parse_layout_fields()?;
        Ok(LayoutBlock { offset, fields })
    }

    pub(super) fn parse_layout_fields(&mut self) -> Result<Vec<LayoutField>, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let annotations = self.parse_annotations()?;
            // `open` is a modifier only when another name follows it.
            let open = self.is_word("open")
                && !matches!(
                    self.peek_kind(1),
                    Some(TokenKind::Colon | TokenKind::At) | None
                );
            if open {
                self.advance();
            }
            let name = self.name(Role::Bind)?;
            let offset = if self.eat(&TokenKind::At) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::Colon, "`:`")?;
            let spec = self.parse_field_spec()?;
            let constraint = if self.eat(&TokenKind::EqEq) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            let derive = if self.eat_word("derive") {
                Some(self.parse_expr()?)
            } else {
                None
            };
            let _ = self.eat(&TokenKind::Comma);
            fields.push(LayoutField {
                name,
                offset,
                spec,
                constraint,
                derive,
                open,
                annotations,
            });
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(fields)
    }

    pub(super) fn parse_field_spec(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.field_spec_node()?;
        self.depth = depth;
        Ok(node)
    }

    pub(super) fn field_spec_node(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let spec = self.parse_base_spec()?;
        if !self.eat_word("via") {
            return Ok(spec);
        }
        Ok(FieldSpec::Via {
            input: Box::new(spec),
            codec: self.name(Role::Use)?,
        })
    }

    pub(super) fn parse_bits(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let lsb_first = self.eat_word("lsb");
        if !lsb_first {
            self.eat_word("msb");
        }
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let name = self.name(Role::Bind)?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.expect_ident()?;
            let width = ty
                .strip_prefix('u')
                .and_then(|w| w.parse::<u8>().ok())
                .filter(|w| (1..=64).contains(w))
                .ok_or_else(|| {
                    self.error_here("E0109", format!("expected `u1`..`u64`, found `{ty}`"))
                })?;
            fields.push((name, width));
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RBrace, "`}`")?;
                break;
            }
        }
        let total: u32 = fields.iter().map(|f| u32::from(f.1)).sum();
        if total == 0 || total > 64 || !total.is_multiple_of(8) {
            return Err(self.error_here(
                "E0110",
                format!(
                    "`bits` must add up to a whole number of bytes, at most 64 bits (got {total})"
                ),
            ));
        }
        Ok(FieldSpec::Bits { lsb_first, fields })
    }

    pub(super) fn parse_layout_match(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let on = self.with_head(true, Self::parse_expr)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let pattern = self.parse_expr()?;
            let pattern = (pattern.kind != ExprKind::Wildcard).then_some(pattern);
            self.expect(&TokenKind::Arrow, "`->`")?;
            arms.push((pattern, self.parse_field_spec()?));
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RBrace, "`}`")?;
                break;
            }
        }
        Ok(FieldSpec::Match { on, arms })
    }

    pub(super) fn parse_base_spec(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let bits_follow = matches!(self.peek_kind(1), Some(TokenKind::LBrace))
            || matches!(self.peek_kind(1), Some(TokenKind::Ident(n)) if n == "msb" || n == "lsb");
        let value_follows = !matches!(
            self.peek_kind(1),
            Some(TokenKind::Comma | TokenKind::RBrace) | None
        );
        if self.is_word("value") && value_follows {
            self.advance();
            Ok(FieldSpec::Value(self.parse_expr()?))
        } else if self.is_word("bits") && bits_follow {
            self.advance();
            self.parse_bits()
        } else if self.eat_kw(Keyword::Match) {
            self.parse_layout_match()
        } else if self.eat_kw(Keyword::Chunk) {
            let tag = if !self.check(&TokenKind::LBrace)
                && !self.check_kw(Keyword::As)
                && !self.check_kw(Keyword::Until)
            {
                Some(self.with_head(true, Self::parse_primary)?)
            } else {
                None
            };
            let binding = if self.eat_kw(Keyword::As) {
                Some(self.name(Role::Bind)?)
            } else {
                None
            };
            let fields = self.parse_layout_fields()?;
            let fields = self.expand_chunk(tag, fields)?;
            Ok(FieldSpec::Chunk { binding, fields })
        } else if self.eat(&TokenKind::LBracket) {
            let len = self.parse_expr()?;
            self.expect(&TokenKind::RBracket, "`]`")?;
            // `via` applies to the whole array, not to its element.
            let elem = Box::new(self.parse_base_spec()?);
            Ok(FieldSpec::Array { len, elem })
        } else if self.eat_kw(Keyword::Repeat) {
            let inner = Box::new(self.parse_field_spec()?);
            let binding = if self.eat_kw(Keyword::As) {
                Some(self.name(Role::Bind)?)
            } else {
                None
            };
            self.expect_kw(Keyword::Until, "until")?;
            let until = self.parse_expr()?;
            Ok(FieldSpec::Repeat {
                inner,
                binding,
                until,
            })
        } else if self.eat_kw(Keyword::Struct) {
            let fields = self.parse_layout_fields()?;
            Ok(FieldSpec::Struct { fields })
        } else {
            let ty = self.parse_type_expr()?;
            let verify = if self.eat_kw(Keyword::Verify) {
                let algorithm = self.expect_ident()?;
                self.expect(&TokenKind::LBrace, "`{`")?;
                self.expect_kw(Keyword::Covers, "covers")?;
                self.expect(&TokenKind::Colon, "`:`")?;
                let covers = self.parse_expr()?;
                let _ = self.eat(&TokenKind::Comma);
                self.expect(&TokenKind::RBrace, "`}`")?;
                Some(VerifyClause { algorithm, covers })
            } else {
                None
            };
            Ok(FieldSpec::Typed { ty, verify })
        }
    }

    /// `chunk` is sugar for `len: u32be, kind: [4]u8, data: [len]u8, crc: u32be`.
    pub(super) fn expand_chunk(
        &self,
        tag: Option<Expr>,
        mut declared: Vec<LayoutField>,
    ) -> Result<Vec<LayoutField>, ParseSyntaxError> {
        let typed = |name: &str| FieldSpec::Typed {
            ty: TypeExpr::Path(vec![name.to_owned()]),
            verify: None,
        };
        let array = |len: Expr| FieldSpec::Array {
            len,
            elem: Box::new(typed("u8")),
        };
        let field = |name: &str, spec, constraint| LayoutField {
            name: name.to_owned(),
            offset: None,
            spec,
            constraint,
            derive: None,
            open: false,
            annotations: Vec::new(),
        };
        let mut take = |name: &str| {
            let index = declared.iter().position(|f| f.name == name)?;
            Some(declared.remove(index))
        };
        let data = take("data").unwrap_or_else(|| {
            field(
                "data",
                array(Expr::from(ExprKind::Ident("len".to_owned()))),
                None,
            )
        });
        let crc = take("crc").unwrap_or_else(|| field("crc", typed("u32be"), None));
        if let Some(extra) = declared.first() {
            return Err(self.error_here(
                "E0111",
                format!(
                    "a chunk only declares `data` and `crc`, found `{}`",
                    extra.name
                ),
            ));
        }
        Ok(vec![
            field("len", typed("u32be"), None),
            field("kind", array(Expr::from(ExprKind::Int(4))), tag),
            data,
            crc,
        ])
    }

    pub(super) fn parse_meta_block(&mut self) -> Result<Vec<(String, Expr)>, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut entries = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let key = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let val = self.parse_expr()?;
            let _ = self.eat(&TokenKind::Comma);
            entries.push((key, val));
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(entries)
    }
}
