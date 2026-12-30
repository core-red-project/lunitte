//! Calls: functions, methods and the runtime's own.

use super::{BYTE, Lower, Result, Subst, Ty, U64, Val, error_names, without_meta};
use crate::decode::Wire;
use crate::ir::{BinOp, CmpOp, Inst, IntTy, Native, Scan};
use lunitte_syntax::ast::{Expr, ExprKind, FnDecl, Receiver, TypeExpr};
use lunitte_typecheck::Reflect;
use std::collections::BTreeSet;

impl<'p> Lower<'p> {
    pub(super) fn native(&mut self, op: Native, args: Vec<u32>, ty: &Ty) -> Result<Val> {
        let out = self.regs(ty)?;
        self.operation(out.regs.clone(), op, args)?;
        Ok(out)
    }

    /// `binary[start..end]`.
    pub(super) fn read(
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

    pub(super) fn cursor_method(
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
    pub(super) fn wire(&mut self, written: &'p TypeExpr) -> Result<(u32, Option<u32>)> {
        let (mut ty, mut lengths, mut length) = (written, Vec::new(), None);
        while let TypeExpr::Array { len, elem } = ty {
            match &len.kind {
                ExprKind::Int(n) => lengths.push(Some(*n)),
                _ if lengths.is_empty() => {
                    length = Some(self.position(len)?.regs[0]);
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
    pub(super) fn variant_of(&mut self, object: u32) -> u32 {
        let tag = self.reg(false);
        self.emit(Inst::Load(tag, object, 0));
        let low = self.constant(u64::from(u32::MAX));
        let which = self.reg(false);
        let site = self.frame.site;
        self.emit(Inst::Bin(which, BinOp::And, IntTy::U64, tag, low, site));
        which
    }

    pub(super) fn file_method(
        &mut self,
        target: &'p Expr,
        name: &str,
        args: &'p [Expr],
    ) -> Result<Val> {
        let file = self.value_of(target)?;
        if let (
            Ty::File,
            "matches",
            [
                Expr {
                    kind: ExprKind::Ident(format),
                    ..
                },
            ],
        ) = (&file.ty, name, args)
        {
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
    pub(super) fn bindings_of(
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
    pub(super) fn arguments(&mut self, args: &'p [Expr], into: &mut Vec<u32>) -> Result {
        for arg in args {
            let mut val = self.expr(arg)?;
            // The callee cannot reach a local of this function, but it can
            // change a list held by an object while it reads it.
            if matches!(&arg.kind, ExprKind::Field { .. } | ExprKind::Index { .. }) {
                val = self.cloned(val)?;
            }
            into.extend(val.regs);
        }
        Ok(())
    }

    pub(super) fn call(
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
            match &callee.kind {
                ExprKind::Ident(n) if !self.functions.contains_key(n) && n != "Some" => Some(n),
                ExprKind::Path(p) => p.last(),
                _ => None,
            },
            self.type_of(whole),
        ) && self.variant(&ty, name).is_ok()
        {
            return self.construct(ty, name, args);
        }
        match &callee.kind {
            ExprKind::Ident(name) => match (name.as_str(), args) {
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
            ExprKind::Path(path) if matches!(path.as_slice(), [t, f] if t == "File" && f == "open") =>
            {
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
            ExprKind::Path(path) if matches!(path.as_slice(), [t, f] if t == "Digest" && f == "sha256") => {
                self.native(Native::Sha256, Vec::new(), &Ty::Digest)
            }
            ExprKind::Path(path)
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
            ExprKind::Path(path) => {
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
            ExprKind::Field { target, field } => {
                self.method_call(whole, target, field, turbofish, args)
            }
            _ => Err(self.unsupported("this call")),
        }
    }

    /// `sum`, `count` and `find` of a list of integers.
    fn scan(&mut self, list: &Val, name: &str, args: &'p [Expr]) -> Result<Val> {
        let item = match &list.ty {
            Ty::Bytes => BYTE,
            Ty::List(item) => (**item).clone(),
            _ => return Err(self.unsupported(&format!("`{name}` of this"))),
        };
        let Ty::Int(..=64, signed) = item else {
            return Err(self.unsupported(&format!("`{name}` of a list of this")));
        };
        let value = match args {
            [value] => self.value_of(value)?.regs[0],
            _ => self.constant(0),
        };
        let (op, ty) = match name {
            "sum" => {
                let op = if signed { Scan::SignedSum } else { Scan::Sum };
                (op, Ty::Int(64, signed))
            }
            "count" => (Scan::Count, U64),
            _ => (Scan::Find, U64),
        };
        let out = self.result(ty, false);
        let site = self.frame.site;
        self.emit(Inst::Scan {
            dst: out.regs[0],
            op,
            list: list.regs[0],
            value,
            site,
        });
        if op != Scan::Find {
            return Ok(out);
        }
        // `None` when the answer is no position, with 0 in both words.
        let none = self.constant(u64::MAX);
        let found = self.reg(false);
        self.emit(Inst::Cmp(found, CmpOp::Ne, IntTy::U64, out.regs[0], none));
        let at = self.reg(false);
        self.emit(Inst::Bin(
            at,
            BinOp::Mul,
            IntTy::U64,
            out.regs[0],
            found,
            site,
        ));
        Ok(Val {
            ty: Ty::Option(Box::new(U64)),
            regs: vec![found, at],
        })
    }

    pub(super) fn method_call(
        &mut self,
        whole: &'p Expr,
        target: &'p Expr,
        name: &str,
        turbofish: &'p [TypeExpr],
        args: &'p [Expr],
    ) -> Result<Val> {
        let is_super = matches!(&target.kind, ExprKind::Ident(n) if n == "super");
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
                ("sum" | "count" | "find", _) if list.ty != Ty::Str => self.scan(&list, name, args),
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
        if let (
            Ty::Identity,
            "matches",
            [
                Expr {
                    kind: ExprKind::Ident(format),
                    ..
                },
            ],
        ) = (&ty, name, args)
        {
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
        let ret = if through_table && !matches!(&whole.kind, ExprKind::Binary { .. }) {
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
    pub(super) fn base_of_current(&self) -> Result<Ty> {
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
}
