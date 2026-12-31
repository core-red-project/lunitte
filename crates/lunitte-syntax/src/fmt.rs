//! `lunitte fmt`: indentation and spacing over the tokens. Line breaks, comments,
//! literals and column alignment stay as written; a line of code too long to
//! read is broken at its brackets.

use crate::lexer::{LexError, lex};
use crate::token::{Keyword, Span, TokenKind};

const INDENT: &str = "    ";
/// The columns a line of code may fill.
const WIDTH: usize = 100;

/// A token or a comment, with the blank space that was before it.
struct Piece<'a> {
    /// `None` for a comment.
    kind: Option<&'a TokenKind>,
    text: &'a str,
    spaces: usize,
    newlines: usize,
}

/// Returns `source` formatted. It never changes what the program means: only
/// blank space moves, and where it decides the parse it is kept.
///
/// # Errors
/// When `source` does not lex, or formatting it would change a token.
pub fn format(source: &str) -> Result<String, LexError> {
    let tokens = lex(source)?;
    let mut pieces = Vec::new();
    let mut last = 0;
    for token in &tokens {
        let Span { start, end } = token.span;
        // Between two tokens there is only blank space and comments.
        let mut gap = &source[last..start];
        loop {
            let at = gap.find("//");
            let blank = &gap[..at.unwrap_or(gap.len())];
            let (spaces, newlines) = measure(blank);
            let Some(at) = at else {
                if token.kind != TokenKind::Eof {
                    pieces.push(Piece {
                        kind: Some(&token.kind),
                        text: &source[start..end],
                        spaces,
                        newlines,
                    });
                }
                break;
            };
            let comment = &gap[at..];
            let len = comment.find('\n').unwrap_or(comment.len());
            pieces.push(Piece {
                kind: None,
                text: comment[..len].trim_end(),
                spaces,
                newlines,
            });
            gap = &comment[len..];
        }
        last = end;
    }
    let out = loop {
        let (out, ends) = print(&pieces);
        if !split(&mut pieces, &ends) {
            break out;
        }
    };
    // The guard that keeps a bug here from rewriting anyone's program.
    if !lex(&out)?
        .iter()
        .map(|t| &t.kind)
        .eq(tokens.iter().map(|t| &t.kind))
    {
        return Err(LexError {
            code: "E0014",
            message: "formatting would change the program".to_owned(),
            span: Span { start: 0, end: 0 },
        });
    }
    Ok(out)
}

fn measure(blank: &str) -> (usize, usize) {
    let newlines = blank.matches('\n').count();
    let spaces = blank.rsplit('\n').next().map_or(0, str::len);
    (spaces, newlines)
}

/// Breaks each line of code that ends past [`WIDTH`], given the column each
/// piece ends at. Says whether it broke any: the pieces may still be too long.
fn split(pieces: &mut [Piece], ends: &[usize]) -> bool {
    let mut breaks = Vec::new();
    let mut from = 0;
    for to in 1..=pieces.len() {
        if to < pieces.len() && pieces[to].newlines == 0 {
            continue;
        }
        let line = from..to;
        from = to;
        let long = line
            .clone()
            .any(|i| pieces[i].kind.is_some() && ends[i] > WIDTH);
        if long {
            breaks.extend(breaks_of(pieces, line, ends));
        }
    }
    for at in &breaks {
        pieces[*at].newlines = 1;
    }
    !breaks.is_empty()
}

/// Where to break the line made of `line`: inside its widest brackets that hold
/// a list or a block, or else after each `;` and before `with`, `&&` and `||`.
fn breaks_of(pieces: &[Piece], line: std::ops::Range<usize>, ends: &[usize]) -> Vec<usize> {
    use TokenKind as T;
    // Each bracket still open, with the separators directly inside it.
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut best: Option<(usize, Vec<usize>)> = None;
    for at in line.clone() {
        match pieces[at].kind {
            Some(T::LParen | T::LBracket | T::LBrace) => open.push((at, Vec::new())),
            Some(T::RParen | T::RBracket | T::RBrace) => {
                let Some((start, separators)) = open.pop() else {
                    continue;
                };
                let block = matches!(pieces[start].kind, Some(T::LBrace));
                if at == start + 1 || separators.is_empty() && !block {
                    continue;
                }
                // A text of several lines starts the columns again.
                let width = ends[at].saturating_sub(ends[start]);
                if best.as_ref().is_none_or(|(widest, _)| width > *widest) {
                    let after = separators.iter().map(|s| s + 1);
                    let mut all: Vec<usize> = std::iter::once(start + 1)
                        .chain(after.filter(|i| *i != at))
                        .chain([at])
                        .collect();
                    // A comment after a separator stays on its line.
                    for i in &mut all {
                        while *i < at && pieces[*i].kind.is_none() {
                            *i += 1;
                        }
                    }
                    best = Some((width, all));
                }
            }
            Some(T::Comma | T::Semi) => {
                if let Some((_, separators)) = open.last_mut() {
                    separators.push(at);
                }
            }
            _ => {}
        }
    }
    let mut found = best.map_or_else(
        || {
            line.clone()
                .filter(|i| {
                    matches!(
                        pieces[*i].kind,
                        Some(T::AndAnd | T::OrOr | T::Keyword(Keyword::With))
                    ) || *i > 0 && matches!(pieces[*i - 1].kind, Some(T::Semi))
                })
                .collect()
        },
        |(_, all)| all,
    );
    found.retain(|i| *i > line.start && pieces[*i].newlines == 0);
    found
}

