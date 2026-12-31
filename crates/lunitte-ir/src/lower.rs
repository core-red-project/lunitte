//! From a checked syntax tree to the IR. Generic code is copied once for every
//! set of types it is used with.

mod calls;
mod dispatch;
mod entries;
mod inspect;
mod layouts;
mod operators;
mod patterns;
mod places;
mod reflection;
mod statements;
use inspect::without_meta;
mod expr;

use crate::decode::Form;
use crate::files::Raisable;
use crate::heap::{Layout, Shape};
use crate::ir::{BinOp, Block, CmpOp, Function, Inst, IntTy, Native, Program, Reg, Site, Term};
use crate::wide::WideOp;
use lunitte_syntax::Span;
use lunitte_syntax::ast::{
    self, ClassDecl, Expr, ExprKind, FieldSpec, FnDecl, GenericParam, Item, Receiver, Stmt,
    StructDecl, TypeExpr,
};
use lunitte_typecheck::{Facts, Type};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Something that cannot be compiled.
#[derive(Debug, Clone)]
pub struct LowerError {
    /// The diagnostic code.
    pub code: &'static str,
    /// The module it is in, empty for the root file.
    pub module: String,
    /// Where it is, if a place is known.
    pub span: Option<Span>,
    /// What went wrong, for a person to read.
    pub message: String,
}

type Result<T = ()> = std::result::Result<T, LowerError>;

/// A type with no generic parameters left.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Ty {
    Void,
    Bool,
    Int(u8, bool),
    /// The `bool` marks `f32`.
    Float(bool),
    /// `f128`: stored exactly, two words, no arithmetic.
    Quad,
    Str,
    Bytes,
    List(Box<Ty>),
    Option(Box<Ty>),
    Tuple(Vec<Ty>),
    Struct(String, Vec<Ty>),
    Class(String, Vec<Ty>),
    Interface(String, Vec<Ty>),
    Enum(String, Vec<Ty>),
    /// Numbers of the runtime's table of files and streams.
    File,
    Binary,
    Stream,
    Cursor,
    Digest,
    Directory,
    Archive,
    /// `&T` or `&mut T` of a value: an object, and the position of the value
    /// in it. What is already an object is named by itself.
    Ref(Box<Ty>),
    /// What `identity` finds: the name of a `format`, then the file.
    Identity,
    /// A value that may not be there: its first word is then 0.
    Maybe(Box<Ty>),
    /// A word that says whether there is a value, then the value: a layer of a
    /// report no clause asked for, or a key of `meta` that could not be computed.
    Held(Box<Ty>),
    /// The `meta` of a report: an object that says which keys it has.
    Metadata,
    /// What a `format` reads: its fields, held like those of a `struct`.
    Record(Vec<(String, Ty)>),
    /// What a call that can fail yields: the error, or 0, and the value.
    Fallible(Box<Ty>, Vec<String>),
}

const U64: Ty = Ty::Int(64, false);

/// `report.identity.sig`.
fn signature() -> Ty {
    Ty::Record(vec![("format".to_owned(), Ty::Str)])
}

/// `report.structure`.
fn structure() -> Ty {
    let error = Ty::Enum("FormatError".to_owned(), Vec::new());
    Ty::Record(vec![
        ("ok".to_owned(), Ty::Bool),
        ("err".to_owned(), Ty::Maybe(Box::new(error))),
    ])
}
/// The layers of `inspect file { .. }`.
fn report() -> [(String, Ty); 4] {
    [
        ("path".to_owned(), Ty::Str),
        ("identity".to_owned(), Ty::Identity),
        ("structure".to_owned(), structure()),
        ("meta".to_owned(), Ty::Metadata),
    ]
}

const I64: Ty = Ty::Int(64, true);
const BYTE: Ty = Ty::Int(8, false);

/// Generic types that never end, as in `fn f<T>(x: T) { f(Some(x)) }`.
const MAX_INSTANCES: usize = 2000;

/// A value that is a handle: a reference to it is the value itself.
fn handle(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Class(..)
            | Ty::Interface(..)
            | Ty::File
            | Ty::Binary
            | Ty::Cursor
            | Ty::Digest
            | Ty::Directory
            | Ty::Archive
            | Ty::Ref(_)
    )
}

