//! Static semantic checks for `format` declarations, `fn` capabilities, and `!` error propagation.

use lunitte_core::PrimitiveType;
use lunitte_syntax::ast::{
    Block, Expr, FieldSpec, FnDecl, FormatDecl, Item, LayoutField, Program, Stmt, TypeExpr,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Static semantic or type error reported by `lunitte-typecheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeError {
    DuplicateFormat(String),
    DuplicateFunction(String),
    UnknownFormat(String),
    UndefinedIdent(String),
    ImmutableMutation(String),
    MissingCapability { function: String, required: String },
    TryWithoutErrorSpec { function: String },
    InvalidVerifyAlgorithm(String),
    UnknownType(String),
    UnknownField { format: String, name: String },
    NonConstantSignature(String),
    UnsupportedCall(String),
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFormat(name) => write!(f, "duplicate format `{name}`"),
            Self::DuplicateFunction(name) => write!(f, "duplicate function `{name}`"),
            Self::UnknownFormat(name) => write!(f, "unknown format `{name}`"),
            Self::UndefinedIdent(name) => write!(f, "undefined identifier `{name}`"),
            Self::ImmutableMutation(name) => {
                write!(f, "cannot mutate immutable binding `{name}`")
            }
            Self::MissingCapability { function, required } => {
                write!(f, "function `{function}` missing capability `{required}`")
            }
            Self::TryWithoutErrorSpec { function } => {
                write!(
                    f,
                    "`try` used in `{function}`, which does not declare `! Error`"
                )
            }
            Self::InvalidVerifyAlgorithm(alg) => {
                write!(f, "unsupported verify algorithm `{alg}`")
            }
            Self::UnknownType(ty) => write!(f, "unknown layout type `{ty}`"),
            Self::UnknownField { format, name } => {
                write!(f, "format `{format}` has no field `{name}` in scope here")
            }
            Self::NonConstantSignature(format) => write!(
                f,
                "format `{format}`: `sig` takes literal offsets and byte patterns"
            ),
            Self::UnsupportedCall(call) => write!(f, "`{call}` is not supported"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Binding {
    mutable: bool,
}

#[derive(Debug, Default)]
struct FnContext {
    name: String,
    has_error_spec: bool,
    read_caps: BTreeSet<String>,
    write_caps: BTreeSet<String>,
    scopes: Vec<BTreeMap<String, Binding>>,
}

impl FnContext {
    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    fn insert(&mut self, name: String, mutable: bool) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, Binding { mutable });
        }
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }
}

/// Validates all `format` and `fn` declarations in `program`.
pub fn check_program(program: &Program) -> Result<(), Vec<TypeError>> {
    let mut errors = Vec::new();
    let mut formats = BTreeSet::new();
    let mut functions = BTreeSet::new();

    for item in &program.items {
        match item {
            Item::Format(fmt_decl) => {
                if !formats.insert(fmt_decl.name.clone()) {
                    errors.push(TypeError::DuplicateFormat(fmt_decl.name.clone()));
                }
                check_format(fmt_decl, &mut errors);
            }
            Item::Fn(fn_decl) => {
                if !functions.insert(fn_decl.name.clone()) {
                    errors.push(TypeError::DuplicateFunction(fn_decl.name.clone()));
                }
            }
        }
    }

    for item in &program.items {
        if let Item::Fn(fn_decl) = item {
            check_fn(fn_decl, &formats, &mut errors);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Checks layout types, checksum clauses, and that every name refers to an
/// earlier field. Value types are only checked when a file is inspected.
struct FormatCheck<'a> {
    format: &'a str,
    names: Vec<&'a str>,
    errors: &'a mut Vec<TypeError>,
}

fn check_format(fmt_decl: &FormatDecl, errors: &mut Vec<TypeError>) {
    let literal_offset = |o: &Option<Expr>| matches!(o, None | Some(Expr::Int(_)));
    let bad_sig = fmt_decl.sig.as_ref().is_some_and(|sig| {
        !literal_offset(&sig.offset) || !sig.patterns.iter().all(|p| matches!(p, Expr::Bytes(_)))
    });
    let bad_layout = fmt_decl
        .layout
        .as_ref()
        .is_some_and(|l| !literal_offset(&l.offset));
    if bad_sig || bad_layout {
        errors.push(TypeError::NonConstantSignature(fmt_decl.name.clone()));
    }

    let mut check = FormatCheck {
        format: &fmt_decl.name,
        names: Vec::new(),
        errors,
    };
    if let Some(layout) = &fmt_decl.layout {
        check.fields(&layout.fields);
    }
    check.names = vec!["layout"];
    for (_, expr) in &fmt_decl.meta {
        check.expr(expr);
    }
}

impl<'a> FormatCheck<'a> {
    fn fields(&mut self, fields: &'a [LayoutField]) {
        let outer = self.names.len();
        for field in fields {
            if let Some(offset) = &field.offset {
                self.expr(offset);
            }
            self.spec(&field.spec);
            if let Some(expected) = &field.constraint {
                self.expr(expected);
            }
            self.names.push(&field.name);
        }
        for field in fields {
            if let FieldSpec::Typed {
                verify: Some(verify),
                ..
            } = &field.spec
            {
                if verify.algorithm != "CRC32" {
                    self.errors
                        .push(TypeError::InvalidVerifyAlgorithm(verify.algorithm.clone()));
                }
                let covered = match &verify.covers {
                    Expr::Range { start, end, .. } => vec![&**start, &**end],
                    one => vec![one],
                };
                for expr in covered {
                    if !matches!(expr, Expr::Ident(n) if fields.iter().any(|f| &f.name == n)) {
                        self.errors.push(TypeError::UnknownField {
                            format: self.format.to_owned(),
                            name: "covers".to_owned(),
                        });
                    }
                }
            }
        }
        self.names.truncate(outer);
    }

    fn spec(&mut self, spec: &'a FieldSpec) {
        match spec {
            FieldSpec::Chunk { fields, .. } | FieldSpec::Struct { fields } => self.fields(fields),
            FieldSpec::Array { len, elem } => {
                self.expr(len);
                self.spec(elem);
            }
            FieldSpec::Repeat {
                inner,
                binding,
                until,
            } => {
                self.spec(inner);
                let chunk_binding = match &**inner {
                    FieldSpec::Chunk { binding, .. } => binding.as_deref(),
                    _ => None,
                };
                self.names
                    .push(binding.as_deref().or(chunk_binding).unwrap_or("current"));
                self.expr(until);
                self.names.pop();
            }
            FieldSpec::Typed { ty, .. } => {
                let known = matches!(ty, TypeExpr::Path(p)
                    if p.last().is_some_and(|n| PrimitiveType::from_name(n).is_some()));
                if !known {
                    let name = match ty {
                        TypeExpr::Path(p) => p.join("::"),
                        other => format!("{other:?}"),
                    };
                    self.errors.push(TypeError::UnknownType(name));
                }
            }
        }
    }

    /// Only the root of `a.b.c` is resolved here.
    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Ident(name) => {
                if !self.names.contains(&name.as_str()) {
                    self.errors.push(TypeError::UnknownField {
                        format: self.format.to_owned(),
                        name: name.clone(),
                    });
                }
            }
            Expr::Field { target, .. } => self.expr(target),
            Expr::As { expr, .. } => self.expr(expr),
            Expr::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            _ => {}
        }
    }
}

fn check_fn(fn_decl: &FnDecl, formats: &BTreeSet<String>, errors: &mut Vec<TypeError>) {
    let mut ctx = FnContext {
        name: fn_decl.name.clone(),
        has_error_spec: !fn_decl.errors.is_empty(),
        ..FnContext::default()
    };

    for cap in &fn_decl.caps {
        if let Expr::Call { callee, args, .. } = cap
            && let Expr::Path(segs) = callee.as_ref()
            && segs.first().map(String::as_str) == Some("cap")
        {
            let target = args.first().and_then(expr_root_ident).unwrap_or_default();
            match segs.get(1).map(String::as_str) {
                Some("read") => {
                    ctx.read_caps.insert(target);
                }
                Some("write") => {
                    ctx.write_caps.insert(target);
                }
                _ => {}
            }
        }
    }

    ctx.push_scope();
    for param in &fn_decl.params {
        let is_mut = matches!(param.ty, TypeExpr::Ref { mutable: true, .. });
        ctx.insert(param.name.clone(), is_mut);
    }

    check_block(&fn_decl.body, &mut ctx, formats, errors);
    ctx.pop_scope();
}

fn check_block(
    block: &Block,
    ctx: &mut FnContext,
    formats: &BTreeSet<String>,
    errors: &mut Vec<TypeError>,
) {
    ctx.push_scope();
    for stmt in &block.stmts {
        check_stmt(stmt, ctx, formats, errors);
    }
    ctx.pop_scope();
}

fn check_stmt(
    stmt: &Stmt,
    ctx: &mut FnContext,
    formats: &BTreeSet<String>,
    errors: &mut Vec<TypeError>,
) {
    match stmt {
        Stmt::Let {
            mutable,
            name,
            value,
            ..
        } => {
            check_expr(value, ctx, formats, errors);
            ctx.insert(name.clone(), *mutable);
        }
        Stmt::Defer(expr) | Stmt::Emit(expr) | Stmt::Expr(expr) => {
            check_expr(expr, ctx, formats, errors);
        }
        Stmt::Return(Some(expr)) => check_expr(expr, ctx, formats, errors),
        Stmt::Return(None) => {}
        Stmt::For {
            binding,
            iter,
            body,
            ..
        } => {
            check_expr(iter, ctx, formats, errors);
            ctx.push_scope();
            ctx.insert(binding.clone(), false);
            check_block(body, ctx, formats, errors);
            ctx.pop_scope();
        }
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            check_expr(cond, ctx, formats, errors);
            check_block(then_branch, ctx, formats, errors);
            if let Some(eb) = else_branch {
                check_block(eb, ctx, formats, errors);
            }
        }
        Stmt::Match { scrutinee, arms } => {
            check_expr(scrutinee, ctx, formats, errors);
            for arm in arms {
                check_stmt(&arm.body, ctx, formats, errors);
            }
        }
    }
}

fn check_expr(
    expr: &Expr,
    ctx: &mut FnContext,
    formats: &BTreeSet<String>,
    errors: &mut Vec<TypeError>,
) {
    match expr {
        Expr::Try(inner) => {
            if !ctx.has_error_spec {
                errors.push(TypeError::TryWithoutErrorSpec {
                    function: ctx.name.clone(),
                });
            }
            check_expr(inner, ctx, formats, errors);
        }
        Expr::Inspect { target, clauses } => {
            check_expr(target, ctx, formats, errors);
            for clause in clauses {
                if let Some(fmt_name) = &clause.using_format
                    && !formats.contains(fmt_name)
                {
                    errors.push(TypeError::UnknownFormat(fmt_name.clone()));
                }
            }
        }
        Expr::Call { callee, args, .. } => {
            check_call_capabilities(callee, args, ctx, formats, errors);
            check_expr(callee, ctx, formats, errors);
            for arg in args {
                check_expr(arg, ctx, formats, errors);
            }
        }
        Expr::Field { target, .. } => check_expr(target, ctx, formats, errors),
        Expr::Index { target, index } => {
            check_expr(target, ctx, formats, errors);
            check_expr(index, ctx, formats, errors);
        }
        Expr::Range { start, end, .. } => {
            check_expr(start, ctx, formats, errors);
            check_expr(end, ctx, formats, errors);
        }
        Expr::As { expr: inner, .. } => check_expr(inner, ctx, formats, errors),
        Expr::Binary { left, right, .. } => {
            check_expr(left, ctx, formats, errors);
            check_expr(right, ctx, formats, errors);
        }
        Expr::Tuple(items) | Expr::Array(items) => {
            for item in items {
                check_expr(item, ctx, formats, errors);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, val) in fields {
                if let Some(v) = val {
                    check_expr(v, ctx, formats, errors);
                }
            }
        }
        Expr::Ident(name) => {
            if !formats.contains(name) && ctx.lookup(name).is_none() {
                errors.push(TypeError::UndefinedIdent(name.clone()));
            }
        }
        Expr::Int(_)
        | Expr::Str(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::Wildcard
        | Expr::Path(_) => {}
    }
}

fn check_call_capabilities(
    callee: &Expr,
    args: &[Expr],
    ctx: &FnContext,
    formats: &BTreeSet<String>,
    errors: &mut Vec<TypeError>,
) {
    if let Expr::Path(segs) = callee
        && let (Some(ns), Some(method)) = (
            segs.first().map(String::as_str),
            segs.get(1).map(String::as_str),
        )
        && matches!(ns, "File" | "Directory" | "Archive")
    {
        if method != "open" {
            errors.push(TypeError::UnsupportedCall(format!("{ns}::{method}")));
            return;
        }
        let target = args.first().and_then(expr_root_ident).unwrap_or_default();
        if !ctx.read_caps.contains(&target) {
            errors.push(TypeError::MissingCapability {
                function: ctx.name.clone(),
                required: format!("cap::read({target})"),
            });
        }
        let is_rw = args.get(1).is_some_and(
            |a| matches!(a, Expr::Path(p) if p.last().map(String::as_str) == Some("ReadWrite")),
        );
        if is_rw && !ctx.write_caps.contains(&target) {
            errors.push(TypeError::MissingCapability {
                function: ctx.name.clone(),
                required: format!("cap::write({target})"),
            });
        }
    }

    if let Expr::Field { target, field } = callee {
        if matches!(field.as_str(), "write_all_at" | "flush")
            && let Some(ident) = expr_root_ident(target)
            && let Some(binding) = ctx.lookup(&ident)
            && !binding.mutable
        {
            errors.push(TypeError::ImmutableMutation(ident));
        }

        if field == "matches"
            && let Some(Expr::Ident(fmt_name)) = args.first()
            && !formats.contains(fmt_name)
        {
            errors.push(TypeError::UnknownFormat(fmt_name.clone()));
        }
    }
}

fn expr_root_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name) => Some(name.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunitte_syntax::{lex, parse};

    #[test]
    fn typechecks_example_baseline_cleanly() {
        let src = include_str!("../../../example.txt");
        let Ok(tokens) = lex(src) else {
            panic!("example.txt should lex");
        };
        let Ok(program) = parse(&tokens) else {
            panic!("example.txt should parse");
        };
        assert_eq!(check_program(&program), Ok(()));
    }

    #[test]
    fn rejects_read_write_open_without_write_cap() {
        let src = r"
            fn bad(path: Path) -> void ! IoError with cap::read(path) {
                let mut f = try File::open(path, OpenMode::ReadWrite);
                defer f.close();
            }
        ";
        let Ok(tokens) = lex(src) else {
            panic!("should lex");
        };
        let Ok(program) = parse(&tokens) else {
            panic!("should parse");
        };
        let err = check_program(&program);
        assert!(matches!(
            err,
            Err(ref list) if list.contains(&TypeError::MissingCapability {
                function: "bad".to_owned(),
                required: "cap::write(path)".to_owned(),
            })
        ));
    }

    fn errors_of(src: &str) -> Vec<TypeError> {
        let Ok(tokens) = lex(src) else {
            panic!("should lex");
        };
        let Ok(program) = parse(&tokens) else {
            panic!("should parse");
        };
        check_program(&program).err().unwrap_or_default()
    }

    #[test]
    fn rejects_what_the_runtime_cannot_do() {
        let errors = errors_of("fn f(p: Path) -> void ! IoError { try File::create(p); }");
        assert_eq!(
            errors,
            [TypeError::UnsupportedCall("File::create".to_owned())]
        );

        let errors = errors_of("format F { layout { a: u24le, b: [missing]u8 } }");
        assert!(errors.contains(&TypeError::UnknownType("u24le".to_owned())));
        assert!(errors.contains(&TypeError::UnknownField {
            format: "F".to_owned(),
            name: "missing".to_owned(),
        }));
    }

    #[test]
    fn rejects_write_all_at_on_immutable_file() {
        let src = r"
            fn bad(path: Path, data: ByteView) -> void ! IoError with cap::read(path), cap::write(path) {
                let f = try File::open(path, OpenMode::ReadWrite);
                try f.write_all_at(0 as Offset, data);
            }
        ";
        let Ok(tokens) = lex(src) else {
            panic!("should lex");
        };
        let Ok(program) = parse(&tokens) else {
            panic!("should parse");
        };
        let err = check_program(&program);
        assert!(matches!(
            err,
            Err(ref list) if list.contains(&TypeError::ImmutableMutation("f".to_owned()))
        ));
    }
}
