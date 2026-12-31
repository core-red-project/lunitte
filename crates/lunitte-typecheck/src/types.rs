//! Semantic types and the declaration table they refer to.

use lunitte_syntax::ast::{Expr, Receiver, Visibility};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
/// The type of a value.
pub enum Type {
    /// No value.
    Void,
    /// `bool`.
    Bool,
    /// `str`.
    Str,
    /// `None` is an integer literal that has not picked a width.
    Int(Option<&'static str>),
    /// A float, of a width once it is known.
    Float(Option<&'static str>),
    /// A declared type and its type arguments.
    Named(String, Vec<Type>),
    /// A type parameter.
    Param(String),
    /// A fixed array.
    Array(Box<Type>),
    /// A list.
    Slice(Box<Type>),
    /// `T?`.
    Optional(Box<Type>),
    /// A reference, mutable or not.
    Ref(bool, Box<Type>),
    /// A tuple.
    Tuple(Vec<Type>),
    /// A struct produced by a `format` layout.
    Record(Rc<Record>),
    /// A call that can fail and has not been handled yet.
    Fallible(Box<Type>, Vec<String>),
    /// The caught error of a call that fails with more than one enum.
    ErrorSet(Vec<String>),
    /// Follows a reported error, so it is compatible with everything.
    Unknown,
}

impl Type {
    /// The element of a list that `sum`, `count` and `find` take: an integer
    /// of at most 64 bits.
    #[must_use]
    pub fn scanned(&self) -> Option<&Self> {
        let (Self::Slice(item) | Self::Array(item)) = self else {
            return None;
        };
        let narrow = !matches!(**item, Self::Int(Some("u128" | "i128")));
        (matches!(**item, Self::Int(_)) && narrow).then_some(item)
    }
}

pub const INTS: [&str; 14] = [
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "usize",
    "Offset",
    "Length",
    "ByteCount",
];
/// `f128` is stored exactly but has no arithmetic: convert it with `as f64`.
pub const FLOATS: [&str; 3] = ["f32", "f64", "f128"];

impl Type {
    #[must_use]
    /// The declared type of this name, without arguments.
    pub fn named(name: &str) -> Self {
        Self::Named(name.to_owned(), Vec::new())
    }

    /// Looks through `&` and `&mut`.
    #[must_use]
    pub fn peeled(&self) -> &Self {
        match self {
            Self::Ref(_, inner) => inner.peeled(),
            other => other,
        }
    }

    /// Whether some part of the type could not be determined.
    pub fn is_partial(&self) -> bool {
        match self {
            Self::Unknown => true,
            Self::Named(_, ts) | Self::Tuple(ts) => ts.iter().any(Self::is_partial),
            Self::Array(t)
            | Self::Slice(t)
            | Self::Optional(t)
            | Self::Ref(_, t)
            | Self::Fallible(t, _) => t.is_partial(),
            _ => false,
        }
    }

    #[must_use]
    /// Whether arithmetic applies to it.
    pub fn is_numeric(&self) -> bool {
        matches!(self.peeled(), Self::Int(_) | Self::Float(_))
    }

    /// Replaces generic parameters by their arguments.
    #[must_use]
    pub fn substitute(&self, map: &BTreeMap<String, Type>) -> Type {
        let sub = |t: &Type| Box::new(t.substitute(map));
        let all = |ts: &[Type]| ts.iter().map(|t| t.substitute(map)).collect();
        match self {
            Self::Param(name) => map.get(name).cloned().unwrap_or_else(|| self.clone()),
            Self::Named(name, args) => Self::Named(name.clone(), all(args)),
            Self::Array(t) => Self::Array(sub(t)),
            Self::Slice(t) => Self::Slice(sub(t)),
            Self::Optional(t) => Self::Optional(sub(t)),
            Self::Ref(m, t) => Self::Ref(*m, sub(t)),
            Self::Tuple(ts) => Self::Tuple(all(ts)),
            Self::Fallible(t, e) => Self::Fallible(sub(t), e.clone()),
            other => other.clone(),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |ts: &[Type]| {
            ts.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self {
            Self::Void => f.write_str("void"),
            Self::Bool => f.write_str("bool"),
            Self::Str => f.write_str("str"),
            Self::Int(n) => f.write_str(n.unwrap_or("integer")),
            Self::Float(n) => f.write_str(n.unwrap_or("float")),
            Self::Named(n, a) if a.is_empty() => f.write_str(n),
            Self::Named(n, a) => write!(f, "{n}<{}>", list(a)),
            Self::Param(n) => f.write_str(n),
            Self::Array(t) => write!(f, "[_]{t}"),
            Self::Slice(t) => write!(f, "[]{t}"),
            // Without them the `?` would belong to what is inside.
            Self::Optional(t) if matches!(**t, Self::Array(_) | Self::Slice(_) | Self::Ref(..)) => {
                write!(f, "({t})?")
            }
            Self::Optional(t) => write!(f, "{t}?"),
            Self::Ref(true, t) => write!(f, "&mut {t}"),
            Self::Ref(false, t) => write!(f, "&{t}"),
            Self::Tuple(ts) => write!(f, "({})", list(ts)),
            Self::Record(_) => f.write_str("format record"),
            Self::Fallible(t, e) => write!(f, "{t} ! {}", e.join(", ")),
            Self::ErrorSet(e) => write!(f, "{}", e.join(" | ")),
            Self::Unknown => f.write_str("?"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Struct,
    Class,
    Enum,
    Interface,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub visibility: Visibility,
    pub mutable: bool,
}

/// What `inspect` or a cursor yields for a `format`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Record {
    pub fields: Vec<(String, Type)>,
    /// The fields marked `@deprecated`, with the reason given, if any.
    pub deprecated: BTreeMap<String, Option<String>>,
}

impl std::ops::Deref for Record {
    type Target = Vec<(String, Type)>;

    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}

#[derive(Debug, Clone)]
pub struct AnnotationParam {
    pub name: String,
    pub ty: Type,
    pub default: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct Sig {
    pub generics: Vec<(String, Vec<Type>)>,
    pub receiver: Option<Receiver>,
    pub params: Vec<(String, Type)>,
    pub ret: Type,
    pub errors: Vec<String>,
    /// `(is_write, target)` pairs from the `with` clause.
    pub caps: Vec<(bool, Expr)>,
    pub visibility: Visibility,
    pub open: bool,
    pub is_abstract: bool,
    pub has_body: bool,
    /// The type that declares the method, empty for free functions.
    pub owner: String,
    /// The module that declares it, empty for the root file.
    pub module: String,
}

/// The bounds of each generic parameter in scope.
pub type Bounds = BTreeMap<String, Vec<Type>>;

impl Sig {
    /// Whether a parameter is of the type that implements the method.
    pub fn takes_self(&self) -> bool {
        let none = BTreeMap::from([("Self".to_owned(), Type::Void)]);
        self.params.iter().any(|p| p.1.substitute(&none) != p.1)
    }
}

impl Sig {
    pub fn result(&self, ret: Type) -> Type {
        if self.errors.is_empty() {
            ret
        } else {
            Type::Fallible(Box::new(ret), self.errors.clone())
        }
    }
}

#[derive(Debug, Clone)]
pub struct Def {
    pub kind: DefKind,
    pub generics: Vec<(String, Vec<Type>)>,
    pub fields: Vec<Field>,
    pub methods: BTreeMap<String, Sig>,
    pub variants: Vec<(String, Vec<Type>)>,
    pub open: bool,
    pub is_abstract: bool,
    pub base: Option<Type>,
    /// Implemented interfaces, or extended ones for an interface.
    pub interfaces: Vec<Type>,
    pub prelude: bool,
}

impl Def {
    pub fn new(kind: DefKind, prelude: bool) -> Self {
        Self {
            kind,
            generics: Vec::new(),
            fields: Vec::new(),
            methods: BTreeMap::new(),
            variants: Vec::new(),
            open: false,
            is_abstract: false,
            base: None,
            interfaces: Vec::new(),
            prelude,
        }
    }

    pub fn bindings(&self, args: &[Type]) -> BTreeMap<String, Type> {
        self.generics
            .iter()
            .map(|(n, _)| n.clone())
            .zip(args.iter().cloned())
            .collect()
    }
}

/// Something a value has, as an editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Whether it is a method rather than a field.
    pub method: bool,
    /// The type that declares it, empty for what the language has built in.
    pub owner: String,
}

#[derive(Debug, Default)]
pub struct Table {
    pub defs: BTreeMap<String, Def>,
    pub fns: BTreeMap<String, Sig>,
    pub formats: BTreeMap<String, Type>,
    pub annotations: BTreeMap<String, Vec<AnnotationParam>>,
    /// The kinds of declaration each annotation with a `@target` may annotate.
    pub targets: BTreeMap<String, Vec<String>>,
    /// The `@inherited` annotations: a subclass has those of its base.
    pub inherited: BTreeSet<String>,
}

impl Table {
    /// The class and its bases, or the type alone, with generics applied.
    pub fn chain(&self, ty: &Type) -> Vec<(String, Vec<Type>)> {
        let mut out: Vec<(String, Vec<Type>)> = Vec::new();
        let mut next = Some(ty.clone());
        while let Some(Type::Named(name, args)) = next {
            if out.iter().any(|(n, _)| *n == name) {
                break;
            }
            let Some(def) = self.defs.get(&name) else {
                break;
            };
            next = def
                .base
                .as_ref()
                .map(|b| b.substitute(&def.bindings(&args)));
            out.push((name, args));
        }
        out
    }

    /// Every type `ty` can stand in for, including itself.
    pub fn supertypes(&self, ty: &Type) -> Vec<Type> {
        let mut out = vec![ty.clone()];
        let mut i = 0;
        while i < out.len() {
            if let Type::Named(name, args) = out[i].clone()
                && let Some(def) = self.defs.get(&name)
            {
                let map = def.bindings(&args);
                for parent in def.base.iter().chain(&def.interfaces) {
                    let parent = parent.substitute(&map);
                    if !out.contains(&parent) {
                        out.push(parent);
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// What `Self` of `interface` is for `ty`: the highest class that already
    /// implements it, so that every subclass takes the same parameters.
    pub fn self_type(&self, ty: &Type, interface: &str) -> Type {
        self.chain(ty)
            .into_iter()
            .map(|(name, args)| Type::Named(name, args))
            .filter(|class| {
                self.supertypes(class)
                    .iter()
                    .any(|t| matches!(t, Type::Named(n, _) if n == interface))
            })
            .last()
            .unwrap_or_else(|| ty.clone())
    }

    /// Whether `ty` is an interface that asks for another value of the very
    /// type that implements it, which one of its values cannot promise.
    pub fn takes_self(&self, ty: &Type) -> bool {
        let interface = |t: &Type| {
            let Type::Named(name, _) = t else {
                return None;
            };
            self.defs.get(name).filter(|d| d.kind == DefKind::Interface)
        };
        interface(ty).is_some()
            && self
                .supertypes(ty)
                .iter()
                .any(|t| interface(t).is_some_and(|d| d.methods.values().any(Sig::takes_self)))
    }

    /// `ty` and every type it stands in for, `generics` giving the bounds of
    /// the parameters in scope.
    pub fn supertypes_of(&self, ty: &Type, generics: &Bounds) -> Vec<Type> {
        match ty {
            Type::Param(p) => generics
                .get(p)
                .into_iter()
                .flatten()
                .flat_map(|b| self.supertypes(b))
                .collect(),
            _ => self.supertypes(ty),
        }
    }

    /// Whether `ty` satisfies `bound`, type arguments included. Every value
    /// can be compared with `==`; numbers and `str` are also ordered.
    pub fn satisfies(&self, ty: &Type, bound: &Type, generics: &Bounds) -> bool {
        match bound {
            _ if *ty == Type::Unknown => true,
            Type::Named(name, _) if name == "Eq" => !matches!(ty, Type::Void | Type::Fallible(..)),
            Type::Named(name, _)
                if name == "Ord" && matches!(ty, Type::Int(_) | Type::Float(_) | Type::Str) =>
            {
                true
            }
            _ => !self.takes_self(ty) && self.supertypes_of(ty, generics).contains(bound),
        }
    }

    /// The bounds that the type arguments written in `ty` do not meet.
    pub fn unmet(&self, ty: &Type, generics: &Bounds) -> Vec<String> {
        let mut out = Vec::new();
        self.unmet_into(ty, generics, &mut out);
        out
    }

    fn unmet_into(&self, ty: &Type, generics: &Bounds, out: &mut Vec<String>) {
        match ty {
            Type::Named(name, args) => {
                if let Some(def) = self.defs.get(name) {
                    let map = def.bindings(args);
                    for ((_, bounds), arg) in def.generics.iter().zip(args) {
                        for bound in bounds {
                            let bound = bound.substitute(&map);
                            if !self.satisfies(arg, &bound, generics) {
                                out.push(format!("`{arg}` does not implement `{bound}`"));
                            }
                        }
                    }
                }
                for t in args {
                    self.unmet_into(t, generics, out);
                }
            }
            Type::Tuple(all) => all.iter().for_each(|t| self.unmet_into(t, generics, out)),
            Type::Array(t)
            | Type::Slice(t)
            | Type::Optional(t)
            | Type::Ref(_, t)
            | Type::Fallible(t, _) => self.unmet_into(t, generics, out),
            _ => {}
        }
    }

    pub fn field(&self, ty: &Type, name: &str) -> Option<(String, Field)> {
        for (owner, args) in self.chain(ty) {
            let def = self.defs.get(&owner)?;
            if let Some(field) = def.fields.iter().find(|f| f.name == name) {
                let mut field = field.clone();
                field.ty = field.ty.substitute(&def.bindings(&args));
                return Some((owner, field));
            }
        }
        None
    }

    /// The names a value of `ty` answers to after a `.`.
    pub fn members(&self, ty: &Type) -> BTreeMap<String, Member> {
        let member = |method, owner: &str| Member {
            method,
            owner: owner.to_owned(),
        };
        let mut out = BTreeMap::new();
        match ty {
            Type::Record(fields) => {
                out.extend(fields.iter().map(|(n, _)| (n.clone(), member(false, ""))));
            }
            Type::Slice(_) | Type::Array(_) | Type::Str => {
                let mut names = vec!["len", "count"];
                if matches!(ty, Type::Slice(_)) {
                    names.push("push");
                }
                names.push(if *ty == Type::Str {
                    "compare"
                } else {
                    "encode"
                });
                if ty.scanned().is_some() {
                    names.extend(["sum", "find"]);
                }
                out.extend(names.into_iter().map(|n| (n.to_owned(), member(true, ""))));
            }
            Type::Int(_) | Type::Float(_) => {
                out.insert("compare".to_owned(), member(true, ""));
            }
            _ => {}
        }
        // What an `impl` or a class adds, whatever the kind of type.
        for parent in self.supertypes_ordered(ty) {
            let Type::Named(owner, _) = parent else {
                continue;
            };
            let Some(def) = self.defs.get(&owner) else {
                continue;
            };
            let fields = def.fields.iter().map(|f| &f.name);
            let methods = def.methods.iter().filter(|m| m.1.receiver.is_some());
            // The nearest declaration is the one a name means.
            let found = fields
                .map(|n| (n, false))
                .chain(methods.map(|(n, _)| (n, true)));
            for (name, method) in found {
                out.entry(name.clone())
                    .or_insert_with(|| member(method, &owner));
            }
        }
        out
    }

    /// Own and inherited methods first, then interface defaults.
    pub fn method(&self, ty: &Type, name: &str) -> Option<Sig> {
        let classes = self.chain(ty).len();
        for (i, parent) in self.supertypes_ordered(ty).into_iter().enumerate() {
            let Type::Named(owner, args) = parent else {
                continue;
            };
            let Some(def) = self.defs.get(&owner) else {
                continue;
            };
            if let Some(sig) = def.methods.get(name) {
                let mut map = def.bindings(&args);
                if i >= classes {
                    map.insert("Self".to_owned(), self.self_type(ty, &owner));
                }
                let mut sig = sig.clone();
                sig.ret = sig.ret.substitute(&map);
                for param in &mut sig.params {
                    param.1 = param.1.substitute(&map);
                }
                return Some(sig);
            }
        }
        None
    }

    fn supertypes_ordered(&self, ty: &Type) -> Vec<Type> {
        let chain: Vec<Type> = self
            .chain(ty)
            .into_iter()
            .map(|(n, a)| Type::Named(n, a))
            .collect();
        let mut rest = self.supertypes(ty);
        rest.retain(|t| !chain.contains(t));
        chain.into_iter().chain(rest).collect()
    }

    pub fn assignable(&self, from: &Type, to: &Type) -> bool {
        use Type as T;
        // Classes and interfaces are references already, so `&File` is `File`.
        let normal = |t: &Type| match t {
            T::Ref(_, inner)
                if matches!(&**inner, T::Named(n, _) if self.defs.get(n)
                    .is_some_and(|d| matches!(d.kind, DefKind::Class | DefKind::Interface))) =>
            {
                (**inner).clone()
            }
            other => other.clone(),
        };
        let (from, to) = (normal(from), normal(to));
        match (&from, &to) {
            (T::Unknown, _)
            | (_, T::Unknown)
            | (T::Int(None), T::Int(_))
            | (T::Float(None), T::Float(_)) => true,
            (T::Optional(f), T::Optional(t)) => self.assignable(f, t),
            (_, T::Optional(t)) => self.assignable(&from, t),
            (T::Array(f) | T::Slice(f), T::Slice(t)) | (T::Array(f), T::Array(t)) => {
                self.assignable(f, t) && self.assignable(t, f)
            }
            (T::Ref(fm, f), T::Ref(tm, t)) => (*fm || !*tm) && self.assignable(f, t),
            (T::Ref(_, f), _) => self.assignable(f, &to),
            (T::Tuple(f), T::Tuple(t)) => {
                f.len() == t.len() && f.iter().zip(t).all(|(f, t)| self.assignable(f, t))
            }
            (T::Named(..), T::Named(..)) => self.supertypes(&from).contains(&to),
            _ => from == to,
        }
    }
}
