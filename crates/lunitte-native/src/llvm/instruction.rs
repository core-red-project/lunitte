//! One arm per instruction of the IR.

use super::Code;
use crate::{ASSERT, MISSING, OVERFLOW, RAISED};
use lunitte_ir::ir::{Inst, Native, Reg, Scan};
use std::collections::BTreeSet;

impl Code<'_> {
    pub(super) fn instruction(&mut self, inst: &Inst, roots: &BTreeSet<Reg>) {
        match inst {
            Inst::Const(d, v) => self.set(*d, &v.cast_signed().to_string()),
            Inst::Move(d, a) => {
                let v = self.get(*a);
                self.set(*d, &v);
            }
            Inst::Float(d, op, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let r = self.float(*op, &x, &y);
                self.set(*d, &r);
            }
            Inst::Convert {
                dst,
                src,
                how,
                site,
            } => {
                let v = self.get(*src);
                let r = self.convert(*how, &v, *site);
                self.set(*dst, &r);
            }
            Inst::Bin(d, op, t, a, b, site) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let r = self.binary(*op, *t, &x, &y, *site);
                self.set(*d, &r);
            }
            Inst::Cmp(d, op, t, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let r = self.compare(*op, *t, &x, &y);
                self.set(*d, &r);
            }
            Inst::Cast {
                dst,
                src,
                from,
                to,
                site,
            } => {
                let v = self.get(*src);
                self.cast(&v, *from, *to, *site);
                self.set(*dst, &v);
            }
            Inst::Not(d, a) => {
                let v = self.get(*a);
                let bit = self.v(&format!("icmp eq i64 {v}, 0"));
                let r = self.word(&bit);
                self.set(*d, &r);
            }
            Inst::Call {
                dsts,
                function,
                args,
                site,
            } => {
                let values = self.arguments(args, *site);
                self.save(roots);
                let results = self.invoke(*function, &values, *site);
                self.restore(roots);
                self.moved();
                self.check_raised(*site);
                for (d, v) in dsts.iter().zip(results) {
                    self.set(*d, &v);
                }
            }
            Inst::Virtual {
                dsts,
                method,
                args,
                site,
            } => self.virtual_call(dsts, *method, args, *site, roots),
            Inst::New(d, layout) => self.object(*d, *layout, roots),
            Inst::Bytes(d, content) => {
                let len = self.program.bytes[*content as usize].len();
                self.reserve(&(4 + len.div_ceil(8)).to_string(), roots);
                let v = self.rt("lir_bytes", &[content.to_string()]);
                self.set(*d, &v);
            }
            Inst::NewList(d, layout) => {
                self.reserve("3", roots);
                let v = self.rt("lir_new_list", &[layout.to_string()]);
                self.set(*d, &v);
            }
            Inst::Native {
                dsts,
                op,
                args,
                site,
            } => self.io(dsts, *op, args, *site, roots),
            Inst::Fail(shape, error) => {
                let error = self.get(*error);
                self.rt("lir_fail", &[shape.to_string(), error]);
            }
            Inst::Load(d, object, word) => {
                let object = self.get(*object);
                let v = self.load(&object, 1 + word);
                self.set(*d, &v);
            }
            Inst::Store(object, word, src) => {
                let (object, v) = (self.get(*object), self.get(*src));
                self.store(&object, 1 + word, &v);
            }
            Inst::Wide {
                dsts,
                op,
                args,
                site,
            } => {
                self.words(args);
                let failed = self.rt("lir_wide", &[op.number().to_string()]);
                // The runtime answers 0, or one more than the trap.
                for trap in 0..lunitte_ir::wide::TRAPS.len() as i64 {
                    let bad = self.v(&format!("icmp eq i64 {failed}, {}", trap + 1));
                    self.check(&bad, *site, trap, None);
                }
                self.results(dsts);
            }
            Inst::Compare {
                dst,
                shape,
                op,
                args,
            } => {
                self.words(args);
                let v = self.rt(
                    "lir_compare",
                    &[shape.to_string(), (*op as i64).to_string()],
                );
                self.set(*dst, &v);
            }
            Inst::RefGet(d, object, at, word) => {
                let (object, at) = (self.get(*object), self.get(*at));
                let at = self.v(&format!("add i64 {at}, {word}"));
                let v = self.rt("lir_ref_get", &[object, at]);
                self.set(*d, &v);
            }
            Inst::RefSet(object, at, word, src) => {
                let (object, at, v) = (self.get(*object), self.get(*at), self.get(*src));
                let at = self.v(&format!("add i64 {at}, {word}"));
                self.rt("lir_ref_set", &[object, at, v]);
            }
            Inst::Len(d, list) => {
                let list = self.get(*list);
                let v = self.load(&list, 1);
                self.set(*d, &v);
            }
            Inst::Get {
                bytes,
                dsts,
                list,
                index,
                site,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let data = self.element(&list, &index, *site);
                self.read_element(*bytes, dsts, &data, &index);
            }
            Inst::Each {
                bytes,
                dsts,
                list,
                index,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let data = self.load(&list, 2);
                self.read_element(*bytes, dsts, &data, &index);
            }
            Inst::Open(d, list) => {
                let list = self.get(*list);
                let data = self.load(&list, 2);
                let start = self.address(&data, 1);
                let v = self.v(&format!("ptrtoint ptr {start} to i64"));
                self.set(*d, &v);
            }
            Inst::Byte { dst, start, index } => {
                let (start, index) = (self.get(*start), self.get(*index));
                let start = self.v(&format!("inttoptr i64 {start} to ptr"));
                let p = self.v(&format!("getelementptr i8, ptr {start}, i64 {index}"));
                let v = self.byte(&p);
                self.set(*dst, &v);
            }
            Inst::Step(at) => {
                let now = self.get(*at);
                let next = self.v(&format!("add i64 {now}, 1"));
                self.set(*at, &next);
            }
            Inst::Set {
                bytes,
                list,
                index,
                srcs,
                site,
            } => {
                let (list, index) = (self.get(*list), self.get(*index));
                let data = self.element(&list, &index, *site);
                self.put(*bytes, &data, &index, srcs);
            }
            Inst::Push(list, srcs) => self.push(*list, srcs, roots),
            Inst::Clone(d, src) => {
                let v = self.get(*src);
                let need = self.rt("lir_clone_needs", &[v]);
                self.reserve(&need, roots);
                let v = self.get(*src);
                let copy = self.rt("lir_clone", &[v]);
                self.set(*d, &copy);
            }
            Inst::BytesEq(d, a, b) => {
                let (x, y) = (self.get(*a), self.get(*b));
                let v = self.rt("lir_bytes_eq", &[x, y]);
                self.set(*d, &v);
            }
            Inst::Scan {
                dst,
                op,
                list,
                value,
                site,
            } => {
                let (list, value) = (self.get(*list), self.get(*value));
                let found = self.rt("lir_scan", &[op.number().to_string(), list, value]);
                if matches!(op, Scan::Sum | Scan::SignedSum) {
                    let bad = self.rt("lir_overflowed", &[]);
                    let bad = self.nonzero(&bad);
                    self.check(&bad, *site, OVERFLOW, None);
                }
                self.set(*dst, &found);
            }
            Inst::Emit(shape, regs) => {
                self.words(regs);
                self.rt("lir_emit", &[shape.to_string()]);
            }
            Inst::Present(c, name, site) => {
                let v = self.get(*c);
                let bad = self.v(&format!("icmp eq i64 {v}, 0"));
                self.check(&bad, *site, MISSING, Some(&name.to_string()));
            }
            Inst::Assert(c, site) => {
                let v = self.get(*c);
                let bad = self.v(&format!("icmp eq i64 {v}, 0"));
                self.check(&bad, *site, ASSERT, None);
            }
        }
    }

    /// Hands `regs` to the runtime, one word at a time.
    fn words(&mut self, regs: &[Reg]) {
        for r in regs {
            let v = self.get(*r);
            self.rt("lir_word", &[v]);
        }
    }

    /// Takes the words the runtime answered with.
    fn results(&mut self, dsts: &[Reg]) {
        for (n, dst) in dsts.iter().enumerate() {
            let v = self.rt("lir_io_word", &[n.to_string()]);
            self.set(*dst, &v);
        }
    }

    /// The arguments of a call: its depth, where it is made, and the values.
    fn arguments(&mut self, args: &[Reg], site: u32) -> String {
        let mut values = vec!["i64 %deeper".to_owned(), format!("i64 {site}")];
        for r in args {
            let v = self.get(*r);
            values.push(format!("i64 {v}"));
        }
        values.join(", ")
    }

    /// After a call made at `site`: goes on unless the callee was left by a
    /// trap.
    fn check_raised(&mut self, site: u32) {
        if !self.program.unwinds {
            return;
        }
        let raised = self.cell(RAISED);
        let bad = self.nonzero(&raised);
        let (failed, good) = (self.label(), self.label());
        self.branch(&bad, &failed, &good);
        self.place(&failed);
        self.rt("lir_called_at", &[site.to_string(), "%depth".to_owned()]);
        self.escape();
        self.place(&good);
    }

    fn object(&mut self, dst: Reg, layout: u32, roots: &BTreeSet<Reg>) {
        let words = match &self.program.layouts[layout as usize] {
            lunitte_ir::heap::Layout::Fixed { refs, .. } => refs.len(),
            _ => 0,
        };
        let need = (1 + words).to_string();
        let found = self.rt("lir_try_new", &[layout.to_string(), need.clone()]);
        let has = self.nonzero(&found);
        let (fit, full, after) = (self.label(), self.label(), self.label());
        self.branch(&has, &fit, &full);
        self.place(&fit);
        self.set(dst, &found);
        self.jump(&after);
        self.place(&full);
        self.collect(&need, roots);
        let made = self.rt("lir_new", &[layout.to_string()]);
        self.set(dst, &made);
        self.jump(&after);
        self.place(&after);
    }

    /// Runs a file operation, makes room, and takes its results.
    fn io(&mut self, dsts: &[Reg], op: Native, args: &[Reg], site: u32, roots: &BTreeSet<Reg>) {
        let mut values = vec![op.number().cast_signed().to_string()];
        for r in args {
            values.push(self.get(*r));
        }
        values.resize(4, "0".to_owned());
        let need = self.rt("lir_io", &values);
        // Negative when it stopped the program.
        let bad = self.v(&format!("icmp slt i64 {need}, 0"));
        let (failed, good) = (self.label(), self.label());
        self.branch(&bad, &failed, &good);
        self.place(&failed);
        self.rt("lir_from", &[self.above.to_owned()]);
        if self.program.unwinds {
            self.rt("lir_io_trap", &[site.to_string(), "1".to_owned()]);
            self.escape();
        } else {
            self.rt("lir_io_throw", &[site.to_string()]);
            self.dead();
        }
        self.place(&good);
        self.reserve(&need, roots);
        self.rt("lir_io_done", &[]);
        self.results(dsts);
    }

    /// A call to whatever the class of the receiver has for the method.
    fn virtual_call(
        &mut self,
        dsts: &[Reg],
        method: u32,
        args: &[Reg],
        site: u32,
        roots: &BTreeSet<Reg>,
    ) {
        let values = self.arguments(args, site);
        let receiver = self.get(args[0]);
        let class = self.layout(&receiver);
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
        let (after, none) = (self.label(), self.label());
        let arms: Vec<String> = targets.iter().map(|_| self.label()).collect();
        let cases: Vec<String> = targets
            .iter()
            .zip(&arms)
            .map(|((class, _), arm)| format!("i64 {class}, label %{arm}"))
            .collect();
        self.line(&format!(
            "switch i64 {class}, label %{none} [ {} ]",
            cases.join(" ")
        ));
        // What each arm returned, and the block it left from.
        let mut arrived = vec![Vec::new(); dsts.len()];
        for ((_, function), arm) in targets.iter().zip(arms) {
            self.place(&arm);
            let results = self.invoke(*function, &values, site);
            for (from, v) in arrived.iter_mut().zip(results) {
                from.push(format!("[ {v}, %{} ]", self.at));
            }
            self.jump(&after);
        }
        self.place(&none);
        self.dead();
        self.place(&after);
        let results: Vec<String> = arrived
            .iter()
            .map(|from| self.v(&format!("phi i64 {}", from.join(", "))))
            .collect();
        self.restore(roots);
        self.moved();
        self.check_raised(site);
        for (d, v) in dsts.iter().zip(results) {
            self.set(*d, &v);
        }
    }
}
