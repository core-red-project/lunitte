//! Recursive-descent parser for Lunitte v0.1.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::ast::{
    Annotation, AnnotationDecl, BinaryOp, Block, ClassDecl, EnumDecl, Expr, FieldDecl, FieldSpec,
    FnDecl, FormatDecl, GenericParam, ImplDecl, InspectClause, InterfaceDecl, Item, LayoutBlock,
    LayoutField, MatchArm, Param, Program, Receiver, SigBlock, Stmt, StructDecl, TypeExpr, UnaryOp,
    VerifyClause, Visibility,
};
use crate::token::{Keyword, Span, Token, TokenKind};
use lunitte_core::PrimitiveType;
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
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        exported: false,
        head: false,
        within: Within::Code,
    };
    parser.parse_program()
}

/// What the expression being parsed is part of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Within {
    Code,
    /// The pattern of an arm, where `|` separates whole alternatives.
    Pattern,
    /// An argument of an annotation, where another annotation may be written.
    Annotation,
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    /// How deep the tree being built is here. Every later pass recurses on it.
    depth: usize,
    /// Whether the item being parsed is `pub`.
    exported: bool,
    /// Parsing what comes before a `{`, where a name followed by one is not a
    /// struct literal.
    head: bool,
    within: Within,
}

/// Deeper than this would overflow the stack of a pass over the tree.
const MAX_DEPTH: usize = 256;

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

    /// One level deeper. The caller restores `depth` when its node is built.
    fn nest(&mut self) -> Result<(), ParseSyntaxError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error_here("this nests too deeply".to_owned()));
        }
        Ok(())
    }

    fn advance(&mut self) -> Token {
        let tok = self.current().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    /// Parses with `head` set as given, as inside brackets or before a block.
    fn with_head<T>(
        &mut self,
        head: bool,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseSyntaxError>,
    ) -> Result<T, ParseSyntaxError> {
        let outer = std::mem::replace(&mut self.head, head);
        let result = parse(self);
        self.head = outer;
        result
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
            Err(self.error_here(format!("expected {label}, found {}", self.current().kind)))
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
            _ => Err(self.error_here(format!("expected a name, found {}", self.current().kind))),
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
            _ => Err(self.error_here(format!("expected a name, found {}", self.current().kind))),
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
        let mut spans = Vec::new();
        let mut exported = Vec::new();
        while !self.check(&TokenKind::Eof) {
            let span = self.current().span;
            self.parse_item(&mut items)?;
            spans.resize(items.len(), span);
            exported.resize(items.len(), self.exported);
        }
        crate::link::flatten(&mut items)?;
        let modules = vec![String::new(); items.len()];
        Ok(Program {
            items,
            spans,
            modules,
            exported,
        })
    }

    /// Contextual keywords stay usable as ordinary names (`File::open`).
    fn is_word(&self, word: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Ident(n) if n == word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.advance();
        }
        found
    }

    fn parse_item(&mut self, items: &mut Vec<Item>) -> Result<(), ParseSyntaxError> {
        let annotations = self.parse_annotations()?;
        let visibility = self.parse_visibility();
        self.exported = visibility == Visibility::Public;
        let (mut open, mut is_abstract) = (false, false);
        loop {
            if self.eat_word("open") {
                open = true;
            } else if self.eat_word("abstract") {
                is_abstract = true;
            } else {
                break;
            }
        }

        if self.eat_word("class") {
            items.push(Item::Class(self.parse_class(
                annotations,
                open,
                is_abstract,
            )?));
            return Ok(());
        }
        if open || is_abstract {
            return Err(self.error_here("`open` and `abstract` apply to classes".to_owned()));
        }

        if visibility == Visibility::Protected {
            return Err(self.error_here("`protected` applies to members".to_owned()));
        }
        if visibility == Visibility::Public && (self.is_word("impl") || self.is_word("use")) {
            return Err(self.error_here("`pub` applies to declarations".to_owned()));
        }
        if self.check_kw(Keyword::Fn) {
            let mut decl = self.parse_fn_decl()?;
            decl.annotations = annotations;
            decl.visibility = visibility;
            items.push(Item::Fn(decl));
        } else if self.check_kw(Keyword::Format) {
            let mut decl = self.parse_format_decl()?;
            for annotation in &annotations {
                self.apply_format_annotation(&mut decl, annotation)?;
            }
            decl.annotations = annotations;
            items.push(Item::Format(decl));
        } else if self.eat_kw(Keyword::Struct) {
            let name = self.expect_ident()?;
            let generics = self.parse_generics()?;
            self.expect(&TokenKind::LBrace, "`{`")?;
            let mut fields = Vec::new();
            while !self.eat(&TokenKind::RBrace) {
                let annotations = self.parse_annotations()?;
                let visibility = self.parse_visibility();
                let mut field = self.parse_field(visibility, true)?;
                field.annotations = annotations;
                fields.push(field);
                if !self.eat(&TokenKind::Comma) {
                    self.expect(&TokenKind::RBrace, "`}`")?;
                    break;
                }
            }
            items.push(Item::Struct(StructDecl {
                name,
                generics,
                fields,
                annotations,
            }));
        } else if self.eat_word("enum") {
            items.push(Item::Enum(self.parse_enum(annotations)?));
        } else if self.eat_word("interface") {
            let name = self.expect_ident()?;
            let generics = self.parse_generics()?;
            let extends = if self.eat_word("extends") {
                self.parse_type_list()?
            } else {
                Vec::new()
            };
            let methods = self.parse_methods()?;
            items.push(Item::Interface(InterfaceDecl {
                name,
                generics,
                extends,
                methods,
                annotations,
            }));
        } else if !annotations.is_empty() && !self.is_word("annotation") {
            return Err(self.error_here("an annotation needs a declaration".to_owned()));
        } else if self.eat_word("impl") {
            let generics = self.parse_generics()?;
            let first = self.parse_type_expr()?;
            let (interface, target) = if self.eat_kw(Keyword::For) {
                (Some(first), self.parse_type_expr()?)
            } else {
                (None, first)
            };
            let methods = self.parse_methods()?;
            items.push(Item::Impl(ImplDecl {
                generics,
                interface,
                target,
                methods,
            }));
        } else if self.eat_word("use") {
            self.parse_use(items)?;
        } else if self.eat_word("annotation") {
            let name = self.expect_ident()?;
            let (mut params, mut defaults) = (Vec::new(), Vec::new());
            if self.eat(&TokenKind::LParen) {
                while !self.eat(&TokenKind::RParen) {
                    let name = self.expect_ident_or_contextual()?;
                    self.expect(&TokenKind::Colon, "`:`")?;
                    let ty = self.parse_type_expr()?;
                    params.push(Param {
                        name,
                        ty,
                        annotations: Vec::new(),
                    });
                    defaults.push(if self.eat(&TokenKind::Eq) {
                        Some(self.parse_argument()?)
                    } else {
                        None
                    });
                    if !self.eat(&TokenKind::Comma) {
                        self.expect(&TokenKind::RParen, "`)`")?;
                        break;
                    }
                }
            }
            self.expect(&TokenKind::Semi, "`;`")?;
            items.push(Item::Annotation(AnnotationDecl {
                name,
                params,
                defaults,
                annotations,
            }));
        } else {
            return Err(self.error_here(format!(
                "expected a declaration, found {}",
                self.current().kind
            )));
        }
        Ok(())
    }

    /// `use a::b::C;` or `use a::{B, C};`, one item per imported name.
    fn parse_use(&mut self, items: &mut Vec<Item>) -> Result<(), ParseSyntaxError> {
        let mut path = vec![self.expect_ident()?];
        while self.eat(&TokenKind::ColonColon) {
            if self.eat(&TokenKind::LBrace) {
                while !self.eat(&TokenKind::RBrace) {
                    let mut full = path.clone();
                    full.push(self.expect_ident()?);
                    let alias = self.parse_alias()?;
                    items.push(Item::Use(full, alias));
                    if !self.eat(&TokenKind::Comma) {
                        self.expect(&TokenKind::RBrace, "`}`")?;
                        break;
                    }
                }
                self.expect(&TokenKind::Semi, "`;`")?;
                return Ok(());
            }
            path.push(self.expect_ident()?);
        }
        let alias = self.parse_alias()?;
        self.expect(&TokenKind::Semi, "`;`")?;
        items.push(Item::Use(path, alias));
        Ok(())
    }

    fn parse_alias(&mut self) -> Result<Option<String>, ParseSyntaxError> {
        if self.eat_kw(Keyword::As) {
            return self.expect_ident().map(Some);
        }
        Ok(None)
    }

    fn parse_annotations(&mut self) -> Result<Vec<Annotation>, ParseSyntaxError> {
        let mut out = Vec::new();
        while self.eat(&TokenKind::At) {
            out.push(self.parse_annotation()?);
        }
        Ok(out)
    }

    /// The value of an annotation's argument, which may be another annotation.
    fn parse_argument(&mut self) -> Result<Expr, ParseSyntaxError> {
        let outer = std::mem::replace(&mut self.within, Within::Annotation);
        let argument = self.parse_expr();
        self.within = outer;
        argument
    }

    /// What follows `@`.
    fn parse_annotation(&mut self) -> Result<Annotation, ParseSyntaxError> {
        let name = self.expect_ident()?;
        let (mut args, mut names) = (Vec::new(), Vec::new());
        if self.eat(&TokenKind::LParen) {
            while !self.eat(&TokenKind::RParen) {
                let by_name = self.peek_kind(1) == Some(&TokenKind::Colon);
                names.push(if by_name {
                    let name = self.expect_ident_or_contextual()?;
                    self.advance();
                    Some(name)
                } else {
                    None
                });
                // `@target` names kinds of declaration, some of them keywords.
                let word = match self.current().kind {
                    TokenKind::Keyword(k) if name == "target" => Some(k.as_str()),
                    _ => None,
                };
                args.push(if let Some(word) = word {
                    self.advance();
                    Expr::Ident(word.to_owned())
                } else {
                    self.parse_argument()?
                });
                if !self.eat(&TokenKind::Comma) {
                    self.expect(&TokenKind::RParen, "`)`")?;
                    break;
                }
            }
        }
        Ok(Annotation { name, args, names })
    }

    /// `@endian` changes the layout; the rest is for the checker.
    fn apply_format_annotation(
        &self,
        decl: &mut FormatDecl,
        annotation: &Annotation,
    ) -> Result<(), ParseSyntaxError> {
        if annotation.name != "endian" {
            return Ok(());
        }
        let order = match annotation.args.as_slice() {
            [Expr::Ident(order)] if order == "little" => "le",
            [Expr::Ident(order)] if order == "big" => "be",
            _ => {
                return Err(self.error_here("expected `@endian(little)` or `(big)`".to_owned()));
            }
        };
        if let Some(layout) = &mut decl.layout {
            apply_endian(&mut layout.fields, order);
        }
        Ok(())
    }

    fn parse_visibility(&mut self) -> Visibility {
        if self.eat_word("pub") {
            Visibility::Public
        } else if self.eat_word("protected") {
            Visibility::Protected
        } else {
            Visibility::Default
        }
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>, ParseSyntaxError> {
        let mut out = Vec::new();
        if !self.eat(&TokenKind::Lt) {
            return Ok(out);
        }
        while !self.eat(&TokenKind::Gt) {
            let name = self.expect_ident()?;
            let mut bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                loop {
                    bounds.push(self.parse_type_expr()?);
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            out.push(GenericParam { name, bounds });
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::Gt, "`>`")?;
                break;
            }
        }
        Ok(out)
    }

    fn parse_type_list(&mut self) -> Result<Vec<TypeExpr>, ParseSyntaxError> {
        let mut out = vec![self.parse_type_expr()?];
        while self.eat(&TokenKind::Comma) {
            out.push(self.parse_type_expr()?);
        }
        Ok(out)
    }

    fn parse_field(
        &mut self,
        visibility: Visibility,
        mutable: bool,
    ) -> Result<FieldDecl, ParseSyntaxError> {
        let name = self.expect_ident_or_contextual()?;
        self.expect(&TokenKind::Colon, "`:`")?;
        let ty = self.parse_type_expr()?;
        Ok(FieldDecl {
            name,
            ty,
            visibility,
            mutable,
            annotations: Vec::new(),
        })
    }

    fn parse_methods(&mut self) -> Result<Vec<FnDecl>, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut methods = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let annotations = self.parse_annotations()?;
            let visibility = self.parse_visibility();
            let mut decl = self.parse_fn_decl()?;
            decl.annotations = annotations;
            decl.visibility = visibility;
            methods.push(decl);
        }
        Ok(methods)
    }

    fn parse_class(
        &mut self,
        annotations: Vec<Annotation>,
        open: bool,
        is_abstract: bool,
    ) -> Result<ClassDecl, ParseSyntaxError> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        let extends = if self.eat_word("extends") {
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        let implements = if self.eat_word("implements") {
            self.parse_type_list()?
        } else {
            Vec::new()
        };
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let annotations = self.parse_annotations()?;
            let visibility = self.parse_visibility();
            if self.eat_kw(Keyword::Let) {
                let mutable = self.eat_kw(Keyword::Mut);
                let mut field = self.parse_field(visibility, mutable)?;
                field.annotations = annotations;
                fields.push(field);
                self.expect(&TokenKind::Semi, "`;`")?;
                continue;
            }
            let (mut open, mut is_abstract) = (false, false);
            loop {
                if self.eat_word("open") {
                    open = true;
                } else if self.eat_word("abstract") {
                    is_abstract = true;
                } else {
                    break;
                }
            }
            let mut decl = self.parse_fn_decl()?;
            decl.annotations = annotations;
            decl.visibility = visibility;
            decl.open = open;
            decl.is_abstract = is_abstract;
            methods.push(decl);
        }
        Ok(ClassDecl {
            name,
            generics,
            open,
            is_abstract,
            extends,
            implements,
            fields,
            methods,
            annotations,
        })
    }

    fn parse_enum(&mut self, annotations: Vec<Annotation>) -> Result<EnumDecl, ParseSyntaxError> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut variants = Vec::new();
        let mut variant_annotations = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            variant_annotations.push(self.parse_annotations()?);
            let variant = self.expect_ident()?;
            let mut payload = Vec::new();
            if self.eat(&TokenKind::LParen) {
                payload = self.parse_type_list()?;
                self.expect(&TokenKind::RParen, "`)`")?;
            }
            variants.push((variant, payload));
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RBrace, "`}`")?;
                break;
            }
        }
        Ok(EnumDecl {
            name,
            generics,
            variants,
            variant_annotations,
            annotations,
        })
    }

    fn parse_format_decl(&mut self) -> Result<FormatDecl, ParseSyntaxError> {
        let start = self.expect_kw(Keyword::Format, "format")?.span.start;
        let name = self.expect_ident()?;
        let extends = if self.eat_word("extends") {
            Some(self.expect_ident()?)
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
            extends,
            require,
            span: Span { start, end },
            annotations: Vec::new(),
        })
    }

    fn parse_sig_block(&mut self) -> Result<SigBlock, ParseSyntaxError> {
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

    fn parse_layout_block(&mut self) -> Result<LayoutBlock, ParseSyntaxError> {
        let offset = if self.eat(&TokenKind::At) {
            Some(self.with_head(true, Self::parse_primary)?)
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
            let name = self.expect_ident_or_contextual()?;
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

    fn parse_field_spec(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.field_spec_node()?;
        self.depth = depth;
        Ok(node)
    }

    fn field_spec_node(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let spec = self.parse_base_spec()?;
        if !self.eat_word("via") {
            return Ok(spec);
        }
        Ok(FieldSpec::Via {
            input: Box::new(spec),
            codec: self.expect_ident()?,
        })
    }

    fn parse_bits(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let lsb_first = self.eat_word("lsb");
        if !lsb_first {
            self.eat_word("msb");
        }
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let name = self.expect_ident_or_contextual()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.expect_ident()?;
            let width = ty
                .strip_prefix('u')
                .and_then(|w| w.parse::<u8>().ok())
                .filter(|w| (1..=64).contains(w))
                .ok_or_else(|| self.error_here(format!("expected `u1`..`u64`, found `{ty}`")))?;
            fields.push((name, width));
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RBrace, "`}`")?;
                break;
            }
        }
        let total: u32 = fields.iter().map(|f| u32::from(f.1)).sum();
        if total == 0 || total > 64 || !total.is_multiple_of(8) {
            return Err(self.error_here(format!(
                "`bits` must add up to a whole number of bytes, at most 64 bits (got {total})"
            )));
        }
        Ok(FieldSpec::Bits { lsb_first, fields })
    }

    fn parse_layout_match(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
        let on = self.with_head(true, Self::parse_expr)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            let pattern = match self.parse_expr()? {
                Expr::Wildcard => None,
                pattern => Some(pattern),
            };
            self.expect(&TokenKind::Arrow, "`->`")?;
            arms.push((pattern, self.parse_field_spec()?));
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RBrace, "`}`")?;
                break;
            }
        }
        Ok(FieldSpec::Match { on, arms })
    }

    fn parse_base_spec(&mut self) -> Result<FieldSpec, ParseSyntaxError> {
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
            // `via` applies to the whole array, not to its element.
            let elem = Box::new(self.parse_base_spec()?);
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
            derive: None,
            open: false,
            annotations: Vec::new(),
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
        let name = self.expect_ident_or_contextual()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LParen, "`(`")?;

        let receiver = self.parse_receiver();
        if receiver.is_some() && !self.check(&TokenKind::RParen) {
            self.expect(&TokenKind::Comma, "`,`")?;
        }
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let annotations = self.parse_annotations()?;
            let param_name = self.expect_ident_or_contextual()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_expr()?;
            params.push(Param {
                name: param_name,
                ty,
                annotations,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        let ret = if self.eat(&TokenKind::Arrow) {
            self.parse_type_expr()?
        } else {
            TypeExpr::Void
        };

        let mut errors = Vec::new();
        if self.eat(&TokenKind::Bang) {
            errors = self.parse_type_list()?;
        }

        let mut caps = Vec::new();
        if self.eat_kw(Keyword::With) {
            loop {
                caps.push(self.with_head(true, Self::parse_postfix)?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        let body = if self.eat(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_block()?)
        };
        let end = self.tokens[self.pos - 1].span.end;
        Ok(FnDecl {
            name,
            generics,
            receiver,
            visibility: Visibility::Default,
            open: false,
            is_abstract: false,
            annotations: Vec::new(),
            params,
            ret,
            errors,
            caps,
            body,
            span: Span { start, end },
        })
    }

    /// `fixed<16,16>be`, after the `<`.
    fn parse_fixed_type(&mut self) -> Result<TypeExpr, ParseSyntaxError> {
        let mut bits = Vec::new();
        for (index, stop) in [TokenKind::Comma, TokenKind::Gt].iter().enumerate() {
            let TokenKind::Int(n) = self.current().kind else {
                return Err(self.error_here(format!("expected bit count {index}")));
            };
            self.advance();
            self.expect(stop, "`,` or `>`")?;
            bits.push(n);
        }
        let mut name = format!("fixed<{},{}>", bits[0], bits[1]);
        for order in ["le", "be"] {
            if self.eat_word(order) {
                name.push_str(order);
            }
        }
        Ok(TypeExpr::Path(vec![name]))
    }

    /// `self`, `&self`, or `&mut self`.
    fn parse_receiver(&mut self) -> Option<Receiver> {
        if self.eat_word("self") {
            return Some(Receiver::Value);
        }
        if !self.check(&TokenKind::Amp) {
            return None;
        }
        let mutable = self.peek_kind(1) == Some(&TokenKind::Keyword(Keyword::Mut));
        let at = if mutable { 2 } else { 1 };
        if !matches!(self.peek_kind(at), Some(TokenKind::Ident(n)) if n == "self") {
            return None;
        }
        for _ in 0..=at {
            self.advance();
        }
        Some(if mutable {
            Receiver::RefMut
        } else {
            Receiver::Ref
        })
    }

    fn parse_type_expr(&mut self) -> Result<TypeExpr, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.type_expr_node()?;
        self.depth = depth;
        Ok(node)
    }

    fn type_expr_node(&mut self) -> Result<TypeExpr, ParseSyntaxError> {
        if self.eat(&TokenKind::Amp) {
            let mutable = self.eat_kw(Keyword::Mut);
            let inner = Box::new(self.parse_type_expr()?);
            return Ok(TypeExpr::Ref { mutable, inner });
        }

        if self.eat(&TokenKind::LBracket) {
            if self.eat(&TokenKind::RBracket) {
                return Ok(TypeExpr::Slice(Box::new(self.parse_type_expr()?)));
            }
            let len = Box::new(self.parse_expr()?);
            self.expect(&TokenKind::RBracket, "`]`")?;
            let elem = Box::new(self.parse_type_expr()?);
            return Ok(TypeExpr::Array { len, elem });
        }

        let mut ty = if self.eat(&TokenKind::LParen) {
            let mut items = self.parse_type_list()?;
            self.expect(&TokenKind::RParen, "`)`")?;
            if items.len() == 1 {
                items.remove(0)
            } else {
                TypeExpr::Tuple(items)
            }
        } else if self.eat_kw(Keyword::Void) {
            TypeExpr::Void
        } else {
            let mut path = vec![self.expect_ident()?];
            while self.eat(&TokenKind::ColonColon) {
                path.push(self.expect_ident()?);
            }
            if path == ["fixed"] && self.eat(&TokenKind::Lt) {
                return self.parse_fixed_type();
            }
            if self.eat(&TokenKind::Lt) {
                let args = self.parse_type_list()?;
                self.expect(&TokenKind::Gt, "`>`")?;
                TypeExpr::Generic { path, args }
            } else {
                TypeExpr::Path(path)
            }
        };
        while self.eat(&TokenKind::Question) {
            self.nest()?;
            ty = TypeExpr::Optional(Box::new(ty));
        }
        Ok(ty)
    }

    fn parse_block(&mut self) -> Result<Block, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        let mut spans = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            spans.push(self.current().span);
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Block { stmts, spans })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.stmt_node()?;
        self.depth = depth;
        Ok(node)
    }

    fn stmt_node(&mut self) -> Result<Stmt, ParseSyntaxError> {
        if self.check(&TokenKind::LBrace) {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        if self.eat_word("while") {
            let cond = self.with_head(true, Self::parse_expr)?;
            let body = self.parse_block()?;
            return Ok(Stmt::While { cond, body });
        }
        if self.eat_word("break") {
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Break);
        }
        if self.eat_word("continue") {
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Continue);
        }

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
            let iter = self.with_head(true, Self::parse_expr)?;
            let body = self.parse_block()?;
            return Ok(Stmt::For {
                binding,
                ty,
                iter,
                body,
            });
        }

        if self.eat_kw(Keyword::If) {
            let cond = self.with_head(true, Self::parse_expr)?;
            let then_branch = self.parse_block()?;
            let else_branch = if self.eat_kw(Keyword::Else) {
                Some(if self.check_kw(Keyword::If) {
                    let span = self.current().span;
                    Block {
                        stmts: vec![self.parse_stmt()?],
                        spans: vec![span],
                    }
                } else {
                    self.parse_block()?
                })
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
            let (scrutinee, arms) = self.parse_match()?;
            return Ok(Stmt::Match { scrutinee, arms });
        }

        let expr = self.parse_expr()?;
        if self.eat(&TokenKind::Eq) {
            let value = self.parse_expr()?;
            self.expect(&TokenKind::Semi, "`;`")?;
            return Ok(Stmt::Assign {
                target: expr,
                value,
            });
        }
        self.expect(&TokenKind::Semi, "`;`")?;
        Ok(Stmt::Expr(expr))
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseSyntaxError> {
        self.parse_binary(0)
    }

    /// What follows `match`, as a statement or as a value.
    fn parse_match(&mut self) -> Result<(Expr, Vec<MatchArm>), ParseSyntaxError> {
        self.with_head(false, Self::parse_arms)
    }

    fn parse_arms(&mut self) -> Result<(Expr, Vec<MatchArm>), ParseSyntaxError> {
        let scrutinee = self.with_head(true, Self::parse_expr)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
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
    fn parse_binary(&mut self, min: u8) -> Result<Expr, ParseSyntaxError> {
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
            left = match op {
                Some(op) => Expr::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                None => Expr::Range {
                    start: Box::new(left),
                    end: Box::new(right),
                    inclusive,
                },
            };
        }
        self.depth = depth;
        Ok(left)
    }

    fn shift(&self) -> Option<BinaryOp> {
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

    fn parse_cast(&mut self) -> Result<Expr, ParseSyntaxError> {
        let mut expr = self.parse_prefix()?;
        let depth = self.depth;
        while self.eat_kw(Keyword::As) {
            self.nest()?;
            let ty = self.parse_type_expr()?;
            expr = Expr::As {
                expr: Box::new(expr),
                ty,
            };
        }
        self.depth = depth;
        Ok(expr)
    }

    fn parse_prefix(&mut self) -> Result<Expr, ParseSyntaxError> {
        let depth = self.depth;
        self.nest()?;
        let node = self.prefix_node()?;
        self.depth = depth;
        Ok(node)
    }

    fn prefix_node(&mut self) -> Result<Expr, ParseSyntaxError> {
        if self.eat_kw(Keyword::Try) {
            return Ok(Expr::Try(Box::new(self.parse_prefix()?)));
        }
        if self.eat_kw(Keyword::Inspect) {
            return self.parse_inspect();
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
            return Ok(Expr::Unary {
                op,
                expr: Box::new(self.parse_prefix()?),
            });
        }
        self.parse_postfix()
    }

    fn parse_inspect(&mut self) -> Result<Expr, ParseSyntaxError> {
        let target = Box::new(self.with_head(true, Self::parse_postfix)?);
        if self.eat_kw(Keyword::Using) {
            let format = self.expect_ident()?;
            return Ok(Expr::InspectAs { target, format });
        }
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
        let depth = self.depth;
        let mut expr = self.parse_primary()?;

        loop {
            self.nest()?;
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
                let index = Box::new(self.with_head(false, Self::parse_expr)?);
                self.expect(&TokenKind::RBracket, "`]`")?;
                expr = Expr::Index {
                    target: Box::new(expr),
                    index,
                };
            } else {
                break;
            }
        }

        self.depth = depth;
        Ok(expr)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, ParseSyntaxError> {
        let mut args = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            args.push(self.with_head(false, Self::parse_expr)?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseSyntaxError> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::At if self.within == Within::Annotation => {
                self.advance();
                self.nest()?;
                let nested = self.parse_annotation()?;
                self.depth -= 1;
                Ok(Expr::Annotation(Box::new(nested)))
            }
            TokenKind::Keyword(Keyword::Match) => {
                self.advance();
                let (scrutinee, arms) = self.parse_match()?;
                Ok(Expr::Match {
                    scrutinee: Box::new(scrutinee),
                    arms,
                })
            }
            TokenKind::Int(v) => {
                self.advance();
                Ok(Expr::Int(v))
            }
            TokenKind::Float(text) => {
                self.advance();
                Ok(Expr::Float(text))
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
                    // `shapes::Point {`: a module's struct.
                    if self.check(&TokenKind::LBrace) && !self.head {
                        return self.parse_struct_lit(Some(segments.join("::")));
                    }
                    return Ok(Expr::Path(segments));
                }
                if self.check(&TokenKind::LBrace) && !self.head {
                    return self.parse_struct_lit(Some(name));
                }
                Ok(Expr::Ident(name))
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(&TokenKind::RParen) {
                    return Ok(Expr::Tuple(Vec::new()));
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
                    items.push(self.with_head(false, Self::parse_expr)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "`]`")?;
                Ok(Expr::Array(items))
            }
            _ => Err(self.error_here(format!("expected an expression, found {}", tok.kind))),
        }
    }

    fn parse_struct_lit(&mut self, name: Option<String>) -> Result<Expr, ParseSyntaxError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let field_name = self.expect_ident_or_contextual()?;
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
        Ok(Expr::StructLit { name, fields })
    }
}

