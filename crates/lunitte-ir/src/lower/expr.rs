//! Expressions and calls.

use super::{BYTE, Lower, Result, Ty, Val, int_of, list_of, signature};
use crate::ir::{BinOp, CmpOp, Inst, IntTy, Native, Term};
use crate::wide::WideOp;
use lunitte_syntax::ast::{Expr, ExprKind, FnDecl};

impl<'p> Lower<'p> {
    /// The value of `expr`, wrapped in `Some` as often as its context asks.
    pub(super) fn expr(&mut self, expr: &'p Expr) -> Result<Val> {
        let mut val = self.raw(expr)?;
        if self.facts.derefs(expr) {
            val = self.follow(val)?;
        }
        if let Some(interface) = self.facts.used_as_interface(expr) {
            let interface = self.checked(interface)?;
            val = self.as_interface(val, interface)?;
        }
        for _ in 0..self.facts.wraps(expr) {
            let inner = val.ty.clone();
            val = self.option(&inner, Some(val))?;
        }
        Ok(val)
    }

    /// A `struct` where an interface is expected: an object that says where it
    /// is, so that `&mut self` writes what was lent.
    pub(super) fn as_interface(&mut self, val: Val, interface: Ty) -> Result<Val> {
        let (ty, object, position) = match &val.ty {
            Ty::Ref(inner) if matches!(**inner, Ty::Struct(..) | Ty::Enum(..)) => {
                ((**inner).clone(), val.regs[0], val.regs[1])
            }
            Ty::Struct(..) | Ty::Enum(..) => {
                let copy = self.cloned(val.clone())?;
                let boxed = self.boxed(copy)?;
                (val.ty, boxed.regs[0], self.constant(0))
            }
            _ => return Ok(val),
        };
        let layout = self.behind_layout(&ty)?;
        let out = self.reg(true);
        self.emit(Inst::New(out, layout));
        self.emit(Inst::Store(out, 0, object));
        self.emit(Inst::Store(out, 1, position));
        Ok(Val {
            ty: interface,
            regs: vec![out],
        })
    }

    /// The value of `expr`, followed if it is a reference.
    pub(super) fn value_of(&mut self, expr: &'p Expr) -> Result<Val> {
        let val = self.expr(expr)?;
        self.follow(val)
    }

    pub(super) fn one(&mut self, ty: Ty, value: u64) -> Val {
        let r = self.constant(value);
        Val { ty, regs: vec![r] }
    }

    pub(super) fn result(&mut self, ty: Ty, is_ref: bool) -> Val {
        let r = self.reg(is_ref);
        Val { ty, regs: vec![r] }
    }

    /// Stops unless `found` is not 0, saying there is no `field`.
    pub(super) fn present(&mut self, found: u32, field: &str) {
        let name = self.out.bytes.len() as u32;
        self.out.bytes.push(field.as_bytes().to_vec());
        let site = self.frame.site;
        self.emit(Inst::Present(found, name, site));
    }

    /// Registers of `ty` holding zeros.
    pub(super) fn zeros(&mut self, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        for r in &out.regs {
            self.emit(Inst::Const(*r, 0));
        }
        Ok(out)
    }

    /// `list[start..end]`, a new list.
    /// An index or a size, which stops the program if it is negative.
    pub(super) fn position(&mut self, expr: &'p Expr) -> Result<Val> {
        let val = self.value_of(expr)?;
        let Ty::Int(bits, signed) = val.ty else {
            return Ok(val);
        };
        let zero = self.constant(0);
        let wrong = self.reg(false);
        // A position is one word: a negative number is none, and nor is one of
        // 128 bits that uses its high word.
        let high = if bits > 64 {
            self.emit(Inst::Cmp(wrong, CmpOp::Ne, IntTy::U64, val.regs[1], zero));
            val.regs[1]
        } else if signed {
            self.emit(Inst::Cmp(wrong, CmpOp::Lt, IntTy::I64, val.regs[0], zero));
            self.constant(u64::MAX)
        } else {
            return Ok(val);
        };
        let (bad, good) = (self.block_new(), self.block_new());
        self.end(Term::Branch(wrong, bad, good));
        self.goto(bad);
        let site = self.frame.site;
        let signed = self.constant(u64::from(signed));
        self.emit(Inst::Native {
            dsts: Vec::new(),
            op: Native::BadPosition,
            args: vec![val.regs[0], high, signed],
            site,
        });
        self.end(Term::Unreachable(site));
        self.goto(good);
        Ok(Val {
            ty: val.ty,
            regs: vec![val.regs[0]],
        })
    }

