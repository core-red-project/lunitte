//! Statements, loops, `defer` and the ways out of a function.

use super::{
    BYTE, BinOp, CmpOp, Deferred, Expr, ExprKind, HashMap, Inst, IntTy, Local, Lower, Native, Reg,
    Result, Stmt, Term, Ty, Type, Val, WideOp, ast, handle, int_of,
};

impl<'p> Lower<'p> {
    pub(super) fn stmts(&mut self, block: &'p ast::Block) -> Result {
        self.frame.scopes.push(HashMap::new());
        for (n, stmt) in block.stmts.iter().enumerate() {
            self.site(block.spans.get(n).copied());
            self.stmt(stmt)?;
        }
        self.leave_scope()
    }

    /// Runs the `defer`s of the innermost scope and drops it.
    pub(super) fn leave_scope(&mut self) -> Result {
        let outside = self.frame.scopes.len() - 1;
        self.run_defers(outside)?;
        while self
            .frame
            .defers
            .last()
            .is_some_and(|d| d.scopes.len() > outside)
        {
            if let Some(d) = self.frame.defers.pop() {
                self.frame.pad = d.before;
                let next = self.block_new();
                self.jump_to(next);
            }
        }
        self.frame.scopes.pop();
        Ok(())
    }

    /// Runs, last first, the `defer`s of the scopes deeper than `depth`, which
    /// stay pending for the other ways out of them.
    pub(super) fn run_defers(&mut self, depth: usize) -> Result {
        let pad = self.frame.pad;
        let mut at = self.frame.defers.len();
        while at > 0 && self.frame.defers[at - 1].scopes.len() > depth {
            at -= 1;
            let d = self.frame.defers[at].clone();
            self.frame.pad = d.before;
            let next = self.block_new();
            self.jump_to(next);
            // A `try` that fails in it leaves through those still pending.
            let done = self.frame.defers.split_off(at);
            let outer = self.frame.below.replace(at);
            self.deferred(&d)?;
            self.frame.below = outer;
            self.frame.defers.extend(done);
        }
        if self.frame.pad != pad {
            self.frame.pad = pad;
            let next = self.block_new();
            self.jump_to(next);
        }
        Ok(())
    }

    pub(super) fn deferred(&mut self, d: &Deferred<'p>) -> Result {
        let scopes = std::mem::replace(&mut self.frame.scopes, d.scopes.clone());
        self.expr(d.expr)?;
        self.frame.scopes = scopes;
        Ok(())
    }

    /// The way out with the error in `failing` that runs the pending `defer`s.
    /// It is made once, so `try`s in `defer`s do not repeat each other.
    pub(super) fn exit(&mut self) -> Result<(u32, Reg)> {
        if self.frame.failing.is_none() {
            self.frame.failing = Some(self.reg(true));
        }
        let failing = self.frame.failing.unwrap_or_default();
        let top = self.frame.defers.last().map(|d| d.pad);
        if let Some(&block) = self.frame.exits.get(&top) {
            return Ok((block, failing));
        }
        let (at, pad) = (self.frame.at, self.frame.pad);
        let below = self.frame.below.take();
        // Built from the first `defer` up, so that each finds the way out below
        // it already made, however many there are.
        let pending = std::mem::take(&mut self.frame.defers);
        let made = self.frame.exits.get(&None).copied();
        let mut next = if let Some(block) = made {
            block
        } else {
            let block = self.block_new();
            self.frame.exits.insert(None, block);
            self.goto(block);
            let ret = self.frame.ret.clone().unwrap_or(Ty::Void);
            let mut values = vec![failing];
            for _ in self.kinds(&ret)? {
                values.push(self.constant(0));
            }
            values.extend(self.frame.changed.clone());
            self.end(Term::Return(values));
            block
        };
        for d in pending {
            if let Some(&block) = self.frame.exits.get(&Some(d.pad)) {
                next = block;
            } else {
                self.frame.pad = d.before;
                let block = self.block_new();
                self.goto(block);
                self.frame.below = Some(self.frame.defers.len());
                self.deferred(&d)?;
                self.frame.below = None;
                self.end(Term::Jump(next));
                self.frame.exits.insert(Some(d.pad), block);
                next = block;
            }
            self.frame.defers.push(d);
        }
        self.frame.below = below;
        (self.frame.at, self.frame.pad) = (at, pad);
        Ok((next, failing))
    }

