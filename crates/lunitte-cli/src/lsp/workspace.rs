//! What needs more than one file: following a name, renaming it, and the
//! symbols of a project.

use super::index::{self, Index, Name};
use super::symbols::{Decl, Kind, declarations, lookup};
use super::{Checked, Server, Source, prelude, range, uri};
use crate::packages::MANIFEST;
use crate::project;
use lunitte_syntax::{Keyword, Span, TokenKind};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The most files of a project that are read.
const MAX_FILES: usize = 2000;

/// The files of some programs, indexed.
pub(super) struct Names {
    pub(super) files: Vec<index::File>,
    pub(super) index: Index,
    pub(super) checked: Vec<(Rc<Checked>, BTreeMap<String, usize>)>,
    /// The files that do not check, and so are not wholly known, each with the
    /// text of its program.
    broken: Vec<(PathBuf, Vec<(PathBuf, String)>)>,
}

/// The `.lun` files of `dir`, and of what is under it when `deep`.
fn sources(dir: &Path, deep: bool, found: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        // A link may lead out of the project, or back into it.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if found.len() >= MAX_FILES || hidden {
            continue;
        }
        if kind.is_dir() && deep && entry.file_name() != "target" {
            sources(&path, deep, found);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "lun") {
            found.insert(path);
        }
    }
}

impl Server {
    /// The files of the project of `file`. Without a manifest, those beside it:
    /// the folder may be anything.
    pub(super) fn project_files(&self, file: &Path) -> BTreeSet<PathBuf> {
        let root = project(&file.to_string_lossy()).0;
        let mut found = BTreeSet::new();
        sources(&root, root.join(MANIFEST).is_file(), &mut found);
        let open = self.open.keys().filter(|f| f.starts_with(&root));
        found.extend(open.cloned());
        found
    }

    /// The programs that start at `roots`, indexed; `own` are those whose names
    /// may be changed.
    pub(super) fn names(
        &self,
        file: &Path,
        roots: &BTreeSet<PathBuf>,
        own: &BTreeSet<PathBuf>,
    ) -> Names {
        let mut files: Vec<index::File> = Vec::new();
        let mut known: BTreeMap<PathBuf, usize> = BTreeMap::new();
        let mut checked = Vec::new();
        let mut broken = Vec::new();
        let mut covered = BTreeSet::new();
        for root in std::iter::once(file).chain(roots.iter().map(PathBuf::as_path)) {
            if covered.contains(root) {
                continue;
            }
            let program = self.check(root);
            if program.analysed.is_err() {
                let texts = program
                    .sources
                    .iter()
                    .map(|s| (PathBuf::from(&s.path), s.text.clone()))
                    .collect();
                broken.push((root.to_path_buf(), texts));
                program.lenient.get_or_init(|| self.lenient(root));
            }
            let mut modules = BTreeMap::new();
            for (at, source) in program.known().0.iter().enumerate() {
                let path = PathBuf::from(&source.path);
                covered.insert(path.clone());
                let index = *known.entry(path.clone()).or_insert_with(|| {
                    files.push(index::File {
                        module: if own.contains(&path) {
                            project(&source.path).1
                        } else {
                            source.module.clone()
                        },
                        own: own.contains(&path),
                        text: source.text.clone(),
                        path,
                    });
                    files.len() - 1
                });
                let label = if at == 0 {
                    String::new()
                } else {
                    source.module.join("::")
                };
                modules.insert(label, index);
            }
            checked.push((program, modules));
        }
        let prelude = prelude();
        files.push(index::File {
            path: PathBuf::new(),
            module: vec!["std".to_owned()],
            text: prelude.text,
            own: false,
        });
        let programs: Vec<index::Checked> = checked
            .iter()
            .filter_map(|(program, modules)| {
                let facts = program.known().1?;
                Some(index::Checked {
                    facts,
                    modules: modules.clone(),
                })
            })
            .collect();
        let index = Index::new(&files, &programs);
        drop(programs);
        Names {
            files,
            index,
            checked,
            broken,
        }
    }