/// The text of the pieces, and the column each one ends at.
fn print(pieces: &[Piece]) -> (String, Vec<usize>) {
    let mut out = String::new();
    let mut ends = Vec::with_capacity(pieces.len());
    // The open brackets: the line each opened on, and whether it follows `::`.
    let mut open: Vec<(usize, bool)> = Vec::new();
    let mut line = 0;
    let mut previous: Option<&Piece> = None;
    // Whether the token before `previous` ends a value, so `previous` is binary.
    let mut operand = false;
    let mut code: Option<&TokenKind> = None;
    for piece in pieces {
        let closes = matches!(
            piece.kind,
            Some(TokenKind::RBrace | TokenKind::RBracket | TokenKind::RParen)
        );
        // Inside the braces of `use a::{B, C}`.
        let bracket = if closes {
            open.pop()
        } else {
            open.last().copied()
        };
        let use_list = bracket.is_some_and(|(_, list)| list);
        if previous.is_none() || piece.newlines > 0 {
            if previous.is_some() {
                out.push('\n');
                if piece.newlines > 1 {
                    out.push('\n');
                }
                line += 1;
            }
            // Brackets opened on the same line indent once.
            let mut depth = 0;
            let mut last = None;
            // A line that closes lines up with the one that opened.
            let same_as = bracket.filter(|_| closes).map(|(opened, _)| opened);
            for (opened, _) in open.iter().filter(|(line, _)| Some(*line) != same_as) {
                depth += usize::from(last != Some(*opened));
                last = Some(*opened);
            }
            if !closes && continues(code, piece) {
                depth += 1;
            }
            out.push_str(&INDENT.repeat(depth));
        } else if let Some(before) = previous {
            let n = gap(before, piece, operand, use_list);
            out.extend(std::iter::repeat_n(' ', n));
        }
        out.push_str(piece.text);
        let start = out.rfind('\n').map_or(0, |i| i + 1);
        ends.push(out[start..].chars().count());
        if let Some(TokenKind::LBrace | TokenKind::LBracket | TokenKind::LParen) = piece.kind {
            open.push((line, code == Some(&TokenKind::ColonColon)));
        }
        if let Some(kind) = piece.kind {
            operand =
                code.is_some_and(|k| ends_value(k) || *kind == TokenKind::Bang && ends_type(k));
            code = Some(kind);
        }
        previous = Some(piece);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    (out, ends)
}

fn ends_value(kind: &TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::Ident(_)
            | T::Int(_)
            | T::Float(_)
            | T::Str(_)
            | T::Bytes(_)
            | T::Keyword(
                Keyword::True
                    | Keyword::False
                    // Names outside `format`.
                    | Keyword::Chunk
                    | Keyword::Layout
                    | Keyword::Meta
                    | Keyword::Sig
            )
            | T::RParen
            | T::RBracket
            | T::Question
    )
}

/// What a type ends with and a value does not, before the `!` of its errors.
fn ends_type(kind: &TokenKind) -> bool {
    matches!(kind, TokenKind::Gt | TokenKind::Keyword(Keyword::Void))
}

fn binary(kind: &TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::Eq
            | T::EqEq
            | T::EqEqEq
            | T::BangEq
            | T::LtEq
            | T::GtEq
            | T::AndAnd
            | T::OrOr
            | T::Pipe
            | T::Caret
            | T::Slash
            | T::Percent
            | T::Arrow
    )
}

/// Whether a line that starts with `piece` goes on from the one before.
fn continues(before: Option<&TokenKind>, piece: &Piece) -> bool {
    use TokenKind as T;
    let starts = piece.kind.is_some_and(|k| {
        matches!(k, T::Keyword(Keyword::With) | T::Dot | T::Plus) || (binary(k) && *k != T::Pipe)
    });
    starts || before.is_some_and(|k| binary(k) && *k != T::Arrow || *k == T::Plus)
}

