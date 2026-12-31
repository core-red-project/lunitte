//! Lexer, token definitions, AST, and parser for Lunitte v0.1 syntax.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). Entry points: [`lex`], [`parse`], [`format()`] and [`link()`].

pub mod ast;
mod fmt;
pub mod lexer;
mod link;
pub mod marks;
pub mod parser;
mod resolve;
pub mod token;

pub use ast::{FnDecl, FormatDecl, Item, Program};
pub use fmt::format;
pub use lexer::{LexError, lex};
pub use link::{LinkError, Qualifier, Reader, link, link_packages};
pub use marks::{Declared, Frame, Mark, Role};
pub use parser::{ParseSyntaxError, outline, parse, parse_all};
pub use token::{Keyword, Span, Token, TokenKind};
