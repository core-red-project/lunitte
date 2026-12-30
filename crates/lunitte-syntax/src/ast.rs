//! Abstract Syntax Tree (AST) definitions for Lunitte v0.1.

use crate::token::Span;

/// Root AST node for a Lunitte source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub items: Vec<Item>,
    /// Where each item starts, parallel to `items`.
    pub spans: Vec<Span>,
    /// The module each item came from, parallel to `items`; empty for the root.
    pub modules: Vec<String>,
    /// Whether each item is `pub`, parallel to `items`.
    pub exported: Vec<bool>,
}

/// Top-level declarations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Format(FormatDecl),
    Fn(FnDecl),
    /// A path, and the name it is known by here when `as` changes it.
    Use(Vec<String>, Option<String>),
    Struct(StructDecl),
    Class(ClassDecl),
    Enum(EnumDecl),
    Interface(InterfaceDecl),
    Impl(ImplDecl),
    Annotation(AnnotationDecl),
}

/// `@name(args)` written before a declaration or member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub name: String,
    pub args: Vec<Expr>,
    /// The `name:` of each argument written by name, parallel to `args`.
    pub names: Vec<Option<String>>,
}

/// Generic parameter with its interface bounds (`T: Ord + Eq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    pub name: String,
    pub bounds: Vec<TypeExpr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Default,
    Protected,
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDecl {
    pub name: String,
    pub ty: TypeExpr,
    pub visibility: Visibility,
    pub mutable: bool,
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldDecl>,
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub open: bool,
    pub is_abstract: bool,
    pub extends: Option<TypeExpr>,
    pub implements: Vec<TypeExpr>,
    pub fields: Vec<FieldDecl>,
    pub methods: Vec<FnDecl>,
    pub annotations: Vec<Annotation>,
}

impl ClassDecl {
    /// `T` of the `implements Codec<T>` of a codec.
    #[must_use]
    pub fn decoded(&self) -> Option<&TypeExpr> {
        self.implements.iter().find_map(|i| match i {
            TypeExpr::Generic { path, args } if path.len() == 1 && path[0] == "Codec" => {
                args.first()
            }
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<(String, Vec<TypeExpr>)>,
    /// What annotates each variant, parallel to `variants`.
    pub variant_annotations: Vec<Vec<Annotation>>,
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub extends: Vec<TypeExpr>,
    pub methods: Vec<FnDecl>,
    pub annotations: Vec<Annotation>,
}

/// `impl Type { }` or `impl Interface for Type { }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub interface: Option<TypeExpr>,
    pub target: TypeExpr,
    pub methods: Vec<FnDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotationDecl {
    pub name: String,
    pub params: Vec<Param>,
    /// `name: Type = value`, parallel to `params`.
    pub defaults: Vec<Option<Expr>>,
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receiver {
    Value,
    Ref,
    RefMut,
}

/// Declarative format definition (`format Png { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatDecl {
    pub name: String,
    pub mime: Option<String>,
    pub ext: Vec<String>,
    pub sig: Option<SigBlock>,
    pub layout: Option<LayoutBlock>,
    pub meta: Vec<(String, Expr)>,
    /// Base format; already merged into this declaration by the parser.
    pub extends: Option<String>,
    /// Conditions over `layout` that must hold.
    pub require: Vec<Expr>,
    pub span: Span,
    /// Its own annotations; `@endian` is already applied to the layout.
    pub annotations: Vec<Annotation>,
}

/// Signature block (`sig @0 { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigBlock {
    pub offset: Option<Expr>,
    pub patterns: Vec<Expr>,
}

/// Binary layout block (`layout @8 { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutBlock {
    pub offset: Option<Expr>,
    pub fields: Vec<LayoutField>,
}

/// Named field inside a `layout`, `struct`, or `chunk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutField {
    pub name: String,
    /// `@offset`: read out of line without moving the sequential cursor.
    pub offset: Option<Expr>,
    pub spec: FieldSpec,
    /// `== value`: the field must equal this.
    pub constraint: Option<Expr>,
    /// `derive expr`: computed from other fields, checked when reading.
    pub derive: Option<Expr>,
    /// Whether an extending format may replace this field.
    pub open: bool,
    pub annotations: Vec<Annotation>,
}

