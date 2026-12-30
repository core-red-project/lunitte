//! Variables and the places that can be written.

use super::{
    BYTE, BinOp, Expr, ExprKind, FnDecl, Inst, IntTy, Local, Lower, Place, Result, Ty, Val, behind,
    handle, reference_to,
};

impl<'p> Lower<'p> {
    /// The value of a local as registers of its own.
    pub(super) fn read_local(&mut self, local: &Local) -> Result<Val> {
        if !local.boxed && !local.mutable {
            return Ok(local.val.clone());
        }
        // What is read now may be written before it is used.
        let out = self.regs(&local.val.ty)?;
        if local.boxed {
            for (n, r) in out.regs.clone().into_iter().enumerate() {
                match local.val.regs[..] {
                    [object, position] => {
                        self.emit(Inst::RefGet(r, object, position, n as u32));
                    }
                    _ => self.emit(Inst::Load(r, local.val.regs[0], n as u32)),
                }
            }
        } else {
            self.copy_into(&out.regs, &local.val.regs);
        }
        Ok(out)
    }

    pub(super) fn local(&self, name: &str) -> Option<&Local> {
        self.frame.scopes.iter().rev().find_map(|s| s.get(name))
    }

    /// Whether `expr` names a value that stays where it is.
    pub(super) fn is_place(expr: &Expr) -> bool {
        matches!(
            &expr.kind,
            ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Index { .. }
        )
    }

    /// The value of `expr` for a new owner: lists are copied, since a list is a
    /// value and not a reference.
    pub(super) fn owned(&mut self, expr: &'p Expr) -> Result<Val> {
        let val = self.expr(expr)?;
        if Self::is_place(expr) {
            self.cloned(val)
        } else {
            Ok(val)
        }
    }

    pub(super) fn cloned(&mut self, val: Val) -> Result<Val> {
        let lists = self.lists_in(&val.ty)?;
        if !lists.contains(&true) {
            return Ok(val);
        }
        let out = self.regs(&val.ty)?;
        for (n, list) in lists.into_iter().enumerate() {
            let (to, from) = (out.regs[n], val.regs[n]);
            self.emit(if list {
                Inst::Clone(to, from)
            } else {
                Inst::Move(to, from)
            });
        }
        Ok(out)
    }

    /// For each word, whether it holds a list that can be changed.
    pub(super) fn lists_in(&self, ty: &Ty) -> Result<Vec<bool>> {
        Ok(match ty {
            Ty::Bytes | Ty::List(_) => vec![true],
            Ty::Fallible(ok, _) => {
                let mut out = vec![false];
                out.extend(self.lists_in(ok)?);
                out
            }
            Ty::Option(inner) => {
                let mut out = if self.niche(inner) {
                    Vec::new()
                } else {
                    vec![false]
                };
                out.extend(self.lists_in(inner)?);
                out
            }
            Ty::Tuple(all) => {
                let mut out = Vec::new();
                for t in all {
                    out.extend(self.lists_in(t)?);
                }
                out
            }
            Ty::Struct(..) => {
                let mut out = Vec::new();
                for (_, t) in self.fields(ty)? {
                    out.extend(self.lists_in(&t)?);
                }
                out
            }
            other => vec![false; self.kinds(other)?.len()],
        })
    }

    /// The words of field `name` within a value of `ty`.
    pub(super) fn field_at(&self, ty: &Ty, name: &str) -> Result<(usize, Ty)> {
        let mut at = 0;
        for (field, t) in self.fields(ty)? {
            if field == name {
                return Ok((at, t));
            }
            at += self.kinds(&t)?.len();
        }
        Err(self.unsupported(&format!("the member `{name}`")))
    }

