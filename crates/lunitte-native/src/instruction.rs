//! One IR instruction as machine code.

use super::{
    ASSERT, BTreeSet, COUNT_SHIFT, CmpOp, Code, FIT, Inst, InstBuilder, IntCC, MISSING, MemFlags,
    Native, OVERFLOW, Reg, Switch, Value, types,
};
use lunitte_ir::ir::Scan;

impl Code<'_, '_> {
    /// Runs a file operation, makes room, and takes its results.
    pub(super) fn io(
        &mut self,
        dsts: &[Reg],
        op: Native,
        args: &[Reg],
        site: u32,
        roots: &BTreeSet<Reg>,
    ) {
        let op = self.int(op.number().cast_signed());
        let mut values = vec![op];
        values.extend(args.iter().map(|r| self.get(*r)));
        values.resize(4, self.int(0));
        let need = self.rt("lir_io", &values);
        // Negative when it stopped the program.
        let bad = self.b.ins().icmp_imm(IntCC::SignedLessThan, need, 0);
        let (failed, good) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(bad, failed, &[], good, &[]);
        self.b.set_cold_block(failed);
        self.b.switch_to_block(failed);
        let at = self.int(i64::from(site));
        let unwinds = self.int(i64::from(self.program.unwinds));
        let (depth, from) = self.frame.unwrap_or((at, at));
        self.call(self.walk, &[depth, from]);
        self.rt("lir_io_trap", &[at, unwinds]);
        if self.program.unwinds {
            self.escape();
        } else {
            self.dead();
        }
        self.b.switch_to_block(good);
        self.reserve(need, roots);
        self.rt("lir_io_done", &[]);
        for (n, dst) in dsts.iter().enumerate() {
            let n = self.int(n as i64);
            let v = self.rt("lir_io_word", &[n]);
            self.set(*dst, v);
        }
    }

