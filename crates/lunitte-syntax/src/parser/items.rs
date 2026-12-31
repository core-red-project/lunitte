//! Items: imports, annotations, types and functions.

use super::{
    Annotation, AnnotationDecl, ClassDecl, Declared, EnumDecl, Expr, ExprKind, FieldDecl, FnDecl,
    Frame, GenericParam, ImplDecl, InterfaceDecl, Item, Keyword, Mark, Param, ParseSyntaxError,
    Parser, Program, Receiver, Role, Span, StructDecl, TokenKind, TypeExpr, Visibility, Within,
};

impl Parser<'_> {
    pub(super) fn parse_program(&mut self) -> Result<Program, Vec<ParseSyntaxError>> {
        let mut items = Vec::new();
        let mut spans = Vec::new();
        let mut exported = Vec::new();
        while !self.check(&TokenKind::Eof) {
            let (from, span) = (self.pos, self.current().span);
            match self.parse_item(&mut items) {
                Ok(()) => {
                    spans.resize(items.len(), span);
                    exported.resize(items.len(), self.exported);
                }
                Err(error) => {
                    (self.depth, self.head, self.within) = (0, false, Within::Code);
                    if let Err(last) = self.record(error) {
                        self.errors.push(last);
                        break;
                    }
                    self.skip_item(from);
                }
            }
        }
        if !self.errors.is_empty() {
            self.errors.sort_by_key(|error| error.span.start);
            return Err(std::mem::take(&mut self.errors));
        }
        crate::link::flatten(&mut items).map_err(|error| vec![error])?;
        let modules = vec![String::new(); items.len()];
        Ok(Program {
            items,
            spans,
            modules,
            exported,
        })
    }

    pub(super) fn parse_item(&mut self, items: &mut Vec<Item>) -> Result<(), ParseSyntaxError> {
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
            return Err(
                self.error_here("E0112", "`open` and `abstract` apply to classes".to_owned())
            );
        }

        if visibility == Visibility::Protected {
            return Err(self.error_here("E0113", "`protected` applies to members".to_owned()));
        }
        if visibility == Visibility::Public && (self.is_word("impl") || self.is_word("use")) {
            return Err(self.error_here("E0114", "`pub` applies to declarations".to_owned()));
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
            let name = self.name(Role::Declaration(Declared::Struct))?;
            self.open(Frame::Type(name.clone()));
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
            self.close();
            items.push(Item::Struct(StructDecl {
                name,
                generics,
                fields,
                annotations,
            }));
        } else if self.eat_word("enum") {
            items.push(Item::Enum(self.parse_enum(annotations)?));
        } else if self.eat_word("interface") {
            let name = self.name(Role::Declaration(Declared::Interface))?;
            self.open(Frame::Type(name.clone()));
            let generics = self.parse_generics()?;
            let extends = if self.eat_word("extends") {
                self.parse_type_list()?
            } else {
                Vec::new()
            };
            let methods = self.parse_methods()?;
            self.close();
            items.push(Item::Interface(InterfaceDecl {
                name,
                generics,
                extends,
                methods,
                annotations,
            }));
        } else if !annotations.is_empty() && !self.is_word("annotation") {
            return Err(self.error_here("E0115", "an annotation needs a declaration".to_owned()));
        } else if self.eat_word("impl") {
            self.open(Frame::Block);
            let generics = self.parse_generics()?;
            let first = self.parse_type_expr()?;
            let (interface, target) = if self.eat_kw(Keyword::For) {
                (Some(first), self.parse_type_expr()?)
            } else {
                (None, first)
            };
            let owner = match &target {
                TypeExpr::Path(path) | TypeExpr::Generic { path, .. } => path.join("::"),
                _ => String::new(),
            };
            self.open(Frame::Type(owner));
            let methods = self.parse_methods()?;
            self.close();
            self.close();
            items.push(Item::Impl(ImplDecl {
                generics,
                interface,
                target,
                methods,
            }));
        } else if self.eat_word("use") {
            self.parse_use(items)?;
        } else if self.eat_word("annotation") {
            let name = self.name(Role::Declaration(Declared::Annotation))?;
            let (mut params, mut defaults) = (Vec::new(), Vec::new());
            if self.eat(&TokenKind::LParen) {
                while !self.eat(&TokenKind::RParen) {
                    let name = self.expect_ident()?;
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
            return Err(self.error_here(
                "E0116",
                format!("expected a declaration, found {}", self.current().kind),
            ));
        }
        Ok(())
    }

    /// `use a::b::C;` or `use a::{B, C};`, one item per imported name.
    pub(super) fn parse_use(&mut self, items: &mut Vec<Item>) -> Result<(), ParseSyntaxError> {
        let mut path = vec![self.expect_ident()?];
        let mut at = self.taken();
        while self.eat(&TokenKind::ColonColon) {
            if self.eat(&TokenKind::LBrace) {
                while !self.eat(&TokenKind::RBrace) {
                    let mut full = path.clone();
                    full.push(self.expect_ident()?);
                    self.mark(Role::Import(full.clone()));
                    let alias = self.parse_alias(&full)?;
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
            at = self.taken();
        }
        self.marks.push(Mark::Name(at, Role::Import(path.clone())));
        let alias = self.parse_alias(&path)?;
        self.expect(&TokenKind::Semi, "`;`")?;
        items.push(Item::Use(path, alias));
        Ok(())
    }

    pub(super) fn parse_alias(
        &mut self,
        of: &[String],
    ) -> Result<Option<String>, ParseSyntaxError> {
        if self.eat_kw(Keyword::As) {
            return self.name(Role::Alias(of.to_vec())).map(Some);
        }
        Ok(None)
    }

    pub(super) fn parse_annotations(&mut self) -> Result<Vec<Annotation>, ParseSyntaxError> {
        let mut out = Vec::new();
        while self.eat(&TokenKind::At) {
            out.push(self.parse_annotation()?);
        }
        Ok(out)
    }

    /// The value of an annotation's argument, which may be another annotation.
    pub(super) fn parse_argument(&mut self) -> Result<Expr, ParseSyntaxError> {
        let outer = std::mem::replace(&mut self.within, Within::Annotation);
        let argument = self.parse_expr();
        self.within = outer;
        argument
    }

    /// What follows `@`.
    pub(super) fn parse_annotation(&mut self) -> Result<Annotation, ParseSyntaxError> {
        let name = self.name(Role::Use)?;
        let (mut args, mut names) = (Vec::new(), Vec::new());
        if self.eat(&TokenKind::LParen) {
            while !self.eat(&TokenKind::RParen) {
                let by_name = self.peek_kind(1) == Some(&TokenKind::Colon);
                names.push(if by_name {
                    let name = self.expect_ident()?;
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
                    let start = self.current().span.start;
                    self.advance();
                    self.node(start, ExprKind::Ident(word.to_owned()))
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

    pub(super) fn parse_visibility(&mut self) -> Visibility {
        if self.eat_word("pub") {
            Visibility::Public
        } else if self.eat_word("protected") {
            Visibility::Protected
        } else {
            Visibility::Default
        }
    }

    pub(super) fn parse_generics(&mut self) -> Result<Vec<GenericParam>, ParseSyntaxError> {
        let mut out = Vec::new();
        if !self.eat(&TokenKind::Lt) {
            return Ok(out);
        }
        while !self.eat(&TokenKind::Gt) {
            let name = self.name(Role::Bind)?;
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

    pub(super) fn parse_type_list(&mut self) -> Result<Vec<TypeExpr>, ParseSyntaxError> {
        let mut out = vec![self.parse_type_expr()?];
        while self.eat(&TokenKind::Comma) {
            out.push(self.parse_type_expr()?);
        }
        Ok(out)
    }

    pub(super) fn parse_field(
        &mut self,
        visibility: Visibility,
        mutable: bool,
    ) -> Result<FieldDecl, ParseSyntaxError> {
        let name = self.name(Role::Declaration(Declared::Field))?;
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

    pub(super) fn parse_methods(&mut self) -> Result<Vec<FnDecl>, ParseSyntaxError> {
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

    pub(super) fn parse_class(
        &mut self,
        annotations: Vec<Annotation>,
        open: bool,
        is_abstract: bool,
    ) -> Result<ClassDecl, ParseSyntaxError> {
        let name = self.name(Role::Declaration(Declared::Class))?;
        self.open(Frame::Type(name.clone()));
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
        self.close();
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

    pub(super) fn parse_enum(
        &mut self,
        annotations: Vec<Annotation>,
    ) -> Result<EnumDecl, ParseSyntaxError> {
        let name = self.name(Role::Declaration(Declared::Enum))?;
        self.open(Frame::Type(name.clone()));
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut variants = Vec::new();
        let mut variant_annotations = Vec::new();
        while !self.eat(&TokenKind::RBrace) {
            variant_annotations.push(self.parse_annotations()?);
            let variant = self.name(Role::Declaration(Declared::Variant))?;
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
        self.close();
        Ok(EnumDecl {
            name,
            generics,
            variants,
            variant_annotations,
            annotations,
        })
    }

    pub(super) fn parse_fn_decl(&mut self) -> Result<FnDecl, ParseSyntaxError> {
        let start = self.expect_kw(Keyword::Fn, "fn")?.span.start;
        let name = self.name(Role::Declaration(Declared::Function))?;
        self.open(Frame::Function);
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LParen, "`(`")?;

        let receiver = self.parse_receiver();
        if receiver.is_some() && !self.check(&TokenKind::RParen) {
            self.expect(&TokenKind::Comma, "`,`")?;
        }
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let annotations = self.parse_annotations()?;
            let param_name = self.expect_ident()?;
            let at = self.taken();
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_expr()?;
            self.marks.push(Mark::Name(at, Role::Bind));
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
        self.close();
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
    pub(super) fn parse_fixed_type(&mut self) -> Result<TypeExpr, ParseSyntaxError> {
        let mut bits = Vec::new();
        for (index, stop) in [TokenKind::Comma, TokenKind::Gt].iter().enumerate() {
            let TokenKind::Int(n) = self.current().kind else {
                return Err(self.error_here("E0117", format!("expected bit count {index}")));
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
    pub(super) fn parse_receiver(&mut self) -> Option<Receiver> {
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
}
