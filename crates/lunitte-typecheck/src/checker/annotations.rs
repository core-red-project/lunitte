//! Where each annotation may go and what it takes.

use super::{
    Annotation, AnnotationDecl, Bounds, Checker, Expr, ExprKind, FieldDecl, FieldSpec, FnDecl,
    Item, LayoutField, Sig, Type, reflect,
};

impl Checker {
    pub fn annotations(
        &mut self,
        context: &str,
        kind: &str,
        list: &[Annotation],
        allowed: &[&str],
    ) {
        for (at, a) in list.iter().enumerate() {
            // Reflection would only ever see the first.
            if list[..at].iter().any(|b| b.name == a.name) {
                self.report("E0401", context, format!("`@{}` is written twice", a.name));
            }
            let builtin = matches!(
                a.name.as_str(),
                "override" | "test" | "deprecated" | "endian" | "target" | "inherited" | "lazy"
            );
            if builtin {
                let args_ok = a.names.iter().all(Option::is_none)
                    && match a.name.as_str() {
                        "deprecated" => matches!(a.args.as_slice(), [] | [Expr { kind: ExprKind::Str(_), .. }]),
                        "endian" => a.args.len() == 1,
                        _ => a.args.is_empty(),
                    }
                    // The arguments of `@test` are read by `test_rules`.
                    || a.name == "test";
                if !allowed.contains(&a.name.as_str()) || !args_ok {
                    self.report("E0402", context, format!("`@{}` is not valid here", a.name));
                }
                continue;
            }
            self.used(&a.name, None);
            let Some(params) = self.table.annotations.get(&a.name).cloned() else {
                self.report(
                    "E0403",
                    context,
                    format!("unknown annotation `@{}`", a.name),
                );
                continue;
            };
            if self
                .table
                .targets
                .get(&a.name)
                .is_some_and(|kinds| !kinds.iter().any(|k| k == kind))
            {
                self.report(
                    "E0404",
                    context,
                    format!("`@{}` cannot annotate a {kind}", a.name),
                );
            }
            let fits = reflect::bind(&params, a).is_some_and(|values| {
                values
                    .iter()
                    .zip(&params)
                    .all(|(v, p)| self.fits(v, &p.ty, 0))
            });
            if !fits {
                self.report(
                    "E0405",
                    context,
                    format!("wrong arguments for `@{}`", a.name),
                );
            }
            let values = reflect::bind(&params, a).unwrap_or_default();
            for (value, p) in values.iter().zip(&params) {
                for name in self.unknown_types(value, &p.ty) {
                    self.report("E0406", context, format!("`{name}` is not a type"));
                }
            }
        }
    }

    pub(super) fn defaults(&mut self, annotation: &str) {
        let params = self.table.annotations.get(annotation).cloned();
        for p in params.unwrap_or_default() {
            let Some(value) = &p.default else { continue };
            if !self.fits(value, &p.ty, 0) {
                self.report(
                    "E0407",
                    annotation,
                    format!("wrong default for `{}`", p.name),
                );
            }
            for name in self.unknown_types(value, &p.ty) {
                self.report("E0406", annotation, format!("`{name}` is not a type"));
            }
        }
    }

    /// `@test`, or `@test(args: [..])` on a function that takes `args` as
    /// `main` does. A test can only name files beside its own.
    pub(super) fn test_rules(&mut self, d: &FnDecl) {
        let Some(test) = d.annotations.iter().find(|a| a.name == "test") else {
            return;
        };
        let given = match (test.args.as_slice(), test.names.as_slice()) {
            ([], _) => Some(&[] as &[Expr]),
            (
                [
                    Expr {
                        kind: ExprKind::Array(items),
                        ..
                    },
                ],
                [Some(name)],
            ) if name == "args" => Some(items.as_slice()),
            _ => None,
        };
        let Some(given) = given else {
            self.report(
                "E0408",
                &d.name,
                "write `@test` or `@test(args: [\"file\", ..])`",
            );
            return;
        };
        for path in given {
            let inside = matches!(&path.kind, ExprKind::Str(p) if !p.is_empty()
                && !p.starts_with(['/', '\\'])
                && !p.contains(':')
                && p.split(['/', '\\']).all(|part| part != ".."));
            if !inside {
                self.report(
                    "E0409",
                    &d.name,
                    "the files of a test are named in quotes, relative and without `..`",
                );
            }
        }
        if d.params.is_empty() != given.is_empty() {
            self.report(
                "E0410",
                &d.name,
                "a test takes `args: []Path` exactly when `@test` names them",
            );
        }
    }

