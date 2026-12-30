//! Compiles a program to an object file for this machine: every function of the
//! typed IR becomes machine code. Objects are read and written where they are;
//! the runtime allocates, collects, shows and traps. The object defines `main`
//! and the runtime never calls into it, so linking the two needs no `unsafe`.

// Small indices become machine immediates; one arm per instruction.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names
)]

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, FuncRef, InstBuilder, MemFlags, Signature, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module as _};
use cranelift_object::{ObjectBuilder, ObjectModule};
use lunitte_ir::heap::COUNT_SHIFT;
use lunitte_ir::ir::{
    BinOp, CmpOp, Convert, FloatOp, Function, Inst, IntTy, Native, Program, Reg, Term,
};
use lunitte_ir::vm::MAX_FRAMES;
use std::collections::{BTreeSet, HashMap};

pub struct Object {
    pub bytes: Vec<u8>,
}

/// What the object imports: name, parameters, whether it returns. All `i64`.
/// The cells of the runtime, numbered as `lunitte-rt` does.
const BASE: i32 = 0;
const RAISED: i32 = 1;
const ROOTS: i32 = 2;
const TOP: i32 = 3;
const FIT_ROOTS: i32 = 4;
/// The stack of the thread the program runs on.
const STACK: i64 = 64 << 20;

const RUNTIME: [(&str, usize, bool); 34] = [
    ("lir_data", 2, false),
    ("lir_start", 0, true),
    ("lir_deep", 1, true),
    ("lir_need", 1, true),
    ("lir_more_roots", 1, false),
    ("lir_try_new", 2, true),
    ("lir_collect", 1, false),
    ("lir_new", 1, true),
    ("lir_new_list", 1, true),
    ("lir_bytes", 1, true),
    ("lir_push_needs", 1, true),
    ("lir_extend", 1, false),
    ("lir_clone_needs", 1, true),
    ("lir_clone", 1, true),
    ("lir_bytes_eq", 2, true),
    ("lir_word", 1, false),
    ("lir_emit", 1, false),
    ("lir_trap", 3, false),
    ("lir_raise", 3, false),
    ("lir_trapped", 0, true),
    ("lir_fail", 2, false),
    ("lir_frem", 2, true),
    ("lir_io", 4, true),
    ("lir_io_done", 0, false),
    ("lir_io_word", 1, true),
    ("lir_ref_get", 2, true),
    ("lir_compare", 2, true),
    ("lir_wide", 1, true),
    ("lir_ref_set", 3, false),
    ("lir_io_trap", 2, false),
    ("lir_no_thread", 0, false),
    ("lir_finish", 0, true),
    ("lir_test", 0, true),
    ("abort", 0, false),
];

// The numbers of `lunitte-rt`'s `TRAPS`; a test builds each one.
const OVERFLOW: i64 = 0;
const DIVISION: i64 = 1;
const SHIFT: i64 = 2;
const FIT: i64 = 3;
const ASSERT: i64 = 4;
const DEPTH: i64 = 5;
const UNREACHABLE: i64 = 6;
const BOUNDS: i64 = 7;
const MISSING: i64 = 8;

fn signature(call_conv: CallConv, params: usize, returns: usize) -> Signature {
    let mut s = Signature::new(call_conv);
    s.params = vec![AbiParam::new(types::I64); params];
    s.returns = vec![AbiParam::new(types::I64); returns];
    s
}

