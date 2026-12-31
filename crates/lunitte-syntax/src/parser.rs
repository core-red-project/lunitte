//! Recursive-descent parser for Lunitte v0.1.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

mod expr;
mod format;
mod items;
use crate::ast::{
    Annotation, AnnotationDecl, BinaryOp, Block, ClassDecl, EnumDecl, Expr, ExprKind, FieldDecl,
    FieldSpec, FnDecl, FormatDecl, GenericParam, ImplDecl, InspectClause, InterfaceDecl, Item,
    LayoutBlock, LayoutField, MatchArm, Param, Program, Receiver, SigBlock, Stmt, StructDecl,
    TypeExpr, UnaryOp, VerifyClause, Visibility,
};
use crate::marks::{Declared, Frame, Mark, Role};
use crate::token::{Keyword, Span, Token, TokenKind};
use lunitte_core::PrimitiveType;
use std::fmt;

/// Error returned when parsing invalid Lunitte syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseSyntaxError {
    /// The diagnostic code.
    pub code: &'static str,
    /// What went wrong, for a person to read.
    pub message: String,
    /// Where it is written, in bytes of the source.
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

/// Parses a slice of tokens into a `Program` AST. Of what is wrong, only the
/// first error is returned.
pub fn parse(tokens: &[Token]) -> Result<Program, ParseSyntaxError> {
    parse_all(tokens).map_err(|mut errors| errors.remove(0))
}

/// Like [`parse`], returning every error: after one, parsing goes on at the
/// next statement or declaration.
pub fn parse_all(tokens: &[Token]) -> Result<Program, Vec<ParseSyntaxError>> {
    Parser::new(tokens).parse_program()
}

/// Every name of a file that parses, and the scopes around them.
///
/// # Errors
///
/// The first error of a file that does not parse.
pub fn outline(tokens: &[Token]) -> Result<Vec<Mark>, ParseSyntaxError> {
    let mut parser = Parser::new(tokens);
    match parser.parse_program() {
        Ok(_) => Ok(parser.marks),
        Err(mut errors) => Err(errors.remove(0)),
    }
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
    /// What was wrong so far, in the order it was found.
    errors: Vec<ParseSyntaxError>,
    /// The names met, for [`outline`].
    marks: Vec<Mark>,
}

/// Past this many, what follows is noise.
const MAX_ERRORS: usize = 20;

