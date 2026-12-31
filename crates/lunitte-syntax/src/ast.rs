//! Abstract Syntax Tree (AST) definitions for Lunitte v0.1.

use crate::token::Span;

/// Root AST node for a Lunitte source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Every declaration, in the order written.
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
    /// A `format` declaration.
    Format(FormatDecl),
    /// A function.
    Fn(FnDecl),
    /// A path, and the name it is known by here when `as` changes it.
    Use(Vec<String>, Option<String>),
    /// A `struct`.
    Struct(StructDecl),
    /// A `class`.
    Class(ClassDecl),
    /// An `enum`.
    Enum(EnumDecl),
    /// An `interface`.
    Interface(InterfaceDecl),
    /// An `impl` block.
    Impl(ImplDecl),
    /// An `annotation` declaration.
    Annotation(AnnotationDecl),
}

/// `@name(args)` written before a declaration or member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    /// Its name.
    pub name: String,
    /// The arguments, in the order written.
    pub args: Vec<Expr>,
    /// The `name:` of each argument written by name, parallel to `args`.
    pub names: Vec<Option<String>>,
}

/// Generic parameter with its interface bounds (`T: Ord + Eq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    /// Its name.
    pub name: String,
    /// The interfaces the argument must implement.
    pub bounds: Vec<TypeExpr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
