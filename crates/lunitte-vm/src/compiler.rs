//! Lowers a checked program to bytecode, using what the checker inferred.

// Each language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

use crate::bytecode::{Cast, Function, Module, Op, Scalar, TypeInfo};
use crate::value::{I64, IntTy, U8, Value};
use lunitte_syntax::ast::StructDecl;
use lunitte_syntax::ast::{
    BinaryOp, Block, Expr, FieldDecl, FnDecl, Item, MatchArm, Program, Receiver, Stmt, TypeExpr,
    UnaryOp,
};
use lunitte_syntax::{Span, lex, parse};
use lunitte_typecheck::{Facts, PRELUDE, Reflect, Type};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;

/// A construct the runtime cannot execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub module: String,
    pub span: Option<Span>,
    pub message: String,
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

type Result<T = ()> = std::result::Result<T, CompileError>;

#[derive(Clone, Copy)]
struct Local {
    slot: u32,
    /// Lives in a heap cell because `&` is taken of it.
    boxed: bool,
}

type Scopes = Vec<HashMap<String, Local>>;

struct Deferred<'p> {
    expr: &'p Expr,
    scopes: Scopes,
    /// The `PushHandler` to patch.
    handler: usize,
}

struct Loop {
    /// Blocks open outside the loop.
    depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

/// The function being compiled.
#[derive(Default)]
struct Frame<'p> {
    out: Function,
    scopes: Scopes,
    blocks: Vec<Vec<Deferred<'p>>>,
    loops: Vec<Loop>,
    boxed: BTreeSet<String>,
    owner: Option<String>,
    at: Option<Span>,
}

struct Compiler<'p> {
    facts: &'p Facts,
    module: Module,
    functions: HashMap<String, u32>,
    names: HashMap<String, u32>,
    bases: HashMap<String, String>,
    classes: BTreeSet<String>,
    frame: Frame<'p>,
}

struct Pending<'p> {
    decl: &'p FnDecl,
    owner: Option<String>,
    module: String,
}

fn index(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn type_name(ty: &TypeExpr) -> Option<String> {
    match ty {
        TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } => Some(p.join("::")),
        _ => None,
    }
}

/// Whether a value of `ty` must be duplicated when it is bound or stored.
fn by_value(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Named(..)
            | Type::Param(_)
            | Type::Array(_)
            | Type::Slice(_)
            | Type::Tuple(_)
            | Type::Optional(_)
            | Type::Unknown
    )
}

fn is_bytes(ty: &Type) -> bool {
    matches!(ty.peeled(), Type::Slice(t) | Type::Array(t) if **t == Type::Int(Some("u8")))
}

fn int_ty(ty: &Type) -> Option<IntTy> {
    match ty {
        Type::Int(Some(name)) => Some(IntTy::from_name(name)),
        Type::Int(None) => Some(I64),
        Type::Optional(inner) | Type::Ref(_, inner) => int_ty(inner),
        _ => None,
    }
}

fn scalar(ty: &TypeExpr) -> Option<Scalar> {
    let TypeExpr::Path(path) = ty else {
        return None;
    };
    match path.as_slice() {
        [n] if n == "bool" => Some(Scalar::Bool),
        [n] if matches!(
            n.as_str(),
            "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64" | "usize"
        ) =>
        {
            Some(Scalar::Int(IntTy::from_name(n)))
        }
        _ => None,
    }
}

/// The field types of a struct native code can hold in registers.
fn plain(decl: &StructDecl) -> Option<Vec<Scalar>> {
    // A register each, so there is a limit.
    let small = decl.generics.is_empty() && decl.fields.len() <= 16;
    let fields = decl.fields.iter().map(|f| scalar(&f.ty));
    fields.collect::<Option<_>>().filter(|_| small)
}

/// What native code would be handed and give back, if it can hold all of it.
fn scalar_signature(
    decl: &FnDecl,
    owner: Option<&str>,
    module: &Module,
) -> Option<(Vec<Scalar>, Scalar)> {
    let structure = |name: &str| {
        let id = *module.type_ids.get(name)?;
        module.types[id as usize].plain.as_ref()?;
        Some(Scalar::Struct(id))
    };
    let value = |ty: &TypeExpr| match ty {
        TypeExpr::Path(path) if path.len() == 1 && path[0] == "Self" => structure(owner?),
        TypeExpr::Path(path) => scalar(ty).or_else(|| structure(&path.join("::"))),
        _ => None,
    };
    // Bytes only come in: native code reads the caller's and never changes them.
    let param = |ty: &TypeExpr| match ty {
        TypeExpr::Slice(of) if scalar(of) == Some(Scalar::Int(U8)) => Some(Scalar::Bytes),
        other => value(other),
    };
    let ret = match &decl.ret {
        TypeExpr::Void => Some(Scalar::Void),
        other => value(other),
    };
    let receiver = match decl.receiver {
        Some(_) => Some(structure(owner?)),
        None => None,
    };
    let params = receiver
        .into_iter()
        .chain(decl.params.iter().map(|p| param(&p.ty)))
        .collect::<Option<_>>()?;
    let plain = decl.generics.is_empty() && decl.errors.is_empty() && decl.caps.is_empty();
    plain.then_some((params, ret?))
}

/// Names that appear under `&` anywhere in `block`.
fn borrowed(block: &Block, facts: &Facts, out: &mut BTreeSet<String>) {
    fn expr(e: &Expr, facts: &Facts, out: &mut BTreeSet<String>) {
        match e {
            Expr::Unary {
                op: UnaryOp::Ref | UnaryOp::RefMut,
                expr: inner,
            } => {
                // `&buf[i]` refers into the variable that holds the bytes.
                let place = match &**inner {
                    Expr::Index { target, .. } if is_bytes(facts.ty(target)) => &**target,
                    other => other,
                };
                if let Expr::Ident(name) = place {
                    out.insert(name.clone());
                }
                expr(inner, facts, out);
            }
            Expr::Unary { expr: inner, .. }
            | Expr::Try(inner)
            | Expr::As { expr: inner, .. }
            | Expr::Field { target: inner, .. }
            | Expr::InspectAs { target: inner, .. }
            | Expr::Inspect { target: inner, .. } => expr(inner, facts, out),
            Expr::Call { callee, args, .. } => {
                expr(callee, facts, out);
                for a in args {
                    expr(a, facts, out);
                }
            }
            Expr::Index { target, index } => {
                expr(target, facts, out);
                expr(index, facts, out);
            }
            Expr::Range { start, end, .. } => {
                expr(start, facts, out);
                expr(end, facts, out);
            }
            Expr::Binary { left, right, .. } => {
                expr(left, facts, out);
                expr(right, facts, out);
            }
            Expr::Tuple(items) | Expr::Array(items) => {
                for a in items {
                    expr(a, facts, out);
                }
            }
            Expr::StructLit { fields, .. } => {
                fields
                    .iter()
                    .filter_map(|f| f.1.as_ref())
                    .for_each(|a| expr(a, facts, out));
            }
            _ => {}
        }
    }
    fn stmt(s: &Stmt, facts: &Facts, out: &mut BTreeSet<String>) {
        match s {
            Stmt::Let { value: e, .. }
            | Stmt::Defer(e)
            | Stmt::Return(Some(e))
            | Stmt::Emit(e)
            | Stmt::Expr(e) => expr(e, facts, out),
            Stmt::Assign { target, value } => {
                expr(target, facts, out);
                expr(value, facts, out);
            }
            Stmt::For { iter, body, .. } => {
                expr(iter, facts, out);
                borrowed(body, facts, out);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                expr(cond, facts, out);
                borrowed(then_branch, facts, out);
                if let Some(b) = else_branch {
                    borrowed(b, facts, out);
                }
            }
            Stmt::Match { scrutinee, arms } => {
                expr(scrutinee, facts, out);
                for a in arms {
                    stmt(&a.body, facts, out);
                }
            }
            Stmt::While { cond, body } => {
                expr(cond, facts, out);
                borrowed(body, facts, out);
            }
            Stmt::Block(b) => borrowed(b, facts, out),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        }
    }
    for s in &block.stmts {
        stmt(s, facts, out);
    }
}

