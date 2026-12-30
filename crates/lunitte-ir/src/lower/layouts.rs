//! Types, their words and their layouts on the heap.

use super::{
    BYTE, Block, Decl, Expr, FnDecl, Function, GenericParam, I64, Inst, Layout, Lower, Receiver,
    Reg, Result, Shape, Site, Subst, Term, Ty, Type, TypeExpr, Val, int_named, int_of, list_of,
    reference_to, report, short, signature, structure,
};

impl<'p> Lower<'p> {
    // Types.

    /// The type `ty` names, with `subst` for the generic parameters.
    pub(super) fn named(&self, name: &str, args: Vec<Ty>) -> Result<Ty> {
        match name {
            "File" => return Ok(Ty::File),
            "Binary" => return Ok(Ty::Binary),
            "Stream" => return Ok(Ty::Stream),
            "Cursor" => return Ok(Ty::Cursor),
            "Digest" => return Ok(Ty::Digest),
            "Directory" => return Ok(Ty::Directory),
            "Archive" => return Ok(Ty::Archive),
            "Path" => return Ok(Ty::Str),
            "ByteView" => return Ok(Ty::Bytes),
            "Identity" => return Ok(Ty::Identity),
            "Signature" => return Ok(signature()),
            "Structure" => return Ok(structure()),
            "Metadata" => return Ok(Ty::Metadata),
            "InspectReport" => {
                let layers = report().map(|(n, t)| (n, Ty::Held(Box::new(t))));
                return Ok(Ty::Record(layers.to_vec()));
            }
            _ => {}
        }
        Ok(match self.types.get(name) {
            Some(Decl::Struct(_)) => Ty::Struct(name.to_owned(), args),
            Some(Decl::Class(_)) => Ty::Class(name.to_owned(), args),
            Some(Decl::Interface(_)) => Ty::Interface(name.to_owned(), args),
            Some(Decl::Enum(_)) => Ty::Enum(name.to_owned(), args),
            None => return Err(self.unsupported(&format!("the type `{name}`"))),
        })
    }

    pub(super) fn written(&self, ty: &TypeExpr, subst: &Subst) -> Result<Ty> {
        Ok(match ty {
            TypeExpr::Void => Ty::Void,
            TypeExpr::Tuple(items) => Ty::Tuple(
                items
                    .iter()
                    .map(|t| self.written(t, subst))
                    .collect::<Result<_>>()?,
            ),
            TypeExpr::Slice(elem) | TypeExpr::Array { elem, .. } => {
                list_of(self.written(elem, subst)?)
            }
            TypeExpr::Optional(inner) => Ty::Option(Box::new(self.written(inner, subst)?)),
            TypeExpr::Ref { inner, .. } => reference_to(self.written(inner, subst)?),
            TypeExpr::Path(path) => {
                let name = path.join("::");
                if let Some(bound) = subst.get(&name) {
                    bound.clone()
                } else {
                    match name.as_str() {
                        "bool" => Ty::Bool,
                        "f32" => Ty::Float(true),
                        "f64" => Ty::Float(false),
                        "f128" => Ty::Quad,
                        "str" => Ty::Str,
                        "void" => Ty::Void,
                        _ => match int_named(&name) {
                            Some(int) => int,
                            None => self.named(&name, Vec::new())?,
                        },
                    }
                }
            }
            TypeExpr::Generic { path, args } => {
                let args = args
                    .iter()
                    .map(|a| self.written(a, subst))
                    .collect::<Result<_>>()?;
                self.named(&path.join("::"), args)?
            }
        })
    }

