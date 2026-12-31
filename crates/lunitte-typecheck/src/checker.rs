//! Collects declarations, validates their relationships, then checks bodies.

// Each grammar rule or language construct reads best as one `match`.
#![allow(clippy::too_many_lines)]

mod annotations;
mod declarations;
use crate::advice::{advice, closest};
use crate::body::Body;
use crate::facts::Facts;
use crate::formats;
use crate::reflect::{self, Reflected};
use crate::types::Member;
use crate::types::{AnnotationParam, Bounds, Def, DefKind, FLOATS, Field, INTS, Sig, Table, Type};
use lunitte_syntax::ast::{
    Annotation, AnnotationDecl, Expr, ExprKind, FieldDecl, FieldSpec, FnDecl, GenericParam, Item,
    LayoutField, Program, TypeExpr, UnaryOp, Visibility,
};
use lunitte_syntax::{Span, lex, parse};
use std::collections::BTreeMap;
use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// Source of the standard library signatures.
pub const PRELUDE: &str = include_str!("std.lun");

/// Static semantic or type error reported by `lunitte-typecheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeError {
    /// Two formats have one name.
    DuplicateFormat(String),
    /// Two functions have one name.
    DuplicateFunction(String),
    /// A `format` that does not exist.
    UnknownFormat(String),
    /// A name that nothing declares.
    UndefinedIdent(String),
    /// A change to something not `mut`.
    ImmutableMutation(String),
    /// A capability the function does not hold.
    MissingCapability {
        /// The function it is about.
        function: String,
        /// The capability it needs.
        required: String,
    },
    /// `try` in a function that declares no error.
    TryWithoutErrorSpec {
        /// The function it is about.
        function: String,
    },
    /// A checksum that is not known.
    InvalidVerifyAlgorithm(String),
    /// A type that does not exist.
    UnknownType(String),
    /// What a `via` names is no codec.
    NotACodec(String),
    /// A field the format does not have.
    UnknownField {
        /// The number of the format.
        format: String,
        /// Its name.
        name: String,
    },
    /// A signature that is not constant.
    NonConstantSignature(String),
    /// A call of something that cannot be called.
    UnsupportedCall(String),
    /// Every other error, told apart by its code.
    Invalid {
        /// Which rule it breaks.
        code: &'static str,
        /// The declaration it is in.
        context: String,
        /// What went wrong, for a person to read.
        message: String,
    },
}

impl TypeError {
    /// The code that names this kind of error in every version.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DuplicateFormat(_) => "E1001",
            Self::DuplicateFunction(_) => "E1002",
            Self::UnknownFormat(_) => "E1003",
            Self::UndefinedIdent(_) => "E1004",
            Self::ImmutableMutation(_) => "E1005",
            Self::MissingCapability { .. } => "E1006",
            Self::TryWithoutErrorSpec { .. } => "E1007",
            Self::InvalidVerifyAlgorithm(_) => "E1008",
            Self::UnknownType(_) => "E1009",
            Self::NotACodec(_) => "E1010",
            Self::UnknownField { .. } => "E1011",
            Self::NonConstantSignature(_) => "E1012",
            Self::UnsupportedCall(_) => "E1013",
            Self::Invalid { code, .. } => code,
        }
    }
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFormat(name) => write!(f, "duplicate format `{name}`"),
            Self::DuplicateFunction(name) => write!(f, "duplicate function `{name}`"),
            Self::UnknownFormat(name) => write!(f, "unknown format `{name}`"),
            Self::UndefinedIdent(name) => write!(f, "undefined identifier `{name}`"),
            Self::ImmutableMutation(name) => {
                write!(f, "cannot mutate immutable binding `{name}`")
            }
            Self::MissingCapability { function, required } => {
                write!(f, "function `{function}` missing capability `{required}`")
            }
            Self::TryWithoutErrorSpec { function } => {
                write!(
                    f,
                    "`try` used in `{function}`, which does not declare `! Error`"
                )
            }
            Self::InvalidVerifyAlgorithm(alg) => {
                write!(f, "unsupported verify algorithm `{alg}`")
            }
            Self::UnknownType(ty) => write!(f, "unknown type `{ty}`"),
            Self::NotACodec(name) => write!(
                f,
                "`{name}` is not a codec: one is a `format`, `Deflate`, `Zlib` or a class \
                 without fields or generics that implements `Codec<T>` for a plain `T`"
            ),
            Self::UnknownField { format, name } => {
                write!(f, "format `{format}` has no field `{name}` in scope here")
            }
            Self::NonConstantSignature(format) => write!(
                f,
                "format `{format}`: `sig` takes literal offsets and byte patterns"
            ),
            Self::UnsupportedCall(call) => write!(f, "`{call}` is not supported"),
            Self::Invalid {
                context, message, ..
            } => write!(f, "in `{context}`: {message}"),
        }
    }
}

