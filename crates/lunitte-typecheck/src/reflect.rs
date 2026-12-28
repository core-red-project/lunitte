//! `ann::on(Type)`, `ann::on(Type, "member")` and `ann::members(Type)`,
//! resolved while checking: annotation arguments are literals.

use crate::types::Type;
use lunitte_syntax::ast::{Annotation, Expr, FnDecl, Item, LayoutField, Program, TypeExpr};
use std::collections::BTreeMap;

/// The annotations of one declaration and of its members.
#[derive(Debug, Default)]
pub(crate) struct Reflected {
    pub own: Vec<Annotation>,
    pub base: Option<String>,
    /// Fields, then methods, in the order written.
    pub members: Vec<(String, Vec<Annotation>)>,
}

/// What a reflection call evaluates to.
#[derive(Debug, Clone)]
pub enum Reflect {
    /// The annotation's arguments with their types, or `None` if absent.
    On(Option<Vec<(Expr, Type)>>),
    /// Every member that carries the annotation.
    Members(Vec<(String, Vec<(Expr, Type)>)>),
}

fn last(ty: &TypeExpr) -> Option<String> {
    match ty {
        TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } => Some(p.join("::")),
        _ => None,
    }
}

fn methods(list: &[FnDecl]) -> impl Iterator<Item = (String, Vec<Annotation>)> {
    list.iter().map(|m| (m.name.clone(), m.annotations.clone()))
}

fn layout(fields: &[LayoutField]) -> Vec<(String, Vec<Annotation>)> {
    let mut out = Vec::new();
    for field in fields {
        out.push((field.name.clone(), field.annotations.clone()));
    }
    out
}

pub(crate) fn collect(program: &Program) -> BTreeMap<String, Reflected> {
    let mut all: BTreeMap<String, Reflected> = BTreeMap::new();
    for item in &program.items {
        let (name, own, base, members) = match item {
            Item::Struct(d) => (
                &d.name,
                &d.annotations,
                None,
                d.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.annotations.clone()))
                    .collect::<Vec<_>>(),
            ),
            Item::Class(d) => (
                &d.name,
                &d.annotations,
                d.extends.as_ref().and_then(last),
                d.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.annotations.clone()))
                    .chain(methods(&d.methods))
                    .collect(),
            ),
            Item::Enum(d) => (&d.name, &d.annotations, None, Vec::new()),
            Item::Interface(d) => (&d.name, &d.annotations, None, methods(&d.methods).collect()),
            Item::Fn(d) => (&d.name, &d.annotations, None, Vec::new()),
            Item::Format(d) => {
                let entry = all.entry(d.name.clone()).or_default();
                if let Some(l) = &d.layout {
                    entry.members.extend(layout(&l.fields));
                }
                continue;
            }
            Item::Impl(d) => {
                if let Some(target) = last(&d.target) {
                    all.entry(target)
                        .or_default()
                        .members
                        .extend(methods(&d.methods));
                }
                continue;
            }
            _ => continue,
        };
        let entry = all.entry(name.clone()).or_default();
        entry.own.clone_from(own);
        entry.base = base;
        // `impl` blocks may have been seen first.
        entry.members.splice(0..0, members);
    }
    all
}