fn reference_to(ty: Ty) -> Ty {
    if handle(&ty) {
        ty
    } else {
        Ty::Ref(Box::new(ty))
    }
}

/// What a value of `ty` is once followed.
fn behind(ty: &Ty) -> &Ty {
    match ty {
        Ty::Ref(inner) => inner,
        other => other,
    }
}

fn list_of(item: Ty) -> Ty {
    if item == BYTE {
        Ty::Bytes
    } else {
        Ty::List(Box::new(item))
    }
}

fn int_of(ty: &Ty) -> IntTy {
    match ty {
        Ty::Int(bits, signed) => IntTy {
            bits: *bits,
            signed: *signed,
        },
        _ => IntTy::BOOL,
    }
}

fn int_named(name: &str) -> Option<Ty> {
    Some(match name {
        "usize" | "Offset" | "Length" | "ByteCount" | "u64" => U64,
        "u8" => BYTE,
        "u16" => Ty::Int(16, false),
        "u32" => Ty::Int(32, false),
        "i8" => Ty::Int(8, true),
        "i16" => Ty::Int(16, true),
        "i32" => Ty::Int(32, true),
        "i64" => I64,
        "u128" => Ty::Int(128, false),
        "i128" => Ty::Int(128, true),
        _ => return None,
    })
}

fn short(name: &str) -> &str {
    name.rsplit_once("::").map_or(name, |p| p.1)
}

fn path_of(ty: &TypeExpr) -> Option<String> {
    match ty {
        TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } => Some(p.join("::")),
        TypeExpr::Ref { inner, .. } => path_of(inner),
        _ => None,
    }
}

type Subst = BTreeMap<String, Ty>;

/// Each declaration that carries an annotation, with its arguments.
type Carriers<'p> = &'p [(String, Vec<(Expr, Type)>)];

/// An annotation parameter that takes a type is read as its name.
fn read_as(written: &TypeExpr) -> TypeExpr {
    match written {
        TypeExpr::Path(p) if p == &["type"] => TypeExpr::Path(vec!["str".to_owned()]),
        TypeExpr::Slice(item) => TypeExpr::Slice(Box::new(read_as(item))),
        other => other.clone(),
    }
}

/// The names of the `enum`s after a `!`.
fn error_names(errors: &[TypeExpr]) -> Vec<String> {
    errors.iter().filter_map(path_of).collect()
}

