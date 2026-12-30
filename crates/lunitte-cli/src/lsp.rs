//! `lunitte lsp`: the Language Server Protocol on stdin and stdout.
//!
//! Diagnostics are those of `check`. Names are found in the tokens, so symbols,
//! definitions and completion still work in a file that does not parse.

use crate::{EXIT_ERROR, Source, analyse, link, lowers, module_file, project};
use lunitte_syntax::ast::{Block, Stmt};
use lunitte_syntax::{Item, Keyword, Program, Span, Token, TokenKind};
use lunitte_typecheck::{Facts, Member, PRELUDE, PROBE, Type};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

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
    shut_down: bool,
}

/// A program as it was checked, which stands while its files say the same.
struct Checked {
    sources: Vec<Source>,
    analysed: crate::Analysed,
    /// Each diagnostic and the file it is in.
    diagnostics: Vec<(PathBuf, Value)>,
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
                    Some(result) => json!({"id": id, "result": result}),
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

    fn request(&mut self, method: &str, params: &Value) -> Option<Value> {
        let file = params["textDocument"]["uri"].as_str().and_then(path);
        let at = || {
            let file = file.as_ref()?;
            let text = self.open.get(file)?;
            Some((file.as_path(), offset(text, &params["position"])))
        };
        Some(match method {
            "initialize" => json!({
                "serverInfo": {"name": "lunitte", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {
                    "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                    "documentFormattingProvider": true,
                    "documentSymbolProvider": true,
                    "definitionProvider": true,
                    "hoverProvider": true,
                    "completionProvider": {"triggerCharacters": [".", ":"]},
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
            _ => return None,
        })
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
        let text = self.open.get(file).cloned().unwrap_or_default();
        let path = file.to_string_lossy();
        let (sources, analysed) = analyse(&path, text, &|f| self.read(f));
        let diagnostics = diagnostics(file, &sources, &analysed);
        let checked = Rc::new(Checked {
            sources,
            analysed,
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
        let checked = self.check(file);
        let prelude = prelude();
        let sources: Vec<&Source> = checked.sources.iter().chain([&prelude]).collect();
        let found = self.narrow(file, at, lookup(&sources, at));
        let Some((source, decl)) = found.first() else {
            return Value::Null;
        };
        let mut said = source.text[decl.signature.0..decl.signature.1]
            .trim()
            .to_owned();
        // A `let` without a written type gets the one the checker found.
        if let (Kind::Local, Ok((program, facts))) = (decl.kind, &checked.analysed) {
            let module = if Path::new(&source.path) == file {
                String::new()
            } else {
                source.module.join("::")
            };
            if let Some(ty) = let_type(program, facts, &module, decl.signature.0) {
                said = format!("let {}: {ty}", decl.name);
            }
        }
        json!({"contents": {"kind": "markdown", "value": format!("```lunitte\n{said}\n```")}})
    }

    /// The members of the value before the `.` that the word at `at` follows.
    /// The file does not parse while it is being typed, so it is checked with
    /// a name in that place and what closes the statement.
    fn members(&self, file: &Path, at: usize) -> Option<BTreeMap<String, Member>> {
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

    /// Leaves, of the declarations of a name after a `.`, those of the type of
    /// the value before it.
    fn narrow<'a>(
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

    fn completion(&self, file: &Path, at: usize) -> Value {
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
            let warnings = warnings.map(|w| (2, w.module.clone(), w.span, w.message.clone()));
            let broken = lowers(program, facts).err().into_iter();
            let broken = broken.map(|p| (1, p.module, p.span, p.message));
            broken.chain(warnings).collect()
        }
        Err(problems) => problems
            .iter()
            .map(|p| (1, p.module.clone(), p.span, p.message.clone()))
            .collect(),
    };
    problems
        .into_iter()
        .map(|(severity, module, span, message)| {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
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

    /// The protocol's `CompletionItemKind`.
    fn completion(self) -> u8 {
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

struct Decl {
    name: String,
    kind: Kind,
    name_span: Span,
    /// The text that declares it, without its body.
    signature: (usize, usize),
    /// The type a member belongs to.
    container: Option<String>,
    /// Where a local is visible: its function.
    scope: (usize, usize),
}

/// An open brace: the type or function it is the body of.
#[derive(Default, Clone)]
struct Frame {
    ty: Option<(Kind, String)>,
    function: Option<(usize, usize)>,
}

/// Every declaration of `text`, from its tokens alone.
fn declarations(text: &str) -> Vec<Decl> {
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

struct Scan<'a> {
    text: &'a str,
    tokens: &'a [Token],
    frames: Vec<Frame>,
    /// What the next `{` is the body of.
    pending: Frame,
    /// Open parentheses and brackets.
    nesting: usize,
    found: Vec<Decl>,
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

/// The declarations that the name at `at` in the first source may refer to.
fn lookup<'a>(sources: &[&'a Source], at: usize) -> Vec<(&'a Source, Decl)> {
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

/// The type of the value of the `let` that starts at `start`.
fn let_type(program: &Program, facts: &Facts, module: &str, start: usize) -> Option<String> {
    fn find(block: &Block, start: usize) -> Option<&Stmt> {
        block
            .stmts
            .iter()
            .zip(&block.spans)
            .find_map(|(stmt, span)| {
                if span.start == start && matches!(stmt, Stmt::Let { .. }) {
                    Some(stmt)
                } else {
                    nested(stmt, start)
                }
            })
    }
    fn nested(stmt: &Stmt, start: usize) -> Option<&Stmt> {
        match stmt {
            Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Block(body) => {
                find(body, start)
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => find(then_branch, start)
                .or_else(|| else_branch.as_ref().and_then(|b| find(b, start))),
            Stmt::Match { arms, .. }
            | Stmt::Let {
                value: lunitte_syntax::ast::Expr::Match { arms, .. },
                ..
            }
            | Stmt::Return(Some(lunitte_syntax::ast::Expr::Match { arms, .. })) => {
                arms.iter().find_map(|a| nested(&a.body, start))
            }
            _ => None,
        }
    }
    let stmt = program
        .items
        .iter()
        .zip(&program.modules)
        .filter(|(_, m)| *m == module)
        .flat_map(|(item, _)| match item {
            Item::Fn(f) => std::slice::from_ref(f),
            Item::Class(c) => &c.methods,
            Item::Interface(i) => &i.methods,
            Item::Impl(i) => &i.methods,
            _ => &[],
        })
        .filter_map(|f| f.body.as_ref())
        .find_map(|body| find(body, start))?;
    let Stmt::Let { value, .. } = stmt else {
        return None;
    };
    Some(facts.ty(value))
        .filter(|ty| **ty != Type::Unknown)
        .map(ToString::to_string)
}

fn symbols(file: &Path, text: &str) -> Value {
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

/// Where each top-level declaration starts: a line with something in its first
/// column, its annotations included.
fn top_level(text: &str) -> Vec<usize> {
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
fn mended(text: &str, keep: Option<usize>) -> String {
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
fn cut_short(text: &str, start: usize, end: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::{Server, path, uri};
    use serde_json::{Value, json};
    use std::path::Path;

    /// What the server says to `messages`, in order.
    fn talk(messages: &[Value]) -> Vec<Value> {
        let mut input = Vec::new();
        for message in messages {
            super::send(&mut input, message.clone()).unwrap_or_else(|e| panic!("{e}"));
        }
        let mut output = Vec::new();
        Server::default()
            .serve(&mut input.as_slice(), &mut output)
            .unwrap_or_else(|e| panic!("{e}"));
        let mut said = output.as_slice();
        std::iter::from_fn(|| super::receive(&mut said).unwrap_or_else(|e| panic!("{e}"))).collect()
    }

    #[test]
    fn a_project_of_two_files() {
        let dir = std::env::temp_dir().join(format!("lunitte lsp {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(dir.join("shapes.lun"), "pub struct Box { pub side: u32 }\n")
            .unwrap_or_else(|e| panic!("{e}"));
        let main = uri(&dir.join("main.lun"));
        let text = "use shapes::Box;\nfn main() {\nlet é = Box { side: 1 };\n    emit é.side;\n}\n";
        let wrong = text.replace("side: 1", "side: \"x\"");
        let document = json!({"uri": main});
        let at = |line: u32, character: u32| json!({"textDocument": document, "position": {"line": line, "character": character}});
        let good = text.replace('é', "item");
        let said = talk(&[
            json!({"id": 1, "method": "initialize", "params": {}}),
            json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": main, "text": wrong.replace('é', "item")}}}),
            json!({"method": "textDocument/didChange", "params": {"textDocument": document, "contentChanges": [{"text": good}]}}),
            json!({"id": 2, "method": "textDocument/definition", "params": at(2, 12)}),
            json!({"id": 3, "method": "textDocument/hover", "params": at(3, 10)}),
            json!({"id": 4, "method": "textDocument/completion", "params": at(3, 14)}),
            json!({"id": 5, "method": "textDocument/formatting", "params": {"textDocument": document}}),
            json!({"id": 6, "method": "shutdown"}),
            json!({"method": "exit"}),
        ]);
        std::fs::remove_dir_all(&dir).ok();
        let answer = |id: u32| {
            said.iter()
                .find(|m| m["id"] == id)
                .map_or_else(|| panic!("no answer {id}: {said:?}"), |m| &m["result"])
        };
        let published: Vec<usize> = said
            .iter()
            .filter(|m| m["method"] == "textDocument/publishDiagnostics")
            .map(|m| m["params"]["diagnostics"].as_array().map_or(0, Vec::len))
            .collect();
        assert_eq!(published, [1, 0], "{said:?}");
        let target = answer(2)[0]["uri"].as_str().unwrap_or_default();
        assert!(target.ends_with("shapes.lun"), "{said:?}");
        let hover = answer(3)["contents"]["value"].as_str().unwrap_or_default();
        assert!(hover.contains("let item: shapes::Box"), "{hover}");
        let offered = answer(4).as_array().into_iter().flatten();
        assert!(
            offered.map(|i| &i["label"]).any(|l| l == "side"),
            "{said:?}"
        );
        assert!(
            answer(5)[0]["newText"]
                .as_str()
                .is_some_and(|t| t.contains("\n    let item"))
        );
    }

    #[test]
    fn a_check_stands_until_a_file_it_read_says_something_else() {
        let file = std::env::temp_dir().join("lunitte-lsp-kept.lun");
        let mut server = Server::default();
        let text = "fn main() {}\n".to_owned();
        server.open.insert(file.clone(), text);
        let first = server.check(&file);
        assert!(std::rc::Rc::ptr_eq(&first, &server.check(&file)));
        server
            .open
            .insert(file.clone(), "fn main() { emit x; }\n".to_owned());
        let second = server.check(&file);
        assert!(!std::rc::Rc::ptr_eq(&first, &second));
        assert_eq!(second.diagnostics.len(), 1);
    }

    #[test]
    fn after_a_dot_only_the_members_of_that_type_are_offered() {
        let file = std::env::temp_dir().join("lunitte-lsp-members.lun");
        let head = "fn broken( {\n}\nstruct A { wide: u8 }\nstruct B { tall: u8 }\nimpl A { fn grow(&self) {} fn new() {} }\nfn f(x: u8) {}\n";
        let offered = |line: &str| {
            let text = format!(
                "{head}fn main() {{\n    let a = A {{ wide: 1 }};\n    let l: []u8 = [1];\n    {line}\n}}\n"
            );
            let at = text.find('|').unwrap_or_default();
            let mut server = Server::default();
            server.open.insert(file.clone(), text.replace('|', ""));
            let found = server.completion(&file, at);
            let labels = found.as_array().into_iter().flatten();
            labels
                .filter_map(|i| i["label"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        for line in ["a.|", "a.wi|", "emit a.|", "f(a.|", "let y = a.|"] {
            assert_eq!(offered(line), ["grow", "wide"], "{line}");
        }
        assert_eq!(offered("l.|"), ["count", "encode", "len", "push"]);
        // Broken after the cursor, in this function or in another one.
        for line in [
            "a.|\n    let = ;",
            "a.|\n}\nfn half( {",
            "a.|\n}\nfn open() { if x {",
        ] {
            assert_eq!(offered(line), ["grow", "wide"], "{line}");
        }
    }

    #[test]
    fn what_does_not_parse_is_left_out() {
        let text = "fn a() {}\nfn b( {\n@test\nfn c() {}\n";
        let left = super::mended(text, None);
        assert_eq!(left, "fn a() {}\n       \n@test\nfn c() {}\n");
    }

    #[test]
    fn a_name_after_a_dot_leads_to_the_type_of_the_value() {
        let file = std::env::temp_dir().join("lunitte-lsp-narrow.lun");
        let text = "struct A { side: u8 }\nstruct B { side: u16 }\nfn main() {\n    let b = B { side: 1 };\n    emit b.side;\n}\n";
        let at = text.find("b.side").map_or(0, |n| n + 3);
        let mut server = Server::default();
        server.open.insert(file.clone(), text.to_owned());
        let found = server.definition(&file, at);
        assert_eq!(found.as_array().map(Vec::len), Some(1), "{found}");
        assert_eq!(found[0]["range"]["start"]["line"], 1, "{found}");
    }

    #[test]
    fn uris_keep_odd_names() {
        let file = Path::new("/a b/ñ#.lun");
        assert_eq!(uri(file), "file:///a%20b/%c3%b1%23.lun");
        assert_eq!(path(&uri(file)).as_deref(), Some(file));
    }
}