/// The object for `program`. `data` is handed to the runtime at start.
pub fn object(program: &Program, data: &[u8]) -> Result<Object, String> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("is_pic", "true"),
        ("enable_multi_ret_implicit_sret", "true"),
    ] {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    let isa = cranelift_native::builder()
        .map_err(str::to_owned)?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())?;
    let call_conv = isa.default_call_conv();
    let builder = ObjectBuilder::new(isa, "lunitte", cranelift_module::default_libcall_names())
        .map_err(|e| e.to_string())?;
    let mut module = ObjectModule::new(builder);
    let mut runtime = HashMap::new();
    for (name, params, returns) in RUNTIME {
        let s = signature(call_conv, params, usize::from(returns));
        let id = module
            .declare_function(name, Linkage::Import, &s)
            .map_err(|e| e.to_string())?;
        runtime.insert(name, id);
    }
    let mut functions = Vec::new();
    for (at, f) in program.functions.iter().enumerate() {
        // The depth of the call and the site it was made from come first.
        let s = signature(call_conv, f.params as usize + 2, f.returns as usize);
        let id = module
            .declare_function(&format!("lun_{at}"), Linkage::Local, &s)
            .map_err(|e| e.to_string())?;
        functions.push((id, s));
    }

    // Where the address of the cells is left for every function.
    let cells = module
        .declare_data("lun_cells", Linkage::Local, true, false)
        .map_err(|e| e.to_string())?;
    let mut zeroed = DataDescription::new();
    zeroed.define_zeroinit(8);
    zeroed.set_align(8);
    module
        .define_data(cells, &zeroed)
        .map_err(|e| e.to_string())?;

    let mut shared = FunctionBuilderContext::new();
    for (at, f) in program.functions.iter().enumerate() {
        let mut context = module.make_context();
        context.func.signature = functions[at].1.clone();
        let b = FunctionBuilder::new(&mut context.func, &mut shared);
        let mut code = Code {
            program,
            f,
            entry: if program.tests.is_empty() {
                at == program.main as usize
            } else {
                program.tests.iter().any(|t| at == t.0 as usize)
            },
            b,
            module: &mut module,
            runtime: &runtime,
            functions: &functions,
            refs: HashMap::new(),
            vars: Vec::new(),
            cells,
            table: None,
            base: None,
            pad: None,
        };
        code.function();
        code.b.seal_all_blocks();
        code.b.finalize();
        module
            .define_function(functions[at].0, &mut context)
            .map_err(|e| format!("{e:?}"))?;
    }

    // What the program does, as the thread that runs it.
    let mut s = Signature::new(call_conv);
    s.params = vec![AbiParam::new(types::I64)];
    s.returns = vec![AbiParam::new(types::I64)];
    let body = module
        .declare_function("lun_start", Linkage::Local, &s)
        .map_err(|e| e.to_string())?;
    let mut context = module.make_context();
    context.func.signature = s;
    let mut b = FunctionBuilder::new(&mut context.func, &mut shared);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let local = |module: &mut ObjectModule, b: &mut FunctionBuilder<'_>, name: &str| {
        module.declare_func_in_func(runtime[name], b.func)
    };
    let add = local(&mut module, &mut b, "lir_data");
    for chunk in data.chunks(8) {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        let word = b.ins().iconst(types::I64, i64::from_le_bytes(word));
        let len = b.ins().iconst(types::I64, chunk.len() as i64);
        b.ins().call(add, &[word, len]);
    }
    let start = local(&mut module, &mut b, "lir_start");
    let call = b.ins().call(start, &[]);
    let table = b.inst_results(call)[0];
    let slot = module.declare_data_in_func(cells, b.func);
    let slot = b.ins().symbol_value(types::I64, slot);
    b.ins().store(MemFlags::trusted(), table, slot, 0);
    let zero = b.ins().iconst(types::I64, 0);
    if program.tests.is_empty() {
        let user = module.declare_func_in_func(functions[program.main as usize].0, b.func);
        b.ins().call(user, &[zero, zero]);
    } else {
        // A test build enters the test the runtime was asked for.
        let which = local(&mut module, &mut b, "lir_test");
        let call = b.ins().call(which, &[]);
        let which = b.inst_results(call)[0];
        let done = b.create_block();
        for (number, (function, _)) in program.tests.iter().enumerate() {
            let (this, next) = (b.create_block(), b.create_block());
            let number = b.ins().iconst(types::I64, number as i64);
            let same = b.ins().icmp(IntCC::Equal, which, number);
            b.ins().brif(same, this, &[], next, &[]);
            b.switch_to_block(this);
            let user = module.declare_func_in_func(functions[*function as usize].0, b.func);
            b.ins().call(user, &[zero, zero]);
            b.ins().jump(done, &[]);
            b.switch_to_block(next);
        }
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
    }
    let finish = local(&mut module, &mut b, "lir_finish");
    let call = b.ins().call(finish, &[]);
    let status = b.inst_results(call)[0];
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(body, &mut context)
        .map_err(|e| e.to_string())?;

    main_thread(
        &mut module,
        &mut shared,
        call_conv,
        body,
        runtime["lir_no_thread"],
    )?;

    let mut product = module.finish();
    stamp(&mut product);
    let bytes = product.emit().map_err(|e| e.to_string())?;
    Ok(Object { bytes })
}