    pub(super) fn place(&mut self, expr: &'p Expr) -> Result<(Place, Ty)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let Some(local) = self.local(name) else {
                    return Err(self.unsupported("assigning to this"));
                };
                let ty = local.val.ty.clone();
                Ok(match local.val.regs[..] {
                    [object, position] if local.boxed => (Place::Ref(object, position, 0), ty),
                    _ if local.boxed => (Place::Object(local.val.regs[0], 0), ty),
                    _ => (Place::Regs(local.val.regs.clone()), ty),
                })
            }
            ExprKind::Field { target, field } => {
                let owner = self.type_of(target)?;
                if matches!(behind(&owner), Ty::Class(..)) {
                    let object = self.value_of(target)?;
                    let (at, ty) = self.field_at(&object.ty, field)?;
                    return Ok((Place::Object(object.regs[0], at as u32), ty));
                }
                let (place, owner) = self.through(target)?;
                let (at, ty) = self.field_at(&owner, field)?;
                let len = self.kinds(&ty)?.len();
                let place = match place {
                    Place::Regs(r) => Place::Regs(r[at..at + len].to_vec()),
                    Place::Object(o, base) => Place::Object(o, base + at as u32),
                    Place::Ref(o, position, base) => Place::Ref(o, position, base + at as u32),
                    Place::Element(l, i, whole, base, _, bytes) => {
                        Place::Element(l, i, whole, base + at, len, bytes)
                    }
                };
                Ok((place, ty))
            }
            ExprKind::Index { target, index } => {
                let list = self.value_of(target)?;
                let item = match &list.ty {
                    Ty::Bytes => BYTE,
                    Ty::List(item) => (**item).clone(),
                    _ => return Err(self.unsupported("indexing this")),
                };
                let at = self.position(index)?.regs[0];
                let kinds = self.kinds(&item)?;
                let len = kinds.len();
                let bytes = list.ty == Ty::Bytes;
                Ok((Place::Element(list.regs[0], at, kinds, 0, len, bytes), item))
            }
            _ => Err(self.unsupported("assigning to this")),
        }
    }

    /// The place `expr` names, going through it if it holds a reference.
    pub(super) fn through(&mut self, expr: &'p Expr) -> Result<(Place, Ty)> {
        // `self` of a `struct` is declared `&mut` but held in registers.
        if let ExprKind::Ident(name) = &expr.kind
            && self
                .local(name)
                .is_some_and(|l| !matches!(l.val.ty, Ty::Ref(_)))
        {
            return self.place(expr);
        }
        let ty = self.type_of(expr)?;
        let Ty::Ref(inner) = ty else {
            return self.place(expr);
        };
        let val = self.expr(expr)?;
        Ok((Place::Ref(val.regs[0], val.regs[1], 0), *inner))
    }

    /// `&place`: the object and position of what it names.
    pub(super) fn refer(&mut self, expr: &'p Expr) -> Result<Val> {
        let ty = self.type_of(expr)?;
        let own = matches!(self.frame.subst.get("Self"), Some(Ty::Struct(..)));
        let of_self = own && Self::root(expr) == Some("self");
        let whole_self = own && matches!(&expr.kind, ExprKind::Ident(n) if n == "self");
        if handle(&ty) && !whole_self {
            return self.expr(expr);
        }
        if of_self && self.local("self").is_some_and(|l| !l.boxed) {
            if let Some(decl) = self.frame.decl {
                self.lent
                    .borrow_mut()
                    .insert(std::ptr::from_ref(decl).addr());
            }
            // What is compiled now is thrown away.
            return Ok(Val {
                ty: reference_to(ty),
                regs: vec![self.reg(true), self.reg(false)],
            });
        }
        if whole_self && let Some(local) = self.local("self") {
            let mut regs = local.val.regs.clone();
            let ty = reference_to(local.val.ty.clone());
            if regs.len() == 1 {
                regs.push(self.constant(0));
            }
            return Ok(Val { ty, regs });
        }
        let (object, at) = match &expr.kind {
            ExprKind::Ident(name) if self.local(name).is_some() => {
                let Some(local) = self.local(name).cloned() else {
                    return Err(self.unsupported("this reference"));
                };
                if handle(&local.val.ty) {
                    return self.expr(expr);
                }
                if !local.boxed {
                    // Compiled again with the name in an object.
                    self.frame.unboxed.insert(name.clone());
                }
                (local.val.regs[0], self.constant(0))
            }
            ExprKind::Field { target, field } => {
                let owner = self.type_of(target)?;
                if matches!(behind(&owner), Ty::Class(..)) {
                    let object = self.value_of(target)?;
                    let (at, _) = self.field_at(&object.ty, field)?;
                    (object.regs[0], self.constant(at as u64))
                } else {
                    let base = self.refer(target)?;
                    let inner = behind(&base.ty).clone();
                    let (offset, _) = self.field_at(&inner, field)?;
                    let offset = self.constant(offset as u64);
                    let at = self.reg(false);
                    let site = self.frame.site;
                    self.emit(Inst::Bin(
                        at,
                        BinOp::Add,
                        IntTy::U64,
                        base.regs[1],
                        offset,
                        site,
                    ));
                    (base.regs[0], at)
                }
            }
            ExprKind::Index { target, index } if !matches!(index.kind, ExprKind::Range { .. }) => {
                let list = self.value_of(target)?;
                if !matches!(list.ty, Ty::Bytes | Ty::List(_)) {
                    return Err(self.unsupported("a reference to this"));
                }
                let index = self.position(index)?.regs[0];
                // Reading it checks that it is there.
                let item = self.regs(&ty)?;
                let site = self.frame.site;
                self.emit(Inst::Get {
                    bytes: list.ty == Ty::Bytes,
                    dsts: item.regs.clone(),
                    list: list.regs[0],
                    index,
                    site,
                });
                let stride = self.constant(item.regs.len() as u64);
                let at = self.reg(false);
                self.emit(Inst::Bin(at, BinOp::Mul, IntTy::U64, index, stride, site));
                (list.regs[0], at)
            }
            ExprKind::Ident(_) | ExprKind::Index { .. } => {
                return Err(self.unsupported("a reference to this"));
            }
            // A value nothing else names gets an object of its own.
            _ => {
                let val = self.expr(expr)?;
                let object = self.boxed(val)?.regs[0];
                (object, self.constant(0))
            }
        };
        Ok(Val {
            ty: reference_to(ty),
            regs: vec![object, at],
        })
    }

    pub(super) fn is_lent(&self, decl: &FnDecl) -> bool {
        self.lent
            .borrow()
            .contains(&std::ptr::from_ref(decl).addr())
    }

    /// Whether what `expr` names is still there afterwards.
    pub(super) fn outlives(&self, expr: &Expr) -> Result<bool> {
        Ok(match &expr.kind {
            ExprKind::Ident(_) | ExprKind::Index { .. } => true,
            ExprKind::Field { target, .. } => {
                let owner = self.type_of(target)?;
                matches!(behind(&owner), Ty::Class(..)) || self.outlives(target)?
            }
            _ => matches!(self.type_of(expr)?, Ty::Ref(_)),
        })
    }

    /// The name a place starts at.
    pub(super) fn root(expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name),
            ExprKind::Field { target, .. } | ExprKind::Index { target, .. } => Self::root(target),
            _ => None,
        }
    }

    /// Writes `regs` to the words of `place`.
    pub(super) fn write(&mut self, place: &Place, val: &Val) -> Result {
        match place {
            Place::Regs(to) => {
                // `p = P { x: p.y, y: p.x }` must read before it writes.
                let temp = self.regs(&val.ty)?;
                self.copy_into(&temp.regs, &val.regs);
                self.copy_into(to, &temp.regs);
            }
            Place::Object(object, base) => {
                for (n, r) in val.regs.iter().enumerate() {
                    self.emit(Inst::Store(*object, base + n as u32, *r));
                }
            }
            Place::Ref(object, at, base) => {
                for (n, r) in val.regs.iter().enumerate() {
                    self.emit(Inst::RefSet(*object, *at, base + n as u32, *r));
                }
            }
            Place::Element(list, index, whole, base, len, bytes) => {
                let site = self.frame.site;
                let mut words = val.regs.clone();
                if whole.len() != *len {
                    // Read the whole element, replace the field, write it back.
                    words = whole.iter().map(|k| self.reg(*k)).collect();
                    self.emit(Inst::Get {
                        bytes: *bytes,
                        dsts: words.clone(),
                        list: *list,
                        index: *index,
                        site,
                    });
                    words[*base..*base + *len].copy_from_slice(&val.regs);
                }
                self.emit(Inst::Set {
                    bytes: *bytes,
                    list: *list,
                    index: *index,
                    srcs: words,
                    site,
                });
            }
        }
        Ok(())
    }

    /// What a cursor reads of a `format` with `meta` does not have it, so it
    /// is another kind of value than what `inspect` gives.
    pub(super) fn same_record(&self, wanted: &Ty, found: &Ty) -> Result {
        if matches!(wanted, Ty::Record(_)) && wanted != found {
            return Err(self.fail(
                "E0908",
                "what a cursor reads has no `meta`: it cannot be held with what `inspect` gives",
            ));
        }
        Ok(())
    }

    pub(super) fn assign(&mut self, target: &'p Expr, value: &'p Expr) -> Result {
        let val = self.owned(value)?;
        let (place, ty) = if self.facts.writes_through(target) {
            self.through(target)?
        } else {
            self.place(target)?
        };
        self.same_record(&ty, &val.ty)?;
        self.write(&place, &val)
    }
}
