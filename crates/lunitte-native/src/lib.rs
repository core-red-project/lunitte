//! Compiles a program for this machine: every function of the typed IR becomes
//! machine code, through Cranelift ([`mod@object`]) or through LLVM ([`llvm`]). Objects are read and written where they are;
//! the runtime allocates, collects, shows and traps. The object defines `main`
//! and the runtime never calls into it, so linking the two needs no `unsafe`.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). A new instruction goes in both backends and in the interpreter.

// Small indices become machine immediates; one arm per instruction.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names
)]

mod instruction;
mod llvm;
mod memory;
mod numeric;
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

pub use llvm::llvm;

/// An object file made by the Cranelift backend.
pub struct Object {
    /// The bytes.
    pub bytes: Vec<u8>,
}

/// What the object imports: name, parameters, whether it returns. All `i64`.
/// The cells of the runtime, numbered as `lunitte-rt` does.
const BASE: i32 = 0;
const RAISED: i32 = 1;
const ROOTS: i32 = 2;
const TOP: i32 = 3;
const FIT_ROOTS: i32 = 4;
/// How many calls the trace of a program has room for: the deepest, and the
/// `defer`s of a stack that overflowed.
const TRACE: usize = MAX_FRAMES + 64;
/// The stack of the thread the program runs on.
const STACK: i64 = 64 << 20;