/// Who may see a declaration or member.
pub enum Visibility {
    #[default]
    /// The module only; the meaning of writing neither `pub` nor `protected`.
    Default,
    /// The class and its subclasses.
    Protected,
    /// Everyone who imports the module.
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A field of a `struct` or `class`.
pub struct FieldDecl {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: TypeExpr,
    /// Who may see it.
    pub visibility: Visibility,
    /// Whether it was declared `let mut`.
    pub mutable: bool,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A `struct` declaration.
pub struct StructDecl {
    /// Its name.
    pub name: String,
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// Its fields.
    pub fields: Vec<FieldDecl>,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A `class` declaration.
pub struct ClassDecl {
    /// Its name.
    pub name: String,
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// Whether it was declared `open`, so that it can be extended.
    pub open: bool,
    /// Whether it was declared `abstract`.
    pub is_abstract: bool,
    /// The base class.
    pub extends: Option<TypeExpr>,
    /// The interfaces it implements.
    pub implements: Vec<TypeExpr>,
    /// Its fields.
    pub fields: Vec<FieldDecl>,
    /// Its methods.
    pub methods: Vec<FnDecl>,
    /// The annotations written on it.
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
/// An `enum` declaration.
pub struct EnumDecl {
    /// Its name.
    pub name: String,
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// Its variants, each with the types of its data.
    pub variants: Vec<(String, Vec<TypeExpr>)>,
    /// What annotates each variant, parallel to `variants`.
    pub variant_annotations: Vec<Vec<Annotation>>,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// An `interface` declaration.
pub struct InterfaceDecl {
    /// Its name.
    pub name: String,
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// The interfaces it extends.
    pub extends: Vec<TypeExpr>,
    /// Its methods.
    pub methods: Vec<FnDecl>,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

/// `impl Type { }` or `impl Interface for Type { }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDecl {
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// The interface implemented, in `impl I for T`.
    pub interface: Option<TypeExpr>,
    /// The type the methods are added to.
    pub target: TypeExpr,
    /// Its methods.
    pub methods: Vec<FnDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// An `annotation` declaration.
pub struct AnnotationDecl {
    /// Its name.
    pub name: String,
    /// Its parameters.
    pub params: Vec<Param>,
    /// `name: Type = value`, parallel to `params`.
    pub defaults: Vec<Option<Expr>>,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// How a method takes the value it is called on.
pub enum Receiver {
    /// `self`.
    Value,
    /// `&self`.
    Ref,
    /// `&mut self`.
    RefMut,
}

/// Declarative format definition (`format Png { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatDecl {
    /// Its name.
    pub name: String,
    /// The `mime` of the files.
    pub mime: Option<String>,
    /// The file name extensions.
    pub ext: Vec<String>,
    /// The `sig` block, which recognizes a file.
    pub sig: Option<SigBlock>,
    /// The `layout` block, which reads it.
    pub layout: Option<LayoutBlock>,
    /// The entries of `meta`, each a name and how it is computed.
    pub meta: Vec<(String, Expr)>,
    /// Base format; already merged into this declaration by the parser.
    pub extends: Option<String>,
    /// Conditions over `layout` that must hold.
    pub require: Vec<Expr>,
    /// Where it is written, in bytes of the source.
    pub span: Span,
    /// Its own annotations; `@endian` is already applied to the layout.
    pub annotations: Vec<Annotation>,
}

/// Signature block (`sig @0 { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigBlock {
    /// Where it starts.
    pub offset: Option<Expr>,
    /// The bytes a file may start with there.
    pub patterns: Vec<Expr>,
}

/// Binary layout block (`layout @8 { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutBlock {
    /// Where it starts.
    pub offset: Option<Expr>,
    /// Its fields.
    pub fields: Vec<LayoutField>,
}

/// Named field inside a `layout`, `struct`, or `chunk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutField {
    /// Its name.
    pub name: String,
    /// `@offset`: read out of line without moving the sequential cursor.
    pub offset: Option<Expr>,
    /// What is read and how.
    pub spec: FieldSpec,
    /// `== value`: the field must equal this.
    pub constraint: Option<Expr>,
    /// `derive expr`: computed from other fields, checked when reading.
    pub derive: Option<Expr>,
    /// Whether an extending format may replace this field.
    pub open: bool,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

/// Specification of a binary layout field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldSpec {
    /// Parsed `chunk`, already expanded to `len`, `kind`, `data`, `crc`.
    /// `data` must span exactly `len` bytes.
    Chunk {
        /// The name each element has inside the block.
        binding: Option<String>,
        /// Its fields.
        fields: Vec<LayoutField>,
    },
    /// `bits { a: u1, b: u7 }`, most significant bit first unless `lsb`.
    Bits {
        /// Whether bits are taken from the least significant.
        lsb_first: bool,
        /// Each name and its width in bits.
        fields: Vec<(String, u8)>,
    },
    /// A layout chosen by a value; a `None` pattern is `_`.
    Match {
        /// The value that chooses the arm.
        on: Expr,
        /// Each pattern, `None` for `_`, and what is read then.
        arms: Vec<(Option<Expr>, Self)>,
    },
    /// `value expr`: computed from earlier fields, reads nothing.
    Value(Expr),
    /// The bytes of `input` decoded by `Deflate`, `Zlib`, or another format.
    Via {
        /// What reads the bytes to be decoded.
        input: Box<Self>,
        /// The name of the codec.
        codec: String,
    },
    /// `[len]` of something.
    Array {
        /// Its length.
        len: Expr,
        /// The element.
        elem: Box<Self>,
    },
    /// `repeat … until`.
    Repeat {
        /// What it applies to.
        inner: Box<Self>,
        /// The name each element has inside the block.
        binding: Option<String>,
        /// The condition that ends the repetition.
        until: Expr,
    },
    /// A nested `struct`.
    Struct {
        /// Its fields.
        fields: Vec<LayoutField>,
    },
    /// A type by name, possibly verified.
    Typed {
        /// Its type.
        ty: TypeExpr,
        /// The checksum it must match.
        verify: Option<VerifyClause>,
    },
}

/// Checksum verification clause (`verify CRC32 { covers: kind..data }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyClause {
    /// The checksum's name, as in `CRC32`.
    pub algorithm: String,
    /// The fields it is computed over.
    pub covers: Expr,
}

/// Function declaration (`fn name(...) -> Ret ! Err with cap::read(...) { ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    /// Its name.
    pub name: String,
    /// Its type parameters.
    pub generics: Vec<GenericParam>,
    /// How it takes `self`, if it does.
    pub receiver: Option<Receiver>,
    /// Who may see it.
    pub visibility: Visibility,
    /// Whether a subclass may override it.
    pub open: bool,
    /// Whether it has no body and subclasses must give one.
    pub is_abstract: bool,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
    /// Its parameters.
    pub params: Vec<Param>,
    /// The return type.
    pub ret: TypeExpr,
    /// The errors declared after `!`.
    pub errors: Vec<TypeExpr>,
    /// The capabilities declared after `with`.
    pub caps: Vec<Expr>,
    /// `None` for abstract, interface, and native signatures.
    pub body: Option<Block>,
    /// Where it is written, in bytes of the source.
    pub span: Span,
}

/// Function parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: TypeExpr,
    /// The annotations written on it.
    pub annotations: Vec<Annotation>,
}

/// Type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    /// A name, possibly qualified.
    Path(Vec<String>),
    /// `void`.
    Void,
    /// `&T` or `&mut T`.
    Ref {
        /// Whether it is `&mut`.
        mutable: bool,
        /// What it applies to.
        inner: Box<Self>,
    },
    /// `[N]T`.
    Array {
        /// Its length.
        len: Box<Expr>,
        /// The element.
        elem: Box<Self>,
    },
    /// `[]T`.
    Slice(Box<Self>),
    /// `T?`.
    Optional(Box<Self>),
    /// A name with type arguments.
    Generic {
        /// The segments of a name.
        path: Vec<String>,
        /// The arguments, in the order written.
        args: Vec<Self>,
    },
    /// `(A, B)`, of two or more: one in parentheses is only grouped.
    Tuple(Vec<Self>),
}

/// Block of statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The statements, in order.
    pub stmts: Vec<Stmt>,
    /// Where each statement starts, parallel to `stmts`.
    pub spans: Vec<Span>,
}

