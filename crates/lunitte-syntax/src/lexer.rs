//! Hand-written lexer for Lunitte v0.1.

use crate::token::{Keyword, Span, Token, TokenKind};
use std::fmt;

/// Error returned when lexing invalid input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    /// The diagnostic code.
    pub code: &'static str,
    /// What went wrong, for a person to read.
    pub message: String,
    /// Where it is written, in bytes of the source.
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
                let kind = if let Some(length) = self.float_length() {
                    self.pos += length;
                    let text = String::from_utf8_lossy(&self.src[start..self.pos]);
                    TokenKind::Float(text.replace('_', ""))
                } else {
                    TokenKind::Int(self.lex_int(start)?)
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

    /// Decimal, `0x`, `0o` and `0b`, with `_` between digits.
    /// How long the float starting here is: decimal digits followed by a
    /// fraction, an exponent or both. `None` for an integer.
    fn float_length(&self) -> Option<usize> {
        let digit = |at: usize| self.peek_at(at).is_some_and(|c| c.is_ascii_digit());
        let digits = |mut at: usize| {
            while digit(at) || self.peek_at(at) == Some(b'_') {
                at += 1;
            }
            at
        };
        let mut at = digits(0);
        let mut float = false;
        if self.peek_at(at) == Some(b'.') && digit(at + 1) {
            at = digits(at + 1);
            float = true;
        }
        if matches!(self.peek_at(at), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(self.peek_at(at + 1), Some(b'+' | b'-')));
            if digit(at + 1 + sign) {
                at = digits(at + 1 + sign);
                float = true;
            }
        }
        float.then_some(at)
    }

    fn lex_int(&mut self, start: usize) -> Result<u64, LexError> {
        let radix = match (self.peek(), self.peek_at(1)) {
            (Some(b'0'), Some(b'x' | b'X')) => 16,
            (Some(b'0'), Some(b'o')) => 8,
            (Some(b'0'), Some(b'b')) => 2,
            _ => 10,
        };
        if radix != 10 {
            self.pos += 2;
        }
        let from = self.pos;
        while self.peek().is_some_and(is_ident_continue) {
            self.pos += 1;
        }
        let digits: String = String::from_utf8_lossy(&self.src[from..self.pos]).replace('_', "");
        u64::from_str_radix(&digits, radix).map_err(|_| LexError {
            code: "E0005",
            message: format!(
                "invalid integer literal `{}`",
                String::from_utf8_lossy(&self.src[start..self.pos])
            ),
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
                // Escapes above 0x7F may not add up to UTF-8.
                b'"' => {
                    return String::from_utf8(out).map_err(|_| {
                        self.error(
                            "E0001",
                            start,
                            "a string must be UTF-8: use `b\"…\"` for raw bytes",
                        )
                    });
                }
                b'\\' if self.peek() == Some(b'u') => {
                    let c = self.lex_unicode(start)?;
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                b'\\' => out.push(self.lex_escape(start)?),
                _ => out.push(b),
            }
        }
        Err(self.error("E0002", start, "unterminated string literal"))
    }

    /// `\u{1F600}`, from the `u`.
    fn lex_unicode(&mut self, start: usize) -> Result<char, LexError> {
        let wrong = "expected `\\u{…}` with the hex number of a character";
        self.pos += 1;
        if self.peek() != Some(b'{') {
            return Err(self.error("E0003", start, wrong));
        }
        self.pos += 1;
        let from = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        let code = std::str::from_utf8(&self.src[from..self.pos])
            .ok()
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .and_then(char::from_u32)
            .filter(|_| self.peek() == Some(b'}'))
            .ok_or_else(|| self.error("E0004", start, wrong))?;
        self.pos += 1;
        Ok(code)
    }

    fn error(&self, code: &'static str, start: usize, message: &str) -> LexError {
        LexError {
            code,
            message: message.to_owned(),
            span: Span {
                start,
                end: self.pos,
            },
        }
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
            code: "E0007",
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
                code: "E0008",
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
                        code: "E0009",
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
                    code: "E0010",
                    message: "invalid hex escape".to_owned(),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                })?;
                u8::from_str_radix(s, 16).map_err(|_| LexError {
                    code: "E0010",
                    message: "invalid hex escape".to_owned(),
                    span: Span {
                        start,
                        end: self.pos,
                    },
                })
            }
            _ => Err(LexError {
                code: "E0011",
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
            code: "E0012",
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
                let found = String::from_utf8_lossy(&self.src[start..]).chars().next();
                let found = found.unwrap_or('?');
                return Err(LexError {
                    code: "E0013",
                    message: format!("unexpected character `{found}`; names are ASCII"),
                    span: Span {
                        start,
                        end: start + found.len_utf8(),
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
        let src = include_str!("../../../examples/tour.lun");
        let Ok(tokens) = lex(src) else {
            panic!("tour.lun should lex cleanly");
        };
        assert!(tokens.len() > 50);
        assert!(matches!(
            tokens.first().map(|t| &t.kind),
            Some(TokenKind::Ident(word)) if word == "use"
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

    #[test]
    fn integers_and_strings_in_every_spelling() {
        let kinds = |src| lex(src).map(|t| t.into_iter().map(|t| t.kind).collect::<Vec<_>>());
        assert!(matches!(
            kinds("0b10 0o17 0xff 1_000").as_deref(),
            Ok([
                TokenKind::Int(2),
                TokenKind::Int(15),
                TokenKind::Int(255),
                TokenKind::Int(1000),
                _
            ])
        ));
        assert!(matches!(kinds(r#""\u{e9}""#).as_deref(), Ok([TokenKind::Str(s), _]) if s == "é"));
        for wrong in ["0b2", "0x", r#""\xff""#, r#""\u{110000}""#] {
            assert!(lex(wrong).is_err(), "{wrong}");
        }
    }
}