    /// Makes the block a trap goes to while `expr` is pending.
    pub(super) fn defer(&mut self, expr: &'p Expr) -> Result {
        let here = self.frame.at;
        let pad = self.block_new();
        let d = Deferred {
            expr,
            scopes: self.frame.scopes.clone(),
            before: self.frame.pad,
            pad,
        };
        self.goto(pad);
        let next = d.before.map_or(Term::Unwind, Term::Jump);
        let outside = self.frame.abandon.replace(next.clone());
        self.deferred(&d)?;
        self.frame.abandon = outside;
        self.end(next);
        self.frame.at = here;
        self.frame.defers.push(d);
        self.frame.pad = Some(pad);
        let next = self.block_new();
        self.jump_to(next);
        self.out.unwinds = true;
        Ok(())
    }

    /// Returns `values` of the function, after its `defer`s.
    pub(super) fn ret_values(&mut self, mut values: Vec<Reg>) -> Result {
        if self.frame.fallible {
            let none = self.constant(0);
            values.insert(0, none);
        }
        self.leave_function(values)
    }

    /// Returns the error in `error` and no value.
    pub(super) fn raise(&mut self, error: Reg) -> Result {
        // From a `defer`, and not from inside `defer`s of its own.
        if self.frame.below == Some(self.frame.defers.len()) {
            let (block, failing) = self.exit()?;
            self.emit(Inst::Move(failing, error));
            self.end(Term::Jump(block));
            return Ok(());
        }
        let ret = self.frame.ret.clone().unwrap_or(Ty::Void);
        let mut values = vec![error];
        for _ in self.kinds(&ret)? {
            values.push(self.constant(0));
        }
        self.leave_function(values)
    }

    pub(super) fn leave_function(&mut self, mut values: Vec<Reg>) -> Result {
        self.run_defers(0)?;
        values.extend(self.frame.changed.clone());
        self.end(Term::Return(values));
        Ok(())
    }

    pub(super) fn bind(&mut self, name: &str, mut val: Val, mutable: bool) -> Result {
        let boxed = self.frame.boxed.contains(name) && !handle(&val.ty);
        if boxed {
            val = self.boxed(val)?;
        }
        if let Some(scope) = self.frame.scopes.last_mut() {
            scope.insert(
                name.to_owned(),
                Local {
                    val,
                    mutable,
                    boxed,
                },
            );
        }
        Ok(())
    }