    pub(super) fn instruction(
        &mut self,
        inst: &Inst,
        roots: &BTreeSet<Reg>,
        deeper: &impl Fn(&mut Self) -> Value,
    ) {
        match inst {
            Inst::Const(d, v) => {
                let v = self.int(v.cast_signed());
                self.set(*d, v);
            }
            Inst::Float(d, op, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let r = self.float(*op, x, y);
                self.set(*d, r);
            }
            Inst::Convert {
                dst,
                src,
                how,
                site,
            } => {
                let v = self.get(*src);
                let r = self.convert(*how, v, *site);
                self.set(*dst, r);
            }
            Inst::Move(d, a) => {
                let v = self.get(*a);
                self.set(*d, v);
            }
            Inst::Bin(d, op, t, a, b, site) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let r = self.binary(*op, *t, x, y, *site);
                self.set(*d, r);
            }
            Inst::Cmp(d, op, t, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let code = match (op, t.signed) {
                    (CmpOp::Eq, _) => IntCC::Equal,
                    (CmpOp::Ne, _) => IntCC::NotEqual,
                    (CmpOp::Lt, true) => IntCC::SignedLessThan,
                    (CmpOp::Lt, false) => IntCC::UnsignedLessThan,
                    (CmpOp::Le, true) => IntCC::SignedLessThanOrEqual,
                    (CmpOp::Le, false) => IntCC::UnsignedLessThanOrEqual,
                    (CmpOp::Gt, true) => IntCC::SignedGreaterThan,
                    (CmpOp::Gt, false) => IntCC::UnsignedGreaterThan,
                    (CmpOp::Ge, true) => IntCC::SignedGreaterThanOrEqual,
                    (CmpOp::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
                };
                let r = self.b.ins().icmp(code, x, y);
                let r = self.b.ins().uextend(types::I64, r);
                self.set(*d, r);
            }
            Inst::Cast {
                dst,
                src,
                from,
                to,
                site,
            } => {
                let v = self.get(*src);
                // Widening an unsigned number always fits.
                if from.signed || from.bits >= to.bits {
                    let bad = self.unfit(v, *from, *to);
                    self.check(bad, *site, FIT, None);
                }
                self.set(*dst, v);
            }
            Inst::Not(d, a) => {
                let v = self.get(*a);
                let r = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                let r = self.b.ins().uextend(types::I64, r);
                self.set(*d, r);
            }
            Inst::Call {
                dsts,
                function,
                args,
                site,
            } => {
                let mut values = vec![deeper(self), self.int(i64::from(*site))];
                values.extend(args.iter().map(|r| self.get(*r)));
                self.save(roots);
                let results = self.call(self.functions[*function as usize].0, &values);
                self.restore(roots);
                self.moved();
                self.check_raised();
                for (d, v) in dsts.iter().zip(results) {
                    self.set(*d, v);
                }
            }
            Inst::Virtual {
                dsts,
                method,
                args,
                site,
            } => self.virtual_call(dsts, *method, args, *site, roots, deeper),
            Inst::New(d, layout) => {
                let words = match &self.program.layouts[*layout as usize] {
                    lunitte_ir::heap::Layout::Fixed { refs, .. } => refs.len(),
                    _ => 0,
                };
                let need = self.int(1 + words as i64);
                let layout = self.int(i64::from(*layout));
                let found = self.rt("lir_try_new", &[layout, need]);
                let (full, after) = (self.b.create_block(), self.b.create_block());
                self.b.append_block_param(after, types::I64);
                self.b.set_cold_block(full);
                self.b.ins().brif(found, after, &[found.into()], full, &[]);
                self.b.switch_to_block(full);
                self.save(roots);
                self.rt("lir_collect", &[need]);
                self.restore(roots);
                self.moved();
                let made = self.rt("lir_new", &[layout]);
                self.b.ins().jump(after, &[made.into()]);
                self.b.switch_to_block(after);
                let v = self.b.block_params(after)[0];
                self.set(*d, v);
            }
            Inst::Bytes(d, content) => {
                let len = self.program.bytes[*content as usize].len();
                let need = self.int(4 + len.div_ceil(8) as i64);
                self.reserve(need, roots);
                let content = self.int(i64::from(*content));
                let v = self.rt("lir_bytes", &[content]);
                self.set(*d, v);
            }
            Inst::NewList(d, layout) => {
                let need = self.int(3);
                self.reserve(need, roots);
                let layout = self.int(i64::from(*layout));
                let v = self.rt("lir_new_list", &[layout]);
                self.set(*d, v);
            }
            Inst::Native {
                dsts,
                op,
                args,
                site,
            } => self.io(dsts, *op, args, *site, roots),
            Inst::Fail(shape, error) => {
                let shape = self.int(i64::from(*shape));
                let error = self.get(*error);
                self.rt("lir_fail", &[shape, error]);
            }
            Inst::Load(d, object, word) => {
                let object = self.get(*object);
                let v = self.load(object, 1 + word);
                self.set(*d, v);
            }
            Inst::Store(object, word, src) => {
                let (object, v) = (self.get(*object), self.get(*src));
                self.store(object, 1 + word, v);
            }
            Inst::Wide {
                dsts,
                op,
                args,
                site,
            } => {
                for r in args {
                    let v = self.get(*r);
                    self.rt("lir_word", &[v]);
                }
                let number = self.int(op.number().cast_signed());
                let failed = self.rt("lir_wide", &[number]);
                // The runtime answers 0, or one more than the trap.
                for trap in 0..lunitte_ir::wide::TRAPS.len() as i64 {
                    let bad = self.b.ins().icmp_imm(IntCC::Equal, failed, trap + 1);
                    self.check(bad, *site, trap, None);
                }
                for (n, dst) in dsts.iter().enumerate() {
                    let n = self.int(n as i64);
                    let v = self.rt("lir_io_word", &[n]);
                    self.set(*dst, v);
                }
            }
            Inst::Compare {
                dst,
                shape,
                op,
                args,
            } => {
                for r in args {
                    let v = self.get(*r);
                    self.rt("lir_word", &[v]);
                }
                let shape = self.int(i64::from(*shape));
                let op = self.int(*op as i64);
                let v = self.rt("lir_compare", &[shape, op]);
                self.set(*dst, v);
            }
            Inst::RefGet(d, object, at, word) => {
                let (object, at) = (self.get(*object), self.get(*at));
                let at = self.b.ins().iadd_imm(at, i64::from(*word));
                let v = self.rt("lir_ref_get", &[object, at]);
                self.set(*d, v);
            }
            Inst::RefSet(object, at, word, src) => {
                let (object, at, v) = (self.get(*object), self.get(*at), self.get(*src));
                let at = self.b.ins().iadd_imm(at, i64::from(*word));
                self.rt("lir_ref_set", &[object, at, v]);
            }
            Inst::Len(d, list) => {
                let list = self.get(*list);
                let v = self.load(list, 1);
                self.set(*d, v);
            }
            Inst::Get {
                bytes,
                dsts,
                list,
                index,
                site,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let (data, _) = self.element(list, index, *site);
                self.read_element(*bytes, dsts, data, index);
            }
            Inst::Each {
                bytes,
                dsts,
                list,
                index,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let data = self.load(list, 2);
                self.read_element(*bytes, dsts, data, index);
            }
            Inst::Open(d, list) => {
                let list = self.get(*list);
                let data = self.load(list, 2);
                // Without the header, which the load skips: a sum with a
                // constant would be worked out again inside the loop.
                let (start, _) = self.address(data, 0);
                self.set(*d, start);
            }
            Inst::Byte { dst, start, index } => {
                let (start, index) = (self.get(*start), self.get(*index));
                let at = self.b.ins().iadd(start, index);
                let v = self.b.ins().uload8(types::I64, MemFlags::trusted(), at, 8);
                self.set(*dst, v);
            }
            Inst::Step(at) => {
                let now = self.get(*at);
                let next = self.b.ins().iadd_imm(now, 1);
                self.set(*at, next);
            }
            Inst::Set {
                bytes,
                list,
                index,
                srcs,
                site,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let (data, _) = self.element(list, index, *site);
                self.put(*bytes, data, index, srcs);
            }
            Inst::Push(list, srcs) => self.push(*list, srcs, roots),
            Inst::Clone(d, src) => {
                let v = self.get(*src);
                let need = self.rt("lir_clone_needs", &[v]);
                self.reserve(need, roots);
                let v = self.get(*src);
                let copy = self.rt("lir_clone", &[v]);
                self.set(*d, copy);
            }
            Inst::BytesEq(d, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let v = self.rt("lir_bytes_eq", &[x, y]);
                self.set(*d, v);
            }
            Inst::Scan {
                dst,
                op,
                list,
                value,
                site,
            } => {
                let (list, value) = (self.get(*list), self.get(*value));
                let code = self.int(op.number().cast_signed());
                let found = self.rt("lir_scan", &[code, list, value]);
                if matches!(op, Scan::Sum | Scan::SignedSum) {
                    let bad = self.rt("lir_overflowed", &[]);
                    self.check(bad, *site, OVERFLOW, None);
                }
                self.set(*dst, found);
            }
            Inst::Emit(shape, regs) => {
                for r in regs {
                    let v = self.get(*r);
                    self.rt("lir_word", &[v]);
                }
                let shape = self.int(i64::from(*shape));
                self.rt("lir_emit", &[shape]);
            }
            Inst::Present(c, name, site) => {
                let v = self.get(*c);
                let bad = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                let name = self.int(i64::from(*name));
                self.check(bad, *site, MISSING, Some(name));
            }
            Inst::Assert(c, site) => {
                let v = self.get(*c);
                let bad = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                self.check(bad, *site, ASSERT, None);
            }
        }
    }

