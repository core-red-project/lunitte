//! Token and span types for Lunitte source files.

/// Byte span in source input (`start..end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// The first byte.
    pub start: usize,
    /// The byte after the last.
    pub end: usize,
}

/// Reserved keywords in Lunitte v0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    /// `format`
    Format,
    /// `sig`
    Sig,
    /// `layout`
    Layout,
    /// `meta`
    Meta,
    /// `struct`
    Struct,
    /// `chunk`
    Chunk,
    /// `repeat`
    Repeat,
    /// `as`
    As,
    /// `until`
    Until,
    /// `verify`
    Verify,
    /// `covers`
    Covers,
    /// `inspect`
    Inspect,
    /// `using`
    Using,
    /// `fn`
    Fn,
    /// `let`
    Let,
    /// `mut`
    Mut,
    /// `return`
    Return,
    /// `match`
    Match,
    /// `if`
    If,
    /// `else`
    Else,
    /// `for`
    For,
    /// `in`
    In,
    /// `try`
    Try,
    /// `defer`
    Defer,
    /// `with`
    With,
    /// `emit`
    Emit,
    /// `true`
    True,
    /// `false`
    False,
    /// `void`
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
    /// A reserved word.
    Keyword(Keyword),
    /// A name.
    Ident(String),
    /// An integer literal.
    Int(u64),
    /// A text literal.
    Str(String),
    /// A `b"…"` literal.
    Bytes(Vec<u8>),
    // Multi-char operators
    /// `::`
    ColonColon,
    /// `..=`
    DotDotEq,
    /// `..`
    DotDot,
    /// `->`
    Arrow,
    /// `==`
    EqEq,
    /// `!=`
    BangEq,
    /// `===`
    EqEqEq,
    /// `<=`
    LtEq,
    /// `>=`
    GtEq,
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// A float literal, as written.
    Float(String),
    // Single-char symbols
    /// `@`
    At,
    /// `!`
    Bang,
    /// `&`
    Amp,
    /// `|`
    Pipe,
    /// `^`
    Caret,
    /// `~`
    Tilde,
    /// `*`
    Star,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `<`
    Lt,
    /// `>`
    Gt,
    /// `=`
    Eq,
    /// `?`
    Question,
    /// `.`
    Dot,
    /// `,`
    Comma,
    /// `:`
    Colon,
    /// `;`
    Semi,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// The end of the input.
    Eof,
}

/// A token paired with its byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What it is.
    pub kind: TokenKind,
    /// Where it is written, in bytes of the source.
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