/// An error and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Empty for the root file.
    pub module: String,
    /// The statement, or else the declaration, that the error is in.
    pub span: Option<Span>,
    /// The error found.
    pub error: TypeError,
    /// A fact that explains it.
    pub note: Option<String>,
    /// What to do about it.
    pub help: Option<String>,
}

/// Validates every declaration and function body in `program`.
pub fn check_program(program: &Program) -> Result<(), Vec<TypeError>> {
    check_located(program).map_err(|all| all.into_iter().map(|d| d.error).collect())
}

/// Like [`check_program`], keeping the position of each error.
pub fn check_located(program: &Program) -> Result<(), Vec<Diagnostic>> {
    analyze(program).map(|_| ())
}

/// Like [`check_located`], returning what was inferred. The facts are keyed by
/// node address, so they are only valid while `program` is alive and unchanged.
pub fn analyze(program: &Program) -> Result<Facts, Vec<Diagnostic>> {
    let mut checker = run(program).map_err(|diagnostic| vec![*diagnostic])?;
    if checker.errors.is_empty() {
        return Ok(checker.facts);
    }
    let sites = std::mem::take(&mut checker.sites);
    let mut suggestions = std::mem::take(&mut checker.suggestions);
    Err(checker
        .errors
        .into_iter()
        .zip(sites)
        .enumerate()
        .map(|(at, (error, (item, span)))| {
            let (note, help) = advice(&error);
            Diagnostic {
                module: item
                    .and_then(|i| program.modules.get(i).cloned())
                    .unwrap_or_default(),
                span,
                help: suggestions.remove(&at).or(help),
                note,
                error,
            }
        })
        .collect())
}

/// What checking learned, whether or not the program is right, for tools.
#[must_use]
pub fn partial_facts(program: &Program) -> Option<Facts> {
    run(program).ok().map(|checker| checker.facts)
}

/// The field or method name that stands for what is being typed after a `.`.
pub const PROBE: &str = "lunitte_probe";

/// The members of the value in front of the [`PROBE`] of `program`, each with
/// whether it is a method. Whatever else is wrong with it does not matter.
#[must_use]
pub fn members(program: &Program) -> Option<std::collections::BTreeMap<String, Member>> {
    run(program).ok()?.probed
}

/// Checks the whole program. It fails only if the standard library does.
fn run(program: &Program) -> Result<Checker, Box<Diagnostic>> {
    let prelude = lex(PRELUDE)
        .map_err(|e| e.to_string())
        .and_then(|t| parse(&t).map_err(|e| e.to_string()));
    let prelude = match prelude {
        Ok(prelude) => prelude,
        Err(message) => {
            return Err(Box::new(Diagnostic {
                note: None,
                help: None,
                module: "std".to_owned(),
                span: None,
                error: TypeError::Invalid {
                    code: "E0305",
                    context: "std".to_owned(),
                    message,
                },
            }));
        }
    };

    let mut checker = Checker {
        item_names: program.items.iter().map(item_name).collect(),
        ..Checker::default()
    };
    checker.declare(&prelude, true);
    checker.declare(program, false);
    checker.reflected = reflect::collect(program);
    checker.writing_std = true;
    checker.resolve(&prelude, true);
    checker.writing_std = false;
    checker.resolve(program, false);
    checker.hierarchy(program);
    checker.bodies(program);
    checker.endless_generics(program);
    checker.locate(None);
    checker.report_holes();
    checker.locate(None);
    Ok(checker)
}

fn item_name(item: &Item) -> String {
    match item {
        Item::Format(d) => d.name.clone(),
        Item::Fn(d) => d.name.clone(),
        Item::Struct(d) => d.name.clone(),
        Item::Class(d) => d.name.clone(),
        Item::Enum(d) => d.name.clone(),
        Item::Interface(d) => d.name.clone(),
        Item::Annotation(d) => d.name.clone(),
        Item::Impl(_) | Item::Use(..) => String::new(),
    }
}

