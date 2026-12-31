//! `lunitte lsp`: the Language Server Protocol on stdin and stdout.
//!
//! Diagnostics are those of `check`. Names are found in the tokens, so symbols,
//! definitions and completion still work in a file that does not parse.

mod completion;
mod index;
mod symbols;
mod workspace;
use crate::{EXIT_ERROR, Problem, Source, analyse, link, lowers, module_file, project, warned};
use lunitte_syntax::{Keyword, Span, Token, TokenKind};
use lunitte_typecheck::{Facts, Member, PRELUDE, PROBE};
use serde_json::{Value, json};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use symbols::{Decl, Frame, Kind, Scan, declarations, lookup, symbols};
use workspace::documentation;

/// The largest message read: far above any source file.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;

pub fn run() -> ExitCode {
    let mut server = Server::default();
    match server.serve(&mut io::stdin().lock(), &mut io::stdout().lock()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

#[derive(Default)]
struct Server {
    /// The text of each open file, as the editor has it.
    open: BTreeMap<PathBuf, String>,
    /// The files each open file left diagnostics on.
    published: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    /// The last check of the program each file starts.
    checked: RefCell<BTreeMap<PathBuf, Rc<Checked>>>,
    /// The folder the editor opened.
    root: Option<PathBuf>,
    shut_down: bool,
}

/// A program as it was checked, which stands while its files say the same.
struct Checked {
    sources: Vec<Source>,
    analysed: crate::Analysed,
    /// For a program that does not check, what can still be known of it: made
    /// when first asked for.
    lenient: OnceCell<(Vec<Source>, Option<Facts>)>,
    /// Each diagnostic and the file it is in.
    diagnostics: Vec<(PathBuf, Value)>,
}

impl Checked {
    /// The files as they can be read by their names, and what is known of them.
    fn known(&self) -> (&[Source], Option<&Facts>) {
        match (&self.analysed, self.lenient.get()) {
            (Ok((_, facts)), _) => (&self.sources, Some(facts)),
            (Err(_), Some((sources, facts))) => (sources, facts.as_ref()),
            (Err(_), None) => (&self.sources, None),
        }
    }
}

/// The next message, or `None` when the input ends.
fn receive(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.by_ref().take(4096).read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            length = value.trim().parse::<u64>().ok();
        }
    }
    let length = length
        .filter(|&n| n <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::other("a message without a usable Content-Length"))?;
    let mut body = Vec::new();
    input.by_ref().take(length).read_to_end(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(io::Error::other)
}

fn send(output: &mut impl Write, mut message: Value) -> io::Result<()> {
    message["jsonrpc"] = json!("2.0");
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}

impl Server {
    /// Answers until `exit`, and says whether `shutdown` came before it.
    fn serve(&mut self, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<bool> {
        while let Some(message) = receive(input)? {
            let method = message["method"].as_str().unwrap_or_default();
            let params = &message["params"];
            if method == "exit" {
                break;
            }
            if let Some(id) = message.get("id") {
                let answer = match self.request(method, params) {
                    Some(Ok(result)) => json!({"id": id, "result": result}),
                    Some(Err(why)) => json!({"id": id, "error": {"code": -32803, "message": why}}),
                    None => json!({"id": id, "error": {
                        "code": -32601, "message": format!("unknown method `{method}`")
                    }}),
                };
                send(output, answer)?;
            } else if self.notification(method, params) {
                for (file, diagnostics) in self.diagnose() {
                    send(
                        output,
                        json!({"method": "textDocument/publishDiagnostics", "params": {
                            "uri": uri(&file), "diagnostics": diagnostics
                        }}),
                    )?;
                }
            }
        }
        Ok(self.shut_down)
    }

    /// Whether what is open changed.
    fn notification(&mut self, method: &str, params: &Value) -> bool {
        let Some(file) = params["textDocument"]["uri"].as_str().and_then(path) else {
            return false;
        };
        // Opening, saving or closing a file can make a module or a manifest
        // appear that no check has read: all of them are made again.
        if method != "textDocument/didChange" {
            self.checked.get_mut().clear();
        }
        let text = match method {
            "textDocument/didOpen" => params["textDocument"]["text"].as_str(),
            // Full synchronisation: the last change is the whole file.
            "textDocument/didChange" => params["contentChanges"]
                .as_array()
                .and_then(|changes| changes.last())
                .and_then(|change| change["text"].as_str()),
            "textDocument/didSave" => return true,
            "textDocument/didClose" => {
                self.open.remove(&file);
                return true;
            }
            _ => None,
        };
        let Some(text) = text else { return false };
        self.open.insert(file, text.to_owned());
        true
    }

    fn request(&mut self, method: &str, params: &Value) -> Option<Result<Value, String>> {
        if method == "initialize" {
            self.root = params["rootUri"].as_str().and_then(path);
        }
        let file = params["textDocument"]["uri"].as_str().and_then(path);
        let at = || {
            let file = file.as_ref()?;
            let text = self.open.get(file)?;
            Some((file.as_path(), offset(text, &params["position"])))
        };
        if let "textDocument/rename" | "textDocument/prepareRename" = method {
            let Some((file, offset)) = at() else {
                return Some(Err("the file is not open".to_owned()));
            };
            return Some(if method == "textDocument/rename" {
                let new = params["newName"].as_str().unwrap_or_default();
                self.rename(file, offset, new)
            } else {
                self.prepare_rename(file, offset)
            });
        }
        let result = match method {
            "initialize" => json!({
                "serverInfo": {"name": "lunitte", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {
                    "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                    "documentFormattingProvider": true,
                    "documentSymbolProvider": true,
                    "definitionProvider": true,
                    "hoverProvider": true,
                    "completionProvider": {"triggerCharacters": [".", ":"]},
                    "referencesProvider": true,
                    "renameProvider": {"prepareProvider": true},
                    "workspaceSymbolProvider": true,
                    "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                },
            }),
            "shutdown" => {
                self.shut_down = true;
                Value::Null
            }
            "textDocument/formatting" => file
                .as_ref()
                .and_then(|f| self.open.get(f))
                .map_or(Value::Null, |text| formatting(text)),
            "textDocument/documentSymbol" => file
                .as_ref()
                .and_then(|f| self.open.get(f).map(|text| symbols(f, text)))
                .unwrap_or(Value::Null),
            "textDocument/definition" => at().map_or(Value::Null, |(f, o)| self.definition(f, o)),
            "textDocument/hover" => at().map_or(Value::Null, |(f, o)| self.hover(f, o)),
            "textDocument/completion" => at().map_or(Value::Null, |(f, o)| self.completion(f, o)),
            "textDocument/references" => {
                let declared = params["context"]["includeDeclaration"] == true;
                at().map_or(Value::Null, |(f, o)| self.references(f, o, declared))
            }
            "textDocument/signatureHelp" => {
                at().map_or(Value::Null, |(f, o)| self.signature_help(f, o))
            }
            "workspace/symbol" => {
                self.workspace_symbols(params["query"].as_str().unwrap_or_default())
            }
            _ => return None,
        };
        Some(Ok(result))
    }

    /// What `read` of a file gives: the editor's text when it is open.
    fn read(&self, file: &Path) -> io::Result<String> {
        match self.open.get(file) {
            Some(text) => Ok(text.clone()),
            None => fs::read_to_string(file),
        }
    }

    /// The program that starts at `file`, checked again only when one of the
    /// files it was read from says something else.
    fn check(&self, file: &Path) -> Rc<Checked> {
        if let Some(checked) = self.checked.borrow().get(file)
            && checked
                .sources
                .iter()
                .all(|s| self.read(Path::new(&s.path)).is_ok_and(|t| t == s.text))
        {
            return Rc::clone(checked);
        }
        let text = self.read(file).unwrap_or_default();
        let path = file.to_string_lossy();
        let (sources, analysed) = analyse(&path, text, &|f| self.read(f));
        let diagnostics = diagnostics(file, &sources, &analysed);
        let checked = Rc::new(Checked {
            sources,
            analysed,
            lenient: OnceCell::new(),
            diagnostics,
        });
        let mut kept = self.checked.borrow_mut();
        kept.insert(file.to_path_buf(), Rc::clone(&checked));
        checked
    }

    /// The diagnostics of every file that has or just lost some.
    fn diagnose(&mut self) -> Vec<(PathBuf, Vec<Value>)> {
        let mut found: BTreeMap<PathBuf, Vec<Value>> = BTreeMap::new();
        // Those that had some are sent again, empty if nothing is left.
        for file in self.published.values().flatten() {
            found.entry(file.clone()).or_default();
        }
        let mut published = BTreeMap::new();
        for file in self.open.keys() {
            found.entry(file.clone()).or_default();
            let mut wrong = BTreeSet::new();
            for (at, diagnostic) in &self.check(file).diagnostics {
                let list = found.entry(at.clone()).or_default();
                // Two roots that import the same module say the same.
                if !list.contains(diagnostic) {
                    list.push(diagnostic.clone());
                }
                wrong.insert(at.clone());
            }
            published.insert(file.clone(), wrong);
        }
        self.published = published;
        found.into_iter().collect()
    }

    fn definition(&self, file: &Path, at: usize) -> Value {
        // By its scope when the file parses, and else by the name alone.
        let alone = BTreeSet::new();
        let names = self.names(file, &alone, &alone);
        if let Some(found) = names.find(file, at).and_then(|n| names.index.definition(n)) {
            return names
                .location(&names.index.names[found])
                .into_iter()
                .collect();
        }
        let checked = self.check(file);
        let sources: Vec<&Source> = checked.sources.iter().collect();
        let found = self.narrow(file, at, lookup(&sources, at));
        let locations: Vec<Value> = found
            .iter()
            .filter(|(source, _)| !source.path.is_empty())
            .map(|(source, d)| {
                json!({"uri": uri(Path::new(&source.path)), "range": range(&source.text, d.name_span)})
            })
            .collect();
        Value::Array(locations)
    }

    fn hover(&self, file: &Path, at: usize) -> Value {
        let alone = BTreeSet::new();
        let names = self.names(file, &alone, &alone);
        let said = names
            .find(file, at)
            .and_then(|n| names.index.definition(n))
            .and_then(|found| {
                let name = &names.index.names[found];
                let text = &names.files[name.file].text;
                let written = &text[name.span.start..name.span.end];
                let declared = declarations(text)
                    .into_iter()
                    .find(|d| d.name_span == name.span);
                // The type the checker gave a local, by the last statement or
                // declaration that starts before its name.
                let typed = names.checked.iter().find_map(|(program, modules)| {
                    let facts = program.known().1?;
                    facts
                        .bindings
                        .iter()
                        .filter(|b| {
                            modules.get(&b.module) == Some(&name.file)
                                && b.name == written
                                && b.span.start <= name.span.start
                        })
                        .max_by_key(|b| b.span.start)
                        .map(|b| b.ty.to_string())
                });
                match declared {
                    Some(d) => {
                        let signature = text[d.signature.0..d.signature.1].trim();
                        let said = match typed {
                            Some(ty) if d.kind == Kind::Local && !signature.contains(':') => {
                                if signature.starts_with("let") {
                                    format!("let {written}: {ty}")
                                } else {
                                    format!("{written}: {ty}")
                                }
                            }
                            _ => signature.to_owned(),
                        };
                        Some((said, documentation(text, d.signature.0)))
                    }
                    None => typed.map(|ty| (format!("{written}: {ty}"), String::new())),
                }
            });
        // A file that does not parse: what declares the name, as written.
        let said = said.or_else(|| {
            let checked = self.check(file);
            let prelude = prelude();
            let sources: Vec<&Source> = checked.sources.iter().chain([&prelude]).collect();
            let found = self.narrow(file, at, lookup(&sources, at));
            let (source, decl) = found.first()?;
            let signature = source.text[decl.signature.0..decl.signature.1].trim();
            Some((
                signature.to_owned(),
                documentation(&source.text, decl.signature.0),
            ))
        });
        said.map_or(Value::Null, |(said, documentation)| {
            let value = format!("```lunitte\n{said}\n```\n{documentation}");
            json!({"contents": {"kind": "markdown", "value": value.trim_end()}})
        })
    }
}

/// Whether `c` can be part of a name.
fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "annotation",
    "break",
    "class",
    "continue",
    "defer",
    "else",
    "emit",
    "enum",
    "false",
    "fn",
    "for",
    "format",
    "if",
    "impl",
    "in",
    "inspect",
    "interface",
    "let",
    "match",
    "mut",
    "open",
    "pub",
    "return",
    "struct",
    "true",
    "try",
    "use",
    "void",
    "while",
    "with",
];

/// What is wrong with the program that starts at `file`, and where.
fn diagnostics(
    file: &Path,
    sources: &[Source],
    analysed: &crate::Analysed,
) -> Vec<(PathBuf, Value)> {
    // Each with the protocol's severity: 1 is an error, 2 a warning.
    let problems: Vec<_> = match analysed {
        Ok((program, facts)) => {
            let warnings = facts.warnings.iter();
            let broken = lowers(program, facts).err().into_iter().map(|p| *p);
            broken.chain(warnings.map(warned)).collect()
        }
        Err(problems) => problems.clone(),
    };
    problems
        .into_iter()
        .map(|problem| {
            // The protocol's: 1 is an error, 2 a warning.
            let severity = if problem.severity() == "warning" {
                2
            } else {
                1
            };
            let mut message = problem.message.clone();
            for (label, said) in [("note", &problem.note), ("help", &problem.help)] {
                if let Some(said) = said {
                    message = format!("{message}\n{label}: {said}");
                }
            }
            let Problem {
                module, span, code, ..
            } = problem;
            // The root file has no module in a diagnostic.
            let found = if module.is_empty() {
                None
            } else {
                sources.iter().find(|s| s.module.join("::") == module)
            };
            let (at, text) = match found {
                Some(s) => (PathBuf::from(&s.path), s.text.as_str()),
                None if module.is_empty() => (
                    file.to_path_buf(),
                    sources.first().map_or("", |s| s.text.as_str()),
                ),
                // A module that was named and could not be read.
                None => (module_file(&file.to_string_lossy(), &module), ""),
            };
            let span = span.unwrap_or(Span { start: 0, end: 0 });
            let diagnostic = json!({
                "range": range(text, span),
                "severity": severity,
                "code": code,
                "source": "lunitte",
                "message": message,
            });
            (at, diagnostic)
        })
        .collect()
}

fn prelude() -> Source {
    Source {
        module: Vec::new(),
        path: String::new(),
        text: PRELUDE.to_owned(),
    }
}

impl Kind {
    /// The protocol's `SymbolKind`.
    fn symbol(self) -> u8 {
        match self {
            Self::Function => 12,
            Self::Method => 6,
            Self::Struct => 23,
            Self::Class => 5,
            Self::Enum => 10,
            Self::Interface => 11,
            Self::Format => 19,
            Self::Annotation => 24,
            Self::Field => 8,
            Self::Variant => 22,
            Self::Local => 13,
        }
    }
}

impl Scan<'_> {
    fn word(&self, index: usize) -> Option<&str> {
        let token = self.tokens.get(index)?;
        matches!(token.kind, TokenKind::Ident(_) | TokenKind::Keyword(_))
            .then(|| &self.text[token.span.start..token.span.end])
    }

    fn kind(&self, index: usize) -> Option<&TokenKind> {
        self.tokens.get(index).map(|t| &t.kind)
    }

    fn step(&mut self, index: usize) {
        match self.tokens[index].kind {
            TokenKind::LParen | TokenKind::LBracket => self.nesting += 1,
            TokenKind::RParen | TokenKind::RBracket => {
                self.nesting = self.nesting.saturating_sub(1);
            }
            TokenKind::LBrace => {
                let mut frame = std::mem::take(&mut self.pending);
                let outer = self.frames.last().and_then(|f| f.function);
                frame.function = frame.function.or(outer);
                self.frames.push(frame);
            }
            TokenKind::RBrace => {
                if self.frames.len() > 1 {
                    self.frames.pop();
                }
            }
            // A signature without a body.
            TokenKind::Semi if self.nesting == 0 => self.pending = Frame::default(),
            _ => self.declare(index),
        }
    }

    fn declare(&mut self, index: usize) {
        let Some(word) = self.word(index) else { return };
        let frame = self.frames.last().cloned().unwrap_or_default();
        if word == "impl" {
            // `impl T` or `impl I for T`: the members are T's.
            let mut at = index + 1;
            let mut target = None;
            while !matches!(
                self.kind(at),
                None | Some(TokenKind::LBrace | TokenKind::Eof)
            ) {
                let named = target.is_none() || self.word(at - 1) == Some("for");
                if let Some(name) = self.word(at).filter(|&w| named && w != "for") {
                    target = Some(name.to_owned());
                }
                at += 1;
            }
            self.pending.ty = target.map(|name| (Kind::Class, name));
            return;
        }
        let kind = match word {
            "fn" if frame.ty.is_some() => Some(Kind::Method),
            "fn" => Some(Kind::Function),
            "struct" => Some(Kind::Struct),
            "class" => Some(Kind::Class),
            "enum" => Some(Kind::Enum),
            "interface" => Some(Kind::Interface),
            "format" => Some(Kind::Format),
            "annotation" => Some(Kind::Annotation),
            _ => None,
        };
        let previous = index.checked_sub(1).and_then(|i| self.word(i));
        if let Some(kind) = kind {
            if let Some(name) = self.word(index + 1).map(str::to_owned) {
                self.push(&name, kind, index + 1, index, &frame);
                if matches!(kind, Kind::Function | Kind::Method) {
                    self.pending.function = Some(self.extent(index));
                } else {
                    self.pending.ty = Some((kind, name));
                }
            }
            return;
        }
        let name = word.to_owned();
        let typed = self.kind(index + 1) == Some(&TokenKind::Colon);
        let starts = matches!(
            index.checked_sub(1).and_then(|i| self.kind(i)),
            Some(TokenKind::LBrace | TokenKind::Comma | TokenKind::Semi)
        );
        let binds = matches!(previous, Some("let" | "for"))
            || previous == Some("mut")
                && index.checked_sub(2).and_then(|i| self.word(i)) == Some("let");
        if binds && name != "mut" {
            let start = (0..index)
                .rev()
                .find(|&i| matches!(self.word(i), Some("let" | "for")))
                .unwrap_or(index);
            self.push(&name, Kind::Local, index, start, &frame);
        } else if typed && self.nesting == 1 && self.pending.function.is_some() {
            let mut inside = frame.clone();
            inside.function = self.pending.function;
            self.push(&name, Kind::Local, index, index, &inside);
        } else if self.nesting == 0 {
            match frame.ty {
                Some((Kind::Struct | Kind::Class, _))
                    if typed
                        && (starts
                            || matches!(previous, Some("pub" | "mut" | "let" | "protected"))) =>
                {
                    self.push(&name, Kind::Field, index, index, &frame);
                }
                Some((Kind::Enum, _)) if starts => {
                    self.push(&name, Kind::Variant, index, index, &frame);
                }
                _ => {}
            }
        }
    }

    /// From a `fn` to the `}` that ends its body.
    fn extent(&self, from: usize) -> (usize, usize) {
        let mut depth = 0_usize;
        for token in &self.tokens[from..] {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return (self.tokens[from].span.start, token.span.end);
                    }
                }
                TokenKind::Semi if depth == 0 => break,
                _ => {}
            }
        }
        (self.tokens[from].span.start, self.text.len())
    }

    fn push(&mut self, name: &str, kind: Kind, at: usize, from: usize, frame: &Frame) {
        // The declaration runs to its body, its value or the next member.
        let mut nesting = 0_usize;
        let mut end = self.tokens[at].span.end;
        for token in &self.tokens[at + 1..] {
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::Lt => nesting += 1,
                TokenKind::RParen | TokenKind::RBracket if nesting == 0 => break,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::Gt => {
                    nesting = nesting.saturating_sub(1);
                }
                TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semi | TokenKind::Eof => break,
                TokenKind::Comma
                    if nesting == 0
                        && !matches!(kind, Kind::Function | Kind::Method | Kind::Class) =>
                {
                    break;
                }
                TokenKind::Eq if kind == Kind::Local => break,
                _ => {}
            }
            end = token.span.end;
        }
        self.found.push(Decl {
            name: name.to_owned(),
            kind,
            name_span: self.tokens[at].span,
            signature: (self.tokens[from].span.start, end),
            container: frame.ty.as_ref().map(|(_, n)| n.clone()),
            scope: frame.function.unwrap_or((0, self.text.len())),
        });
    }
}

