//! Reflection and `inspect`.

use super::{Annotation, BTreeSet, Body, Expr, ExprKind, InspectClause, Rc, Reflect, Type};
use lunitte_syntax::Span;

/// The names a `format` puts in `meta`.
pub(super) fn meta_keys(record: &Type) -> Vec<String> {
    let Type::Record(record) = record else {
        return Vec::new();
    };
    match record.fields.iter().find(|(name, _)| name == "meta") {
        Some((_, Type::Record(meta))) => meta.fields.iter().map(|f| f.0.clone()).collect(),
        _ => Vec::new(),
    }
}

/// `ty` as a cursor reads it: the type of a `format` includes `meta`, which only
/// `inspect` computes. An empty one holds nothing, so both ways of reading agree.
pub(super) fn without_meta(ty: Type) -> Type {
    match ty {
        Type::Record(mut record)
            if record.fields.iter().any(|(name, ty)| {
                name == "meta" && matches!(ty, Type::Record(m) if !m.fields.is_empty())
            }) =>
        {
            Rc::make_mut(&mut record)
                .fields
                .retain(|(name, _)| name != "meta");
            Type::Record(record)
        }
        Type::Array(item) => Type::Array(Box::new(without_meta(*item))),
        Type::Slice(item) => Type::Slice(Box::new(without_meta(*item))),
        Type::Fallible(ok, errors) => Type::Fallible(Box::new(without_meta(*ok)), errors),
        other => other,
    }
}

