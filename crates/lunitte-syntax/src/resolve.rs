//! Gives every declaration of a module its own name, `a::b::name`, and rewrites
//! the module's references to match. Root declarations keep their names.

use crate::ast::{
    Annotation, Block, Expr, ExprKind, FieldDecl, FieldSpec, FnDecl, FormatDecl, GenericParam,
    Item, LayoutField, MatchArm, Stmt, TypeExpr,
};
use std::collections::{BTreeMap, BTreeSet};

/// Names every module has without declaring or importing them.
const BUILTIN: [&str; 4] = ["Some", "None", "Ok", "Err"];
/// Annotations of the language itself.
const BUILTIN_ANNOTATIONS: [&str; 6] = [
    "override",
    "test",
    "deprecated",
    "endian",
    "target",
    "inherited",
];

pub(crate) fn declared_name(item: &mut Item) -> Option<&mut String> {
    Some(match item {
        Item::Format(d) => &mut d.name,
        Item::Fn(d) => &mut d.name,
        Item::Struct(d) => &mut d.name,
        Item::Class(d) => &mut d.name,
        Item::Enum(d) => &mut d.name,
        Item::Interface(d) => &mut d.name,
        Item::Annotation(d) => &mut d.name,
        Item::Impl(_) | Item::Use(..) => return None,
    })
}

/// What a module declares: name to full name, and whether it is `pub`.
pub(crate) type Names = BTreeMap<String, (String, bool)>;

pub(crate) struct Resolver<'a> {
    /// Modules imported whole, by the name `a::b` paths start with.
    pub modules: &'a BTreeMap<String, &'a Names>,
    /// Paths into a module that name nothing it exports.
    pub unknown: Vec<String>,
    /// What each name means in this module: declared here or imported.
    pub names: &'a BTreeMap<String, String>,
    /// Names some module declares, and which.
    pub declared: &'a BTreeMap<String, String>,
    /// Parameters, variables, and type parameters in sight.
    locals: Vec<String>,
    /// Names used without being imported.
    pub missing: BTreeSet<String>,
}

impl<'a> Resolver<'a> {
    pub fn new(
        names: &'a BTreeMap<String, String>,
        declared: &'a BTreeMap<String, String>,
        modules: &'a BTreeMap<String, &'a Names>,
    ) -> Self {
        Self {
            modules,
            unknown: Vec::new(),
            names,
            declared,
            locals: Vec::new(),
            missing: BTreeSet::new(),
        }
    }

    fn name(&mut self, name: &mut String) {
        if self.locals.contains(name) {
            return;
        }
        if let Some(full) = self.names.get(name) {
            name.clone_from(full);
        } else if self.declared.contains_key(name) && !BUILTIN.contains(&name.as_str()) {
            self.missing.insert(name.clone());
        }
    }

    /// `module::name…` becomes the full name followed by the rest.
    fn qualify(&mut self, path: &mut Vec<String>) -> bool {
        let [module, name, ..] = path.as_slice() else {
            return false;
        };
        let Some(names) = self.modules.get(module) else {
            return false;
        };
        match names.get(name) {
            Some((full, true)) => {
                path.splice(0..2, [full.clone()]);
            }
            Some(_) => self
                .unknown
                .push(format!("`{module}::{name}` is private: declare it `pub`")),
            None => self
                .unknown
                .push(format!("`{module}` does not declare `{name}`")),
        }
        true
    }

    fn path(&mut self, path: &mut Vec<String>) {
        if !self.qualify(path)
            && let Some(head) = path.first_mut()
        {
            self.name(head);
        }
    }