    /// The whole project of `file`, and the name at `offset` of it.
    fn everywhere(&self, file: &Path, offset: usize) -> (Names, Option<usize>) {
        let all = self.project_files(file);
        let names = self.names(file, &all, &all);
        let at = names.find(file, offset);
        (names, at)
    }

    pub(super) fn references(&self, file: &Path, offset: usize, declared: bool) -> Value {
        let (names, at) = self.everywhere(file, offset);
        let Some(declaration) = at.and_then(|at| names.index.declaration(at)) else {
            return json!([]);
        };
        names
            .index
            .references(declaration)
            .filter(|n| declared || !n.declares)
            .filter_map(|n| names.location(n))
            .collect()
    }

    /// The range that a rename of the name at `offset` starts from.
    pub(super) fn prepare_rename(&self, file: &Path, offset: usize) -> Result<Value, String> {
        let (names, at) = self.everywhere(file, offset);
        let (at, _) = names.renamable(at)?;
        let name = &names.index.names[at];
        Ok(range(&names.files[name.file].text, name.span))
    }

    /// The edits of a rename, or why it would change what the program means.
    pub(super) fn rename(&self, file: &Path, offset: usize, new: &str) -> Result<Value, String> {
        let word = lunitte_syntax::lex(new).is_ok_and(|t| {
            matches!(t.as_slice(), [a, _] if matches!(&a.kind, TokenKind::Ident(n) if n == new))
        });
        if !word || ["self", "Self", "super", "_", "Some", "None", "Ok", "Err"].contains(&new) {
            return Err(format!("`{new}` is not a name that can be given"));
        }
        let (names, at) = self.everywhere(file, offset);
        let (at, declaration) = names.renamable(at)?;
        let name = &names.index.names[at];
        let old = &names.files[name.file].text[name.span.start..name.span.end];
        // The declaring module, and the files the rename rewrites: what a
        // broken program must reach to be able to use the name.
        let edited: BTreeSet<usize> = names.index.renamed(declaration).map(|n| n.file).collect();
        let reach: Vec<(&Path, &str)> = edited
            .iter()
            .filter_map(|&f| {
                let file = &names.files[f];
                Some((file.path.as_path(), file.module.last()?.as_str()))
            })
            .collect();
        if let Some(broken) = names.broken_with(old, &reach) {
            return Err(format!(
                "fix the errors first: {} does not check",
                broken.display()
            ));
        }
        // Two names at one place are a `{ x }`: the field, then the value.
        let mut shared: BTreeMap<(usize, usize), Vec<*const Name>> = BTreeMap::new();
        for name in &names.index.names {
            shared
                .entry((name.file, name.span.start))
                .or_default()
                .push(name);
        }
        let mut edits: BTreeMap<usize, BTreeMap<usize, (Span, String)>> = BTreeMap::new();
        for name in names.index.renamed(declaration) {
            let text = &names.files[name.file].text;
            let old = &text[name.span.start..name.span.end];
            let new_text = match shared.get(&(name.file, name.span.start)).map(Vec::as_slice) {
                Some([field, _]) if std::ptr::eq(*field, name) => format!("{new}: {old}"),
                Some([_, _]) => format!("{old}: {new}"),
                _ => new.to_owned(),
            };
            let file = edits.entry(name.file).or_default();
            file.insert(name.span.start, (name.span, new_text));
        }
        // Made on a copy first: everything must still check and mean the same.
        let mut after = Self {
            open: self.open.clone(),
            ..Self::default()
        };
        let mut changes = serde_json::Map::new();
        for (file, edits) in &edits {
            let source = &names.files[*file];
            let mut text = source.text.clone();
            for (span, new_text) in edits.values().rev() {
                text.replace_range(span.start..span.end, new_text);
            }
            after.open.insert(source.path.clone(), text);
            let list: Vec<Value> = edits
                .values()
                .map(|(span, new)| json!({"range": range(&source.text, *span), "newText": new}))
                .collect();
            changes.insert(uri(&source.path), Value::Array(list));
        }
        let all = after.project_files(file);
        let renamed = after.names(file, &all, &all);
        if renamed.broken_with(old, &reach).is_some()
            || renamed.broken_with(new, &reach).is_some()
            || !renamed.index.means_the_same(&names.index)
        {
            return Err(format!("`{new}` is already taken where this name is used"));
        }
        Ok(json!({ "changes": changes }))
    }

