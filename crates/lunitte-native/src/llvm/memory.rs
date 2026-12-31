//! Checks, roots and the heap.

use super::{Code, ret_type};
use crate::{BASE, BOUNDS, FIT_ROOTS, RAISED, ROOTS, TOP};
use lunitte_ir::heap::COUNT_SHIFT;
use lunitte_ir::ir::Reg;
use std::collections::BTreeSet;

impl Code<'_> {
    pub(super) fn nonzero(&mut self, value: &str) -> String {
        self.v(&format!("icmp ne i64 {value}, 0"))
    }

    fn cell_at(&mut self, at: i32) -> String {
        self.v(&format!("getelementptr i64, ptr %table, i64 {at}"))
    }

    pub(super) fn cell(&mut self, at: i32) -> String {
        let p = self.cell_at(at);
        self.v(&format!("load i64, ptr {p}"))
    }

    pub(super) fn set_cell(&mut self, at: i32, value: &str) {
        let p = self.cell_at(at);
        self.line(&format!("store i64 {value}, ptr {p}"));
    }

    /// The heap may have moved.
    pub(super) fn moved(&mut self) {
        let base = self.cell(BASE);
        let p = self.v(&format!("inttoptr i64 {base} to ptr"));
        self.line(&format!("store ptr {p}, ptr %base"));
    }

    /// The address of word `word` of the object `object`, header included.
    pub(super) fn address(&mut self, object: &str, word: u32) -> String {
        let base = self.v("load ptr, ptr %base");
        let at = self.v(&format!("add i64 {object}, {word}"));
        self.v(&format!("getelementptr i64, ptr {base}, i64 {at}"))
    }

    pub(super) fn load(&mut self, object: &str, word: u32) -> String {
        let p = self.address(object, word);
        self.v(&format!("load i64, ptr {p}"))
    }

    pub(super) fn store(&mut self, object: &str, word: u32, value: &str) {
        let p = self.address(object, word);
        self.line(&format!("store i64 {value}, ptr {p}"));
    }

    /// The number of the layout of the object, from its header.
    pub(super) fn layout(&mut self, object: &str) -> String {
        let header = self.load(object, 0);
        let mask = (1_u64 << COUNT_SHIFT) - 1;
        self.v(&format!("and i64 {header}, {mask}"))
    }

    /// Returns to a caller that sees the trap is still going up.
    pub(super) fn leave(&mut self) {
        match self.f.returns {
            0 => self.line("ret void"),
            1 => self.line("ret i64 0"),
            n => {
                let ty = ret_type(n);
                self.line(&format!("ret {ty} zeroinitializer"));
            }
        }
    }

    pub(super) fn escape(&mut self) {
        if let Some(pad) = self.pad {
            self.set_cell(RAISED, "0");
            self.jump(&format!("b{pad}"));
        } else {
            self.leave();
        }
    }

    /// Ends the block with a trap.
    pub(super) fn stop(&mut self, site: &str, trap: i64, index: Option<&str>) {
        let index = index.map_or_else(|| trap.to_string(), str::to_owned);
        let args = [site.to_owned(), trap.to_string(), index];
        self.rt("lir_from", &[self.above.to_owned()]);
        if self.program.unwinds {
            self.rt("lir_raise", &args);
            self.escape();
        } else {
            // The runtime does not return from it.
            self.rt("lir_throw", &args);
            self.dead();
        }
    }

    pub(super) fn dead(&mut self) {
        self.rt("abort", &[]);
        self.line("unreachable");
    }

    /// Stops the program when `bad`, an `i1`.
    pub(super) fn check(&mut self, bad: &str, site: u32, trap: i64, index: Option<&str>) {
        let (failed, good) = (self.label(), self.label());
        let bad = self.v(&format!("call i1 @llvm.expect.i1(i1 {bad}, i1 false)"));
        self.branch(&bad, &failed, &good);
        self.place(&failed);
        self.stop(&site.to_string(), trap, index);
        self.place(&good);
    }

    /// Puts `roots` where the collector finds them, and may change them.
    pub(super) fn save(&mut self, roots: &BTreeSet<Reg>) {
        if roots.is_empty() {
            return;
        }
        let count = roots.len();
        let top = self.cell(TOP);
        let above = self.v(&format!("add i64 {top}, {count}"));
        let fit = self.cell(FIT_ROOTS);
        let full = self.v(&format!("icmp ugt i64 {above}, {fit}"));
        let (grow, store) = (self.label(), self.label());
        self.branch(&full, &grow, &store);
        self.place(&grow);
        self.rt("lir_more_roots", &[count.to_string()]);
        self.jump(&store);
        self.place(&store);
        let at = self.root(&top);
        for (n, r) in roots.iter().enumerate() {
            let v = self.get(*r);
            let p = self.v(&format!("getelementptr i64, ptr {at}, i64 {n}"));
            self.line(&format!("store i64 {v}, ptr {p}"));
        }
        self.set_cell(TOP, &above);
    }

    /// The address of root number `n`.
    fn root(&mut self, n: &str) -> String {
        let roots = self.cell(ROOTS);
        let roots = self.v(&format!("inttoptr i64 {roots} to ptr"));
        self.v(&format!("getelementptr i64, ptr {roots}, i64 {n}"))
    }

    pub(super) fn restore(&mut self, roots: &BTreeSet<Reg>) {
        if roots.is_empty() {
            return;
        }
        let top = self.cell(TOP);
        let below = self.v(&format!("sub i64 {top}, {}", roots.len()));
        let at = self.root(&below);
        for (n, r) in roots.iter().enumerate() {
            let p = self.v(&format!("getelementptr i64, ptr {at}, i64 {n}"));
            let v = self.v(&format!("load i64, ptr {p}"));
            self.set(*r, &v);
        }
        self.set_cell(TOP, &below);
    }

    /// Collects, keeping what `roots` hold.
    pub(super) fn collect(&mut self, need: &str, roots: &BTreeSet<Reg>) {
        self.save(roots);
        self.rt("lir_collect", &[need.to_owned()]);
        self.restore(roots);
        self.moved();
    }

    /// Collects if `need` words do not fit.
    pub(super) fn reserve(&mut self, need: &str, roots: &BTreeSet<Reg>) {
        let full = self.rt("lir_need", &[need.to_owned()]);
        let full = self.nonzero(&full);
        let (collect, after) = (self.label(), self.label());
        self.branch(&full, &collect, &after);
        self.place(&collect);
        self.collect(need, roots);
        self.jump(&after);
        self.place(&after);
    }

    /// The buffer of the list, after checking `index` against its length.
    pub(super) fn element(&mut self, list: &str, index: &str, site: u32) -> String {
        let len = self.load(list, 1);
        let outside = self.v(&format!("icmp uge i64 {index}, {len}"));
        self.check(&outside, site, BOUNDS, Some(index));
        self.load(list, 2)
    }

    fn byte_at(&mut self, data: &str, index: &str) -> String {
        let start = self.address(data, 1);
        self.v(&format!("getelementptr i8, ptr {start}, i64 {index}"))
    }

    /// The byte at `p`, as a word.
    pub(super) fn byte(&mut self, p: &str) -> String {
        let byte = self.v(&format!("load i8, ptr {p}"));
        self.v(&format!("zext i8 {byte} to i64"))
    }

    fn first_word(&mut self, data: &str, index: &str, stride: usize) -> String {
        let first = self.v(&format!("mul i64 {index}, {stride}"));
        self.v(&format!("add i64 {data}, {first}"))
    }

    /// Loads element `index` of the list whose buffer is `data`.
    pub(super) fn read_element(&mut self, bytes: bool, dsts: &[Reg], data: &str, index: &str) {
        if bytes {
            let p = self.byte_at(data, index);
            let v = self.byte(&p);
            self.set(dsts[0], &v);
        } else {
            let element = self.first_word(data, index, dsts.len());
            for (word, d) in dsts.iter().enumerate() {
                let v = self.load(&element, 1 + word as u32);
                self.set(*d, &v);
            }
        }
    }

    /// Writes an element whose index was checked.
    pub(super) fn put(&mut self, bytes: bool, data: &str, index: &str, srcs: &[Reg]) {
        if bytes {
            let v = self.get(srcs[0]);
            let v = self.v(&format!("trunc i64 {v} to i8"));
            let p = self.byte_at(data, index);
            self.line(&format!("store i8 {v}, ptr {p}"));
        } else {
            let element = self.first_word(data, index, srcs.len());
            for (word, r) in srcs.iter().enumerate() {
                let v = self.get(*r);
                self.store(&element, 1 + word as u32, &v);
            }
        }
    }

    /// Appends in place while the data has room, else lets the runtime grow it.
    pub(super) fn push(&mut self, list: Reg, srcs: &[Reg], roots: &BTreeSet<Reg>) {
        let l = self.get(list);
        let (len, data) = (self.load(&l, 1), self.load(&l, 2));
        let (look, slow, fast, done) = (self.label(), self.label(), self.label(), self.label());
        let has = self.nonzero(&data);
        self.branch(&has, &look, &slow);
        self.place(&look);
        let header = self.load(&data, 0);
        let capacity = self.v(&format!("lshr i64 {header}, {COUNT_SHIFT}"));
        let room = self.v(&format!("icmp ult i64 {len}, {capacity}"));
        self.branch(&room, &fast, &slow);

        self.place(&slow);
        let need = self.rt("lir_push_needs", std::slice::from_ref(&l));
        self.reserve(&need, roots);
        // Collecting may have moved the list.
        let moved_to = self.get(list);
        self.rt("lir_extend", &[moved_to]);
        self.moved();
        self.jump(&done);

        self.place(&fast);
        let longer = self.v(&format!("add i64 {len}, 1"));
        self.store(&l, 1, &longer);
        self.jump(&done);

        self.place(&done);
        let l = self.get(list);
        let (len, data) = (self.load(&l, 1), self.load(&l, 2));
        let index = self.v(&format!("sub i64 {len}, 1"));
        let layout = self.layout(&data);
        // Layout 0 holds bytes.
        let bytes = self.v(&format!("icmp eq i64 {layout}, 0"));
        let (byte, word, after) = (self.label(), self.label(), self.label());
        self.branch(&bytes, &byte, &word);
        for (block, is_byte) in [(byte, true), (word, false)] {
            self.place(&block);
            self.put(is_byte, &data, &index, srcs);
            self.jump(&after);
        }
        self.place(&after);
    }
}