    pub(super) fn slice(
        &mut self,
        list: &Val,
        start: &'p Expr,
        end: &'p Expr,
        inclusive: bool,
    ) -> Result<Val> {
        let site = self.frame.site;
        let (item, bytes) = match &list.ty {
            Ty::List(item) => ((**item).clone(), false),
            _ => (BYTE, true),
        };
        // A bound is a number: the copy is made before anything can change it.
        let at = self.reg(false);
        let from = self.position(start)?.regs[0];
        self.emit(Inst::Move(at, from));
        let mut to = self.position(end)?.regs[0];
        if inclusive {
            let one = self.constant(1);
            let past = self.reg(false);
            self.emit(Inst::Bin(past, BinOp::Add, IntTy::U64, to, one, site));
            to = past;
        }
        let len = self.reg(false);
        self.emit(Inst::Len(len, list.regs[0]));
        let (bad, ordered, good) = (self.block_new(), self.block_new(), self.block_new());
        let ok = self.reg(false);
        self.emit(Inst::Cmp(ok, CmpOp::Le, IntTy::U64, at, to));
        self.end(Term::Branch(ok, ordered, bad));
        self.goto(ordered);
        let inside = self.reg(false);
        self.emit(Inst::Cmp(inside, CmpOp::Le, IntTy::U64, to, len));
        self.end(Term::Branch(inside, good, bad));
        self.goto(bad);
        self.emit(Inst::Native {
            dsts: Vec::new(),
            op: Native::BadRange,
            args: vec![at, to],
            site,
        });
        self.end(Term::Unreachable(site));
        self.goto(good);
        let layout = self.list_layout(&item)?;
        let out = self.result(list.ty.clone(), true);
        self.emit(Inst::NewList(out.regs[0], layout));
        let (test, step, after) = (self.block_new(), self.block_new(), self.block_new());
        self.jump_to(test);
        let more = self.reg(false);
        self.emit(Inst::Cmp(more, CmpOp::Lt, IntTy::U64, at, to));
        self.end(Term::Branch(more, step, after));
        self.goto(step);
        let element = self.regs(&item)?;
        self.emit(Inst::Get {
            bytes,
            dsts: element.regs.clone(),
            list: list.regs[0],
            index: at,
            site,
        });
        self.emit(Inst::Push(out.regs[0], element.regs));
        let one = self.constant(1);
        self.emit(Inst::Bin(at, BinOp::Add, IntTy::U64, at, one, site));
        self.end(Term::Jump(test));
        self.goto(after);
        self.cloned(out)
    }

    pub(super) fn literal_bytes(&mut self, content: &[u8], ty: Ty) -> Val {
        let id = self.out.bytes.len() as u32;
        self.out.bytes.push(content.to_vec());
        let val = self.result(ty, true);
        self.emit(Inst::Bytes(val.regs[0], id));
        val
    }

    /// `Type::Variant`, with what it carries.
    pub(super) fn construct(&mut self, ty: Ty, name: &str, args: &'p [Expr]) -> Result<Val> {
        let (number, _) = self.variant(&ty, name)?;
        let mut words = vec![self.constant(number)];
        for arg in args {
            words.extend(self.owned(arg)?.regs);
        }
        let layout = self.variant_layout(&ty, name)?;
        let out = self.result(ty, true);
        self.emit(Inst::New(out.regs[0], layout));
        for (n, r) in words.into_iter().enumerate() {
            self.emit(Inst::Store(out.regs[0], n as u32, r));
        }
        Ok(out)
    }

