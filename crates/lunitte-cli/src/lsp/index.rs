//! What every name of a set of files stands for. The names and their scopes are
//! those the parser met; the type of the value before a `.` is the checker's.

use lunitte_syntax::{Declared, Frame, Item, Mark, Program, Role, Span, TokenKind};
use lunitte_typecheck::Facts;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Names the language has without anyone declaring them.
const BUILTIN: [&str; 4] = ["Some", "None", "Ok", "Err"];

/// A file as the index reads it.
pub(super) struct File {
    /// Empty for the prelude.
    pub(super) path: PathBuf,
    /// The module it is, seen from the root of its project.
    pub(super) module: Vec<String>,
    pub(super) text: String,
    /// Whether its names may be changed: not the prelude, not a dependency.
    pub(super) own: bool,
}

/// One checked program: what the checker said, and the file of each module.
pub(super) struct Checked<'a> {
    pub(super) facts: &'a Facts,
    /// The label diagnostics give a module, and its file.
    pub(super) modules: BTreeMap<String, usize>,
}

/// One name written somewhere.
#[derive(Debug)]
pub(super) struct Name {
    pub(super) file: usize,
    pub(super) span: Span,
    /// The declaration it stands for, as an index into [`Index::names`]: its
    /// own for a declaration.
    target: Option<usize>,
    pub(super) declares: bool,
    /// Declared in a `format`: the name is also in what `inspect` gives.
    of_format: bool,
}

#[derive(Default)]
pub(super) struct Index {
    pub(super) names: Vec<Name>,
    /// Members that are one for renaming: overrides and implementations.
    families: Vec<usize>,
    /// What an `as` alias stands for.
    aliases: BTreeMap<usize, usize>,
}

/// What a file sees at its top level.
#[derive(Default)]
struct Scope {
    names: BTreeMap<String, usize>,
    /// Modules imported whole.
    modules: BTreeMap<String, usize>,
}

/// Members by the file and start of their name, and those in quotes, with where
/// each ends.
type Typed = BTreeMap<(usize, usize), usize>;
type Quoted = BTreeMap<(usize, usize), (usize, usize)>;

struct Parsed {
    marks: Vec<Mark>,
    program: Option<Program>,
}

struct Builder<'a> {
    files: &'a [File],
    parsed: Vec<Parsed>,
    scopes: Vec<Scope>,
    index: Index,
    /// The index of the name a mark declares, by file and start.
    at: BTreeMap<(usize, usize), usize>,
    /// Members of each type, by the index of its declaration.
    members: BTreeMap<(usize, String), usize>,
    /// The types each type takes members from or gives them to.
    above: BTreeMap<usize, Vec<usize>>,
}

impl Index {
    /// The last of `files` is the prelude.
    pub(super) fn new(files: &[File], checked: &[Checked]) -> Self {
        let parsed: Vec<Parsed> = files
            .iter()
            .map(|file| {
                let tokens = lunitte_syntax::lex(&file.text).unwrap_or_default();
                Parsed {
                    marks: lunitte_syntax::outline(&tokens).unwrap_or_default(),
                    program: lunitte_syntax::parse(&tokens).ok(),
                }
            })
            .collect();
        let mut builder = Builder {
            files,
            scopes: files.iter().map(|_| Scope::default()).collect(),
            parsed,
            index: Index::default(),
            at: BTreeMap::new(),
            members: BTreeMap::new(),
            above: BTreeMap::new(),
        };
        builder.top_level();
        builder.imports();
        builder.declare_members();
        builder.relate();
        builder.join_families();
        let (typed, quoted) = builder.typed_members(checked);
        for file in 0..files.len() {
            builder.resolve(file, &typed);
        }
        for ((file, start), (end, member)) in quoted {
            builder.refer(file, Span { start, end }, Some(member));
        }
        builder.index
    }

    /// The name written at `offset` of `file`: the first, when two are.
    pub(super) fn at(&self, file: usize, offset: usize) -> Option<usize> {
        self.names.iter().position(|n| {
            n.file == file && n.span.start <= offset && offset <= n.span.end && n.target.is_some()
        })
    }