impl Body<'_> {
    /// Every clause of `inspect` does something, and says it once.
    pub(super) fn clauses(&mut self, clauses: &[InspectClause]) {
        let mut layers = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for clause in clauses {
            let name = clause.name.as_str();
            let format = clause.using_format.as_ref();
            let known = match name {
                "identity" | "path" => format.is_none() && clause.nested.is_empty(),
                "structure" => format.is_some() && clause.nested.is_empty(),
                "meta" => {
                    (format.is_some() || !clause.nested.is_empty())
                        && clause.nested.iter().all(|n| n == "size")
                }
                _ => false,
            };
            if !known {
                self.report(
                    "E0801",
                    format!(
                        "`inspect` has no clause like `{name}` here: use `path`, `identity`, \
                     `structure using F`, `meta using F` or `meta {{ size }}`"
                    ),
                );
                continue;
            }
            if name != "meta" {
                if !layers.insert(name) {
                    self.report("E0802", format!("`{name}` is asked for twice"));
                }
                continue;
            }
            let given = format
                .and_then(|f| self.checker.table.formats.get(f))
                .map(meta_keys)
                .unwrap_or_default();
            for key in clause.nested.iter().cloned().chain(given) {
                if !keys.insert(key.clone()) {
                    self.report("E0803", format!("two keys of `meta` are named `{key}`"));
                }
            }
        }
    }

    /// `ann::on(..)` and `ann::members(..)`.
    pub(super) fn reflect(&mut self, annotation: &str, on: bool, args: &[Expr]) -> Type {
        let value = Type::named(annotation);
        let result = if on {
            Type::Optional(Box::new(value.clone()))
        } else {
            Type::Slice(Box::new(Type::Tuple(vec![Type::Str, value.clone()])))
        };
        let (subject, member) = match args {
            [
                subject @ Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
            ] => (Some((subject, name)), None),
            [
                subject @ Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
                text @ Expr {
                    kind: ExprKind::Str(member),
                    ..
                },
            ] if on => (Some((subject, name)), Some((text, member))),
            _ => (None, None),
        };
        let Some((subject, name)) = subject else {
            self.report(
                "E0804",
                format!(
                    "`{annotation}::{}` takes a declaration{}",
                    if on { "on" } else { "members" },
                    if on {
                        " and, optionally, a member's name in quotes"
                    } else {
                        ""
                    }
                ),
            );
            return result;
        };
        if !self.checker.reflected.contains_key(name) {
            self.report("E0805", format!("`{name}` is not a declaration"));
            return result;
        }
        if let Some((text, member)) = member {
            self.note_reflected(name, member, text.span);
        }
        // Inherited members come first; a redeclared one replaces them.
        let mut members: Vec<(String, Vec<Annotation>)> = Vec::new();
        let mut chain = Vec::new();
        let mut next = Some(name.clone());
        while let Some(found) = next.as_ref().and_then(|n| self.checker.reflected.get(n)) {
            if chain.len() > self.checker.reflected.len() {
                break;
            }
            chain.push(found);
            next.clone_from(&found.base);
        }
        for declaration in chain.iter().rev() {
            for (member, list) in &declaration.members {
                match members.iter_mut().find(|m| &m.0 == member) {
                    Some(m) => m.1.clone_from(list),
                    None => members.push((member.clone(), list.clone())),
                }
            }
        }
        // A subclass has its own, or an `@inherited` one of the nearest base.
        let near = if self.checker.table.inherited.contains(annotation) {
            chain.len()
        } else {
            1
        };
        let own = chain
            .iter()
            .take(near)
            .find(|d| d.own.iter().any(|a| a.name == annotation))
            .map(|d| d.own.clone())
            .unwrap_or_default();
        let declared = &self.checker.table.annotations;
        let arguments = |list: &[Annotation]| crate::reflect::arguments(annotation, declared, list);
        let reflected = if !on {
            Reflect::Members(
                members
                    .iter()
                    .filter_map(|(n, list)| Some((n.clone(), arguments(list)?)))
                    .collect(),
            )
        } else if let Some((_, member)) = member {
            let Some((_, list)) = members.iter().find(|m| &m.0 == member) else {
                self.report("E0806", format!("`{name}` has no member `{member}`"));
                return result;
            };
            Reflect::On(arguments(list))
        } else {
            Reflect::On(arguments(&own))
        };
        self.checker.facts.reflect(subject, reflected);
        result
    }

    /// The member that a reflection names in quotes is a use of it, by the
    /// type that declares it: `of` or one of its bases.
    fn note_reflected(&mut self, of: &str, member: &str, span: Span) {
        let mut at = Some(of.to_owned());
        // Bounded, for a class that extends itself.
        for _ in 0..=self.checker.reflected.len() {
            let Some(name) = at.take() else {
                return;
            };
            let Some(found) = self.checker.reflected.get(&name) else {
                return;
            };
            if found.members.iter().any(|m| m.0 == member) {
                self.checker.facts.uses.push(crate::facts::MemberUse {
                    module: self.checker.module.clone(),
                    span,
                    owner: name,
                    name: member.to_owned(),
                });
                return;
            }
            at.clone_from(&found.base);
        }
    }

    /// `ann::of(value)`, answered by the type the value has when it runs.
    pub(super) fn reflect_of(&mut self, annotation: &str, args: &[Expr]) -> Type {
        let result = Type::Optional(Box::new(Type::named(annotation)));
        let [subject] = args else {
            self.report("E0807", format!("`{annotation}::of` takes a value"));
            return result;
        };
        let ty = self.expr(subject, None).peeled().clone();
        let declared = matches!(&ty, Type::Named(n, _) if self.checker.table.defs.contains_key(n));
        if !declared && ty != Type::Unknown {
            self.report("E0808", format!(
                "`{annotation}::of` takes a `struct`, `enum`, `class` or interface value, not `{ty}`"
            ));
        }
        let table = &self.checker.table;
        let inherited = table.inherited.contains(annotation);
        let on = self
            .checker
            .reflected
            .iter()
            .filter_map(|(name, d)| {
                let mut at = Some(d);
                // Bounded, for a class that extends itself.
                for _ in 0..=self.checker.reflected.len() {
                    let d = at?;
                    if d.own.iter().any(|a| a.name == annotation) {
                        let found =
                            crate::reflect::arguments(annotation, &table.annotations, &d.own)?;
                        return Some((name.clone(), found));
                    }
                    at = d
                        .base
                        .as_ref()
                        .filter(|_| inherited)
                        .and_then(|b| self.checker.reflected.get(b));
                }
                None
            })
            .collect();
        self.checker.facts.reflect(subject, Reflect::Of(on));
        result
    }
}