    pub(super) fn raw(&mut self, expr: &'p Expr) -> Result<Val> {
        match &expr.kind {
            ExprKind::Int(v) => {
                let ty = self.type_of(expr)?;
                Ok(self.number(ty, *v, false))
            }
            ExprKind::Bool(b) => Ok(self.one(Ty::Bool, u64::from(*b))),
            ExprKind::Float(text) => {
                let ty = self.type_of(expr)?;
                let Ok(mut v) = text.replace('_', "").parse::<f64>() else {
                    return Err(self.unsupported("this number"));
                };
                if ty == Ty::Float(true) {
                    v = f64::from(v as f32);
                }
                Ok(self.one(ty, v.to_bits()))
            }
            ExprKind::Str(s) => Ok(self.literal_bytes(s.as_bytes(), Ty::Str)),
            ExprKind::Bytes(b) => Ok(self.literal_bytes(b, Ty::Bytes)),
            ExprKind::Ident(name) => {
                if let Some(local) = self.local(name).cloned() {
                    return self.read_local(&local);
                }
                match (name.as_str(), self.type_of(expr)?) {
                    ("None", Ty::Option(inner)) => self.option(&inner, None),
                    (_, ty @ Ty::Enum(..)) => self.construct(ty, name, &[]),
                    _ => Err(self.unsupported(&format!("`{name}` as a value"))),
                }
            }
            ExprKind::Path(path) => match (path.last(), self.type_of(expr)?) {
                (Some(name), ty @ Ty::Enum(..)) => self.construct(ty, name, &[]),
                _ => Err(self.unsupported("this path")),
            },
            ExprKind::Field { target, field } => {
                let owner = self.value_of(target)?;
                if owner.ty == Ty::Identity && field == "sig" {
                    return Ok(Val {
                        ty: signature(),
                        regs: vec![owner.regs[0]],
                    });
                }
                if let Ty::Record(fields) = &owner.ty
                    && !fields.iter().any(|f| &f.0 == field)
                {
                    let ty = self.type_of(expr)?;
                    let out = self.zeros(&ty)?;
                    let never = self.constant(0);
                    self.present(never, field);
                    return Ok(out);
                }
                let (at, ty) = self.field_at(&owner.ty, field)?;
                let len = self.kinds(&ty)?.len();
                let out = if matches!(owner.ty, Ty::Class(..)) {
                    let out = self.regs(&ty)?;
                    for (n, r) in out.regs.clone().into_iter().enumerate() {
                        self.emit(Inst::Load(r, owner.regs[0], (at + n) as u32));
                    }
                    out
                } else {
                    Val {
                        ty,
                        regs: owner.regs[at..at + len].to_vec(),
                    }
                };
                // What a report does not hold stops whoever asks for it.
                Ok(match out.ty.clone() {
                    Ty::Held(inner) => {
                        self.present(out.regs[0], field);
                        Val {
                            ty: *inner,
                            regs: out.regs[1..].to_vec(),
                        }
                    }
                    Ty::Maybe(inner) => {
                        self.present(out.regs[0], field);
                        Val {
                            ty: *inner,
                            regs: out.regs,
                        }
                    }
                    _ => out,
                })
            }
            ExprKind::Inspect { target, clauses } => self.inspect_clauses(target, clauses),
            ExprKind::Index { target, index } => {
                if let ExprKind::Range {
                    start,
                    end,
                    inclusive,
                } = &index.kind
                {
                    return self.read(target, start, end, *inclusive);
                }
                let list = self.value_of(target)?;
                let item = match &list.ty {
                    Ty::Bytes => BYTE,
                    Ty::List(item) => (**item).clone(),
                    _ => return Err(self.unsupported("indexing this")),
                };
                let at = self.position(index)?.regs[0];
                let out = self.regs(&item)?;
                let site = self.frame.site;
                self.emit(Inst::Get {
                    bytes: list.ty == Ty::Bytes,
                    dsts: out.regs.clone(),
                    list: list.regs[0],
                    index: at,
                    site,
                });
                Ok(out)
            }
            ExprKind::As { expr: inner, .. } => {
                let to = self.type_of(expr)?;
                let from = self.value_of(inner)?;
                if to == Ty::Quad
                    || from.ty == Ty::Quad
                    || !matches!(to, Ty::Int(..))
                    || !matches!(from.ty, Ty::Int(..))
                {
                    return self.convert(&from, to);
                }
                if matches!(to, Ty::Int(128, _)) || matches!(from.ty, Ty::Int(128, _)) {
                    let op = WideOp::Cast {
                        from: int_of(&from.ty),
                        to: int_of(&to),
                    };
                    return self.wide(op, from.regs, &to);
                }
                let out = self.result(to.clone(), false);
                let (source, target) = (int_of(&from.ty), int_of(&to));
                // A conversion that cannot fail is the same word.
                if target.covers(source) {
                    self.emit(Inst::Move(out.regs[0], from.regs[0]));
                    return Ok(out);
                }
                let site = self.frame.site;
                self.emit(Inst::Cast {
                    dst: out.regs[0],
                    src: from.regs[0],
                    from: source,
                    to: target,
                    site,
                });
                Ok(out)
            }
            ExprKind::InspectAs { target, format } => {
                let file = self.expr(target)?;
                let ty = self.type_of(expr)?;
                let Ty::Fallible(value, _) = &ty else {
                    return Err(self.unsupported("this `inspect`"));
                };
                let format = self.format_id(format)?;
                let form = self.form_id(value)?;
                self.native(Native::Inspect { format, form }, file.regs, &ty)
            }
            ExprKind::Match { scrutinee, arms } => {
                let ty = self.type_of(expr)?;
                let out = self.regs(&ty)?;
                self.match_arms(scrutinee, arms, Some(&out))?;
                Ok(out)
            }
            ExprKind::Try(inner) => {
                let val = self.expr(inner)?;
                let Ty::Fallible(ok, _) = val.ty else {
                    return Err(self.unsupported("this `try`"));
                };
                let (failed, good) = (self.block_new(), self.block_new());
                self.end(Term::Branch(val.regs[0], failed, good));
                self.goto(failed);
                match self.frame.abandon.clone() {
                    Some(next) => self.end(next),
                    None => self.raise(val.regs[0])?,
                }
                self.goto(good);
                Ok(Val {
                    ty: *ok,
                    regs: val.regs[1..].to_vec(),
                })
            }
            ExprKind::Binary { op, left, right } => self.binary(expr, *op, left, right),
            ExprKind::Unary { op, expr: inner } => self.unary(expr, *op, inner),
            ExprKind::Tuple(items) => {
                let mut types = Vec::new();
                let mut regs = Vec::new();
                for item in items {
                    let val = self.owned(item)?;
                    types.push(val.ty);
                    regs.extend(val.regs);
                }
                Ok(Val {
                    ty: Ty::Tuple(types),
                    regs,
                })
            }
            ExprKind::Array(items) => {
                let ty = self.type_of(expr)?;
                let item = match &ty {
                    Ty::Bytes => BYTE,
                    Ty::List(item) => (**item).clone(),
                    _ => return Err(self.unsupported("this array")),
                };
                let values = items
                    .iter()
                    .map(|i| self.owned(i))
                    .collect::<Result<Vec<_>>>()?;
                let layout = self.list_layout(&item)?;
                let out = self.result(list_of(item), true);
                self.emit(Inst::NewList(out.regs[0], layout));
                for value in values {
                    if let Ty::List(item) = &out.ty {
                        self.same_record(item, &value.ty)?;
                    }
                    self.emit(Inst::Push(out.regs[0], value.regs));
                }
                Ok(out)
            }
            ExprKind::StructLit { fields, .. } => {
                let ty = self.type_of(expr)?;
                let mut given = Vec::new();
                for (name, value) in fields {
                    let val = match value {
                        Some(value) => self.owned(value)?,
                        None => match self.local(name).cloned() {
                            Some(local) => {
                                let val = self.read_local(&local)?;
                                self.cloned(val)?
                            }
                            None => return Err(self.unsupported("this field")),
                        },
                    };
                    given.push((name, val));
                }
                match &ty {
                    Ty::Struct(..) => {
                        let out = self.regs(&ty)?;
                        for (name, val) in given {
                            let (at, _) = self.field_at(&ty, name)?;
                            self.copy_into(&out.regs[at..], &val.regs);
                        }
                        Ok(out)
                    }
                    Ty::Class(..) => {
                        let layout = self.class_layout(&ty)?;
                        let out = self.result(ty.clone(), true);
                        self.emit(Inst::New(out.regs[0], layout));
                        for (name, val) in given {
                            let (at, _) = self.field_at(&ty, name)?;
                            for (n, r) in val.regs.iter().enumerate() {
                                self.emit(Inst::Store(out.regs[0], (at + n) as u32, *r));
                            }
                        }
                        Ok(out)
                    }
                    _ => Err(self.unsupported("this literal")),
                }
            }
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => self.call(expr, callee, turbofish, args),
            _ => Err(self.unsupported("this expression")),
        }
    }