const RUNTIME: [(&str, usize, bool); 41] = [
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
    ("lir_scan", 3, true),
    ("lir_overflowed", 0, true),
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
    ("lir_called", 1, false),
    // Only `--release` calls these.
    ("lir_from", 1, false),
    ("lir_called_at", 2, false),
    ("lir_throw", 3, false),
    ("lir_io_throw", 1, false),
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

    // The site each call that goes deeper was itself made from.
    let trace = module
        .declare_data("lun_trace", Linkage::Local, true, false)
        .map_err(|e| e.to_string())?;
    let mut zeroed = DataDescription::new();
    zeroed.define_zeroinit(TRACE * 4);
    zeroed.set_align(4);
    module
        .define_data(trace, &zeroed)
        .map_err(|e| e.to_string())?;

    let mut shared = FunctionBuilderContext::new();
    let walk = walk(
        &mut module,
        &mut shared,
        call_conv,
        trace,
        runtime["lir_called"],
    )?;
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
            trace,
            walk,
            frame: None,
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

/// For each instruction of each block, the references a collection inside it
/// must keep: those read after it, and those a trap would need.
fn roots(f: &Function) -> Vec<Vec<BTreeSet<Reg>>> {
    let is_ref = |r: &Reg| f.refs[*r as usize];
    f.blocks
        .iter()
        .zip(live_out(f))
        .map(|(block, (mut live, pad))| {
            match &block.end {
                Term::Return(values) => live.extend(values.iter().copied().filter(is_ref)),
                Term::Branch(c, ..) => live.extend([*c].into_iter().filter(is_ref)),
                _ => {}
            }
            let mut needed = vec![BTreeSet::new(); block.code.len()];
            for (n, inst) in block.code.iter().enumerate().rev() {
                needed[n].clone_from(&live);
                for w in inst.writes() {
                    needed[n].remove(&w);
                    live.remove(&w);
                }
                live.extend(inst.reads().into_iter().filter(is_ref));
                live.extend(&pad);
                needed[n].extend(&pad);
                // An allocation also needs what it is about to read.
                if matches!(inst, Inst::Clone(..) | Inst::Push(..)) {
                    needed[n].extend(inst.reads().into_iter().filter(is_ref));
                }
            }
            needed
        })
        .collect()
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
    /// The data of the trace, and the function that hands it to the runtime.
    trace: DataId,
    walk: FuncId,
    /// How deep this call is and the site it was made from, for a trap.
    frame: Option<(Value, Value)>,
    /// Where the heap is now, in functions that look at it.
    base: Option<Variable>,
    /// Where a trap in the current block goes.
    pad: Option<cranelift_codegen::ir::Block>,
}

impl Code<'_, '_> {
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
        let (depth, from) = (params[0], params[1]);
        // Too deep a call is the trap of its caller.
        let caller = self.b.ins().iadd_imm(depth, -1);
        let written = self.int(-1);
        self.frame = Some((caller, written));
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
        self.frame = Some((depth, from));
        let calls = f
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .any(|i| matches!(i, Inst::Call { .. } | Inst::Virtual { .. }));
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
                    | Inst::Scan { .. }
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
        if calls {
            // A trap deeper down reads where this call was made from.
            let slot = self.module.declare_data_in_func(self.trace, self.b.func);
            let trace = self.b.ins().symbol_value(types::I64, slot);
            let offset = self.b.ins().ishl_imm(depth, 2);
            let at = self.b.ins().iadd(trace, offset);
            let from = self.b.ins().ireduce(types::I32, from);
            self.b.ins().store(MemFlags::trusted(), from, at, 0);
        }
        if looks {
            let base = self.b.declare_var(types::I64);
            self.base = Some(base);
            self.moved();
        }
        self.b.ins().jump(blocks[0], &[]);
        let deeper = |code: &mut Self| code.b.ins().iadd_imm(depth, 1);

        let roots = roots(f);
        for (at, block) in f.blocks.iter().enumerate() {
            self.b.switch_to_block(blocks[at]);
            self.pad = block.pad.map(|p| blocks[p as usize]);
            for (inst, roots) in block.code.iter().zip(&roots[at]) {
                self.instruction(inst, roots, &deeper);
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
}

/// `lun_walk(depth, from)`: hands the runtime the sites of the calls above the
/// function `depth` deep, the innermost first. That function was called at
/// `from`; a negative `from` says the trace has it already.
fn walk(
    module: &mut ObjectModule,
    shared: &mut FunctionBuilderContext,
    call_conv: CallConv,
    trace: DataId,
    called: FuncId,
) -> Result<FuncId, String> {
    let mut context = module.make_context();
    context.func.signature = signature(call_conv, 2, 0);
    let id = module
        .declare_function("lun_walk", Linkage::Local, &context.func.signature)
        .map_err(|e| e.to_string())?;
    let mut b = FunctionBuilder::new(&mut context.func, shared);
    let [entry, write, head, body, done] = std::array::from_fn(|_| b.create_block());
    b.append_block_params_for_function_params(entry);
    b.append_block_param(head, types::I64);
    b.switch_to_block(entry);
    let (depth, from) = (b.block_params(entry)[0], b.block_params(entry)[1]);
    let slot = module.declare_data_in_func(trace, b.func);
    let start = b.ins().symbol_value(types::I64, slot);
    let given = b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, from, 0);
    b.ins().brif(given, write, &[], head, &[depth.into()]);
    b.switch_to_block(write);
    let offset = b.ins().ishl_imm(depth, 2);
    let at = b.ins().iadd(start, offset);
    let short = b.ins().ireduce(types::I32, from);
    b.ins().store(MemFlags::trusted(), short, at, 0);
    b.ins().jump(head, &[depth.into()]);
    b.switch_to_block(head);
    let n = b.block_params(head)[0];
    let more = b.ins().icmp_imm(IntCC::SignedGreaterThan, n, 0);
    b.ins().brif(more, body, &[], done, &[]);
    b.switch_to_block(body);
    let offset = b.ins().ishl_imm(n, 2);
    let at = b.ins().iadd(start, offset);
    let site = b.ins().load(types::I32, MemFlags::trusted(), at, 0);
    let site = b.ins().sextend(types::I64, site);
    let called = module.declare_func_in_func(called, b.func);
    b.ins().call(called, &[site]);
    let next = b.ins().iadd_imm(n, -1);
    b.ins().jump(head, &[next.into()]);
    b.switch_to_block(done);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(id, &mut context)
        .map_err(|e| e.to_string())?;
    Ok(id)
}
