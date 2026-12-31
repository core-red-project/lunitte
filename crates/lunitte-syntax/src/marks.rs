//! Where each name is written and what part it plays, as the parser met them,
//! for tools that follow names. Nothing that compiles reads this.

use crate::token::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// What follows is inside, until the matching [`Mark::Close`].
    Open(Frame),
    Close,
    Name(Span, Role),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Where local names end.
    Block,
    /// A function: its generics, parameters and body.
    Function,
    /// The members of the type called this.
    Type(String),
    /// A `format`, whose layout names its own expressions see.
    Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declared {
    Function,
    Struct,
    Class,
    Enum,
    Interface,
    Format,
    Annotation,
    Field,
    Variant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Declaration(Declared),
    /// A local name that is visible from here on.
    Bind,
    /// A name of a local or of a declaration.
    Use,
    /// A name in a `match` pattern: what it names if something does, and
    /// otherwise a local it declares.
    Pattern,
    /// What follows `::`.
    Segment,
    /// What follows `.`.
    Member,
    /// A field written in a literal of the type called this.
    Initialize(String),
    /// The last part of a `use`, with the whole path.
    Import(Vec<String>),
    /// What a `use` calls it here.
    Alias(Vec<String>),
}
