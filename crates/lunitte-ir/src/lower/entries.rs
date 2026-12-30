//! What the runtime is told: codecs, forms, grants and errors.

use super::{
    Block, Codec, Decl, Expr, ExprKind, FnDecl, Form, Function, Inst, Lower, Native, Raisable, Reg,
    Result, Shape, Site, Subst, Term, Ty, TypeExpr, answer_kind, error_names, path_of,
};

impl Lower<'_> {
    /// A function for each codec: it takes what is wanted, decodes it and
    /// hands the answer back.
    pub(super) fn codec_entries(&mut self) -> Result {
        for (number, codec) in self.codecs.clone().into_iter().enumerate() {
            let site = self.out.sites.len() as u32;
            self.out.sites.push(Site {
                module: String::new(),
                span: None,
                function: String::new(),
            });
            let answer = self.kinds(&codec.ret)?;
            // What is wanted, the cursor over it, and the codec.
            let mut refs = vec![false, true, true];
            let first = refs.len() as u32;
            // The error of a codec that cannot fail is a word nobody writes.
            let fails = matches!(codec.ret, Ty::Fallible(..));
            if !fails {
                refs.push(false);
            }
            let returned = refs.len() as u32;
            refs.extend(&answer);
            let supplied: Vec<Reg> = (first..refs.len() as u32).collect();
            let dsts: Vec<Reg> = (returned..refs.len() as u32).collect();
            let code = vec![
                Inst::Native {
                    dsts: vec![0, 1],
                    op: Native::CodecWanted,
                    args: Vec::new(),
                    site,
                },
                Inst::New(2, codec.layout),
                Inst::Call {
                    dsts: dsts.clone(),
                    function: codec.decode,
                    args: vec![2, 1],
                    site,
                },
                Inst::Native {
                    dsts: Vec::new(),
                    op: Native::CodecSupply(codec.kind),
                    args: supplied,
                    site,
                },
            ];
            let id = self.out.functions.len() as u32;
            self.out.functions.push(Function {
                name: self.out.codecs[number].clone(),
                params: 0,
                returns: 0,
                refs,
                blocks: vec![Block {
                    code,
                    end: Term::Return(Vec::new()),
                    pad: None,
                }],
            });
            self.out.codec_entries.push(id);
        }
        Ok(())
    }

    /// A `main` that stops with the error the written one returns.
    pub(super) fn guard(&mut self, main: &FnDecl, function: u32) -> Result<u32> {
        let mut ret = self.written(&main.ret, &Subst::new())?;
        if !main.errors.is_empty() {
            ret = Ty::Fallible(Box::new(ret), error_names(&main.errors));
        }
        let mut refs = self.kinds(&ret)?;
        let dsts: Vec<Reg> = (0..refs.len() as u32).collect();
        let shape = self.shape_id(Shape::Object);
        let site = self.out.sites.len() as u32;
        self.out.sites.push(Site {
            module: String::new(),
            span: None,
            function: String::new(),
        });
        let mut code = Vec::new();
        let mut args = Vec::new();
        match main.params.as_slice() {
            [] => {}
            [p] if matches!(&p.ty, TypeExpr::Slice(t) if matches!(path_of(t).as_deref(), Some("Path" | "str"))) =>
            {
                let layout = self.list_layout(&Ty::Str)?;
                args.push(refs.len() as u32);
                refs.push(true);
                code.push(Inst::Native {
                    dsts: args.clone(),
                    op: Native::Arguments(layout),
                    args: Vec::new(),
                    site,
                });
            }
            _ => {
                return Err(self.fail(
                    "E0910",
                    "`main` and tests take nothing, `args: []Path` or `args: []str`",
                ));
            }
        }
        code.push(Inst::Call {
            dsts,
            function,
            args,
            site,
        });
        // Where an error of `main` is looked at.
        let end = if main.errors.is_empty() {
            Term::Jump(2)
        } else {
            Term::Branch(0, 1, 2)
        };
        let block = |code, end| Block {
            code,
            end,
            pad: None,
        };
        let id = self.out.functions.len() as u32;
        self.out.functions.push(Function {
            name: "main".to_owned(),
            params: 0,
            returns: 0,
            refs,
            blocks: vec![
                block(code, end),
                block(vec![Inst::Fail(shape, 0)], Term::Unwind),
                block(Vec::new(), Term::Return(Vec::new())),
            ],
        });
        Ok(id)
    }

    /// What `main` declares it may touch.
    pub(super) fn grants(&mut self, main: &FnDecl) -> Result {
        for cap in &main.caps {
            let ExprKind::Call { callee, args, .. } = &cap.kind else {
                continue;
            };
            let write =
                matches!(&callee.kind, ExprKind::Path(p) if p.last().is_some_and(|m| m == "write"));
            let which = match args.first() {
                Some(Expr {
                    kind: ExprKind::Ident(_),
                    ..
                }) => None,
                Some(Expr {
                    kind: ExprKind::Index { index, .. },
                    ..
                }) if matches!(index.kind, ExprKind::Int(_)) => {
                    let ExprKind::Int(at) = index.kind else {
                        continue;
                    };
                    Some(at as u32)
                }
                _ => {
                    return Err(self.fail(
                        "E0906",
                        "capabilities of `main` and tests name `args` or `args[n]`",
                    ));
                }
            };
            self.out.grants.push((write, which));
        }
        Ok(())
    }

    /// How the runtime holds a value of `ty` that it decoded.
    pub(super) fn form(&mut self, ty: &Ty) -> Result<Form> {
        Ok(match ty {
            Ty::Quad | Ty::Int(128, _) => Form::Wide,
            Ty::Bool | Ty::Int(..) | Ty::Float(_) => Form::Word,
            // A `Binary` is a handle of its file.
            Ty::Binary => Form::Handle,
            Ty::Str => Form::Str,
            Ty::Bytes => Form::Bytes,
            Ty::List(item) => {
                let layout = self.list_layout(item)?;
                Form::List(layout, Box::new(self.form(item)?))
            }
            Ty::Record(fields) => Form::Record(
                fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), self.form(t)?)))
                    .collect::<Result<_>>()?,
            ),
            Ty::Held(inner) => Form::Held(Box::new(self.form(inner)?)),
            _ => return Err(self.unsupported("reading a value of this type")),
        })
    }

    pub(super) fn codecs(&mut self, names: &[&str]) -> Result {
        for name in names {
            let owner = self.named(name, Vec::new())?;
            let Some(found) = self.method(&owner, "decode")? else {
                return Err(self.unsupported("this codec"));
            };
            if !matches!(owner, Ty::Class(..)) || !self.fields(&owner)?.is_empty() {
                return Err(self.unsupported("a codec that is not a class without fields"));
            }
            let mut subst = found.subst.clone();
            subst.insert("Self".to_owned(), owner.clone());
            let ret = self.returned(found.decl, &subst)?;
            let value = match &ret {
                Ty::Fallible(value, _) => value,
                infallible => infallible,
            };
            let Some(kind) = answer_kind(value) else {
                return Err(self.unsupported("what this codec returns"));
            };
            let layout = self.class_layout(&owner)?;
            let decode = self.instance(found.decl, found.module, found.subst, Some(owner))?;
            self.out.codecs.push((*name).to_owned());
            self.codecs.push(Codec {
                layout,
                decode,
                ret,
                kind,
            });
        }
        Ok(())
    }

    pub(super) fn form_id(&mut self, ty: &Ty) -> Result<u32> {
        let form = self.form(ty)?;
        let found = self.out.forms.iter().position(|f| *f == form);
        Ok(found.unwrap_or_else(|| {
            self.out.forms.push(form);
            self.out.forms.len() - 1
        }) as u32)
    }

    pub(super) fn format_id(&self, name: &str) -> Result<u32> {
        let found = self.out.formats.iter().position(|f| f.name == name);
        match found {
            Some(at) => Ok(at as u32),
            None => Err(self.unsupported("this format")),
        }
    }

    /// The layouts of the errors the runtime raises.
    pub(super) fn raisable(&mut self) -> Result {
        for owner in [
            "IoError",
            "BoundsError",
            "ParseError",
            "IntegrityError",
            "FormatError",
        ] {
            let Some(&Decl::Enum(d)) = self.types.get(owner) else {
                continue;
            };
            let ty = Ty::Enum(owner.to_owned(), Vec::new());
            for (name, _) in &d.variants {
                let layout = self.variant_layout(&ty, name)?;
                let (tag, _) = self.variant(&ty, name)?;
                self.out.errors.push(Raisable {
                    name: format!("{owner}::{name}"),
                    layout,
                    tag,
                });
            }
        }
        Ok(())
    }
}
