//! Calls and construction, with their generic bounds.

use super::{
    BTreeMap, BTreeSet, Body, DefKind, Expr, ExprKind, PROBE, Receiver, Sig, Type, TypeError,
    informative_first, is_bare, place_key, rebase, root, settle, unify,
};

impl Body<'_> {
    /// The one integer type of the bounds of a range.
    pub(super) fn bounds(&mut self, start: &Expr, end: &Expr, wanted: Option<&Type>) -> Type {
        let mut found = self.expr(start, wanted);
        // In `0..n` the bound with a type decides it.
        if found == Type::Int(None) {
            let other = self.expr(end, wanted);
            if matches!(other.peeled(), Type::Int(Some(_))) {
                found = self.expr(start, Some(other.peeled()));
            }
        }
        self.expect(end, &found);
        if !matches!(found.peeled(), Type::Int(_) | Type::Unknown) {
            self.report("E0522", format!("a range is over integers, not `{found}`"));
        }
        found.peeled().clone()
    }

    pub(super) fn check_bounds(
        &mut self,
        generics: &[(String, Vec<Type>)],
        bindings: &BTreeMap<String, Type>,
    ) {
        for (name, bounds) in generics {
            let Some(ty) = bindings.get(name) else {
                continue;
            };
            for bound in bounds {
                let bound = bound.substitute(bindings);
                if !self.checker.table.satisfies(ty, &bound, &self.generics) {
                    self.report("E0523", format!("`{ty}` does not implement `{bound}`"));
                }
            }
        }
    }

    pub(super) fn construct(
        &mut self,
        name: &str,
        given: &[(String, Option<Expr>)],
        expected: Option<&Type>,
    ) -> Type {
        let Some(def) = self.checker.table.defs.get(name).cloned() else {
            self.checker
                .errors
                .push(TypeError::UnknownType(name.to_owned()));
            let known = self.checker.table.defs.keys().cloned().collect::<Vec<_>>();
            self.checker.suggest(name, known.iter().map(String::as_str));
            return Type::Unknown;
        };
        if !matches!(def.kind, DefKind::Struct | DefKind::Class) || def.prelude {
            self.report("E0524", format!("`{name}` cannot be built with `{{ }}`"));
            return Type::Unknown;
        }
        if def.is_abstract {
            self.report("E0525", format!("`{name}` is abstract"));
        }
        let mut bindings = match expected.map(Type::peeled) {
            Some(Type::Named(n, args)) if n == name => def.bindings(args),
            _ => BTreeMap::new(),
        };
        // An open argument of the hint is left for the fields to decide.
        bindings.retain(|_, t| *t != Type::Unknown);
        let me = Type::Named(
            name.to_owned(),
            def.generics
                .iter()
                .map(|(n, _)| Type::Param(n.clone()))
                .collect(),
        );
        let mut fields = Vec::new();
        for (owner, args) in self.checker.table.chain(&me) {
            if let Some(d) = self.checker.table.defs.get(&owner) {
                let map = d.bindings(&args);
                for f in &d.fields {
                    let mut f = f.clone();
                    f.ty = f.ty.substitute(&map);
                    fields.push((owner.clone(), f));
                }
            }
        }
        let mut seen = BTreeSet::new();
        let bare: Vec<bool> = given
            .iter()
            .map(|g| g.1.as_ref().is_some_and(is_bare))
            .collect();
        let mut order: Vec<usize> = (0..given.len()).collect();
        order.sort_by_key(|i| bare[*i]);
        for at in order {
            let (field, value) = &given[at];
            let shorthand = Expr::from(ExprKind::Ident(field.clone()));
            let value = value.as_ref().unwrap_or(&shorthand);
            let Some((owner, info)) = fields.iter().find(|f| f.1.name == *field) else {
                self.report("E0526", format!("`{name}` has no field `{field}`"));
                self.suggest_member(name, field, false);
                continue;
            };
            if !seen.insert(field.as_str()) {
                self.report("E0527", format!("field `{field}` is set twice"));
            }
            self.visible(owner, info.visibility, field, None);
            self.checker.used(owner, Some(field));
            let wanted = info.ty.substitute(&bindings);
            let found = self.expr(value, Some(&wanted));
            unify(&info.ty, &found, &mut bindings);
            self.unify_supertype(&info.ty, &found, &mut bindings);
            let wanted = info.ty.substitute(&bindings);
            self.coerce(value, &found, &wanted);
            if !self.checker.table.assignable(&found, &wanted) {
                self.mismatch(&wanted, &found);
            }
        }
        for (_, f) in &fields {
            if !seen.contains(f.name.as_str()) {
                self.report("E0528", format!("missing field `{}` of `{name}`", f.name));
            }
        }
        self.check_bounds(&def.generics, &bindings);
        self.flows(name, &bindings);
        let args = def
            .generics
            .iter()
            .map(|(n, _)| bindings.get(n).cloned().unwrap_or(Type::Unknown))
            .collect();
        Type::Named(name.to_owned(), args)
    }

    pub(super) fn require(&mut self, write: bool, target: Option<String>) {
        let kind = if write { "write" } else { "read" };
        let held = target
            .as_ref()
            .is_some_and(|t| self.caps.contains(&(write, t.clone())));
        if !held {
            self.checker.errors.push(TypeError::MissingCapability {
                function: self.name.clone(),
                required: format!("cap::{kind}({})", target.unwrap_or_default()),
            });
        }
    }

    /// Checks arguments, infers generics, and enforces the callee's capabilities.
    pub(super) fn apply(
        &mut self,
        label: &str,
        sig: &Sig,
        turbofish: &[Type],
        args: &[Expr],
        receiver: Option<&Expr>,
        expected: Option<&Type>,
    ) -> Type {
        if args.len() != sig.params.len() {
            self.report(
                "E0529",
                format!(
                    "`{label}` takes {} arguments, got {}",
                    sig.params.len(),
                    args.len()
                ),
            );
        }
        let mut bindings: BTreeMap<String, Type> = sig
            .generics
            .iter()
            .map(|(n, _)| n.clone())
            .zip(turbofish.iter().cloned())
            .collect();
        if turbofish.len() > sig.generics.len() {
            self.report("E0530", format!("`{label}` takes fewer type arguments"));
        }
        let own: BTreeSet<&str> = sig.generics.iter().map(|g| g.0.as_str()).collect();
        if let Some(wanted) = expected {
            unify(&sig.ret, wanted, &mut bindings);
            bindings.retain(|k, _| own.contains(k.as_str()));
        }
        for at in informative_first(args.len(), |i| &args[i]) {
            let (Some(arg), Some((_, param))) = (args.get(at), sig.params.get(at)) else {
                continue;
            };
            // A generic of the callee that is still open hints at nothing.
            let mut open = bindings.clone();
            for name in &own {
                open.entry((*name).to_owned()).or_insert(Type::Unknown);
            }
            let found = self.expr(arg, Some(&param.substitute(&open)));
            unify(param, &found, &mut bindings);
            // `Show<T>` is filled from what `found` implements.
            self.unify_supertype(param, &found, &mut bindings);
            let wanted = param.substitute(&bindings);
            self.coerce(arg, &found, &wanted);
            if !self.checker.table.assignable(&found, &wanted) {
                self.mismatch(&wanted, &found);
            }
        }
        // A bound may be what decides another generic: `X: Show<T>`.
        for (name, bounds) in &sig.generics {
            if let Some(ty) = bindings.get(name).cloned() {
                for bound in bounds {
                    self.unify_supertype(bound, &ty, &mut bindings);
                }
            }
        }
        for (name, _) in &sig.generics {
            if !bindings.contains_key(name) {
                self.report("E0531", format!("cannot infer `{name}` for `{label}`"));
                bindings.insert(name.clone(), Type::Unknown);
            }
        }
        self.check_bounds(&sig.generics, &bindings);
        if sig.owner.is_empty() {
            self.flows(label, &bindings);
        } else {
            let method = label.rsplit("::").next().unwrap_or(label);
            let key = format!("{}::{method}", sig.owner);
            self.flows(&key, &bindings);
        }

        let mut by_name: BTreeMap<&str, &Expr> =
            sig.params.iter().map(|p| p.0.as_str()).zip(args).collect();
        if let Some(receiver) = receiver {
            by_name.insert("self", receiver);
        }
        for (write, target) in &sig.caps {
            let key = rebase(target, &by_name);
            self.require(*write, key);
        }
        // Anything but a literal `ReadOnly` may write.
        if label == "File::open" {
            let read_only = matches!(args.get(1), Some(Expr { kind: ExprKind::Path(p), .. }) if p.last().is_some_and(|m| m == "ReadOnly"));
            if !read_only {
                self.require(true, args.first().and_then(place_key));
            }
        }
        sig.result(sig.ret.substitute(&bindings))
    }

    pub(super) fn call(
        &mut self,
        callee: &Expr,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        match &callee.kind {
            ExprKind::Ident(name) => self.call_function(name, turbofish, args, expected),
            ExprKind::Path(path) => self.call_path(path, turbofish, args, expected),
            ExprKind::Field { target, field } => {
                self.call_method(target, field, turbofish, args, expected)
            }
            _ => {
                self.report("E0532", "this expression cannot be called");
                Type::Unknown
            }
        }
    }

    pub(super) fn call_function(
        &mut self,
        name: &str,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        match (name, args) {
            ("Some", [value]) => {
                let wanted = match expected {
                    Some(Type::Optional(t)) => Some(&**t),
                    _ => None,
                };
                Type::Optional(Box::new(self.expr(value, wanted)))
            }
            ("assert", [condition]) => {
                self.expect(condition, &Type::Bool);
                Type::Void
            }
            ("Ok" | "Err", _) => {
                self.report(
                    "E0533",
                    format!("`{name}` is only valid after `return` or in `match`"),
                );
                Type::Unknown
            }
            _ => {
                if let Some(sig) = self.checker.table.fns.get(name).cloned() {
                    self.checker.used(name, None);
                    return self.apply(name, &sig, turbofish, args, None, expected);
                }
                self.checker
                    .errors
                    .push(TypeError::UndefinedIdent(name.to_owned()));
                self.suggest_value(name);
                for arg in args {
                    self.expr(arg, None);
                }
                Type::Unknown
            }
        }
    }

    /// `Enum::Variant(..)` or a method without `self`.
    pub(super) fn call_path(
        &mut self,
        path: &[String],
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        let label = path.join("::");
        if let [owner, member] = path
            && matches!(member.as_str(), "on" | "members" | "of")
            && self.checker.table.annotations.contains_key(owner)
        {
            if member == "of" {
                return self.reflect_of(owner, args);
            }
            return self.reflect(owner, member == "on", args);
        }
        if let [owner, member] = path
            && let Some(def) = self.checker.table.defs.get(owner).cloned()
        {
            self.checker.used(owner, Some(member));
            if let Some((_, payload)) = def.variants.iter().find(|v| v.0 == *member) {
                let mut bindings = match expected.map(Type::peeled) {
                    Some(Type::Named(n, a)) if n == owner => def.bindings(a),
                    _ => BTreeMap::new(),
                };
                if payload.len() != args.len() {
                    self.report("E0534", format!("`{label}` takes {} values", payload.len()));
                }
                for at in informative_first(args.len(), |i| &args[i]) {
                    let (Some(arg), Some(ty)) = (args.get(at), payload.get(at)) else {
                        continue;
                    };
                    let found = self.expr(arg, Some(&ty.substitute(&bindings)));
                    unify(ty, &found, &mut bindings);
                    self.unify_supertype(ty, &found, &mut bindings);
                    let wanted = ty.substitute(&bindings);
                    self.coerce(arg, &found, &wanted);
                    if !self.checker.table.assignable(&found, &wanted) {
                        self.mismatch(&wanted, &found);
                    }
                }
                self.check_bounds(&def.generics, &bindings);
                self.flows(owner, &bindings);
                let args = def
                    .generics
                    .iter()
                    .map(|(n, _)| bindings.get(n).cloned().unwrap_or(Type::Unknown))
                    .collect();
                return Type::Named(owner.clone(), args);
            }
            let params = def.generics.iter().map(|g| Type::Param(g.0.clone()));
            let me = Type::Named(owner.clone(), params.collect());
            if let Some(mut sig) = self.checker.table.method(&me, member)
                && sig.receiver.is_none()
            {
                sig.generics.extend(def.generics.iter().cloned());
                self.visible(&sig.owner, sig.visibility, member, Some(&sig.module));
                return self.apply(&label, &sig, turbofish, args, None, expected);
            }
        }
        self.checker.errors.push(TypeError::UnsupportedCall(label));
        for arg in args {
            self.expr(arg, None);
        }
        Type::Unknown
    }

    pub(super) fn call_method(
        &mut self,
        target: &Expr,
        method: &str,
        turbofish: &[Type],
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        let is_super = *target == Expr::from(ExprKind::Ident("super".to_owned()));
        let owner = if is_super {
            let base = self
                .owner
                .as_ref()
                .and_then(|(n, _)| self.checker.table.defs.get(n).and_then(|d| d.base.clone()));
            let Some(base) = base else {
                self.report("E0535", "`super` needs a base class");
                return Type::Unknown;
            };
            base
        } else {
            self.expr(target, None)
        };
        let plain = owner.peeled().clone();
        if method == PROBE {
            self.probe(&plain);
            return Type::Unknown;
        }

        if method == "push"
            && let Type::Slice(item) = &plain
            && let [value] = args
        {
            if !self.through(target, &owner) {
                self.report("E0536", "`push` needs a `mut` list");
            }
            self.expect(value, item);
            return Type::Void;
        }

        if method == "matches"
            && let Some(Expr {
                kind: ExprKind::Ident(format),
                ..
            }) = args.first()
            && self.lookup(format).is_none()
            && !self.checker.table.formats.contains_key(format)
        {
            self.checker
                .errors
                .push(TypeError::UnknownFormat(format.clone()));
            return Type::Bool;
        }
        // What the language orders answers `compare` like any `Ord`.
        if method == "compare"
            && matches!(plain, Type::Int(_) | Type::Float(_) | Type::Str)
            && let [other] = args
        {
            self.expect(other, &settle(plain.clone()));
            return Type::Int(Some("i64"));
        }
        if matches!(plain, Type::Slice(_) | Type::Array(_) | Type::Str) {
            match (method, args) {
                ("len" | "count", []) => return Type::Int(Some("usize")),
                ("encode", [encoding]) if plain != Type::Str => {
                    self.expect(encoding, &Type::named("Encoding"));
                    return Type::Str;
                }
                _ => {}
            }
        }
        if let Some(item) = plain.scanned() {
            let item = settle(item.clone());
            match (method, args) {
                ("sum", []) => {
                    let signed = matches!(item, Type::Int(Some(n)) if n.starts_with('i'));
                    return Type::Int(Some(if signed { "i64" } else { "u64" }));
                }
                ("count", [value]) => {
                    self.expect(value, &item);
                    return Type::Int(Some("usize"));
                }
                ("find", [value]) => {
                    self.expect(value, &item);
                    return Type::Optional(Box::new(Type::Int(Some("usize"))));
                }
                _ => {}
            }
        }
        let found = match &plain {
            Type::Param(p) => self
                .generics
                .get(p)
                .cloned()
                .unwrap_or_default()
                .iter()
                .find_map(|bound| self.checker.table.method(bound, method))
                .map(|mut sig| {
                    let map = BTreeMap::from([("Self".to_owned(), plain.clone())]);
                    sig.ret = sig.ret.substitute(&map);
                    for param in &mut sig.params {
                        param.1 = param.1.substitute(&map);
                    }
                    sig
                }),
            other => self.checker.table.method(other, method),
        };
        if let Some(sig) = &found {
            self.checker.used(&sig.owner, Some(method));
            self.checker.named(&sig.owner, method, target);
        }
        // The table's signature already says which type `Self` is, so ask the
        // one as written.
        if let Some(sig) = &found
            && self.checker.table.takes_self(&plain)
            && self
                .checker
                .table
                .defs
                .get(&sig.owner)
                .and_then(|d| d.methods.get(method))
                .is_some_and(crate::types::Sig::takes_self)
        {
            self.report(
                "E0537",
                format!("`{method}` takes a `Self`: it cannot be called on a `{plain}` value"),
            );
        }
        let Some(sig) = found.filter(|s| s.receiver.is_some()) else {
            if plain != Type::Unknown {
                self.report("E0538", format!("`{plain}` has no method `{method}`"));
                self.suggest_member(&plain.to_string(), method, true);
            }
            for arg in args {
                self.expr(arg, None);
            }
            return Type::Unknown;
        };
        if is_super && !sig.has_body {
            self.report("E0539", format!("`super.{method}` is abstract"));
        }
        self.visible(&sig.owner, sig.visibility, method, Some(&sig.module));
        if sig.receiver == Some(Receiver::RefMut) {
            let allowed = if is_super {
                matches!(self.lookup("self"), Some((Type::Ref(true, _), _)))
            } else {
                self.through(target, &owner)
            };
            if !allowed {
                self.checker
                    .errors
                    .push(TypeError::ImmutableMutation(root(target)));
            }
        }
        let receiver = if is_super {
            Expr::from(ExprKind::Ident("self".to_owned()))
        } else {
            target.clone()
        };
        // The parameters of its type are those of the value it is called on.
        let above = self
            .checker
            .table
            .supertypes_of(&plain, &self.generics)
            .into_iter()
            .find(|t| matches!(t, Type::Named(n, _) if *n == sig.owner));
        if let (Some(Type::Named(_, args)), Some(def)) =
            (above, self.checker.table.defs.get(&sig.owner))
        {
            let names = def.generics.iter().map(|g| g.0.clone());
            let key = format!("{}::{method}", sig.owner);
            self.flows(&key, &names.zip(args).collect());
        }
        let label = format!("{plain}::{method}");
        self.apply(&label, &sig, turbofish, args, Some(&receiver), expected)
    }

    /// The constructors of `ty`, for exhaustiveness.
    pub(super) fn constructors(&self, ty: &Type) -> Option<Vec<(String, Vec<Type>)>> {
        let ctor = |n: &str, a: Vec<Type>| (n.to_owned(), a);
        match ty.peeled() {
            Type::Bool => Some(vec![ctor("true", vec![]), ctor("false", vec![])]),
            Type::Optional(t) => Some(vec![
                ctor("Some", vec![(**t).clone()]),
                ctor("None", vec![]),
            ]),
            Type::Fallible(ok, errors) => Some(vec![
                ctor("Ok", vec![(**ok).clone()]),
                ctor(
                    "Err",
                    vec![match errors.as_slice() {
                        [one] => Type::named(one),
                        many => Type::ErrorSet(many.to_vec()),
                    }],
                ),
            ]),
            Type::Tuple(items) => Some(vec![ctor("()", items.clone())]),
            Type::Named(name, args) => {
                let def = self.checker.table.defs.get(name)?;
                if def.kind != DefKind::Enum {
                    return None;
                }
                let map = def.bindings(args);
                Some(
                    def.variants
                        .iter()
                        .map(|(v, ts)| (v.clone(), ts.iter().map(|t| t.substitute(&map)).collect()))
                        .collect(),
                )
            }
            _ => None,
        }
    }
}