/// One edit that replaces the file, or none for one that does not parse.
fn formatting(text: &str) -> Value {
    let parses = lunitte_syntax::lex(text)
        .ok()
        .is_some_and(|t| lunitte_syntax::parse(&t).is_ok());
    let formatted = parses
        .then(|| lunitte_syntax::format(text).ok())
        .flatten()
        .filter(|f| f != text);
    let all = Span {
        start: 0,
        end: text.len(),
    };
    formatted.map_or_else(
        || json!([]),
        |new| json!([{"range": range(text, all), "newText": new}]),
    )
}

/// The protocol counts lines, and columns in UTF-16 units.
fn position(text: &str, offset: usize) -> Value {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let column = before.rsplit('\n').next().unwrap_or_default();
    json!({"line": line, "character": column.encode_utf16().count()})
}

fn range(text: &str, span: Span) -> Value {
    json!({"start": position(text, span.start), "end": position(text, span.end)})
}

fn offset(text: &str, at: &Value) -> usize {
    let number = |key: &str| usize::try_from(at[key].as_u64().unwrap_or(0)).unwrap_or(usize::MAX);
    let mut start = 0;
    for _ in 0..number("line") {
        match text[start..].find('\n') {
            Some(n) => start += n + 1,
            None => return text.len(),
        }
    }
    let mut units = 0;
    let line = text[start..].split('\n').next().unwrap_or_default();
    for (i, c) in line.char_indices() {
        if units >= number("character") {
            return start + i;
        }
        units += c.len_utf16();
    }
    start + line.len()
}

/// The file of a `file:` URI.
fn path(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while let Some(&byte) = encoded.get(at) {
        let escaped = (byte == b'%')
            .then(|| encoded.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        at += if escaped.is_some() { 3 } else { 1 };
        bytes.push(escaped.unwrap_or(byte));
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

fn uri(file: &Path) -> String {
    let mut out = String::from("file://");
    for byte in file.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            for digit in [byte >> 4, byte & 15] {
                out.extend(char::from_digit(u32::from(digit), 16));
            }
        }
    }
    out
}

fn parses(text: &str) -> bool {
    lunitte_syntax::lex(text).is_ok_and(|tokens| lunitte_syntax::parse(&tokens).is_ok())
}

#[cfg(test)]
mod tests;