    /// The declarations of the project whose name has `query` in it.
    pub(super) fn workspace_symbols(&self, query: &str) -> Value {
        let mut files = BTreeSet::new();
        if let Some(root) = &self.root {
            sources(root, true, &mut files);
        }
        for open in self.open.keys() {
            files.extend(self.project_files(open));
        }
        let query = query.to_lowercase();
        let mut found = Vec::new();
        for file in files {
            let Ok(text) = self.read(&file) else {
                continue;
            };
            for decl in declarations(&text) {
                if decl.kind != Kind::Local && decl.name.to_lowercase().contains(&query) {
                    found.push(json!({
                        "name": decl.name,
                        "kind": decl.kind.symbol(),
                        "containerName": decl.container,
                        "location": {"uri": uri(&file), "range": range(&text, decl.name_span)},
                    }));
                }
            }
        }
        Value::Array(found)
    }

    /// The signature of what is being called at `offset`, and the argument.
    pub(super) fn signature_help(&self, file: &Path, offset: usize) -> Value {
        let Some(text) = self.open.get(file) else {
            return Value::Null;
        };
        let Ok(tokens) = lunitte_syntax::lex(&text[..offset]) else {
            return Value::Null;
        };
        // What is open at the cursor, with the commas seen in each.
        let mut open: Vec<(usize, u32)> = Vec::new();
        for (at, token) in tokens.iter().enumerate() {
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => open.push((at, 0)),
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    open.pop();
                }
                TokenKind::Comma => {
                    if let Some(last) = open.last_mut() {
                        last.1 += 1;
                    }
                }
                _ => {}
            }
        }
        let Some((callee, argument)) = open.iter().rev().find_map(|&(paren, commas)| {
            let name = tokens.get(paren.checked_sub(1)?)?;
            (tokens[paren].kind == TokenKind::LParen && matches!(name.kind, TokenKind::Ident(_)))
                .then_some((name.span.start, commas))
        }) else {
            return Value::Null;
        };
        // The whole project: a file being typed in loads no modules.
        let mut beside = self.project_files(file);
        beside.remove(file);
        let others: Vec<Source> = beside
            .into_iter()
            .filter_map(|path| {
                Some(Source {
                    module: project(&path.to_string_lossy()).1,
                    text: self.read(&path).ok()?,
                    path: path.to_string_lossy().into_owned(),
                })
            })
            .collect();
        let here = Source {
            module: Vec::new(),
            path: file.to_string_lossy().into_owned(),
            text: text.clone(),
        };
        let prelude = prelude();
        let programs: Vec<&Source> = std::iter::once(&here)
            .chain(&others)
            .chain([&prelude])
            .collect();
        let mut found = self.narrow(file, callee, lookup(&programs, callee));
        // `use a::b as c;`: what `c` calls is declared as `b`.
        if found.is_empty()
            && let Some(original) = aliased(text, callee)
        {
            found = lookup(&programs, original);
        }
        let callable = |d: &Decl| matches!(d.kind, Kind::Function | Kind::Method | Kind::Variant);
        let Some((source, decl)) = found.iter().find(|(_, d)| callable(d)) else {
            return Value::Null;
        };
        let label = source.text[decl.signature.0..decl.signature.1].trim();
        let parameters: Vec<Value> = parameters(label)
            .into_iter()
            .map(|p| json!({"label": p}))
            .collect();
        json!({
            "signatures": [{
                "label": label,
                "parameters": parameters,
                "documentation": documentation(&source.text, decl.signature.0),
            }],
            "activeSignature": 0,
            "activeParameter": argument,
        })
    }
}