/// Imperative statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    /// `let`.
    Let {
        /// Whether it was declared `mut`.
        mutable: bool,
        /// Its name.
        name: String,
        /// Its type.
        ty: Option<TypeExpr>,
        /// The value given.
        value: Expr,
    },
    /// `defer`.
    Defer(Expr),
    /// `return`.
    Return(Option<Expr>),
    /// `emit`.
    Emit(Expr),
    /// `for`.
    For {
        /// The loop variable.
        binding: String,
        /// Its type.
        ty: Option<TypeExpr>,
        /// What is iterated.
        iter: Expr,
        /// The statements repeated.
        body: Block,
    },
    /// `if`.
    If {
        /// The condition.
        cond: Expr,
        /// What runs when it holds.
        then_branch: Block,
        /// What runs otherwise.
        else_branch: Option<Block>,
    },
    /// `match` as a statement.
    Match {
        /// The value matched.
        scrutinee: Expr,
        /// The arms, in the order tried.
        arms: Vec<MatchArm>,
    },
    /// An expression evaluated for its effect.
    Expr(Expr),
    /// An assignment.
    Assign {
        /// The place stored into.
        target: Expr,
        /// The value stored.
        value: Expr,
    },
    /// `while`.
    While {
        /// The condition.
        cond: Expr,
        /// The statements it runs.
        body: Block,
    },
    /// `break`.
    Break,
    /// `continue`.
    Continue,
    /// A block.
    Block(Block),
}

/// Arm of a `match` expression/statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    /// The pattern, written with the expression grammar.
    pub pattern: Expr,
    /// `pattern if guard`: the arm is taken only if this holds.
    pub guard: Option<Expr>,
    /// What the arm does.
    pub body: Stmt,
}

/// Clause inside an `inspect <target> { ... }` expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectClause {
    /// Its name.
    pub name: String,
    /// The format named after `using`.
    pub using_format: Option<String>,
    /// The names inside the braces.
    pub nested: Vec<String>,
}

/// Expression node: what it is, and the source it was written in.
#[derive(Clone)]
pub struct Expr {
    /// What kind of expression it is.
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
    /// An integer literal.
    Int(u64),
    /// A float literal.
    Float(String),
    /// A text literal.
    Str(String),
    /// A `b"…"` literal.
    Bytes(Vec<u8>),
    /// `true` or `false`.
    Bool(bool),
    /// A name.
    Ident(String),
    /// `_`.
    Wildcard,
    /// `a::b`.
    Path(Vec<String>),
    /// `target.field`.
    Field {
        /// What it applies to.
        target: Box<Expr>,
        /// The member's name.
        field: String,
    },
    /// A call.
    Call {
        /// What is called.
        callee: Box<Expr>,
        /// The types written after `::<`.
        turbofish: Vec<TypeExpr>,
        /// The arguments, in the order written.
        args: Vec<Expr>,
    },
    /// `target[index]`.
    Index {
        /// What it applies to.
        target: Box<Expr>,
        /// The register of the index.
        index: Box<Expr>,
    },
    /// `a..b` or `a..=b`.
    Range {
        /// The first value.
        start: Box<Expr>,
        /// The end.
        end: Box<Expr>,
        /// Whether the end is included.
        inclusive: bool,
    },
    /// `try`.
    Try(Box<Expr>),
    /// `as`.
    As {
        /// The value.
        expr: Box<Expr>,
        /// Its type.
        ty: TypeExpr,
    },
    /// An operator between two values.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left operand.
        left: Box<Expr>,
        /// The right operand.
        right: Box<Expr>,
    },
    /// A tuple.
    Tuple(Vec<Expr>),
    /// A list literal.
    Array(Vec<Expr>),
    /// A `struct` or `class` literal.
    StructLit {
        /// The type named.
        name: Option<String>,
        /// Each field and its value, `None` when it has the field's name.
        fields: Vec<(String, Option<Expr>)>,
    },
    /// An operator before a value.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// The value.
        expr: Box<Expr>,
    },
    /// `@name(..)` given as an argument of another annotation.
    Annotation(Box<Annotation>),
    /// A `match` whose arms give a value.
    Match {
        /// The value matched.
        scrutinee: Box<Expr>,
        /// The arms, in the order tried.
        arms: Vec<MatchArm>,
    },
    /// `inspect file using Format`, which yields a typed value.
    InspectAs {
        /// What it applies to.
        target: Box<Expr>,
        /// The format named after `using`.
        format: String,
    },
    /// `inspect` with clauses.
    Inspect {
        /// What it applies to.
        target: Box<Expr>,
        /// What is asked for.
        clauses: Vec<InspectClause>,
    },
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `===`: identity.
    Same,
    /// `&`
    BitAnd,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// An operator written before its value.
pub enum UnaryOp {
    /// `!`
    Not,
    /// `~`: every bit inverted.
    BitNot,
    /// `-`
    Neg,
    /// `&`
    Ref,
    /// `&mut`
    RefMut,
}
