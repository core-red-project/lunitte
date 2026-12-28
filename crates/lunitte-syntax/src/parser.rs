//! Recursive-descent parser for Lunitte v0.1.

use crate::ast::{
    BinaryOp, Block, Expr, FieldSpec, FnDecl, FormatDecl, InspectClause, Item, LayoutBlock,
    LayoutField, MatchArm, Param, Program, SigBlock, Stmt, TypeExpr, VerifyClause,
};
use crate::token::{Keyword, Span, Token, TokenKind};
use std::fmt;

/// Error returned when parsing invalid Lunitte syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseSyntaxError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for ParseSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at {}..{}",
            self.message, self.span.start, self.span.end
        )
    }
}

/// Parses a slice of tokens into a `Program` AST.
pub fn parse(tokens: &[Token]) -> Result<Program, ParseSyntaxError> {
    let mut parser = Parser { tokens, pos: 0 };
    parser.parse_program()
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl Parser<'_> {
    fn current(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .or_else(|| self.tokens.last())
            .unwrap_or(&Token {
                kind: TokenKind::Eof,
                span: Span { start: 0, end: 0 },
            })
    }

    fn peek_kind(&self, offset: usize) -> Option<&TokenKind> {
        self.tokens.get(self.pos + offset).map(|t| &t.kind)
    }

    fn advance(&mut self) -> Token {
        let tok = self.current().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        &self.current().kind == kind
    }

    fn check_kw(&self, kw: Keyword) -> bool {
        matches!(self.current().kind, TokenKind::Keyword(k) if k == kw)
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: Keyword) -> bool {
        if self.check_kw(kw) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, ParseSyntaxError> {
        if self.check(kind) {
            Ok(self.advance())
        } else {
            Err(self.error_here(format!("expected {label}, found {:?}", self.current().kind)))
        }
    }

    fn expect_kw(&mut self, kw: Keyword, label: &str) -> Result<Token, ParseSyntaxError> {
        if self.check_kw(kw) {
            Ok(self.advance())
        } else {
            Err(self.error_here(format!("expected `{label}`")))
        }
    }

    fn expect_ident(&mut self) -> Result<String, ParseSyntaxError> {
        match &self.current().kind {
            TokenKind::Ident(name) => {
                let out = name.clone();
                self.advance();
                Ok(out)
            }
            _ => Err(self.error_here(format!(
                "expected identifier, found {:?}",
                self.current().kind
            ))),
        }
    }

    fn expect_ident_or_contextual(&mut self) -> Result<String, ParseSyntaxError> {
        match &self.current().kind {
            TokenKind::Ident(name) => {
                let out = name.clone();
                self.advance();
                Ok(out)
            }
            TokenKind::Keyword(
                kw @ (Keyword::Layout | Keyword::Sig | Keyword::Meta | Keyword::Chunk),
            ) => {
                let name = match kw {
                    Keyword::Layout => "layout",
                    Keyword::Sig => "sig",
                    Keyword::Meta => "meta",
                    Keyword::Chunk => "chunk",
                    _ => unreachable!(),
                };
                self.advance();
                Ok(name.to_owned())
            }
            _ => Err(self.error_here(format!(
                "expected identifier, found {:?}",
                self.current().kind
            ))),
        }
    }

    fn expect_str(&mut self) -> Result<String, ParseSyntaxError> {
        match &self.current().kind {
            TokenKind::Str(s) => {
                let out = s.clone();
                self.advance();
                Ok(out)
            }
            _ => Err(self.error_here("expected string literal".to_owned())),
        }
    }

    fn error_here(&self, message: String) -> ParseSyntaxError {
        ParseSyntaxError {
            message,
            span: self.current().span,
        }
    }

    fn parse_program(&mut self) -> Result<Program, ParseSyntaxError> {
        let mut items = Vec::new();
        while !self.check(&TokenKind::Eof) {
            if self.check_kw(Keyword::Format) {
                items.push(Item::Format(self.parse_format_decl()?));
            } else if self.check_kw(Keyword::Fn) {
                items.push(Item::Fn(self.parse_fn_decl()?));
            } else {
                return Err(self.error_here(format!(
                    "expected `format` or `fn`, found {:?}",
                    self.current().kind
                )));
            }
        }
        Ok(Program { items })
    }

    fn parse_format_decl(&mut self) -> Result<FormatDecl, ParseSyntaxError> {
        let start = self.expect_kw(Keyword::Format, "format")?.span.start;
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LBrace, "`{`")?;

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
                    _ => return Err(self.error_here(format!("unknown format property `{key}`"))),
                }
                let _ = self.eat(&TokenKind::Comma);
            }
        }

        let end = self.expect(&TokenKind::RBrace, "`}`")?.span.end;
        Ok(FormatDecl {
            name,
            mime,
            ext,
            sig,
            layout,
            meta,
            span: Span { start, end },
        })
    }

    fn parse_sig_block(&mut self) -> Result<SigBlock, ParseSyntaxError> {
        let offset = if self.eat(&TokenKind::At) {
            Some(self.parse_primary()?)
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

    fn parse_layout_block(&mut self) -> Result<LayoutBlock, ParseSyntaxError> {
        let offset = if self.eat(&TokenKind::At) {
            Some(self.parse_primary()?)
        } else {
            None
        };
        let fields = self.parse_layout_fields()?;
        Ok(LayoutBlock { offset, fields })
    }

    fn parse_layout_fields(&mut self) -> Result<Vec<LayoutField>, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let name = self.expect_ident_or_contextual()?;
            let offset = if self.eat(&TokenKind::At) {
                Some(self.parse_primary()?)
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
            let _ = self.eat(&TokenKind::Comma);
            fields.push(LayoutField {
                name,
                offset,
                spec,
                constraint,
            });
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(fields)
    }

    fn parse_field_spec(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        if self.eat_kw(Keyword::Chunk) {
            let tag = if !self.check(&TokenKind::LBrace)
                && !self.check_kw(Keyword::As)
                && !self.check_kw(Keyword::Until)
            {
                Some(self.parse_primary()?)
            } else {
                None
            };
            let binding = if self.eat_kw(Keyword::As) {
                Some(self.expect_ident()?)
            } else {
                None
            };
            let fields = self.parse_layout_fields()?;
            let fields = self.expand_chunk(tag, fields)?;
            Ok(FieldSpec::Chunk { binding, fields })
        } else if self.eat(&TokenKind::LBracket) {
            let len = self.parse_expr()?;
            self.expect(&TokenKind::RBracket, "`]`")?;
            let elem = Box::new(self.parse_field_spec()?);
            Ok(FieldSpec::Array { len, elem })
        } else if self.eat_kw(Keyword::Repeat) {
            let inner = Box::new(self.parse_field_spec()?);
            let binding = if self.eat_kw(Keyword::As) {
                Some(self.expect_ident()?)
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
    fn expand_chunk(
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
        };
        let mut take = |name: &str| {
            let index = declared.iter().position(|f| f.name == name)?;
            Some(declared.remove(index))
        };
        let data = take("data")
            .unwrap_or_else(|| field("data", array(Expr::Ident("len".to_owned())), None));
        let crc = take("crc").unwrap_or_else(|| field("crc", typed("u32be"), None));
        if let Some(extra) = declared.first() {
            return Err(self.error_here(format!(
                "a chunk only declares `data` and `crc`, found `{}`",
                extra.name
            )));
        }
        Ok(vec![
            field("len", typed("u32be"), None),
            field("kind", array(Expr::Int(4)), tag),
            data,
            crc,
        ])
    }

    fn parse_meta_block(&mut self) -> Result<Vec<(String, Expr)>, ParseSyntaxError> {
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

    fn parse_fn_decl(&mut self) -> Result<FnDecl, ParseSyntaxError> {
        let start = self.expect_kw(Keyword::Fn, "fn")?.span.start;
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LParen, "`(`")?;

        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let param_name = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_expr()?;
            params.push(Param {
                name: param_name,
                ty,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        self.expect(&TokenKind::Arrow, "`->`")?;
        let ret = self.parse_type_expr()?;

        let mut errors = Vec::new();
        if self.eat(&TokenKind::Bang) {
            loop {
                errors.push(self.parse_type_expr()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        let mut caps = Vec::new();
        if self.eat_kw(Keyword::With) {
            loop {
                caps.push(self.parse_expr()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        let body = self.parse_block()?;
        let end = self.current().span.end;
        Ok(FnDecl {
            name,
            params,
            ret,
            errors,
            caps,
            body,
            span: Span { start, end },
        })
    }

    fn parse_type_expr(&mut self) -> Result<TypeExpr, ParseSyntaxError> {
        if self.eat(&TokenKind::Amp) {
            let mutable = self.eat_kw(Keyword::Mut);
            let inner = Box::new(self.parse_type_expr()?);
            return Ok(TypeExpr::Ref { mutable, inner });
        }

        if self.eat(&TokenKind::LBracket) {
            let len = Box::new(self.parse_expr()?);
            self.expect(&TokenKind::RBracket, "`]`")?;
            let elem = Box::new(self.parse_type_expr()?);
            return Ok(TypeExpr::Array { len, elem });
        }

        if self.eat_kw(Keyword::Void) {
            return Ok(TypeExpr::Void);
        }

        let mut segments = vec![self.expect_ident()?];
        while self.eat(&TokenKind::ColonColon) {
            segments.push(self.expect_ident()?);
        }
        Ok(TypeExpr::Path(segments))
    }

    fn parse_block(&mut self) -> Result<Block, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Block { stmts })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseSyntaxError> {
        if self.eat_kw(Keyword::Let) {
            let mutable = self.eat_kw(Keyword::Mut);
            let name = self.expect_ident_or_contextual()?;
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::Eq, "`=`")?;
            let value = self.parse_expr()?;
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Let {
                mutable,
                name,
                ty,
                value,
            });
        }

        if self.eat_kw(Keyword::Defer) {
            let expr = self.parse_expr()?;
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Defer(expr));
        }

        if self.eat_kw(Keyword::Return) {
            let expr = if self.check(&TokenKind::Semi) {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Return(expr));
        }

        if self.eat_kw(Keyword::Emit) {
            let expr = self.parse_expr()?;
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Emit(expr));
        }

        if self.eat_kw(Keyword::For) {
            let binding = self.expect_ident_or_contextual()?;
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type_expr()?)
            } else {
                None
            };
            self.expect_kw(Keyword::In, "in")?;
            let iter = self.parse_expr()?;
            let body = self.parse_block()?;
            return Ok(Stmt::For {
                binding,
                ty,
                iter,
                body,
            });
        }

        if self.eat_kw(Keyword::If) {
            let cond = self.parse_expr()?;
            let then_branch = self.parse_block()?;
            let else_branch = if self.eat_kw(Keyword::Else) {
                Some(self.parse_block()?)
            } else {
                None
            };
            return Ok(Stmt::If {
                cond,
                then_branch,
                else_branch,
            });
        }

        if self.eat_kw(Keyword::Match) {
            let scrutinee = self.parse_expr()?;
            self.expect(&TokenKind::LBrace, "`{`")?;
            let mut arms = Vec::new();
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let pattern = self.parse_expr()?;
                self.expect(&TokenKind::Arrow, "`->`")?;
                let body = if self.eat_kw(Keyword::Return) {
                    let val = self.parse_expr()?;
                    Stmt::Return(Some(val))
                } else {
                    Stmt::Expr(self.parse_expr()?)
                };
                let _ = self.eat(&TokenKind::Comma);
                arms.push(MatchArm { pattern, body });
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
            return Ok(Stmt::Match { scrutinee, arms });
        }

        let expr = self.parse_expr()?;
        self.expect(&TokenKind::Semi, "`;`")?;
        Ok(Stmt::Expr(expr))
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseSyntaxError> {
        self.parse_equality()
    }

    fn parse_equality(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_range()?;
        loop {
            let op = if self.eat(&TokenKind::EqEq) {
                BinaryOp::Eq
            } else if self.eat(&TokenKind::BangEq) {
                BinaryOp::Ne
            } else {
                break;
            };
            let right = self.parse_range()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_range(&mut self) -> Result<Expr, ParseSyntaxError> {
        let expr = self.parse_additive()?;
        if self.eat(&TokenKind::DotDotEq) {
            let end = self.parse_additive()?;
            return Ok(Expr::Range {
                start: Box::new(expr),
                end: Box::new(end),
                inclusive: true,
            });
        }
        if self.eat(&TokenKind::DotDot) {
            let end = self.parse_additive()?;
            return Ok(Expr::Range {
                start: Box::new(expr),
                end: Box::new(end),
                inclusive: false,
            });
        }
        Ok(expr)
    }

    fn parse_additive(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_multiplicative()?;
        loop {
            let op = if self.eat(&TokenKind::Plus) {
                BinaryOp::Add
            } else if self.eat(&TokenKind::Minus) {
                BinaryOp::Sub
            } else {
                break;
            };
            let right = self.parse_multiplicative()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_cast()?;
        while self.eat(&TokenKind::Star) {
            let right = self.parse_cast()?;
            expr = Expr::Binary {
                op: BinaryOp::Mul,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_cast(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_prefix()?;
        while self.eat_kw(Keyword::As) {
            let ty = self.parse_type_expr()?;
            expr = Expr::As {
                expr: Box::new(expr),
                ty,
            };
        }
        Ok(expr)
    }

    fn parse_prefix(&mut self) -> Result<Expr, ParseSyntaxError> {
        if self.eat_kw(Keyword::Try) {
            return Ok(Expr::Try(Box::new(self.parse_prefix()?)));
        }
        if self.eat_kw(Keyword::Inspect) {
            return self.parse_inspect();
        }
        self.parse_postfix()
    }

    fn parse_inspect(&mut self) -> Result<Expr, ParseSyntaxError> {
        let target = Box::new(self.parse_postfix()?);
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut clauses = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let name = self.expect_ident_or_contextual()?;
            let mut using_format = None;
            let mut nested = Vec::new();
            if self.eat_kw(Keyword::Using) {
                using_format = Some(self.expect_ident()?);
            } else if self.eat(&TokenKind::LBrace) {
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    nested.push(self.expect_ident_or_contextual()?);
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
        Ok(Expr::Inspect { target, clauses })
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_primary()?;

        loop {
            if self.eat(&TokenKind::Dot) {
                let field = self.expect_ident_or_contextual()?;
                expr = Expr::Field {
                    target: Box::new(expr),
                    field,
                };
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
                expr = Expr::Call {
                    callee: Box::new(expr),
                    turbofish,
                    args,
                };
            } else if self.eat(&TokenKind::LParen) {
                let args = self.parse_arg_list()?;
                self.expect(&TokenKind::RParen, "`)`")?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    turbofish: Vec::new(),
                    args,
                };
            } else if self.eat(&TokenKind::LBracket) {
                let index = Box::new(self.parse_expr()?);
                self.expect(&TokenKind::RBracket, "`]`")?;
                expr = Expr::Index {
                    target: Box::new(expr),
                    index,
                };
            } else {
                break;
            }
        }

        Ok(expr)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, ParseSyntaxError> {
        let mut args = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            args.push(self.parse_expr()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseSyntaxError> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::Int(v) => {
                self.advance();
                Ok(Expr::Int(v))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::Str(s))
            }
            TokenKind::Bytes(b) => {
                self.advance();
                Ok(Expr::Bytes(b))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.advance();
                Ok(Expr::Bool(true))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.advance();
                Ok(Expr::Bool(false))
            }
            TokenKind::Keyword(
                kw @ (Keyword::Layout | Keyword::Sig | Keyword::Meta | Keyword::Chunk),
            ) => {
                self.advance();
                let name = match kw {
                    Keyword::Layout => "layout",
                    Keyword::Sig => "sig",
                    Keyword::Meta => "meta",
                    Keyword::Chunk => "chunk",
                    _ => unreachable!(),
                };
                Ok(Expr::Ident(name.to_owned()))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if name == "_" {
                    return Ok(Expr::Wildcard);
                }
                if self.check(&TokenKind::ColonColon) && self.peek_kind(1) != Some(&TokenKind::Lt) {
                    let mut segments = vec![name];
                    while self.check(&TokenKind::ColonColon)
                        && self.peek_kind(1) != Some(&TokenKind::Lt)
                    {
                        self.advance();
                        segments.push(self.expect_ident()?);
                    }
                    return Ok(Expr::Path(segments));
                }
                if self.check(&TokenKind::LBrace)
                    && name.chars().next().is_some_and(char::is_uppercase)
                {
                    return self.parse_struct_lit(Some(name));
                }
                Ok(Expr::Ident(name))
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(&TokenKind::RParen) {
                    return Ok(Expr::Tuple(Vec::new()));
                }
                let first = self.parse_expr()?;
                if self.eat(&TokenKind::Comma) {
                    let mut items = vec![first];
                    while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                        items.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen, "`)`")?;
                    Ok(Expr::Tuple(items))
                } else {
                    self.expect(&TokenKind::RParen, "`)`")?;
                    Ok(first)
                }
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                    items.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "`]`")?;
                Ok(Expr::Array(items))
            }
            _ => Err(self.error_here(format!("unexpected token in expression: {:?}", tok.kind))),
        }
    }

    fn parse_struct_lit(&mut self, name: Option<String>) -> Result<Expr, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let field_name = self.expect_ident()?;
            let val = if self.eat(&TokenKind::Colon) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            fields.push((field_name, val));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Expr::StructLit { name, fields })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    #[test]
    fn parses_example_baseline_end_to_end() {
        let src = include_str!("../../../example.txt");
        let Ok(tokens) = lex(src) else {
            panic!("example.txt should lex cleanly");
        };
        let Ok(program) = parse(&tokens) else {
            if let Err(err) = parse(&tokens) {
                panic!("example.txt should parse cleanly: {err}");
            }
            unreachable!();
        };
        assert_eq!(program.items.len(), 8);
        assert!(matches!(&program.items[0], Item::Format(f) if f.name == "Png"));
        assert!(matches!(&program.items[1], Item::Fn(f) if f.name == "audit_image"));
        assert!(matches!(&program.items[7], Item::Fn(f) if f.name == "patch_header"));
    }
}
