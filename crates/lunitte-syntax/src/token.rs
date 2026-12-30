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

const KEYWORDS: [(&str, Keyword); 29] = [
    ("format", Keyword::Format),
    ("sig", Keyword::Sig),
    ("layout", Keyword::Layout),
    ("meta", Keyword::Meta),
    ("struct", Keyword::Struct),
    ("chunk", Keyword::Chunk),
    ("repeat", Keyword::Repeat),
    ("as", Keyword::As),
    ("until", Keyword::Until),
    ("verify", Keyword::Verify),
    ("covers", Keyword::Covers),
    ("inspect", Keyword::Inspect),
    ("using", Keyword::Using),
    ("fn", Keyword::Fn),
    ("let", Keyword::Let),
    ("mut", Keyword::Mut),
    ("return", Keyword::Return),
    ("match", Keyword::Match),
    ("if", Keyword::If),
    ("else", Keyword::Else),
    ("for", Keyword::For),
    ("in", Keyword::In),
    ("try", Keyword::Try),
    ("defer", Keyword::Defer),
    ("with", Keyword::With),
    ("emit", Keyword::Emit),
    ("true", Keyword::True),
    ("false", Keyword::False),
    ("void", Keyword::Void),
];

impl Keyword {
    /// Parses a keyword from an identifier slice if it is reserved.
    #[must_use]
    pub fn from_ident(ident: &str) -> Option<Self> {
        KEYWORDS.iter().find(|k| k.0 == ident).map(|k| k.1)
    }

    /// The word as written.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        KEYWORDS.iter().find(|k| k.1 == self).map_or("", |k| k.0)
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

/// How an error names a token.
impl std::fmt::Display for TokenKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let symbol = match self {
            Self::Keyword(k) => return write!(f, "keyword `{}`", k.as_str()),
            Self::Ident(name) => return write!(f, "`{name}`"),
            Self::Int(n) => return write!(f, "`{n}`"),
            Self::Float(n) => return write!(f, "`{n}`"),
            Self::Str(_) => return f.write_str("a string"),
            Self::Bytes(_) => return f.write_str("a byte string"),
            Self::Eof => return f.write_str("the end of the file"),
            Self::ColonColon => "::",
            Self::DotDotEq => "..=",
            Self::DotDot => "..",
            Self::Arrow => "->",
            Self::EqEq => "==",
            Self::BangEq => "!=",
            Self::EqEqEq => "===",
            Self::LtEq => "<=",
            Self::GtEq => ">=",
            Self::AndAnd => "&&",
            Self::OrOr => "||",
            Self::Slash => "/",
            Self::Percent => "%",
            Self::At => "@",
            Self::Bang => "!",
            Self::Amp => "&",
            Self::Pipe => "|",
            Self::Caret => "^",
            Self::Tilde => "~",
            Self::Star => "*",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Lt => "<",
            Self::Gt => ">",
            Self::Eq => "=",
            Self::Question => "?",
            Self::Dot => ".",
            Self::Comma => ",",
            Self::Colon => ":",
            Self::Semi => ";",
            Self::LParen => "(",
            Self::RParen => ")",
            Self::LBrace => "{",
            Self::RBrace => "}",
            Self::LBracket => "[",
            Self::RBracket => "]",
        };
        write!(f, "`{symbol}`")
    }
}
