//! Loads the modules `use` names, gives each its own namespace, checks what may
//! be imported, and merges `format Child extends Base`.

use crate::ast::{FnDecl, FormatDecl, Item, Program, TypeExpr, Visibility};
use crate::parser::ParseSyntaxError;
use crate::resolve::{Names, Resolver, declared_name};
use crate::token::Span;
use crate::{lex, parse};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
/// Why the files of a program could not be joined.
pub struct LinkError {
    /// The diagnostic code.
    pub code: &'static str,
    /// The module the error is in, empty for the root file.
    pub module: String,
    /// Where it is written, in bytes of the source.
    pub span: Option<Span>,
    /// What went wrong, for a person to read.
    pub message: String,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.module.as_str() {
            "" => write!(f, "{}", self.message),
            module => write!(f, "in module `{module}`: {}", self.message),
        }
    }
}

impl std::error::Error for LinkError {}

/// Turns a module path into its source.
pub type Reader<'a> = dyn FnMut(&[String]) -> Result<Option<String>, String> + 'a;

struct Import {
    /// Position of the importing module.
    from: usize,
    span: Span,
    /// Position of the imported module.
    of: usize,
    /// The name it gets here: of the module itself, or of `name` in it.
    alias: String,
    /// `None` imports the module whole.
    name: Option<String>,
}

struct Module {
    label: String,
    program: Program,
}

/// Loads every module named by `use`, other than `std`, and returns one program.
///
/// `use a::b::Name;` reads module `["a", "b"]`; `use a::b;` reads module
/// `["a", "b"]` whole when `a` declares no such file. `read` turns a module into
/// source, `None` when there is no such file. `root_name` is the module path of
/// the root file, so that others can import from it.
///
/// # Errors
///
/// A module that cannot be read or parsed, a name it does not declare or does
/// not export, or a name used without importing it.
pub fn link(
    root: Program,
    root_name: &[String],
    read: &mut Reader<'_>,
) -> Result<Program, LinkError> {
    link_packages(root, root_name, read, &|_, path| Ok(path.to_vec()))
}

/// The program-wide path of a `use`, given the module it is written in (empty
/// for the root file) and the path as written.
pub type Qualifier<'a> = dyn Fn(&[String], &[String]) -> Result<Vec<String>, String> + 'a;

/// [`link`] for a program of several packages, whose `use` paths are relative to
/// the package they are written in.
///
/// # Errors
///
/// As [`link`], and what `qualify` rejects.
pub fn link_packages(
    root: Program,
    root_name: &[String],
    read: &mut Reader<'_>,
    qualify: &Qualifier<'_>,
) -> Result<Program, LinkError> {
    let mut loaded = BTreeMap::from([(root_name.to_vec(), 0)]);
    let mut modules = vec![Module {
        label: String::new(),
        program: root,
    }];
    let mut imports = Vec::new();
    let mut pending: VecDeque<usize> = VecDeque::from([0]);
    while let Some(from) = pending.pop_front() {
        for (path, alias, span) in uses(&modules[from].program) {
            let fail = |module: &str, span: Option<Span>, message: String| LinkError {
                code: "E0202",
                module: module.to_owned(),
                span,
                message,
            };
            let here = modules[from].label.clone();
            let written = path.join("::");
            let segments: Vec<String> = here
                .split("::")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let path = qualify(&segments, &path).map_err(|e| fail(&here, Some(span), e))?;
            let (last, parent) = path.split_last().unwrap_or((&path[0], &[]));
            let mut found = None;
            for (candidate, name) in [(parent, Some(last.clone())), (&path[..], None)] {
                // `use x;` names a module and nothing inside one.
                if candidate.is_empty() {
                    continue;
                }
                if let Some(&of) = loaded.get(candidate) {
                    found = Some((of, name));
                    break;
                }
                let label = candidate.join("::");
                let source = read(candidate).map_err(|e| fail(&here, Some(span), e))?;
                let Some(source) = source else { continue };
                let tokens = lex(&source).map_err(|e| LinkError {
                    code: e.code,
                    ..fail(&label, Some(e.span), e.message.clone())
                })?;
                let program = parse(&tokens).map_err(|e| LinkError {
                    code: e.code,
                    ..fail(&label, Some(e.span), e.message.clone())
                })?;
                let of = modules.len();
                modules.push(Module { label, program });
                loaded.insert(candidate.to_vec(), of);
                pending.push_back(of);
                found = Some((of, name));
                break;
            }
            let Some((of, name)) = found else {
                let message = format!("there is no module for `use {written}`");
                return Err(fail(&here, Some(span), message));
            };
            let alias = alias.unwrap_or_else(|| name.clone().unwrap_or_else(|| last.clone()));
            imports.push(Import {
                from,
                span,
                of,
                alias,
                name,
            });
        }
    }
    resolve_names(&mut modules, &imports)?;

    let mut out = Program {
        items: Vec::new(),
        spans: Vec::new(),
        modules: Vec::new(),
        exported: Vec::new(),
    };
    for module in modules {
        let program = module.program;
        for ((item, span), exported) in program
            .items
            .into_iter()
            .zip(program.spans)
            .zip(program.exported)
        {
            if !is_import(&item) {
                out.items.push(item);
                out.spans.push(span);
                out.modules.push(module.label.clone());
                out.exported.push(exported);
            }
        }
    }
    flatten(&mut out.items).map_err(|e| LinkError {
        code: "E0203",
        module: String::new(),
        span: None,
        message: e.message,
    })?;
    Ok(out)
}

