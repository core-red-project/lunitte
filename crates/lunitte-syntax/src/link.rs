//! Resolves `use` between files and merges `format Child extends Base`.

use crate::ast::{FormatDecl, Item, Program};
use crate::parser::ParseSyntaxError;
use crate::{lex, parse};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkError {
    pub module: String,
    pub message: String,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "in module `{}`: {}", self.module, self.message)
    }
}

impl std::error::Error for LinkError {}

/// Loads every module named by `use`, other than `std`, and returns one program.
///
/// `use a::b::Name;` reads module `["a", "b"]`; `read` turns that into source.
///
/// # Errors
///
/// A module that cannot be read or parsed, or that does not declare `Name`.
pub fn link(
    root: Program,
    read: &mut dyn FnMut(&[String]) -> Result<String, String>,
) -> Result<Program, LinkError> {
    let mut items = Vec::new();
    let mut spans = Vec::new();
    let mut modules = Vec::new();
    let mut add = |program: Program, module: &str, items: &mut Vec<Item>| {
        for (item, span) in program.items.into_iter().zip(program.spans) {
            if !is_import(&item) {
                items.push(item);
                spans.push(span);
                modules.push(module.to_owned());
            }
        }
    };
    let mut loaded = BTreeMap::new();
    let mut pending = imports(&root.items);
    add(root, "", &mut items);

    while let Some((module, name)) = pending.pop() {
        let label = module.join("::");
        let error = |message: String| LinkError {
            module: label.clone(),
            message,
        };
        if !loaded.contains_key(&module) {
            let source = read(&module).map_err(error)?;
            let tokens = lex(&source).map_err(|e| error(e.to_string()))?;
            let program = parse(&tokens).map_err(|e| error(e.to_string()))?;
            pending.extend(imports(&program.items));
            let declared: BTreeSet<String> =
                program.items.iter().filter_map(declared_name).collect();
            add(program, &label, &mut items);
            loaded.insert(module.clone(), declared);
        }
        if !loaded[&module].contains(&name) {
            return Err(error(format!("does not declare `{name}`")));
        }
    }

    flatten(&mut items).map_err(|e| LinkError {
        module: "root".to_owned(),
        message: e.to_string(),
    })?;
    Ok(Program {
        items,
        spans,
        modules,
    })
}

fn is_import(item: &Item) -> bool {
    matches!(item, Item::Use(path) if path.len() > 1 && path[0] != "std")
}

fn imports(items: &[Item]) -> Vec<(Vec<String>, String)> {
    items
        .iter()
        .filter(|i| is_import(i))
        .filter_map(|i| match i {
            Item::Use(path) => {
                let (name, module) = path.split_last()?;
                Some((module.to_vec(), name.clone()))
            }
            _ => None,
        })
        .collect()
}

fn declared_name(item: &Item) -> Option<String> {
    Some(match item {
        Item::Format(d) => d.name.clone(),
        Item::Fn(d) => d.name.clone(),
        Item::Struct(d) => d.name.clone(),
        Item::Class(d) => d.name.clone(),
        Item::Enum(d) => d.name.clone(),
        Item::Interface(d) => d.name.clone(),
        Item::Annotation(d) => d.name.clone(),
        Item::Impl(_) | Item::Use(_) => return None,
    })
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
        link(program, &mut |module| {
            let name = module.join("/");
            files
                .iter()
                .find(|f| f.0 == name)
                .map(|f| f.1.to_owned())
                .ok_or_else(|| "not found".to_owned())
        })
        .map_err(|e| e.to_string())
    }

    #[test]
    fn extends_and_imports_cross_files() {
        let files = [
            ("base", "format Base { layout { open a: u8 } }"),
            // Modules may import each other.
            (
                "sub/mid",
                "use base::Base; use main::Child; format Mid extends Base {}",
            ),
            ("main", "format Child {}"),
        ];
        let program = linked(
            "use sub::mid::Mid; format F extends Mid { require { layout.a > 1 } }",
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

        for (root, needle) in [
            ("use nope::X;", "not found"),
            ("use base::Nope;", "does not declare"),
            ("use base::Base; format F extends Gone {}", "unknown base"),
        ] {
            let error = linked(root, &files).err().unwrap_or_default();
            assert!(error.contains(needle), "{root}: {error}");
        }
    }
}