    /// Appends in place while the data has room, else lets the runtime grow it.
    pub(super) fn push(&mut self, list: Reg, srcs: &[Reg], roots: &BTreeSet<Reg>) {
        let l = self.get(list);
        let (len, data) = (self.load(l, 1), self.load(l, 2));
        let (look, slow, fast, done) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.ins().brif(data, look, &[], slow, &[]);
        self.b.switch_to_block(look);
        let header = self.load(data, 0);
        let capacity = self.b.ins().ushr_imm(header, i64::from(COUNT_SHIFT));
        let room = self.b.ins().icmp(IntCC::UnsignedLessThan, len, capacity);
        self.b.ins().brif(room, fast, &[], slow, &[]);

        self.b.switch_to_block(slow);
        self.b.set_cold_block(slow);
        let need = self.rt("lir_push_needs", &[l]);
        self.reserve(need, roots);
        // Collecting may have moved the list.
        let moved_to = self.get(list);
        self.rt("lir_extend", &[moved_to]);
        self.moved();
        self.b.ins().jump(done, &[]);

        self.b.switch_to_block(fast);
        let longer = self.b.ins().iadd_imm(len, 1);
        self.store(l, 1, longer);
        self.b.ins().jump(done, &[]);

        self.b.switch_to_block(done);
        let l = self.get(list);
        let (len, data) = (self.load(l, 1), self.load(l, 2));
        let index = self.b.ins().iadd_imm(len, -1);
        let layout = self.layout(data);
        // Layout 0 holds bytes.
        let bytes = self.b.ins().icmp_imm(IntCC::Equal, layout, 0);
        let (byte, word, after) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.ins().brif(bytes, byte, &[], word, &[]);
        for (block, is_byte) in [(byte, true), (word, false)] {
            self.b.switch_to_block(block);
            self.put(is_byte, data, index, srcs);
            self.b.ins().jump(after, &[]);
        }
        self.b.switch_to_block(after);
    }

