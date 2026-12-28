//! Hand-written lexer for Lunitte v0.1.

use crate::token::{Keyword, Span, Token, TokenKind};
use std::fmt;

/// Error returned when lexing invalid input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at {}..{}",
            self.message, self.span.start, self.span.end
        )
    }
}

/// Tokenizes `source` into a vector of tokens ending with `TokenKind::Eof`.
pub fn lex(source: &str) -> Result<Vec<Token>, LexError> {
    let mut lexer = Lexer::new(source);
    lexer.tokenize()
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            src: source.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.src.get(self.pos + offset).copied()
    }

    fn tokenize(&mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();

        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.pos += 1;
                continue;
            }

            if b == b'/' && self.peek_at(1) == Some(b'/') {
                self.skip_line_comment();
                continue;
            }

            let start = self.pos;

            if b == b'b' && self.peek_at(1) == Some(b'"') {
                self.pos += 2;
                let bytes = self.lex_byte_string(start)?;
                tokens.push(Token {
                    kind: TokenKind::Bytes(bytes),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                });
                continue;
            }

            if b == b'"' {
                self.pos += 1;
                let text = self.lex_string(start)?;
                tokens.push(Token {
                    kind: TokenKind::Str(text),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                });
                continue;
            }

            if b.is_ascii_digit() {
                let value = self.lex_int(start)?;
                let kind = if self.peek() == Some(b'.')
                    && self.peek_at(1).is_some_and(|c| c.is_ascii_digit())
                {
                    self.pos += 1;
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.pos += 1;
                    }
                    TokenKind::Float(
                        String::from_utf8_lossy(&self.src[start..self.pos]).into_owned(),
                    )
                } else {
                    TokenKind::Int(value)
                };
                tokens.push(Token {
                    kind,
                    span: Span {
                        start,
                        end: self.pos,
                    },
                });
                continue;
            }

            if is_ident_start(b) {
                let ident = self.lex_ident();
                let kind =
                    Keyword::from_ident(&ident).map_or(TokenKind::Ident(ident), TokenKind::Keyword);
                tokens.push(Token {
                    kind,
                    span: Span {
                        start,
                        end: self.pos,
                    },
                });
                continue;
            }

            let kind = self.lex_symbol(start)?;
            tokens.push(Token {
                kind,
                span: Span {
                    start,
                    end: self.pos,
                },
            });
        }

        tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span {
                start: self.pos,
                end: self.pos,
            },
        });
        Ok(tokens)
    }

    fn skip_line_comment(&mut self) {
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'\n' {
                break;
            }
        }
    }

    fn lex_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.src[start..self.pos]).into_owned()
    }

    fn lex_int(&mut self, start: usize) -> Result<u64, LexError> {
        if self.peek() == Some(b'0') && self.peek_at(1) == Some(b'x') {
            self.pos += 2;
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_hexdigit() || c == b'_')
            {
                self.pos += 1;
            }
            let digits: String = self.src[start + 2..self.pos]
                .iter()
                .filter(|&&b| b != b'_')
                .map(|&b| char::from(b))
                .collect();
            return u64::from_str_radix(&digits, 16).map_err(|_| LexError {
                message: "invalid hexadecimal literal".to_owned(),
                span: Span {
                    start,
                    end: self.pos,
                },
            });
        }
        if self.peek() == Some(b'0') && matches!(self.peek_at(1), Some(b'x' | b'X')) {
            self.pos += 2;
            let digits_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_hexdigit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let raw: String = self.src[digits_start..self.pos]
                .iter()
                .copied()
                .filter(|&b| b != b'_')
                .map(char::from)
                .collect();
            return u64::from_str_radix(&raw, 16).map_err(|_| LexError {
                message: "invalid hex integer literal".to_owned(),
                span: Span {
                    start,
                    end: self.pos,
                },
            });
        }

        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw: String = self.src[start..self.pos]
            .iter()
            .copied()
            .filter(|&b| b != b'_')
            .map(char::from)
            .collect();
        raw.parse::<u64>().map_err(|_| LexError {
            message: "invalid integer literal".to_owned(),
            span: Span {
                start,
                end: self.pos,
            },
        })
    }

    fn lex_string(&mut self, start: usize) -> Result<String, LexError> {
        let mut out = Vec::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                // Escapes above 0x7F may not be valid UTF-8 on their own.
                b'"' => return Ok(String::from_utf8_lossy(&out).into_owned()),
                b'\\' => out.push(self.lex_escape(start)?),
                _ => out.push(b),
            }
        }
        Err(LexError {
            message: "unterminated string literal".to_owned(),
            span: Span {
                start,
                end: self.pos,
            },
        })
    }

    fn lex_byte_string(&mut self, start: usize) -> Result<Vec<u8>, LexError> {
        let mut out = Vec::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => out.push(self.lex_escape(start)?),
                _ => out.push(b),
            }
        }
        Err(LexError {
            message: "unterminated byte string literal".to_owned(),
            span: Span {
                start,
                end: self.pos,
            },
        })
    }

    fn lex_escape(&mut self, start: usize) -> Result<u8, LexError> {
        let Some(esc) = self.peek() else {
            return Err(LexError {
                message: "unterminated escape sequence".to_owned(),
                span: Span {
                    start,
                    end: self.pos,
                },
            });
        };
        self.pos += 1;
        match esc {
            b'n' => Ok(b'\n'),
            b'r' => Ok(b'\r'),
            b't' => Ok(b'\t'),
            b'0' => Ok(b'\0'),
            b'\\' => Ok(b'\\'),
            b'"' => Ok(b'"'),
            b'x' => {
                let (Some(h1), Some(h2)) = (self.peek(), self.peek_at(1)) else {
                    return Err(LexError {
                        message: "incomplete hex escape".to_owned(),
                        span: Span {
                            start,
                            end: self.pos,
                        },
                    });
                };
                self.pos += 2;
                let hex = [h1, h2];
                let s = std::str::from_utf8(&hex).map_err(|_| LexError {
                    message: "invalid hex escape".to_owned(),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                })?;
                u8::from_str_radix(s, 16).map_err(|_| LexError {
                    message: "invalid hex escape".to_owned(),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                })
            }
            _ => Err(LexError {
                message: format!("unknown escape `\\{}`", esc as char),
                span: Span {
                    start,
                    end: self.pos,
                },
            }),
        }
    }

    fn lex_symbol(&mut self, start: usize) -> Result<TokenKind, LexError> {
        let b = self.peek().ok_or_else(|| LexError {
            message: "unexpected EOF".to_owned(),
            span: Span {
                start,
                end: self.pos,
            },
        })?;
        let next = self.peek_at(1);

        let (kind, len) = match (b, next) {
            (b':', Some(b':')) => (TokenKind::ColonColon, 2),
            (b'.', Some(b'.')) if self.peek_at(2) == Some(b'=') => (TokenKind::DotDotEq, 3),
            (b'.', Some(b'.')) => (TokenKind::DotDot, 2),
            (b'-', Some(b'>')) => (TokenKind::Arrow, 2),
            (b'=', Some(b'=')) if self.peek_at(2) == Some(b'=') => (TokenKind::EqEqEq, 3),
            (b'=', Some(b'=')) => (TokenKind::EqEq, 2),
            (b'<', Some(b'=')) => (TokenKind::LtEq, 2),
            (b'>', Some(b'=')) => (TokenKind::GtEq, 2),
            (b'&', Some(b'&')) => (TokenKind::AndAnd, 2),
            (b'|', Some(b'|')) => (TokenKind::OrOr, 2),
            (b'/', _) => (TokenKind::Slash, 1),
            (b'%', _) => (TokenKind::Percent, 1),
            (b'!', Some(b'=')) => (TokenKind::BangEq, 2),
            (b'@', _) => (TokenKind::At, 1),
            (b'!', _) => (TokenKind::Bang, 1),
            (b'&', _) => (TokenKind::Amp, 1),
            (b'|', _) => (TokenKind::Pipe, 1),
            (b'^', _) => (TokenKind::Caret, 1),
            (b'~', _) => (TokenKind::Tilde, 1),
            (b'*', _) => (TokenKind::Star, 1),
            (b'+', _) => (TokenKind::Plus, 1),
            (b'-', _) => (TokenKind::Minus, 1),
            (b'<', _) => (TokenKind::Lt, 1),
            (b'>', _) => (TokenKind::Gt, 1),
            (b'=', _) => (TokenKind::Eq, 1),
            (b'?', _) => (TokenKind::Question, 1),
            (b'.', _) => (TokenKind::Dot, 1),
            (b',', _) => (TokenKind::Comma, 1),
            (b':', _) => (TokenKind::Colon, 1),
            (b';', _) => (TokenKind::Semi, 1),
            (b'(', _) => (TokenKind::LParen, 1),
            (b')', _) => (TokenKind::RParen, 1),
            (b'{', _) => (TokenKind::LBrace, 1),
            (b'}', _) => (TokenKind::RBrace, 1),
            (b'[', _) => (TokenKind::LBracket, 1),
            (b']', _) => (TokenKind::RBracket, 1),
            _ => {
                return Err(LexError {
                    message: format!("unexpected character `{}`", b as char),
                    span: Span {
                        start,
                        end: self.pos + 1,
                    },
                });
            }
        };

        self.pos += len;
        Ok(kind)
    }
}

const fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

const fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_example_baseline_without_errors() {
        let src = include_str!("../../../example.txt");
        let Ok(tokens) = lex(src) else {
            panic!("example.txt should lex cleanly");
        };
        assert!(tokens.len() > 50);
        assert!(matches!(
            tokens.first().map(|t| &t.kind),
            Some(TokenKind::Keyword(Keyword::Format))
        ));
        assert!(matches!(
            tokens.last().map(|t| &t.kind),
            Some(TokenKind::Eof)
        ));
    }

    #[test]
    fn lexes_png_magic_bytes() {
        let Ok(tokens) = lex(r#"b"\x89PNG\r\n\x1a\n""#) else {
            panic!("valid byte literal");
        };
        assert_eq!(
            tokens[0].kind,
            TokenKind::Bytes(b"\x89PNG\r\n\x1a\n".to_vec())
        );
    }
}
