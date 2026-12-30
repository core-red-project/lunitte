//! From a checked syntax tree to the IR. Generic code is copied once for every
//! set of types it is used with.

mod expr;

use crate::decode::Form;
use crate::files::Raisable;
use crate::heap::{Layout, Shape};
use crate::ir::{BinOp, Block, CmpOp, Function, Inst, IntTy, Native, Program, Reg, Site, Term};
use crate::wide::WideOp;
use lunitte_syntax::Span;
use lunitte_syntax::ast::{
    self, ClassDecl, Expr, FieldSpec, FnDecl, GenericParam, Item, Receiver, Stmt, StructDecl,
    TypeExpr,
};
use lunitte_typecheck::{Facts, Type};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Something that cannot be compiled.
#[derive(Debug, Clone)]
pub struct LowerError {
    pub module: String,
    pub span: Option<Span>,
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
fn report() -> [(String, Ty); 3] {
    [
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
    match pattern {
        Expr::Ident(name) => Some((name, &[])),
        Expr::Path(path) => Some((path.last()?, &[])),
        Expr::Call { callee, args, .. } => Some((variant_of(callee)?.0, args)),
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

pub struct Test {
    pub name: String,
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
            Item::Class(d) => d
                .implements
                .iter()
                .any(|i| matches!(i, TypeExpr::Generic { path, .. } if path.join("::") == "Codec"))
                .then_some(d.name.as_str()),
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
                return Err(l.fail("there is no `fn main`"));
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
                        Some(Expr::Array(items)) => items
                            .iter()
                            .filter_map(|item| match item {
                                Expr::Str(s) => Some(s.clone()),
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

    fn fail(&self, message: impl Into<String>) -> LowerError {
        LowerError {
            module: self.frame.module.clone(),
            span: self.frame.span,
            message: message.into(),
        }
    }

    fn unsupported(&self, what: &str) -> LowerError {
        self.fail(format!("`lunitte` cannot compile {what} yet"))
    }

    /// A function for each codec: it takes what is wanted, decodes it and
    /// hands the answer back.
    fn codec_entries(&mut self) -> Result {
        for (number, codec) in self.codecs.clone().into_iter().enumerate() {
            let site = self.out.sites.len() as u32;
            self.out.sites.push(Site {
                module: String::new(),
                span: None,
            });
            let answer = self.kinds(&codec.ret)?;
            // What is wanted, the cursor over it, and the codec.
            let mut refs = vec![false, true, true];
            let first = refs.len() as u32;
            // The error of a codec that cannot fail is a word nobody writes.
            let fails = matches!(codec.ret, Ty::Fallible(..));
            if !fails {
                refs.push(false);
            }
            let returned = refs.len() as u32;
            refs.extend(&answer);
            let supplied: Vec<Reg> = (first..refs.len() as u32).collect();
            let dsts: Vec<Reg> = (returned..refs.len() as u32).collect();
            let code = vec![
                Inst::Native {
                    dsts: vec![0, 1],
                    op: Native::CodecWanted,
                    args: Vec::new(),
                    site,
                },
                Inst::New(2, codec.layout),
                Inst::Call {
                    dsts: dsts.clone(),
                    function: codec.decode,
                    args: vec![2, 1],
                    site,
                },
                Inst::Native {
                    dsts: Vec::new(),
                    op: Native::CodecSupply(codec.kind),
                    args: supplied,
                    site,
                },
            ];
            let id = self.out.functions.len() as u32;
            self.out.functions.push(Function {
                name: self.out.codecs[number].clone(),
                params: 0,
                returns: 0,
                refs,
                blocks: vec![Block {
                    code,
                    end: Term::Return(Vec::new()),
                    pad: None,
                }],
            });
            self.out.codec_entries.push(id);
        }
        Ok(())
    }

    /// A `main` that stops with the error the written one returns.
    fn guard(&mut self, main: &FnDecl, function: u32) -> Result<u32> {
        let mut ret = self.written(&main.ret, &Subst::new())?;
        if !main.errors.is_empty() {
            ret = Ty::Fallible(Box::new(ret), error_names(&main.errors));
        }
        let mut refs = self.kinds(&ret)?;
        let dsts: Vec<Reg> = (0..refs.len() as u32).collect();
        let shape = self.shape_id(Shape::Object);
        let site = self.out.sites.len() as u32;
        self.out.sites.push(Site {
            module: String::new(),
            span: None,
        });
        let mut code = Vec::new();
        let mut args = Vec::new();
        match main.params.as_slice() {
            [] => {}
            [p] if matches!(&p.ty, TypeExpr::Slice(t) if path_of(t).as_deref() == Some("Path")) => {
                let layout = self.list_layout(&Ty::Str)?;
                args.push(refs.len() as u32);
                refs.push(true);
                code.push(Inst::Native {
                    dsts: args.clone(),
                    op: Native::Arguments(layout),
                    args: Vec::new(),
                    site,
                });
            }
            _ => return Err(self.fail("`main` and tests take nothing or `args: []Path`")),
        }
        code.push(Inst::Call {
            dsts,
            function,
            args,
            site,
        });
        // Where an error of `main` is looked at.
        let end = if main.errors.is_empty() {
            Term::Jump(2)
        } else {
            Term::Branch(0, 1, 2)
        };
        let block = |code, end| Block {
            code,
            end,
            pad: None,
        };
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: "main".to_owned(),
            params: 0,
            returns: 0,
            refs,
            blocks: vec![
                block(code, end),
                block(vec![Inst::Fail(shape, 0)], Term::Unwind),
                block(Vec::new(), Term::Return(Vec::new())),
            ],
        });
        Ok(id)
    }

    /// What `main` declares it may touch.
    fn grants(&mut self, main: &FnDecl) -> Result {
        for cap in &main.caps {
            let Expr::Call { callee, args, .. } = cap else {
                continue;
            };
            let write =
                matches!(&**callee, Expr::Path(p) if p.last().is_some_and(|m| m == "write"));
            let which = match args.first() {
                Some(Expr::Ident(_)) => None,
                Some(Expr::Index { index, .. }) if matches!(**index, Expr::Int(_)) => {
                    let Expr::Int(at) = **index else { continue };
                    Some(at as u32)
                }
                _ => {
                    return Err(
                        self.fail("capabilities of `main` and tests name `args` or `args[n]`")
                    );
                }
            };
            self.out.grants.push((write, which));
        }
        Ok(())
    }

    /// How the runtime holds a value of `ty` that it decoded.
    fn form(&mut self, ty: &Ty) -> Result<Form> {
        Ok(match ty {
            Ty::Quad | Ty::Int(128, _) => Form::Wide,
            Ty::Bool | Ty::Int(..) | Ty::Float(_) => Form::Word,
            // A `Binary` is a handle of its file.
            Ty::Binary => Form::Handle,
            Ty::Str => Form::Str,
            Ty::Bytes => Form::Bytes,
            Ty::List(item) => {
                let layout = self.list_layout(item)?;
                Form::List(layout, Box::new(self.form(item)?))
            }
            Ty::Record(fields) => Form::Record(
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.form(t)?)))
                    .collect::<Result<_>>()?,
            ),
            Ty::Held(inner) => Form::Held(Box::new(self.form(inner)?)),
            _ => return Err(self.unsupported("reading a value of this type")),
        })
    }

    fn codecs(&mut self, names: &[&str]) -> Result {
        for name in names {
            let owner = self.named(name, Vec::new())?;
            let Some(found) = self.method(&owner, "decode")? else {
                return Err(self.unsupported("this codec"));
            };
            if !matches!(owner, Ty::Class(..)) || !self.fields(&owner)?.is_empty() {
                return Err(self.unsupported("a codec that is not a class without fields"));
            }
            let mut subst = found.subst.clone();
            subst.insert("Self".to_owned(), owner.clone());
            let ret = self.returned(found.decl, &subst)?;
            let value = match &ret {
                Ty::Fallible(value, _) => value,
                infallible => infallible,
            };
            let Some(kind) = answer_kind(value) else {
                return Err(self.unsupported("what this codec returns"));
            };
            let layout = self.class_layout(&owner)?;
            let decode = self.instance(found.decl, found.module, found.subst, Some(owner))?;
            self.out.codecs.push((*name).to_owned());
            self.codecs.push(Codec {
                layout,
                decode,
                ret,
                kind,
            });
        }
        Ok(())
    }

    fn form_id(&mut self, ty: &Ty) -> Result<u32> {
        let form = self.form(ty)?;
        let found = self.out.forms.iter().position(|f| *f == form);
        Ok(found.unwrap_or_else(|| {
            self.out.forms.push(form);
            self.out.forms.len() - 1
        }) as u32)
    }

    fn format_id(&self, name: &str) -> Result<u32> {
        let found = self.out.formats.iter().position(|f| f.name == name);
        match found {
            Some(at) => Ok(at as u32),
            None => Err(self.unsupported("this format")),
        }
    }

    /// The layouts of the errors the runtime raises.
    fn raisable(&mut self) -> Result {
        for owner in [
            "IoError",
            "BoundsError",
            "ParseError",
            "IntegrityError",
            "FormatError",
        ] {
            let Some(&Decl::Enum(d)) = self.types.get(owner) else {
                continue;
            };
            let ty = Ty::Enum(owner.to_owned(), Vec::new());
            for (name, _) in &d.variants {
                let layout = self.variant_layout(&ty, name)?;
                let (tag, _) = self.variant(&ty, name)?;
                self.out.errors.push(Raisable {
                    name: format!("{owner}::{name}"),
                    layout,
                    tag,
                });
            }
        }
        Ok(())
    }

    // Types.

    /// The type `ty` names, with `subst` for the generic parameters.
    fn named(&self, name: &str, args: Vec<Ty>) -> Result<Ty> {
        match name {
            "File" => return Ok(Ty::File),
            "Binary" => return Ok(Ty::Binary),
            "Stream" => return Ok(Ty::Stream),
            "Cursor" => return Ok(Ty::Cursor),
            "Digest" => return Ok(Ty::Digest),
            "Directory" => return Ok(Ty::Directory),
            "Archive" => return Ok(Ty::Archive),
            "Path" => return Ok(Ty::Str),
            "ByteView" => return Ok(Ty::Bytes),
            "Identity" => return Ok(Ty::Identity),
            "Signature" => return Ok(signature()),
            "Structure" => return Ok(structure()),
            "Metadata" => return Ok(Ty::Metadata),
            "InspectReport" => {
                let layers = report().map(|(n, t)| (n, Ty::Held(Box::new(t))));
                return Ok(Ty::Record(layers.to_vec()));
            }
            _ => {}
        }
        Ok(match self.types.get(name) {
            Some(Decl::Struct(_)) => Ty::Struct(name.to_owned(), args),
            Some(Decl::Class(_)) => Ty::Class(name.to_owned(), args),
            Some(Decl::Interface(_)) => Ty::Interface(name.to_owned(), args),
            Some(Decl::Enum(_)) => Ty::Enum(name.to_owned(), args),
            None => return Err(self.unsupported(&format!("the type `{name}`"))),
        })
    }

    fn written(&self, ty: &TypeExpr, subst: &Subst) -> Result<Ty> {
        Ok(match ty {
            TypeExpr::Void => Ty::Void,
            TypeExpr::Tuple(items) => Ty::Tuple(
                items
                    .iter()
                    .map(|t| self.written(t, subst))
                    .collect::<Result<_>>()?,
            ),
            TypeExpr::Slice(elem) | TypeExpr::Array { elem, .. } => {
                list_of(self.written(elem, subst)?)
            }
            TypeExpr::Optional(inner) => Ty::Option(Box::new(self.written(inner, subst)?)),
            TypeExpr::Ref { inner, .. } => reference_to(self.written(inner, subst)?),
            TypeExpr::Path(path) => {
                let name = path.join("::");
                if let Some(bound) = subst.get(&name) {
                    bound.clone()
                } else {
                    match name.as_str() {
                        "bool" => Ty::Bool,
                        "f32" => Ty::Float(true),
                        "f64" => Ty::Float(false),
                        "f128" => Ty::Quad,
                        "str" => Ty::Str,
                        "void" => Ty::Void,
                        _ => match int_named(&name) {
                            Some(int) => int,
                            None => self.named(&name, Vec::new())?,
                        },
                    }
                }
            }
            TypeExpr::Generic { path, args } => {
                let args = args
                    .iter()
                    .map(|a| self.written(a, subst))
                    .collect::<Result<_>>()?;
                self.named(&path.join("::"), args)?
            }
        })
    }

    fn checked(&self, ty: &Type) -> Result<Ty> {
        Ok(match ty {
            Type::Void => Ty::Void,
            Type::Bool => Ty::Bool,
            Type::Str => Ty::Str,
            Type::Int(None) => I64,
            Type::Float(Some("f128")) => Ty::Quad,
            Type::Float(name) => Ty::Float(*name == Some("f32")),
            Type::Int(Some(name)) => match int_named(name) {
                Some(int) => int,
                None => return Err(self.unsupported("this number")),
            },
            Type::Array(t) | Type::Slice(t) => list_of(self.checked(t)?),
            Type::Optional(t) => Ty::Option(Box::new(self.checked(t)?)),
            Type::Tuple(all) => {
                Ty::Tuple(all.iter().map(|t| self.checked(t)).collect::<Result<_>>()?)
            }
            Type::Param(name) => match self.frame.subst.get(name) {
                Some(bound) => bound.clone(),
                None => return Err(self.unsupported("this use of a generic type")),
            },
            Type::Named(name, args) => {
                let args = args
                    .iter()
                    .map(|a| self.checked(a))
                    .collect::<Result<_>>()?;
                self.named(name, args)?
            }
            Type::Fallible(ok, errors) => Ty::Fallible(Box::new(self.checked(ok)?), errors.clone()),
            Type::Record(fields) => Ty::Record(
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.checked(t)?)))
                    .collect::<Result<_>>()?,
            ),
            Type::ErrorSet(_) => Ty::Enum(String::new(), Vec::new()),
            Type::Ref(_, inner) => reference_to(self.checked(inner)?),
            other => return Err(self.unsupported(&format!("`{other}`"))),
        })
    }

    /// The type of `expr` before it is wrapped in `Some`.
    fn type_of(&self, expr: &Expr) -> Result<Ty> {
        self.checked(self.facts.ty(expr))
    }

    /// The type of `expr` as its context takes it.
    fn final_type(&self, expr: &Expr) -> Result<Ty> {
        let mut ty = self.type_of(expr)?;
        for _ in 0..self.facts.wraps(expr) {
            ty = Ty::Option(Box::new(ty));
        }
        Ok(ty)
    }

    fn generics_of(decl: Decl<'p>) -> &'p [GenericParam] {
        match decl {
            Decl::Struct(d) => &d.generics,
            Decl::Class(d) => &d.generics,
            Decl::Interface(d) => &d.generics,
            Decl::Enum(d) => &d.generics,
        }
    }

    fn bindings(generics: &[GenericParam], args: &[Ty]) -> Subst {
        generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().cloned())
            .collect()
    }

    /// The fields of a struct, or of a class and its bases, base first.
    fn fields(&self, ty: &Ty) -> Result<Vec<(String, Ty)>> {
        if let Ty::Record(fields) = ty {
            return Ok(fields.clone());
        }
        let (Ty::Struct(name, args) | Ty::Class(name, args)) = ty else {
            return Err(self.unsupported("fields of this type"));
        };
        match self.types[name.as_str()] {
            Decl::Struct(d) => {
                let subst = Self::bindings(&d.generics, args);
                d.fields
                    .iter()
                    .map(|f| Ok((f.name.clone(), self.written(&f.ty, &subst)?)))
                    .collect()
            }
            Decl::Class(d) => {
                let subst = Self::bindings(&d.generics, args);
                let mut fields = match &d.extends {
                    Some(base) => self.fields(&self.written(base, &subst)?)?,
                    None => Vec::new(),
                };
                for f in &d.fields {
                    fields.push((f.name.clone(), self.written(&f.ty, &subst)?));
                }
                Ok(fields)
            }
            Decl::Interface(_) | Decl::Enum(_) => Ok(Vec::new()),
        }
    }

    /// For each word of a value, whether it is a reference.
    fn kinds(&self, ty: &Ty) -> Result<Vec<bool>> {
        let mut out = Vec::new();
        self.words(ty, &mut out, 0)?;
        Ok(out)
    }

    fn words(&self, ty: &Ty, out: &mut Vec<bool>, depth: usize) -> Result {
        if depth > 32 {
            return Err(self.fail(
                "a type nests too deeply: does a generic function call itself with a larger type?",
            ));
        }
        match ty {
            Ty::Void => {}
            Ty::Quad | Ty::Int(128, _) => out.extend([false, false]),
            Ty::Bool | Ty::Int(..) | Ty::Float(_) => out.push(false),
            Ty::Ref(_) => out.extend([true, false]),
            Ty::Identity => out.extend([true, true]),
            Ty::Held(inner) => {
                out.push(false);
                self.words(inner, out, depth + 1)?;
            }
            Ty::Maybe(inner) => self.words(inner, out, depth + 1)?,
            Ty::Record(fields) => {
                for (_, t) in fields {
                    self.words(t, out, depth + 1)?;
                }
            }
            // A handle of the runtime is an object too, so the collector sees
            // when nothing holds it.
            Ty::Metadata
            | Ty::File
            | Ty::Binary
            | Ty::Stream
            | Ty::Cursor
            | Ty::Digest
            | Ty::Directory
            | Ty::Archive
            | Ty::Str
            | Ty::Bytes
            | Ty::List(_)
            | Ty::Class(..)
            | Ty::Interface(..)
            | Ty::Enum(..) => out.push(true),
            Ty::Fallible(ok, _) => {
                out.push(true);
                self.words(ok, out, depth + 1)?;
            }
            Ty::Option(inner) => {
                if !self.niche(inner) {
                    out.push(false);
                }
                self.words(inner, out, depth + 1)?;
            }
            Ty::Tuple(all) => {
                for t in all {
                    self.words(t, out, depth + 1)?;
                }
            }
            Ty::Struct(..) => {
                for (_, t) in self.fields(ty)? {
                    self.words(&t, out, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    /// Whether `None` of an optional of `inner` is the reference 0.
    #[allow(clippy::unused_self)]
    fn niche(&self, inner: &Ty) -> bool {
        matches!(
            inner,
            Ty::Str | Ty::Bytes | Ty::List(_) | Ty::Class(..) | Ty::Interface(..) | Ty::Enum(..)
        )
    }

    fn shape(&self, ty: &Ty, depth: usize) -> Result<Shape> {
        if depth > 32 {
            return Err(self.unsupported("a type this deep"));
        }
        Ok(match ty {
            Ty::Void => Shape::Tuple(Vec::new()),
            // An object and a position, shown as what is there.
            Ty::Ref(inner) => Shape::Behind(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Bool => Shape::Bool,
            Ty::Identity => Shape::Identity,
            Ty::Maybe(inner) => Shape::Maybe(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Held(inner) => Shape::Held(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Int(..) => Shape::Int(int_of(ty)),
            Ty::Quad => Shape::Quad,
            Ty::Float(_) => Shape::Float,
            Ty::Str => Shape::Str,
            Ty::Bytes => Shape::Bytes,
            Ty::List(item) => Shape::List(Box::new(self.shape(item, depth + 1)?)),
            Ty::Option(inner) => {
                Shape::Option(Box::new(self.shape(inner, depth + 1)?), self.niche(inner))
            }
            Ty::Tuple(all) => Shape::Tuple(
                all.iter()
                    .map(|t| self.shape(t, depth + 1))
                    .collect::<Result<_>>()?,
            ),
            Ty::Struct(name, _) => Shape::Struct(
                short(name).to_owned(),
                self.fields(ty)?
                    .into_iter()
                    .map(|(n, t)| Ok((n, self.shape(&t, depth + 1)?)))
                    .collect::<Result<_>>()?,
            ),
            Ty::Class(..) | Ty::Interface(..) | Ty::Enum(..) | Ty::Metadata => Shape::Object,
            Ty::Fallible(..) => return Err(self.unsupported("showing a result")),
            Ty::File => Shape::File,
            Ty::Directory => Shape::Directory,
            Ty::Binary => Shape::Handle("Binary".to_owned()),
            Ty::Stream => Shape::Handle("Stream".to_owned()),
            Ty::Cursor => Shape::Handle("Cursor".to_owned()),
            Ty::Digest => Shape::Handle("Digest".to_owned()),
            Ty::Archive => Shape::Handle("Archive".to_owned()),
            Ty::Record(fields) => Shape::Struct(
                String::new(),
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.shape(t, depth + 1)?)))
                    .collect::<Result<_>>()?,
            ),
        })
    }

    fn shape_id(&mut self, shape: Shape) -> u32 {
        let found = self.out.shapes.iter().position(|s| *s == shape);
        let id = found.unwrap_or_else(|| {
            self.out.shapes.push(shape);
            self.out.shapes.len() - 1
        });
        id as u32
    }

    fn class_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.classes.get(ty) {
            return Ok(*id);
        }
        let Ty::Class(name, _) = ty else {
            return Err(self.unsupported("an instance of this type"));
        };
        let id = self.out.layouts.len() as u32;
        self.classes.insert(ty.clone(), id);
        let mut refs = Vec::new();
        let mut shown = Vec::new();
        for (field, t) in self.fields(ty)? {
            refs.extend(self.kinds(&t)?);
            shown.push((field, self.shape(&t, 0)?));
        }
        let shape = self.shape_id(Shape::Struct(short(name).to_owned(), shown));
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        Ok(id)
    }

    /// The object that stands for a `struct` used as an interface.
    fn behind_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.classes.get(ty) {
            return Ok(*id);
        }
        let shown = Box::new(self.shape(ty, 0)?);
        let shape = self.shape_id(Shape::Behind(shown));
        let id = self.out.layouts.len() as u32;
        self.classes.insert(ty.clone(), id);
        self.out.layouts.push(Layout::Fixed {
            refs: vec![true, false],
            shape,
        });
        self.out.methods.push(Vec::new());
        Ok(id)
    }

    /// A function that a table holds in place of `method`: it takes a `struct`
    /// or `enum` from where it is, writing a `struct` back if `&mut self`, and
    /// with `pad` answers that there was no error.
    fn bridge(
        &mut self,
        ty: &Ty,
        decl: &FnDecl,
        subst: &Subst,
        method: u32,
        pad: bool,
    ) -> Result<u32> {
        let mut with_self = subst.clone();
        with_self.insert("Self".to_owned(), ty.clone());
        let as_lent = self.is_lent(decl);
        let behind = matches!(ty, Ty::Struct(..) | Ty::Enum(..));
        let own = self.kinds(ty)?;
        let mut refs = if behind { vec![true] } else { own.clone() };
        for param in &decl.params {
            let taken = self.written(&param.ty, &with_self)?;
            refs.extend(self.kinds(&taken)?);
        }
        let params = refs.len() as u32;
        let ret = self.returned(decl, &with_self)?;
        let changed =
            !as_lent && matches!(ty, Ty::Struct(..)) && decl.receiver == Some(Receiver::RefMut);
        let mut fresh = |kinds: &[bool]| -> Vec<Reg> {
            let from = refs.len() as u32;
            refs.extend(kinds);
            (from..refs.len() as u32).collect()
        };
        let (lent, value) = if behind {
            (fresh(&[true, false]), fresh(&own))
        } else {
            (Vec::new(), Vec::new())
        };
        let error = fresh(if pad { &[true] } else { &[] });
        let out = fresh(&self.kinds(&ret)?);
        let back = fresh(if changed { &own } else { &[] });
        let site = self.out.sites.len() as u32;
        self.out.sites.push(Site {
            module: String::new(),
            span: None,
        });
        let mut code = Vec::new();
        if behind {
            code.extend([Inst::Load(lent[0], 0, 0), Inst::Load(lent[1], 0, 1)]);
            for (word, r) in value.iter().enumerate() {
                code.push(Inst::RefGet(*r, lent[0], lent[1], word as u32));
            }
        }
        let mut args = if as_lent { lent.clone() } else { value };
        args.extend(u32::from(behind)..params);
        code.extend(error.iter().map(|r| Inst::Const(*r, 0)));
        let mut dsts = out.clone();
        dsts.extend(&back);
        code.push(Inst::Call {
            dsts,
            function: method,
            args,
            site,
        });
        for (word, r) in back.iter().enumerate() {
            code.push(Inst::RefSet(lent[0], lent[1], word as u32, *r));
        }
        let out = [error, out].concat();
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: decl.name.clone(),
            params,
            returns: out.len() as u32,
            refs,
            blocks: vec![Block {
                code,
                end: Term::Return(out),
                pad: None,
            }],
        });
        Ok(id)
    }

    /// The number of a variant and the types it carries.
    fn variant(&self, ty: &Ty, name: &str) -> Result<(u64, Vec<Ty>)> {
        let Ty::Enum(of, args) = ty else {
            return Err(self.unsupported("this variant"));
        };
        let Some(&Decl::Enum(d)) = self.types.get(of) else {
            return Err(self.unsupported("this variant"));
        };
        let Some(at) = d.variants.iter().position(|v| v.0 == name) else {
            return Err(self.unsupported("this variant"));
        };
        let subst = Self::bindings(&d.generics, args);
        let payload = d.variants[at]
            .1
            .iter()
            .map(|t| self.written(t, &subst))
            .collect::<Result<_>>()?;
        // Unique over all `enum`s, so that a variant is told from any error.
        let owner = self.types.keys().position(|k| k == of).unwrap_or(0);
        Ok(((owner as u64) << 32 | at as u64, payload))
    }

    /// The layout of the objects holding variant `name`.
    fn variant_layout(&mut self, ty: &Ty, name: &str) -> Result<u32> {
        let key = (ty.clone(), name.to_owned());
        if let Some(id) = self.variants.get(&key) {
            return Ok(*id);
        }
        let Ty::Enum(of, _) = ty else {
            return Err(self.unsupported("this variant"));
        };
        let title = format!("{}::{name}", short(of));
        let (_, payload) = self.variant(ty, name)?;
        let mut refs = vec![false];
        let mut shown = Vec::new();
        for t in &payload {
            refs.extend(self.kinds(t)?);
            shown.push(self.shape(t, 0)?);
        }
        let shape = self.shape_id(Shape::Variant(title, shown));
        let id = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        self.variants.insert(key, id);
        Ok(id)
    }

    fn list_layout(&mut self, item: &Ty) -> Result<u32> {
        if *item == BYTE {
            return Ok(1);
        }
        if let Some(id) = self.lists.get(item) {
            return Ok(*id);
        }
        let refs = self.kinds(item)?;
        if refs.is_empty() {
            return Err(self.unsupported("lists of `void`"));
        }
        let stride = refs.len() as u32;
        let data = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Data { refs });
        self.out.layouts.push(Layout::List { data, stride });
        self.out.methods.extend([Vec::new(), Vec::new()]);
        self.lists.insert(item.clone(), data + 1);
        Ok(data + 1)
    }

    // Functions and methods.

    fn instance(
        &mut self,
        decl: &'p FnDecl,
        module: String,
        subst: Subst,
        this: Option<Ty>,
    ) -> Result<u32> {
        let key = (std::ptr::from_ref(decl).addr(), subst, this);
        if let Some(id) = self.instances.get(&key) {
            return Ok(*id);
        }
        if self.instances.len() >= MAX_INSTANCES {
            return Err(self.fail("generic code is instantiated without end"));
        }
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function::default());
        self.pending.push(Pending {
            id,
            decl,
            module,
            subst: key.1.clone(),
            this: key.2.clone(),
        });
        self.instances.insert(key, id);
        Ok(id)
    }

    /// The classes of `ty`, itself first.
    fn chain(&self, ty: &Ty) -> Result<Vec<Ty>> {
        let mut out = vec![ty.clone()];
        while let Some(Ty::Class(name, args)) = out.last() {
            let Decl::Class(d) = self.types[name.as_str()] else {
                break;
            };
            let Some(base) = &d.extends else { break };
            let base = self.written(base, &Self::bindings(&d.generics, args))?;
            out.push(base);
        }
        Ok(out)
    }

    /// The method `name` of `ty`: its own, inherited, or an interface default.
    fn method(&self, ty: &Ty, name: &str) -> Result<Option<Found<'p>>> {
        let chain = self.chain(ty)?;
        // Interfaces to search afterwards, with the arguments they are given.
        let mut interfaces: Vec<Ty> = Vec::new();
        for owner in &chain {
            let (Ty::Struct(o, args)
            | Ty::Class(o, args)
            | Ty::Interface(o, args)
            | Ty::Enum(o, args)) = owner
            else {
                return Ok(None);
            };
            let decl = self.types[o.as_str()];
            let own = Self::bindings(Self::generics_of(decl), args);
            let module = self.modules.get(o).cloned().unwrap_or_default();
            let found = |decl: &'p FnDecl, module: String, subst: Subst| {
                Ok(Some(Found {
                    decl,
                    module,
                    subst,
                }))
            };
            match decl {
                Decl::Class(d) => {
                    for t in &d.implements {
                        interfaces.push(self.written(t, &own)?);
                    }
                    if let Some(m) = d
                        .methods
                        .iter()
                        .find(|m| m.name == name && m.body.is_some())
                    {
                        return found(m, module, own);
                    }
                }
                Decl::Interface(d) => {
                    interfaces.push(owner.clone());
                    for t in &d.extends {
                        interfaces.push(self.written(t, &own)?);
                    }
                }
                Decl::Struct(_) | Decl::Enum(_) => {}
            }
            for (block, module) in self.impls.get(o).into_iter().flatten() {
                let generics: BTreeSet<&str> =
                    block.generics.iter().map(|g| g.name.as_str()).collect();
                let mut subst = Subst::new();
                Self::unify(&block.target, owner, &generics, &mut subst);
                if let Some(i) = &block.interface {
                    interfaces.push(self.written(i, &subst)?);
                }
                if let Some(m) = block.methods.iter().find(|m| m.name == name) {
                    return found(m, module.clone(), subst);
                }
            }
        }
        let mut at = 0;
        while at < interfaces.len() {
            let Ty::Interface(i, args) = interfaces[at].clone() else {
                return Ok(None);
            };
            let Decl::Interface(d) = self.types[i.as_str()] else {
                return Ok(None);
            };
            let subst = Self::bindings(&d.generics, &args);
            if let Some(m) = d
                .methods
                .iter()
                .find(|m| m.name == name && m.body.is_some())
            {
                let module = self.modules.get(&i).cloned().unwrap_or_default();
                return Ok(Some(Found {
                    decl: m,
                    module,
                    subst,
                }));
            }
            for parent in &d.extends {
                let parent = self.written(parent, &subst)?;
                if !interfaces.contains(&parent) {
                    interfaces.push(parent);
                }
            }
            at += 1;
        }
        Ok(None)
    }

    /// Whether `ty` can be where `name` is expected.
    fn is_a(&self, ty: &Ty, name: &str) -> Result<bool> {
        Ok(self.named_parent(ty, name)?.is_some())
    }

    /// `name` as `ty` is, extends or implements it, with its type arguments.
    fn named_parent(&self, ty: &Ty, name: &str) -> Result<Option<Ty>> {
        let mut all = self.chain(ty)?;
        let mut at = 0;
        while at < all.len() {
            let (Ty::Class(o, args)
            | Ty::Interface(o, args)
            | Ty::Struct(o, args)
            | Ty::Enum(o, args)) = all[at].clone()
            else {
                break;
            };
            if o == name {
                return Ok(Some(all[at].clone()));
            }
            let decl = self.types[o.as_str()];
            let own = Self::bindings(Self::generics_of(decl), &args);
            let mut parents = Vec::new();
            match decl {
                Decl::Class(d) => parents.extend(&d.implements),
                Decl::Interface(d) => parents.extend(&d.extends),
                Decl::Struct(_) | Decl::Enum(_) => {}
            }
            parents.extend(
                self.impls
                    .get(&o)
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b.0.interface.as_ref()),
            );
            for p in parents {
                let p = self.written(p, &own)?;
                if !all.contains(&p) {
                    all.push(p);
                }
            }
            at += 1;
        }
        Ok(None)
    }

    /// Binds the generics of `pattern`, a `Show<T>`, from the one `found`
    /// implements or extends.
    fn unify_parent(
        &self,
        pattern: &TypeExpr,
        found: &Ty,
        generics: &BTreeSet<&str>,
        subst: &mut Subst,
    ) -> Result {
        let pattern = match pattern {
            TypeExpr::Ref { inner, .. } => inner,
            other => other,
        };
        if let TypeExpr::Generic { .. } = pattern
            && let Some(name) = path_of(pattern)
            && let Some(parent) = self.named_parent(behind(found), &name)?
        {
            Self::unify(pattern, &parent, generics, subst);
        }
        Ok(())
    }

    /// Whether a subclass of `class` declares `method`.
    fn overridden(&self, class: &str, method: &str) -> bool {
        self.types.values().any(|d| {
            let Decl::Class(d) = d else { return false };
            if !d.methods.iter().any(|m| m.name == method) {
                return false;
            }
            let mut base = d.extends.as_ref().and_then(path_of);
            while let Some(b) = base {
                if b == class {
                    return true;
                }
                base = match self.types.get(&b) {
                    Some(Decl::Class(d)) => d.extends.as_ref().and_then(path_of),
                    _ => None,
                };
            }
            false
        })
    }

    /// Compiles what the method tables of the classes in use still miss.
    fn fill_tables(&mut self) -> Result<bool> {
        let classes: Vec<(Ty, u32)> = self.classes.iter().map(|c| (c.0.clone(), *c.1)).collect();
        let mut added = false;
        for (of, method) in self.virtuals.clone() {
            let (name, fallible, types) = self.methods[method].clone();
            for (class, layout) in &classes {
                let row = *layout as usize;
                if self.out.methods[row]
                    .get(method)
                    .is_some_and(|f| *f != u32::MAX)
                    || !self.is_a(class, &of)?
                {
                    continue;
                }
                if let Some((inner, all)) = self.reflections.get(&method).cloned() {
                    let id = self.annotated(class, &inner, all)?;
                    let row = &mut self.out.methods[row];
                    if row.len() <= method {
                        row.resize(method + 1, u32::MAX);
                    }
                    row[method] = id;
                    added = true;
                    continue;
                }
                let Some(found) = self.method(class, &name)? else {
                    continue;
                };
                let fails = !found.decl.errors.is_empty();
                if found.decl.generics.len() != types.len() || (fails && !fallible) {
                    return Err(self.unsupported("this override"));
                }
                let mut subst = found.subst.clone();
                for (g, t) in found.decl.generics.iter().zip(&types) {
                    subst.insert(g.name.clone(), t.clone());
                }
                let mut id =
                    self.instance(found.decl, found.module, subst.clone(), Some(class.clone()))?;
                let pad = fallible && !fails;
                if pad || matches!(class, Ty::Struct(..) | Ty::Enum(..)) {
                    id = self.bridge(class, found.decl, &subst, id, pad)?;
                }
                let row = &mut self.out.methods[row];
                if row.len() <= method {
                    row.resize(method + 1, u32::MAX);
                }
                row[method] = id;
                added = true;
            }
        }
        Ok(added)
    }

    /// The method of `class` that `ann::of` calls: it takes the object and
    /// returns the annotation of its class.
    fn annotated(
        &mut self,
        class: &Ty,
        inner: &Ty,
        all: &'p [(String, Vec<(Expr, Type)>)],
    ) -> Result<u32> {
        let (Ty::Class(name, _) | Ty::Struct(name, _) | Ty::Enum(name, _)) = class else {
            return Err(self.unsupported("this reflection"));
        };
        self.frame = Frame {
            refs: vec![true],
            blocks: vec![(Vec::new(), None, None)],
            scopes: vec![HashMap::new()],
            ..Frame::default()
        };
        let out = self.annotation_on(name, inner, all)?;
        let frame = std::mem::take(&mut self.frame);
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: "annotation".to_owned(),
            params: 1,
            returns: out.regs.len() as u32,
            refs: frame.refs,
            blocks: frame
                .blocks
                .into_iter()
                .map(|(code, _, pad)| Block {
                    code,
                    end: Term::Return(out.regs.clone()),
                    pad,
                })
                .collect(),
        });
        Ok(id)
    }

    /// Binds the generic names of `pattern` from the type `found` there.
    fn unify(pattern: &TypeExpr, found: &Ty, generics: &BTreeSet<&str>, subst: &mut Subst) {
        match (pattern, found) {
            (TypeExpr::Path(p), _) if p.len() == 1 && generics.contains(p[0].as_str()) => {
                subst.entry(p[0].clone()).or_insert_with(|| found.clone());
            }
            (TypeExpr::Optional(p), Ty::Option(f)) => Self::unify(p, f, generics, subst),
            (TypeExpr::Optional(p), f) => Self::unify(p, f, generics, subst),
            (TypeExpr::Slice(p) | TypeExpr::Array { elem: p, .. }, Ty::List(f)) => {
                Self::unify(p, f, generics, subst);
            }
            (TypeExpr::Slice(p) | TypeExpr::Array { elem: p, .. }, Ty::Bytes) => {
                Self::unify(p, &BYTE, generics, subst);
            }
            (TypeExpr::Ref { inner, .. }, f) => Self::unify(inner, behind(f), generics, subst),
            (TypeExpr::Tuple(items), Ty::Tuple(f)) => {
                for (p, f) in items.iter().zip(f) {
                    Self::unify(p, f, generics, subst);
                }
            }
            (
                TypeExpr::Generic { args, .. },
                Ty::Struct(_, f) | Ty::Class(_, f) | Ty::Interface(_, f) | Ty::Enum(_, f),
            ) => {
                for (p, f) in args.iter().zip(f) {
                    Self::unify(p, f, generics, subst);
                }
            }
            _ => {}
        }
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

    fn stmts(&mut self, block: &'p ast::Block) -> Result {
        self.frame.scopes.push(HashMap::new());
        for (n, stmt) in block.stmts.iter().enumerate() {
            self.site(block.spans.get(n).copied());
            self.stmt(stmt)?;
        }
        self.leave_scope()
    }

    /// Runs the `defer`s of the innermost scope and drops it.
    fn leave_scope(&mut self) -> Result {
        let outside = self.frame.scopes.len() - 1;
        self.run_defers(outside)?;
        while self
            .frame
            .defers
            .last()
            .is_some_and(|d| d.scopes.len() > outside)
        {
            if let Some(d) = self.frame.defers.pop() {
                self.frame.pad = d.before;
                let next = self.block_new();
                self.jump_to(next);
            }
        }
        self.frame.scopes.pop();
        Ok(())
    }

    /// Runs, last first, the `defer`s of the scopes deeper than `depth`, which
    /// stay pending for the other ways out of them.
    fn run_defers(&mut self, depth: usize) -> Result {
        let pad = self.frame.pad;
        let mut at = self.frame.defers.len();
        while at > 0 && self.frame.defers[at - 1].scopes.len() > depth {
            at -= 1;
            let d = self.frame.defers[at].clone();
            self.frame.pad = d.before;
            let next = self.block_new();
            self.jump_to(next);
            // A `try` that fails in it leaves through those still pending.
            let done = self.frame.defers.split_off(at);
            let outer = self.frame.below.replace(at);
            self.deferred(&d)?;
            self.frame.below = outer;
            self.frame.defers.extend(done);
        }
        if self.frame.pad != pad {
            self.frame.pad = pad;
            let next = self.block_new();
            self.jump_to(next);
        }
        Ok(())
    }

    fn deferred(&mut self, d: &Deferred<'p>) -> Result {
        let scopes = std::mem::replace(&mut self.frame.scopes, d.scopes.clone());
        self.expr(d.expr)?;
        self.frame.scopes = scopes;
        Ok(())
    }

    /// The way out with the error in `failing` that runs the pending `defer`s.
    /// It is made once, so `try`s in `defer`s do not repeat each other.
    fn exit(&mut self) -> Result<(u32, Reg)> {
        if self.frame.failing.is_none() {
            self.frame.failing = Some(self.reg(true));
        }
        let failing = self.frame.failing.unwrap_or_default();
        let top = self.frame.defers.last().map(|d| d.pad);
        if let Some(&block) = self.frame.exits.get(&top) {
            return Ok((block, failing));
        }
        let (at, pad) = (self.frame.at, self.frame.pad);
        let below = self.frame.below.take();
        // Built from the first `defer` up, so that each finds the way out below
        // it already made, however many there are.
        let pending = std::mem::take(&mut self.frame.defers);
        let made = self.frame.exits.get(&None).copied();
        let mut next = if let Some(block) = made {
            block
        } else {
            let block = self.block_new();
            self.frame.exits.insert(None, block);
            self.goto(block);
            let ret = self.frame.ret.clone().unwrap_or(Ty::Void);
            let mut values = vec![failing];
            for _ in self.kinds(&ret)? {
                values.push(self.constant(0));
            }
            values.extend(self.frame.changed.clone());
            self.end(Term::Return(values));
            block
        };
        for d in pending {
            if let Some(&block) = self.frame.exits.get(&Some(d.pad)) {
                next = block;
            } else {
                self.frame.pad = d.before;
                let block = self.block_new();
                self.goto(block);
                self.frame.below = Some(self.frame.defers.len());
                self.deferred(&d)?;
                self.frame.below = None;
                self.end(Term::Jump(next));
                self.frame.exits.insert(Some(d.pad), block);
                next = block;
            }
            self.frame.defers.push(d);
        }
        self.frame.below = below;
        (self.frame.at, self.frame.pad) = (at, pad);
        Ok((next, failing))
    }

    /// Makes the block a trap goes to while `expr` is pending.
    fn defer(&mut self, expr: &'p Expr) -> Result {
        let here = self.frame.at;
        let pad = self.block_new();
        let d = Deferred {
            expr,
            scopes: self.frame.scopes.clone(),
            before: self.frame.pad,
            pad,
        };
        self.goto(pad);
        let next = d.before.map_or(Term::Unwind, Term::Jump);
        let outside = self.frame.abandon.replace(next.clone());
        self.deferred(&d)?;
        self.frame.abandon = outside;
        self.end(next);
        self.frame.at = here;
        self.frame.defers.push(d);
        self.frame.pad = Some(pad);
        let next = self.block_new();
        self.jump_to(next);
        self.out.unwinds = true;
        Ok(())
    }

    /// Returns `values` of the function, after its `defer`s.
    fn ret_values(&mut self, mut values: Vec<Reg>) -> Result {
        if self.frame.fallible {
            let none = self.constant(0);
            values.insert(0, none);
        }
        self.leave_function(values)
    }

    /// Returns the error in `error` and no value.
    fn raise(&mut self, error: Reg) -> Result {
        // From a `defer`, and not from inside `defer`s of its own.
        if self.frame.below == Some(self.frame.defers.len()) {
            let (block, failing) = self.exit()?;
            self.emit(Inst::Move(failing, error));
            self.end(Term::Jump(block));
            return Ok(());
        }
        let ret = self.frame.ret.clone().unwrap_or(Ty::Void);
        let mut values = vec![error];
        for _ in self.kinds(&ret)? {
            values.push(self.constant(0));
        }
        self.leave_function(values)
    }

    fn leave_function(&mut self, mut values: Vec<Reg>) -> Result {
        self.run_defers(0)?;
        values.extend(self.frame.changed.clone());
        self.end(Term::Return(values));
        Ok(())
    }

    fn bind(&mut self, name: &str, mut val: Val, mutable: bool) -> Result {
        let boxed = self.frame.boxed.contains(name) && !handle(&val.ty);
        if boxed {
            val = self.boxed(val)?;
        }
        if let Some(scope) = self.frame.scopes.last_mut() {
            scope.insert(
                name.to_owned(),
                Local {
                    val,
                    mutable,
                    boxed,
                },
            );
        }
        Ok(())
    }

    /// An object holding `val`. The result is the object, typed as the value.
    fn boxed(&mut self, val: Val) -> Result<Val> {
        let layout = self.box_layout(&val.ty)?;
        let object = self.reg(true);
        self.emit(Inst::New(object, layout));
        for (n, r) in val.regs.iter().enumerate() {
            self.emit(Inst::Store(object, n as u32, *r));
        }
        Ok(Val {
            ty: val.ty,
            regs: vec![object],
        })
    }

    fn box_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.boxes.get(ty) {
            return Ok(*id);
        }
        let refs = self.kinds(ty)?;
        let shape = self.shape_id(Shape::Object);
        let id = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        self.boxes.insert(ty.clone(), id);
        Ok(id)
    }

    /// The value of a local as registers of its own.
    fn read_local(&mut self, local: &Local) -> Result<Val> {
        if !local.boxed && !local.mutable {
            return Ok(local.val.clone());
        }
        // What is read now may be written before it is used.
        let out = self.regs(&local.val.ty)?;
        if local.boxed {
            for (n, r) in out.regs.clone().into_iter().enumerate() {
                match local.val.regs[..] {
                    [object, position] => {
                        self.emit(Inst::RefGet(r, object, position, n as u32));
                    }
                    _ => self.emit(Inst::Load(r, local.val.regs[0], n as u32)),
                }
            }
        } else {
            self.copy_into(&out.regs, &local.val.regs);
        }
        Ok(out)
    }

    /// What `val` refers to, if it is a reference to a value.
    fn follow(&mut self, val: Val) -> Result<Val> {
        let Ty::Ref(inner) = &val.ty else {
            return Ok(val);
        };
        let out = self.regs(inner)?;
        for (n, r) in out.regs.clone().into_iter().enumerate() {
            self.emit(Inst::RefGet(r, val.regs[0], val.regs[1], n as u32));
        }
        Ok(out)
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.frame.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn stmt(&mut self, stmt: &'p Stmt) -> Result {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let mut val = self.owned(value)?;
                if let Some(ty) = ty {
                    val.ty = self.written(ty, &self.frame.subst)?;
                }
                // A name keeps registers of its own.
                let own = self.regs(&val.ty)?;
                self.copy_into(&own.regs, &val.regs);
                self.bind(name, own, *mutable)?;
            }
            Stmt::Expr(e) => {
                self.expr(e)?;
            }
            Stmt::Emit(e) => {
                let val = self.value_of(e)?;
                let shape = self.shape(&val.ty, 0)?;
                let shape = self.shape_id(shape);
                self.emit(Inst::Emit(shape, val.regs));
            }
            Stmt::Return(value) => {
                self.ret(value.as_ref())?;
                let dead = self.block_new();
                self.goto(dead);
            }
            Stmt::Assign { target, value } => self.assign(target, value)?,
            Stmt::Block(b) => self.stmts(b)?,
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = self.expr(cond)?.regs[0];
                let (yes, no, after) = (self.block_new(), self.block_new(), self.block_new());
                self.end(Term::Branch(c, yes, no));
                self.goto(yes);
                self.stmts(then_branch)?;
                self.end(Term::Jump(after));
                self.goto(no);
                if let Some(other) = else_branch {
                    self.stmts(other)?;
                }
                self.jump_to(after);
            }
            Stmt::While { cond, body } => {
                let (test, inside, after) = (self.block_new(), self.block_new(), self.block_new());
                self.jump_to(test);
                let c = self.expr(cond)?.regs[0];
                self.end(Term::Branch(c, inside, after));
                self.goto(inside);
                let depth = self.frame.scopes.len();
                self.frame.loops.push((test, after, depth));
                self.stmts(body)?;
                self.frame.loops.pop();
                self.end(Term::Jump(test));
                self.goto(after);
            }
            Stmt::Break | Stmt::Continue => {
                let Some(&(next, out, depth)) = self.frame.loops.last() else {
                    return Err(self.fail("`break` outside a loop"));
                };
                let to = if matches!(stmt, Stmt::Break) {
                    out
                } else {
                    next
                };
                self.run_defers(depth)?;
                self.end(Term::Jump(to));
                let dead = self.block_new();
                self.goto(dead);
            }
            Stmt::For {
                binding,
                ty,
                iter,
                body,
            } => {
                let wanted = match ty {
                    Some(ty) => Some(self.written(ty, &self.frame.subst)?),
                    None => None,
                };
                if let Expr::Range {
                    start,
                    end,
                    inclusive,
                } = iter
                {
                    self.for_range(binding, wanted, start, end, *inclusive, body)?;
                } else {
                    self.for_list(binding, iter, body)?;
                }
            }
            Stmt::Match { scrutinee, arms } => self.match_arms(scrutinee, arms, None)?,
            Stmt::Defer(expr) => self.defer(expr)?,
        }
        Ok(())
    }

    fn ret(&mut self, value: Option<&'p Expr>) -> Result {
        let Some(value) = value else {
            return self.ret_values(Vec::new());
        };
        if self.frame.fallible
            && let Expr::Call { callee, args, .. } = value
            && let (Expr::Ident(name), [arg]) = (&**callee, args.as_slice())
        {
            match name.as_str() {
                "Ok" => {
                    let val = self.owned(arg)?;
                    return self.ret_values(val.regs);
                }
                "Err" => {
                    let val = self.owned(arg)?;
                    let (Ty::Enum(..), [error]) = (&val.ty, val.regs.as_slice()) else {
                        return Err(self.unsupported("errors that are not an `enum`"));
                    };
                    return self.raise(*error);
                }
                _ => {}
            }
        }
        let val = self.owned(value)?;
        if matches!(val.ty, Ty::Fallible(..)) {
            return self.leave_function(val.regs);
        }
        self.ret_values(val.regs)
    }

    fn for_range(
        &mut self,
        binding: &str,
        wanted: Option<Ty>,
        start: &'p Expr,
        end: &'p Expr,
        inclusive: bool,
        body: &'p ast::Block,
    ) -> Result {
        let ty = match wanted {
            Some(ty) => ty,
            None => match self.facts.ty(start) {
                Type::Int(None) => self.type_of(end)?,
                _ => self.type_of(start)?,
            },
        };
        let int = int_of(&ty);
        let first = self.expr(start)?.regs;
        let current = self.regs(&ty)?.regs;
        self.copy_into(&current, &first);
        let last = self.expr(end)?.regs;
        let limit = self.regs(&ty)?.regs;
        self.copy_into(&limit, &last);
        let (test, inside, step, after) = (
            self.block_new(),
            self.block_new(),
            self.block_new(),
            self.block_new(),
        );
        self.jump_to(test);
        let op = if inclusive { CmpOp::Le } else { CmpOp::Lt };
        let c = self.compare_ints(op, int, &current, &limit)?;
        self.end(Term::Branch(c, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = self.regs(&ty)?.regs;
        self.copy_into(&var, &current);
        self.bind(
            binding,
            Val {
                ty: ty.clone(),
                regs: var,
            },
            false,
        )?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((step, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.jump_to(step);
        if inclusive {
            // The last value may be the largest of its type.
            let done = self.compare_ints(CmpOp::Eq, int, &current, &limit)?;
            let more = self.block_new();
            self.end(Term::Branch(done, after, more));
            self.goto(more);
        }
        let one = self.constant(1);
        let site = self.frame.site;
        if int.bits == 128 {
            let high = self.constant(0);
            let args = [current.clone(), vec![one, high]].concat();
            let next = self.wide(WideOp::Bin(BinOp::Add, int.signed), args, &ty)?;
            self.copy_into(&current, &next.regs);
        } else {
            let (to, by) = (current[0], one);
            self.emit(Inst::Bin(to, BinOp::Add, int, to, by, site));
        }
        self.end(Term::Jump(test));
        self.goto(after);
        Ok(())
    }

    fn compare_ints(&mut self, op: CmpOp, int: IntTy, a: &[Reg], b: &[Reg]) -> Result<Reg> {
        if int.bits == 128 {
            let args = [a, b].concat();
            return Ok(self
                .wide(WideOp::Cmp(op, int.signed), args, &Ty::Bool)?
                .regs[0]);
        }
        let out = self.reg(false);
        self.emit(Inst::Cmp(out, op, int, a[0], b[0]));
        Ok(out)
    }

    fn for_list(&mut self, binding: &str, iter: &'p Expr, body: &'p ast::Block) -> Result {
        // `for … in try stream`: it is reading each part that can fail.
        let iter = match iter {
            Expr::Try(inner) if self.type_of(inner)? == Ty::Stream => &**inner,
            other => other,
        };
        let list = self.value_of(iter)?;
        if list.ty == Ty::Stream {
            return self.for_stream(binding, &list, body);
        }
        let item = match &list.ty {
            Ty::Bytes => BYTE,
            Ty::List(item) => (**item).clone(),
            _ => return Err(self.unsupported("iterating this")),
        };
        let held = self.reg(true);
        // A list the body can change is walked as it was.
        let changes = matches!(iter, Expr::Field { .. } | Expr::Index { .. })
            || matches!(iter, Expr::Ident(n) if self.local(n).is_some_and(|l| l.mutable));
        // Where the copy went, to drop it if the body turns out not to name the
        // list: only a local nothing refers to has no other way in.
        let copy = (self.frame.at, self.frame.blocks[self.frame.at].0.len());
        // What the body reads is the register of the local, not of `list`.
        let alone = match iter {
            Expr::Ident(n) => self.local(n).filter(|l| !l.boxed).map(|l| l.val.regs[0]),
            _ => None,
        };
        if changes {
            self.emit(Inst::Clone(held, list.regs[0]));
        } else {
            self.emit(Inst::Move(held, list.regs[0]));
        }
        let at = self.constant(0);
        let len = self.reg(false);
        self.emit(Inst::Len(len, held));
        let (test, inside, step, after) = (
            self.block_new(),
            self.block_new(),
            self.block_new(),
            self.block_new(),
        );
        self.jump_to(test);
        let c = self.reg(false);
        self.emit(Inst::Cmp(c, CmpOp::Lt, IntTy::U64, at, len));
        self.end(Term::Branch(c, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = self.regs(&item)?;
        self.emit(Inst::Each {
            bytes: list.ty == Ty::Bytes,
            dsts: var.regs.clone(),
            list: held,
            index: at,
        });
        self.bind(binding, var, false)?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((step, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.jump_to(step);
        self.emit(Inst::Step(at));
        self.end(Term::Jump(test));
        if changes
            && let Some(local) = alone
            && !self.reads_since(local, inside, after)
        {
            self.frame.blocks[copy.0].0[copy.1] = Inst::Move(held, list.regs[0]);
        }
        if list.ty == Ty::Bytes {
            self.hold_start(held, test, after);
        }
        self.goto(after);
        Ok(())
    }

    /// Whether the body of a loop, which is `inside` and every block made after
    /// `after`, reads `reg`.
    fn reads_since(&mut self, reg: Reg, inside: u32, after: u32) -> bool {
        let mut found = false;
        let mut look = |r: &mut Reg| found |= *r == reg;
        for (at, (code, end, _)) in self.frame.blocks.iter_mut().enumerate() {
            if at == inside as usize || at > after as usize {
                for inst in code {
                    inst.each_read(&mut look);
                }
                if let Some(end) = end {
                    end.each_read(&mut look);
                }
            }
        }
        found
    }

    /// In a loop over bytes where nothing can move the heap or grow the list,
    /// finds where the bytes start once, before it.
    fn hold_start(&mut self, held: Reg, test: u32, after: u32) {
        let still = |inst: &Inst| {
            matches!(
                inst,
                Inst::Const(..)
                    | Inst::Move(..)
                    | Inst::Bin(..)
                    | Inst::Cmp(..)
                    | Inst::Cast { .. }
                    | Inst::Not(..)
                    | Inst::Float(..)
                    | Inst::Convert { .. }
                    | Inst::Load(..)
                    | Inst::Store(..)
                    | Inst::Len(..)
                    | Inst::Get { .. }
                    | Inst::Each { .. }
                    | Inst::Set { .. }
                    | Inst::Open(..)
                    | Inst::Byte { .. }
                    | Inst::Step(..)
                    | Inst::BytesEq(..)
                    | Inst::Assert(..)
                    | Inst::Present(..)
            )
        };
        // The loop: its blocks and those made since, all but the one it leaves by.
        let inside = |at: usize| at >= test as usize && at != after as usize;
        let loops = self.frame.blocks.iter().enumerate().filter(|b| inside(b.0));
        if loops.flat_map(|(_, b)| &b.0).any(|i| !still(i)) {
            return;
        }
        let start = self.reg(false);
        for (at, (code, ..)) in self.frame.blocks.iter_mut().enumerate() {
            if !inside(at) {
                continue;
            }
            for inst in code {
                if let Inst::Each {
                    dsts, list, index, ..
                } = inst
                    && *list == held
                {
                    *inst = Inst::Byte {
                        dst: dsts[0],
                        start,
                        index: *index,
                    };
                }
            }
        }
        // The block that jumps into the loop.
        let entry = self
            .frame
            .blocks
            .iter()
            .position(|b| matches!(&b.1, Some(Term::Jump(to)) if *to == test));
        if let Some(entry) = entry {
            self.frame.blocks[entry].0.push(Inst::Open(start, held));
        }
    }

    fn for_stream(&mut self, binding: &str, stream: &Val, body: &'p ast::Block) -> Result {
        let (test, inside, after) = (self.block_new(), self.block_new(), self.block_new());
        self.jump_to(test);
        let (error, more, chunk) = (self.reg(true), self.reg(false), self.reg(true));
        let site = self.frame.site;
        self.emit(Inst::Native {
            dsts: vec![error, more, chunk],
            op: Native::Next,
            args: stream.regs.clone(),
            site,
        });
        let (failed, good) = (self.block_new(), self.block_new());
        self.end(Term::Branch(error, failed, good));
        self.goto(failed);
        self.raise(error)?;
        self.goto(good);
        self.end(Term::Branch(more, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = Val {
            ty: Ty::Bytes,
            regs: vec![chunk],
        };
        self.bind(binding, var, false)?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((test, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.end(Term::Jump(test));
        self.goto(after);
        Ok(())
    }

    /// A `match`; with `out`, the registers that take the value of its arm.
    fn match_arms(
        &mut self,
        scrutinee: &'p Expr,
        arms: &'p [ast::MatchArm],
        out: Option<&Val>,
    ) -> Result {
        let value = self.owned(scrutinee)?;
        let value = self.follow(value)?;
        let after = self.block_new();
        for arm in arms {
            let no = self.block_new();
            self.frame.scopes.push(HashMap::new());
            self.pattern(&value, &arm.pattern, no)?;
            if let Some(guard) = &arm.guard {
                let holds = self.value_of(guard)?.regs[0];
                self.require(holds, no);
            }
            match (&arm.body, out) {
                (Stmt::Expr(e), Some(out)) => {
                    let val = self.owned(e)?;
                    self.copy_into(&out.regs, &val.regs);
                }
                (body, _) => self.stmt(body)?,
            }
            self.leave_scope()?;
            self.end(Term::Jump(after));
            self.goto(no);
        }
        self.end(Term::Unreachable(self.frame.site));
        self.goto(after);
        Ok(())
    }

    /// Goes on in the current block if `cond` holds, and to `no` otherwise.
    fn require(&mut self, cond: Reg, no: u32) {
        let yes = self.block_new();
        self.end(Term::Branch(cond, yes, no));
        self.goto(yes);
    }

    /// Goes on if the reference or tag in `r` is zero, and to `no` otherwise.
    fn require_zero(&mut self, r: Reg, no: u32) {
        let yes = self.block_new();
        self.end(Term::Branch(r, no, yes));
        self.goto(yes);
    }

    /// Goes on if `left` comes before `right` as `op` asks, and to `no`
    /// otherwise. Both are integers of one type.
    fn require_order(&mut self, op: CmpOp, left: &Val, right: &Val, no: u32) {
        let c = self.reg(false);
        if let Ty::Int(128, signed) = left.ty {
            let mut args = left.regs.clone();
            args.extend(&right.regs);
            let site = self.frame.site;
            self.emit(Inst::Wide {
                dsts: vec![c],
                op: WideOp::Cmp(op, signed),
                args,
                site,
            });
        } else {
            let int = int_of(&left.ty);
            self.emit(Inst::Cmp(c, op, int, left.regs[0], right.regs[0]));
        }
        self.require(c, no);
    }

    /// Goes on if `value` matches `pattern`, binding its names, and to `no`
    /// otherwise.
    fn pattern(&mut self, value: &Val, pattern: &'p Expr, no: u32) -> Result {
        match pattern {
            Expr::Wildcard => return Ok(()),
            Expr::Ident(name) if self.facts.binds(pattern) => {
                return self.bind(name, value.clone(), false);
            }
            Expr::Range {
                start,
                end,
                inclusive,
            } => {
                let below = if *inclusive { CmpOp::Le } else { CmpOp::Lt };
                let first = self.expr(start)?;
                self.require_order(CmpOp::Le, &first, value, no);
                let last = self.expr(end)?;
                self.require_order(below, value, &last, no);
                return Ok(());
            }
            Expr::Binary {
                op: ast::BinaryOp::BitOr,
                left,
                right,
            } => {
                let (other, yes) = (self.block_new(), self.block_new());
                self.pattern(value, left, other)?;
                self.end(Term::Jump(yes));
                self.goto(other);
                self.pattern(value, right, no)?;
                self.end(Term::Jump(yes));
                self.goto(yes);
                return Ok(());
            }
            Expr::Int(_)
            | Expr::Bool(_)
            | Expr::Str(_)
            | Expr::Bytes(_)
            | Expr::Unary {
                op: ast::UnaryOp::Neg,
                ..
            } => {
                let wanted = self.expr(pattern)?;
                let c = self.reg(false);
                if let Ty::Int(128, signed) = value.ty {
                    let mut args = value.regs.clone();
                    args.extend(&wanted.regs);
                    let site = self.frame.site;
                    self.emit(Inst::Wide {
                        dsts: vec![c],
                        op: WideOp::Cmp(CmpOp::Eq, signed),
                        args,
                        site,
                    });
                } else if matches!(value.ty, Ty::Str | Ty::Bytes) {
                    self.emit(Inst::BytesEq(c, value.regs[0], wanted.regs[0]));
                } else {
                    let int = int_of(&value.ty);
                    self.emit(Inst::Cmp(c, CmpOp::Eq, int, value.regs[0], wanted.regs[0]));
                }
                self.require(c, no);
                return Ok(());
            }
            Expr::Tuple(items) => {
                let Ty::Tuple(types) = value.ty.clone() else {
                    return Err(self.unsupported("this pattern"));
                };
                let mut at = 0;
                for (ty, item) in types.into_iter().zip(items) {
                    let len = self.kinds(&ty)?.len();
                    let regs = value.regs[at..at + len].to_vec();
                    self.pattern(&Val { ty, regs }, item, no)?;
                    at += len;
                }
                return Ok(());
            }
            _ => {}
        }
        let Some((name, args)) = variant_of(pattern) else {
            return Err(self.unsupported("this pattern"));
        };
        match value.ty.clone() {
            Ty::Fallible(ok, errors) => {
                let [arg] = args else {
                    return Err(self.unsupported("this pattern"));
                };
                let inner = if name == "Ok" {
                    self.require_zero(value.regs[0], no);
                    Val {
                        ty: *ok,
                        regs: value.regs[1..].to_vec(),
                    }
                } else {
                    self.require(value.regs[0], no);
                    // Only its object says which of several errors it is.
                    let ty = match errors.as_slice() {
                        [one] => self.named(one, Vec::new())?,
                        _ => self.error_of(arg, &errors)?,
                    };
                    Val {
                        ty,
                        regs: vec![value.regs[0]],
                    }
                };
                self.pattern(&inner, arg, no)
            }
            Ty::Option(_) if name == "None" => {
                self.require_zero(value.regs[0], no);
                Ok(())
            }
            Ty::Option(inner) if name == "Some" => {
                self.require(value.regs[0], no);
                let skip = usize::from(!self.niche(&inner));
                let payload = Val {
                    ty: *inner,
                    regs: value.regs[skip..].to_vec(),
                };
                match args.first() {
                    Some(sub) => self.pattern(&payload, sub, no),
                    None => Ok(()),
                }
            }
            Ty::Enum(of, _) => {
                let ty = if of.is_empty() {
                    self.error_of(pattern, &[])?
                } else {
                    value.ty.clone()
                };
                let (number, payload) = self.variant(&ty, name)?;
                let tag = self.reg(false);
                self.emit(Inst::Load(tag, value.regs[0], 0));
                let wanted = self.constant(number);
                let same = self.reg(false);
                self.emit(Inst::Cmp(same, CmpOp::Eq, IntTy::U64, tag, wanted));
                self.require(same, no);
                let mut at = 1;
                for (n, ty) in payload.iter().enumerate() {
                    let val = self.regs(ty)?;
                    for (word, r) in val.regs.clone().into_iter().enumerate() {
                        self.emit(Inst::Load(r, value.regs[0], at + word as u32));
                    }
                    at += val.regs.len() as u32;
                    if let Some(sub) = args.get(n) {
                        self.pattern(&val, sub, no)?;
                    }
                }
                Ok(())
            }
            _ => Err(self.unsupported("this pattern")),
        }
    }

    /// The `enum` a pattern over one of several errors names, if it names one.
    fn error_of(&self, pattern: &Expr, errors: &[String]) -> Result<Ty> {
        let path = match pattern {
            Expr::Path(p) => Some(p),
            Expr::Call { callee, .. } => match &**callee {
                Expr::Path(p) => Some(p),
                _ => None,
            },
            _ => None,
        };
        if let Some([owner, _]) = path.map(Vec::as_slice) {
            return self.named(owner, Vec::new());
        }
        let found = variant_of(pattern).and_then(|(variant, _)| {
            errors.iter().find(|e| {
                matches!(self.types.get(*e), Some(Decl::Enum(d)) if d.variants.iter().any(|v| v.0 == variant))
            })
        });
        match found {
            Some(owner) => self.named(owner, Vec::new()),
            None => Ok(Ty::Enum(String::new(), Vec::new())),
        }
    }

    /// Whether `expr` names a value that stays where it is.
    fn is_place(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. }
        )
    }

    /// The value of `expr` for a new owner: lists are copied, since a list is a
    /// value and not a reference.
    fn owned(&mut self, expr: &'p Expr) -> Result<Val> {
        let val = self.expr(expr)?;
        if Self::is_place(expr) {
            self.cloned(val)
        } else {
            Ok(val)
        }
    }

    fn cloned(&mut self, val: Val) -> Result<Val> {
        let lists = self.lists_in(&val.ty)?;
        if !lists.contains(&true) {
            return Ok(val);
        }
        let out = self.regs(&val.ty)?;
        for (n, list) in lists.into_iter().enumerate() {
            let (to, from) = (out.regs[n], val.regs[n]);
            self.emit(if list {
                Inst::Clone(to, from)
            } else {
                Inst::Move(to, from)
            });
        }
        Ok(out)
    }

    /// For each word, whether it holds a list that can be changed.
    fn lists_in(&self, ty: &Ty) -> Result<Vec<bool>> {
        Ok(match ty {
            Ty::Bytes | Ty::List(_) => vec![true],
            Ty::Fallible(ok, _) => {
                let mut out = vec![false];
                out.extend(self.lists_in(ok)?);
                out
            }
            Ty::Option(inner) => {
                let mut out = if self.niche(inner) {
                    Vec::new()
                } else {
                    vec![false]
                };
                out.extend(self.lists_in(inner)?);
                out
            }
            Ty::Tuple(all) => {
                let mut out = Vec::new();
                for t in all {
                    out.extend(self.lists_in(t)?);
                }
                out
            }
            Ty::Struct(..) => {
                let mut out = Vec::new();
                for (_, t) in self.fields(ty)? {
                    out.extend(self.lists_in(&t)?);
                }
                out
            }
            other => vec![false; self.kinds(other)?.len()],
        })
    }

    /// The words of field `name` within a value of `ty`.
    fn field_at(&self, ty: &Ty, name: &str) -> Result<(usize, Ty)> {
        let mut at = 0;
        for (field, t) in self.fields(ty)? {
            if field == name {
                return Ok((at, t));
            }
            at += self.kinds(&t)?.len();
        }
        Err(self.unsupported(&format!("the member `{name}`")))
    }

    fn place(&mut self, expr: &'p Expr) -> Result<(Place, Ty)> {
        match expr {
            Expr::Ident(name) => {
                let Some(local) = self.local(name) else {
                    return Err(self.unsupported("assigning to this"));
                };
                let ty = local.val.ty.clone();
                Ok(match local.val.regs[..] {
                    [object, position] if local.boxed => (Place::Ref(object, position, 0), ty),
                    _ if local.boxed => (Place::Object(local.val.regs[0], 0), ty),
                    _ => (Place::Regs(local.val.regs.clone()), ty),
                })
            }
            Expr::Field { target, field } => {
                let owner = self.type_of(target)?;
                if matches!(behind(&owner), Ty::Class(..)) {
                    let object = self.value_of(target)?;
                    let (at, ty) = self.field_at(&object.ty, field)?;
                    return Ok((Place::Object(object.regs[0], at as u32), ty));
                }
                let (place, owner) = self.through(target)?;
                let (at, ty) = self.field_at(&owner, field)?;
                let len = self.kinds(&ty)?.len();
                let place = match place {
                    Place::Regs(r) => Place::Regs(r[at..at + len].to_vec()),
                    Place::Object(o, base) => Place::Object(o, base + at as u32),
                    Place::Ref(o, position, base) => Place::Ref(o, position, base + at as u32),
                    Place::Element(l, i, whole, base, _, bytes) => {
                        Place::Element(l, i, whole, base + at, len, bytes)
                    }
                };
                Ok((place, ty))
            }
            Expr::Index { target, index } => {
                let list = self.value_of(target)?;
                let item = match &list.ty {
                    Ty::Bytes => BYTE,
                    Ty::List(item) => (**item).clone(),
                    _ => return Err(self.unsupported("indexing this")),
                };
                let at = self.position(index)?.regs[0];
                let kinds = self.kinds(&item)?;
                let len = kinds.len();
                let bytes = list.ty == Ty::Bytes;
                Ok((Place::Element(list.regs[0], at, kinds, 0, len, bytes), item))
            }
            _ => Err(self.unsupported("assigning to this")),
        }
    }

    /// The place `expr` names, going through it if it holds a reference.
    fn through(&mut self, expr: &'p Expr) -> Result<(Place, Ty)> {
        // `self` of a `struct` is declared `&mut` but held in registers.
        if let Expr::Ident(name) = expr
            && self
                .local(name)
                .is_some_and(|l| !matches!(l.val.ty, Ty::Ref(_)))
        {
            return self.place(expr);
        }
        let ty = self.type_of(expr)?;
        let Ty::Ref(inner) = ty else {
            return self.place(expr);
        };
        let val = self.expr(expr)?;
        Ok((Place::Ref(val.regs[0], val.regs[1], 0), *inner))
    }

    /// `&place`: the object and position of what it names.
    fn refer(&mut self, expr: &'p Expr) -> Result<Val> {
        let ty = self.type_of(expr)?;
        let own = matches!(self.frame.subst.get("Self"), Some(Ty::Struct(..)));
        let of_self = own && Self::root(expr) == Some("self");
        let whole_self = own && matches!(expr, Expr::Ident(n) if n == "self");
        if handle(&ty) && !whole_self {
            return self.expr(expr);
        }
        if of_self && self.local("self").is_some_and(|l| !l.boxed) {
            if let Some(decl) = self.frame.decl {
                self.lent
                    .borrow_mut()
                    .insert(std::ptr::from_ref(decl).addr());
            }
            // What is compiled now is thrown away.
            return Ok(Val {
                ty: reference_to(ty),
                regs: vec![self.reg(true), self.reg(false)],
            });
        }
        if whole_self && let Some(local) = self.local("self") {
            let mut regs = local.val.regs.clone();
            let ty = reference_to(local.val.ty.clone());
            if regs.len() == 1 {
                regs.push(self.constant(0));
            }
            return Ok(Val { ty, regs });
        }
        let (object, at) = match expr {
            Expr::Ident(name) if self.local(name).is_some() => {
                let Some(local) = self.local(name).cloned() else {
                    return Err(self.unsupported("this reference"));
                };
                if handle(&local.val.ty) {
                    return self.expr(expr);
                }
                if !local.boxed {
                    // Compiled again with the name in an object.
                    self.frame.unboxed.insert(name.clone());
                }
                (local.val.regs[0], self.constant(0))
            }
            Expr::Field { target, field } => {
                let owner = self.type_of(target)?;
                if matches!(behind(&owner), Ty::Class(..)) {
                    let object = self.value_of(target)?;
                    let (at, _) = self.field_at(&object.ty, field)?;
                    (object.regs[0], self.constant(at as u64))
                } else {
                    let base = self.refer(target)?;
                    let inner = behind(&base.ty).clone();
                    let (offset, _) = self.field_at(&inner, field)?;
                    let offset = self.constant(offset as u64);
                    let at = self.reg(false);
                    let site = self.frame.site;
                    self.emit(Inst::Bin(
                        at,
                        BinOp::Add,
                        IntTy::U64,
                        base.regs[1],
                        offset,
                        site,
                    ));
                    (base.regs[0], at)
                }
            }
            Expr::Index { target, index } if !matches!(**index, Expr::Range { .. }) => {
                let list = self.value_of(target)?;
                if !matches!(list.ty, Ty::Bytes | Ty::List(_)) {
                    return Err(self.unsupported("a reference to this"));
                }
                let index = self.position(index)?.regs[0];
                // Reading it checks that it is there.
                let item = self.regs(&ty)?;
                let site = self.frame.site;
                self.emit(Inst::Get {
                    bytes: list.ty == Ty::Bytes,
                    dsts: item.regs.clone(),
                    list: list.regs[0],
                    index,
                    site,
                });
                let stride = self.constant(item.regs.len() as u64);
                let at = self.reg(false);
                self.emit(Inst::Bin(at, BinOp::Mul, IntTy::U64, index, stride, site));
                (list.regs[0], at)
            }
            Expr::Ident(_) | Expr::Index { .. } => {
                return Err(self.unsupported("a reference to this"));
            }
            // A value nothing else names gets an object of its own.
            _ => {
                let val = self.expr(expr)?;
                let object = self.boxed(val)?.regs[0];
                (object, self.constant(0))
            }
        };
        Ok(Val {
            ty: reference_to(ty),
            regs: vec![object, at],
        })
    }

    fn is_lent(&self, decl: &FnDecl) -> bool {
        self.lent
            .borrow()
            .contains(&std::ptr::from_ref(decl).addr())
    }

    /// Whether what `expr` names is still there afterwards.
    fn outlives(&self, expr: &Expr) -> Result<bool> {
        Ok(match expr {
            Expr::Ident(_) | Expr::Index { .. } => true,
            Expr::Field { target, .. } => {
                let owner = self.type_of(target)?;
                matches!(behind(&owner), Ty::Class(..)) || self.outlives(target)?
            }
            _ => matches!(self.type_of(expr)?, Ty::Ref(_)),
        })
    }

    /// The name a place starts at.
    fn root(expr: &Expr) -> Option<&str> {
        match expr {
            Expr::Ident(name) => Some(name),
            Expr::Field { target, .. } | Expr::Index { target, .. } => Self::root(target),
            _ => None,
        }
    }

    /// Writes `regs` to the words of `place`.
    fn write(&mut self, place: &Place, val: &Val) -> Result {
        match place {
            Place::Regs(to) => {
                // `p = P { x: p.y, y: p.x }` must read before it writes.
                let temp = self.regs(&val.ty)?;
                self.copy_into(&temp.regs, &val.regs);
                self.copy_into(to, &temp.regs);
            }
            Place::Object(object, base) => {
                for (n, r) in val.regs.iter().enumerate() {
                    self.emit(Inst::Store(*object, base + n as u32, *r));
                }
            }
            Place::Ref(object, at, base) => {
                for (n, r) in val.regs.iter().enumerate() {
                    self.emit(Inst::RefSet(*object, *at, base + n as u32, *r));
                }
            }
            Place::Element(list, index, whole, base, len, bytes) => {
                let site = self.frame.site;
                let mut words = val.regs.clone();
                if whole.len() != *len {
                    // Read the whole element, replace the field, write it back.
                    words = whole.iter().map(|k| self.reg(*k)).collect();
                    self.emit(Inst::Get {
                        bytes: *bytes,
                        dsts: words.clone(),
                        list: *list,
                        index: *index,
                        site,
                    });
                    words[*base..*base + *len].copy_from_slice(&val.regs);
                }
                self.emit(Inst::Set {
                    bytes: *bytes,
                    list: *list,
                    index: *index,
                    srcs: words,
                    site,
                });
            }
        }
        Ok(())
    }

    /// What a cursor reads of a `format` with `meta` does not have it, so it
    /// is another kind of value than what `inspect` gives.
    fn same_record(&self, wanted: &Ty, found: &Ty) -> Result {
        if matches!(wanted, Ty::Record(_)) && wanted != found {
            return Err(self.fail(
                "what a cursor reads has no `meta`: it cannot be held with what `inspect` gives",
            ));
        }
        Ok(())
    }

    fn assign(&mut self, target: &'p Expr, value: &'p Expr) -> Result {
        let val = self.owned(value)?;
        let (place, ty) = if self.facts.writes_through(target) {
            self.through(target)?
        } else {
            self.place(target)?
        };
        self.same_record(&ty, &val.ty)?;
        self.write(&place, &val)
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