fn wire_len(wire: &TypeExpr) -> Option<&Expr> {
    match wire {
        TypeExpr::Array { len, .. } => Some(len),
        _ => None,
    }
}

/// Compiles `program`, which must be the one `facts` was computed from.
pub fn compile(program: &Program, facts: &Facts) -> Result<Module> {
    let std = lex(PRELUDE)
        .ok()
        .and_then(|t| parse(&t).ok())
        .ok_or_else(|| CompileError {
            module: "std".to_owned(),
            span: None,
            message: "the standard library does not parse".to_owned(),
        })?;
    let mut c = Compiler {
        facts,
        module: Module::default(),
        functions: HashMap::new(),
        names: HashMap::new(),
        bases: HashMap::new(),
        classes: BTreeSet::new(),
        frame: Frame::default(),
    };

    // `Result` is type 0 (`RESULT`).
    c.declare_type("Result", &[], &["Ok", "Err"]);
    for item in std.items.iter().chain(&program.items) {
        if let Item::Enum(e) = item {
            let variants: Vec<&str> = e.variants.iter().map(|v| v.0.as_str()).collect();
            c.declare_type(&e.name, &[], &variants);
        }
    }

    let mut classes = BTreeMap::new();
    for item in &program.items {
        match item {
            Item::Format(f) => {
                c.module.format_names.push(f.name.clone());
                c.module.formats.register(f.clone());
            }
            Item::Struct(d) => {
                c.declare_type(&d.name, &d.fields, &[]);
                let id = c.module.type_ids[&d.name];
                c.module.types[id as usize].plain = plain(d);
            }
            Item::Annotation(d) => {
                c.declare_type(&d.name, &[], &[]);
                let id = c.module.type_ids[&d.name];
                c.module.types[id as usize].fields =
                    d.params.iter().map(|p| Rc::from(p.name.as_str())).collect();
            }
            Item::Class(d) => {
                classes.insert(d.name.clone(), d);
                c.classes.insert(d.name.clone());
                if let Some(base) = d.extends.as_ref().and_then(type_name) {
                    c.bases.insert(d.name.clone(), base);
                }
                c.declare_type(&d.name, &[], &[]);
            }
            _ => {}
        }
    }
    let names: Vec<&String> = classes.keys().collect();
    for name in names {
        let mut fields: Vec<Rc<str>> = Vec::new();
        for class in c.chain(name).iter().rev() {
            if let Some(d) = classes.get(class) {
                fields.extend(d.fields.iter().map(|f| Rc::from(f.name.as_str())));
            }
        }
        let id = c.module.type_ids[name];
        c.module.types[id as usize].fields = fields;
    }

    // Number every function before compiling any, so calls can be forward.
    let mut pending: Vec<Pending<'_>> = Vec::new();
    // `(type, method, function)` for `class` and `impl` methods.
    let mut own: Vec<(String, String, u32)> = Vec::new();
    let mut defaults: HashMap<String, Vec<(String, u32)>> = HashMap::new();
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    for (item, module) in program.items.iter().zip(&program.modules) {
        let (owner, methods): (Option<String>, Vec<&FnDecl>) = match item {
            Item::Fn(d) => (None, vec![d]),
            Item::Class(d) => {
                parents
                    .entry(d.name.clone())
                    .or_default()
                    .extend(d.implements.iter().filter_map(type_name));
                (Some(d.name.clone()), d.methods.iter().collect())
            }
            Item::Interface(d) => {
                parents
                    .entry(d.name.clone())
                    .or_default()
                    .extend(d.extends.iter().filter_map(type_name));
                (Some(d.name.clone()), d.methods.iter().collect())
            }
            Item::Impl(d) => {
                let Some(target) = type_name(&d.target) else {
                    continue;
                };
                if let Some(i) = d.interface.as_ref().and_then(type_name) {
                    parents.entry(target.clone()).or_default().push(i);
                }
                (Some(target), d.methods.iter().collect())
            }
            _ => continue,
        };
        let interface = matches!(item, Item::Interface(_));
        for decl in methods {
            if decl.body.is_none() {
                continue;
            }
            let id = index(pending.len());
            match &owner {
                None => {
                    c.functions.insert(decl.name.clone(), id);
                }
                Some(o) if interface => defaults
                    .entry(o.clone())
                    .or_default()
                    .push((decl.name.clone(), id)),
                Some(o) => own.push((o.clone(), decl.name.clone(), id)),
            }
            pending.push(Pending {
                decl,
                owner: owner.clone(),
                module: module.clone(),
            });
        }
    }

    // Own and inherited methods win over interface defaults.
    let types: Vec<String> = c.module.type_ids.keys().cloned().collect();
    for name in &types {
        let chain = c.chain(name);
        let mut table: HashMap<Rc<str>, u32> = HashMap::new();
        for class in &chain {
            for (owner, method, id) in &own {
                if owner == class {
                    table.entry(Rc::from(method.as_str())).or_insert(*id);
                }
            }
        }
        let mut queue: Vec<String> = chain
            .iter()
            .flat_map(|t| parents.get(t).cloned().unwrap_or_default())
            .collect();
        let mut at = 0;
        while at < queue.len() {
            let interface = queue[at].clone();
            for (method, id) in defaults.get(&interface).into_iter().flatten() {
                table.entry(Rc::from(method.as_str())).or_insert(*id);
            }
            for parent in parents.get(&interface).into_iter().flatten() {
                if !queue.contains(parent) {
                    queue.push(parent.clone());
                }
            }
            at += 1;
        }
        let id = c.module.type_ids[name];
        c.module.types[id as usize].methods = table;
    }

    for p in &pending {
        let mut function = c.function(p)?;
        crate::fuse::fuse(&mut function);
        c.module.functions.push(function);
    }
    c.module.main = c.functions.get("main").copied();
    c.grants(program)?;
    // Every name a call can use is known once all the code is compiled.
    for ty in &mut c.module.types {
        ty.vtable = c
            .module
            .names
            .iter()
            .map(|name| ty.methods.get(&**name).copied().unwrap_or(u32::MAX))
            .collect();
    }
    Ok(c.module)
}