    /// An argument of an annotation: a literal, a list or another annotation.
    pub(super) fn literal(&mut self, value: &Expr, wanted: &Ty) -> Result<Val> {
        Ok(match (value, wanted) {
            (
                Expr {
                    kind: ExprKind::Int(v),
                    ..
                },
                _,
            ) => self.number(wanted.clone(), *v, false),
            (
                Expr {
                    kind: ExprKind::Bool(b),
                    ..
                },
                _,
            ) => self.one(Ty::Bool, u64::from(*b)),
            (
                Expr {
                    kind: ExprKind::Unary { expr, .. },
                    ..
                },
                _,
            ) => match expr.kind {
                // The checker lets only a negated integer through.
                ExprKind::Int(v) => self.number(wanted.clone(), v, true),
                _ => return Err(self.unsupported("this annotation argument")),
            },
            (
                Expr {
                    kind: ExprKind::Str(s),
                    ..
                },
                _,
            ) => self.literal_bytes(s.as_bytes(), Ty::Str),
            (
                Expr {
                    kind: ExprKind::Array(items),
                    ..
                },
                Ty::Bytes,
            ) => {
                let bytes: Option<Vec<u8>> = items
                    .iter()
                    .map(|item| match &item.kind {
                        ExprKind::Int(v) => u8::try_from(*v).ok(),
                        _ => None,
                    })
                    .collect();
                let Some(bytes) = bytes else {
                    return Err(self.unsupported("this annotation argument"));
                };
                self.literal_bytes(&bytes, Ty::Bytes)
            }
            (
                Expr {
                    kind: ExprKind::Array(items),
                    ..
                },
                Ty::List(item),
            ) => {
                let layout = self.list_layout(item)?;
                let out = self.result(wanted.clone(), true);
                self.emit(Inst::NewList(out.regs[0], layout));
                for value in items {
                    let words = self.literal(value, item)?.regs;
                    self.emit(Inst::Push(out.regs[0], words));
                }
                out
            }
            (
                Expr {
                    kind: ExprKind::Annotation(a),
                    ..
                },
                _,
            ) => self.annotation(wanted, a.args.iter())?,
            _ => return Err(self.unsupported("this annotation argument")),
        })
    }

    /// A method an interface or an abstract class only declares.
    pub(super) fn required(&self, ty: &Ty, name: &str) -> Result<&'p FnDecl> {
        for owner in self.chain(ty)? {
            let (Ty::Class(o, _) | Ty::Interface(o, _)) = &owner else {
                break;
            };
            let methods = match self.types[o.as_str()] {
                super::Decl::Class(d) => &d.methods,
                super::Decl::Interface(d) => &d.methods,
                super::Decl::Struct(_) | super::Decl::Enum(_) => break,
            };
            if let Some(m) = methods.iter().find(|m| m.name == name) {
                return Ok(m);
            }
        }
        Err(self.unsupported(&format!("the method `{name}`")))
    }
}