    /// Writes an element whose index was checked.
    pub(super) fn put(&mut self, bytes: bool, data: Value, index: Value, srcs: &[Reg]) {
        if bytes {
            let v = self.get(srcs[0]);
            let (start, offset) = self.address(data, 1);
            let at = self.b.ins().iadd(start, index);
            self.b.ins().istore8(MemFlags::trusted(), v, at, offset);
            return;
        }
        let stride = self.int(srcs.len() as i64);
        let first = self.b.ins().imul(index, stride);
        let element = self.b.ins().iadd(data, first);
        for (word, r) in srcs.iter().enumerate() {
            let v = self.get(*r);
            self.store(element, 1 + word as u32, v);
        }
    }

    /// A call to whatever the class of the receiver has for the method.
    pub(super) fn virtual_call(
        &mut self,
        dsts: &[Reg],
        method: u32,
        args: &[Reg],
        site: u32,
        roots: &BTreeSet<Reg>,
        deeper: &impl Fn(&mut Self) -> Value,
    ) {
        let mut values = vec![deeper(self), self.int(i64::from(site))];
        values.extend(args.iter().map(|r| self.get(*r)));
        let receiver = self.get(args[0]);
        let class = self.layout(receiver);
        let targets: Vec<(usize, u32)> = self
            .program
            .methods
            .iter()
            .enumerate()
            .filter_map(|(class, row)| {
                let f = *row.get(method as usize)?;
                (f != u32::MAX).then_some((class, f))
            })
            .collect();
        self.save(roots);
        let (after, none) = (self.b.create_block(), self.b.create_block());
        let mut switch = Switch::new();
        let arms: Vec<_> = targets.iter().map(|_| self.b.create_block()).collect();
        for ((class, _), arm) in targets.iter().zip(&arms) {
            switch.set_entry(*class as u128, *arm);
        }
        switch.emit(&mut self.b, class, none);
        for _ in dsts {
            self.b.append_block_param(after, types::I64);
        }
        for ((_, function), arm) in targets.iter().zip(arms) {
            self.b.switch_to_block(arm);
            let results = self.call(self.functions[*function as usize].0, &values);
            let results: Vec<_> = results.into_iter().map(Into::into).collect();
            self.b.ins().jump(after, &results);
        }
        self.b.switch_to_block(none);
        self.rt("abort", &[]);
        self.b
            .ins()
            .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
        self.b.switch_to_block(after);
        let results = self.b.block_params(after).to_vec();
        self.restore(roots);
        self.moved();
        self.check_raised();
        for (d, v) in dsts.iter().zip(results) {
            self.set(*d, v);
        }
    }
}