    /// The declaration `name` stands for, one per family.
    pub(super) fn declaration(&self, name: usize) -> Option<usize> {
        self.names[name].target.map(|t| self.families[t])
    }

    /// The declaration to show for `name`: through an alias to what it names.
    pub(super) fn definition(&self, name: usize) -> Option<usize> {
        let mut target = self.names[name].target?;
        while let Some(&next) = self.aliases.get(&target) {
            target = next;
        }
        Some(target)
    }

    /// Every name that stands for what `declaration` does, aliases included.
    pub(super) fn references(&self, declaration: usize) -> impl Iterator<Item = &Name> {
        let through = move |mut t: usize| loop {
            if self.families[t] == declaration {
                return true;
            }
            let Some(&next) = self.aliases.get(&t) else {
                return false;
            };
            t = next;
        };
        self.names
            .iter()
            .filter(move |n| n.target.is_some_and(through))
    }

    /// The names that renaming `declaration` rewrites: an alias keeps its own.
    pub(super) fn renamed(&self, declaration: usize) -> impl Iterator<Item = &Name> {
        self.names
            .iter()
            .filter(move |n| n.target.is_some_and(|t| self.families[t] == declaration))
    }

    /// Why `declaration` cannot be renamed, if it cannot.
    pub(super) fn fixed(&self, files: &[File], declaration: usize) -> Option<&'static str> {
        let family = || {
            self.names
                .iter()
                .enumerate()
                .filter(move |(i, n)| n.declares && self.families[*i] == declaration)
        };
        if family().any(|(_, n)| files[n.file].path.as_os_str().is_empty()) {
            Some("it is part of the language")
        } else if family().any(|(_, n)| !files[n.file].own) {
            Some("it is declared in a dependency")
        } else if family().any(|(_, n)| n.of_format) {
            Some("a name in a `format` is part of what `inspect` shows")
        } else {
            None
        }
    }

    /// Whether every name still stands for the same as in `before`.
    pub(super) fn means_the_same(&self, before: &Self) -> bool {
        self.names.len() == before.names.len()
            && (0..self.names.len()).all(|i| self.declaration(i) == before.declaration(i))
    }
}