#[derive(Default)]
pub(crate) struct Checker {
    /// The types of the standard library are being read, not a program's.
    writing_std: bool,
    pub table: Table,
    pub facts: Facts,
    pub reflected: std::collections::BTreeMap<String, Reflected>,
    pub flows: crate::flow::Flows,
    pub errors: Vec<TypeError>,
    /// The members found in front of the [`PROBE`].
    pub probed: Option<std::collections::BTreeMap<String, Member>>,
    /// The module of the item being checked, empty for the root file.
    pub module: String,
    /// The item and span that errors reported from now on belong to.
    item: Option<usize>,
    pub at: Option<Span>,
    sites: Vec<(Option<usize>, Option<Span>)>,
    /// What was likely meant by the error at each index of `errors`.
    suggestions: HashMap<usize, String>,
    /// The name each item of the program declares, empty if none.
    item_names: Vec<String>,
    /// Expressions left without a type, with where they were seen.
    holes: HashMap<*const Expr, Hole>,
}

struct Hole {
    name: String,
    item: Option<usize>,
    at: Option<Span>,
}

impl Checker {
    /// Attributes pending errors to the current position, then moves to `at`.
    pub fn locate(&mut self, at: Option<Span>) {
        self.sites.resize(self.errors.len(), (self.item, self.at));
        self.at = at;
    }