/// `main`: runs `body` on a thread with a stack of a known size, so that deep
/// recursion stops the same way on every system.
fn main_thread(
    module: &mut ObjectModule,
    shared: &mut FunctionBuilderContext,
    call_conv: CallConv,
    body: FuncId,
    refused: FuncId,
) -> Result<(), String> {
    let int = |params: usize| {
        let mut s = signature(call_conv, params, 0);
        s.returns = vec![AbiParam::new(types::I32)];
        s
    };
    let mut import = |name: &str, params: usize| {
        module
            .declare_function(name, Linkage::Import, &int(params))
            .map_err(|e| e.to_string())
    };
    let init = import("pthread_attr_init", 1)?;
    let size = import("pthread_attr_setstacksize", 2)?;
    let create = import("pthread_create", 4)?;
    let join = import("pthread_join", 2)?;

    let mut s = Signature::new(call_conv);
    s.params = vec![AbiParam::new(types::I32), AbiParam::new(types::I64)];
    s.returns = vec![AbiParam::new(types::I32)];
    let main = module
        .declare_function("main", Linkage::Export, &s)
        .map_err(|e| e.to_string())?;
    let mut context = module.make_context();
    context.func.signature = s;
    let mut b = FunctionBuilder::new(&mut context.func, shared);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let slot = |b: &mut FunctionBuilder<'_>, bytes| {
        let slot =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, bytes, 4));
        b.ins().stack_addr(types::I64, slot, 0)
    };
    // No system's `pthread_attr_t` is larger.
    let attr = slot(&mut b, 128);
    let thread = slot(&mut b, 8);
    let ended = slot(&mut b, 8);
    let call = |module: &mut ObjectModule, b: &mut FunctionBuilder<'_>, id, args: &[Value]| {
        let local = module.declare_func_in_func(id, b.func);
        let inst = b.ins().call(local, args);
        b.inst_results(inst).first().copied()
    };
    let stack = b.ins().iconst(types::I64, STACK);
    let zero = b.ins().iconst(types::I64, 0);
    call(module, &mut b, init, &[attr]);
    call(module, &mut b, size, &[attr, stack]);
    let code = module.declare_func_in_func(body, b.func);
    let code = b.ins().func_addr(types::I64, code);
    let failed = call(module, &mut b, create, &[thread, attr, code, zero]);
    let (stop, run) = (b.create_block(), b.create_block());
    let failed = failed.ok_or("`pthread_create` returns nothing")?;
    b.ins().brif(failed, stop, &[], run, &[]);
    b.switch_to_block(stop);
    call(module, &mut b, refused, &[]);
    b.ins().jump(run, &[]);
    b.switch_to_block(run);
    let thread = b.ins().load(types::I64, MemFlags::trusted(), thread, 0);
    call(module, &mut b, join, &[thread, ended]);
    let status = b.ins().load(types::I32, MemFlags::trusted(), ended, 0);
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(main, &mut context)
        .map_err(|e| e.to_string())
}

/// Says which system the object is for, where the linker asks.
fn stamp(product: &mut cranelift_object::ObjectProduct) {
    if cfg!(target_os = "macos") {
        // Without it the linker does not know what the object is for.
        let mut version = object::write::MachOBuildVersion::default();
        version.platform = object::macho::PLATFORM_MACOS;
        version.minos = 11 << 16;
        version.sdk = 11 << 16;
        product.object.set_macho_build_version(version);
    }
}

fn successors(block: &lunitte_ir::ir::Block) -> impl Iterator<Item = u32> {
    let (a, b) = match block.end {
        Term::Jump(to) => (Some(to), None),
        Term::Branch(_, a, b) => (Some(a), Some(b)),
        _ => (None, None),
    };
    [a, b, block.pad].into_iter().flatten()
}