/// The variant a pattern names, and the patterns of what it carries.
fn variant_of(pattern: &Expr) -> Option<(&str, &[Expr])> {
    match &pattern.kind {
        ExprKind::Ident(name) => Some((name, &[])),
        ExprKind::Path(path) => Some((path.last()?, &[])),
        ExprKind::Call { callee, args, .. } => Some((variant_of(callee)?.0, args)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Decl<'p> {
    Struct(&'p StructDecl),
    Class(&'p ClassDecl),
    Interface(&'p ast::InterfaceDecl),
    Enum(&'p ast::EnumDecl),
}

/// A method, with the type that declares it and how its generics are bound.
struct Found<'p> {
    decl: &'p FnDecl,
    module: String,
    subst: Subst,
}

struct Pending<'p> {
    id: u32,
    decl: &'p FnDecl,
    module: String,
    subst: Subst,
    this: Option<Ty>,
}

#[derive(Clone)]
struct Val {
    ty: Ty,
    regs: Vec<Reg>,
}

#[derive(Clone)]
struct Local {
    /// Its registers, or, when `boxed`, the register of the object holding it.
    val: Val,
    mutable: bool,
    boxed: bool,
}

/// Where an assignment writes.
enum Place {
    Regs(Vec<Reg>),
    /// An object, and the first word.
    Object(Reg, u32),
    /// What a reference names: its object, position, and the first word.
    Ref(Reg, Reg, u32),
    /// A list, an index, the word kinds of an element, and the part written.
    Element(Reg, Reg, Vec<bool>, usize, usize, bool),
}

#[derive(Clone)]
struct Deferred<'p> {
    expr: &'p Expr,
    /// The names it sees, which are also what it was declared inside.
    scopes: Vec<HashMap<String, Local>>,
    /// The pad in force before it.
    before: Option<u32>,
    /// Its own, which also names it.
    pad: u32,
}

#[derive(Default)]
struct Frame<'p> {
    /// What is being compiled, which says what class `super` starts above.
    decl: Option<&'p FnDecl>,
    module: String,
    /// The name of what is being compiled, for tracebacks.
    name: String,
    subst: Subst,
    refs: Vec<bool>,
    blocks: Vec<(Vec<Inst>, Option<Term>, Option<u32>)>,
    /// The pad of the blocks made from here on.
    pad: Option<u32>,
    defers: Vec<Deferred<'p>>,
    /// Set in the `defer`s a trap runs: where a failing `try` goes, giving up
    /// on that one only.
    abandon: Option<Term>,
    /// Set while a `defer` runs on the way out of its scope: how many are
    /// still pending below it.
    below: Option<usize>,
    /// The ways out with an error that `try`s in `defer`s share, by the pad of
    /// the last `defer` they run.
    exits: HashMap<Option<u32>, u32>,
    /// The error such a way out returns.
    failing: Option<Reg>,
    fallible: bool,
    at: usize,
    scopes: Vec<HashMap<String, Local>>,
    /// Where `continue` and `break` go, and the scopes outside the loop.
    loops: Vec<(u32, u32, usize)>,
    ret: Option<Ty>,
    /// Names that are referred to, so they live in an object.
    boxed: BTreeSet<String>,
    /// Names found to be referred to while they were not.
    unboxed: BTreeSet<String>,
    /// `self` of a `&mut self` method of a struct, handed back on return.
    changed: Vec<Reg>,
    span: Option<Span>,
    site: u32,
}

/// A codec ready to be called: the layout of its object, its `decode`, and
/// what that returns.
#[derive(Clone)]
struct Codec {
    layout: u32,
    decode: u32,
    ret: Ty,
    kind: u32,
}

struct Lower<'p> {
    facts: &'p Facts,
    /// The methods of `struct`s that are given the object holding `self`.
    lent: &'p RefCell<BTreeSet<usize>>,
    /// The codecs a `format` of the program names.
    codecs: Vec<Codec>,
    types: BTreeMap<String, Decl<'p>>,
    functions: HashMap<String, (&'p FnDecl, String)>,
    /// `impl` blocks by the name of their target.
    impls: HashMap<String, Vec<(&'p ast::ImplDecl, String)>>,
    modules: HashMap<String, String>,
    out: Program,
    instances: HashMap<(usize, Subst, Option<Ty>), u32>,
    pending: Vec<Pending<'p>>,
    classes: BTreeMap<Ty, u32>,
    lists: HashMap<Ty, u32>,
    variants: HashMap<(Ty, String), u32>,
    /// The layout of each set of `meta` keys.
    metas: HashMap<Ty, u32>,
    boxes: HashMap<Ty, u32>,
    /// The slots of the method tables: a name, whether a call through it can
    /// fail, and what its generics are bound to.
    methods: Vec<(String, bool, Vec<Ty>)>,
    /// `(static type, method)` pairs called through the table.
    /// The `bool` says whether the call can fail.
    virtuals: BTreeSet<(String, usize)>,
    /// The methods of `ann::of`: the annotation's type and who carries it.
    reflections: BTreeMap<usize, (Ty, Carriers<'p>)>,
    frame: Frame<'p>,
}

/// Lowers `program`, which must be the one `facts` was computed from.
pub fn lower(program: &ast::Program, facts: &Facts) -> Result<Program> {
    lower_as(program, facts, Roots::Main).map(|(out, _)| out)
}

/// Lowers only the codecs the formats of `program` name, which needs no `main`.
pub fn lower_codecs(program: &ast::Program, facts: &Facts) -> Result<Program> {
    lower_as(program, facts, Roots::Codecs).map(|(out, _)| out)
}

/// Lowers everything that has no type parameter, called or not, so that what
/// cannot be compiled is known before anything calls it.
pub fn lower_all(program: &ast::Program, facts: &Facts) -> Result<()> {
    lower_as(program, facts, Roots::All).map(drop)
}

/// Lowers every `@test` function at once, which needs no `main`. Each comes with
/// the function to set as [`Program::main`] to run it.
pub fn lower_tests(program: &ast::Program, facts: &Facts) -> Result<(Program, Vec<Test>)> {
    lower_as(program, facts, Roots::Tests)
}

/// A `@test` function.
pub struct Test {
    /// Its name.
    pub name: String,
    /// Its number in the program.
    pub function: u32,
    /// The module that declares it, empty for the root file.
    pub module: String,
    /// `@test(args: [..])`, as written.
    pub args: Vec<String>,
    /// What it declares it may touch, as `main` does.
    pub grants: Vec<crate::files::Grant>,
}

/// What a lowered program is entered through.
#[derive(Clone, Copy)]
enum Roots {
    Main,
    Codecs,
    Tests,
    All,
}

/// Whether `decl` takes a `Writer`, as `encode` of a codec does. Nothing can
/// make one, so nothing calls it.
fn writes(decl: &FnDecl) -> bool {
    decl.params.iter().any(|p| {
        matches!(&p.ty, TypeExpr::Ref { inner, .. }
            if matches!(&**inner, TypeExpr::Path(path) if path.len() == 1 && path[0] == "Writer"))
    })
}

fn lower_as(program: &ast::Program, facts: &Facts, roots: Roots) -> Result<(Program, Vec<Test>)> {
    // The `enum`s every program can name.
    let prelude = lunitte_syntax::lex(lunitte_typecheck::PRELUDE)
        .ok()
        .and_then(|t| lunitte_syntax::parse(&t).ok());
    let Some(prelude) = prelude else {
        return Err(LowerError {
            code: "E0902",
            module: "std".to_owned(),
            span: None,
            message: "the standard library does not parse".to_owned(),
        });
    };
    let annotations: Vec<StructDecl> = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Annotation(d) => Some(StructDecl {
                name: d.name.clone(),
                generics: Vec::new(),
                fields: d
                    .params
                    .iter()
                    .map(|p| ast::FieldDecl {
                        name: p.name.clone(),
                        ty: read_as(&p.ty),
                        visibility: ast::Visibility::Public,
                        mutable: false,
                        annotations: Vec::new(),
                    })
                    .collect(),
                annotations: Vec::new(),
            }),
            _ => None,
        })
        .collect();
    // A method found to refer into its `struct` changes how it is called, so
    // everything is compiled again with it known.
    let lent = RefCell::new(BTreeSet::new());
    loop {
        let known = lent.borrow().len();
        let out = lower_with(&prelude, &annotations, program, facts, &lent, roots);
        if lent.borrow().len() == known {
            return out;
        }
    }
}

fn lower_with<'p>(
    prelude: &'p ast::Program,
    annotations: &'p [StructDecl],
    program: &'p ast::Program,
    facts: &'p Facts,
    lent: &'p RefCell<BTreeSet<usize>>,
    roots: Roots,
) -> Result<(Program, Vec<Test>)> {
    let mut l = Lower {
        facts,
        lent,
        codecs: Vec::new(),
        types: BTreeMap::new(),
        functions: HashMap::new(),
        impls: HashMap::new(),
        modules: HashMap::new(),
        out: Program::default(),
        instances: HashMap::new(),
        pending: Vec::new(),
        classes: BTreeMap::new(),
        lists: HashMap::new(),
        variants: HashMap::new(),
        boxes: HashMap::new(),
        metas: HashMap::new(),
        methods: Vec::new(),
        virtuals: BTreeSet::new(),
        reflections: BTreeMap::new(),
        frame: Frame::default(),
    };
    for item in &prelude.items {
        match item {
            Item::Enum(d) => {
                l.types.insert(d.name.clone(), Decl::Enum(d));
            }
            // What a codec declares it implements.
            Item::Interface(d) => {
                l.types.insert(d.name.clone(), Decl::Interface(d));
            }
            _ => {}
        }
    }
    for d in annotations {
        l.types.insert(d.name.clone(), Decl::Struct(d));
    }
    for (item, module) in program.items.iter().zip(&program.modules) {
        let name = match item {
            Item::Fn(d) => {
                l.functions.insert(d.name.clone(), (d, module.clone()));
                continue;
            }
            Item::Struct(d) => {
                l.types.insert(d.name.clone(), Decl::Struct(d));
                &d.name
            }
            Item::Class(d) => {
                l.types.insert(d.name.clone(), Decl::Class(d));
                &d.name
            }
            Item::Interface(d) => {
                l.types.insert(d.name.clone(), Decl::Interface(d));
                &d.name
            }
            Item::Enum(d) => {
                l.types.insert(d.name.clone(), Decl::Enum(d));
                &d.name
            }
            Item::Format(d) => {
                l.out.formats.push(d.clone());
                continue;
            }
            Item::Impl(d) => {
                if let Some(target) = path_of(&d.target) {
                    l.impls.entry(target).or_default().push((d, module.clone()));
                }
                continue;
            }
            _ => continue,
        };
        l.modules.insert(name.clone(), module.clone());
    }
    let codecs: Vec<&str> = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Class(d) => d.decoded().map(|_| d.name.as_str()),
            _ => None,
        })
        .collect();
    let used: Vec<&str> = codecs
        .iter()
        .copied()
        .filter(|name| {
            l.out.formats.iter().any(|f| {
                f.layout
                    .as_ref()
                    .is_some_and(|layout| layout.fields.iter().any(|f| uses(&f.spec, &[*name])))
            })
        })
        .collect();
    // Layout 0 holds the bytes of a byte list, layout 1 the list itself.
    l.out.layouts.push(Layout::Bytes);
    l.out.layouts.push(Layout::List { data: 0, stride: 1 });
    l.out.methods = vec![Vec::new(), Vec::new()];

    l.raisable()?;
    let mut tests = Vec::new();
    match roots {
        Roots::Codecs => {
            l.codecs(&used)?;
            l.codec_entries()?;
        }
        Roots::Main => {
            let Some((main, module)) = l.functions.get("main").cloned() else {
                return Err(l.fail("E0905", "there is no `fn main`"));
            };
            l.grants(main)?;
            l.codecs(&used)?;
            l.out.main = l.entry(main, module)?;
        }
        Roots::All => {
            l.codecs(&used)?;
            l.every(program)?;
        }
        Roots::Tests => {
            l.codecs(&used)?;
            for item in &program.items {
                let Item::Fn(d) = item else { continue };
                if let Some(test) = d.annotations.iter().find(|a| a.name == "test") {
                    let (decl, module) = l.functions[&d.name].clone();
                    l.grants(decl)?;
                    let grants = std::mem::take(&mut l.out.grants);
                    let args = match test.args.first() {
                        Some(Expr {
                            kind: ExprKind::Array(items),
                            ..
                        }) => items
                            .iter()
                            .filter_map(|item| match &item.kind {
                                ExprKind::Str(s) => Some(s.clone()),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let function = l.entry(decl, module.clone())?;
                    l.out.tests.push((function, grants.clone()));
                    tests.push(Test {
                        name: d.name.clone(),
                        function,
                        module,
                        args,
                        grants,
                    });
                }
            }
        }
    }
    loop {
        while let Some(next) = l.pending.pop() {
            l.function(&next)?;
        }
        if !l.fill_tables()? {
            break;
        }
    }
    let count = l.methods.len();
    for row in &mut l.out.methods {
        row.resize(count, u32::MAX);
    }
    Ok((l.out, tests))
}

impl<'p> Lower<'p> {
    /// What the runtime calls to run `decl`, with nothing to hand it.
    fn entry(&mut self, decl: &'p FnDecl, module: String) -> Result<u32> {
        let function = self.instance(decl, module, Subst::new(), None)?;
        if decl.errors.is_empty() && decl.params.is_empty() {
            return Ok(function);
        }
        self.guard(decl, function)
    }

    /// Every function and method that needs no type argument.
    fn every(&mut self, program: &'p ast::Program) -> Result {
        for (item, module) in program.items.iter().zip(&program.modules) {
            let (name, generics, methods) = match item {
                Item::Fn(d) if d.generics.is_empty() && !writes(d) => {
                    self.instance(d, module.clone(), Subst::new(), None)?;
                    continue;
                }
                Item::Struct(d) => (d.name.clone(), &d.generics, Vec::new()),
                Item::Enum(d) => (d.name.clone(), &d.generics, Vec::new()),
                Item::Class(d) => (
                    d.name.clone(),
                    &d.generics,
                    d.methods.iter().map(|f| &f.name).collect(),
                ),
                Item::Impl(d) if d.generics.is_empty() => {
                    let Some(name) = path_of(&d.target) else {
                        continue;
                    };
                    let methods: Vec<&String> = d.methods.iter().map(|f| &f.name).collect();
                    (name, &d.generics, methods)
                }
                _ => continue,
            };
            // A generic type has no one set of fields to compile against.
            if !generics.is_empty() || !self.concrete(&name) {
                continue;
            }
            let owner = self.named(&name, Vec::new())?;
            for method in methods {
                let Some(found) = self.method(&owner, method)? else {
                    continue;
                };
                if found.decl.generics.is_empty()
                    && found.decl.body.is_some()
                    && !writes(found.decl)
                {
                    let mut subst = found.subst.clone();
                    subst.insert("Self".to_owned(), owner.clone());
                    self.instance(found.decl, found.module, subst, Some(owner.clone()))?;
                }
            }
        }
        Ok(())
    }

    fn concrete(&self, name: &str) -> bool {
        match self.types.get(name) {
            Some(Decl::Struct(d)) => d.generics.is_empty(),
            Some(Decl::Class(d)) => d.generics.is_empty(),
            Some(Decl::Enum(d)) => d.generics.is_empty(),
            _ => false,
        }
    }

    fn fail(&self, code: &'static str, message: impl Into<String>) -> LowerError {
        LowerError {
            code,
            module: self.frame.module.clone(),
            span: self.frame.span,
            message: message.into(),
        }
    }

    fn unsupported(&self, what: &str) -> LowerError {
        self.fail("E0901", format!("`lunitte` cannot compile {what} yet"))
    }

    // Code.

    fn reg(&mut self, is_ref: bool) -> Reg {
        self.frame.refs.push(is_ref);
        (self.frame.refs.len() - 1) as Reg
    }

    fn regs(&mut self, ty: &Ty) -> Result<Val> {
        let regs = self.kinds(ty)?.into_iter().map(|k| self.reg(k)).collect();
        Ok(Val {
            ty: ty.clone(),
            regs,
        })
    }

    fn emit(&mut self, inst: Inst) {
        let at = self.frame.at;
        if self.frame.blocks[at].1.is_none() {
            self.frame.blocks[at].0.push(inst);
        }
    }

    fn block_new(&mut self) -> u32 {
        self.frame.blocks.push((Vec::new(), None, self.frame.pad));
        (self.frame.blocks.len() - 1) as u32
    }

    /// Ends the current block, unless it already ended.
    fn end(&mut self, term: Term) {
        let at = self.frame.at;
        self.frame.blocks[at].1.get_or_insert(term);
    }

    fn goto(&mut self, block: u32) {
        self.frame.at = block as usize;
    }

    fn jump_to(&mut self, block: u32) {
        self.end(Term::Jump(block));
        self.goto(block);
    }

    fn constant(&mut self, value: u64) -> Reg {
        let r = self.reg(false);
        self.emit(Inst::Const(r, value));
        r
    }

    fn site(&mut self, span: Option<Span>) {
        self.frame.span = span;
        self.frame.site = self.out.sites.len() as u32;
        self.out.sites.push(Site {
            module: self.frame.module.clone(),
            span,
            function: self.frame.name.clone(),
        });
    }

    fn copy_into(&mut self, to: &[Reg], from: &[Reg]) {
        for (t, f) in to.iter().zip(from) {
            if t != f {
                self.emit(Inst::Move(*t, *f));
            }
        }
    }

    /// `None`, or `value` wrapped in `Some`.
    fn option(&mut self, inner: &Ty, value: Option<Val>) -> Result<Val> {
        let ty = Ty::Option(Box::new(inner.clone()));
        let out = self.regs(&ty)?;
        let skip = usize::from(!self.niche(inner));
        match value {
            Some(value) => {
                if skip == 1 {
                    self.emit(Inst::Const(out.regs[0], 1));
                }
                self.copy_into(&out.regs[skip..], &value.regs);
            }
            None => {
                for r in &out.regs {
                    self.emit(Inst::Const(*r, 0));
                }
            }
        }
        Ok(out)
    }

    /// Compiles `p`, again if it turns out to refer to a name that was held
    /// in registers.
    fn function(&mut self, p: &Pending<'p>) -> Result {
        let mut boxed = BTreeSet::new();
        loop {
            let found = self.function_with(p, boxed.clone())?;
            if found.is_subset(&boxed) {
                return Ok(());
            }
            boxed.extend(found);
        }
    }

    fn function_with(
        &mut self,
        p: &Pending<'p>,
        boxed: BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        self.frame = Frame {
            boxed,
            decl: Some(p.decl),
            module: p.module.clone(),
            name: match &p.this {
                Some(Ty::Class(ty, _) | Ty::Struct(ty, _) | Ty::Enum(ty, _)) => {
                    format!("{ty}.{}", p.decl.name)
                }
                _ => p.decl.name.clone(),
            },
            subst: p.subst.clone(),
            blocks: vec![(Vec::new(), None, None)],
            scopes: vec![HashMap::new()],
            ..Frame::default()
        };
        self.site(Some(p.decl.span));
        if let Some(this) = &p.this {
            self.frame.subst.insert("Self".to_owned(), this.clone());
        }
        if let (Some(receiver), Some(this)) = (p.decl.receiver, &p.this) {
            let lent = matches!(this, Ty::Struct(..)) && self.is_lent(p.decl);
            let val = if lent {
                Val {
                    ty: this.clone(),
                    regs: vec![self.reg(true), self.reg(false)],
                }
            } else {
                self.regs(this)?
            };
            if !lent && receiver == Receiver::RefMut && matches!(this, Ty::Struct(..)) {
                self.frame.changed.clone_from(&val.regs);
            }
            let mutable = receiver == Receiver::RefMut;
            let local = Local {
                val,
                mutable,
                boxed: lent,
            };
            self.frame.scopes[0].insert("self".to_owned(), local);
        }
        let mut declared = Vec::new();
        for param in &p.decl.params {
            let ty = self.written(&param.ty, &self.frame.subst)?;
            declared.push((&param.name, self.regs(&ty)?));
        }
        let params = self.frame.refs.len() as u32;
        for (name, val) in declared {
            self.bind(name, val, false)?;
        }
        let ret = self.written(&p.decl.ret, &self.frame.subst)?;
        self.frame.fallible = !p.decl.errors.is_empty();
        let returns =
            self.kinds(&ret)?.len() + self.frame.changed.len() + usize::from(self.frame.fallible);
        self.frame.ret = Some(ret.clone());
        if let Some(body) = &p.decl.body {
            self.stmts(body)?;
        }
        if ret == Ty::Void {
            self.ret_values(Vec::new())?;
        } else {
            self.end(Term::Unreachable(self.frame.site));
        }
        let blocks = std::mem::take(&mut self.frame.blocks)
            .into_iter()
            .map(|(code, end, pad)| Block {
                code,
                pad,
                end: end.unwrap_or(Term::Unreachable(self.frame.site)),
            })
            .collect();
        let mut function = Function {
            name: p.decl.name.clone(),
            params,
            returns: returns as u32,
            refs: std::mem::take(&mut self.frame.refs),
            blocks,
        };
        crate::tidy::tidy(&mut function);
        self.out.functions[p.id as usize] = function;
        Ok(std::mem::take(&mut self.frame.unboxed))
    }
}

/// How `CodecSupply` is told what the words of an answer are: the number of
/// the type, and how many lists it is in, from the eighth bit up.
fn answer_kind(ty: &Ty) -> Option<u32> {
    Some(match ty {
        Ty::Bytes => 0,
        Ty::Str => 1,
        Ty::Int(bits, true) if *bits <= 64 => 2,
        Ty::Int(bits, false) if *bits <= 64 => 3,
        Ty::Bool => 4,
        Ty::Float(_) => 5,
        Ty::Quad => 6,
        Ty::Int(_, true) => 7,
        Ty::Int(_, false) => 8,
        Ty::List(item) => answer_kind(item)? + 0x100,
        _ => return None,
    })
}

/// Whether a field is decoded by one of the `codecs`.
fn uses(spec: &FieldSpec, codecs: &[&str]) -> bool {
    match spec {
        FieldSpec::Via { input, codec } => codecs.contains(&codec.as_str()) || uses(input, codecs),
        FieldSpec::Chunk { fields, .. } | FieldSpec::Struct { fields } => {
            fields.iter().any(|f| uses(&f.spec, codecs))
        }
        FieldSpec::Match { arms, .. } => arms.iter().any(|a| uses(&a.1, codecs)),
        FieldSpec::Array { elem, .. } => uses(elem, codecs),
        FieldSpec::Repeat { inner, .. } => uses(inner, codecs),
        _ => false,
    }
}
