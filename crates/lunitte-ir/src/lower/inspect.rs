//! `inspect` and the `meta` it gives.

use super::{Lower, Result, Ty, U64, Val, report};
use crate::ir::{CmpOp, Inst, IntTy, Native};
use lunitte_syntax::ast::{Expr, InspectClause};

/// `ty` as a cursor reads it: without the `meta` it would have to compute.
pub(super) fn without_meta(ty: Ty) -> Ty {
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

impl<'p> Lower<'p> {
    /// `inspect file { identity, structure using F, meta using F }`.
    pub(super) fn inspect_clauses(
        &mut self,
        target: &'p Expr,
        clauses: &'p [InspectClause],
    ) -> Result<Val> {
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
    pub(super) fn metadata(&mut self, keys: &Val) -> Result<u32> {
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
}
