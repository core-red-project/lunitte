//! Instances of generics, methods and virtual tables.

use super::{
    BTreeSet, BYTE, Block, Decl, Expr, FnDecl, Found, Frame, Function, HashMap, Lower,
    MAX_INSTANCES, Pending, Result, Subst, Term, Ty, Type, TypeExpr, behind, path_of,
};

impl<'p> Lower<'p> {
    // Functions and methods.

    pub(super) fn instance(
        &mut self,
        decl: &'p FnDecl,
        module: String,
        subst: Subst,
        this: Option<Ty>,
    ) -> Result<u32> {
        let key = (std::ptr::from_ref(decl).addr(), subst, this);
        if let Some(id) = self.instances.get(&key) {
            return Ok(*id);
        }
        if self.instances.len() >= MAX_INSTANCES {
            return Err(self.fail("E0904", "generic code is instantiated without end"));
        }
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function::default());
        self.pending.push(Pending {
            id,
            decl,
            module,
            subst: key.1.clone(),
            this: key.2.clone(),
        });
        self.instances.insert(key, id);
        Ok(id)
    }

    /// The classes of `ty`, itself first.
    pub(super) fn chain(&self, ty: &Ty) -> Result<Vec<Ty>> {
        let mut out = vec![ty.clone()];
        while let Some(Ty::Class(name, args)) = out.last() {
            let Decl::Class(d) = self.types[name.as_str()] else {
                break;
            };
            let Some(base) = &d.extends else { break };
            let base = self.written(base, &Self::bindings(&d.generics, args))?;
            out.push(base);
        }
        Ok(out)
    }

    /// The method `name` of `ty`: its own, inherited, or an interface default.
    pub(super) fn method(&self, ty: &Ty, name: &str) -> Result<Option<Found<'p>>> {
        let chain = self.chain(ty)?;
        // Interfaces to search afterwards, with the arguments they are given.
        let mut interfaces: Vec<Ty> = Vec::new();
        for owner in &chain {
            let (Ty::Struct(o, args)
            | Ty::Class(o, args)
            | Ty::Interface(o, args)
            | Ty::Enum(o, args)) = owner
            else {
                return Ok(None);
            };
            let decl = self.types[o.as_str()];
            let own = Self::bindings(Self::generics_of(decl), args);
            let module = self.modules.get(o).cloned().unwrap_or_default();
            let found = |decl: &'p FnDecl, module: String, subst: Subst| {
                Ok(Some(Found {
                    decl,
                    module,
                    subst,
                }))
            };
            match decl {
                Decl::Class(d) => {
                    for t in &d.implements {
                        interfaces.push(self.written(t, &own)?);
                    }
                    if let Some(m) = d
                        .methods
                        .iter()
                        .find(|m| m.name == name && m.body.is_some())
                    {
                        return found(m, module, own);
                    }
                }
                Decl::Interface(d) => {
                    interfaces.push(owner.clone());
                    for t in &d.extends {
                        interfaces.push(self.written(t, &own)?);
                    }
                }
                Decl::Struct(_) | Decl::Enum(_) => {}
            }
            for (block, module) in self.impls.get(o).into_iter().flatten() {
                let generics: BTreeSet<&str> =
                    block.generics.iter().map(|g| g.name.as_str()).collect();
                let mut subst = Subst::new();
                Self::unify(&block.target, owner, &generics, &mut subst);
                if let Some(i) = &block.interface {
                    interfaces.push(self.written(i, &subst)?);
                }
                if let Some(m) = block.methods.iter().find(|m| m.name == name) {
                    return found(m, module.clone(), subst);
                }
            }
        }
        let mut at = 0;
        while at < interfaces.len() {
            let Ty::Interface(i, args) = interfaces[at].clone() else {
                return Ok(None);
            };
            let Decl::Interface(d) = self.types[i.as_str()] else {
                return Ok(None);
            };
            let subst = Self::bindings(&d.generics, &args);
            if let Some(m) = d
                .methods
                .iter()
                .find(|m| m.name == name && m.body.is_some())
            {
                let module = self.modules.get(&i).cloned().unwrap_or_default();
                return Ok(Some(Found {
                    decl: m,
                    module,
                    subst,
                }));
            }
            for parent in &d.extends {
                let parent = self.written(parent, &subst)?;
                if !interfaces.contains(&parent) {
                    interfaces.push(parent);
                }
            }
            at += 1;
        }
        Ok(None)
    }

    /// Whether `ty` can be where `name` is expected.
    pub(super) fn is_a(&self, ty: &Ty, name: &str) -> Result<bool> {
        Ok(self.named_parent(ty, name)?.is_some())
    }

    /// `name` as `ty` is, extends or implements it, with its type arguments.
    pub(super) fn named_parent(&self, ty: &Ty, name: &str) -> Result<Option<Ty>> {
        let mut all = self.chain(ty)?;
        let mut at = 0;
        while at < all.len() {
            let (Ty::Class(o, args)
            | Ty::Interface(o, args)
            | Ty::Struct(o, args)
            | Ty::Enum(o, args)) = all[at].clone()
            else {
                break;
            };
            if o == name {
                return Ok(Some(all[at].clone()));
            }
            let decl = self.types[o.as_str()];
            let own = Self::bindings(Self::generics_of(decl), &args);
            let mut parents = Vec::new();
            match decl {
                Decl::Class(d) => parents.extend(&d.implements),
                Decl::Interface(d) => parents.extend(&d.extends),
                Decl::Struct(_) | Decl::Enum(_) => {}
            }
            parents.extend(
                self.impls
                    .get(&o)
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b.0.interface.as_ref()),
            );
            for p in parents {
                let p = self.written(p, &own)?;
                if !all.contains(&p) {
                    all.push(p);
                }
            }
            at += 1;
        }
        Ok(None)
    }

    /// Binds the generics of `pattern`, a `Show<T>`, from the one `found`
    /// implements or extends.
    pub(super) fn unify_parent(
        &self,
        pattern: &TypeExpr,
        found: &Ty,
        generics: &BTreeSet<&str>,
        subst: &mut Subst,
    ) -> Result {
        let pattern = match pattern {
            TypeExpr::Ref { inner, .. } => inner,
            other => other,
        };
        if let TypeExpr::Generic { .. } = pattern
            && let Some(name) = path_of(pattern)
            && let Some(parent) = self.named_parent(behind(found), &name)?
        {
            Self::unify(pattern, &parent, generics, subst);
        }
        Ok(())
    }

    /// Whether a subclass of `class` declares `method`.
    pub(super) fn overridden(&self, class: &str, method: &str) -> bool {
        self.types.values().any(|d| {
            let Decl::Class(d) = d else { return false };
            if !d.methods.iter().any(|m| m.name == method) {
                return false;
            }
            let mut base = d.extends.as_ref().and_then(path_of);
            while let Some(b) = base {
                if b == class {
                    return true;
                }
                base = match self.types.get(&b) {
                    Some(Decl::Class(d)) => d.extends.as_ref().and_then(path_of),
                    _ => None,
                };
            }
            false
        })
    }

    /// Compiles what the method tables of the classes in use still miss.
    pub(super) fn fill_tables(&mut self) -> Result<bool> {
        let classes: Vec<(Ty, u32)> = self.classes.iter().map(|c| (c.0.clone(), *c.1)).collect();
        let mut added = false;
        for (of, method) in self.virtuals.clone() {
            let (name, fallible, types) = self.methods[method].clone();
            for (class, layout) in &classes {
                let row = *layout as usize;
                if self.out.methods[row]
                    .get(method)
                    .is_some_and(|f| *f != u32::MAX)
                    || !self.is_a(class, &of)?
                {
                    continue;
                }
                if let Some((inner, all)) = self.reflections.get(&method).cloned() {
                    let id = self.annotated(class, &inner, all)?;
                    let row = &mut self.out.methods[row];
                    if row.len() <= method {
                        row.resize(method + 1, u32::MAX);
                    }
                    row[method] = id;
                    added = true;
                    continue;
                }
                let Some(found) = self.method(class, &name)? else {
                    continue;
                };
                let fails = !found.decl.errors.is_empty();
                if found.decl.generics.len() != types.len() || (fails && !fallible) {
                    return Err(self.unsupported("this override"));
                }
                let mut subst = found.subst.clone();
                for (g, t) in found.decl.generics.iter().zip(&types) {
                    subst.insert(g.name.clone(), t.clone());
                }
                let mut id =
                    self.instance(found.decl, found.module, subst.clone(), Some(class.clone()))?;
                let pad = fallible && !fails;
                if pad || matches!(class, Ty::Struct(..) | Ty::Enum(..)) {
                    id = self.bridge(class, found.decl, &subst, id, pad)?;
                }
                let row = &mut self.out.methods[row];
                if row.len() <= method {
                    row.resize(method + 1, u32::MAX);
                }
                row[method] = id;
                added = true;
            }
        }
        Ok(added)
    }

    /// The method of `class` that `ann::of` calls: it takes the object and
    /// returns the annotation of its class.
    pub(super) fn annotated(
        &mut self,
        class: &Ty,
        inner: &Ty,
        all: &'p [(String, Vec<(Expr, Type)>)],
    ) -> Result<u32> {
        let (Ty::Class(name, _) | Ty::Struct(name, _) | Ty::Enum(name, _)) = class else {
            return Err(self.unsupported("this reflection"));
        };
        self.frame = Frame {
            refs: vec![true],
            blocks: vec![(Vec::new(), None, None)],
            scopes: vec![HashMap::new()],
            ..Frame::default()
        };
        let out = self.annotation_on(name, inner, all)?;
        let frame = std::mem::take(&mut self.frame);
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: "annotation".to_owned(),
            params: 1,
            returns: out.regs.len() as u32,
            refs: frame.refs,
            blocks: frame
                .blocks
                .into_iter()
                .map(|(code, _, pad)| Block {
                    code,
                    end: Term::Return(out.regs.clone()),
                    pad,
                })
                .collect(),
        });
        Ok(id)
    }

    /// Binds the generic names of `pattern` from the type `found` there.
    pub(super) fn unify(
        pattern: &TypeExpr,
        found: &Ty,
        generics: &BTreeSet<&str>,
        subst: &mut Subst,
    ) {
        match (pattern, found) {
            (TypeExpr::Path(p), _) if p.len() == 1 && generics.contains(p[0].as_str()) => {
                subst.entry(p[0].clone()).or_insert_with(|| found.clone());
            }
            (TypeExpr::Optional(p), Ty::Option(f)) => Self::unify(p, f, generics, subst),
            (TypeExpr::Optional(p), f) => Self::unify(p, f, generics, subst),
            (TypeExpr::Slice(p) | TypeExpr::Array { elem: p, .. }, Ty::List(f)) => {
                Self::unify(p, f, generics, subst);
            }
            (TypeExpr::Slice(p) | TypeExpr::Array { elem: p, .. }, Ty::Bytes) => {
                Self::unify(p, &BYTE, generics, subst);
            }
            (TypeExpr::Ref { inner, .. }, f) => Self::unify(inner, behind(f), generics, subst),
            (TypeExpr::Tuple(items), Ty::Tuple(f)) => {
                for (p, f) in items.iter().zip(f) {
                    Self::unify(p, f, generics, subst);
                }
            }
            (
                TypeExpr::Generic { args, .. },
                Ty::Struct(_, f) | Ty::Class(_, f) | Ty::Interface(_, f) | Ty::Enum(_, f),
            ) => {
                for (p, f) in args.iter().zip(f) {
                    Self::unify(p, f, generics, subst);
                }
            }
            _ => {}
        }
    }
}