/// Deeper than this would overflow the stack of a pass over the tree.
const MAX_DEPTH: usize = 256;

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
            exported: false,
            head: false,
            within: Within::Code,
            errors: Vec::new(),
            marks: Vec::new(),
        }
    }

    /// Where the last token taken is.
    fn taken(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    /// Notes the part the name just taken plays.
    fn mark(&mut self, role: Role) {
        self.marks.push(Mark::Name(self.taken(), role));
    }

    /// A name that declares or refers, taken and noted.
    fn name(&mut self, role: Role) -> Result<String, ParseSyntaxError> {
        let name = self.expect_ident()?;
        self.mark(role);
        Ok(name)
    }

    /// What a name in an expression is: a reference, or part of a pattern.
    fn reference(&self) -> Role {
        if self.within == Within::Pattern {
            Role::Pattern
        } else {
            Role::Use
        }
    }

    fn open(&mut self, frame: Frame) {
        self.marks.push(Mark::Open(frame));
    }

    fn close(&mut self) {
        self.marks.push(Mark::Close);
    }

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
            return Err(self.error_here("E0101", "this nests too deeply".to_owned()));
        }
        Ok(())
    }

    /// The expression that began at `start` and ends with the last token taken.
    fn node(&self, start: usize, kind: ExprKind) -> Expr {
        let last = self.tokens.get(self.pos.saturating_sub(1));
        let end = last.map_or(start, |token| token.span.end.max(start));
        Expr {
            kind,
            span: Span { start, end },
        }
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
            Err(self.error_here(
                "E0102",
                format!("expected {label}, found {}", self.current().kind),
            ))
        }
    }

    fn expect_kw(&mut self, kw: Keyword, label: &str) -> Result<Token, ParseSyntaxError> {
        if self.check_kw(kw) {
            Ok(self.advance())
        } else {
            Err(self.error_here("E0103", format!("expected `{label}`")))
        }
    }

    /// The name the current token is: an identifier, or a word the lexer marks
    /// for `format` blocks and that is a name everywhere else.
    fn current_name(&self) -> Option<String> {
        match &self.current().kind {
            TokenKind::Ident(name) => Some(name.clone()),
            TokenKind::Keyword(Keyword::Chunk) => Some("chunk".to_owned()),
            TokenKind::Keyword(Keyword::Layout) => Some("layout".to_owned()),
            TokenKind::Keyword(Keyword::Meta) => Some("meta".to_owned()),
            TokenKind::Keyword(Keyword::Sig) => Some("sig".to_owned()),
            _ => None,
        }
    }

    fn expect_ident(&mut self) -> Result<String, ParseSyntaxError> {
        let Some(name) = self.current_name() else {
            let found = &self.current().kind;
            return Err(self.error_here("E0104", format!("expected a name, found {found}")));
        };
        self.advance();
        Ok(name)
    }

    fn expect_str(&mut self) -> Result<String, ParseSyntaxError> {
        match &self.current().kind {
            TokenKind::Str(s) => {
                let out = s.clone();
                self.advance();
                Ok(out)
            }
            _ => Err(self.error_here("E0105", "expected string literal".to_owned())),
        }
    }

    fn error_here(&self, code: &'static str, message: String) -> ParseSyntaxError {
        ParseSyntaxError {
            code,
            message,
            span: self.current().span,
        }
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
            let mut path = vec![self.name(Role::Use)?];
            while self.eat(&TokenKind::ColonColon) {
                path.push(self.name(Role::Segment)?);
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
        self.open(Frame::Block);
        let mut stmts = Vec::new();
        let mut spans = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (from, span) = (self.pos, self.current().span);
            let state = (self.depth, self.head, self.within);
            match self.parse_stmt() {
                Ok(stmt) => {
                    spans.push(span);
                    stmts.push(stmt);
                }
                Err(error) => {
                    (self.depth, self.head, self.within) = state;
                    self.record(error)?;
                    self.skip_statement(from);
                }
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        self.close();
        Ok(Block { stmts, spans })
    }

    /// Keeps `error` and lets parsing go on, unless there are too many.
    fn record(&mut self, error: ParseSyntaxError) -> Result<(), ParseSyntaxError> {
        if self.errors.len() >= MAX_ERRORS {
            return Err(error);
        }
        // What is left over of one mistake is not another.
        if self
            .errors
            .last()
            .is_none_or(|last| last.span != error.span)
        {
            self.errors.push(error);
        }
        Ok(())
    }

    /// How many braces are open between the tokens `from` and here.
    fn open_braces(&self, from: usize) -> usize {
        self.tokens[from..self.pos]
            .iter()
            .fold(0_usize, |open, token| match token.kind {
                TokenKind::LBrace => open + 1,
                TokenKind::RBrace => open.saturating_sub(1),
                _ => open,
            })
    }

    /// Goes past the statement that began at `from`: to after its `;` or its
    /// block, or to what starts another.
    fn skip_statement(&mut self, from: usize) {
        let mut open = self.open_braces(from);
        while !self.check(&TokenKind::Eof) {
            let starts = matches!(
                self.current().kind,
                TokenKind::Keyword(
                    Keyword::Let | Keyword::Return | Keyword::Emit | Keyword::For | Keyword::Defer
                )
            );
            if open == 0 && starts && self.pos > from {
                return;
            }
            match self.current().kind {
                TokenKind::LBrace => open += 1,
                TokenKind::RBrace if open == 0 => return,
                TokenKind::RBrace => {
                    open -= 1;
                    if open == 0 {
                        self.advance();
                        return;
                    }
                }
                TokenKind::Semi if open == 0 => {
                    self.advance();
                    return;
                }
                _ => {}
            }
            self.advance();
        }
    }

    /// Goes past the declaration that began at `from`, to where another starts.
    fn skip_item(&mut self, from: usize) {
        let mut open = self.open_braces(from);
        while !self.check(&TokenKind::Eof) {
            let starts = match &self.current().kind {
                TokenKind::Keyword(k) => matches!(k, Keyword::Fn | Keyword::Format),
                TokenKind::At => true,
                TokenKind::Ident(word) => [
                    "abstract",
                    "annotation",
                    "class",
                    "enum",
                    "impl",
                    "interface",
                    "open",
                    "pub",
                    "struct",
                    "use",
                ]
                .contains(&word.as_str()),
                _ => false,
            } || self.check_kw(Keyword::Struct);
            if open == 0 && starts && self.pos > from {
                return;
            }
            match self.current().kind {
                TokenKind::LBrace => open += 1,
                TokenKind::RBrace => open = open.saturating_sub(1),
                _ => {}
            }
            self.advance();
        }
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
            let name = self.expect_ident()?;
            let at = self.taken();
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::Eq, "`=`")?;
            let value = self.parse_expr()?;
            // Visible once it has its value: `let x = x + 1;` reads the older.
            self.marks.push(Mark::Name(at, Role::Bind));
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
            let binding = self.expect_ident()?;
            let at = self.taken();
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type_expr()?)
            } else {
                None
            };
            self.expect_kw(Keyword::In, "in")?;
            let iter = self.with_head(true, Self::parse_expr)?;
            self.open(Frame::Block);
            self.marks.push(Mark::Name(at, Role::Bind));
            let body = self.parse_block()?;
            self.close();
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