    /// Offers the name of `known` closest to `name` for the last error.
    pub fn suggest<'a>(&mut self, name: &str, known: impl Iterator<Item = &'a str>) {
        if let Some(found) = closest(name, known) {
            let at = self.errors.len().saturating_sub(1);
            let help = format!("did you mean `{found}`?");
            self.suggestions.insert(at, help);
        }
    }

    pub fn current_item(&self) -> usize {
        self.item.unwrap_or_default()
    }

    fn enter(&mut self, program: &Program, item: usize) {
        self.locate(program.spans.get(item).copied());
        self.item = Some(item);
        self.module = program.modules.get(item).cloned().unwrap_or_default();
    }

    /// Whatever passes has a type for every expression: a gap no rule
    /// explained is an error of its own.
    pub fn typed(&mut self, expr: &Expr, found: &Type, context: &str) {
        if !found.is_partial() {
            self.holes.remove(&std::ptr::from_ref(expr));
            return;
        }
        let hole = Hole {
            name: context.to_owned(),
            item: self.item,
            at: self.at,
        };
        self.holes.insert(std::ptr::from_ref(expr), hole);
    }

    /// Reports the first hole, unless another error may have caused it.
    fn report_holes(&mut self) {
        if !self.errors.is_empty() {
            return;
        }
        let holes = std::mem::take(&mut self.holes);
        let order = |h: &Hole| (h.item, h.at.map(|s| (s.start, s.end)));
        if let Some(hole) = holes.into_values().min_by_key(order) {
            (self.item, self.at) = (hole.item, hole.at);
            self.report(
                "E0301",
                &hole.name,
                "the type of an expression here cannot be told: annotate it",
            );
        }
    }

    /// Warns when a declaration, or a member of one, is marked `@deprecated`,
    /// unless what uses it is deprecated too.
    /// Notes, for tools, that the first `member` written from the end of
    /// `receiver` on is that of `owner`.
    pub fn named(&mut self, owner: &str, member: &str, receiver: &Expr) {
        if let Some(at) = self.at {
            let start = receiver.span.end;
            self.facts.uses.push(crate::facts::MemberUse {
                module: self.module.clone(),
                span: Span {
                    start,
                    end: at.end.max(start),
                },
                owner: owner.to_owned(),
                name: member.to_owned(),
            });
        }
    }

    pub fn used(&mut self, name: &str, member: Option<&str>) {
        let Some(found) = self.reflected.get(name) else {
            return;
        };
        let annotations = match member {
            None => Some(&found.own),
            Some(member) => found.members.iter().find(|m| m.0 == member).map(|m| &m.1),
        };
        let Some(mark) = annotations.and_then(|l| l.iter().find(|a| a.name == "deprecated")) else {
            return;
        };
        let what = member.map_or_else(|| name.to_owned(), |m| format!("{name}::{m}"));
        let why = match mark.args.first() {
            Some(Expr {
                kind: ExprKind::Str(why),
                ..
            }) => Some(why.clone()),
            _ => None,
        };
        self.warn(&what, why.as_deref());
    }

    /// `what` is deprecated and is used here.
    pub fn warn(&mut self, what: &str, why: Option<&str>) {
        let item = self.item.and_then(|i| self.item_names.get(i));
        if item
            .and_then(|n| self.reflected.get(n))
            .is_some_and(|d| d.own.iter().any(|a| a.name == "deprecated"))
        {
            return;
        }
        self.warning(
            "W0001",
            match why {
                Some(why) => format!("`{what}` is deprecated: {why}"),
                None => format!("`{what}` is deprecated"),
            },
        );
    }

    /// Something allowed here that should not stay.
    pub fn warning(&mut self, code: &'static str, message: String) {
        let warning = crate::facts::Warning {
            code,
            module: self.module.clone(),
            span: self.at,
            message,
        };
        if !self.facts.warnings.contains(&warning) {
            self.facts.warnings.push(warning);
        }
    }

    pub fn lint(&mut self, code: &'static str, span: Option<Span>, message: String) {
        let lint = crate::facts::Warning {
            code,
            module: self.module.clone(),
            span,
            message,
        };
        if !self.facts.lints.contains(&lint) {
            self.facts.lints.push(lint);
        }
    }

    pub fn report(&mut self, code: &'static str, context: &str, message: impl Into<String>) {
        self.errors.push(TypeError::Invalid {
            code,
            context: context.to_owned(),
            message: message.into(),
        });
    }

    /// The type parameters that reach others without a call: through what a
    /// type holds, and through the methods a value can be asked for.
    fn type_flows(&mut self, item: &Item) {
        let name = match item {
            Item::Struct(d) => &d.name,
            Item::Class(d) => &d.name,
            Item::Enum(d) => &d.name,
            _ => return,
        };
        let Some(def) = self.table.defs.get(name) else {
            return;
        };
        let at = self.item.unwrap_or_default();
        let mut held: Vec<&Type> = def.fields.iter().map(|f| &f.ty).collect();
        held.extend(def.variants.iter().flat_map(|v| &v.1));
        held.extend(&def.base);
        while let Some(ty) = held.pop() {
            match ty {
                Type::Named(to, args) => {
                    if let Some(target) = self.table.defs.get(to) {
                        for ((param, _), arg) in target.generics.iter().zip(args) {
                            let open = def.generics.iter().map(|g| &g.0);
                            let to = (to.clone(), param.clone());
                            self.flows.record(name, open, &to, arg, at);
                        }
                    }
                    held.extend(args);
                }
                Type::Tuple(all) => held.extend(all),
                Type::Array(t) | Type::Slice(t) | Type::Optional(t) => held.push(t),
                _ => {}
            }
        }
        // A method that is dispatched is compiled for every type the value is
        // made with, called or not.
        let me = def.generics.iter().map(|g| Type::Param(g.0.clone()));
        let me = Type::Named(name.clone(), me.collect());
        for parent in self.table.supertypes(&me) {
            let Type::Named(owner, _) = &parent else {
                continue;
            };
            let Some(above) = self.table.defs.get(owner).filter(|_| owner != name) else {
                continue;
            };
            for (method, wanted) in &above.methods {
                let Some(own) = def.methods.get(method) else {
                    continue;
                };
                let key = format!("{name}::{method}");
                for (param, _) in &def.generics {
                    self.flows
                        .alias((name.clone(), param.clone()), (key.clone(), param.clone()));
                }
                for ((asked, _), (given, _)) in wanted.generics.iter().zip(&own.generics) {
                    let from = (format!("{owner}::{method}"), asked.clone());
                    self.flows.alias(from, (key.clone(), given.clone()));
                }
            }
        }
    }

    fn endless_generics(&mut self, program: &Program) {
        let found: Vec<(usize, String)> = self
            .flows
            .endless()
            .into_iter()
            .map(|(item, name)| (item, name.to_owned()))
            .collect();
        for (item, name) in found {
            self.enter(program, item);
            self.report("E0302", 
                &name,
                "generic code would be compiled without end: it comes back to itself with a larger type",
            );
        }
    }

    fn bodies(&mut self, program: &Program) {
        let layouts = layouts(program);
        let codecs = codecs(program);
        for (index, item) in program.items.iter().enumerate() {
            self.enter(program, index);
            self.written_bounds(item);
            self.type_flows(item);
            match item {
                Item::Format(d) => {
                    if let Some(base) = &d.extends {
                        self.used(base, None);
                    }
                    self.annotations(&d.name, "format", &d.annotations, &["deprecated", "endian"]);
                    if let Some(layout) = &d.layout {
                        self.layout_annotations(&layout.fields);
                    }
                    formats::check_format(d, &layouts, &codecs, &mut self.errors);
                }
                Item::Fn(d) => {
                    self.annotations(&d.name, "function", &d.annotations, &["test", "deprecated"]);
                    self.test_rules(d);
                    self.param_annotations(d);
                    let Some(sig) = self.table.fns.get(&d.name).cloned() else {
                        continue;
                    };
                    if d.body.is_none() {
                        self.report("E0303", &d.name, "a function needs a body");
                    }
                    Body::check(self, d, &sig, None);
                }
                Item::Struct(d) => {
                    self.annotations(&d.name, "struct", &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                }
                Item::Enum(d) => {
                    self.annotations(&d.name, "enum", &d.annotations, &["deprecated"]);
                    for (variant, list) in d.variants.iter().zip(&d.variant_annotations) {
                        self.annotations(&variant.0, "variant", list, &["deprecated"]);
                    }
                }
                Item::Class(d) => {
                    self.annotations(&d.name, "class", &d.annotations, &["deprecated"]);
                    self.field_annotations(&d.fields);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Interface(d) => {
                    self.annotations(&d.name, "interface", &d.annotations, &["deprecated"]);
                    self.method_bodies(&d.name, &d.methods);
                }
                Item::Impl(d) => {
                    if let TypeExpr::Path(p) | TypeExpr::Generic { path: p, .. } = &d.target {
                        self.method_bodies(&p.join("::"), &d.methods);
                    }
                }
                Item::Annotation(d) => {
                    // `@target` is read where the declaration is collected.
                    let rest: Vec<Annotation> = d
                        .annotations
                        .iter()
                        .filter(|a| a.name != "target")
                        .cloned()
                        .collect();
                    self.annotations(&d.name, "annotation", &rest, &["deprecated", "inherited"]);
                    self.defaults(&d.name);
                }
                Item::Use(..) => {}
            }
        }
    }

    fn method_bodies(&mut self, owner: &str, methods: &[FnDecl]) {
        for decl in methods {
            self.annotations(
                &decl.name,
                "method",
                &decl.annotations,
                &["override", "deprecated"],
            );
            self.param_annotations(decl);
            let Some(def) = self.table.defs.get(owner) else {
                continue;
            };
            let Some(sig) = def.methods.get(&decl.name).cloned() else {
                continue;
            };
            let may_omit = def.kind == DefKind::Interface || sig.is_abstract;
            if !sig.has_body && !may_omit {
                self.report("E0304", owner, format!("`{}` has no body", decl.name));
                continue;
            }
            let Some(def) = self.table.defs.get(owner) else {
                continue;
            };
            let args = def
                .generics
                .iter()
                .map(|(n, _)| Type::Param(n.clone()))
                .collect();
            let me = if def.kind == DefKind::Interface {
                Type::Param("Self".to_owned())
            } else {
                Type::Named(owner.to_owned(), args)
            };
            Body::check(self, decl, &sig, Some((owner, me)));
        }
    }
}

/// Classes without state that implement `Codec<T>` for a plain `T`.
fn codecs(program: &Program) -> formats::Codecs {
    program
        .items
        .iter()
        .filter_map(|item| {
            let Item::Class(d) = item else {
                return None;
            };
            if !d.fields.is_empty() || !d.generics.is_empty() || d.is_abstract {
                return None;
            }
            Some((d.name.clone(), formats::plain(d.decoded()?)?))
        })
        .collect()
}

fn layouts(program: &Program) -> formats::Formats<'_> {
    program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Format(f) => Some((f.name.as_str(), f)),
            _ => None,
        })
        .collect()
}