/// For each block, the references read after it by some path, and those a
/// trap inside it would need.
fn live_out(f: &Function) -> Vec<(BTreeSet<Reg>, BTreeSet<Reg>)> {
    let is_ref = |r: &Reg| f.refs[*r as usize];
    let mut live_in = vec![BTreeSet::new(); f.blocks.len()];
    let mut out = vec![(BTreeSet::new(), BTreeSet::new()); f.blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (at, block) in f.blocks.iter().enumerate().rev() {
            let mut live: BTreeSet<Reg> = successors(block)
                .flat_map(|s| live_in[s as usize].iter().copied())
                .collect();
            let pad = block.pad.map(|p| live_in[p as usize].clone());
            let pad: BTreeSet<Reg> = pad.unwrap_or_default();
            out[at] = (live.clone(), pad.clone());
            match &block.end {
                Term::Return(values) => live.extend(values.iter().copied().filter(is_ref)),
                Term::Branch(c, ..) => live.extend([*c].into_iter().filter(is_ref)),
                _ => {}
            }
            for inst in block.code.iter().rev() {
                for w in inst.writes() {
                    live.remove(&w);
                }
                live.extend(inst.reads().into_iter().filter(is_ref));
                live.extend(&pad);
            }
            if live != live_in[at] {
                live_in[at] = live;
                changed = true;
            }
        }
    }
    out
}

/// Above this many registers, a frame may be too large for the count of calls
/// to keep the stack within bounds.
const LARGE_FRAME: usize = 256;

struct Code<'a, 'b> {
    program: &'a Program,
    f: &'a Function,
    /// Whether this is where the program starts.
    entry: bool,
    b: FunctionBuilder<'b>,
    module: &'a mut ObjectModule,
    runtime: &'a HashMap<&'static str, FuncId>,
    functions: &'a [(FuncId, Signature)],
    refs: HashMap<FuncId, FuncRef>,
    vars: Vec<Variable>,
    /// The data holding the address of the cells.
    cells: DataId,
    /// That address, in this function.
    table: Option<Variable>,
    /// Where the heap is now, in functions that look at it.
    base: Option<Variable>,
    /// Where a trap in the current block goes.
    pad: Option<cranelift_codegen::ir::Block>,
}

impl Code<'_, '_> {
    fn int(&mut self, v: i64) -> Value {
        self.b.ins().iconst(types::I64, v)
    }

    fn call(&mut self, id: FuncId, args: &[Value]) -> Vec<Value> {
        let module = &mut *self.module;
        let func = &mut *self.b.func;
        let local = *self
            .refs
            .entry(id)
            .or_insert_with(|| module.declare_func_in_func(id, func));
        let inst = self.b.ins().call(local, args);
        self.b.inst_results(inst).to_vec()
    }

    fn rt(&mut self, name: &str, args: &[Value]) -> Value {
        let id = self.runtime[name];
        match self.call(id, args).first() {
            Some(v) => *v,
            None => self.int(0),
        }
    }

    fn cell(&mut self, at: i32) -> Value {
        let table = self.b.use_var(self.table.unwrap_or(self.vars[0]));
        self.b
            .ins()
            .load(types::I64, MemFlags::trusted(), table, at * 8)
    }

    fn set_cell(&mut self, at: i32, value: Value) {
        let table = self.b.use_var(self.table.unwrap_or(self.vars[0]));
        self.b
            .ins()
            .store(MemFlags::trusted(), value, table, at * 8);
    }

    fn get(&mut self, r: Reg) -> Value {
        self.b.use_var(self.vars[r as usize])
    }

    fn set(&mut self, r: Reg, v: Value) {
        self.b.def_var(self.vars[r as usize], v);
    }

    /// Stops the program when `bad` holds.
    fn check(&mut self, bad: Value, site: u32, trap: i64, index: Option<Value>) {
        let (failed, good) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(bad, failed, &[], good, &[]);
        self.b.set_cold_block(failed);
        self.b.switch_to_block(failed);
        self.fail(site, trap, index);
        self.b.switch_to_block(good);
    }

