//! Abstract Syntax Tree (AST) definitions for Lunitte v0.1.

use crate::token::Span;

/// Root AST node for a Lunitte source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub items: Vec<Item>,
}

/// Top-level declarations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Format(FormatDecl),
    Fn(FnDecl),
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
    pub span: Span,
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
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub errors: Vec<TypeExpr>,
    pub caps: Vec<Expr>,
    pub body: Block,
    pub span: Span,
}

/// Function parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
}

/// Type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Path(Vec<String>),
    Void,
    Ref { mutable: bool, inner: Box<Self> },
    Array { len: Box<Expr>, elem: Box<Self> },
}

/// Block of statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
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
}

/// Arm of a `match` expression/statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub pattern: Expr,
    pub body: Stmt,
}

/// Clause inside an `inspect <target> { ... }` expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectClause {
    pub name: String,
    pub using_format: Option<String>,
    pub nested: Vec<String>,
}

/// Expression node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Int(u64),
    Str(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Ident(String),
    Wildcard,
    Path(Vec<String>),
    Field {
        target: Box<Self>,
        field: String,
    },
    Call {
        callee: Box<Self>,
        turbofish: Vec<TypeExpr>,
        args: Vec<Self>,
    },
    Index {
        target: Box<Self>,
        index: Box<Self>,
    },
    Range {
        start: Box<Self>,
        end: Box<Self>,
        inclusive: bool,
    },
    Try(Box<Self>),
    As {
        expr: Box<Self>,
        ty: TypeExpr,
    },
    Binary {
        op: BinaryOp,
        left: Box<Self>,
        right: Box<Self>,
    },
    Tuple(Vec<Self>),
    Array(Vec<Self>),
    StructLit {
        name: Option<String>,
        fields: Vec<(String, Option<Self>)>,
    },
    Inspect {
        target: Box<Self>,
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
}
