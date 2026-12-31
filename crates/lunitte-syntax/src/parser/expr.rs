//! Expressions.

use super::{
    BinaryOp, Expr, ExprKind, Frame, InspectClause, Keyword, MatchArm, ParseSyntaxError, Parser,
    Role, Stmt, TokenKind, UnaryOp, Within,
};

impl Parser<'_> {
    pub(super) fn parse_expr(&mut self) -> Result<Expr, ParseSyntaxError> {
        self.parse_binary(0)
    }

    /// What follows `match`, as a statement or as a value.
    pub(super) fn parse_match(&mut self) -> Result<(Expr, Vec<MatchArm>), ParseSyntaxError> {
        self.with_head(false, Self::parse_arms)
    }

    pub(super) fn parse_arms(&mut self) -> Result<(Expr, Vec<MatchArm>), ParseSyntaxError> {
        let scrutinee = self.with_head(true, Self::parse_expr)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            self.open(Frame::Block);
            self.within = Within::Pattern;
            let pattern = self.parse_expr();
            self.within = Within::Code;
            let pattern = pattern?;
            let guard = if self.eat_kw(Keyword::If) {
                Some(self.with_head(true, Self::parse_expr)?)
            } else {
                None
            };
            self.expect(&TokenKind::Arrow, "`->`")?;
            let body = if self.check(&TokenKind::LBrace) {
                Stmt::Block(self.parse_block()?)
            } else if self.eat_kw(Keyword::Return) {
                if self.check(&TokenKind::Comma) || self.check(&TokenKind::RBrace) {
                    Stmt::Return(None)
                } else {
                    Stmt::Return(Some(self.parse_expr()?))
                }
            } else if self.eat_kw(Keyword::Emit) {
                Stmt::Emit(self.parse_expr()?)
            } else if self.eat_kw(Keyword::Defer) {
                Stmt::Defer(self.parse_expr()?)
            } else if self.eat_word("break") {
                Stmt::Break
            } else if self.eat_word("continue") {
                Stmt::Continue
            } else {
                let expr = self.parse_expr()?;
                if self.eat(&TokenKind::Eq) {
                    Stmt::Assign {
                        target: expr,
                        value: self.parse_expr()?,
                    }
                } else {
                    Stmt::Expr(expr)
                }
            };
            let _ = self.eat(&TokenKind::Comma);
            self.close();
            arms.push(MatchArm {
                pattern,
                guard,
                body,
            });
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok((scrutinee, arms))
    }

    /// Precedence climbing: `||`, `&&`, comparisons, ranges, `|`, `^`, `&`,
    /// `<< >>`, `+ -`, `* / %`.
    pub(super) fn parse_binary(&mut self, min: u8) -> Result<Expr, ParseSyntaxError> {
        let start = self.current().span.start;
        let depth = self.depth;
        let mut left = self.parse_cast()?;
        loop {
            // `<<` and `>>` are two tokens with nothing between, so that
            // `Codec<[]u8>>` still closes two type argument lists.
            let shift = self.shift();
            let (op, level) = match self.current().kind {
                _ if shift.is_some() => (shift, 8),
                // In a pattern `1 | 5..=9` is two alternatives.
                TokenKind::Pipe if self.within == Within::Pattern => (Some(BinaryOp::BitOr), 3),
                TokenKind::Pipe => (Some(BinaryOp::BitOr), 5),
                TokenKind::Caret => (Some(BinaryOp::BitXor), 6),
                TokenKind::Amp => (Some(BinaryOp::BitAnd), 7),
                TokenKind::OrOr => (Some(BinaryOp::Or), 1),
                TokenKind::AndAnd => (Some(BinaryOp::And), 2),
                TokenKind::EqEq => (Some(BinaryOp::Eq), 3),
                TokenKind::BangEq => (Some(BinaryOp::Ne), 3),
                TokenKind::EqEqEq => (Some(BinaryOp::Same), 3),
                TokenKind::Lt => (Some(BinaryOp::Lt), 3),
                TokenKind::LtEq => (Some(BinaryOp::Le), 3),
                TokenKind::Gt => (Some(BinaryOp::Gt), 3),
                TokenKind::GtEq => (Some(BinaryOp::Ge), 3),
                TokenKind::DotDot | TokenKind::DotDotEq => (None, 4),
                TokenKind::Plus => (Some(BinaryOp::Add), 9),
                TokenKind::Minus => (Some(BinaryOp::Sub), 9),
                TokenKind::Star => (Some(BinaryOp::Mul), 10),
                TokenKind::Slash => (Some(BinaryOp::Div), 10),
                TokenKind::Percent => (Some(BinaryOp::Rem), 10),
                _ => break,
            };
            if level <= min {
                break;
            }
            self.nest()?;
            if shift.is_some() {
                self.advance();
            }
            let inclusive = self.advance().kind == TokenKind::DotDotEq;
            let right = self.parse_binary(level)?;
            let kind = match op {
                Some(op) => ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                None => ExprKind::Range {
                    start: Box::new(left),
                    end: Box::new(right),
                    inclusive,
                },
            };
            left = self.node(start, kind);
        }
        self.depth = depth;
        Ok(left)
    }

    pub(super) fn shift(&self) -> Option<BinaryOp> {
        let first = self.current();
        let second = self.tokens.get(self.pos + 1)?;
        if first.span.end != second.span.start {
            return None;
        }
        match (&first.kind, &second.kind) {
            (TokenKind::Lt, TokenKind::Lt) => Some(BinaryOp::Shl),
            (TokenKind::Gt, TokenKind::Gt) => Some(BinaryOp::Shr),
            _ => None,
        }
    }

    pub(super) fn parse_cast(&mut self) -> Result<Expr, ParseSyntaxError> {
        let start = self.current().span.start;
        let mut expr = self.parse_prefix()?;
        let depth = self.depth;
        while self.eat_kw(Keyword::As) {
            self.nest()?;
            let ty = self.parse_type_expr()?;
            let kind = ExprKind::As {
                expr: Box::new(expr),
                ty,
            };
            expr = self.node(start, kind);
        }
        self.depth = depth;
        Ok(expr)
    }

    pub(super) fn parse_prefix(&mut self) -> Result<Expr, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.prefix_node()?;
        self.depth = depth;
        Ok(node)
    }

    pub(super) fn prefix_node(&mut self) -> Result<Expr, ParseSyntaxError> {
        let start = self.current().span.start;
        if self.eat_kw(Keyword::Try) {
            let inner = Box::new(self.parse_prefix()?);
            return Ok(self.node(start, ExprKind::Try(inner)));
        }
        if self.eat_kw(Keyword::Inspect) {
            return self.parse_inspect(start);
        }
        let op = if self.eat(&TokenKind::Bang) {
            Some(UnaryOp::Not)
        } else if self.eat(&TokenKind::Tilde) {
            Some(UnaryOp::BitNot)
        } else if self.eat(&TokenKind::Minus) {
            Some(UnaryOp::Neg)
        } else if self.eat(&TokenKind::Amp) {
            Some(if self.eat_kw(Keyword::Mut) {
                UnaryOp::RefMut
            } else {
                UnaryOp::Ref
            })
        } else {
            None
        };
        if let Some(op) = op {
            let expr = Box::new(self.parse_prefix()?);
            return Ok(self.node(start, ExprKind::Unary { op, expr }));
        }
        self.parse_postfix()
    }

    pub(super) fn parse_inspect(&mut self, start: usize) -> Result<Expr, ParseSyntaxError> {
        let target = Box::new(self.with_head(true, Self::parse_postfix)?);
        if self.eat_kw(Keyword::Using) {
            let format = self.name(Role::Use)?;
            return Ok(self.node(start, ExprKind::InspectAs { target, format }));
        }
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut clauses = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let name = self.expect_ident()?;
            let mut using_format = None;
            let mut nested = Vec::new();
            if self.eat_kw(Keyword::Using) {
                using_format = Some(self.name(Role::Use)?);
            } else if self.eat(&TokenKind::LBrace) {
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    nested.push(self.expect_ident()?);
                    let _ = self.eat(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RBrace, "`}`")?;
            }
            let _ = self.eat(&TokenKind::Comma);
            clauses.push(InspectClause {
                name,
                using_format,
                nested,
            });
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(self.node(start, ExprKind::Inspect { target, clauses }))
    }

    pub(super) fn parse_postfix(&mut self) -> Result<Expr, ParseSyntaxError> {
        let depth = self.depth;
        let mut expr = self.parse_primary()?;
        let start = expr.span.start;

        loop {
            self.nest()?;
            if self.eat(&TokenKind::Dot) {
                let field = self.name(Role::Member)?;
                let kind = ExprKind::Field {
                    target: Box::new(expr),
                    field,
                };
                expr = self.node(start, kind);
            } else if self.check(&TokenKind::ColonColon)
                && self.peek_kind(1) == Some(&TokenKind::Lt)
            {
                self.advance();
                self.advance();
                let mut turbofish = Vec::new();
                while !self.check(&TokenKind::Gt) && !self.check(&TokenKind::Eof) {
                    turbofish.push(self.parse_type_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::Gt, "`>`")?;
                self.expect(&TokenKind::LParen, "`(`")?;
                let args = self.parse_arg_list()?;
                self.expect(&TokenKind::RParen, "`)`")?;
                let kind = ExprKind::Call {
                    callee: Box::new(expr),
                    turbofish,
                    args,
                };
                expr = self.node(start, kind);
            } else if self.eat(&TokenKind::LParen) {
                let args = self.parse_arg_list()?;
                self.expect(&TokenKind::RParen, "`)`")?;
                let kind = ExprKind::Call {
                    callee: Box::new(expr),
                    turbofish: Vec::new(),
                    args,
                };
                expr = self.node(start, kind);
            } else if self.eat(&TokenKind::LBracket) {
                let index = Box::new(self.with_head(false, Self::parse_expr)?);
                self.expect(&TokenKind::RBracket, "`]`")?;
                let kind = ExprKind::Index {
                    target: Box::new(expr),
                    index,
                };
                expr = self.node(start, kind);
            } else {
                break;
            }
        }

        self.depth = depth;
        Ok(expr)
    }

    pub(super) fn parse_arg_list(&mut self) -> Result<Vec<Expr>, ParseSyntaxError> {
        let mut args = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            args.push(self.with_head(false, Self::parse_expr)?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(args)
    }

    pub(super) fn parse_primary(&mut self) -> Result<Expr, ParseSyntaxError> {
        let tok = self.current().clone();
        let start = tok.span.start;
        match tok.kind {
            TokenKind::At if self.within == Within::Annotation => {
                self.advance();
                self.nest()?;
                let nested = self.parse_annotation()?;
                self.depth -= 1;
                Ok(self.node(start, ExprKind::Annotation(Box::new(nested))))
            }
            TokenKind::Keyword(Keyword::Match) => {
                self.advance();
                let (scrutinee, arms) = self.parse_match()?;
                Ok(self.node(
                    start,
                    ExprKind::Match {
                        scrutinee: Box::new(scrutinee),
                        arms,
                    },
                ))
            }
            TokenKind::Int(v) => {
                self.advance();
                Ok(self.node(start, ExprKind::Int(v)))
            }
            TokenKind::Float(text) => {
                self.advance();
                Ok(self.node(start, ExprKind::Float(text)))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(self.node(start, ExprKind::Str(s)))
            }
            TokenKind::Bytes(b) => {
                self.advance();
                Ok(self.node(start, ExprKind::Bytes(b)))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.advance();
                Ok(self.node(start, ExprKind::Bool(true)))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.advance();
                Ok(self.node(start, ExprKind::Bool(false)))
            }
            _ if self.current_name().is_some() => {
                let role = self.reference();
                let name = self.expect_ident()?;
                if name == "_" {
                    return Ok(self.node(start, ExprKind::Wildcard));
                }
                self.mark(role);
                if self.check(&TokenKind::ColonColon) && self.peek_kind(1) != Some(&TokenKind::Lt) {
                    let mut segments = vec![name];
                    while self.check(&TokenKind::ColonColon)
                        && self.peek_kind(1) != Some(&TokenKind::Lt)
                    {
                        self.advance();
                        segments.push(self.name(Role::Segment)?);
                    }
                    // `shapes::Point {`: a module's struct.
                    if self.check(&TokenKind::LBrace) && !self.head {
                        return self.parse_struct_lit(start, Some(segments.join("::")));
                    }
                    return Ok(self.node(start, ExprKind::Path(segments)));
                }
                if self.check(&TokenKind::LBrace) && !self.head {
                    return self.parse_struct_lit(start, Some(name));
                }
                Ok(self.node(start, ExprKind::Ident(name)))
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(&TokenKind::RParen) {
                    return Ok(self.node(start, ExprKind::Tuple(Vec::new())));
                }
                let first = self.with_head(false, Self::parse_expr)?;
                if self.eat(&TokenKind::Comma) {
                    let mut items = vec![first];
                    while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                        items.push(self.with_head(false, Self::parse_expr)?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen, "`)`")?;
                    Ok(self.node(start, ExprKind::Tuple(items)))
                } else {
                    self.expect(&TokenKind::RParen, "`)`")?;
                    Ok(first)
                }
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                    items.push(self.with_head(false, Self::parse_expr)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "`]`")?;
                Ok(self.node(start, ExprKind::Array(items)))
            }
            _ => Err(self.error_here(
                "E0106",
                format!("expected an expression, found {}", tok.kind),
            )),
        }
    }

    pub(super) fn parse_struct_lit(
        &mut self,
        start: usize,
        name: Option<String>,
    ) -> Result<Expr, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let owner = name.clone().unwrap_or_default();
            let field_name = self.name(Role::Initialize(owner))?;
            let val = if self.eat(&TokenKind::Colon) {
                Some(self.with_head(false, Self::parse_expr)?)
            } else {
                None
            };
            fields.push((field_name, val));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(self.node(start, ExprKind::StructLit { name, fields }))
    }
}