    pub(super) fn stmt(&mut self, stmt: &'p Stmt) -> Result {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let mut val = self.owned(value)?;
                if let Some(ty) = ty {
                    val.ty = self.written(ty, &self.frame.subst)?;
                }
                // A name keeps registers of its own.
                let own = self.regs(&val.ty)?;
                self.copy_into(&own.regs, &val.regs);
                self.bind(name, own, *mutable)?;
            }
            Stmt::Expr(e) => {
                self.expr(e)?;
            }
            Stmt::Emit(e) => {
                let val = self.value_of(e)?;
                let shape = self.shape(&val.ty, 0)?;
                let shape = self.shape_id(shape);
                self.emit(Inst::Emit(shape, val.regs));
            }
            Stmt::Return(value) => {
                self.ret(value.as_ref())?;
                let dead = self.block_new();
                self.goto(dead);
            }
            Stmt::Assign { target, value } => self.assign(target, value)?,
            Stmt::Block(b) => self.stmts(b)?,
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = self.expr(cond)?.regs[0];
                let (yes, no, after) = (self.block_new(), self.block_new(), self.block_new());
                self.end(Term::Branch(c, yes, no));
                self.goto(yes);
                self.stmts(then_branch)?;
                self.end(Term::Jump(after));
                self.goto(no);
                if let Some(other) = else_branch {
                    self.stmts(other)?;
                }
                self.jump_to(after);
            }
            Stmt::While { cond, body } => {
                let (test, inside, after) = (self.block_new(), self.block_new(), self.block_new());
                self.jump_to(test);
                let c = self.expr(cond)?.regs[0];
                self.end(Term::Branch(c, inside, after));
                self.goto(inside);
                let depth = self.frame.scopes.len();
                self.frame.loops.push((test, after, depth));
                self.stmts(body)?;
                self.frame.loops.pop();
                self.end(Term::Jump(test));
                self.goto(after);
            }
            Stmt::Break | Stmt::Continue => {
                let Some(&(next, out, depth)) = self.frame.loops.last() else {
                    return Err(self.fail("E0909", "`break` outside a loop"));
                };
                let to = if matches!(stmt, Stmt::Break) {
                    out
                } else {
                    next
                };
                self.run_defers(depth)?;
                self.end(Term::Jump(to));
                let dead = self.block_new();
                self.goto(dead);
            }
            Stmt::For {
                binding,
                ty,
                iter,
                body,
            } => {
                let wanted = match ty {
                    Some(ty) => Some(self.written(ty, &self.frame.subst)?),
                    None => None,
                };
                if let ExprKind::Range {
                    start,
                    end,
                    inclusive,
                } = &iter.kind
                {
                    self.for_range(binding, wanted, start, end, *inclusive, body)?;
                } else {
                    self.for_list(binding, iter, body)?;
                }
            }
            Stmt::Match { scrutinee, arms } => self.match_arms(scrutinee, arms, None)?,
            Stmt::Defer(expr) => self.defer(expr)?,
        }
        Ok(())
    }

    pub(super) fn ret(&mut self, value: Option<&'p Expr>) -> Result {
        let Some(value) = value else {
            return self.ret_values(Vec::new());
        };
        if self.frame.fallible
            && let ExprKind::Call { callee, args, .. } = &value.kind
            && let (
                Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
                [arg],
            ) = (&**callee, args.as_slice())
        {
            match name.as_str() {
                "Ok" => {
                    let val = self.owned(arg)?;
                    return self.ret_values(val.regs);
                }
                "Err" => {
                    let val = self.owned(arg)?;
                    let (Ty::Enum(..), [error]) = (&val.ty, val.regs.as_slice()) else {
                        return Err(self.unsupported("errors that are not an `enum`"));
                    };
                    return self.raise(*error);
                }
                _ => {}
            }
        }
        let val = self.owned(value)?;
        if matches!(val.ty, Ty::Fallible(..)) {
            return self.leave_function(val.regs);
        }
        self.ret_values(val.regs)
    }

    pub(super) fn for_range(
        &mut self,
        binding: &str,
        wanted: Option<Ty>,
        start: &'p Expr,
        end: &'p Expr,
        inclusive: bool,
        body: &'p ast::Block,
    ) -> Result {
        let ty = match wanted {
            Some(ty) => ty,
            None => match self.facts.ty(start) {
                Type::Int(None) => self.type_of(end)?,
                _ => self.type_of(start)?,
            },
        };
        let int = int_of(&ty);
        let first = self.expr(start)?.regs;
        let current = self.regs(&ty)?.regs;
        self.copy_into(&current, &first);
        let last = self.expr(end)?.regs;
        let limit = self.regs(&ty)?.regs;
        self.copy_into(&limit, &last);
        let (test, inside, step, after) = (
            self.block_new(),
            self.block_new(),
            self.block_new(),
            self.block_new(),
        );
        self.jump_to(test);
        let op = if inclusive { CmpOp::Le } else { CmpOp::Lt };
        let c = self.compare_ints(op, int, &current, &limit)?;
        self.end(Term::Branch(c, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = self.regs(&ty)?.regs;
        self.copy_into(&var, &current);
        self.bind(
            binding,
            Val {
                ty: ty.clone(),
                regs: var,
            },
            false,
        )?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((step, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.jump_to(step);
        if inclusive {
            // The last value may be the largest of its type.
            let done = self.compare_ints(CmpOp::Eq, int, &current, &limit)?;
            let more = self.block_new();
            self.end(Term::Branch(done, after, more));
            self.goto(more);
        }
        let one = self.constant(1);
        let site = self.frame.site;
        if int.bits == 128 {
            let high = self.constant(0);
            let args = [current.clone(), vec![one, high]].concat();
            let next = self.wide(WideOp::Bin(BinOp::Add, int.signed), args, &ty)?;
            self.copy_into(&current, &next.regs);
        } else {
            let (to, by) = (current[0], one);
            self.emit(Inst::Bin(to, BinOp::Add, int, to, by, site));
        }
        self.end(Term::Jump(test));
        self.goto(after);
        Ok(())
    }

    pub(super) fn compare_ints(
        &mut self,
        op: CmpOp,
        int: IntTy,
        a: &[Reg],
        b: &[Reg],
    ) -> Result<Reg> {
        if int.bits == 128 {
            let args = [a, b].concat();
            return Ok(self
                .wide(WideOp::Cmp(op, int.signed), args, &Ty::Bool)?
                .regs[0]);
        }
        let out = self.reg(false);
        self.emit(Inst::Cmp(out, op, int, a[0], b[0]));
        Ok(out)
    }

    pub(super) fn for_list(
        &mut self,
        binding: &str,
        iter: &'p Expr,
        body: &'p ast::Block,
    ) -> Result {
        // `for … in try stream`: it is reading each part that can fail.
        let iter = match &iter.kind {
            ExprKind::Try(inner) if self.type_of(inner)? == Ty::Stream => &**inner,
            _ => iter,
        };
        let list = self.value_of(iter)?;
        if list.ty == Ty::Stream {
            return self.for_stream(binding, &list, body);
        }
        let item = match &list.ty {
            Ty::Bytes => BYTE,
            Ty::List(item) => (**item).clone(),
            _ => return Err(self.unsupported("iterating this")),
        };
        let held = self.reg(true);
        // A list the body can change is walked as it was.
        let changes = matches!(&iter.kind, ExprKind::Field { .. } | ExprKind::Index { .. })
            || matches!(&iter.kind, ExprKind::Ident(n) if self.local(n).is_some_and(|l| l.mutable));
        // Where the copy went, to drop it if the body turns out not to name the
        // list: only a local nothing refers to has no other way in.
        let copy = (self.frame.at, self.frame.blocks[self.frame.at].0.len());
        // What the body reads is the register of the local, not of `list`.
        let alone = match &iter.kind {
            ExprKind::Ident(n) => self.local(n).filter(|l| !l.boxed).map(|l| l.val.regs[0]),
            _ => None,
        };
        if changes {
            self.emit(Inst::Clone(held, list.regs[0]));
        } else {
            self.emit(Inst::Move(held, list.regs[0]));
        }
        let at = self.constant(0);
        let len = self.reg(false);
        self.emit(Inst::Len(len, held));
        let (test, inside, step, after) = (
            self.block_new(),
            self.block_new(),
            self.block_new(),
            self.block_new(),
        );
        self.jump_to(test);
        let c = self.reg(false);
        self.emit(Inst::Cmp(c, CmpOp::Lt, IntTy::U64, at, len));
        self.end(Term::Branch(c, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = self.regs(&item)?;
        self.emit(Inst::Each {
            bytes: list.ty == Ty::Bytes,
            dsts: var.regs.clone(),
            list: held,
            index: at,
        });
        self.bind(binding, var, false)?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((step, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.jump_to(step);
        self.emit(Inst::Step(at));
        self.end(Term::Jump(test));
        if changes
            && let Some(local) = alone
            && !self.reads_since(local, inside, after)
        {
            self.frame.blocks[copy.0].0[copy.1] = Inst::Move(held, list.regs[0]);
        }
        if list.ty == Ty::Bytes {
            self.hold_start(held, test, after);
        }
        self.goto(after);
        Ok(())
    }

    /// Whether the body of a loop, which is `inside` and every block made after
    /// `after`, reads `reg`.
    pub(super) fn reads_since(&mut self, reg: Reg, inside: u32, after: u32) -> bool {
        let mut found = false;
        let mut look = |r: &mut Reg| found |= *r == reg;
        for (at, (code, end, _)) in self.frame.blocks.iter_mut().enumerate() {
            if at == inside as usize || at > after as usize {
                for inst in code {
                    inst.each_read(&mut look);
                }
                if let Some(end) = end {
                    end.each_read(&mut look);
                }
            }
        }
        found
    }

    /// In a loop over bytes where nothing can move the heap or grow the list,
    /// finds where the bytes start once, before it.
    pub(super) fn hold_start(&mut self, held: Reg, test: u32, after: u32) {
        let still = |inst: &Inst| {
            matches!(
                inst,
                Inst::Const(..)
                    | Inst::Move(..)
                    | Inst::Bin(..)
                    | Inst::Cmp(..)
                    | Inst::Cast { .. }
                    | Inst::Not(..)
                    | Inst::Float(..)
                    | Inst::Convert { .. }
                    | Inst::Load(..)
                    | Inst::Store(..)
                    | Inst::Len(..)
                    | Inst::Get { .. }
                    | Inst::Each { .. }
                    | Inst::Set { .. }
                    | Inst::Open(..)
                    | Inst::Byte { .. }
                    | Inst::Step(..)
                    | Inst::BytesEq(..)
                    | Inst::Scan { .. }
                    | Inst::Assert(..)
                    | Inst::Present(..)
            )
        };
        // The loop: its blocks and those made since, all but the one it leaves by.
        let inside = |at: usize| at >= test as usize && at != after as usize;
        let loops = self.frame.blocks.iter().enumerate().filter(|b| inside(b.0));
        if loops.flat_map(|(_, b)| &b.0).any(|i| !still(i)) {
            return;
        }
        let start = self.reg(false);
        for (at, (code, ..)) in self.frame.blocks.iter_mut().enumerate() {
            if !inside(at) {
                continue;
            }
            for inst in code {
                if let Inst::Each {
                    dsts, list, index, ..
                } = inst
                    && *list == held
                {
                    *inst = Inst::Byte {
                        dst: dsts[0],
                        start,
                        index: *index,
                    };
                }
            }
        }
        // The block that jumps into the loop.
        let entry = self
            .frame
            .blocks
            .iter()
            .position(|b| matches!(&b.1, Some(Term::Jump(to)) if *to == test));
        if let Some(entry) = entry {
            self.frame.blocks[entry].0.push(Inst::Open(start, held));
        }
    }

    pub(super) fn for_stream(
        &mut self,
        binding: &str,
        stream: &Val,
        body: &'p ast::Block,
    ) -> Result {
        let (test, inside, after) = (self.block_new(), self.block_new(), self.block_new());
        self.jump_to(test);
        let (error, more, chunk) = (self.reg(true), self.reg(false), self.reg(true));
        let site = self.frame.site;
        self.emit(Inst::Native {
            dsts: vec![error, more, chunk],
            op: Native::Next,
            args: stream.regs.clone(),
            site,
        });
        let (failed, good) = (self.block_new(), self.block_new());
        self.end(Term::Branch(error, failed, good));
        self.goto(failed);
        self.raise(error)?;
        self.goto(good);
        self.end(Term::Branch(more, inside, after));
        self.goto(inside);
        self.frame.scopes.push(HashMap::new());
        let var = Val {
            ty: Ty::Bytes,
            regs: vec![chunk],
        };
        self.bind(binding, var, false)?;
        let depth = self.frame.scopes.len() - 1;
        self.frame.loops.push((test, after, depth));
        self.stmts(body)?;
        self.frame.loops.pop();
        self.frame.scopes.pop();
        self.end(Term::Jump(test));
        self.goto(after);
        Ok(())
    }
}