/// The spaces between two pieces of one line.
// The arms are in order of priority, so equal ones cannot be merged.
#[allow(clippy::match_same_arms)]
fn gap(a: &Piece, b: &Piece, operand: bool, use_list: bool) -> usize {
    use TokenKind as T;
    let written = b.spaces;
    let kept = written.min(1);
    let (Some(x), Some(y)) = (a.kind, b.kind) else {
        // A comment keeps its column; after one, the line has ended.
        return written.max(1);
    };
    // One space, or more where it lines up a column.
    let aligned = written.max(1);
    let word = |k: &T| {
        matches!(
            k,
            T::Ident(_) | T::Int(_) | T::Float(_) | T::Str(_) | T::Bytes(_) | T::Keyword(_)
        )
    };
    match (x, y) {
        (T::ColonColon | T::Dot, _) | (_, T::ColonColon | T::Dot) => 0,
        (T::LParen | T::LBracket, _) | (_, T::RParen | T::RBracket) => 0,
        (_, T::Comma | T::Semi | T::Colon) => 0,
        (T::Colon, _) => aligned,
        (T::Comma | T::Semi, _) => 1,
        (T::LBrace, T::RBrace) => 0,
        (_, T::RBrace) if use_list => 0,
        (T::LBrace, _) if use_list => 0,
        (T::LBrace, _) | (_, T::RBrace | T::LBrace) => 1,
        (_, T::Eq | T::Arrow) => aligned,
        _ if binary(x) || binary(y) => 1,
        (T::At | T::Tilde, _) => 0,
        // `<<` and `>>` are two tokens that must touch.
        (T::Lt | T::Gt, _) | (_, T::Lt | T::Gt) => kept,
        (_, T::Minus | T::Plus | T::Star | T::Amp) if ends_value(x) => 1,
        (T::Minus | T::Plus | T::Star | T::Amp, _) => usize::from(operand),
        (_, T::Bang) if ends_value(x) || ends_type(x) => 1,
        (T::Bang, _) => usize::from(operand),
        (T::Ident(_), T::LParen | T::LBracket) => 0,
        (T::Keyword(Keyword::If | Keyword::Match | Keyword::Return), T::LParen) => 1,
        _ if word(x) && word(y) => 1,
        (T::RBrace, _) if word(y) => 1,
        _ => kept,
    }
}

#[cfg(test)]
mod tests {
    use super::format;

    fn check(source: &str, expected: &str) {
        let once = format(source).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(once, expected);
        assert_eq!(
            format(&once).unwrap_or_else(|e| panic!("{e}")),
            expected,
            "not stable"
        );
    }

    #[test]
    fn a_contextual_word_is_an_operand() {
        let source = "let a = chunk + layout - meta * sig;\n";
        check(source, source);
    }

    #[test]
    fn indents_and_spaces() {
        check(
            "fn f(a:u32,b : &mut List<u8>)->u32!IoError\nwith cap::read(p)\n{\n\n\n  if a>-1&&!b.ok(){return a-1;}  // why\n  let x=Some(Size{w:-a,h:a*2<<1});\n}\n",
            "fn f(a: u32, b: &mut List<u8>) -> u32 ! IoError\n    with cap::read(p)\n{\n\n    if a>-1 && !b.ok() { return a - 1; }  // why\n    let x = Some(Size { w: -a, h: a * 2<<1 });\n}\n",
        );
    }

    #[test]
    fn closing_lines_and_error_types() {
        check(
            "fn f() -> void ! E {
match x {
Ok(a) -> g(S {
w: a,
}),
}
}
",
            "fn f() -> void ! E {\n    match x {\n        Ok(a) -> g(S {\n            w: a,\n        }),\n    }\n}\n",
        );
    }

    #[test]
    fn a_long_line_is_broken_at_its_brackets() {
        let long = "a".repeat(25);
        check(
            &format!("fn f() {{ let x = g({long}, {long}, h({long})); emit x; }}\n"),
            &format!("fn f() {{\n    let x = g({long}, {long}, h({long}));\n    emit x;\n}}\n"),
        );
        let long = "a".repeat(30);
        check(
            &format!("    let x = g({long}, {long}, {long}); // why\n"),
            &format!("let x = g(\n    {long},\n    {long},\n    {long}\n); // why\n"),
        );
    }

    /// Columns start again inside a text of several lines, so what closes after
    /// it may end before where it opened.
    #[test]
    fn a_long_line_with_a_text_of_several_lines() {
        let long = "a".repeat(110);
        let source = format!("fn f() {{ {long}(\"x\ny\", 2); }}\n");
        let once = format(&source).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(format(&once).unwrap_or_else(|e| panic!("{e}")), once);
    }

    #[test]
    fn keeps_columns_and_use_lists() {
        check(
            "use a::{B, C};\nstruct S {\n width:  u32,\n     h:      u32,\n}\n",
            "use a::{B, C};\nstruct S {\n    width:  u32,\n    h:      u32,\n}\n",
        );
    }
}
