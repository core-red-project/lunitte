//! Registers, checks, roots and the heap.

use super::*;

impl Code<'_, '_> {
    pub(super) fn int(&mut self, v: i64) -> Value {
        self.b.ins().iconst(types::I64, v)
    }

    pub(super) fn call(&mut self, id: FuncId, args: &[Value]) -> Vec<Value> {
        let module = &mut *self.module;
        let func = &mut *self.b.func;
        let local = *self
            .refs
            .entry(id)
            .or_insert_with(|| module.declare_func_in_func(id, func));
        let inst = self.b.ins().call(local, args);
        self.b.inst_results(inst).to_vec()
    }

    pub(super) fn rt(&mut self, name: &str, args: &[Value]) -> Value {
        let id = self.runtime[name];
        match self.call(id, args).first() {
            Some(v) => *v,
            None => self.int(0),
        }
    }

    pub(super) fn cell(&mut self, at: i32) -> Value {
        let table = self.b.use_var(self.table.unwrap_or(self.vars[0]));
        self.b
            .ins()
            .load(types::I64, MemFlags::trusted(), table, at * 8)
    }

    pub(super) fn set_cell(&mut self, at: i32, value: Value) {
        let table = self.b.use_var(self.table.unwrap_or(self.vars[0]));
        self.b
            .ins()
            .store(MemFlags::trusted(), value, table, at * 8);
    }

    pub(super) fn get(&mut self, r: Reg) -> Value {
        self.b.use_var(self.vars[r as usize])
    }

    pub(super) fn set(&mut self, r: Reg, v: Value) {
        self.b.def_var(self.vars[r as usize], v);
    }

    /// Stops the program when `bad` holds.
    pub(super) fn check(&mut self, bad: Value, site: u32, trap: i64, index: Option<Value>) {
        let (failed, good) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(bad, failed, &[], good, &[]);
        self.b.set_cold_block(failed);
        self.b.switch_to_block(failed);
        self.fail(site, trap, index);
        self.b.switch_to_block(good);
    }

    /// Ends the block with a trap.
    pub(super) fn fail(&mut self, site: u32, trap: i64, index: Option<Value>) {
        let site = self.int(i64::from(site));
        self.stop(site, trap, index);
    }

    pub(super) fn stop(&mut self, site: Value, trap: i64, index: Option<Value>) {
        let trap = self.int(trap);
        let index = index.unwrap_or(trap);
        let (depth, from) = self.frame.unwrap_or((trap, trap));
        if !self.program.unwinds {
            // The runtime does not return from it.
            self.call(self.walk, &[depth, from]);
            self.rt("lir_trap", &[site, trap, index]);
            self.dead();
            return;
        }
        self.call(self.walk, &[depth, from]);
        self.rt("lir_raise", &[site, trap, index]);
        self.escape();
    }

    pub(super) fn dead(&mut self) {
        self.rt("abort", &[]);
        self.b
            .ins()
            .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
    }

    /// Goes to the pending `defer`s, or leaves the function.
    pub(super) fn escape(&mut self) {
        if let Some(pad) = self.pad {
            let zero = self.int(0);
            self.set_cell(RAISED, zero);
            self.b.ins().jump(pad, &[]);
        } else {
            self.leave();
        }
    }

    /// Returns to a caller that sees the trap is still going up.
    pub(super) fn leave(&mut self) {
        let zero = self.int(0);
        let values = vec![zero; self.f.returns as usize];
        self.b.ins().return_(&values);
    }

    /// After a call: goes on unless the callee was left by a trap.
    pub(super) fn check_raised(&mut self) {
        if !self.program.unwinds {
            return;
        }
        let raised = self.cell(RAISED);
        let (bad, good) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(raised, bad, &[], good, &[]);
        self.b.set_cold_block(bad);
        self.b.switch_to_block(bad);
        self.escape();
        self.b.switch_to_block(good);
    }

    /// The heap may have moved.
    pub(super) fn moved(&mut self) {
        if let Some(base) = self.base {
            let now = self.cell(BASE);
            self.b.def_var(base, now);
        }
    }

    /// The address of word `word` of the object `object`, header included.
    pub(super) fn address(&mut self, object: Value, word: u32) -> (Value, i32) {
        let base = self.b.use_var(self.base.unwrap_or(self.vars[0]));
        let offset = self.b.ins().ishl_imm(object, 3);
        (self.b.ins().iadd(base, offset), word as i32 * 8)
    }