/// Where the name that an `as` gives the name at `at` is an alias of is written.
fn aliased(text: &str, at: usize) -> Option<usize> {
    let tokens = lunitte_syntax::lex(text)
        .or_else(|_| lunitte_syntax::lex(&text[..at]))
        .ok()?;
    let written = |t: &lunitte_syntax::Token| match &t.kind {
        TokenKind::Ident(name) => Some(name.clone()),
        _ => None,
    };
    let name = written(tokens.iter().find(|t| t.span.start == at)?)?;
    tokens.windows(3).find_map(|w| {
        let is = w[1].kind == TokenKind::Keyword(Keyword::As);
        (is && written(&w[2]).as_ref() == Some(&name)).then_some(w[0].span.start)
    })
}

/// The parameters written between the first parentheses of `signature`,
/// without the receiver.
fn parameters(signature: &str) -> Vec<String> {
    let Some(open) = signature.find('(') else {
        return Vec::new();
    };
    let (mut depth, mut from) = (0_usize, open + 1);
    let mut found = Vec::new();
    for (at, c) in signature.char_indices().skip_while(|(at, _)| *at <= open) {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' if depth == 0 => {
                found.push(&signature[from..at]);
                break;
            }
            ')' | ']' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                found.push(&signature[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    found
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty() && !["self", "&self", "&mut self"].contains(p))
        .map(str::to_owned)
        .collect()
}

/// The comment lines just above the declaration that starts at `start`.
pub(super) fn documentation(text: &str, start: usize) -> String {
    let line = text[..start].rfind('\n').map_or(0, |n| n + 1);
    let mut lines: Vec<&str> = text[..line]
        .lines()
        .rev()
        .map(str::trim)
        .skip_while(|l| l.starts_with('@'))
        .map_while(|l| l.strip_prefix("//"))
        .map(|l| l.trim_start_matches(['/', '!']).trim())
        .collect();
    lines.reverse();
    lines.join("\n")
}

impl Names {
    /// A program that does not check, writes `word`, and reads or imports one
    /// of the files of `reach`: it may use what the word names, out of sight.
    fn broken_with(&self, word: &str, reach: &[(&Path, &str)]) -> Option<&Path> {
        let writes = |text: &str, word: &str| {
            lunitte_syntax::lex(text).map_or_else(
                |_| text.contains(word),
                |tokens| {
                    tokens
                        .iter()
                        .any(|t| matches!(&t.kind, TokenKind::Ident(n) if n == word))
                },
            )
        };
        self.broken
            .iter()
            .find(|(_, texts)| {
                texts.iter().any(|(_, text)| writes(text, word))
                    && reach.iter().any(|&(file, module)| {
                        texts
                            .iter()
                            .any(|(path, text)| path == file || writes(text, module))
                    })
            })
            .map(|(path, _)| path.as_path())
    }

    fn file(&self, path: &Path) -> Option<usize> {
        self.files.iter().position(|f| f.path == path)
    }

    pub(super) fn find(&self, path: &Path, offset: usize) -> Option<usize> {
        self.index.at(self.file(path)?, offset)
    }

    /// Where `name` is, unless it is in the language itself.
    pub(super) fn location(&self, name: &Name) -> Option<Value> {
        let file = &self.files[name.file];
        (!file.path.as_os_str().is_empty())
            .then(|| json!({"uri": uri(&file.path), "range": range(&file.text, name.span)}))
    }

    /// The name at the cursor and its declaration, if it may be renamed.
    fn renamable(&self, at: Option<usize>) -> Result<(usize, usize), String> {
        let found = at.and_then(|at| Some((at, self.index.declaration(at)?)));
        let Some((at, declaration)) = found else {
            return Err("there is no name here that can be renamed".to_owned());
        };
        if let Some(why) = self.index.fixed(&self.files, declaration) {
            return Err(format!("this name cannot be renamed: {why}"));
        }
        let name = &self.index.names[at];
        if &self.files[name.file].text[name.span.start..name.span.end] == "main" {
            return Err("`main` is where a program starts".to_owned());
        }
        Ok((at, declaration))
    }
}