/// Specification of a binary layout field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldSpec {
    /// Parsed `chunk`, already expanded to `len`, `kind`, `data`, `crc`.
    /// `data` must span exactly `len` bytes.
    Chunk {
        binding: Option<String>,
        fields: Vec<LayoutField>,
    },
    /// `bits { a: u1, b: u7 }`, most significant bit first unless `lsb`.
    Bits {
        lsb_first: bool,
        fields: Vec<(String, u8)>,
    },
    /// A layout chosen by a value; a `None` pattern is `_`.
    Match {
        on: Expr,
        arms: Vec<(Option<Expr>, Self)>,
    },
    /// `value expr`: computed from earlier fields, reads nothing.
    Value(Expr),
    /// The bytes of `input` decoded by `Deflate`, `Zlib`, or another format.
    Via {
        input: Box<Self>,
        codec: String,
    },
    Array {
        len: Expr,
        elem: Box<Self>,
    },
    Repeat {
        inner: Box<Self>,
        binding: Option<String>,
        until: Expr,
    },
    Struct {
        fields: Vec<LayoutField>,
    },
    Typed {
        ty: TypeExpr,
        verify: Option<VerifyClause>,
    },
}

/// Checksum verification clause (`verify CRC32 { covers: kind..data }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyClause {
    pub algorithm: String,
    pub covers: Expr,
}

/// Function declaration (`fn name(...) -> Ret ! Err with cap::read(...) { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub receiver: Option<Receiver>,
    pub visibility: Visibility,
    pub open: bool,
    pub is_abstract: bool,
    pub annotations: Vec<Annotation>,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub errors: Vec<TypeExpr>,
    pub caps: Vec<Expr>,
    /// `None` for abstract, interface, and native signatures.
    pub body: Option<Block>,
    pub span: Span,
}

/// Function parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
    pub annotations: Vec<Annotation>,
}

/// Type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Path(Vec<String>),
    Void,
    Ref {
        mutable: bool,
        inner: Box<Self>,
    },
    Array {
        len: Box<Expr>,
        elem: Box<Self>,
    },
    Slice(Box<Self>),
    Optional(Box<Self>),
    Generic {
        path: Vec<String>,
        args: Vec<Self>,
    },
    /// `(A, B)`, of two or more: one in parentheses is only grouped.
    Tuple(Vec<Self>),
}

/// Block of statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// Where each statement starts, parallel to `stmts`.
    pub spans: Vec<Span>,
}

/// Imperative statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    Let {
        mutable: bool,
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    Defer(Expr),
    Return(Option<Expr>),
    Emit(Expr),
    For {
        binding: String,
        ty: Option<TypeExpr>,
        iter: Expr,
        body: Block,
    },
    If {
        cond: Expr,
        then_branch: Block,
        else_branch: Option<Block>,
    },
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
    },
    Expr(Expr),
    Assign {
        target: Expr,
        value: Expr,
    },
    While {
        cond: Expr,
        body: Block,
    },
    Break,
    Continue,
    Block(Block),
}

/// Arm of a `match` expression/statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub pattern: Expr,
    /// `pattern if guard`: the arm is taken only if this holds.
    pub guard: Option<Expr>,
    pub body: Stmt,
}

/// Clause inside an `inspect <target> { ... }` expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectClause {
    pub name: String,
    pub using_format: Option<String>,
    pub nested: Vec<String>,
}

/// Expression node: what it is, and the source it was written in.
#[derive(Clone)]
pub struct Expr {
    pub kind: ExprKind,
    /// Empty for an expression no source wrote.
    pub span: Span,
}

/// Two expressions are equal when they are written alike, wherever that is.
impl PartialEq for Expr {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Eq for Expr {}

impl std::fmt::Debug for Expr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.kind.fmt(f)
    }
}

impl From<ExprKind> for Expr {
    fn from(kind: ExprKind) -> Self {
        let span = Span { start: 0, end: 0 };
        Self { kind, span }
    }
}

/// What an expression is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    Int(u64),
    Float(String),
    Str(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Ident(String),
    Wildcard,
    Path(Vec<String>),
    Field {
        target: Box<Expr>,
        field: String,
    },
    Call {
        callee: Box<Expr>,
        turbofish: Vec<TypeExpr>,
        args: Vec<Expr>,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
    },
    Try(Box<Expr>),
    As {
        expr: Box<Expr>,
        ty: TypeExpr,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Tuple(Vec<Expr>),
    Array(Vec<Expr>),
    StructLit {
        name: Option<String>,
        fields: Vec<(String, Option<Expr>)>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    /// `@name(..)` given as an argument of another annotation.
    Annotation(Box<Annotation>),
    /// A `match` whose arms give a value.
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// `inspect file using Format`, which yields a typed value.
    InspectAs {
        target: Box<Expr>,
        format: String,
    },
    Inspect {
        target: Box<Expr>,
        clauses: Vec<InspectClause>,
    },
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Eq,
    Ne,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// `===`: identity.
    Same,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    /// `~`: every bit inverted.
    BitNot,
    Neg,
    Ref,
    RefMut,
}