/// `@endian` gives unsuffixed multi-byte types in a format their byte order.
fn apply_endian(fields: &mut [LayoutField], order: &str) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        // The stack of a program's main thread; a test thread has a quarter.
        let main_sized = std::thread::Builder::new().stack_size(8 << 20);
        let checked = main_sized
            .spawn(check_deep_nesting)
            .map(std::thread::JoinHandle::join);
        assert!(matches!(checked, Ok(Ok(()))));
    }

    fn check_deep_nesting() {
        let deep = [
            format!(
                "fn main() {{ emit {}1{}; }}",
                "(".repeat(5000),
                ")".repeat(5000)
            ),
            format!("fn main() {{ emit {}1; }}", "1+".repeat(100_000)),
            format!("fn main() {{ emit a{}; }}", ".b".repeat(100_000)),
            format!("fn main() {{ {}{} }}", "{".repeat(5000), "}".repeat(5000)),
            format!("fn f(a: {}u8) {{}}", "[]".repeat(5000)),
        ];
        for source in deep {
            let tokens = crate::lex(&source).unwrap_or_else(|e| panic!("{e}"));
            let error = parse(&tokens).err().map(|e| e.message);
            assert_eq!(error.as_deref(), Some("this nests too deeply"));
        }
        // Nesting that real code could reach still parses.
        let fits = format!(
            "fn main() {{ emit {}1{}; }}",
            "(".repeat(200),
            ")".repeat(200)
        );
        let tokens = crate::lex(&fits).unwrap_or_else(|e| panic!("{e}"));
        assert!(parse(&tokens).is_ok());
    }

    #[test]
    fn parses_example_baseline_end_to_end() {
        let src = include_str!("../../../examples/tour.lun");
        let Ok(tokens) = lex(src) else {
            panic!("tour.lun should lex cleanly");
        };
        let Ok(program) = parse(&tokens) else {
            if let Err(err) = parse(&tokens) {
                panic!("tour.lun should parse cleanly: {err}");
            }
            unreachable!();
        };
        for name in ["Png", "AuditReport", "audit_image", "patch_header", "main"] {
            assert!(
                program.items.iter().any(|item| match item {
                    Item::Format(f) => f.name == name,
                    Item::Enum(e) => e.name == name,
                    Item::Fn(f) => f.name == name,
                    _ => false,
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn a_brace_after_a_name_is_a_literal_except_before_a_block() {
        let parses = |src: &str| parse(&crate::lex(src).unwrap_or_else(|e| panic!("{e}")));
        for right in [
            "fn f() { let p = point { x: 1 }; }",
            "fn f() { if x == None { g(); } while x != y {} for a in b {} }",
            "fn f() { if (p == point { x: 1 }) {} if g(point { x: 1 }) {} }",
        ] {
            assert!(parses(right).is_ok(), "{right}");
        }
        assert!(parses("pub impl S {}").is_err());
        assert!(parses("protected struct S {}").is_err());
    }
}
