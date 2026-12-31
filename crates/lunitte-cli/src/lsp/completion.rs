//! What may follow a `.`, also in a file that does not parse.

use super::{
    BTreeMap, Decl, Facts, KEYWORDS, Kind, Member, PROBE, Path, Server, Source, TokenKind, Value,
    declarations, json, link, parses, prelude, project, word,
};

/// Where each top-level declaration starts: a line with something in its first
/// column, its annotations included.
pub(super) fn top_level(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let (mut at, mut annotated) = (0, false);
    for line in text.split_inclusive('\n') {
        if line.starts_with(|c: char| c.is_alphabetic() || c == '@') {
            if !annotated && at > 0 {
                starts.push(at);
            }
            annotated = line.starts_with('@');
        }
        at += line.len();
    }
    starts
}

/// `text` with the declarations that do not parse blanked, so that one broken
/// elsewhere says nothing about the rest. The one at `keep` stays. Every other
/// byte stays where it was.
pub(super) fn mended(text: &str, keep: Option<usize>) -> String {
    if parses(text) {
        return text.to_owned();
    }
    let starts = top_level(text);
    let ends = starts.iter().copied().skip(1).chain([text.len()]);
    let mut out = String::with_capacity(text.len());
    for (&from, to) in starts.iter().zip(ends) {
        let part = &text[from..to];
        if keep.is_some_and(|at| (from..to).contains(&at)) || parses(part) {
            out.push_str(part);
        } else {
            for c in part.chars() {
                if c == '\n' {
                    out.push(c);
                } else {
                    out.extend(std::iter::repeat_n(' ', c.len_utf8()));
                }
            }
        }
    }
    out
}

/// What follows the line of `end`, without the rest of its declaration: the
/// braces left open at `start` closed, then the declarations after it.
pub(super) fn cut_short(text: &str, start: usize, end: usize) -> String {
    let starts = top_level(text);
    let from = starts
        .iter()
        .rev()
        .find(|&&s| s <= start)
        .copied()
        .unwrap_or(0);
    let next = starts
        .iter()
        .find(|&&s| s > start)
        .copied()
        .unwrap_or(text.len());
    let open = lunitte_syntax::lex(&text[from..start]).map_or(0, |tokens| {
        tokens.iter().fold(0_usize, |open, t| match t.kind {
            TokenKind::LBrace => open + 1,
            TokenKind::RBrace => open.saturating_sub(1),
            _ => open,
        })
    });
    let line = text[end..next].find('\n').map_or(next, |n| end + n);
    format!(
        "{}\n{}\n{}",
        &text[end..line],
        "}".repeat(open),
        &text[next..]
    )
}

impl Server {
    /// The members of the value before the `.` that the word at `at` follows.
    /// The file does not parse while it is being typed, so it is checked with
    /// a name in that place and what closes the statement.
    pub(super) fn members(&self, file: &Path, at: usize) -> Option<BTreeMap<String, Member>> {
        let text = self.open.get(file)?;
        let start = text[..at].trim_end_matches(word).len();
        let end = text.len() - text[at..].trim_start_matches(word).len();
        if !text[..start].ends_with('.') || text[..start].ends_with("..") {
            return None;
        }
        let path = file.to_string_lossy();
        let (root, name) = project(&path);
        // What follows as written; then without the rest of the declaration,
        // which may be what does not parse.
        let cut = cut_short(text, start, end);
        [&text[end..], &cut].iter().find_map(|rest| {
            ["", ";", ");", ")", "));", " {}"].iter().find_map(|close| {
                let patched = format!("{}{PROBE}{close}{rest}", &text[..start]);
                let mut sources = vec![Source {
                    module: name.clone(),
                    path: path.clone().into_owned(),
                    text: mended(&patched, Some(start)),
                }];
                let read = |f: &Path| self.read(f).map(|text| mended(&text, None));
                let program = link(&root, &name, &read, &mut sources).ok()?;
                lunitte_typecheck::members(&program)
            })
        })
    }

    /// The program at `file` without the declarations that do not parse, and
    /// what checking it says, wrong as it may be.
    pub(super) fn lenient(&self, file: &Path) -> (Vec<Source>, Option<Facts>) {
        let path = file.to_string_lossy();
        let (root, name) = project(&path);
        let text = self.read(file).unwrap_or_default();
        let mut sources = vec![Source {
            module: name.clone(),
            path: path.clone().into_owned(),
            text: mended(&text, None),
        }];
        let read = |f: &Path| self.read(f).map(|text| mended(&text, None));
        let facts = link(&root, &name, &read, &mut sources)
            .ok()
            .and_then(|program| lunitte_typecheck::partial_facts(&program));
        (sources, facts)
    }

    /// Leaves, of the declarations of a name after a `.`, those of the type of
    /// the value before it.
    pub(super) fn narrow<'a>(
        &self,
        file: &Path,
        at: usize,
        found: Vec<(&'a Source, Decl)>,
    ) -> Vec<(&'a Source, Decl)> {
        let owner = self.members(file, at).and_then(|members| {
            let name = &found.first()?.1.name;
            let owner = &members.get(name)?.owner;
            Some(owner.rsplit("::").next()?.to_owned())
        });
        let Some(owner) = owner else {
            return found;
        };
        let theirs = |d: &Decl| d.container.as_deref() == Some(owner.as_str());
        if found.iter().any(|(_, d)| theirs(d)) {
            found.into_iter().filter(|(_, d)| theirs(d)).collect()
        } else {
            found
        }
    }

    pub(super) fn completion(&self, file: &Path, at: usize) -> Value {
        if let Some(members) = self.members(file, at) {
            let items = members.into_iter().map(|(label, member)| {
                let kind = if member.method {
                    Kind::Method
                } else {
                    Kind::Field
                };
                json!({"label": label, "kind": kind.completion()})
            });
            return items.collect();
        }
        let checked = self.check(file);
        let prelude = prelude();
        let sources = checked.sources.iter().chain([&prelude]);
        let Some(text) = self.open.get(file) else {
            return Value::Null;
        };
        let before = text[..at].trim_end_matches(word);
        let mut items: BTreeMap<String, u8> = BTreeMap::new();
        // Here only when the type before a `.` cannot be known, as in a file
        // broken elsewhere: then every member is offered.
        let member = before.ends_with('.');
        let of = before.strip_suffix("::").map(|b| {
            let start = b.trim_end_matches(word);
            &b[start.len()..]
        });
        for (index, source) in sources.enumerate() {
            for decl in declarations(&source.text) {
                let wanted = match of {
                    Some(of) => decl.container.as_deref() == Some(of),
                    None if member => matches!(decl.kind, Kind::Field | Kind::Method),
                    None => match decl.kind {
                        Kind::Local => index == 0 && decl.scope.0 <= at && at <= decl.scope.1,
                        Kind::Field | Kind::Method | Kind::Variant => false,
                        _ => true,
                    },
                };
                if wanted {
                    items.insert(decl.name, decl.kind.completion());
                }
            }
        }
        if !member && of.is_none() {
            for word in KEYWORDS {
                items.entry((*word).to_owned()).or_insert(14);
            }
        }
        items
            .into_iter()
            .map(|(label, kind)| json!({"label": label, "kind": kind}))
            .collect()
    }
}
