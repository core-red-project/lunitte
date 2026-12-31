//! What checking learned about each expression, for the compiler.

use crate::reflect::Reflect;
use crate::types::Type;
use lunitte_syntax::ast::Expr;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
/// What checking learned about a program, for lowering and for tools.
pub struct Facts {
    types: HashMap<usize, Type>,
    wraps: HashMap<usize, u8>,
    derefs: HashSet<usize>,
    binds: HashSet<usize>,
    through: HashSet<usize>,
    reflections: HashMap<usize, Reflect>,
    formats: HashMap<String, Type>,
    /// Values that are not objects, used where an interface is expected.
    interfaces: HashMap<usize, Type>,
    /// What is allowed but should not stay.
    pub warnings: Vec<Warning>,
    /// What `lunitte lint` says on top of the warnings.
    pub lints: Vec<Warning>,
    /// Each field or method the program names, for tools that follow names.
    pub uses: Vec<MemberUse>,
    /// Each local the program declares, with the type it got.
    pub bindings: Vec<Binding>,
}

/// A member named somewhere in an expression or statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberUse {
    /// Empty for the root file.
    pub module: String,
    /// The name is the first such written in here.
    pub span: lunitte_syntax::Span,
    /// The type that declares the member.
    pub owner: String,
    /// Its name.
    pub name: String,
}

/// A local and its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Empty for the root file.
    pub module: String,
    /// The statement or declaration that introduces it.
    pub span: lunitte_syntax::Span,
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Something allowed but probably not meant.
pub struct Warning {
    /// The diagnostic code.
    pub code: &'static str,
    /// Empty for the root file.
    pub module: String,
    /// Where it is written, in bytes of the source.
    pub span: Option<lunitte_syntax::Span>,
    /// What went wrong, for a person to read.
    pub message: String,
}

fn key(expr: &Expr) -> usize {
    std::ptr::from_ref(expr).addr()
}

fn optional_depth(ty: &Type) -> u8 {
    match ty {
        Type::Optional(inner) => optional_depth(inner).saturating_add(1),
        _ => 0,
    }
}

impl Facts {
    /// What `inspect file using name` yields, for a `format` that an `inspect`
    /// with clauses names.
    #[must_use]
    pub fn format(&self, name: &str) -> Option<&Type> {
        self.formats.get(name)
    }

    pub(crate) fn declare_format(&mut self, name: &str, record: Type) {
        self.formats.insert(name.to_owned(), record);
    }

    pub(crate) fn record(&mut self, expr: &Expr, found: &Type, expected: Option<&Type>) {
        let key = key(expr);
        if let Some(expected) = expected {
            let wraps = optional_depth(expected).saturating_sub(optional_depth(found));
            if wraps > 0 && *found != Type::Unknown {
                self.wraps.insert(key, wraps);
            } else {
                self.wraps.remove(&key);
            }
            let by_value = !matches!(expected, Type::Ref(..) | Type::Param(_) | Type::Unknown);
            if by_value && matches!(found, Type::Ref(..)) {
                self.derefs.insert(key);
            }
        }
        self.types.insert(key, found.clone());
    }

    pub(crate) fn use_as_interface(&mut self, expr: &Expr, interface: Type) {
        self.interfaces.insert(key(expr), interface);
    }

    /// The interface `expr`, a `struct` or `enum`, is used as.
    #[must_use]
    pub fn used_as_interface(&self, expr: &Expr) -> Option<&Type> {
        self.interfaces.get(&key(expr))
    }

    pub(crate) fn bind(&mut self, pattern: &Expr) {
        self.binds.insert(key(pattern));
    }

    pub(crate) fn write_through(&mut self, target: &Expr) {
        self.through.insert(key(target));
    }

    /// Whether assigning to `target` writes what it refers to.
    #[must_use]
    pub fn writes_through(&self, target: &Expr) -> bool {
        self.through.contains(&key(target))
    }

    pub(crate) fn reflect(&mut self, subject: &Expr, value: Reflect) {
        self.reflections.insert(key(subject), value);
    }

    /// What a reflection call whose first argument is `subject` evaluates to.
    #[must_use]
    pub fn reflection(&self, subject: &Expr) -> Option<&Reflect> {
        self.reflections.get(&key(subject))
    }

    /// The type of `expr` before any implicit conversion.
    #[must_use]
    pub fn ty(&self, expr: &Expr) -> &Type {
        self.types.get(&key(expr)).unwrap_or(&Type::Unknown)
    }

    /// How many `Some` the context adds around `expr`.
    #[must_use]
    pub fn wraps(&self, expr: &Expr) -> u8 {
        self.wraps.get(&key(expr)).copied().unwrap_or(0)
    }

    /// Whether `expr` is a reference used where a value is wanted.
    #[must_use]
    pub fn derefs(&self, expr: &Expr) -> bool {
        self.derefs.contains(&key(expr))
    }

    /// Whether a `match` pattern introduces a name.
    #[must_use]
    pub fn binds(&self, pattern: &Expr) -> bool {
        self.binds.contains(&key(pattern))
    }
}
