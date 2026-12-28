//! What checking learned about each expression, for the compiler.

use crate::reflect::Reflect;
use crate::types::Type;
use lunitte_syntax::ast::Expr;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub struct Facts {
    types: HashMap<usize, Type>,
    wraps: HashMap<usize, u8>,
    derefs: HashSet<usize>,
    binds: HashSet<usize>,
    through: HashSet<usize>,
    reflections: HashMap<usize, Reflect>,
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