impl<'p> Compiler<'p> {
    fn declare_type(&mut self, name: &str, fields: &[FieldDecl], variants: &[&str]) {
        let id = index(self.module.types.len());
        self.module.types.push(TypeInfo {
            name: Rc::from(name),
            fields: fields.iter().map(|f| Rc::from(f.name.as_str())).collect(),
            variants: variants.iter().map(|v| Rc::from(*v)).collect(),
            methods: HashMap::new(),
            vtable: Vec::new(),
            plain: None,
        });
        self.module.type_ids.insert(name.to_owned(), id);
    }

    /// The class and then its bases.
    fn chain(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_owned()];
        while let Some(base) = out.last().and_then(|n| self.bases.get(n)) {
            if out.contains(base) {
                break;
            }
            out.push(base.clone());
        }
        out
    }

    /// What `main` declares it may touch.
    fn grants(&mut self, program: &Program) -> Result {
        let main = program.items.iter().find_map(|i| match i {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        });
        let Some(main) = main else {
            return Ok(());
        };
        let args = matches!(main.params.as_slice(), [p]
            if matches!(&p.ty, TypeExpr::Slice(t) if type_name(t).as_deref() == Some("Path")));
        if !(main.params.is_empty() || args) {
            return Err(self.error("`main` takes nothing or `args: []Path`"));
        }
        for cap in &main.caps {
            let Expr::Call {
                callee,
                args: target,
                ..
            } = cap
            else {
                continue;
            };
            let write =
                matches!(&**callee, Expr::Path(p) if p.last().is_some_and(|m| m == "write"));
            let grant = match target.first() {
                Some(Expr::Ident(_)) => None,
                Some(Expr::Index { index, .. }) => match &**index {
                    Expr::Int(i) => usize::try_from(*i).ok(),
                    _ => return Err(self.error("`main` capabilities name `args` or `args[n]`")),
                },
                _ => return Err(self.error("`main` capabilities name `args` or `args[n]`")),
            };
            self.module.grants.push((write, grant));
        }
        Ok(())
    }

    fn error(&self, message: impl Into<String>) -> CompileError {
        CompileError {
            module: self.frame.out.module.clone(),
            span: self.frame.at,
            message: message.into(),
        }
    }

    fn emit(&mut self, op: Op) -> usize {
        self.frame.out.code.push(op);
        self.frame.out.code.len() - 1
    }

    fn here(&self) -> u32 {
        index(self.frame.out.code.len())
    }

    /// Points the jump at `at` to the next instruction.
    fn patch(&mut self, at: usize) {
        let to = self.here();
        match &mut self.frame.out.code[at] {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::PushHandler(t) | Op::Next { exit: t, .. } => {
                *t = to;
            }
            _ => {}
        }
    }

    fn name(&mut self, name: &str) -> u32 {
        if let Some(id) = self.names.get(name) {
            return *id;
        }
        let id = index(self.module.names.len());
        self.module.names.push(Rc::from(name));
        self.names.insert(name.to_owned(), id);
        id
    }

    fn constant(&mut self, value: Value) {
        let found = self.module.consts.iter().position(|c| *c == value);
        let id = found.unwrap_or_else(|| {
            self.module.consts.push(value);
            self.module.consts.len() - 1
        });
        self.emit(Op::Const(index(id)));
    }

    fn static_type(&mut self, ty: Type) -> u32 {
        self.module.statics.push(ty);
        index(self.module.statics.len() - 1)
    }

    fn slot(&mut self) -> u32 {
        let slot = self.frame.out.locals;
        self.frame.out.locals += 1;
        slot
    }

    fn local(&self, name: &str) -> Option<Local> {
        self.frame
            .scopes
            .iter()
            .rev()
            .find_map(|s| s.get(name).copied())
    }

    /// Introduces `name`, taking its value from the top of the stack.
    fn bind(&mut self, name: &str) {
        let slot = self.slot();
        let boxed = self.frame.boxed.contains(name);
        self.emit(if boxed {
            Op::NewCell(slot)
        } else {
            Op::Store(slot)
        });
        if let Some(scope) = self.frame.scopes.last_mut() {
            scope.insert(name.to_owned(), Local { slot, boxed });
        }
    }

    fn load(&mut self, local: Local) {
        self.emit(if local.boxed {
            Op::LoadCell(local.slot)
        } else {
            Op::Load(local.slot)
        });
    }

    /// Stores the top of the stack in a temporary.
    fn stash(&mut self) -> u32 {
        let slot = self.slot();
        self.emit(Op::Store(slot));
        slot
    }

    fn function(&mut self, p: &Pending<'p>) -> Result<Function> {
        let decl = p.decl;
        let name = p
            .owner
            .as_ref()
            .map_or_else(|| decl.name.clone(), |o| format!("{o}::{}", decl.name));
        let mut frame = Frame {
            out: Function {
                name,
                module: p.module.clone(),
                scalar: scalar_signature(decl, p.owner.as_deref(), &self.module),
                receiver: decl.receiver,
                copies_self: decl.receiver == Some(Receiver::Value),
                ..Function::default()
            },
            scopes: vec![HashMap::new()],
            owner: p.owner.clone(),
            at: Some(decl.span),
            ..Frame::default()
        };
        frame.out.spans.push((0, decl.span));
        let Some(body) = &decl.body else {
            return Ok(frame.out);
        };
        borrowed(body, self.facts, &mut frame.boxed);
        self.frame = frame;

        let params = decl
            .receiver
            .map(|_| "self")
            .into_iter()
            .chain(decl.params.iter().map(|p| p.name.as_str()));
        let params: Vec<&str> = params.collect();
        self.frame.out.params = index(params.len());
        self.frame.out.locals = index(params.len());
        for (slot, name) in params.iter().enumerate() {
            let slot = index(slot);
            let boxed = self.frame.boxed.contains(*name);
            if boxed {
                self.emit(Op::Load(slot));
                self.emit(Op::NewCell(slot));
            }
            if let Some(scope) = self.frame.scopes.last_mut() {
                scope.insert((*name).to_owned(), Local { slot, boxed });
            }
        }
        self.block(body)?;
        self.constant(Value::Void);
        self.emit(Op::Return);
        Ok(std::mem::take(&mut self.frame.out))
    }

    fn block(&mut self, block: &'p Block) -> Result {
        self.frame.scopes.push(HashMap::new());
        self.frame.blocks.push(Vec::new());
        let outer = self.frame.at;
        for (i, stmt) in block.stmts.iter().enumerate() {
            if let Some(span) = block.spans.get(i) {
                self.frame.at = Some(*span);
                let here = self.here();
                self.frame.out.spans.push((here, *span));
            }
            self.stmt(stmt)?;
        }
        self.frame.at = outer;
        self.close_scope()
    }

    /// Runs the `defer`s of the innermost scope and drops it.
    fn close_scope(&mut self) -> Result {
        let depth = self.frame.blocks.len() - 1;
        self.run_defers(depth)?;
        let defers = self.frame.blocks.pop().unwrap_or_default();
        if !defers.is_empty() {
            // The same deferred calls again, reached while an error unwinds.
            let done = self.emit(Op::Jump(0));
            for d in defers.iter().rev() {
                self.patch(d.handler);
                self.deferred(d)?;
                self.emit(Op::Rethrow);
            }
            self.patch(done);
        }
        self.frame.scopes.pop();
        Ok(())
    }

    fn deferred(&mut self, d: &Deferred<'p>) -> Result {
        let scopes = std::mem::replace(&mut self.frame.scopes, d.scopes.clone());
        self.expr(d.expr)?;
        self.emit(Op::Pop);
        self.frame.scopes = scopes;
        Ok(())
    }

    /// Runs, innermost first, the `defer`s of blocks deeper than `depth`.
    fn run_defers(&mut self, depth: usize) -> Result {
        for block in (depth..self.frame.blocks.len()).rev() {
            let defers = std::mem::take(&mut self.frame.blocks[block]);
            for d in defers.iter().rev() {
                self.emit(Op::PopHandler);
                self.deferred(d)?;
            }
            self.frame.blocks[block] = defers;
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &'p Stmt) -> Result {
        match stmt {
            Stmt::Let { name, value, .. } => {
                self.value(value)?;
                self.bind(name);
            }
            Stmt::Assign { target, value } if self.facts.writes_through(target) => {
                // The reference itself, not what it refers to.
                self.node(target, false)?;
                self.value(value)?;
                self.emit(Op::StoreRef);
            }
            Stmt::Assign { target, value } => {
                self.value(value)?;
                if let Expr::Index {
                    target: list,
                    index: at,
                } = target
                    && let Expr::Ident(name) = &**list
                    && let Some(local) = self.local(name)
                    && !local.boxed
                {
                    self.expr(at)?;
                    self.emit(Op::SetLocal(local.slot));
                    return Ok(());
                }
                // A local takes the value as it is; other places evaluate
                // their own operands first.
                if let Expr::Ident(name) = target
                    && let Some(local) = self.local(name)
                {
                    self.emit(if local.boxed {
                        Op::StoreCell(local.slot)
                    } else {
                        Op::Store(local.slot)
                    });
                } else {
                    let source = self.stash();
                    self.store(target, source)?;
                }
            }
            Stmt::Defer(expr) => {
                let handler = self.emit(Op::PushHandler(0));
                let scopes = self.frame.scopes.clone();
                if let Some(block) = self.frame.blocks.last_mut() {
                    block.push(Deferred {
                        expr,
                        scopes,
                        handler,
                    });
                }
            }
            Stmt::Expr(expr) => {
                self.expr(expr)?;
                self.emit(Op::Pop);
            }
            Stmt::Emit(expr) => {
                self.expr(expr)?;
                self.emit(Op::Emit);
            }
            Stmt::Return(value) => self.ret(value.as_ref())?,
            Stmt::Block(block) => self.block(block)?,
            Stmt::Break | Stmt::Continue => {
                let Some(depth) = self.frame.loops.last().map(|l| l.depth) else {
                    return Err(self.error("`break` outside a loop"));
                };
                self.run_defers(depth)?;
                let jump = self.emit(Op::Jump(0));
                if let Some(l) = self.frame.loops.last_mut() {
                    if *stmt == Stmt::Break {
                        l.breaks.push(jump);
                    } else {
                        l.continues.push(jump);
                    }
                }
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond)?;
                let skip = self.emit(Op::JumpIfFalse(0));
                self.block(then_branch)?;
                if let Some(other) = else_branch {
                    let done = self.emit(Op::Jump(0));
                    self.patch(skip);
                    self.block(other)?;
                    self.patch(done);
                } else {
                    self.patch(skip);
                }
            }
            Stmt::While { cond, body } => {
                let top = self.here();
                self.expr(cond)?;
                let exit = self.emit(Op::JumpIfFalse(0));
                let l = self.loop_body(body)?;
                for at in l.continues {
                    self.patch_to(at, top);
                }
                self.emit(Op::Jump(top));
                self.patch(exit);
                for at in l.breaks {
                    self.patch(at);
                }
            }
            Stmt::For {
                binding,
                iter,
                body,
                ..
            } => self.for_loop(binding, iter, body)?,
            Stmt::Match { scrutinee, arms } => self.match_stmt(scrutinee, arms)?,
        }
        Ok(())
    }

    fn patch_to(&mut self, at: usize, to: u32) {
        if let Op::Jump(t) = &mut self.frame.out.code[at] {
            *t = to;
        }
    }

    fn loop_body(&mut self, body: &'p Block) -> Result<Loop> {
        self.frame.loops.push(Loop {
            depth: self.frame.blocks.len(),
            breaks: Vec::new(),
            continues: Vec::new(),
        });
        self.block(body)?;
        self.frame
            .loops
            .pop()
            .ok_or_else(|| self.error("loop stack"))
    }

    fn for_loop(&mut self, binding: &str, iter: &'p Expr, body: &'p Block) -> Result {
        let inner = match iter {
            Expr::Try(inner) => &**inner,
            other => other,
        };
        if let Expr::Range {
            start,
            end,
            inclusive,
        } = inner
        {
            return self.for_range(binding, start, end, *inclusive, body);
        }
        self.expr(iter)?;
        let source = self.stash();
        self.constant(Value::u64(0));
        let position = self.stash();
        let top = self.here();
        let next = self.emit(Op::Next {
            source,
            index: position,
            exit: 0,
        });
        self.emit(Op::Copy);
        self.frame.scopes.push(HashMap::new());
        self.bind(binding);
        let l = self.loop_body(body)?;
        self.frame.scopes.pop();
        for at in l.continues {
            self.patch_to(at, top);
        }
        self.emit(Op::Jump(top));
        self.patch(next);
        for at in l.breaks {
            self.patch(at);
        }
        Ok(())
    }

    fn for_range(
        &mut self,
        binding: &str,
        start: &'p Expr,
        end: &'p Expr,
        inclusive: bool,
        body: &'p Block,
    ) -> Result {
        // The typed bound decides the width; literals follow it.
        let ty = match self.facts.ty(end) {
            Type::Int(None) => self.facts.ty(start),
            typed => typed,
        };
        let ty = int_ty(ty).unwrap_or(I64);
        self.expr(start)?;
        self.emit(Op::Cast(Cast::Int(ty)));
        let current = self.stash();
        self.expr(end)?;
        self.emit(Op::Cast(Cast::Int(ty)));
        let limit = self.stash();

        let top = self.here();
        self.emit(Op::Load(current));
        self.emit(Op::Load(limit));
        self.emit(Op::Binary(if inclusive {
            BinaryOp::Le
        } else {
            BinaryOp::Lt
        }));
        let exit = self.emit(Op::JumpIfFalse(0));
        self.frame.scopes.push(HashMap::new());
        // The binding cannot be assigned, so unless `&` is taken of it the
        // counter itself can be it.
        if self.frame.boxed.contains(binding) {
            self.emit(Op::Load(current));
            self.bind(binding);
        } else if let Some(scope) = self.frame.scopes.last_mut() {
            let counter = Local {
                slot: current,
                boxed: false,
            };
            scope.insert(binding.to_owned(), counter);
        }
        let l = self.loop_body(body)?;
        self.frame.scopes.pop();

        let step = self.here();
        for at in l.continues {
            self.patch_to(at, step);
        }
        // Stop before stepping past the last value of an inclusive range.
        let last = inclusive.then(|| {
            self.emit(Op::Load(current));
            self.emit(Op::Load(limit));
            self.emit(Op::Binary(BinaryOp::Ne));
            self.emit(Op::JumpIfFalse(0))
        });
        self.emit(Op::Load(current));
        self.constant(Value::int(1, ty));
        self.emit(Op::Binary(BinaryOp::Add));
        self.emit(Op::Store(current));
        self.emit(Op::Jump(top));
        self.patch(exit);
        if let Some(last) = last {
            self.patch(last);
        }
        for at in l.breaks {
            self.patch(at);
        }
        Ok(())
    }

    fn ret(&mut self, value: Option<&'p Expr>) -> Result {
        let mut failing = false;
        match value {
            Some(Expr::Call { callee, args, .. })
                if matches!(&**callee, Expr::Ident(n) if n == "Ok" || n == "Err")
                    && args.len() == 1 =>
            {
                failing = matches!(&**callee, Expr::Ident(n) if n == "Err");
                self.value(&args[0])?;
            }
            Some(expr) => self.value(expr)?,
            None => self.constant(Value::Void),
        }
        self.run_defers(0)?;
        self.emit(if failing { Op::Raise } else { Op::Return });
        Ok(())
    }

    fn match_stmt(&mut self, scrutinee: &'p Expr, arms: &'p [MatchArm]) -> Result {
        self.expr(scrutinee)?;
        let value = self.stash();
        let mut done = Vec::new();
        for arm in arms {
            self.frame.scopes.push(HashMap::new());
            self.frame.blocks.push(Vec::new());
            let mut fails = Vec::new();
            self.pattern(&arm.pattern, value, &mut fails)?;
            self.stmt(&arm.body)?;
            self.close_scope()?;
            done.push(self.emit(Op::Jump(0)));
            for at in fails {
                self.patch(at);
            }
        }
        self.emit(Op::Unreachable);
        for at in done {
            self.patch(at);
        }
        Ok(())
    }

    /// Tests the value in `slot`, jumping to a `fails` target if it differs.
    fn pattern(&mut self, pattern: &'p Expr, slot: u32, fails: &mut Vec<usize>) -> Result {
        let (name, owner, args): (&str, Option<&str>, &'p [Expr]) = match pattern {
            Expr::Wildcard => return Ok(()),
            Expr::Ident(n) if self.facts.binds(pattern) => {
                self.emit(Op::Load(slot));
                self.emit(Op::Copy);
                self.bind(n);
                return Ok(());
            }
            Expr::Bool(_) | Expr::Int(_) | Expr::Str(_) | Expr::Bytes(_) => {
                self.emit(Op::Load(slot));
                self.expr(pattern)?;
                self.emit(Op::Binary(BinaryOp::Eq));
                fails.push(self.emit(Op::JumpIfFalse(0)));
                return Ok(());
            }
            Expr::Tuple(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.emit(Op::Load(slot));
                    self.emit(Op::TupleGet(index(i)));
                    let part = self.stash();
                    self.pattern(item, part, fails)?;
                }
                return Ok(());
            }
            Expr::Ident(n) => (n, None, &[]),
            Expr::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), &[]),
            Expr::Call { callee, args, .. } => match &**callee {
                Expr::Ident(n) => (n, None, args),
                Expr::Path(p) if p.len() == 2 => (&p[1], Some(&p[0]), args),
                _ => return Err(self.error("unsupported pattern")),
            },
            _ => return Err(self.error("unsupported pattern")),
        };
        self.emit(Op::Load(slot));
        match name {
            "Some" => {
                self.emit(Op::IsSome);
                fails.push(self.emit(Op::JumpIfFalse(0)));
            }
            "None" => {
                self.emit(Op::IsSome);
                self.emit(Op::Not);
                fails.push(self.emit(Op::JumpIfFalse(0)));
            }
            _ => {
                let ty = owner.and_then(|o| self.module.type_ids.get(o).copied());
                let name = self.name(name);
                self.emit(Op::IsVariant { ty, name });
                fails.push(self.emit(Op::JumpIfFalse(0)));
            }
        }
        for (i, sub) in args.iter().enumerate() {
            self.emit(Op::Load(slot));
            self.emit(if name == "Some" {
                Op::Unwrap
            } else {
                Op::Payload(index(i))
            });
            let part = self.stash();
            self.pattern(sub, part, fails)?;
        }
        Ok(())
    }

    /// Where `field` of a value of type `owner` lives: by index or by name.
    fn field_index(&self, owner: &Type, field: &str) -> Option<u32> {
        let Type::Named(name, _) = owner.peeled() else {
            return None;
        };
        let id = *self.module.type_ids.get(name)?;
        let at = self.module.types[id as usize]
            .fields
            .iter()
            .position(|f| &**f == field)?;
        Some(index(at))
    }

    /// Loads a container so it can be changed: byte strings are moved out.
    fn take(&mut self, target: &'p Expr) -> Result {
        if !is_bytes(self.facts.ty(target)) {
            return self.expr(target);
        }
        match target {
            Expr::Ident(name) => {
                let local = self
                    .local(name)
                    .ok_or_else(|| self.error(format!("unknown `{name}`")))?;
                // A reference stays where it is and is changed through.
                let by_ref = matches!(self.facts.ty(target), Type::Ref(..));
                self.emit(match (local.boxed, by_ref) {
                    (true, false) => Op::TakeCell(local.slot),
                    (false, false) => Op::Take(local.slot),
                    (true, true) => Op::LoadCell(local.slot),
                    (false, true) => Op::Load(local.slot),
                });
                Ok(())
            }
            Expr::Field {
                target: owner,
                field,
            } if self.field_index(self.facts.ty(owner), field).is_some() => {
                let at = self.field_index(self.facts.ty(owner), field).unwrap_or(0);
                self.expr(owner)?;
                self.emit(Op::TakeField(at));
                Ok(())
            }
            _ => self.expr(target),
        }
    }

    /// `list[i]` when it names bytes held in a list: they are moved out to be
    /// changed, or each change would copy them.
    fn bytes_in_list(&self, place: &'p Expr) -> Option<(&'p Expr, &'p Expr)> {
        let Expr::Index { target, index } = place else {
            return None;
        };
        let ty = self.facts.ty(place);
        (is_bytes(ty) && !matches!(ty, Type::Ref(..)) && !is_bytes(self.facts.ty(target)))
            .then_some((target, index))
    }

    /// Evaluates a list and an index once, into two temporaries.
    fn locate(&mut self, list: &'p Expr, index: &'p Expr) -> Result<(u32, u32)> {
        self.expr(list)?;
        let list = self.stash();
        self.expr(index)?;
        Ok((list, self.stash()))
    }

    fn put_back(&mut self, list: u32, at: u32, value: u32) {
        self.emit(Op::Load(list));
        self.emit(Op::Load(at));
        self.emit(Op::Take(value));
        self.emit(Op::SetIndex);
        self.emit(Op::Pop);
    }

    /// Moves the value in the temporary `source` into the place `target`. A copy
    /// left behind would make the next change to a `[]u8` duplicate it.
    fn store(&mut self, target: &'p Expr, source: u32) -> Result {
        match target {
            Expr::Ident(name) => {
                let local = self
                    .local(name)
                    .ok_or_else(|| self.error(format!("unknown `{name}`")))?;
                self.emit(Op::Take(source));
                self.emit(if local.boxed {
                    Op::StoreCell(local.slot)
                } else {
                    Op::Store(local.slot)
                });
            }
            Expr::Field {
                target: owner,
                field,
            } => {
                self.expr(owner)?;
                self.emit(Op::Take(source));
                if let Some(at) = self.field_index(self.facts.ty(owner), field) {
                    self.emit(Op::SetField(at));
                } else {
                    let name = self.name(field);
                    self.emit(Op::SetNamed(name));
                }
            }
            Expr::Index {
                target: list,
                index: at,
            } => {
                self.expr(at)?;
                let at = self.stash();
                if let Some((container, index)) = self.bytes_in_list(list) {
                    let (container, inner) = self.locate(container, index)?;
                    // Fails before the bytes are moved out of their place.
                    self.emit(Op::Load(container));
                    self.emit(Op::Load(inner));
                    self.emit(Op::Index { catch: false });
                    self.emit(Op::Load(at));
                    self.emit(Op::Index { catch: false });
                    self.emit(Op::Pop);
                    self.emit(Op::Load(container));
                    self.emit(Op::Load(inner));
                    self.emit(Op::TakeIndex);
                    self.emit(Op::Load(at));
                    self.emit(Op::Take(source));
                    self.emit(Op::SetIndex);
                    let changed = self.stash();
                    self.put_back(container, inner, changed);
                    return Ok(());
                }
                if is_bytes(self.facts.ty(list)) {
                    // Fails before the bytes are moved out of their place.
                    self.expr(list)?;
                    self.emit(Op::Load(at));
                    self.emit(Op::Index { catch: false });
                    self.emit(Op::Pop);
                }
                self.take(list)?;
                self.emit(Op::Load(at));
                self.emit(Op::Take(source));
                self.emit(Op::SetIndex);
                // Arrays change in place; byte strings are values to put back.
                if is_bytes(self.facts.ty(list)) {
                    let changed = self.stash();
                    self.store(list, changed)?;
                } else {
                    self.emit(Op::Pop);
                }
            }
            _ => return Err(self.error("cannot assign to this expression")),
        }
        Ok(())
    }

    /// An expression whose result is kept: values are copied out of places.
    fn value(&mut self, expr: &'p Expr) -> Result {
        self.expr(expr)?;
        let place = match expr {
            Expr::Ident(name) => self.local(name).is_some(),
            Expr::Field { .. } | Expr::Index { .. } => true,
            _ => false,
        };
        if place && by_value(self.facts.ty(expr)) {
            self.emit(Op::Copy);
        }
        Ok(())
    }

    /// Leaves the value of `expr` on the stack, converted as its context needs.
    fn expr(&mut self, expr: &'p Expr) -> Result {
        self.node(expr, false)?;
        if self.facts.derefs(expr) {
            self.emit(Op::Deref);
        }
        for _ in 0..self.facts.wraps(expr) {
            self.emit(Op::WrapSome);
        }
        Ok(())
    }

    fn node(&mut self, expr: &'p Expr, tried: bool) -> Result {
        // A call that can fail, not under `try`, yields `Ok` or `Err`.
        let catch = !tried && matches!(self.facts.ty(expr), Type::Fallible(..));
        match expr {
            Expr::Int(v) => {
                let ty = int_ty(self.facts.ty(expr)).unwrap_or(I64);
                let v = i128::from(*v);
                if !ty.fits(v) {
                    return Err(self.error(format!("`{v}` does not fit its type")));
                }
                self.constant(Value::int(v, ty));
            }
            Expr::Float(text) => {
                let mut v: f64 = text
                    .replace('_', "")
                    .parse()
                    .map_err(|_| self.error(format!("bad number `{text}`")))?;
                let single = matches!(self.facts.ty(expr), Type::Float(Some("f32")));
                if single {
                    #[allow(clippy::cast_possible_truncation)]
                    let narrow = v as f32;
                    v = f64::from(narrow);
                }
                if matches!(self.facts.ty(expr), Type::Float(Some("f128"))) {
                    self.constant(Value::Float(v, false));
                    self.emit(Op::Cast(Cast::Quad));
                } else {
                    self.constant(Value::Float(v, single));
                }
            }
            Expr::Str(s) => self.constant(Value::string(s)),
            Expr::Bytes(b) => self.constant(Value::Bytes(Rc::new(b.clone()))),
            Expr::Bool(b) => self.constant(Value::Bool(*b)),
            Expr::Ident(name) => {
                if let Some(local) = self.local(name) {
                    self.load(local);
                } else if name == "None" {
                    self.constant(Value::None);
                } else if self.module.format_names.contains(name) {
                    self.constant(Value::Format(Rc::new(name.clone())));
                } else {
                    return Err(self.error(format!("unknown `{name}`")));
                }
            }
            Expr::Path(path) => {
                let [owner, variant] = path.as_slice() else {
                    return Err(self.error("unknown value"));
                };
                let (ty, v) = self
                    .variant(owner, variant)
                    .ok_or_else(|| self.error(format!("unknown `{owner}::{variant}`")))?;
                self.constant(Value::Tag(ty, v));
            }
            Expr::Field { target, field } => {
                self.expr(target)?;
                if let Some(at) = self.field_index(self.facts.ty(target), field) {
                    self.emit(Op::GetField(at));
                } else {
                    let name = self.name(field);
                    self.emit(Op::GetNamed(name));
                }
            }
            Expr::Call {
                callee,
                turbofish,
                args,
            } => self.call(expr, callee, turbofish, args, catch)?,
            Expr::Index { target, index: at } => {
                self.expr(target)?;
                if let Expr::Range {
                    start,
                    end,
                    inclusive,
                } = &**at
                {
                    self.expr(start)?;
                    self.expr(end)?;
                    self.emit(Op::Slice {
                        inclusive: *inclusive,
                        catch,
                    });
                } else {
                    self.expr(at)?;
                    self.emit(Op::Index { catch });
                }
            }
            Expr::Try(inner) => {
                self.node(inner, true)?;
                if self.facts.derefs(inner) {
                    self.emit(Op::Deref);
                }
            }
            Expr::As { expr: inner, .. } => {
                self.expr(inner)?;
                let cast = match self.facts.ty(expr) {
                    Type::Int(Some(n)) => Cast::Int(IntTy::from_name(n)),
                    Type::Float(Some("f128")) => Cast::Quad,
                    Type::Float(n) => Cast::Float {
                        single: *n == Some("f32"),
                    },
                    other => return Err(self.error(format!("cannot cast to `{other}`"))),
                };
                self.emit(Op::Cast(cast));
            }
            Expr::Unary { op, expr: inner } => match op {
                UnaryOp::Not => {
                    self.expr(inner)?;
                    self.emit(Op::Not);
                }
                UnaryOp::BitNot => {
                    self.expr(inner)?;
                    self.emit(Op::BitNot);
                }
                UnaryOp::Neg => {
                    if let (Expr::Int(v), Some(ty)) = (&**inner, int_ty(self.facts.ty(expr))) {
                        let v = -i128::from(*v);
                        if !ty.fits(v) {
                            return Err(self.error(format!("`{v}` does not fit its type")));
                        }
                        self.constant(Value::int(v, ty));
                    } else {
                        self.expr(inner)?;
                        self.emit(Op::Neg);
                    }
                }
                UnaryOp::Ref | UnaryOp::RefMut => self.reference(inner)?,
            },
            Expr::Binary { op, left, right } => {
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    self.expr(left)?;
                    if *op == BinaryOp::Or {
                        self.emit(Op::Not);
                    }
                    let short = self.emit(Op::JumpIfFalse(0));
                    self.expr(right)?;
                    let done = self.emit(Op::Jump(0));
                    self.patch(short);
                    self.constant(Value::Bool(*op == BinaryOp::Or));
                    self.patch(done);
                } else {
                    self.expr(left)?;
                    self.expr(right)?;
                    self.emit(Op::Binary(*op));
                }
            }
            Expr::Tuple(items) => {
                for item in items {
                    self.value(item)?;
                }
                self.emit(Op::Tuple(index(items.len())));
            }
            Expr::Array(items) => {
                for item in items {
                    self.value(item)?;
                }
                let n = index(items.len());
                let bytes =
                    matches!(self.facts.ty(expr), Type::Array(t) if **t == Type::Int(Some("u8")));
                self.emit(if bytes { Op::Bytes(n) } else { Op::Array(n) });
            }
            Expr::StructLit { name, fields } => self.construct(name.as_deref(), fields)?,
            Expr::Inspect { target, clauses } => {
                self.expr(target)?;
                self.module.clauses.push(clauses.clone());
                let at = index(self.module.clauses.len() - 1);
                self.emit(Op::InspectClauses(at));
            }
            Expr::InspectAs { target, format } => {
                self.expr(target)?;
                let record = match self.facts.ty(expr) {
                    Type::Fallible(ok, _) => (**ok).clone(),
                    other => other.clone(),
                };
                let ty = self.static_type(record);
                let format = self.name(format);
                self.emit(Op::Inspect { format, ty, catch });
            }
            Expr::Wildcard | Expr::Range { .. } => {
                return Err(self.error("this expression is not a value"));
            }
        }
        Ok(())
    }

    fn reference(&mut self, target: &'p Expr) -> Result {
        match target {
            Expr::Ident(name) => {
                let Some(local) = self.local(name) else {
                    return self.expr(target);
                };
                // Objects are already reached through a handle.
                let object = matches!(self.facts.ty(target), Type::Named(..) | Type::Record(_));
                if local.boxed && !object {
                    self.emit(Op::RefCell(local.slot));
                } else {
                    self.load(local);
                }
            }
            Expr::Field {
                target: owner,
                field,
            } => {
                let object = matches!(self.facts.ty(target), Type::Named(..) | Type::Record(_));
                match self.field_index(self.facts.ty(owner), field) {
                    Some(at) if !object => {
                        self.expr(owner)?;
                        self.emit(Op::RefField(at));
                    }
                    _ => self.expr(target)?,
                }
            }
            Expr::Index {
                target: list,
                index: at,
            } => {
                if is_bytes(self.facts.ty(list)) && !matches!(&**at, Expr::Range { .. }) {
                    self.reference(list)?;
                    self.expr(at)?;
                    self.emit(Op::RefByte);
                    return Ok(());
                }
                let object = matches!(self.facts.ty(target), Type::Named(..) | Type::Record(_));
                if object || matches!(&**at, Expr::Range { .. }) {
                    self.expr(target)?;
                } else {
                    self.expr(list)?;
                    self.expr(at)?;
                    self.emit(Op::RefIndex);
                }
            }
            _ => self.expr(target)?,
        }
        Ok(())
    }

    fn variant(&self, owner: &str, variant: &str) -> Option<(u32, u32)> {
        let ty = *self.module.type_ids.get(owner)?;
        let at = self.module.types[ty as usize]
            .variants
            .iter()
            .position(|v| &**v == variant)?;
        Some((ty, index(at)))
    }

    fn construct(&mut self, name: Option<&str>, given: &'p [(String, Option<Expr>)]) -> Result {
        let name = name.ok_or_else(|| self.error("a struct literal needs a type name"))?;
        let ty = *self
            .module
            .type_ids
            .get(name)
            .ok_or_else(|| self.error(format!("unknown type `{name}`")))?;
        let fields = self.module.types[ty as usize].fields.clone();
        // Evaluate in the order written, then lay out in the order declared.
        let mut slots = HashMap::new();
        for (field, value) in given {
            if let Some(value) = value {
                self.value(value)?;
            } else {
                // Shorthand `{ name }` reads the local of the same name.
                let local = self
                    .local(field)
                    .ok_or_else(|| self.error(format!("unknown `{field}`")))?;
                self.load(local);
                self.emit(Op::Copy);
            }
            slots.insert(field.as_str(), self.stash());
        }
        for field in &fields {
            let slot = slots
                .get(&**field)
                .copied()
                .ok_or_else(|| self.error(format!("missing field `{field}`")))?;
            self.emit(Op::Load(slot));
        }
        let count = index(fields.len());
        self.emit(if self.classes.contains(name) {
            Op::Instance(ty, count)
        } else {
            Op::Struct(ty, count)
        });
        Ok(())
    }

    fn args(&mut self, args: &'p [Expr]) -> Result<u32> {
        for arg in args {
            self.value(arg)?;
        }
        Ok(index(args.len()))
    }

    fn call(
        &mut self,
        expr: &'p Expr,
        callee: &'p Expr,
        turbofish: &'p [TypeExpr],
        args: &'p [Expr],
        catch: bool,
    ) -> Result {
        match callee {
            Expr::Ident(name) => match (name.as_str(), args) {
                ("Some", [v]) => {
                    self.value(v)?;
                    self.emit(Op::WrapSome);
                }
                ("assert", [v]) => {
                    self.expr(v)?;
                    self.emit(Op::Assert);
                    self.constant(Value::Void);
                }
                _ => {
                    let function = *self
                        .functions
                        .get(name)
                        .ok_or_else(|| self.error(format!("unknown function `{name}`")))?;
                    let args = self.args(args)?;
                    self.emit(Op::Call {
                        function,
                        args,
                        catch,
                    });
                }
            },
            Expr::Path(path) => {
                let [owner, member] = path.as_slice() else {
                    return Err(self.error("unsupported call"));
                };
                if let Some(found) = args.first().and_then(|a| self.facts.reflection(a)) {
                    self.reflection(owner, found)?;
                    return Ok(());
                }
                if let Some((ty, variant)) = self.variant(owner, member) {
                    let count = self.args(args)?;
                    self.emit(Op::Enum { ty, variant, count });
                    return Ok(());
                }
                let method = self
                    .module
                    .type_ids
                    .get(owner)
                    .and_then(|t| self.module.types[*t as usize].methods.get(member.as_str()))
                    .copied();
                let args = self.args(args)?;
                if let Some(function) = method {
                    self.emit(Op::Call {
                        function,
                        args,
                        catch,
                    });
                } else {
                    let name = self.name(&format!("{owner}::{member}"));
                    self.emit(Op::Static { name, args, catch });
                }
            }
            Expr::Field { target, field } => {
                if **target == Expr::Ident("super".to_owned()) {
                    return self.super_call(field, args, catch);
                }
                if field == "push"
                    && matches!(self.facts.ty(target).peeled(), Type::Slice(_))
                    && let [item] = args
                {
                    return self.push(target, item);
                }
                self.expr(target)?;
                let cursor =
                    matches!(self.facts.ty(target).peeled(), Type::Named(n, _) if n == "Cursor");
                if cursor && (field == "read" || field == "peek") {
                    let wire = turbofish
                        .first()
                        .ok_or_else(|| self.error(format!("use `{field}::<T>()`")))?;
                    self.module.wires.push(wire.clone());
                    let wire = index(self.module.wires.len() - 1);
                    let sized = match wire_len(&self.module.wires[wire as usize]) {
                        Some(Expr::Int(_)) | None => false,
                        // Evaluated from the source, whose facts are known.
                        Some(_) => {
                            if let Some(len) = turbofish.first().and_then(wire_len) {
                                self.expr(len)?;
                            }
                            true
                        }
                    };
                    let read = match self.facts.ty(expr) {
                        Type::Fallible(ok, _) => (**ok).clone(),
                        other => other.clone(),
                    };
                    let ty = self.static_type(read);
                    self.emit(Op::Read {
                        wire,
                        ty,
                        advance: field == "read",
                        sized,
                        catch,
                    });
                    return Ok(());
                }
                let known = match self.facts.ty(target).peeled() {
                    Type::Named(n, _) if !self.classes.contains(n) => self
                        .module
                        .type_ids
                        .get(n)
                        .and_then(|t| self.module.types[*t as usize].methods.get(field.as_str()))
                        .copied(),
                    _ => None,
                };
                let args = self.args(args)?;
                if let Some(function) = known {
                    self.emit(Op::Call {
                        function,
                        args: args + 1,
                        catch,
                    });
                } else {
                    let name = self.name(field);
                    self.emit(Op::Method { name, args, catch });
                }
            }
            _ => return Err(self.error("this expression cannot be called")),
        }
        Ok(())
    }

    /// Builds the constant result of `ann::on` or `ann::members`.
    fn reflection(&mut self, annotation: &str, found: &Reflect) -> Result {
        let ty = *self
            .module
            .type_ids
            .get(annotation)
            .ok_or_else(|| self.error(format!("unknown annotation `{annotation}`")))?;
        match found {
            Reflect::On(None) => self.constant(Value::None),
            Reflect::On(Some(args)) => {
                self.annotation_value(ty, args)?;
                self.emit(Op::WrapSome);
            }
            Reflect::Members(members) => {
                for (name, args) in members {
                    self.constant(Value::string(name));
                    self.annotation_value(ty, args)?;
                    self.emit(Op::Tuple(2));
                }
                self.emit(Op::Array(index(members.len())));
            }
        }
        Ok(())
    }

    fn annotation_value(&mut self, ty: u32, args: &[(Expr, Type)]) -> Result {
        for (arg, expected) in args {
            let value = match (arg, int_ty(expected)) {
                (Expr::Int(v), Some(int)) => Value::int(i128::from(*v), int),
                (Expr::Str(s), _) => Value::string(s),
                (Expr::Bool(b), _) => Value::Bool(*b),
                _ => return Err(self.error("an annotation argument is a literal")),
            };
            self.constant(value);
        }
        self.emit(Op::Struct(ty, index(args.len())));
        Ok(())
    }

    /// `list.push(item)`: taken out of its place, grown, and put back.
    fn push(&mut self, list: &'p Expr, item: &'p Expr) -> Result {
        self.value(item)?;
        if let Expr::Ident(name) = list
            && let Some(local) = self.local(name)
            && !local.boxed
        {
            self.emit(Op::PushLocal(local.slot));
            self.constant(Value::Void);
            return Ok(());
        }
        let item = self.stash();
        if let Some((container, index)) = self.bytes_in_list(list) {
            let (container, at) = self.locate(container, index)?;
            self.emit(Op::Load(container));
            self.emit(Op::Load(at));
            self.emit(Op::TakeIndex);
            self.emit(Op::Load(item));
            self.emit(Op::Push);
            let grown = self.stash();
            self.put_back(container, at, grown);
            self.constant(Value::Void);
            return Ok(());
        }
        self.take(list)?;
        self.emit(Op::Load(item));
        self.emit(Op::Push);
        if is_bytes(self.facts.ty(list)) {
            let grown = self.stash();
            self.store(list, grown)?;
        } else {
            self.emit(Op::Pop);
        }
        self.constant(Value::Void);
        Ok(())
    }

    fn super_call(&mut self, method: &str, args: &'p [Expr], catch: bool) -> Result {
        let function = self
            .frame
            .owner
            .as_ref()
            .and_then(|o| self.bases.get(o))
            .and_then(|b| self.module.type_ids.get(b))
            .and_then(|t| self.module.types[*t as usize].methods.get(method))
            .copied()
            .ok_or_else(|| self.error(format!("no `super.{method}`")))?;
        let me = self
            .local("self")
            .ok_or_else(|| self.error("`super` needs `self`"))?;
        self.load(me);
        let args = self.args(args)? + 1;
        self.emit(Op::Call {
            function,
            args,
            catch,
        });
        Ok(())
    }
}