    pub(super) fn checked(&self, ty: &Type) -> Result<Ty> {
        Ok(match ty {
            Type::Void => Ty::Void,
            Type::Bool => Ty::Bool,
            Type::Str => Ty::Str,
            Type::Int(None) => I64,
            Type::Float(Some("f128")) => Ty::Quad,
            Type::Float(name) => Ty::Float(*name == Some("f32")),
            Type::Int(Some(name)) => match int_named(name) {
                Some(int) => int,
                None => return Err(self.unsupported("this number")),
            },
            Type::Array(t) | Type::Slice(t) => list_of(self.checked(t)?),
            Type::Optional(t) => Ty::Option(Box::new(self.checked(t)?)),
            Type::Tuple(all) => {
                Ty::Tuple(all.iter().map(|t| self.checked(t)).collect::<Result<_>>()?)
            }
            Type::Param(name) => match self.frame.subst.get(name) {
                Some(bound) => bound.clone(),
                None => return Err(self.unsupported("this use of a generic type")),
            },
            Type::Named(name, args) => {
                let args = args
                    .iter()
                    .map(|a| self.checked(a))
                    .collect::<Result<_>>()?;
                self.named(name, args)?
            }
            Type::Fallible(ok, errors) => Ty::Fallible(Box::new(self.checked(ok)?), errors.clone()),
            Type::Record(fields) => Ty::Record(
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.checked(t)?)))
                    .collect::<Result<_>>()?,
            ),
            Type::ErrorSet(_) => Ty::Enum(String::new(), Vec::new()),
            Type::Ref(_, inner) => reference_to(self.checked(inner)?),
            other => return Err(self.unsupported(&format!("`{other}`"))),
        })
    }

    /// The type of `expr` before it is wrapped in `Some`.
    pub(super) fn type_of(&self, expr: &Expr) -> Result<Ty> {
        self.checked(self.facts.ty(expr))
    }

    /// The type of `expr` as its context takes it.
    pub(super) fn final_type(&self, expr: &Expr) -> Result<Ty> {
        let mut ty = self.type_of(expr)?;
        for _ in 0..self.facts.wraps(expr) {
            ty = Ty::Option(Box::new(ty));
        }
        Ok(ty)
    }

    pub(super) fn generics_of(decl: Decl<'p>) -> &'p [GenericParam] {
        match decl {
            Decl::Struct(d) => &d.generics,
            Decl::Class(d) => &d.generics,
            Decl::Interface(d) => &d.generics,
            Decl::Enum(d) => &d.generics,
        }
    }

    pub(super) fn bindings(generics: &[GenericParam], args: &[Ty]) -> Subst {
        generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().cloned())
            .collect()
    }

    /// The fields of a struct, or of a class and its bases, base first.
    pub(super) fn fields(&self, ty: &Ty) -> Result<Vec<(String, Ty)>> {
        if let Ty::Record(fields) = ty {
            return Ok(fields.clone());
        }
        let (Ty::Struct(name, args) | Ty::Class(name, args)) = ty else {
            return Err(self.unsupported("fields of this type"));
        };
        match self.types[name.as_str()] {
            Decl::Struct(d) => {
                let subst = Self::bindings(&d.generics, args);
                d.fields
                    .iter()
                    .map(|f| Ok((f.name.clone(), self.written(&f.ty, &subst)?)))
                    .collect()
            }
            Decl::Class(d) => {
                let subst = Self::bindings(&d.generics, args);
                let mut fields = match &d.extends {
                    Some(base) => self.fields(&self.written(base, &subst)?)?,
                    None => Vec::new(),
                };
                for f in &d.fields {
                    fields.push((f.name.clone(), self.written(&f.ty, &subst)?));
                }
                Ok(fields)
            }
            Decl::Interface(_) | Decl::Enum(_) => Ok(Vec::new()),
        }
    }

    /// For each word of a value, whether it is a reference.
    pub(super) fn kinds(&self, ty: &Ty) -> Result<Vec<bool>> {
        let mut out = Vec::new();
        self.words(ty, &mut out, 0)?;
        Ok(out)
    }

    pub(super) fn words(&self, ty: &Ty, out: &mut Vec<bool>, depth: usize) -> Result {
        if depth > 32 {
            return Err(self.fail(
                "E0907",
                "a type nests too deeply: does a generic function call itself with a larger type?",
            ));
        }
        match ty {
            Ty::Void => {}
            Ty::Quad | Ty::Int(128, _) => out.extend([false, false]),
            Ty::Bool | Ty::Int(..) | Ty::Float(_) => out.push(false),
            Ty::Ref(_) => out.extend([true, false]),
            Ty::Identity => out.extend([true, true]),
            Ty::Held(inner) => {
                out.push(false);
                self.words(inner, out, depth + 1)?;
            }
            Ty::Maybe(inner) => self.words(inner, out, depth + 1)?,
            Ty::Record(fields) => {
                for (_, t) in fields {
                    self.words(t, out, depth + 1)?;
                }
            }
            // A handle of the runtime is an object too, so the collector sees
            // when nothing holds it.
            Ty::Metadata
            | Ty::File
            | Ty::Binary
            | Ty::Stream
            | Ty::Cursor
            | Ty::Digest
            | Ty::Directory
            | Ty::Archive
            | Ty::Str
            | Ty::Bytes
            | Ty::List(_)
            | Ty::Class(..)
            | Ty::Interface(..)
            | Ty::Enum(..) => out.push(true),
            Ty::Fallible(ok, _) => {
                out.push(true);
                self.words(ok, out, depth + 1)?;
            }
            Ty::Option(inner) => {
                if !self.niche(inner) {
                    out.push(false);
                }
                self.words(inner, out, depth + 1)?;
            }
            Ty::Tuple(all) => {
                for t in all {
                    self.words(t, out, depth + 1)?;
                }
            }
            Ty::Struct(..) => {
                for (_, t) in self.fields(ty)? {
                    self.words(&t, out, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    /// Whether `None` of an optional of `inner` is the reference 0.
    #[allow(clippy::unused_self)]
    pub(super) fn niche(&self, inner: &Ty) -> bool {
        matches!(
            inner,
            Ty::Str | Ty::Bytes | Ty::List(_) | Ty::Class(..) | Ty::Interface(..) | Ty::Enum(..)
        )
    }

    pub(super) fn shape(&self, ty: &Ty, depth: usize) -> Result<Shape> {
        if depth > 32 {
            return Err(self.unsupported("a type this deep"));
        }
        Ok(match ty {
            Ty::Void => Shape::Tuple(Vec::new()),
            // An object and a position, shown as what is there.
            Ty::Ref(inner) => Shape::Behind(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Bool => Shape::Bool,
            Ty::Identity => Shape::Identity,
            Ty::Maybe(inner) => Shape::Maybe(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Held(inner) => Shape::Held(Box::new(self.shape(inner, depth + 1)?)),
            Ty::Int(..) => Shape::Int(int_of(ty)),
            Ty::Quad => Shape::Quad,
            Ty::Float(_) => Shape::Float,
            Ty::Str => Shape::Str,
            Ty::Bytes => Shape::Bytes,
            Ty::List(item) => Shape::List(Box::new(self.shape(item, depth + 1)?)),
            Ty::Option(inner) => {
                Shape::Option(Box::new(self.shape(inner, depth + 1)?), self.niche(inner))
            }
            Ty::Tuple(all) => Shape::Tuple(
                all.iter()
                    .map(|t| self.shape(t, depth + 1))
                    .collect::<Result<_>>()?,
            ),
            Ty::Struct(name, _) => Shape::Struct(
                short(name).to_owned(),
                self.fields(ty)?
                    .into_iter()
                    .map(|(n, t)| Ok((n, self.shape(&t, depth + 1)?)))
                    .collect::<Result<_>>()?,
            ),
            Ty::Class(..) | Ty::Interface(..) | Ty::Enum(..) | Ty::Metadata => Shape::Object,
            Ty::Fallible(..) => return Err(self.unsupported("showing a result")),
            Ty::File => Shape::File,
            Ty::Directory => Shape::Directory,
            Ty::Binary => Shape::Handle("Binary".to_owned()),
            Ty::Stream => Shape::Handle("Stream".to_owned()),
            Ty::Cursor => Shape::Handle("Cursor".to_owned()),
            Ty::Digest => Shape::Handle("Digest".to_owned()),
            Ty::Archive => Shape::Handle("Archive".to_owned()),
            Ty::Record(fields) => Shape::Struct(
                String::new(),
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.shape(t, depth + 1)?)))
                    .collect::<Result<_>>()?,
            ),
        })
    }

    pub(super) fn shape_id(&mut self, shape: Shape) -> u32 {
        let found = self.out.shapes.iter().position(|s| *s == shape);
        let id = found.unwrap_or_else(|| {
            self.out.shapes.push(shape);
            self.out.shapes.len() - 1
        });
        id as u32
    }

    pub(super) fn class_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.classes.get(ty) {
            return Ok(*id);
        }
        let Ty::Class(name, _) = ty else {
            return Err(self.unsupported("an instance of this type"));
        };
        let id = self.out.layouts.len() as u32;
        self.classes.insert(ty.clone(), id);
        let mut refs = Vec::new();
        let mut shown = Vec::new();
        for (field, t) in self.fields(ty)? {
            refs.extend(self.kinds(&t)?);
            shown.push((field, self.shape(&t, 0)?));
        }
        let shape = self.shape_id(Shape::Struct(short(name).to_owned(), shown));
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        Ok(id)
    }

    /// The object that stands for a `struct` used as an interface.
    pub(super) fn behind_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.classes.get(ty) {
            return Ok(*id);
        }
        let shown = Box::new(self.shape(ty, 0)?);
        let shape = self.shape_id(Shape::Behind(shown));
        let id = self.out.layouts.len() as u32;
        self.classes.insert(ty.clone(), id);
        self.out.layouts.push(Layout::Fixed {
            refs: vec![true, false],
            shape,
        });
        self.out.methods.push(Vec::new());
        Ok(id)
    }

    /// A function that a table holds in place of `method`: it takes a `struct`
    /// or `enum` from where it is, writing a `struct` back if `&mut self`, and
    /// with `pad` answers that there was no error.
    pub(super) fn bridge(
        &mut self,
        ty: &Ty,
        decl: &FnDecl,
        subst: &Subst,
        method: u32,
        pad: bool,
    ) -> Result<u32> {
        let mut with_self = subst.clone();
        with_self.insert("Self".to_owned(), ty.clone());
        let as_lent = self.is_lent(decl);
        let behind = matches!(ty, Ty::Struct(..) | Ty::Enum(..));
        let own = self.kinds(ty)?;
        let mut refs = if behind { vec![true] } else { own.clone() };
        for param in &decl.params {
            let taken = self.written(&param.ty, &with_self)?;
            refs.extend(self.kinds(&taken)?);
        }
        let params = refs.len() as u32;
        let ret = self.returned(decl, &with_self)?;
        let changed =
            !as_lent && matches!(ty, Ty::Struct(..)) && decl.receiver == Some(Receiver::RefMut);
        let mut fresh = |kinds: &[bool]| -> Vec<Reg> {
            let from = refs.len() as u32;
            refs.extend(kinds);
            (from..refs.len() as u32).collect()
        };
        let (lent, value) = if behind {
            (fresh(&[true, false]), fresh(&own))
        } else {
            (Vec::new(), Vec::new())
        };
        let error = fresh(if pad { &[true] } else { &[] });
        let out = fresh(&self.kinds(&ret)?);
        let back = fresh(if changed { &own } else { &[] });
        let site = self.out.sites.len() as u32;
        self.out.sites.push(Site {
            module: String::new(),
            span: None,
            function: String::new(),
        });
        let mut code = Vec::new();
        if behind {
            code.extend([Inst::Load(lent[0], 0, 0), Inst::Load(lent[1], 0, 1)]);
            for (word, r) in value.iter().enumerate() {
                code.push(Inst::RefGet(*r, lent[0], lent[1], word as u32));
            }
        }
        let mut args = if as_lent { lent.clone() } else { value };
        args.extend(u32::from(behind)..params);
        code.extend(error.iter().map(|r| Inst::Const(*r, 0)));
        let mut dsts = out.clone();
        dsts.extend(&back);
        code.push(Inst::Call {
            dsts,
            function: method,
            args,
            site,
        });
        for (word, r) in back.iter().enumerate() {
            code.push(Inst::RefSet(lent[0], lent[1], word as u32, *r));
        }
        let out = [error, out].concat();
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: decl.name.clone(),
            params,
            returns: out.len() as u32,
            refs,
            blocks: vec![Block {
                code,
                end: Term::Return(out),
                pad: None,
            }],
        });
        Ok(id)
    }

    /// The number of a variant and the types it carries.
    pub(super) fn variant(&self, ty: &Ty, name: &str) -> Result<(u64, Vec<Ty>)> {
        let Ty::Enum(of, args) = ty else {
            return Err(self.unsupported("this variant"));
        };
        let Some(&Decl::Enum(d)) = self.types.get(of) else {
            return Err(self.unsupported("this variant"));
        };
        let Some(at) = d.variants.iter().position(|v| v.0 == name) else {
            return Err(self.unsupported("this variant"));
        };
        let subst = Self::bindings(&d.generics, args);
        let payload = d.variants[at]
            .1
            .iter()
            .map(|t| self.written(t, &subst))
            .collect::<Result<_>>()?;
        // Unique over all `enum`s, so that a variant is told from any error.
        let owner = self.types.keys().position(|k| k == of).unwrap_or(0);
        Ok(((owner as u64) << 32 | at as u64, payload))
    }

    /// The layout of the objects holding variant `name`.
    pub(super) fn variant_layout(&mut self, ty: &Ty, name: &str) -> Result<u32> {
        let key = (ty.clone(), name.to_owned());
        if let Some(id) = self.variants.get(&key) {
            return Ok(*id);
        }
        let Ty::Enum(of, _) = ty else {
            return Err(self.unsupported("this variant"));
        };
        let title = format!("{}::{name}", short(of));
        let (_, payload) = self.variant(ty, name)?;
        let mut refs = vec![false];
        let mut shown = Vec::new();
        for t in &payload {
            refs.extend(self.kinds(t)?);
            shown.push(self.shape(t, 0)?);
        }
        let shape = self.shape_id(Shape::Variant(title, shown));
        let id = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        self.variants.insert(key, id);
        Ok(id)
    }

    pub(super) fn list_layout(&mut self, item: &Ty) -> Result<u32> {
        if *item == BYTE {
            return Ok(1);
        }
        if let Some(id) = self.lists.get(item) {
            return Ok(*id);
        }
        let refs = self.kinds(item)?;
        if refs.is_empty() {
            return Err(self.unsupported("lists of `void`"));
        }
        let stride = refs.len() as u32;
        let data = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Data { refs });
        self.out.layouts.push(Layout::List { data, stride });
        self.out.methods.extend([Vec::new(), Vec::new()]);
        self.lists.insert(item.clone(), data + 1);
        Ok(data + 1)
    }

    /// An object holding `val`. The result is the object, typed as the value.
    pub(super) fn boxed(&mut self, val: Val) -> Result<Val> {
        let layout = self.box_layout(&val.ty)?;
        let object = self.reg(true);
        self.emit(Inst::New(object, layout));
        for (n, r) in val.regs.iter().enumerate() {
            self.emit(Inst::Store(object, n as u32, *r));
        }
        Ok(Val {
            ty: val.ty,
            regs: vec![object],
        })
    }

    pub(super) fn box_layout(&mut self, ty: &Ty) -> Result<u32> {
        if let Some(id) = self.boxes.get(ty) {
            return Ok(*id);
        }
        let refs = self.kinds(ty)?;
        let shape = self.shape_id(Shape::Object);
        let id = self.out.layouts.len() as u32;
        self.out.layouts.push(Layout::Fixed { refs, shape });
        self.out.methods.push(Vec::new());
        self.boxes.insert(ty.clone(), id);
        Ok(id)
    }

    /// What `val` refers to, if it is a reference to a value.
    pub(super) fn follow(&mut self, val: Val) -> Result<Val> {
        let Ty::Ref(inner) = &val.ty else {
            return Ok(val);
        };
        let out = self.regs(inner)?;
        for (n, r) in out.regs.clone().into_iter().enumerate() {
            self.emit(Inst::RefGet(r, val.regs[0], val.regs[1], n as u32));
        }
        Ok(out)
    }
}