impl Builder<'_> {
    fn text(&self, file: usize, span: Span) -> &str {
        &self.files[file].text[span.start..span.end]
    }

    /// Adds a declaration of its own and says which it is.
    fn declaring(&mut self, file: usize, span: Span, of_format: bool) -> usize {
        let index = self.index.names.len();
        self.index.names.push(Name {
            file,
            span,
            target: Some(index),
            declares: true,
            of_format,
        });
        self.index.families.push(index);
        index
    }

    fn refer(&mut self, file: usize, span: Span, target: Option<usize>) {
        let index = self.index.names.len();
        self.index.names.push(Name {
            file,
            span,
            target,
            declares: false,
            of_format: false,
        });
        self.index.families.push(index);
    }

    /// What each file declares at its top level.
    fn top_level(&mut self) {
        for file in 0..self.files.len() {
            let marks = std::mem::take(&mut self.parsed[file].marks);
            let mut depth = 0_usize;
            for mark in &marks {
                match mark {
                    Mark::Open(_) => depth += 1,
                    Mark::Close => depth = depth.saturating_sub(1),
                    Mark::Name(span, Role::Declaration(_)) if depth == 0 => {
                        let index = self.declaring(file, *span, false);
                        let name = self.text(file, *span).to_owned();
                        self.scopes[file].names.insert(name, index);
                        self.at.insert((file, span.start), index);
                    }
                    Mark::Name(..) => {}
                }
            }
            self.parsed[file].marks = marks;
        }
    }

    /// The file of the module `path`, as written in `from`: in its package, or
    /// else from the root.
    fn module(&self, from: usize, path: &[String]) -> Option<usize> {
        let here = &self.files[from].module;
        (0..here.len()).rev().chain([0]).find_map(|keep| {
            let wanted: Vec<&String> = here[..keep].iter().chain(path).collect();
            self.files
                .iter()
                .position(|f| f.module.iter().collect::<Vec<_>>() == wanted)
        })
    }

    /// What `use` brings into each file.
    fn imports(&mut self) {
        for file in 0..self.files.len() {
            let Some(program) = &self.parsed[file].program else {
                continue;
            };
            let uses: Vec<(Vec<String>, Option<String>)> = program
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Use(path, alias) => Some((path.clone(), alias.clone())),
                    _ => None,
                })
                .collect();
            for (path, alias) in uses {
                let Some((last, parent)) = path.split_last() else {
                    continue;
                };
                let item = self
                    .module(file, parent)
                    .filter(|_| !parent.is_empty())
                    .and_then(|of| self.scopes[of].names.get(last).copied());
                let name = alias.clone().unwrap_or_else(|| last.clone());
                if let Some(item) = item {
                    // An alias is declared where it is written, in `resolve`.
                    if alias.is_none() {
                        self.scopes[file].names.insert(name, item);
                    }
                } else if let Some(of) = self.module(file, &path) {
                    self.scopes[file].modules.insert(name, of);
                }
            }
        }
        // Aliases of items, now that what they stand for is known.
        for file in 0..self.files.len() {
            let marks = std::mem::take(&mut self.parsed[file].marks);
            for mark in &marks {
                if let Mark::Name(span, Role::Alias(path)) = mark
                    && let Some(of) = self.imported(file, path)
                {
                    let index = self.declaring(file, *span, false);
                    self.index.aliases.insert(index, of);
                    let name = self.text(file, *span).to_owned();
                    self.scopes[file].names.insert(name, index);
                    self.at.insert((file, span.start), index);
                }
            }
            self.parsed[file].marks = marks;
        }
    }

    /// The declaration `use path;` names in `file`, when it names one.
    fn imported(&self, file: usize, path: &[String]) -> Option<usize> {
        let (last, parent) = path.split_last()?;
        if parent.is_empty() {
            return None;
        }
        let of = self.module(file, parent)?;
        self.scopes[of].names.get(last).copied()
    }

    /// The declaration a name means at the top level of `file`.
    fn global(&self, file: usize, name: &str) -> Option<usize> {
        let prelude = self.files.len() - 1;
        self.scopes[file]
            .names
            .get(name)
            .or_else(|| self.scopes[prelude].names.get(name))
            .copied()
    }

    /// The type a path as written names in `file`.
    fn named(&self, file: usize, path: &str) -> Option<usize> {
        let found = match path.rsplit_once("::") {
            Some((module, name)) => {
                let of = self.scopes[file].modules.get(module)?;
                self.scopes[*of].names.get(name).copied()
            }
            None => self.global(file, path),
        }?;
        Some(self.aliased(found))
    }

    fn aliased(&self, mut declaration: usize) -> usize {
        while let Some(&next) = self.index.aliases.get(&declaration) {
            declaration = next;
        }
        declaration
    }

    /// Fields, methods and variants, and the parameters of a function, which a
    /// reflection names like members.
    fn declare_members(&mut self) {
        for file in 0..self.files.len() {
            let marks = std::mem::take(&mut self.parsed[file].marks);
            // The declaration whose members each open scope holds.
            let mut owners: Vec<Option<usize>> = Vec::new();
            // The function last declared at the top level.
            let mut function = None;
            for mark in &marks {
                match mark {
                    Mark::Open(Frame::Type(name)) => owners.push(self.named(file, name)),
                    Mark::Open(Frame::Function) if owners.is_empty() => owners.push(function),
                    Mark::Open(_) => owners.push(None),
                    Mark::Close => {
                        owners.pop();
                    }
                    Mark::Name(span, role) => {
                        if owners.is_empty()
                            && matches!(role, Role::Declaration(Declared::Function))
                        {
                            function = self.at.get(&(file, span.start)).copied();
                        }
                        let member = matches!(
                            role,
                            Role::Bind
                                | Role::Declaration(
                                    Declared::Field | Declared::Variant | Declared::Function
                                )
                        );
                        if let Some(Some(owner)) = owners.last().copied()
                            && member
                        {
                            let index = self.declaring(file, *span, false);
                            let name = self.text(file, *span).to_owned();
                            self.members.insert((owner, name), index);
                            self.at.insert((file, span.start), index);
                        }
                    }
                }
            }
            self.parsed[file].marks = marks;
        }
    }

    /// Which types each type extends or implements.
    fn relate(&mut self) {
        use lunitte_syntax::ast::TypeExpr;
        let path = |ty: &TypeExpr| match ty {
            TypeExpr::Path(path) | TypeExpr::Generic { path, .. } => Some(path.join("::")),
            _ => None,
        };
        for file in 0..self.files.len() {
            let Some(program) = &self.parsed[file].program else {
                continue;
            };
            let mut relations = Vec::new();
            for item in &program.items {
                let (below, above): (String, Vec<&TypeExpr>) = match item {
                    Item::Class(c) => (
                        c.name.clone(),
                        c.extends.iter().chain(&c.implements).collect(),
                    ),
                    Item::Interface(i) => (i.name.clone(), i.extends.iter().collect()),
                    Item::Impl(i) => match path(&i.target) {
                        Some(target) => (target, i.interface.iter().collect()),
                        None => continue,
                    },
                    _ => continue,
                };
                for above in above.into_iter().filter_map(path) {
                    relations.push((below.clone(), above));
                }
            }
            for (below, above) in relations {
                if let (Some(below), Some(above)) =
                    (self.named(file, &below), self.named(file, &above))
                {
                    self.above.entry(below).or_default().push(above);
                }
            }
        }
    }

    /// `ty` and everything above it.
    fn lineage(&self, ty: usize) -> Vec<usize> {
        let mut all = vec![ty];
        let mut next = 0;
        while let Some(&one) = all.get(next) {
            for &above in self.above.get(&one).into_iter().flatten() {
                if !all.contains(&above) {
                    all.push(above);
                }
            }
            next += 1;
        }
        all
    }

    fn member(&self, ty: usize, name: &str) -> Option<usize> {
        self.lineage(ty)
            .into_iter()
            .find_map(|t| self.members.get(&(t, name.to_owned())).copied())
    }

    /// A method and what overrides or implements it are renamed together.
    fn join_families(&mut self) {
        let root = |families: &[usize], mut at: usize| {
            while families[at] != at {
                at = families[at];
            }
            at
        };
        let declared: Vec<((usize, String), usize)> =
            self.members.iter().map(|(k, v)| (k.clone(), *v)).collect();
        for ((ty, name), index) in &declared {
            for above in self.lineage(*ty).into_iter().skip(1) {
                if let Some(&other) = self.members.get(&(above, name.clone())) {
                    let a = root(&self.index.families, *index);
                    let b = root(&self.index.families, other);
                    self.index.families[a.max(b)] = a.min(b);
                }
            }
        }
        for at in 0..self.index.families.len() {
            self.index.families[at] = root(&self.index.families, at);
        }
    }

    /// The declaration of each member that only the checker can tell, after a
    /// `.` or in a pattern, by file and start.
    fn typed_members(&self, checked: &[Checked]) -> (Typed, Quoted) {
        let mut quoted = Quoted::new();
        let mut found: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for program in checked {
            for used in &program.facts.uses {
                let Some(&file) = program.modules.get(&used.module) else {
                    continue;
                };
                let (module, ty) = used.owner.rsplit_once("::").unwrap_or(("", &used.owner));
                // A type of the root has no module in front, like the prelude's.
                let home = program.modules.get(module).copied();
                let prelude = self.files.len() - 1;
                let Some(owner) = home
                    .and_then(|h| self.scopes[h].names.get(ty))
                    .or_else(|| self.scopes[prelude].names.get(ty))
                    .copied()
                else {
                    continue;
                };
                let Some(member) = self.member(owner, &used.name) else {
                    continue;
                };
                let text = self.text(file, used.span);
                // Named in quotes: what is between them.
                if text.starts_with('"') {
                    if text.len() == used.name.len() + 2 {
                        let start = used.span.start + 1;
                        quoted.insert((file, start), (used.span.end - 1, member));
                    }
                    continue;
                }
                let written = self.parsed[file].marks.iter().find_map(|mark| match mark {
                    Mark::Name(span, Role::Member | Role::Pattern)
                        if used.span.start <= span.start
                            && span.end <= used.span.end
                            && self.text(file, *span) == used.name =>
                    {
                        Some(span.start)
                    }
                    _ => None,
                });
                if let Some(start) = written {
                    found.insert((file, start), member);
                }
            }
        }
        (found, quoted)
    }

    /// Every name of `file` that is not a declaration already added.
    fn resolve(&mut self, file: usize, typed: &BTreeMap<(usize, usize), usize>) {
        let marks = std::mem::take(&mut self.parsed[file].marks);
        let tokens = lunitte_syntax::lex(&self.files[file].text).unwrap_or_default();
        let followed_by = |span: Span, kind: &TokenKind| {
            let next = tokens.iter().find(|t| t.span.start >= span.end);
            next.is_some_and(|t| t.kind == *kind)
        };
        // The locals of each open scope, and whether it is a `format`.
        let mut frames: Vec<(BTreeMap<String, usize>, bool)> = Vec::new();
        // The name before a `::`: a module, or the declaration it stands for.
        let mut before: (Option<usize>, Option<usize>) = (None, None);
        for mark in &marks {
            let (span, role) = match mark {
                Mark::Open(frame) => {
                    let format = *frame == Frame::Format || frames.last().is_some_and(|f| f.1);
                    frames.push((BTreeMap::new(), format));
                    continue;
                }
                Mark::Close => {
                    frames.pop();
                    continue;
                }
                Mark::Name(span, role) => (*span, role),
            };
            let name = self.text(file, span).to_owned();
            let local = |frames: &[(BTreeMap<String, usize>, bool)]| {
                frames.iter().rev().find_map(|f| f.0.get(&name).copied())
            };
            let mut module = None;
            let target = match role {
                // Added with the top level, the members or the imports.
                Role::Declaration(_) | Role::Alias(_) => continue,
                Role::Bind => {
                    let format = frames.last().is_some_and(|f| f.1);
                    // A parameter was declared with the members.
                    let index = match self.at.get(&(file, span.start)) {
                        Some(&index) => index,
                        None => self.declaring(file, span, format),
                    };
                    if let Some(frame) = frames.last_mut() {
                        frame.0.insert(name.clone(), index);
                    }
                    continue;
                }
                Role::Use => {
                    module = self.scopes[file].modules.get(&name).copied();
                    // In a `format`, its own blocks come before any declaration.
                    let block = frames.last().is_some_and(|f| f.1)
                        && ["layout", "meta", "sig"].contains(&name.as_str());
                    local(&frames).or_else(|| self.global(file, &name).filter(|_| !block))
                }
                Role::Pattern => {
                    module = self.scopes[file].modules.get(&name).copied();
                    let found = typed
                        .get(&(file, span.start))
                        .copied()
                        .or_else(|| self.global(file, &name));
                    if found.is_none()
                        && module.is_none()
                        && !BUILTIN.contains(&name.as_str())
                        && !followed_by(span, &TokenKind::ColonColon)
                    {
                        let index = self.declaring(file, span, false);
                        if let Some(frame) = frames.last_mut() {
                            frame.0.insert(name.clone(), index);
                        }
                        continue;
                    }
                    found
                }
                Role::Segment => match before {
                    (Some(of), _) => self.scopes[of].names.get(&name).copied(),
                    (None, Some(ty)) => self.member(self.aliased(ty), &name),
                    (None, None) => None,
                },
                Role::Member => typed.get(&(file, span.start)).copied(),
                Role::Initialize(owner) => {
                    let field = self
                        .named(file, owner)
                        .and_then(|ty| self.member(ty, &name));
                    self.refer(file, span, field);
                    // `{ x }` is the field `x` and the local `x` at once.
                    if !followed_by(span, &TokenKind::Colon) {
                        let value = local(&frames).or_else(|| self.global(file, &name));
                        if let Some(value) = value {
                            self.refer(file, span, Some(value));
                        }
                    }
                    continue;
                }
                Role::Import(path) => self.imported(file, path),
            };
            before = (module, target);
            self.refer(file, span, target);
        }
        self.parsed[file].marks = marks;
    }
}