    pub fn item(&mut self, item: &mut Item) {
        if let Some(name) = declared_name(item)
            && let Some(full) = self.names.get(name)
        {
            name.clone_from(full);
        }
        match item {
            Item::Format(d) => self.format(d),
            Item::Fn(d) => self.function(d),
            Item::Struct(d) => {
                self.annotations(&mut d.annotations);
                let outer = self.generics(&mut d.generics);
                self.fields(&mut d.fields);
                self.locals.truncate(outer);
            }
            Item::Class(d) => {
                self.annotations(&mut d.annotations);
                let outer = self.generics(&mut d.generics);
                for ty in d.extends.iter_mut().chain(&mut d.implements) {
                    self.ty(ty);
                }
                self.fields(&mut d.fields);
                for m in &mut d.methods {
                    self.function(m);
                }
                self.locals.truncate(outer);
            }
            Item::Enum(d) => {
                self.annotations(&mut d.annotations);
                let outer = self.generics(&mut d.generics);
                for list in &mut d.variant_annotations {
                    self.annotations(list);
                }
                for ty in d.variants.iter_mut().flat_map(|v| &mut v.1) {
                    self.ty(ty);
                }
                self.locals.truncate(outer);
            }
            Item::Interface(d) => {
                self.annotations(&mut d.annotations);
                let outer = self.generics(&mut d.generics);
                for t in &mut d.extends {
                    self.ty(t);
                }
                for m in &mut d.methods {
                    self.function(m);
                }
                self.locals.truncate(outer);
            }
            Item::Impl(d) => {
                let outer = self.generics(&mut d.generics);
                for ty in d.interface.iter_mut().chain([&mut d.target]) {
                    self.ty(ty);
                }
                for m in &mut d.methods {
                    self.function(m);
                }
                self.locals.truncate(outer);
            }
            Item::Annotation(d) => {
                self.annotations(&mut d.annotations);
                d.params.iter_mut().for_each(|p| self.ty(&mut p.ty));
            }
            Item::Use(..) => {}
        }
    }

    /// Brings type parameters into sight; returns where to cut them off.
    fn generics(&mut self, params: &mut [GenericParam]) -> usize {
        let outer = self.locals.len();
        self.locals.extend(params.iter().map(|p| p.name.clone()));
        for bound in params.iter_mut().flat_map(|p| &mut p.bounds) {
            self.ty(bound);
        }
        outer
    }

    fn annotations(&mut self, list: &mut [Annotation]) {
        for a in list {
            if !BUILTIN_ANNOTATIONS.contains(&a.name.as_str()) {
                self.name(&mut a.name);
                // An argument may name a type.
                a.args.iter_mut().for_each(|arg| self.expr(arg));
            }
        }
    }

    fn fields(&mut self, fields: &mut [FieldDecl]) {
        for field in fields {
            self.annotations(&mut field.annotations);
            self.ty(&mut field.ty);
        }
    }

    fn function(&mut self, d: &mut FnDecl) {
        self.annotations(&mut d.annotations);
        let outer = self.generics(&mut d.generics);
        for param in &mut d.params {
            self.annotations(&mut param.annotations);
            self.ty(&mut param.ty);
        }
        self.ty(&mut d.ret);
        for t in &mut d.errors {
            self.ty(t);
        }
        self.locals.push("self".to_owned());
        self.locals.extend(d.params.iter().map(|p| p.name.clone()));
        for c in &mut d.caps {
            self.expr(c);
        }
        if let Some(body) = &mut d.body {
            self.block(body);
        }
        self.locals.truncate(outer);
    }

    /// Expressions in a `format` name its fields; only types and codecs can
    /// name another declaration.
    fn format(&mut self, d: &mut FormatDecl) {
        self.annotations(&mut d.annotations);
        if let Some(base) = &mut d.extends {
            self.name(base);
        }
        if let Some(layout) = &mut d.layout {
            self.layout(&mut layout.fields);
        }
    }

    fn layout(&mut self, fields: &mut [LayoutField]) {
        for field in fields {
            self.annotations(&mut field.annotations);
            self.spec(&mut field.spec);
        }
    }

    fn spec(&mut self, spec: &mut FieldSpec) {
        match spec {
            FieldSpec::Struct { fields } | FieldSpec::Chunk { fields, .. } => self.layout(fields),
            FieldSpec::Typed { ty, .. } => self.ty(ty),
            FieldSpec::Match { arms, .. } => arms.iter_mut().for_each(|a| self.spec(&mut a.1)),
            FieldSpec::Via { input, codec } => {
                self.spec(input);
                self.name(codec);
            }
            FieldSpec::Array { elem, .. } => self.spec(elem),
            FieldSpec::Repeat { inner, .. } => self.spec(inner),
            FieldSpec::Bits { .. } | FieldSpec::Value(_) => {}
        }
    }

