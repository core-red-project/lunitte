//! Annotations read by the program.

use super::{Lower, Result, Ty, Val};
use crate::ir::Inst;
use lunitte_syntax::ast::Expr;
use lunitte_typecheck::{Reflect, Type};

impl<'p> Lower<'p> {
    /// The result of `ann::on` or `ann::members`, known when compiling.
    pub(super) fn reflection(&mut self, whole: &Expr, found: &'p Reflect) -> Result<Val> {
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
    pub(super) fn annotation<'e>(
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
}
