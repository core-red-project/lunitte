//! Declarations, the types written in them and their hierarchy.

use super::{
    AnnotationParam, BTreeSet, Checker, Def, DefKind, Expr, ExprKind, FLOATS, Field, FieldDecl,
    FnDecl, GenericParam, INTS, Item, Program, Sig, Type, TypeError, TypeExpr, UnaryOp, Visibility,
    codecs, formats, layouts, reflect, same_signature,
};

impl Checker {
    /// Registers names, so declarations can refer to each other in any order.
    pub(super) fn declare(&mut self, program: &Program, prelude: bool) {
        let layouts = layouts(program);
        let mut memo = formats::Memo::with_codecs(&codecs(program));
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            let (name, kind) = match item {
                Item::Struct(d) => (&d.name, DefKind::Struct),
                Item::Class(d) => (&d.name, DefKind::Class),
                Item::Enum(d) => (&d.name, DefKind::Enum),
                Item::Interface(d) => (&d.name, DefKind::Interface),
                // An annotation is also the struct reflection hands back.
                Item::Annotation(d) => (&d.name, DefKind::Struct),
                Item::Format(d) => {
                    if self.taken(&d.name) {
                        self.errors.push(TypeError::DuplicateFormat(d.name.clone()));
                    }
                    self.table
                        .formats
                        .insert(d.name.clone(), formats::record(d, &layouts, &mut memo));
                    continue;
                }
                _ => continue,
            };
            if self.taken(name) {
                self.report("E0307", name, "a type with this name already exists");
                continue;
            }
            self.table
                .defs
                .insert(name.clone(), Def::new(kind, prelude));
        }
    }

    /// The type of a parameter of an annotation: `type` and `[]type` take the
    /// name of a declared type.
    pub(super) fn annotation_type(&mut self, written: &TypeExpr) -> Type {
        match written {
            TypeExpr::Path(p) if p == &["type"] => Type::named("type"),
            TypeExpr::Slice(item) => Type::Slice(Box::new(self.annotation_type(item))),
            other => self.ty(other, &BTreeSet::new()),
        }
    }

    /// Whether `value` can be an argument of type `ty`. A nested annotation
    /// takes its own arguments, `depth` bounding one that defaults to itself.
    pub(super) fn fits(&mut self, value: &Expr, ty: &Type, depth: u8) -> bool {
        match (value, ty) {
            (
                Expr {
                    kind: ExprKind::Array(items),
                    ..
                },
                Type::Slice(item),
            ) => items.iter().all(|v| self.fits(v, item, depth)),
            (
                Expr {
                    kind: ExprKind::Int(v),
                    ..
                },
                Type::Int(name),
            ) => name.is_none_or(|name| crate::body::fits(name, *v, false)),
            (
                Expr {
                    kind: ExprKind::Str(_),
                    ..
                },
                Type::Str,
            )
            | (
                Expr {
                    kind: ExprKind::Bool(_),
                    ..
                },
                Type::Bool,
            ) => true,
            // Whether it is declared is asked where the annotation is written.
            (
                Expr {
                    kind: ExprKind::Ident(_),
                    ..
                },
                Type::Named(kind, _),
            ) => kind == "type",
            (
                Expr {
                    kind:
                        ExprKind::Unary {
                            op: UnaryOp::Neg,
                            expr,
                        },
                    ..
                },
                Type::Int(name),
            ) => match &expr.kind {
                ExprKind::Int(v) => name.is_none_or(|name| crate::body::fits(name, *v, true)),
                _ => false,
            },
            (
                Expr {
                    kind: ExprKind::Annotation(a),
                    ..
                },
                Type::Named(wanted, _),
            ) if a.name == *wanted => {
                self.used(&a.name, None);
                let Some(params) = self.table.annotations.get(&a.name).cloned() else {
                    return false;
                };
                depth < 32
                    && reflect::bind(&params, a).is_some_and(|values| {
                        values
                            .iter()
                            .zip(&params)
                            .all(|(v, p)| self.fits(v, &p.ty, depth + 1))
                    })
            }
            _ => false,
        }
    }

    /// The names a `type` argument gives that are no declared type.
    pub(super) fn unknown_types(&self, value: &Expr, ty: &Type) -> Vec<String> {
        match (value, ty) {
            (
                Expr {
                    kind: ExprKind::Array(items),
                    ..
                },
                Type::Slice(item),
            ) => items
                .iter()
                .flat_map(|v| self.unknown_types(v, item))
                .collect(),
            (
                Expr {
                    kind: ExprKind::Annotation(a),
                    ..
                },
                _,
            ) => {
                let params = self.table.annotations.get(&a.name).cloned();
                let params = params.unwrap_or_default();
                // Its own defaults are asked where it is declared.
                a.args
                    .iter()
                    .zip(&a.names)
                    .enumerate()
                    .filter_map(|(at, (v, name))| {
                        let p = match name {
                            Some(name) => params.iter().find(|p| &p.name == name)?,
                            None => params.get(at)?,
                        };
                        Some(self.unknown_types(v, &p.ty))
                    })
                    .flatten()
                    .collect()
            }
            (
                Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
                Type::Named(kind, _),
            ) if kind == "type" => {
                let declared =
                    self.table.defs.contains_key(name) || self.table.formats.contains_key(name);
                (!declared).then(|| name.clone()).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn unique<'n>(&mut self, what: &str, names: impl Iterator<Item = &'n str>) {
        let mut seen = BTreeSet::new();
        for name in names {
            if name != "_" && !seen.insert(name) {
                self.report(
                    "E0308",
                    name,
                    format!("the {what} `{name}` is declared twice"),
                );
            }
        }
    }

    pub(super) fn taken(&self, name: &str) -> bool {
        self.table.defs.contains_key(name) || self.table.formats.contains_key(name)
    }

    /// Turns a written type into a semantic one, reporting unknown names.
    pub fn ty(&mut self, expr: &TypeExpr, generics: &BTreeSet<String>) -> Type {
        match expr {
            TypeExpr::Void => Type::Void,
            TypeExpr::Tuple(items) => {
                Type::Tuple(items.iter().map(|t| self.ty(t, generics)).collect())
            }
            TypeExpr::Ref { mutable, inner } => {
                // The one place a `Writer` is named: what `encode` writes to.
                let inner = match &**inner {
                    TypeExpr::Path(p) if p.len() == 1 && p[0] == "Writer" => Type::named("Writer"),
                    inner => self.ty(inner, generics),
                };
                Type::Ref(*mutable, Box::new(inner))
            }
            TypeExpr::Array { elem, .. } => Type::Array(Box::new(self.ty(elem, generics))),
            TypeExpr::Slice(elem) => Type::Slice(Box::new(self.ty(elem, generics))),
            TypeExpr::Optional(inner) => Type::Optional(Box::new(self.ty(inner, generics))),
            TypeExpr::Path(path) => self.named_type(&path.join("::"), &[], generics),
            TypeExpr::Generic { path, args } => {
                let args: Vec<Type> = args.iter().map(|a| self.ty(a, generics)).collect();
                self.named_type(&path.join("::"), &args, generics)
            }
        }
    }

    pub(super) fn named_type(
        &mut self,
        name: &str,
        args: &[Type],
        generics: &BTreeSet<String>,
    ) -> Type {
        if !generics.contains(name) {
            self.used(name, None);
        }
        if args.is_empty() {
            if generics.contains(name) {
                return Type::Param(name.to_owned());
            }
            if let Some(n) = INTS.iter().find(|n| **n == name) {
                return Type::Int(Some(n));
            }
            if let Some(n) = FLOATS.iter().find(|n| **n == name) {
                return Type::Float(Some(n));
            }
            match name {
                "bool" => return Type::Bool,
                "str" => return Type::Str,
                "ByteView" => return Type::Slice(Box::new(Type::Int(Some("u8")))),
                _ => {}
            }
            if let Some(record) = self.table.formats.get(name) {
                return record.clone();
            }
        }
        // Values a program may hold but has no way to keep under a type.
        if !self.writing_std
            && matches!(name, "Format" | "Writer")
            && self.table.defs.get(name).is_some_and(|d| d.prelude)
        {
            self.report(
                "E0309",
                name,
                format!("`{name}` cannot be written as a type"),
            );
            return Type::Unknown;
        }
        match self.table.defs.get(name) {
            Some(def) if def.generics.len() == args.len() => {
                Type::Named(name.to_owned(), args.to_vec())
            }
            Some(def) => {
                let expected = def.generics.len();
                self.report(
                    "E0310",
                    name,
                    format!("takes {expected} type arguments, got {}", args.len()),
                );
                Type::Unknown
            }
            None => {
                self.errors.push(TypeError::UnknownType(name.to_owned()));
                let known = self.table.defs.keys().cloned().collect::<Vec<_>>();
                self.suggest(name, known.iter().map(String::as_str));
                Type::Unknown
            }
        }
    }

    pub(super) fn generics(
        &mut self,
        params: &[GenericParam],
        outer: &BTreeSet<String>,
    ) -> (Vec<(String, Vec<Type>)>, BTreeSet<String>) {
        let mut scope = outer.clone();
        scope.extend(params.iter().map(|p| p.name.clone()));
        self.unique("type parameter", params.iter().map(|p| p.name.as_str()));
        let resolved = params
            .iter()
            .map(|p| {
                let bounds: Vec<Type> = p.bounds.iter().map(|b| self.ty(b, &scope)).collect();
                for bound in &bounds {
                    let interface = matches!(bound, Type::Named(n, _)
                        if self.table.defs.get(n).is_some_and(|d| d.kind == DefKind::Interface));
                    // Unresolved names were already reported.
                    if !interface && *bound != Type::Unknown {
                        self.report(
                            "E0311",
                            &p.name,
                            format!("bound `{bound}` is not an interface"),
                        );
                    }
                }
                (p.name.clone(), bounds)
            })
            .collect();
        (resolved, scope)
    }

    pub(super) fn signature(
        &mut self,
        decl: &FnDecl,
        owner: &str,
        outer: &BTreeSet<String>,
    ) -> Sig {
        let (generics, scope) = self.generics(&decl.generics, outer);
        self.unique("parameter", decl.params.iter().map(|p| p.name.as_str()));
        let params = decl
            .params
            .iter()
            .map(|p| (p.name.clone(), self.ty(&p.ty, &scope)))
            .collect();
        let ret = self.ty(&decl.ret, &scope);
        let errors = decl
            .errors
            .iter()
            .map(|e| match self.ty(e, &scope) {
                Type::Named(name, _)
                    if self.table.defs.get(&name).map(|d| d.kind) == Some(DefKind::Enum) =>
                {
                    name
                }
                Type::Unknown => "?".to_owned(),
                other => {
                    self.report(
                        "E0312",
                        &decl.name,
                        format!("error type `{other}` must be an enum"),
                    );
                    "?".to_owned()
                }
            })
            .collect();
        let mut caps = Vec::new();
        for cap in &decl.caps {
            match &cap.kind {
                ExprKind::Call { callee, args, .. }
                    if args.len() == 1
                        && matches!(&callee.kind, ExprKind::Path(p) if p.len() == 2 && p[0] == "cap"
                            && (p[1] == "read" || p[1] == "write")) =>
                {
                    let write = matches!(&callee.kind, ExprKind::Path(p) if p[1] == "write");
                    caps.push((write, args[0].clone()));
                }
                _ => self.report(
                    "E0313",
                    &decl.name,
                    "expected `cap::read(x)` or `cap::write(x)`",
                ),
            }
        }
        Sig {
            generics,
            receiver: decl.receiver,
            params,
            ret,
            errors,
            caps,
            visibility: decl.visibility,
            open: decl.open,
            is_abstract: decl.is_abstract,
            has_body: decl.body.is_some(),
            owner: owner.to_owned(),
            module: self.module.clone(),
        }
    }

    pub(super) fn methods(&mut self, owner: &str, methods: &[FnDecl], outer: &BTreeSet<String>) {
        for decl in methods {
            let sig = self.signature(decl, owner, outer);
            if let Some(def) = self.table.defs.get_mut(owner)
                && def.methods.insert(decl.name.clone(), sig).is_some()
            {
                self.report("E0314", owner, format!("duplicate method `{}`", decl.name));
            }
        }
    }

    /// Fills in fields, variants, and signatures.
    pub(super) fn resolve(&mut self, program: &Program, prelude: bool) {
        let none = BTreeSet::new();
        // Generic arity must be known before any type mentions these names.
        for item in &program.items {
            let (name, params) = match item {
                Item::Struct(d) => (&d.name, &d.generics),
                Item::Class(d) => (&d.name, &d.generics),
                Item::Enum(d) => (&d.name, &d.generics),
                Item::Interface(d) => (&d.name, &d.generics),
                _ => continue,
            };
            if let Some(def) = self.table.defs.get_mut(name) {
                def.generics = params
                    .iter()
                    .map(|p| (p.name.clone(), Vec::new()))
                    .collect();
            }
        }
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            match item {
                Item::Annotation(d) => {
                    self.unique("parameter", d.params.iter().map(|p| p.name.as_str()));
                    let params: Vec<AnnotationParam> = d
                        .params
                        .iter()
                        .zip(&d.defaults)
                        .map(|(p, default)| AnnotationParam {
                            name: p.name.clone(),
                            ty: self.annotation_type(&p.ty),
                            default: default.clone(),
                        })
                        .collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.fields = params
                            .iter()
                            .map(|p| Field {
                                name: p.name.clone(),
                                ty: crate::reflect::read_as(&p.ty),
                                visibility: Visibility::Public,
                                mutable: false,
                            })
                            .collect();
                    }
                    self.targets(d);
                    if d.annotations.iter().any(|a| a.name == "inherited") {
                        self.table.inherited.insert(d.name.clone());
                    }
                    if self
                        .table
                        .annotations
                        .insert(d.name.clone(), params)
                        .is_some()
                        || matches!(
                            d.name.as_str(),
                            "override"
                                | "test"
                                | "deprecated"
                                | "endian"
                                | "target"
                                | "inherited"
                                | "lazy"
                        )
                    {
                        self.report("E0315", &d.name, "duplicate annotation");
                    }
                }
                Item::Struct(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let fields = self.fields(&d.name, &d.fields, &scope);
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.fields = fields;
                    }
                }
                Item::Enum(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let variants: Vec<(String, Vec<Type>)> = d
                        .variants
                        .iter()
                        .map(|(n, ts)| (n.clone(), ts.iter().map(|t| self.ty(t, &scope)).collect()))
                        .collect();
                    let unique: BTreeSet<&String> = variants.iter().map(|v| &v.0).collect();
                    if unique.len() != variants.len() {
                        self.report("E0316", &d.name, "duplicate variant");
                    }
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.variants = variants;
                    }
                }
                Item::Class(d) => {
                    let (generics, scope) = self.generics(&d.generics, &none);
                    let fields = self.fields(&d.name, &d.fields, &scope);
                    let base = d.extends.as_ref().map(|t| self.ty(t, &scope));
                    let interfaces = d.implements.iter().map(|t| self.ty(t, &scope)).collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.fields = fields;
                        def.base = base;
                        def.interfaces = interfaces;
                        def.open = d.open || d.is_abstract;
                        def.is_abstract = d.is_abstract;
                    }
                    self.methods(&d.name, &d.methods, &scope);
                }
                Item::Interface(d) => {
                    let (generics, mut scope) = self.generics(&d.generics, &none);
                    let interfaces = d.extends.iter().map(|t| self.ty(t, &scope)).collect();
                    if let Some(def) = self.table.defs.get_mut(&d.name) {
                        def.generics = generics;
                        def.interfaces = interfaces;
                    }
                    scope.insert("Self".to_owned());
                    self.methods(&d.name, &d.methods, &scope);
                }
                Item::Fn(d) => {
                    let sig = self.signature(d, "", &none);
                    if self.table.fns.insert(d.name.clone(), sig).is_some() {
                        self.errors
                            .push(TypeError::DuplicateFunction(d.name.clone()));
                    }
                }
                Item::Use(path, _) => {
                    let known = path.first().is_some_and(|p| p == "std")
                        && path
                            .last()
                            .is_some_and(|n| self.table.defs.get(n).is_some_and(|d| d.prelude));
                    if !known && !prelude {
                        self.report(
                            "E0317",
                            "use",
                            format!(
                                "cannot import `{}`: only `std` is available",
                                path.join("::")
                            ),
                        );
                    }
                }
                Item::Impl(_) | Item::Format(_) => {}
            }
        }
        // `impl` blocks come last: their targets must already be filled in.
        for (index, item) in program.items.iter().enumerate() {
            if !prelude {
                self.enter(program, index);
            }
            let Item::Impl(d) = item else {
                continue;
            };
            let (_, scope) = self.generics(&d.generics, &none);
            let interface = d.interface.as_ref().map(|t| self.ty(t, &scope));
            let target = self.ty(&d.target, &scope);
            let Type::Named(name, _) = &target else {
                if target != Type::Unknown {
                    self.report("E0318", "impl", format!("cannot add methods to `{target}`"));
                }
                continue;
            };
            if self.table.defs.get(name).is_none_or(|d| d.prelude) {
                self.report("E0318", "impl", format!("cannot add methods to `{name}`"));
                continue;
            }
            if let Some(interface) = interface
                && let Some(def) = self.table.defs.get_mut(name)
            {
                def.interfaces.push(interface);
            }
            self.methods(name, &d.methods, &scope);
            // What an interface asks for is as visible as the interface.
            if d.interface.is_some()
                && let Some(def) = self.table.defs.get_mut(name)
            {
                for method in &d.methods {
                    if let Some(sig) = def.methods.get_mut(&method.name) {
                        sig.visibility = Visibility::Public;
                    }
                }
            }
        }
    }

    pub(super) fn fields(
        &mut self,
        owner: &str,
        fields: &[FieldDecl],
        scope: &BTreeSet<String>,
    ) -> Vec<Field> {
        let mut seen = BTreeSet::new();
        fields
            .iter()
            .map(|f| {
                if !seen.insert(&f.name) {
                    self.report("E0319", owner, format!("duplicate field `{}`", f.name));
                }
                Field {
                    name: f.name.clone(),
                    ty: self.ty(&f.ty, scope),
                    visibility: f.visibility,
                    mutable: f.mutable,
                }
            })
            .collect()
    }

    /// Inheritance, overrides, and interface obligations.
    pub(super) fn hierarchy(&mut self, program: &Program) {
        let names: Vec<String> = self
            .table
            .defs
            .iter()
            .filter(|(_, d)| !d.prelude)
            .map(|(n, _)| n.clone())
            .collect();
        // Break cycles first, so later walks terminate.
        for name in &names {
            if self.reaches(name, name, &mut BTreeSet::new()) {
                self.report("E0320", name, "inheritance cycle");
                if let Some(def) = self.table.defs.get_mut(name) {
                    def.base = None;
                    def.interfaces.clear();
                }
            }
        }
        for name in &names {
            let Some(def) = self.table.defs.get(name).cloned() else {
                continue;
            };
            let item = program.items.iter().position(|i| match i {
                Item::Struct(d) => d.name == *name,
                Item::Class(d) => d.name == *name,
                Item::Enum(d) => d.name == *name,
                _ => false,
            });
            if let Some(item) = item {
                self.enter(program, item);
            }
            if let Some(Type::Named(base, _)) = &def.base {
                let ok = self
                    .table
                    .defs
                    .get(base)
                    .is_some_and(|b| b.kind == DefKind::Class && b.open);
                if !ok {
                    self.report("E0321", name, format!("`{base}` is not an `open` class"));
                }
            }
            for interface in &def.interfaces {
                if let Type::Named(i, _) = interface
                    && i == "Eq"
                {
                    self.report(
                        "E0322",
                        name,
                        format!("`{i}` is built in and cannot be implemented"),
                    );
                }
                if let Type::Named(i, _) = interface
                    && self.table.defs.get(i).map(|d| d.kind) != Some(DefKind::Interface)
                {
                    self.report("E0323", name, format!("`{i}` is not an interface"));
                }
            }
            if def.kind == DefKind::Struct {
                let me = def.generics.iter().map(|g| Type::Param(g.0.clone()));
                let me = Type::Named(name.clone(), me.collect());
                if self.endless(&me, &mut Vec::new()) {
                    self.report("E0324", 
                        name,
                        "a `struct` cannot contain itself: its size would be infinite; use a `class`",
                    );
                }
            }
            if def.kind == DefKind::Class {
                self.class_rules(name, &def, program);
            }
            if def.kind != DefKind::Interface {
                self.obligations(name, &def);
            }
        }
    }

    /// Whether a value of `ty` would hold another of its own inside it. What a
    /// list, a `class` or an `enum` holds is elsewhere in memory.
    pub(super) fn endless(&self, ty: &Type, outer: &mut Vec<Type>) -> bool {
        match ty {
            Type::Optional(inner) => self.endless(inner, outer),
            Type::Tuple(all) => all.iter().any(|t| self.endless(t, outer)),
            Type::Named(name, args) => {
                let Some(def) = self.table.defs.get(name) else {
                    return false;
                };
                if def.kind != DefKind::Struct {
                    return false;
                }
                // The depth bound stops `S<T>` holding `S<S<T>>`.
                if outer.contains(ty) || outer.len() > 32 {
                    return true;
                }
                outer.push(ty.clone());
                let map = def.bindings(args);
                let found = def
                    .fields
                    .iter()
                    .any(|f| self.endless(&f.ty.substitute(&map), outer));
                outer.pop();
                found
            }
            _ => false,
        }
    }

    pub(super) fn reaches(&self, from: &str, goal: &str, seen: &mut BTreeSet<String>) -> bool {
        let Some(def) = self.table.defs.get(from) else {
            return false;
        };
        def.base.iter().chain(&def.interfaces).any(|parent| {
            matches!(parent, Type::Named(n, _)
                if n == goal || (seen.insert(n.clone()) && self.reaches(n, goal, seen)))
        })
    }

    pub(super) fn class_rules(&mut self, name: &str, def: &Def, program: &Program) {
        let inherited = def.base.clone();
        if let Some(base) = &inherited {
            for field in &def.fields {
                if self.table.field(base, &field.name).is_some() {
                    self.report(
                        "E0325",
                        name,
                        format!("field `{}` is already inherited", field.name),
                    );
                }
            }
        }
        let decls = program.items.iter().find_map(|i| match i {
            Item::Class(c) if c.name == name => Some(&c.methods),
            _ => None,
        });
        for decl in decls.into_iter().flatten() {
            let Some(sig) = def.methods.get(&decl.name) else {
                continue;
            };
            let overrides = decl.annotations.iter().any(|a| a.name == "override");
            let parent = inherited
                .as_ref()
                .and_then(|b| self.table.method(b, &decl.name));
            match parent {
                Some(parent) => {
                    if !overrides {
                        self.report("E0326", name, format!("`{}` needs `@override`", decl.name));
                    }
                    if !(parent.open || parent.is_abstract) {
                        self.report(
                            "E0327",
                            name,
                            format!("`{}` is not `open` in the base", decl.name),
                        );
                    }
                    if !same_signature(sig, &parent) {
                        self.report(
                            "E0328",
                            name,
                            format!("`{}` does not match the base signature", decl.name),
                        );
                    }
                }
                None if overrides
                    && !def
                        .interfaces
                        .iter()
                        .any(|i| self.table.method(i, &decl.name).is_some()) =>
                {
                    self.report("E0329", name, format!("`{}` overrides nothing", decl.name));
                }
                None => {}
            }
            if sig.is_abstract && (!def.is_abstract || sig.has_body) {
                self.report(
                    "E0330",
                    name,
                    format!(
                        "abstract `{}` needs an abstract class and no body",
                        decl.name
                    ),
                );
            }
        }
    }

    /// Concrete types must provide every abstract and interface method.
    pub(super) fn obligations(&mut self, name: &str, def: &Def) {
        if def.is_abstract {
            return;
        }
        let args = def
            .generics
            .iter()
            .map(|(n, _)| Type::Param(n.clone()))
            .collect();
        let me = Type::Named(name.to_owned(), args);
        for parent in self.table.supertypes(&me) {
            let Type::Named(owner, owner_args) = &parent else {
                continue;
            };
            let Some(owner_def) = self.table.defs.get(owner) else {
                continue;
            };
            let mut map = owner_def.bindings(owner_args);
            map.insert("Self".to_owned(), self.table.self_type(&me, owner));
            let required: Vec<(String, Sig)> = owner_def
                .methods
                .iter()
                .filter(|(_, s)| {
                    s.is_abstract || (owner_def.kind == DefKind::Interface && !s.has_body)
                })
                .map(|(n, s)| (n.clone(), s.clone()))
                .collect();
            for (method, mut wanted) in required {
                wanted.ret = wanted.ret.substitute(&map);
                for param in &mut wanted.params {
                    param.1 = param.1.substitute(&map);
                }
                match self.table.method(&me, &method) {
                    Some(found) if found.has_body => {
                        if !same_signature(&found, &wanted) {
                            self.report(
                                "E0331",
                                name,
                                format!("`{method}` does not match `{owner}::{method}`"),
                            );
                        }
                    }
                    _ => self.report("E0332", name, format!("missing `{owner}::{method}`")),
                }
            }
        }
    }
}