    fn ty(&mut self, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Path(path) => {
                if !self.qualify(path)
                    && let [name] = path.as_mut_slice()
                {
                    self.name(name);
                }
            }
            TypeExpr::Generic { path, args } => {
                if !self.qualify(path)
                    && let [name] = path.as_mut_slice()
                {
                    self.name(name);
                }
                for a in args {
                    self.ty(a);
                }
            }
            TypeExpr::Ref { inner, .. } | TypeExpr::Slice(inner) | TypeExpr::Optional(inner) => {
                self.ty(inner);
            }
            TypeExpr::Array { len, elem } => {
                self.expr(len);
                self.ty(elem);
            }
            TypeExpr::Tuple(items) => items.iter_mut().for_each(|t| self.ty(t)),
            TypeExpr::Void => {}
        }
    }

    fn block(&mut self, block: &mut Block) {
        let outer = self.locals.len();
        for s in &mut block.stmts {
            self.stmt(s);
        }
        self.locals.truncate(outer);
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.expr(value);
                self.locals.push(name.clone());
            }
            Stmt::Defer(e) | Stmt::Emit(e) | Stmt::Expr(e) => self.expr(e),
            Stmt::Return(e) => e.iter_mut().for_each(|e| self.expr(e)),
            Stmt::For {
                binding,
                ty,
                iter,
                body,
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.expr(iter);
                self.locals.push(binding.clone());
                self.block(body);
                self.locals.pop();
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.block(other);
                }
            }
            Stmt::Match { scrutinee, arms } => self.arms(scrutinee, arms),
            Stmt::Assign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::Block(block) => self.block(block),
            Stmt::Break | Stmt::Continue => {}
        }
    }

    fn arms(&mut self, scrutinee: &mut Expr, arms: &mut [MatchArm]) {
        self.expr(scrutinee);
        for arm in arms {
            let outer = self.locals.len();
            self.pattern(&mut arm.pattern);
            if let Some(guard) = &mut arm.guard {
                self.expr(guard);
            }
            self.stmt(&mut arm.body);
            self.locals.truncate(outer);
        }
    }

    /// A pattern binds its names; only paths refer to declarations.
    fn pattern(&mut self, pattern: &mut Expr) {
        match &mut pattern.kind {
            ExprKind::Ident(name) => self.locals.push(name.clone()),
            ExprKind::Path(path) => self.path(path),
            ExprKind::Call { callee, args, .. } => {
                if let ExprKind::Path(_) = callee.kind {
                    self.pattern(callee);
                }
                for a in args {
                    self.pattern(a);
                }
            }
            ExprKind::Tuple(items) => items.iter_mut().for_each(|a| self.pattern(a)),
            ExprKind::Binary { left, right, .. } => {
                self.pattern(left);
                self.pattern(right);
            }
            _ => self.expr(pattern),
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            ExprKind::Ident(name) => self.name(name),
            ExprKind::Path(path) => {
                self.path(path);
                // `module::item` names it, as a plain name would.
                if let [name] = path.as_slice() {
                    *expr = Expr::from(ExprKind::Ident(name.clone()));
                }
            }
            ExprKind::Field { target, .. } => self.expr(target),
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => {
                self.expr(callee);
                for t in turbofish {
                    self.ty(t);
                }
                for a in args {
                    self.expr(a);
                }
            }
            ExprKind::Index { target, index } => {
                self.expr(target);
                self.expr(index);
            }
            ExprKind::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            ExprKind::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Try(inner) | ExprKind::Unary { expr: inner, .. } => self.expr(inner),
            ExprKind::As { expr, ty } => {
                self.expr(expr);
                self.ty(ty);
            }
            ExprKind::Tuple(items) | ExprKind::Array(items) => {
                for a in items {
                    self.expr(a);
                }
            }
            ExprKind::StructLit { name, fields } => {
                if let Some(name) = name {
                    let mut path: Vec<String> = name.split("::").map(str::to_owned).collect();
                    self.path(&mut path);
                    *name = path.join("::");
                }
                for (field, value) in fields {
                    if let Some(value) = value {
                        self.expr(value);
                        continue;
                    }
                    // `S { f }` reads `f`, which may be an imported name: the
                    // field keeps its own.
                    let mut read = field.clone();
                    self.name(&mut read);
                    if read != *field {
                        *value = Some(Expr::from(ExprKind::Ident(read)));
                    }
                }
            }
            ExprKind::Match { scrutinee, arms } => self.arms(scrutinee, arms),
            ExprKind::Annotation(a) => self.annotations(std::slice::from_mut(&mut **a)),
            ExprKind::InspectAs { target, format } => {
                self.expr(target);
                self.name(format);
            }
            ExprKind::Inspect { target, clauses } => {
                self.expr(target);
                for format in clauses.iter_mut().filter_map(|c| c.using_format.as_mut()) {
                    self.name(format);
                }
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bytes(_)
            | ExprKind::Bool(_)
            | ExprKind::Wildcard => {}
        }
    }
}
