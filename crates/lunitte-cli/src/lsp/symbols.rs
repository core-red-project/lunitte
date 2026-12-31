//! Declarations of a file and what a name refers to.

use super::{Keyword, Path, Source, Span, Token, TokenKind, Value, json, range, uri};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Function,
    Method,
    Struct,
    Class,
    Enum,
    Interface,
    Format,
    Annotation,
    Field,
    Variant,
    Local,
}

impl Kind {
    /// The protocol's `CompletionItemKind`.
    pub(super) fn completion(self) -> u8 {
        match self {
            Self::Function => 3,
            Self::Method => 2,
            Self::Struct | Self::Format => 22,
            Self::Class | Self::Annotation => 7,
            Self::Enum => 13,
            Self::Interface => 8,
            Self::Field => 5,
            Self::Variant => 20,
            Self::Local => 6,
        }
    }
}

pub(super) struct Decl {
    pub(super) name: String,
    pub(super) kind: Kind,
    pub(super) name_span: Span,
    /// The text that declares it, without its body.
    pub(super) signature: (usize, usize),
    /// The type a member belongs to.
    pub(super) container: Option<String>,
    /// Where a local is visible: its function.
    pub(super) scope: (usize, usize),
}

/// An open brace: the type or function it is the body of.
#[derive(Default, Clone)]
pub(super) struct Frame {
    pub(super) ty: Option<(Kind, String)>,
    pub(super) function: Option<(usize, usize)>,
}

/// Every declaration of `text`, from its tokens alone.
pub(super) fn declarations(text: &str) -> Vec<Decl> {
    let Ok(tokens) = lunitte_syntax::lex(text) else {
        return Vec::new();
    };
    let mut scan = Scan {
        text,
        tokens: &tokens,
        frames: vec![Frame::default()],
        pending: Frame::default(),
        nesting: 0,
        found: Vec::new(),
    };
    for index in 0..tokens.len() {
        scan.step(index);
    }
    scan.found
}

pub(super) struct Scan<'a> {
    pub(super) text: &'a str,
    pub(super) tokens: &'a [Token],
    pub(super) frames: Vec<Frame>,
    /// What the next `{` is the body of.
    pub(super) pending: Frame,
    /// Open parentheses and brackets.
    pub(super) nesting: usize,
    pub(super) found: Vec<Decl>,
}

/// The declarations that the name at `at` in the first source may refer to.
pub(super) fn lookup<'a>(sources: &[&'a Source], at: usize) -> Vec<(&'a Source, Decl)> {
    let Some(&here) = sources.first() else {
        return Vec::new();
    };
    let Ok(tokens) = lunitte_syntax::lex(&here.text) else {
        return Vec::new();
    };
    let Some(index) = tokens.iter().position(|t| {
        t.span.start <= at
            && at <= t.span.end
            && matches!(
                t.kind,
                TokenKind::Ident(_) | TokenKind::Keyword(Keyword::Format)
            )
    }) else {
        return Vec::new();
    };
    let span = tokens[index].span;
    let name = &here.text[span.start..span.end];
    let before = index.checked_sub(1).map(|i| &tokens[i].kind);
    let member = before == Some(&TokenKind::Dot);
    let of = (before == Some(&TokenKind::ColonColon))
        .then(|| index.checked_sub(2).map(|i| tokens[i].span))
        .flatten()
        .map(|s| &here.text[s.start..s.end]);
    let all = |wanted: &dyn Fn(&Decl) -> bool| {
        sources
            .iter()
            .flat_map(|&s| declarations(&s.text).into_iter().map(move |d| (s, d)))
            .filter(|(_, d)| d.name == name && wanted(d))
            .collect::<Vec<_>>()
    };
    // The name's own declaration answers for itself.
    if let Some(own) = declarations(&here.text)
        .into_iter()
        .find(|d| d.name_span == span)
    {
        return vec![(here, own)];
    }
    if member {
        return all(&|d| matches!(d.kind, Kind::Field | Kind::Method));
    }
    if let Some(of) = of {
        let inside = all(&|d| d.container.as_deref() == Some(of));
        if !inside.is_empty() {
            return inside;
        }
    }
    let local = declarations(&here.text).into_iter().rfind(|d| {
        d.name == name
            && d.kind == Kind::Local
            && d.name_span.start <= at
            && d.scope.0 <= at
            && at <= d.scope.1
    });
    if let Some(local) = local {
        return vec![(here, local)];
    }
    all(&|d| !matches!(d.kind, Kind::Local | Kind::Field | Kind::Method))
}

pub(super) fn symbols(file: &Path, text: &str) -> Value {
    let uri = uri(file);
    declarations(text)
        .into_iter()
        .filter(|d| d.kind != Kind::Local)
        .map(|d| {
            json!({
                "name": d.name,
                "kind": d.kind.symbol(),
                "containerName": d.container,
                "location": {"uri": uri, "range": range(text, d.name_span)},
            })
        })
        .collect()
}