    /// `@target(field, variant)` on an annotation: where it may be written.
    pub(super) fn targets(&mut self, decl: &AnnotationDecl) {
        const KINDS: [&str; 11] = [
            "annotation",
            "class",
            "enum",
            "field",
            "format",
            "function",
            "interface",
            "method",
            "param",
            "struct",
            "variant",
        ];
        let mut found = decl.annotations.iter().filter(|a| a.name == "target");
        let Some(target) = found.next() else {
            return;
        };
        if found.next().is_some() {
            self.report("E0411", &decl.name, "`@target` is written twice");
        }
        let kinds: Vec<String> = target
            .args
            .iter()
            .zip(&target.names)
            .filter_map(|(arg, name)| match (arg, name) {
                (
                    Expr {
                        kind: ExprKind::Ident(kind),
                        ..
                    },
                    None,
                ) if KINDS.contains(&kind.as_str()) => Some(kind.clone()),
                _ => None,
            })
            .collect();
        if kinds.is_empty() || kinds.len() != target.args.len() {
            self.report(
                "E0412",
                &decl.name,
                format!("`@target` takes some of {}", KINDS.join(", ")),
            );
        }
        self.table.targets.insert(decl.name.clone(), kinds);
    }

    pub(super) fn param_annotations(&mut self, decl: &FnDecl) {
        for param in &decl.params {
            self.annotations(&param.name, "param", &param.annotations, &[]);
        }
    }

    /// The bounds of the types a declaration writes: its fields, variants,
    /// supertypes and signatures. Those in a body are asked where they are.
    pub(super) fn written_bounds(&mut self, item: &Item) {
        let name = match item {
            Item::Fn(d) => &d.name,
            Item::Struct(d) => &d.name,
            Item::Class(d) => &d.name,
            Item::Enum(d) => &d.name,
            Item::Interface(d) => &d.name,
            _ => return,
        };
        let mut found: Vec<(Type, Bounds)> = Vec::new();
        let mut signature = |sig: &Sig, outer: &Bounds| {
            let mut scope = outer.clone();
            scope.extend(sig.generics.iter().cloned());
            let written = sig.generics.iter().flat_map(|g| &g.1);
            for ty in written
                .chain(sig.params.iter().map(|p| &p.1))
                .chain([&sig.ret])
            {
                found.push((ty.clone(), scope.clone()));
            }
        };
        if let Item::Fn(_) = item {
            if let Some(sig) = self.table.fns.get(name) {
                signature(sig, &Bounds::new());
            }
        } else if let Some(def) = self.table.defs.get(name) {
            let scope: Bounds = def.generics.iter().cloned().collect();
            for sig in def.methods.values() {
                signature(sig, &scope);
            }
            let written = def.generics.iter().flat_map(|g| &g.1);
            for ty in written
                .chain(def.fields.iter().map(|f| &f.ty))
                .chain(def.variants.iter().flat_map(|v| &v.1))
                .chain(&def.base)
                .chain(&def.interfaces)
            {
                found.push((ty.clone(), scope.clone()));
            }
        }
        let name = name.clone();
        for (ty, scope) in found {
            for message in self.table.unmet(&ty, &scope) {
                self.report("E0413", &name, message);
            }
        }
    }

    pub(super) fn field_annotations(&mut self, fields: &[FieldDecl]) {
        for field in fields {
            self.annotations(&field.name, "field", &field.annotations, &["deprecated"]);
        }
    }

    pub(super) fn layout_annotations(&mut self, fields: &[LayoutField]) {
        for field in fields {
            let allowed = &["deprecated", "lazy"];
            self.annotations(&field.name, "field", &field.annotations, allowed);
            self.spec_annotations(&field.spec);
        }
    }

    pub(super) fn spec_annotations(&mut self, spec: &FieldSpec) {
        match spec {
            FieldSpec::Struct { fields } | FieldSpec::Chunk { fields, .. } => {
                self.layout_annotations(fields);
            }
            FieldSpec::Array { elem, .. } => self.spec_annotations(elem),
            FieldSpec::Repeat { inner, .. } => self.spec_annotations(inner),
            FieldSpec::Via { input, .. } => self.spec_annotations(input),
            FieldSpec::Match { arms, .. } => {
                for (_, arm) in arms {
                    self.spec_annotations(arm);
                }
            }
            FieldSpec::Typed { .. } | FieldSpec::Bits { .. } | FieldSpec::Value(_) => {}
        }
    }
}