    pub(super) fn load(&mut self, object: Value, word: u32) -> Value {
        let (at, offset) = self.address(object, word);
        self.b
            .ins()
            .load(types::I64, MemFlags::trusted(), at, offset)
    }

    /// The number of the layout of the object, from its header.
    pub(super) fn layout(&mut self, object: Value) -> Value {
        let header = self.load(object, 0);
        let low = self.b.ins().ireduce(types::I32, header);
        self.b.ins().band_imm(low, (1 << COUNT_SHIFT) - 1)
    }

    pub(super) fn store(&mut self, object: Value, word: u32, value: Value) {
        let (at, offset) = self.address(object, word);
        self.b.ins().store(MemFlags::trusted(), value, at, offset);
    }

    /// Puts `roots` where the collector finds them, and may change them.
    pub(super) fn save(&mut self, roots: &BTreeSet<Reg>) {
        if roots.is_empty() {
            return;
        }
        let count = roots.len() as i64;
        let top = self.cell(TOP);
        let above = self.b.ins().iadd_imm(top, count);
        let fit = self.cell(FIT_ROOTS);
        let full = self.b.ins().icmp(IntCC::UnsignedGreaterThan, above, fit);
        let (grow, store) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(grow);
        self.b.ins().brif(full, grow, &[], store, &[]);
        self.b.switch_to_block(grow);
        let more = self.int(count);
        self.rt("lir_more_roots", &[more]);
        self.b.ins().jump(store, &[]);
        self.b.switch_to_block(store);
        let at = self.root(top);
        for (n, r) in roots.iter().enumerate() {
            let v = self.get(*r);
            self.b.ins().store(MemFlags::trusted(), v, at, n as i32 * 8);
        }
        self.set_cell(TOP, above);
    }

    /// The address of root number `n`.
    pub(super) fn root(&mut self, n: Value) -> Value {
        let roots = self.cell(ROOTS);
        let offset = self.b.ins().ishl_imm(n, 3);
        self.b.ins().iadd(roots, offset)
    }

    pub(super) fn restore(&mut self, roots: &BTreeSet<Reg>) {
        if roots.is_empty() {
            return;
        }
        let top = self.cell(TOP);
        let below = self.b.ins().iadd_imm(top, -(roots.len() as i64));
        let at = self.root(below);
        for (n, r) in roots.iter().enumerate() {
            let v = self
                .b
                .ins()
                .load(types::I64, MemFlags::trusted(), at, n as i32 * 8);
            self.set(*r, v);
        }
        self.set_cell(TOP, below);
    }

    /// Collects if `need` words do not fit, keeping what `roots` hold.
    pub(super) fn reserve(&mut self, need: Value, roots: &BTreeSet<Reg>) {
        let full = self.rt("lir_need", &[need]);
        let (collect, after) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(full, collect, &[], after, &[]);
        self.b.switch_to_block(collect);
        self.save(roots);
        self.rt("lir_collect", &[need]);
        self.restore(roots);
        self.moved();
        self.b.ins().jump(after, &[]);
        self.b.switch_to_block(after);
    }

    /// The first word of element `index` of the list, after checking it.
    pub(super) fn element(&mut self, list: Value, index: Value, site: u32) -> (Value, Value) {
        let len = self.load(list, 1);
        let outside = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
        self.check(outside, site, BOUNDS, Some(index));
        (self.load(list, 2), len)
    }

    /// Loads element `index` of the list whose buffer is `data`.
    pub(super) fn read_element(&mut self, bytes: bool, dsts: &[Reg], data: Value, index: Value) {
        if bytes {
            let (start, offset) = self.address(data, 1);
            let at = self.b.ins().iadd(start, index);
            let v = self
                .b
                .ins()
                .uload8(types::I64, MemFlags::trusted(), at, offset);
            self.set(dsts[0], v);
        } else {
            let stride = self.int(dsts.len() as i64);
            let first = self.b.ins().imul(index, stride);
            let element = self.b.ins().iadd(data, first);
            for (word, d) in dsts.iter().enumerate() {
                let v = self.load(element, 1 + word as u32);
                self.set(*d, v);
            }
        }
    }
}