/// Whether `a` can stand where `b` is declared. Type parameters are matched by
/// position, whatever each calls them.
fn same_signature(a: &Sig, b: &Sig) -> bool {
    let names: BTreeMap<String, Type> = b
        .generics
        .iter()
        .zip(&a.generics)
        .map(|(theirs, ours)| (theirs.0.clone(), Type::Param(ours.0.clone())))
        .collect();
    let same = |x: &Type, y: &Type| *x == y.substitute(&names);
    a.receiver == b.receiver
        && a.generics.len() == b.generics.len()
        // What `a` asks of a type, callers of `b` must already give.
        && a.generics.iter().zip(&b.generics).all(|(x, y)| {
            x.1.iter()
                .all(|bound| y.1.iter().any(|other| same(bound, other)))
        })
        && same(&a.ret, &b.ret)
        && a.params.len() == b.params.len()
        && a.params.iter().zip(&b.params).all(|(x, y)| same(&x.1, &y.1))
        && a.errors.iter().all(|e| b.errors.contains(e))
        // Callers only see `b`, so `a` may not demand capabilities `b` does not.
        && a.caps.iter().all(|cap| {
            b.caps.contains(cap) && a.params.iter().map(|p| &p.0).eq(b.params.iter().map(|p| &p.0))
        })
        && (a.visibility == b.visibility || b.visibility == Visibility::Default)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