/// Renames every module's declarations and references, after checking imports.
fn resolve_names(modules: &mut [Module], imports: &[Import]) -> Result<(), LinkError> {
    let mut own: Vec<Names> = Vec::new();
    let mut declared = BTreeMap::new();
    for module in modules.iter_mut() {
        let mut names = Names::new();
        let program = &mut module.program;
        for (item, exported) in program.items.iter_mut().zip(&program.exported) {
            let Some(name) = declared_name(item) else {
                continue;
            };
            let full = match module.label.as_str() {
                "" => name.clone(),
                label => format!("{label}::{name}"),
            };
            declared.insert(name.clone(), module.label.clone());
            names.insert(name.clone(), (full, *exported));
        }
        own.push(names);
    }

    for (at, module) in modules.iter_mut().enumerate() {
        let mut scope: BTreeMap<String, String> = own[at]
            .iter()
            .map(|(n, (full, _))| (n.clone(), full.clone()))
            .collect();
        let mut namespaces: BTreeMap<String, &Names> = BTreeMap::new();
        for import in imports.iter().filter(|i| i.from == at) {
            let alias = &import.alias;
            let fail = |message: String| LinkError {
                code: "E0204",
                module: module.label.clone(),
                span: Some(import.span),
                message,
            };
            let taken = format!("`{alias}` already means something else here");
            let Some(name) = &import.name else {
                if namespaces
                    .insert(alias.clone(), &own[import.of])
                    .is_some_and(|old| !std::ptr::eq(old, &raw const own[import.of]))
                {
                    return Err(fail(taken));
                }
                continue;
            };
            let Some((full, exported)) = own[import.of].get(name) else {
                return Err(fail(format!("the module does not declare `{name}`")));
            };
            if !exported && import.of != at {
                return Err(fail(format!("`{name}` is private: declare it `pub`")));
            }
            if scope
                .insert(alias.clone(), full.clone())
                .is_some_and(|old| old != *full)
            {
                return Err(fail(taken));
            }
        }
        let program = &mut module.program;
        for (item, span) in program.items.iter_mut().zip(&program.spans) {
            let mut resolver = Resolver::new(&scope, &declared, &namespaces);
            resolver.item(item);
            let fail = |message: String| LinkError {
                code: "E0205",
                module: module.label.clone(),
                span: Some(*span),
                message,
            };
            if let Some(message) = resolver.unknown.first() {
                return Err(fail(message.clone()));
            }
            if let Some(name) = resolver.missing.first() {
                let from = match declared[name].as_str() {
                    "" => "the root file".to_owned(),
                    label => format!("`{label}`"),
                };
                return Err(fail(format!(
                    "`{name}` is declared in {from} and not imported here"
                )));
            }
        }
    }
    check_exports(modules, &own, imports)
}

/// What a `pub` declaration shows must be `pub` too, or nobody outside could
/// name what they are handed.
fn check_exports(modules: &[Module], own: &[Names], imports: &[Import]) -> Result<(), LinkError> {
    let private: BTreeSet<&str> = own
        .iter()
        .flat_map(BTreeMap::values)
        .filter(|(_, exported)| !exported)
        .map(|(full, _)| full.as_str())
        .collect();
    let public: BTreeSet<&str> = own
        .iter()
        .flat_map(BTreeMap::values)
        .filter(|(_, exported)| *exported)
        .map(|(full, _)| full.as_str())
        .collect();
    for (at, module) in modules.iter().enumerate() {
        // Nothing outside sees a root file that nobody imports.
        if at == 0 && !imports.iter().any(|i| i.of == 0) {
            continue;
        }
        let program = &module.program;
        for ((item, span), exported) in program
            .items
            .iter()
            .zip(&program.spans)
            .zip(&program.exported)
        {
            let mut shown = Vec::new();
            signature(item, *exported, &public, &mut shown);
            if let Some(name) = shown.iter().find(|n| private.contains(n.as_str())) {
                return Err(LinkError {
                    code: "E0206",
                    module: module.label.clone(),
                    span: Some(*span),
                    message: format!("`{name}` is private and part of a `pub` signature"),
                });
            }
        }
    }
    Ok(())
}

