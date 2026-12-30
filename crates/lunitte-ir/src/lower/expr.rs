//! Expressions and calls.

use super::{
    BYTE, Lower, Result, Subst, Ty, U64, Val, error_names, int_of, list_of, report, signature,
};
use crate::decode::Wire;
use crate::ir::{BinOp, CmpOp, Convert, FloatOp, Inst, IntTy, Native, Term};
use crate::wide::WideOp;
use lunitte_syntax::ast::{BinaryOp, Expr, FnDecl, InspectClause, Receiver, TypeExpr, UnaryOp};
use lunitte_typecheck::{Reflect, Type};
use std::collections::BTreeSet;

fn bin_op(op: BinaryOp) -> Option<BinOp> {
    Some(match op {
        BinaryOp::Add => BinOp::Add,
        BinaryOp::Sub => BinOp::Sub,
        BinaryOp::Mul => BinOp::Mul,
        BinaryOp::Div => BinOp::Div,
        BinaryOp::Rem => BinOp::Rem,
        BinaryOp::BitAnd => BinOp::And,
        BinaryOp::BitOr => BinOp::Or,
        BinaryOp::BitXor => BinOp::Xor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        _ => return None,
    })
}

fn cmp_op(op: BinaryOp) -> Option<CmpOp> {
    Some(match op {
        BinaryOp::Eq | BinaryOp::Same => CmpOp::Eq,
        BinaryOp::Ne => CmpOp::Ne,
        BinaryOp::Lt => CmpOp::Lt,
        BinaryOp::Le => CmpOp::Le,
        BinaryOp::Gt => CmpOp::Gt,
        BinaryOp::Ge => CmpOp::Ge,
        _ => return None,
    })
}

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
    fn as_interface(&mut self, val: Val, interface: Ty) -> Result<Val> {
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

    fn one(&mut self, ty: Ty, value: u64) -> Val {
        let r = self.constant(value);
        Val { ty, regs: vec![r] }
    }

    fn result(&mut self, ty: Ty, is_ref: bool) -> Val {
        let r = self.reg(is_ref);
        Val { ty, regs: vec![r] }
    }

    /// An integer literal, negated if `negative`.
    fn number(&mut self, ty: Ty, value: u64, negative: bool) -> Val {
        if matches!(ty, Ty::Quad) {
            let v = lunitte_formats::quad_from_int(negative, u128::from(value));
            let regs = vec![self.constant(v as u64), self.constant((v >> 64) as u64)];
            return Val { ty, regs };
        }
        let low = if negative {
            value.wrapping_neg()
        } else {
            value
        };
        let mut regs = vec![self.constant(low)];
        if matches!(ty, Ty::Int(128, _)) {
            let high = if negative && value != 0 { u64::MAX } else { 0 };
            regs.push(self.constant(high));
        }
        Val { ty, regs }
    }

    pub(super) fn wide(&mut self, op: WideOp, args: Vec<u32>, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        let site = self.frame.site;
        self.emit(Inst::Wide {
            dsts: out.regs.clone(),
            op,
            args,
            site,
        });
        Ok(out)
    }

    /// Stops unless `found` is not 0, saying there is no `field`.
    fn present(&mut self, found: u32, field: &str) {
        let name = self.out.bytes.len() as u32;
        self.out.bytes.push(field.as_bytes().to_vec());
        let site = self.frame.site;
        self.emit(Inst::Present(found, name, site));
    }

    /// Registers of `ty` holding zeros.
    fn zeros(&mut self, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        for r in &out.regs {
            self.emit(Inst::Const(*r, 0));
        }
        Ok(out)
    }

    /// `inspect file { identity, structure using F, meta using F }`.
    fn inspect_clauses(&mut self, target: &'p Expr, clauses: &'p [InspectClause]) -> Result<Val> {
        let file = self.value_of(target)?.regs[0];
        let (mut path, mut identity, mut found) = (None, None, None);
        let (mut asked, mut meta, mut held) = (false, Vec::new(), Vec::new());
        let one = self.constant(1);
        // Each `format` is read once, however many clauses name it.
        let mut reports: Vec<(&str, u32, Val)> = Vec::new();
        for clause in clauses {
            if clause.name == "path" {
                path = Some(self.native(Native::Path, vec![file], &Ty::Str)?.regs);
            }
            if clause.name == "identity" {
                let name = self.native(Native::Identify, vec![file], &Ty::Str)?;
                identity = Some(vec![name.regs[0], file]);
            }
            asked |= clause.name == "meta";
            if clause.name == "meta" && clause.nested.iter().any(|n| n == "size") {
                let size = self.native(Native::Len, vec![file], &U64)?;
                meta.push(("size".to_owned(), Ty::Held(Box::new(U64))));
                held.push(one);
                held.extend(size.regs);
            }
            let Some(format) = &clause.using_format else {
                continue;
            };
            if !reports.iter().any(|r| r.0 == format) {
                let Some(record) = self.facts.format(format) else {
                    return Err(self.unsupported("this `inspect`"));
                };
                let Ty::Record(fields) = self.checked(record)? else {
                    return Err(self.unsupported("this `inspect`"));
                };
                let Some((_, Ty::Record(keys))) = fields.into_iter().find(|f| f.0 == "meta") else {
                    return Err(self.unsupported("this `inspect`"));
                };
                // A report has each key or has not, apart from the others.
                let ty = Ty::Record(
                    keys.into_iter()
                        .map(|(n, t)| (n, Ty::Held(Box::new(t))))
                        .collect(),
                );
                let form = self.form_id(&ty)?;
                let id = self.format_id(format)?;
                let error = self.reg(true);
                let values = self.regs(&ty)?;
                let mut dsts = vec![error];
                dsts.extend(&values.regs);
                self.operation(dsts, Native::Report { format: id, form }, vec![file])?;
                reports.push((format, error, values));
            }
            let Some((_, error, values)) = reports.iter().find(|r| r.0 == format) else {
                continue;
            };
            let (error, values) = (*error, values.clone());
            if clause.name == "structure" {
                let ok = self.reg(false);
                let zero = self.constant(0);
                self.emit(Inst::Cmp(ok, CmpOp::Eq, IntTy::U64, error, zero));
                found = Some(vec![ok, error]);
            } else if clause.name == "meta"
                && let Ty::Record(fields) = values.ty
            {
                meta.extend(fields);
                held.extend(values.regs);
            }
        }
        let meta = if asked {
            let keys = Val {
                ty: Ty::Record(meta),
                regs: held,
            };
            Some(vec![self.metadata(&keys)?])
        } else {
            None
        };
        // Each layer is a word that says whether it was asked for, then it.
        let mut regs = Vec::new();
        let mut layers = Vec::new();
        for ((name, ty), found) in report().into_iter().zip([path, identity, found, meta]) {
            let ty = Ty::Held(Box::new(ty));
            if let Some(found) = found {
                regs.push(one);
                regs.extend(found);
            } else {
                regs.extend(self.zeros(&ty)?.regs);
            }
            layers.push((name, ty));
        }
        Ok(Val {
            ty: Ty::Record(layers),
            regs,
        })
    }

    /// The keys of `meta` as a value of its own, whatever `format`s gave them.
    fn metadata(&mut self, keys: &Val) -> Result<u32> {
        let layout = if let Some(layout) = self.metas.get(&keys.ty) {
            *layout
        } else {
            let refs = self.kinds(&keys.ty)?;
            let shape = self.shape(&keys.ty, 0)?;
            let shape = self.shape_id(shape);
            let layout = self.out.layouts.len() as u32;
            self.out
                .layouts
                .push(crate::heap::Layout::Fixed { refs, shape });
            self.out.methods.push(Vec::new());
            self.metas.insert(keys.ty.clone(), layout);
            layout
        };
        let object = self.reg(true);
        self.emit(Inst::New(object, layout));
        for (n, r) in keys.regs.iter().enumerate() {
            self.emit(Inst::Store(object, n as u32, *r));
        }
        Ok(object)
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

    fn slice(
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

    fn literal_bytes(&mut self, content: &[u8], ty: Ty) -> Val {
        let id = self.out.bytes.len() as u32;
        self.out.bytes.push(content.to_vec());
        let val = self.result(ty, true);
        self.emit(Inst::Bytes(val.regs[0], id));
        val
    }

    /// `Type::Variant`, with what it carries.
    fn construct(&mut self, ty: Ty, name: &str, args: &'p [Expr]) -> Result<Val> {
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

    fn raw(&mut self, expr: &'p Expr) -> Result<Val> {
        match expr {
            Expr::Int(v) => {
                let ty = self.type_of(expr)?;
                Ok(self.number(ty, *v, false))
            }
            Expr::Bool(b) => Ok(self.one(Ty::Bool, u64::from(*b))),
            Expr::Float(text) => {
                let ty = self.type_of(expr)?;
                let Ok(mut v) = text.replace('_', "").parse::<f64>() else {
                    return Err(self.unsupported("this number"));
                };
                if ty == Ty::Float(true) {
                    v = f64::from(v as f32);
                }
                Ok(self.one(ty, v.to_bits()))
            }
            Expr::Str(s) => Ok(self.literal_bytes(s.as_bytes(), Ty::Str)),
            Expr::Bytes(b) => Ok(self.literal_bytes(b, Ty::Bytes)),
            Expr::Ident(name) => {
                if let Some(local) = self.local(name).cloned() {
                    return self.read_local(&local);
                }
                match (name.as_str(), self.type_of(expr)?) {
                    ("None", Ty::Option(inner)) => self.option(&inner, None),
                    (_, ty @ Ty::Enum(..)) => self.construct(ty, name, &[]),
                    _ => Err(self.unsupported(&format!("`{name}` as a value"))),
                }
            }
            Expr::Path(path) => match (path.last(), self.type_of(expr)?) {
                (Some(name), ty @ Ty::Enum(..)) => self.construct(ty, name, &[]),
                _ => Err(self.unsupported("this path")),
            },
            Expr::Field { target, field } => {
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
            Expr::Inspect { target, clauses } => self.inspect_clauses(target, clauses),
            Expr::Index { target, index } => {
                if let Expr::Range {
                    start,
                    end,
                    inclusive,
                } = &**index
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
            Expr::As { expr: inner, .. } => {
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
                let site = self.frame.site;
                self.emit(Inst::Cast {
                    dst: out.regs[0],
                    src: from.regs[0],
                    from: int_of(&from.ty),
                    to: int_of(&to),
                    site,
                });
                Ok(out)
            }
            Expr::InspectAs { target, format } => {
                let file = self.expr(target)?;
                let ty = self.type_of(expr)?;
                let Ty::Fallible(value, _) = &ty else {
                    return Err(self.unsupported("this `inspect`"));
                };
                let format = self.format_id(format)?;
                let form = self.form_id(value)?;
                self.native(Native::Inspect { format, form }, file.regs, &ty)
            }
            Expr::Match { scrutinee, arms } => {
                let ty = self.type_of(expr)?;
                let out = self.regs(&ty)?;
                self.match_arms(scrutinee, arms, Some(&out))?;
                Ok(out)
            }
            Expr::Try(inner) => {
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
            Expr::Binary { op, left, right } => self.binary(expr, *op, left, right),
            Expr::Unary { op, expr: inner } => self.unary(expr, *op, inner),
            Expr::Tuple(items) => {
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
            Expr::Array(items) => {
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
            Expr::StructLit { fields, .. } => {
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
            Expr::Call {
                callee,
                turbofish,
                args,
            } => self.call(expr, callee, turbofish, args),
            _ => Err(self.unsupported("this expression")),
        }
    }

    fn unary(&mut self, whole: &'p Expr, op: UnaryOp, inner: &'p Expr) -> Result<Val> {
        if let (UnaryOp::Neg, Expr::Int(v)) = (op, inner) {
            let ty = self.type_of(whole)?;
            return Ok(self.number(ty, *v, true));
        }
        if matches!(op, UnaryOp::Ref | UnaryOp::RefMut) {
            return self.refer(inner);
        }
        let val = self.value_of(inner)?;
        if let Ty::Int(128, signed) = val.ty {
            let (op, other) = match op {
                UnaryOp::Neg => (BinOp::Sub, self.number(val.ty.clone(), 0, false)),
                UnaryOp::BitNot => (BinOp::Xor, self.number(val.ty.clone(), 1, true)),
                _ => return Err(self.unsupported("this operator")),
            };
            // `0 - v`, or `v` with the bits of -1.
            let mut args = other.regs;
            args.extend(&val.regs);
            return self.wide(WideOp::Bin(op, signed), args, &val.ty);
        }
        let out = self.result(val.ty.clone(), false);
        let (dst, src) = (out.regs[0], val.regs[0]);
        let site = self.frame.site;
        match (op, &val.ty) {
            (UnaryOp::Not, _) => self.emit(Inst::Not(dst, src)),
            (UnaryOp::Neg, Ty::Int(..)) => {
                let zero = self.constant(0);
                self.emit(Inst::Bin(dst, BinOp::Sub, int_of(&val.ty), zero, src, site));
            }
            // Flipping the sign bit is right for zero and NaN too.
            (UnaryOp::Neg, Ty::Float(_)) => {
                let sign = self.constant(1 << 63);
                self.emit(Inst::Bin(dst, BinOp::Xor, IntTy::U64, src, sign, site));
            }
            (UnaryOp::BitNot, Ty::Int(bits, signed)) => {
                let ones = if *signed {
                    u64::MAX
                } else {
                    u64::MAX >> (64 - bits)
                };
                let ones = self.constant(ones);
                self.emit(Inst::Bin(dst, BinOp::Xor, int_of(&val.ty), src, ones, site));
            }
            _ => return Err(self.unsupported("this operator")),
        }
        Ok(out)
    }

    fn binary(
        &mut self,
        whole: &'p Expr,
        op: BinaryOp,
        left: &'p Expr,
        right: &'p Expr,
    ) -> Result<Val> {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let out = self.result(Ty::Bool, false);
            let l = self.value_of(left)?.regs[0];
            self.emit(Inst::Move(out.regs[0], l));
            let (more, after) = (self.block_new(), self.block_new());
            self.end(if op == BinaryOp::And {
                Term::Branch(l, more, after)
            } else {
                Term::Branch(l, after, more)
            });
            self.goto(more);
            let r = self.value_of(right)?.regs[0];
            self.emit(Inst::Move(out.regs[0], r));
            self.jump_to(after);
            return Ok(out);
        }
        if matches!(
            op,
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        ) && let Some(cmp) = cmp_op(op)
        {
            let mut ty = self.type_of(left)?;
            if let Ty::Ref(inner) = ty {
                ty = *inner;
            }
            if matches!(ty, Ty::Struct(..) | Ty::Enum(..) | Ty::Class(..)) {
                return self.ordered(whole, cmp, left, right);
            }
        }
        let l = self.value_of(left)?;
        let r = self.value_of(right)?;
        self.apply(op, &l, &r)
    }

    /// `-1`, `0` or `1` as `left` comes before, with or after `right`: the
    /// `compare` of the types the language orders.
    fn sign(&mut self, left: &Val, right: &Val) -> Result<Val> {
        let above = self.apply(BinaryOp::Gt, left, right)?.regs[0];
        let below = self.apply(BinaryOp::Lt, left, right)?.regs[0];
        let out = self.result(Ty::Int(64, true), false);
        let site = self.frame.site;
        self.emit(Inst::Bin(
            out.regs[0],
            BinOp::Sub,
            int_of(&out.ty),
            above,
            below,
            site,
        ));
        Ok(out)
    }

    /// A type's own order, from its `compare`.
    fn ordered(
        &mut self,
        whole: &'p Expr,
        op: CmpOp,
        left: &'p Expr,
        right: &'p Expr,
    ) -> Result<Val> {
        let args = std::slice::from_ref(right);
        let sign = self.method_call(whole, left, "compare", &[], args)?.regs[0];
        let zero = self.constant(0);
        let out = self.result(Ty::Bool, false);
        let int = int_of(&Ty::Int(64, true));
        self.emit(Inst::Cmp(out.regs[0], op, int, sign, zero));
        Ok(out)
    }

    fn apply(&mut self, op: BinaryOp, l: &Val, r: &Val) -> Result<Val> {
        let site = self.frame.site;
        if let Ty::Float(single) = l.ty {
            return self.float(op, single, l.regs[0], r.regs[0]);
        }
        if let Ty::Int(128, signed) = l.ty {
            let mut args = l.regs.clone();
            // A shift counts in a narrower type.
            args.extend(&r.regs);
            if r.regs.len() == 1 {
                args.push(self.constant(0));
            }
            return match (bin_op(op), cmp_op(op)) {
                (Some(op), _) => self.wide(WideOp::Bin(op, signed), args, &l.ty),
                (None, Some(op)) => self.wide(WideOp::Cmp(op, signed), args, &Ty::Bool),
                _ => Err(self.unsupported("this operator")),
            };
        }
        if let Some(op) = bin_op(op) {
            if !matches!(l.ty, Ty::Int(..)) {
                return Err(self.unsupported("this operator on these values"));
            }
            let out = self.result(l.ty.clone(), false);
            self.emit(Inst::Bin(
                out.regs[0],
                op,
                int_of(&l.ty),
                l.regs[0],
                r.regs[0],
                site,
            ));
            return Ok(out);
        }
        let Some(cmp) = cmp_op(op) else {
            return Err(self.unsupported("this operator"));
        };
        let out = self.result(Ty::Bool, false);
        let dst = out.regs[0];
        let identity = op == BinaryOp::Same;
        match &l.ty {
            Ty::Int(..) | Ty::Bool => {
                self.emit(Inst::Cmp(dst, cmp, int_of(&l.ty), l.regs[0], r.regs[0]));
            }
            Ty::Class(..) if identity => {
                self.emit(Inst::Cmp(dst, cmp, IntTy::U64, l.regs[0], r.regs[0]));
            }
            Ty::Str | Ty::Bytes if matches!(cmp, CmpOp::Eq | CmpOp::Ne) => {
                self.emit(Inst::BytesEq(dst, l.regs[0], r.regs[0]));
                if cmp == CmpOp::Ne {
                    self.emit(Inst::Not(dst, dst));
                }
            }
            ty if !identity
                && (matches!(cmp, CmpOp::Eq | CmpOp::Ne) || matches!(ty, Ty::Str | Ty::Bytes)) =>
            {
                let shape = self.shape(ty, 0)?;
                let shape = self.shape_id(shape);
                let mut args = l.regs.clone();
                args.extend(&r.regs);
                self.emit(Inst::Compare {
                    dst,
                    shape,
                    op: cmp,
                    args,
                });
            }
            _ => return Err(self.unsupported("comparing these values")),
        }
        Ok(out)
    }

    fn native(&mut self, op: Native, args: Vec<u32>, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        self.operation(out.regs.clone(), op, args)?;
        Ok(out)
    }

    /// One operation of the runtime. A read that may need codecs is repeated,
    /// calling the next one each time, until it has all their answers.
    fn operation(&mut self, dsts: Vec<u32>, op: Native, args: Vec<u32>) -> Result {
        let site = self.frame.site;
        let reads = matches!(
            op,
            Native::Decode { .. }
                | Native::Peek { .. }
                | Native::Inspect { .. }
                | Native::Report { .. }
        );
        let native = |dsts, op, args| Inst::Native {
            dsts,
            op,
            args,
            site,
        };
        if !reads || self.codecs.is_empty() {
            self.emit(native(dsts, op, args));
            return Ok(());
        }
        self.emit(native(Vec::new(), Native::CodecBegin, Vec::new()));
        let again = self.block_new();
        self.jump_to(again);
        self.emit(native(dsts, op, args));
        let (which, cursor) = (self.reg(false), self.reg(true));
        self.emit(native(vec![which, cursor], Native::CodecWanted, Vec::new()));
        for (number, codec) in self.codecs.clone().into_iter().enumerate() {
            let (call, next) = (self.block_new(), self.block_new());
            let wanted = self.constant(number as u64 + 1);
            let is = self.reg(false);
            self.emit(Inst::Cmp(is, CmpOp::Eq, IntTy::U64, which, wanted));
            self.end(Term::Branch(is, call, next));
            self.goto(call);
            let object = self.reg(true);
            self.emit(Inst::New(object, codec.layout));
            let answer = self.regs(&codec.ret)?;
            self.emit(Inst::Call {
                dsts: answer.regs.clone(),
                function: codec.decode,
                args: vec![object, cursor],
                site,
            });
            let mut supplied = answer.regs;
            if !matches!(codec.ret, Ty::Fallible(..)) {
                supplied.insert(0, self.constant(0));
            }
            self.emit(native(
                Vec::new(),
                Native::CodecSupply(codec.kind),
                supplied,
            ));
            self.end(Term::Jump(again));
            self.goto(next);
        }
        Ok(())
    }

    /// `binary[start..end]`.
    fn read(
        &mut self,
        target: &'p Expr,
        start: &'p Expr,
        end: &'p Expr,
        inclusive: bool,
    ) -> Result<Val> {
        let from = self.value_of(target)?;
        if matches!(from.ty, Ty::Bytes | Ty::List(_)) {
            return self.slice(&from, start, end, inclusive);
        }
        if from.ty != Ty::Binary {
            return Err(self.unsupported("this slice"));
        }
        let first = self.position(start)?.regs[0];
        let mut last = self.position(end)?.regs[0];
        if inclusive {
            let one = self.constant(1);
            let past = self.reg(false);
            let site = self.frame.site;
            self.emit(Inst::Bin(past, BinOp::Add, IntTy::U64, last, one, site));
            last = past;
        }
        let ty = Ty::Fallible(Box::new(Ty::Bytes), vec!["BoundsError".to_owned()]);
        self.native(Native::Read, vec![from.regs[0], first, last], &ty)
    }

    fn cursor_method(
        &mut self,
        whole: &'p Expr,
        target: &'p Expr,
        name: &str,
        turbofish: &'p [TypeExpr],
        args: &'p [Expr],
    ) -> Result<Val> {
        let mut regs = self.value_of(target)?.regs;
        let moves = || Ty::Fallible(Box::new(Ty::Void), vec!["BoundsError".to_owned()]);
        let (op, ty) = match (name, turbofish) {
            ("read" | "peek", [wire]) => {
                let ty = self.type_of(whole)?;
                let Ty::Fallible(value, _) = &ty else {
                    return Err(self.unsupported("this read"));
                };
                // The type of a `format` includes `meta`, which only
                // `inspect` computes: a read has no such field.
                let value = without_meta((**value).clone());
                let Ty::Fallible(_, errors) = ty else {
                    return Err(self.unsupported("this read"));
                };
                let ty = Ty::Fallible(Box::new(value.clone()), errors);
                let form = self.form_id(&value)?;
                let (wire, length) = self.wire(wire)?;
                regs.extend(length);
                let op = if name == "read" {
                    Native::Decode { wire, form }
                } else {
                    Native::Peek { wire, form }
                };
                (op, ty)
            }
            ("position", _) => (Native::Position, U64),
            ("remaining", _) => (Native::Remaining, U64),
            ("seek", _) => (Native::Seek, moves()),
            ("skip", _) => (Native::Skip, moves()),
            ("align", _) => (Native::Align, moves()),
            _ => return Err(self.unsupported(&format!("the method `{name}` of cursors"))),
        };
        for arg in args {
            regs.extend(self.position(arg)?.regs);
        }
        self.native(op, regs, &ty)
    }

    /// The number of a wire type, and the register of a length it computes.
    fn wire(&mut self, written: &'p TypeExpr) -> Result<(u32, Option<u32>)> {
        let (mut ty, mut lengths, mut length) = (written, Vec::new(), None);
        while let TypeExpr::Array { len, elem } = ty {
            match &**len {
                Expr::Int(n) => lengths.push(Some(*n)),
                other if lengths.is_empty() => {
                    length = Some(self.position(other)?.regs[0]);
                    lengths.push(None);
                }
                _ => return Err(self.unsupported("this array length")),
            }
            ty = elem;
        }
        let TypeExpr::Path(path) = ty else {
            return Err(self.unsupported("reading this type"));
        };
        let wire = Wire {
            name: path.join("::"),
            lengths,
        };
        let found = self.out.wires.iter().position(|w| *w == wire);
        let id = found.unwrap_or_else(|| {
            self.out.wires.push(wire);
            self.out.wires.len() - 1
        });
        Ok((id as u32, length))
    }

    /// Which variant an `enum` object is.
    fn variant_of(&mut self, object: u32) -> u32 {
        let tag = self.reg(false);
        self.emit(Inst::Load(tag, object, 0));
        let low = self.constant(u64::from(u32::MAX));
        let which = self.reg(false);
        let site = self.frame.site;
        self.emit(Inst::Bin(which, BinOp::And, IntTy::U64, tag, low, site));
        which
    }

    fn file_method(&mut self, target: &'p Expr, name: &str, args: &'p [Expr]) -> Result<Val> {
        let file = self.value_of(target)?;
        if let (Ty::File, "matches", [Expr::Ident(format)]) = (&file.ty, name, args) {
            let format = self.format_id(format)?;
            return self.native(Native::Matches(format), file.regs, &Ty::Bool);
        }
        let mut regs = file.regs.clone();
        for arg in args {
            regs.extend(self.position(arg)?.regs);
        }
        let fails = |ty: Ty, errors: &[&str]| {
            Ty::Fallible(
                Box::new(ty),
                errors.iter().map(|e| (*e).to_owned()).collect(),
            )
        };
        let (op, ty) = match (&file.ty, name, args.len()) {
            (Ty::File, "close", 0) => (Native::Close, fails(Ty::Void, &["IoError"])),
            (Ty::File, "flush", 0) => (Native::Flush, fails(Ty::Void, &["IoError"])),
            (Ty::File, "write_all_at", 2) => (
                Native::WriteAll,
                fails(Ty::Void, &["IoError", "BoundsError"]),
            ),
            (Ty::File | Ty::Binary, "stream", 1) => (Native::Stream, Ty::Stream),
            (Ty::Binary, "len", 0) => (Native::Len, U64),
            (Ty::Binary, "cursor", 0) => (Native::Cursor, Ty::Cursor),
            (Ty::File, "path", 0) => (Native::Path, Ty::Str),
            (Ty::Digest, "update", 1) => (Native::Update, Ty::Void),
            (Ty::Digest, "finalize", 0) => (Native::Finalize, Ty::Bytes),
            (Ty::Directory, "close", 0) => (Native::DirClose, fails(Ty::Void, &["IoError"])),
            (Ty::Directory, "walk", 0) => {
                let layout = self.list_layout(&Ty::File)?;
                let files = Ty::List(Box::new(Ty::File));
                (Native::Walk(layout), fails(files, &["IoError"]))
            }
            (Ty::Archive, "close", 0) => (Native::ArchiveClose, fails(Ty::Void, &["IoError"])),
            (Ty::Archive, "entries", 0) => {
                let layout = self.list_layout(&Ty::File)?;
                (Native::Entries(layout), Ty::List(Box::new(Ty::File)))
            }
            // A `Binary` is the number of its file.
            (Ty::File, "binary", 0) => {
                return Ok(Val {
                    ty: Ty::Binary,
                    regs: file.regs,
                });
            }
            _ => return Err(self.unsupported(&format!("the method `{name}` of files"))),
        };
        self.native(op, regs, &ty)
    }

    fn float(&mut self, op: BinaryOp, single: bool, a: u32, b: u32) -> Result<Val> {
        let (op, ty) = match (bin_op(op), cmp_op(op)) {
            (Some(BinOp::Add), _) => (FloatOp::Add, Ty::Float(single)),
            (Some(BinOp::Sub), _) => (FloatOp::Sub, Ty::Float(single)),
            (Some(BinOp::Mul), _) => (FloatOp::Mul, Ty::Float(single)),
            (Some(BinOp::Div), _) => (FloatOp::Div, Ty::Float(single)),
            (Some(BinOp::Rem), _) => (FloatOp::Rem, Ty::Float(single)),
            (None, Some(cmp)) => (FloatOp::Cmp(cmp), Ty::Bool),
            _ => return Err(self.unsupported("this operator on floats")),
        };
        let out = self.result(ty, false);
        self.emit(Inst::Float(out.regs[0], op, a, b));
        if out.ty == Ty::Float(true) {
            self.round(out.regs[0]);
        }
        Ok(out)
    }

    fn round(&mut self, r: u32) {
        let site = self.frame.site;
        self.emit(Inst::Convert {
            dst: r,
            src: r,
            how: Convert::Round,
            site,
        });
    }

    /// `as` between a float and a number.
    fn convert(&mut self, from: &Val, to: Ty) -> Result<Val> {
        match (&from.ty, &to) {
            (Ty::Quad, Ty::Quad) => return Ok(from.clone()),
            (Ty::Int(..), Ty::Quad) => {
                let op = WideOp::QuadFromInt(int_of(&from.ty));
                return self.wide(op, from.regs.clone(), &to);
            }
            (Ty::Float(_), Ty::Quad) => {
                return self.wide(WideOp::QuadFromFloat, from.regs.clone(), &to);
            }
            // Through the nearest `f64`.
            (Ty::Quad, _) => {
                let near = self.wide(WideOp::QuadToFloat, from.regs.clone(), &Ty::Float(false))?;
                return if to == Ty::Float(false) {
                    Ok(near)
                } else {
                    self.convert(&near, to)
                };
            }
            (Ty::Int(128, signed), Ty::Float(single)) => {
                let op = WideOp::ToFloat { signed: *signed };
                let out = self.wide(op, from.regs.clone(), &to.clone())?;
                if *single {
                    self.round(out.regs[0]);
                }
                return Ok(out);
            }
            (Ty::Float(_), Ty::Int(128, _)) => {
                let op = WideOp::FromFloat(int_of(&to));
                return self.wide(op, from.regs.clone(), &to);
            }
            _ => {}
        }
        let how = match (&from.ty, &to) {
            (Ty::Int(_, signed), Ty::Float(_)) => Some(Convert::FromInt { signed: *signed }),
            (Ty::Float(_), Ty::Int(..)) => Some(Convert::ToInt(int_of(&to))),
            (Ty::Float(_), Ty::Float(_)) => None,
            _ => return Err(self.unsupported("this cast")),
        };
        let out = self.result(to, false);
        let site = self.frame.site;
        match how {
            Some(how) => self.emit(Inst::Convert {
                dst: out.regs[0],
                src: from.regs[0],
                how,
                site,
            }),
            None => self.emit(Inst::Move(out.regs[0], from.regs[0])),
        }
        if out.ty == Ty::Float(true) {
            self.round(out.regs[0]);
        }
        Ok(out)
    }

    /// What a call of `decl` yields.
    pub(super) fn returned(&self, decl: &FnDecl, subst: &Subst) -> Result<Ty> {
        let ty = self.written(&decl.ret, subst)?;
        Ok(if decl.errors.is_empty() {
            ty
        } else {
            Ty::Fallible(Box::new(ty), error_names(&decl.errors))
        })
    }

    /// The bindings of the generics of `decl`, from a call to it.
    fn bindings_of(
        &self,
        decl: &FnDecl,
        mut subst: Subst,
        whole: &Expr,
        turbofish: &[TypeExpr],
        args: &[Expr],
    ) -> Result<Subst> {
        if decl.generics.is_empty() {
            return Ok(subst);
        }
        for (g, t) in decl.generics.iter().zip(turbofish) {
            subst.insert(g.name.clone(), self.written(t, &self.frame.subst)?);
        }
        let names: BTreeSet<&str> = decl.generics.iter().map(|g| g.name.as_str()).collect();
        for (param, arg) in decl.params.iter().zip(args) {
            let found = self.final_type(arg)?;
            Self::unify(&param.ty, &found, &names, &mut subst);
            self.unify_parent(&param.ty, &found, &names, &mut subst)?;
        }
        if let Ok(ret) = self.type_of(whole) {
            Self::unify(&decl.ret, &ret, &names, &mut subst);
        }
        // A bound may be what decides another generic: `X: Show<T>`.
        for g in &decl.generics {
            if let Some(found) = subst.get(&g.name).cloned() {
                for bound in &g.bounds {
                    self.unify_parent(bound, &found, &names, &mut subst)?;
                }
            }
        }
        if decl.generics.iter().any(|g| !subst.contains_key(&g.name)) {
            return Err(self.unsupported("a generic call whose types it cannot tell"));
        }
        Ok(subst)
    }

    /// The values of the arguments, one after another.
    fn arguments(&mut self, args: &'p [Expr], into: &mut Vec<u32>) -> Result {
        for arg in args {
            let mut val = self.expr(arg)?;
            // The callee cannot reach a local of this function, but it can
            // change a list held by an object while it reads it.
            if matches!(arg, Expr::Field { .. } | Expr::Index { .. }) {
                val = self.cloned(val)?;
            }
            into.extend(val.regs);
        }
        Ok(())
    }

    fn call(
        &mut self,
        whole: &'p Expr,
        callee: &'p Expr,
        turbofish: &'p [TypeExpr],
        args: &'p [Expr],
    ) -> Result<Val> {
        if let Some(found) = args.first().and_then(|a| self.facts.reflection(a)) {
            if let (Reflect::Of(_), [subject]) = (found, args) {
                return self.reflection_of(whole, subject, found);
            }
            return self.reflection(whole, found);
        }
        // A call that yields an `enum` may name one of its variants.
        if let (Some(name), Ok(ty @ Ty::Enum(..))) = (
            match callee {
                Expr::Ident(n) if !self.functions.contains_key(n) && n != "Some" => Some(n),
                Expr::Path(p) => p.last(),
                _ => None,
            },
            self.type_of(whole),
        ) && self.variant(&ty, name).is_ok()
        {
            return self.construct(ty, name, args);
        }
        match callee {
            Expr::Ident(name) => match (name.as_str(), args) {
                ("Some", [value]) => {
                    let val = self.owned(value)?;
                    let inner = val.ty.clone();
                    self.option(&inner, Some(val))
                }
                ("assert", [value]) => {
                    let c = self.expr(value)?.regs[0];
                    let site = self.frame.site;
                    self.emit(Inst::Assert(c, site));
                    Ok(Val {
                        ty: Ty::Void,
                        regs: Vec::new(),
                    })
                }
                _ => {
                    let Some((decl, module)) = self.functions.get(name).cloned() else {
                        return Err(self.unsupported(&format!("`{name}`")));
                    };
                    let subst = self.bindings_of(decl, Subst::new(), whole, turbofish, args)?;
                    let mut regs = Vec::new();
                    self.arguments(args, &mut regs)?;
                    let ret = self.returned(decl, &subst)?;
                    let id = self.instance(decl, module, subst, None)?;
                    let out = self.regs(&ret)?;
                    let site = self.frame.site;
                    self.emit(Inst::Call {
                        dsts: out.regs.clone(),
                        function: id,
                        args: regs,
                        site,
                    });
                    Ok(out)
                }
            },
            Expr::Path(path) if matches!(path.as_slice(), [t, f] if t == "File" && f == "open") => {
                let [path, mode] = args else {
                    return Err(self.unsupported("this call"));
                };
                let path = self.expr(path)?.regs[0];
                // `OpenMode` is an `enum`: the runtime takes which variant.
                let mode = self.expr(mode)?.regs[0];
                let which = self.variant_of(mode);
                let ty = Ty::Fallible(Box::new(Ty::File), vec!["IoError".to_owned()]);
                self.native(Native::Open, vec![path, which], &ty)
            }
            Expr::Path(path) if matches!(path.as_slice(), [t, f] if t == "Digest" && f == "sha256") => {
                self.native(Native::Sha256, Vec::new(), &Ty::Digest)
            }
            Expr::Path(path)
                if matches!(path.as_slice(), [t, f]
                    if (t == "Directory" || t == "Archive") && f == "open") =>
            {
                let [from] = args else {
                    return Err(self.unsupported("this call"));
                };
                let from = self.expr(from)?.regs[0];
                let (op, ty) = if path[0] == "Archive" {
                    (Native::ArchiveOpen, Ty::Archive)
                } else {
                    (Native::DirOpen, Ty::Directory)
                };
                let ty = Ty::Fallible(Box::new(ty), vec!["IoError".to_owned()]);
                self.native(op, vec![from], &ty)
            }
            Expr::Path(path) => {
                // `Type::function(...)`.
                let Some((method, owner)) = path.split_last() else {
                    return Err(self.unsupported("this call"));
                };
                let owner = self.named(&owner.join("::"), Vec::new())?;
                let Some(found) = self.method(&owner, method)? else {
                    return Err(self.unsupported("this call"));
                };
                let subst = self.bindings_of(found.decl, found.subst, whole, turbofish, args)?;
                let mut regs = Vec::new();
                self.arguments(args, &mut regs)?;
                let mut with_self = subst.clone();
                with_self.insert("Self".to_owned(), owner.clone());
                let ret = self.returned(found.decl, &with_self)?;
                let id = self.instance(found.decl, found.module, subst, Some(owner))?;
                let out = self.regs(&ret)?;
                let site = self.frame.site;
                self.emit(Inst::Call {
                    dsts: out.regs.clone(),
                    function: id,
                    args: regs,
                    site,
                });
                Ok(out)
            }
            Expr::Field { target, field } => {
                self.method_call(whole, target, field, turbofish, args)
            }
            _ => Err(self.unsupported("this call")),
        }
    }

    fn method_call(
        &mut self,
        whole: &'p Expr,
        target: &'p Expr,
        name: &str,
        turbofish: &'p [TypeExpr],
        args: &'p [Expr],
    ) -> Result<Val> {
        let is_super = matches!(target, Expr::Ident(n) if n == "super");
        let mut ty = if is_super {
            self.base_of_current()?
        } else {
            self.type_of(target)?
        };
        if let Ty::Ref(inner) = ty {
            ty = *inner;
        }
        if name == "compare"
            && matches!(ty, Ty::Int(..) | Ty::Float(_) | Ty::Str)
            && let [other] = args
        {
            let left = self.value_of(target)?;
            let right = self.value_of(other)?;
            return self.sign(&left, &right);
        }
        if matches!(ty, Ty::Bytes | Ty::Str | Ty::List(_)) {
            let list = self.value_of(target)?;
            return match (name, args) {
                ("len" | "count", []) => {
                    let out = self.result(U64, false);
                    self.emit(Inst::Len(out.regs[0], list.regs[0]));
                    Ok(out)
                }
                ("push", [value]) if list.ty != Ty::Str => {
                    let val = self.owned(value)?;
                    if let Ty::List(item) = &list.ty {
                        self.same_record(item, &val.ty)?;
                    }
                    self.emit(Inst::Push(list.regs[0], val.regs));
                    Ok(Val {
                        ty: Ty::Void,
                        regs: Vec::new(),
                    })
                }
                ("encode", [encoding]) if list.ty == Ty::Bytes => {
                    let encoding = self.expr(encoding)?.regs[0];
                    let which = self.variant_of(encoding);
                    self.native(Native::Encode, vec![list.regs[0], which], &Ty::Str)
                }
                _ => Err(self.unsupported(&format!("the method `{name}` of lists"))),
            };
        }
        if let (Ty::Identity, "matches", [Expr::Ident(format)]) = (&ty, name, args) {
            let identity = self.value_of(target)?;
            let format = self.format_id(format)?;
            return self.native(Native::Matches(format), vec![identity.regs[1]], &Ty::Bool);
        }
        if matches!(
            ty,
            Ty::File | Ty::Binary | Ty::Digest | Ty::Directory | Ty::Archive
        ) {
            return self.file_method(target, name, args);
        }
        if ty == Ty::Cursor {
            return self.cursor_method(whole, target, name, turbofish, args);
        }
        let found = self.method(&ty, name)?;
        let through_table = !is_super
            && match &ty {
                Ty::Interface(..) => true,
                Ty::Class(class, _) => self.overridden(class, name),
                _ => false,
            };
        let decl = match &found {
            Some(found) => found.decl,
            None => self.required(&ty, name)?,
        };
        let Some(receiver) = decl.receiver else {
            return Err(self.unsupported("this call"));
        };
        let by_value = matches!(ty, Ty::Struct(..));
        let lent = by_value && self.is_lent(decl);
        let (self_val, place) = if lent {
            let val = Val {
                ty: ty.clone(),
                regs: self.refer(target)?.regs,
            };
            (val, None)
        } else if is_super {
            let Some(local) = self.local("self").cloned() else {
                return Err(self.unsupported("`super` here"));
            };
            (local.val, None)
        } else if by_value && receiver == Receiver::RefMut && self.outlives(target)? {
            let (place, ty) = self.through(target)?;
            let val = self.value_of(target)?;
            (Val { ty, regs: val.regs }, Some(place))
        } else {
            (self.value_of(target)?, None)
        };
        let mut regs = self_val.regs.clone();
        let own = found.as_ref().map(|f| f.subst.clone());
        let subst = self.bindings_of(decl, own.unwrap_or_default(), whole, turbofish, args)?;
        self.arguments(args, &mut regs)?;
        // For `a < b` the whole is the `bool`, not what `compare` returns.
        let ret = if through_table && !matches!(whole, Expr::Binary { .. }) {
            self.type_of(whole)?
        } else {
            let mut with_self = subst.clone();
            with_self.insert("Self".to_owned(), ty.clone());
            self.returned(decl, &with_self)?
        };
        let out = self.regs(&ret)?;
        let mut dsts = out.regs.clone();
        let back = match &place {
            Some(_) => Some(self.regs(&ty)?),
            None => None,
        };
        if let Some(back) = &back {
            dsts.extend(&back.regs);
        }
        let site = self.frame.site;
        if through_table {
            let (Ty::Class(of, _) | Ty::Interface(of, _)) = &ty else {
                return Err(self.unsupported("this call"));
            };
            let generics = decl.generics.iter().map(|g| subst[&g.name].clone());
            let slot = (name.to_owned(), !decl.errors.is_empty(), generics.collect());
            let found = self.methods.iter().position(|m| *m == slot);
            let method = found.unwrap_or_else(|| {
                self.methods.push(slot);
                self.methods.len() - 1
            });
            self.virtuals.insert((of.clone(), method));
            self.emit(Inst::Virtual {
                dsts,
                method: method as u32,
                args: regs,
                site,
            });
        } else {
            let Some(found) = found else {
                return Err(self.unsupported("this call"));
            };
            // Shared code of a base class is compiled once for the base.
            let this = if is_super {
                self.frame.subst.get("Self").cloned().unwrap_or(ty.clone())
            } else {
                ty.clone()
            };
            let id = self.instance(decl, found.module, subst, Some(this))?;
            self.emit(Inst::Call {
                dsts,
                function: id,
                args: regs,
                site,
            });
        }
        if let (Some(place), Some(back)) = (place, back) {
            self.write(&place, &back)?;
        }
        Ok(out)
    }

    /// The class above the one that declares the method being compiled.
    fn base_of_current(&self) -> Result<Ty> {
        let chain = match self.frame.subst.get("Self") {
            Some(this) => self.chain(this)?,
            None => Vec::new(),
        };
        let declares = |t: &Ty| {
            let Ty::Class(name, _) = t else { return false };
            let super::Decl::Class(d) = self.types[name.as_str()] else {
                return false;
            };
            let current = self.frame.decl;
            d.methods
                .iter()
                .any(|m| current.is_some_and(|c| std::ptr::eq(c, m)))
        };
        let own = chain.iter().position(declares);
        match own.and_then(|at| chain.get(at + 1)) {
            Some(base) => Ok(base.clone()),
            None => Err(self.unsupported("`super` here")),
        }
    }

    /// The result of `ann::on` or `ann::members`, known when compiling.
    fn reflection(&mut self, whole: &Expr, found: &'p Reflect) -> Result<Val> {
        let ty = self.type_of(whole)?;
        match (found, &ty) {
            (Reflect::On(args), Ty::Option(inner)) => {
                let value = match args {
                    Some(args) => Some(self.annotation(inner, args.iter().map(|a| &a.0))?),
                    None => None,
                };
                self.option(inner, value)
            }
            (Reflect::Members(members), Ty::List(item)) => {
                let Ty::Tuple(pair) = &**item else {
                    return Err(self.unsupported("this reflection"));
                };
                let layout = self.list_layout(item)?;
                let out = self.result(ty.clone(), true);
                self.emit(Inst::NewList(out.regs[0], layout));
                for (name, args) in members {
                    let mut words = self.literal_bytes(name.as_bytes(), Ty::Str).regs;
                    words.extend(self.annotation(&pair[1], args.iter().map(|a| &a.0))?.regs);
                    self.emit(Inst::Push(out.regs[0], words));
                }
                Ok(out)
            }
            _ => Err(self.unsupported("this reflection")),
        }
    }

    /// `ann::of(value)`: known here for a `struct` or an `enum`, and asked of
    /// the object's own class through its method table otherwise.
    pub(super) fn reflection_of(
        &mut self,
        whole: &Expr,
        subject: &'p Expr,
        found: &'p Reflect,
    ) -> Result<Val> {
        let value = self.value_of(subject)?;
        let ty = self.type_of(whole)?;
        let (Reflect::Of(all), Ty::Option(inner)) = (found, &ty) else {
            return Err(self.unsupported("this reflection"));
        };
        match &value.ty {
            Ty::Struct(name, _) | Ty::Enum(name, _) => self.annotation_on(name, inner, all),
            Ty::Class(of, _) | Ty::Interface(of, _) => {
                let slot = (format!("@{inner:?}"), false, Vec::new());
                let method = self
                    .methods
                    .iter()
                    .position(|m| *m == slot)
                    .unwrap_or_else(|| {
                        self.methods.push(slot);
                        self.methods.len() - 1
                    });
                self.reflections
                    .insert(method, (inner.as_ref().clone(), all));
                self.virtuals.insert((of.clone(), method));
                let out = self.regs(&ty)?;
                let site = self.frame.site;
                self.emit(Inst::Virtual {
                    dsts: out.regs.clone(),
                    method: method as u32,
                    args: value.regs,
                    site,
                });
                Ok(out)
            }
            _ => Err(self.unsupported("this reflection")),
        }
    }

    /// The annotation of the declaration `name`, or `None`.
    pub(super) fn annotation_on(
        &mut self,
        name: &str,
        inner: &Ty,
        all: &'p [(String, Vec<(Expr, Type)>)],
    ) -> Result<Val> {
        let value = match all.iter().find(|d| d.0 == name) {
            Some((_, args)) => Some(self.annotation(inner, args.iter().map(|a| &a.0))?),
            None => None,
        };
        self.option(inner, value)
    }

    /// The value of an annotation: its arguments, one field each.
    fn annotation<'e>(
        &mut self,
        ty: &Ty,
        args: impl ExactSizeIterator<Item = &'e Expr>,
    ) -> Result<Val> {
        let fields = self.fields(ty)?;
        if fields.len() != args.len() {
            return Err(self.unsupported("this annotation argument"));
        }
        let mut regs = Vec::new();
        for (arg, (_, wanted)) in args.zip(&fields) {
            regs.extend(self.literal(arg, wanted)?.regs);
        }
        Ok(Val {
            ty: ty.clone(),
            regs,
        })
    }

    /// An argument of an annotation: a literal, a list or another annotation.
    fn literal(&mut self, value: &Expr, wanted: &Ty) -> Result<Val> {
        Ok(match (value, wanted) {
            (Expr::Int(v), _) => self.number(wanted.clone(), *v, false),
            (Expr::Bool(b), _) => self.one(Ty::Bool, u64::from(*b)),
            (Expr::Unary { expr, .. }, _) => match **expr {
                // The checker lets only a negated integer through.
                Expr::Int(v) => self.number(wanted.clone(), v, true),
                _ => return Err(self.unsupported("this annotation argument")),
            },
            (Expr::Str(s), _) => self.literal_bytes(s.as_bytes(), Ty::Str),
            (Expr::Array(items), Ty::Bytes) => {
                let bytes: Option<Vec<u8>> = items
                    .iter()
                    .map(|item| match item {
                        Expr::Int(v) => u8::try_from(*v).ok(),
                        _ => None,
                    })
                    .collect();
                let Some(bytes) = bytes else {
                    return Err(self.unsupported("this annotation argument"));
                };
                self.literal_bytes(&bytes, Ty::Bytes)
            }
            (Expr::Array(items), Ty::List(item)) => {
                let layout = self.list_layout(item)?;
                let out = self.result(wanted.clone(), true);
                self.emit(Inst::NewList(out.regs[0], layout));
                for value in items {
                    let words = self.literal(value, item)?.regs;
                    self.emit(Inst::Push(out.regs[0], words));
                }
                out
            }
            (Expr::Annotation(a), _) => self.annotation(wanted, a.args.iter())?,
            _ => return Err(self.unsupported("this annotation argument")),
        })
    }

    /// A method an interface or an abstract class only declares.
    fn required(&self, ty: &Ty, name: &str) -> Result<&'p FnDecl> {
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

/// `ty` as a cursor reads it: without the `meta` it would have to compute.
fn without_meta(ty: Ty) -> Ty {
    match ty {
        Ty::Record(fields) => Ty::Record(
            fields
                .into_iter()
                // An empty one holds nothing, so both ways of reading agree.
                .filter(|f| f.0 != "meta" || matches!(&f.1, Ty::Record(m) if m.is_empty()))
                .collect(),
        ),
        Ty::List(item) => Ty::List(Box::new(without_meta(*item))),
        other => other,
    }
}
