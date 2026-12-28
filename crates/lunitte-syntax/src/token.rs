//! Token and span types for Lunitte source files.

/// Byte span in source input (`start..end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// Reserved keywords in Lunitte v0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    Format,
    Sig,
    Layout,
    Meta,
    Struct,
    Chunk,
    Repeat,
    As,
    Until,
    Verify,
    Covers,
    Inspect,
    Using,
    Fn,
    Let,
    Mut,
    Return,
    Match,
    If,
    Else,
    For,
    In,
    Try,
    Defer,
    With,
    Emit,
    True,
    False,
    Void,
}

impl Keyword {
    /// Parses a keyword from an identifier slice if it is reserved.
    #[must_use]
    pub fn from_ident(ident: &str) -> Option<Self> {
        match ident {
            "format" => Some(Self::Format),
            "sig" => Some(Self::Sig),
            "layout" => Some(Self::Layout),
            "meta" => Some(Self::Meta),
            "struct" => Some(Self::Struct),
            "chunk" => Some(Self::Chunk),
            "repeat" => Some(Self::Repeat),
            "as" => Some(Self::As),
            "until" => Some(Self::Until),
            "verify" => Some(Self::Verify),
            "covers" => Some(Self::Covers),
            "inspect" => Some(Self::Inspect),
            "using" => Some(Self::Using),
            "fn" => Some(Self::Fn),
            "let" => Some(Self::Let),
            "mut" => Some(Self::Mut),
            "return" => Some(Self::Return),
            "match" => Some(Self::Match),
            "if" => Some(Self::If),
            "else" => Some(Self::Else),
            "for" => Some(Self::For),
            "in" => Some(Self::In),
            "try" => Some(Self::Try),
            "defer" => Some(Self::Defer),
            "with" => Some(Self::With),
            "emit" => Some(Self::Emit),
            "true" => Some(Self::True),
            "false" => Some(Self::False),
            "void" => Some(Self::Void),
            _ => None,
        }
    }
}

/// Lexical token kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Keyword(Keyword),
    Ident(String),
    Int(u64),
    Str(String),
    Bytes(Vec<u8>),
    // Multi-char operators
    ColonColon,
    DotDotEq,
    DotDot,
    Arrow,
    EqEq,
    BangEq,
    EqEqEq,
    LtEq,
    GtEq,
    AndAnd,
    OrOr,
    Slash,
    Percent,
    Float(String),
    // Single-char symbols
    At,
    Bang,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Star,
    Plus,
    Minus,
    Lt,
    Gt,
    Eq,
    Question,
    Dot,
    Comma,
    Colon,
    Semi,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Eof,
}

/// A token paired with its byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}