/// The types an item shows to other modules.
fn signature(item: &Item, exported: bool, public: &BTreeSet<&str>, out: &mut Vec<String>) {
    let visible = |v: Visibility| v != Visibility::Default;
    let function = |f: &FnDecl, out: &mut Vec<String>| {
        for ty in f
            .params
            .iter()
            .map(|p| &p.ty)
            .chain([&f.ret])
            .chain(&f.errors)
        {
            type_names(ty, out);
        }
    };
    match item {
        Item::Fn(d) if exported => function(d, out),
        Item::Struct(d) if exported => {
            for field in d.fields.iter().filter(|f| visible(f.visibility)) {
                type_names(&field.ty, out);
            }
        }
        Item::Class(d) if exported => {
            for ty in d.extends.iter().chain(&d.implements) {
                type_names(ty, out);
            }
            for field in d.fields.iter().filter(|f| visible(f.visibility)) {
                type_names(&field.ty, out);
            }
            for method in d.methods.iter().filter(|m| visible(m.visibility)) {
                function(method, out);
            }
        }
        Item::Enum(d) if exported => {
            for ty in d.variants.iter().flat_map(|v| &v.1) {
                type_names(ty, out);
            }
        }
        Item::Interface(d) if exported => {
            for ty in &d.extends {
                type_names(ty, out);
            }
            for method in &d.methods {
                function(method, out);
            }
        }
        Item::Impl(d) => {
            let mut target = Vec::new();
            type_names(&d.target, &mut target);
            if target.first().is_some_and(|t| public.contains(t.as_str())) {
                for method in d.methods.iter().filter(|m| visible(m.visibility)) {
                    function(method, out);
                }
            }
        }
        _ => {}
    }
}

fn type_names(ty: &TypeExpr, out: &mut Vec<String>) {
    match ty {
        TypeExpr::Path(path) => out.extend(path.first().cloned()),
        TypeExpr::Generic { path, args } => {
            out.extend(path.first().cloned());
            for a in args {
                type_names(a, out);
            }
        }
        TypeExpr::Ref { inner, .. } | TypeExpr::Slice(inner) | TypeExpr::Optional(inner) => {
            type_names(inner, out);
        }
        TypeExpr::Array { elem, .. } => type_names(elem, out),
        TypeExpr::Tuple(items) => items.iter().for_each(|t| type_names(t, out)),
        TypeExpr::Void => {}
    }
}

fn is_import(item: &Item) -> bool {
    matches!(item, Item::Use(path, _) if path[0] != "std")
}

fn uses(program: &Program) -> Vec<(Vec<String>, Option<String>, Span)> {
    program
        .items
        .iter()
        .zip(&program.spans)
        .filter(|(i, _)| is_import(i))
        .filter_map(|(i, span)| match i {
            Item::Use(path, alias) => Some((path.clone(), alias.clone(), *span)),
            _ => None,
        })
        .collect()
}

/// The child adds restrictions and `meta`, and replaces only `open` fields.
/// A base that lives in another file is left for `link` to merge.
pub(crate) fn flatten(items: &mut [Item]) -> Result<(), ParseSyntaxError> {
    let has_imports = items.iter().any(is_import);
    let formats: BTreeMap<String, FormatDecl> = items
        .iter()
        .filter_map(|i| match i {
            Item::Format(f) => Some((f.name.clone(), f.clone())),
            _ => None,
        })
        .collect();
    for item in items {
        if let Item::Format(format) = item {
            match resolve(format, &formats, &mut Vec::new()) {
                Ok(merged) => *format = merged,
                Err(err) if !has_imports => return Err(err),
                Err(_) => {}
            }
        }
    }
    Ok(())
}