    /// Ends the block with a trap.
    fn fail(&mut self, site: u32, trap: i64, index: Option<Value>) {
        let site = self.int(i64::from(site));
        self.stop(site, trap, index);
    }

    fn stop(&mut self, site: Value, trap: i64, index: Option<Value>) {
        let trap = self.int(trap);
        let index = index.unwrap_or(trap);
        if !self.program.unwinds {
            // The runtime does not return from it.
            self.rt("lir_trap", &[site, trap, index]);
            self.dead();
            return;
        }
        self.rt("lir_raise", &[site, trap, index]);
        self.escape();
    }

    fn dead(&mut self) {
        self.rt("abort", &[]);
        self.b
            .ins()
            .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
    }

    /// Goes to the pending `defer`s, or leaves the function.
    fn escape(&mut self) {
        if let Some(pad) = self.pad {
            let zero = self.int(0);
            self.set_cell(RAISED, zero);
            self.b.ins().jump(pad, &[]);
        } else {
            self.leave();
        }
    }

    /// Returns to a caller that sees the trap is still going up.
    fn leave(&mut self) {
        let zero = self.int(0);
        let values = vec![zero; self.f.returns as usize];
        self.b.ins().return_(&values);
    }

    /// After a call: goes on unless the callee was left by a trap.
    fn check_raised(&mut self) {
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
    fn moved(&mut self) {
        if let Some(base) = self.base {
            let now = self.cell(BASE);
            self.b.def_var(base, now);
        }
    }

    /// The address of word `word` of the object `object`, header included.
    fn address(&mut self, object: Value, word: u32) -> (Value, i32) {
        let base = self.b.use_var(self.base.unwrap_or(self.vars[0]));
        let offset = self.b.ins().ishl_imm(object, 3);
        (self.b.ins().iadd(base, offset), word as i32 * 8)
    }

    fn load(&mut self, object: Value, word: u32) -> Value {
        let (at, offset) = self.address(object, word);
        self.b
            .ins()
            .load(types::I64, MemFlags::trusted(), at, offset)
    }

    /// The number of the layout of the object, from its header.
    fn layout(&mut self, object: Value) -> Value {
        let header = self.load(object, 0);
        let low = self.b.ins().ireduce(types::I32, header);
        self.b.ins().band_imm(low, (1 << COUNT_SHIFT) - 1)
    }

    fn store(&mut self, object: Value, word: u32, value: Value) {
        let (at, offset) = self.address(object, word);
        self.b.ins().store(MemFlags::trusted(), value, at, offset);
    }

    /// Puts `roots` where the collector finds them, and may change them.
    fn save(&mut self, roots: &BTreeSet<Reg>) {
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
    fn root(&mut self, n: Value) -> Value {
        let roots = self.cell(ROOTS);
        let offset = self.b.ins().ishl_imm(n, 3);
        self.b.ins().iadd(roots, offset)
    }

    fn restore(&mut self, roots: &BTreeSet<Reg>) {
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
    fn reserve(&mut self, need: Value, roots: &BTreeSet<Reg>) {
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
    fn element(&mut self, list: Value, index: Value, site: u32) -> (Value, Value) {
        let len = self.load(list, 1);
        let outside = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
        self.check(outside, site, BOUNDS, Some(index));
        (self.load(list, 2), len)
    }

    /// Loads element `index` of the list whose buffer is `data`.
    fn read_element(&mut self, bytes: bool, dsts: &[Reg], data: Value, index: Value) {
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

    fn narrow(&mut self, v: Value, t: IntTy) -> Value {
        let spare = i64::from(64 - t.bits);
        if spare == 0 {
            return v;
        }
        let up = self.b.ins().ishl_imm(v, spare);
        if t.signed {
            self.b.ins().sshr_imm(up, spare)
        } else {
            self.b.ins().ushr_imm(up, spare)
        }
    }

    fn binary(&mut self, op: BinOp, t: IntTy, x: Value, y: Value, site: u32) -> Value {
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                // An unsigned sum wrapped if it came out below a term, and
                // the machine compares and branches in one go.
                if op == BinOp::Add && !t.signed && t.bits == 64 {
                    let r = self.b.ins().iadd(x, y);
                    let wrapped = self.b.ins().icmp(IntCC::UnsignedLessThan, r, x);
                    self.check(wrapped, site, OVERFLOW, None);
                    return r;
                }
                let ins = self.b.ins();
                let (r, overflow) = match (op, t.signed) {
                    (BinOp::Add, true) => ins.sadd_overflow(x, y),
                    (BinOp::Add, false) => ins.uadd_overflow(x, y),
                    (BinOp::Sub, true) => ins.ssub_overflow(x, y),
                    (BinOp::Sub, false) => ins.usub_overflow(x, y),
                    (_, true) => ins.smul_overflow(x, y),
                    (_, false) => ins.umul_overflow(x, y),
                };
                self.check(overflow, site, OVERFLOW, None);
                // A 64-bit result that did not overflow fits.
                if t.bits < 64 {
                    let cut = self.narrow(r, t);
                    let outside = self.b.ins().icmp(IntCC::NotEqual, cut, r);
                    self.check(outside, site, OVERFLOW, None);
                }
                r
            }
            BinOp::Div | BinOp::Rem => {
                let zero = self.b.ins().icmp_imm(IntCC::Equal, y, 0);
                self.check(zero, site, DIVISION, None);
                if !t.signed {
                    return if op == BinOp::Div {
                        self.b.ins().udiv(x, y)
                    } else {
                        self.b.ins().urem(x, y)
                    };
                }
                let minus_one = self.b.ins().icmp_imm(IntCC::Equal, y, -1);
                if op == BinOp::Rem {
                    // `x % -1` is 0, and the machine may trap on `MIN % -1`.
                    let one = self.int(1);
                    let safe = self.b.ins().select(minus_one, one, y);
                    return self.b.ins().srem(x, safe);
                }
                let smallest = self.b.ins().icmp_imm(IntCC::Equal, x, i64::MIN);
                let over = self.b.ins().band(minus_one, smallest);
                self.check(over, site, OVERFLOW, None);
                let r = self.b.ins().sdiv(x, y);
                let cut = self.narrow(r, t);
                let outside = self.b.ins().icmp(IntCC::NotEqual, cut, r);
                self.check(outside, site, OVERFLOW, None);
                r
            }
            BinOp::And => self.b.ins().band(x, y),
            BinOp::Or => self.b.ins().bor(x, y),
            BinOp::Xor => {
                let r = self.b.ins().bxor(x, y);
                self.narrow(r, t)
            }
            BinOp::Shl | BinOp::Shr => {
                let wide =
                    self.b
                        .ins()
                        .icmp_imm(IntCC::UnsignedGreaterThanOrEqual, y, i64::from(t.bits));
                self.check(wide, site, SHIFT, None);
                if op == BinOp::Shl {
                    let r = self.b.ins().ishl(x, y);
                    self.narrow(r, t)
                } else if t.signed {
                    self.b.ins().sshr(x, y)
                } else {
                    self.b.ins().ushr(x, y)
                }
            }
        }
    }

    /// Whether a value of `from` does not fit `to`.
    fn unfit(&mut self, v: Value, from: IntTy, to: IntTy) -> Value {
        if to.bits == 64 {
            return if to.signed == from.signed || (to.signed && from.bits < 64) {
                self.b.ins().iconst(types::I8, 0)
            } else {
                self.b.ins().icmp_imm(IntCC::SignedLessThan, v, 0)
            };
        }
        let cut = self.narrow(v, to);
        let changed = self.b.ins().icmp(IntCC::NotEqual, cut, v);
        if from.signed == to.signed || from.bits < 64 {
            return changed;
        }
        // The high bit of a 64-bit word means different things on each side.
        let high = self.b.ins().icmp_imm(IntCC::SignedLessThan, v, 0);
        self.b.ins().bor(changed, high)
    }

    /// Runs a file operation, makes room, and takes its results.
    fn io(&mut self, dsts: &[Reg], op: Native, args: &[Reg], site: u32, roots: &BTreeSet<Reg>) {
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

    fn as_float(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(types::F64, MemFlags::new(), v)
    }

    fn as_word(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(types::I64, MemFlags::new(), v)
    }

    fn float(&mut self, op: FloatOp, x: Value, y: Value) -> Value {
        if op == FloatOp::Rem {
            return self.rt("lir_frem", &[x, y]);
        }
        let (x, y) = (self.as_float(x), self.as_float(y));
        let r = match op {
            FloatOp::Add => self.b.ins().fadd(x, y),
            FloatOp::Sub => self.b.ins().fsub(x, y),
            FloatOp::Mul => self.b.ins().fmul(x, y),
            FloatOp::Div | FloatOp::Rem => self.b.ins().fdiv(x, y),
            FloatOp::Cmp(cmp) => {
                let code = match cmp {
                    CmpOp::Eq => FloatCC::Equal,
                    CmpOp::Ne => FloatCC::NotEqual,
                    CmpOp::Lt => FloatCC::LessThan,
                    CmpOp::Le => FloatCC::LessThanOrEqual,
                    CmpOp::Gt => FloatCC::GreaterThan,
                    CmpOp::Ge => FloatCC::GreaterThanOrEqual,
                };
                let r = self.b.ins().fcmp(code, x, y);
                return self.b.ins().uextend(types::I64, r);
            }
        };
        self.as_word(r)
    }

    fn convert(&mut self, how: Convert, v: Value, site: u32) -> Value {
        match how {
            Convert::FromInt { signed } => {
                let r = if signed {
                    self.b.ins().fcvt_from_sint(types::F64, v)
                } else {
                    self.b.ins().fcvt_from_uint(types::F64, v)
                };
                self.as_word(r)
            }
            Convert::Round => {
                let wide = self.as_float(v);
                let narrow = self.b.ins().fdemote(types::F32, wide);
                let r = self.b.ins().fpromote(types::F64, narrow);
                self.as_word(r)
            }
            Convert::ToInt(to) => {
                let v = self.as_float(v);
                let whole = self.b.ins().trunc(v);
                let (low, high) = to.float_bounds();
                let low = self.b.ins().f64const(low);
                let high = self.b.ins().f64const(high);
                // True also for a NaN.
                let under = self.b.ins().fcmp(FloatCC::UnorderedOrLessThan, whole, low);
                let over = self
                    .b
                    .ins()
                    .fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, whole, high);
                let bad = self.b.ins().bor(under, over);
                self.check(bad, site, FIT, None);
                if to.signed {
                    self.b.ins().fcvt_to_sint(types::I64, whole)
                } else {
                    self.b.ins().fcvt_to_uint(types::I64, whole)
                }
            }
        }
    }

    fn function(&mut self) {
        let f = self.f;
        let blocks: Vec<_> = f.blocks.iter().map(|_| self.b.create_block()).collect();
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        for _ in &f.refs {
            let var = self.b.declare_var(types::I64);
            self.vars.push(var);
        }
        let params = self.b.block_params(entry).to_vec();
        let zero = self.int(0);
        for r in 0..f.refs.len() {
            let v = if r < f.params as usize {
                params[r + 2]
            } else {
                zero
            };
            self.set(r as Reg, v);
        }
        let depth = params[0];
        let deep = self
            .b
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, depth, MAX_FRAMES as i64);
        let (failed, good) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(deep, failed, &[], good, &[]);
        self.b.set_cold_block(failed);
        self.b.switch_to_block(failed);
        if self.program.unwinds {
            // Room for the `defer`s of a stack that overflowed.
            let trapped = self.rt("lir_trapped", &[]);
            let spare = self.b.ins().imul_imm(trapped, 64);
            let limit = self.b.ins().iadd_imm(spare, MAX_FRAMES as i64);
            let over = self
                .b
                .ins()
                .icmp(IntCC::SignedGreaterThanOrEqual, depth, limit);
            let stop = self.b.create_block();
            self.b.ins().brif(over, stop, &[], good, &[]);
            self.b.switch_to_block(stop);
        }
        self.pad = None;
        self.stop(params[1], DEPTH, None);
        self.b.switch_to_block(good);
        // The count of calls covers small frames. A large one looks at how
        // much stack is left, and so does `main`, where it starts.
        if f.refs.len() > LARGE_FRAME || self.entry {
            let sp = self.b.ins().get_stack_pointer(types::I64);
            let out = self.rt("lir_deep", &[sp]);
            let (stop, good) = (self.b.create_block(), self.b.create_block());
            self.b.set_cold_block(stop);
            self.b.ins().brif(out, stop, &[], good, &[]);
            self.b.switch_to_block(stop);
            self.stop(params[1], DEPTH, None);
            self.b.switch_to_block(good);
        }
        let looks = f.blocks.iter().flat_map(|b| &b.code).any(|i| {
            matches!(
                i,
                Inst::Load(..)
                    | Inst::Store(..)
                    | Inst::Len(..)
                    | Inst::Get { .. }
                    | Inst::Each { .. }
                    | Inst::Open(..)
                    | Inst::Set { .. }
                    | Inst::Push(..)
                    | Inst::Virtual { .. }
            )
        });
        // A function of plain numbers never looks at the runtime's cells.
        if looks || self.program.unwinds || f.refs.contains(&true) {
            let table = self.b.declare_var(types::I64);
            let slot = self.module.declare_data_in_func(self.cells, self.b.func);
            let slot = self.b.ins().symbol_value(types::I64, slot);
            let found = self.b.ins().load(types::I64, MemFlags::trusted(), slot, 0);
            self.b.def_var(table, found);
            self.table = Some(table);
        }
        if looks {
            let base = self.b.declare_var(types::I64);
            self.base = Some(base);
            self.moved();
        }
        self.b.ins().jump(blocks[0], &[]);
        let deeper = |code: &mut Self| code.b.ins().iadd_imm(depth, 1);

        let after = live_out(f);
        for (at, block) in f.blocks.iter().enumerate() {
            self.b.switch_to_block(blocks[at]);
            // The references live after each instruction, found backwards.
            self.pad = block.pad.map(|p| blocks[p as usize]);
            let (mut live, pad) = after[at].clone();
            match &block.end {
                Term::Return(values) => {
                    live.extend(values.iter().copied().filter(|r| f.refs[*r as usize]));
                }
                Term::Branch(c, ..) if f.refs[*c as usize] => {
                    live.insert(*c);
                }
                _ => {}
            }
            let mut needed = vec![BTreeSet::new(); block.code.len()];
            for (n, inst) in block.code.iter().enumerate().rev() {
                needed[n].clone_from(&live);
                for w in inst.writes() {
                    needed[n].remove(&w);
                    live.remove(&w);
                }
                live.extend(inst.reads().into_iter().filter(|r| f.refs[*r as usize]));
                live.extend(&pad);
                needed[n].extend(&pad);
            }
            for (inst, mut roots) in block.code.iter().zip(needed) {
                // An allocation also needs what it is about to read.
                if matches!(inst, Inst::Clone(..) | Inst::Push(..)) {
                    roots.extend(inst.reads().into_iter().filter(|r| f.refs[*r as usize]));
                }
                self.instruction(inst, &roots, &deeper);
            }
            match &block.end {
                Term::Jump(to) => {
                    self.b.ins().jump(blocks[*to as usize], &[]);
                }
                Term::Branch(c, yes, no) => {
                    let c = self.get(*c);
                    let (yes, no) = (blocks[*yes as usize], blocks[*no as usize]);
                    self.b.ins().brif(c, yes, &[], no, &[]);
                }
                Term::Return(values) => {
                    let values: Vec<_> = values.iter().map(|r| self.get(*r)).collect();
                    self.b.ins().return_(&values);
                }
                Term::Unreachable(site) => self.fail(*site, UNREACHABLE, None),
                Term::Unwind => {
                    let one = self.int(1);
                    self.set_cell(RAISED, one);
                    self.leave();
                }
            }
        }
    }

    fn instruction(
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
    fn push(&mut self, list: Reg, srcs: &[Reg], roots: &BTreeSet<Reg>) {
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
    fn put(&mut self, bytes: bool, data: Value, index: Value, srcs: &[Reg]) {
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
    fn virtual_call(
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
        for (d, v) in dsts.iter().zip(results) {
            self.set(*d, v);
        }
        self.moved();
    }
}
