//! `ann::on(Type)`, `ann::on(Type, "member")` and `ann::members(Type)`,
//! resolved while checking: annotation arguments are literals.

use crate::types::{AnnotationParam, Type};
use lunitte_syntax::ast::{
    Annotation, Expr, ExprKind, FnDecl, Item, LayoutField, Program, TypeExpr,
};
use std::collections::BTreeMap;

/// The value of each parameter of `params` in `annotation`: by position, then
/// by name, then by default. `None` if the arguments do not fit.
pub(crate) fn bind(params: &[AnnotationParam], annotation: &Annotation) -> Option<Vec<Expr>> {
    let mut values: Vec<Option<Expr>> = vec![None; params.len()];
    let mut named = false;
    for (at, (arg, name)) in annotation.args.iter().zip(&annotation.names).enumerate() {
        let slot = match name {
            Some(name) => {
                named = true;
                params.iter().position(|p| &p.name == name)?
            }
            None if named => return None,
            None => at,
        };
        if values.get_mut(slot)?.replace(arg.clone()).is_some() {
            return None;
        }
    }
    values
        .into_iter()
        .zip(params)
        .map(|(value, p)| value.or_else(|| p.default.clone()))
        .collect()
}

/// The annotations of one declaration and of its members.
#[derive(Debug, Default)]
pub(crate) struct Reflected {
    pub own: Vec<Annotation>,
    pub base: Option<String>,
    /// Fields, variants or parameters, then methods, in the order written.
    pub members: Vec<(String, Vec<Annotation>)>,
}

/// What a reflection call evaluates to.
#[derive(Debug, Clone)]
pub enum Reflect {
    /// The annotation's arguments with their types, or `None` if absent.
    On(Option<Vec<(Expr, Type)>>),
    /// `ann::of(value)`: the arguments on each declaration that carries it, for
    /// the type the value turns out to be.
    Of(Vec<(String, Vec<(Expr, Type)>)>),
    /// Every member that carries the annotation.
    Members(Vec<(String, Vec<(Expr, Type)>)>),
}

/// What a value of an annotation parameter's type is read as: a type is its
/// name.
pub(crate) fn read_as(ty: &Type) -> Type {
    match ty {
        Type::Named(kind, _) if kind == "type" => Type::Str,
        Type::Slice(item) => Type::Slice(Box::new(read_as(item))),
        other => other.clone(),
    }
}

type Declared = BTreeMap<String, Vec<AnnotationParam>>;

/// An argument as it is read: a type by its name, and a nested annotation with
/// every argument in place.
fn read_value(value: Expr, declared: &Declared, depth: u8) -> Option<Expr> {
    let all = |items: Vec<Expr>| {
        items
            .into_iter()
            .map(|v| read_value(v, declared, depth))
            .collect::<Option<Vec<_>>>()
    };
    Some(match value.kind {
        ExprKind::Ident(name) => Expr::from(ExprKind::Str(name)),
        ExprKind::Array(items) => Expr::from(ExprKind::Array(all(items)?)),
        ExprKind::Annotation(mut a) => {
            // One that defaults to itself is reported where it is declared.
            if depth >= 32 {
                return None;
            }
            let values = bind(declared.get(&a.name)?, &a)?;
            a.args = values
                .into_iter()
                .map(|v| read_value(v, declared, depth + 1))
                .collect::<Option<_>>()?;
            a.names = vec![None; a.args.len()];
            Expr::from(ExprKind::Annotation(a))
        }
        other => Expr::from(other),
    })
}

/// The arguments of the annotation `name` in `list`, with the types they are
/// read as.
pub(crate) fn arguments(
    name: &str,
    declared: &Declared,
    list: &[Annotation],
) -> Option<Vec<(Expr, Type)>> {
    let params = declared.get(name)?;
    let found = list.iter().find(|a| a.name == name)?;
    // Arguments that do not fit are reported where they are written.
    let values = bind(params, found)?;
    values
        .into_iter()
        .zip(params)
        .map(|(v, p)| Some((read_value(v, declared, 0)?, read_as(&p.ty))))
        .collect()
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
            Item::Enum(d) => (
                &d.name,
                &d.annotations,
                None,
                d.variants
                    .iter()
                    .zip(&d.variant_annotations)
                    .map(|(v, list)| (v.0.clone(), list.clone()))
                    .collect(),
            ),
            Item::Interface(d) => (&d.name, &d.annotations, None, methods(&d.methods).collect()),
            Item::Fn(d) => (
                &d.name,
                &d.annotations,
                None,
                d.params
                    .iter()
                    .map(|p| (p.name.clone(), p.annotations.clone()))
                    .collect(),
            ),
            Item::Annotation(d) => (&d.name, &d.annotations, None, Vec::new()),
            Item::Format(d) => {
                let entry = all.entry(d.name.clone()).or_default();
                entry.own.clone_from(&d.annotations);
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
            Item::Use(..) => continue,
        };
        let entry = all.entry(name.clone()).or_default();
        entry.own.clone_from(own);
        entry.base = base;
        // `impl` blocks may have been seen first.
        entry.members.splice(0..0, members);
    }
    all
}