fn resolve(
    format: &FormatDecl,
    formats: &BTreeMap<String, FormatDecl>,
    seen: &mut Vec<String>,
) -> Result<FormatDecl, ParseSyntaxError> {
    let error = |message: String| ParseSyntaxError {
        code: "E0201",
        message,
        span: format.span,
    };
    let Some(base) = &format.extends else {
        return Ok(format.clone());
    };
    if seen.contains(&format.name) {
        return Err(error(format!("`{}` extends itself", format.name)));
    }
    seen.push(format.name.clone());
    let base = formats
        .get(base)
        .ok_or_else(|| error(format!("unknown base format `{base}`")))?;
    let mut merged = resolve(base, formats, seen)?;

    merged.name.clone_from(&format.name);
    merged.annotations.clone_from(&format.annotations);
    merged.extends = None;
    merged.span = format.span;
    merged.mime = format.mime.clone().or(merged.mime);
    if !format.ext.is_empty() {
        merged.ext.clone_from(&format.ext);
    }
    merged.sig = format.sig.clone().or(merged.sig);
    if let Some(own) = &format.layout {
        let fields = merged.layout.as_mut().map(|l| &mut l.fields);
        let fields = fields.ok_or_else(|| error("the base has no layout".to_owned()))?;
        for field in &own.fields {
            let slot = fields
                .iter_mut()
                .find(|f| f.name == field.name && f.open)
                .ok_or_else(|| {
                    error(format!(
                        "`{}` is not an `open` field of the base",
                        field.name
                    ))
                })?;
            *slot = field.clone();
            slot.open = true;
        }
    }
    for (key, value) in &format.meta {
        merged.meta.retain(|(k, _)| k != key);
        merged.meta.push((key.clone(), value.clone()));
    }
    merged.require.extend(format.require.iter().cloned());
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(root: &str, files: &[(&str, &str)]) -> Result<Program, String> {
        let tokens = lex(root).map_err(|e| e.to_string())?;
        let program = parse(&tokens).map_err(|e| e.to_string())?;
        link(program, &["main".to_owned()], &mut |module| {
            let name = module.join("/");
            Ok(files.iter().find(|f| f.0 == name).map(|f| f.1.to_owned()))
        })
        .map_err(|e| e.to_string())
    }

    fn names(program: &Program) -> Vec<String> {
        let mut items = program.items.clone();
        items
            .iter_mut()
            .filter_map(|i| declared_name(i).map(|n| n.clone()))
            .collect()
    }

    #[test]
    fn extends_and_imports_cross_files() {
        let files = [
            ("base", "pub format Base { layout { open a: u8 } }"),
            // Modules may import each other, and the root file.
            (
                "sub/mid",
                "use base::Base; use main::Child; pub format Mid extends Base {}",
            ),
        ];
        let program = linked(
            "use sub::mid::Mid; pub format Child {}
             format F extends Mid { require { layout.a > 1 } }",
            &files,
        );
        let Ok(program) = program else {
            panic!("{program:?}");
        };
        let merged = program.items.iter().any(|i| {
            matches!(i, Item::Format(f) if f.name == "F"
                && f.layout.is_some() && f.require.len() == 1 && f.extends.is_none())
        });
        assert!(merged, "{program:?}");
        assert_eq!(
            names(&program),
            ["Child", "F", "sub::mid::Mid", "base::Base"]
        );
    }

    #[test]
    fn each_module_has_its_own_names_and_exports_what_is_pub() {
        let files = [
            (
                "a",
                "fn helper() {} pub fn a() { helper(); } pub struct S { n: u8 }",
            ),
            ("b", "fn helper() {} pub fn b() { let a = 1; emit a; }"),
            ("only_impls", "use a::S; impl S { pub fn get(&self) {} }"),
            (
                "bad",
                "struct Hidden {} pub fn make() -> Hidden { return Hidden {}; }",
            ),
        ];
        let program = linked(
            "use a::a; use b::b; use only_impls; fn helper() { a(); b(); }",
            &files,
        );
        let Ok(program) = program else {
            panic!("{program:?}");
        };
        assert_eq!(
            names(&program),
            ["helper", "a::helper", "a::a", "a::S", "b::helper", "b::b"]
        );
        let impls = program.items.iter().filter(|i| matches!(i, Item::Impl(_)));
        assert_eq!(impls.count(), 1);

        for (root, needle) in [
            ("use nope::X;", "there is no module"),
            ("use a::Nope;", "does not declare"),
            ("use a::helper;", "is private"),
            ("use a::a; fn a() {}", "already means"),
            ("use a::a as other; fn a() { other(); }", ""),
            ("use a; fn f() { a::a(); }", ""),
            ("use a as other; fn f() { other::a(); }", ""),
            ("use a; fn f() { a::helper(); }", "is private"),
            ("use a; fn f() { a::gone(); }", "does not declare"),
            ("use a; fn f(s: a::S) { let t = a::S { n: 1 }; }", ""),
            ("use bad::make;", "part of a `pub` signature"),
            ("use a::a; fn f() { b(); } use b::b;", ""),
            ("use a::a; fn f() { let x = S { n: 1 }; }", "not imported"),
            ("use a::S; format F extends Gone {}", "unknown base"),
        ] {
            let outcome = linked(root, &files);
            if needle.is_empty() {
                assert!(outcome.is_ok(), "{root}: {outcome:?}");
            } else {
                let error = outcome.err().unwrap_or_default();
                assert!(error.contains(needle), "{root}: {error}");
            }
        }
    }
}
