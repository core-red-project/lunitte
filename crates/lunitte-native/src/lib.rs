//! Compiles a program to an object file for this machine.
//!
//! Functions over integers, `bool`, byte strings and lists of those become
//! registers, machine arithmetic and plain memory. The rest runs in the runtime's
//! interpreter, which hands the calls to those functions back to `main`. The object defines `main` and the runtime never
//! calls into it, so linking the two needs no `unsafe` block.

pub mod ir;
mod scalar;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, FuncRef, InstBuilder, Signature, Value, types};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch};
use cranelift_module::{FuncId, Linkage, Module as _};
use cranelift_object::{ObjectBuilder, ObjectModule};
use lunitte_syntax::ast::Receiver;
use lunitte_vm::Module;
use lunitte_vm::bytecode::Scalar;
use std::collections::HashMap;

pub struct Object {
    pub bytes: Vec<u8>,
    /// Functions compiled to machine code, by name.
    pub native: Vec<String>,
}

/// What the object imports, from the runtime and from C: name, parameters,
/// whether it returns. All `i64`.
// shortcut: pointers are passed as `i64` too, so only 64-bit targets work.
const RUNTIME: [(&str, usize, bool); 17] = [
    ("realloc", 2, true),
    ("free", 1, false),
    ("abort", 0, false),
    ("lrt_bytes_at", 1, true),
    ("lrt_bytes_len", 1, true),
    ("lrt_item", 2, false),
    ("lrt_emit", 1, true),
    ("lrt_data", 2, false),
    ("lrt_compiled", 1, false),
    ("lrt_start", 1, true),
    ("lrt_resume", 0, true),
    ("lrt_scalar", 1, true),
    ("lrt_returned", 3, false),
    ("lrt_depth", 0, true),
    ("lrt_fault", 6, false),
    ("lrt_unwind", 0, false),
    ("lrt_finish", 0, true),
];

struct Gen<'a> {
    module: &'a Module,
    object: ObjectModule,
    runtime: HashMap<&'static str, FuncId>,
    /// The machine-code form of the functions that have one.
    scalar: Vec<Option<FuncId>>,
    call_conv: CallConv,
}

/// The object for `module`. `payload` is handed to the runtime at start, with
/// `fingerprint` to tell whether it compiles the same program from it.
pub fn object(module: &Module, payload: &[u8], fingerprint: u64) -> Result<Object, String> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("is_pic", "true"),
        // A struct may give back more than the return registers hold.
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
    let mut code = Gen {
        module,
        object: ObjectModule::new(builder),
        runtime: HashMap::new(),
        scalar: Vec::new(),
        call_conv,
    };
    for (name, params, returns) in RUNTIME {
        let signature = code.signature(params, usize::from(returns));
        let id = code.declare(name, Linkage::Import, &signature)?;
        code.runtime.insert(name, id);
    }

    let flows = scalar::analyze(module);
    for (at, flow) in flows.iter().enumerate() {
        let id = match flow {
            Some(_) => {
                // The call depth comes first; a failure flag comes back last.
                let signature = code.signature(registers(module, at) + 1, returns(module, at) + 1);
                Some(code.declare(&format!("lun_{at}"), Linkage::Local, &signature)?)
            }
            None => None,
        };
        code.scalar.push(id);
    }
    let mut native = Vec::new();
    for (at, flow) in flows.iter().enumerate() {
        if let (Some(flow), Some(id)) = (flow, code.scalar[at]) {
            code.scalar_function(at, id, flow)?;
            native.push(module.functions[at].name.clone());
        }
    }
    code.main(payload, fingerprint)?;

    let mut product = code.object.finish();
    stamp(&mut product);
    let bytes = product.emit().map_err(|e| e.to_string())?;
    Ok(Object { bytes, native })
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

/// How many registers a value of type `ty` takes.
fn width(module: &Module, ty: Scalar) -> usize {
    match ty {
        Scalar::Bytes => 2,
        Scalar::Struct(t) => module.types[t as usize].plain.as_ref().map_or(0, Vec::len),
        _ => 1,
    }
}

/// How many registers the parameters of a function take.
fn registers(module: &Module, at: usize) -> usize {
    module.functions[at]
        .scalar
        .as_ref()
        .map_or(0, |s| s.0.iter().map(|p| width(module, *p)).sum())
}

/// How many registers a function gives back: its result, and `self` when it may
/// have changed it.
fn returns(module: &Module, at: usize) -> usize {
    let f = &module.functions[at];
    let Some((params, ret)) = &f.scalar else {
        return 0;
    };
    let changed = params
        .first()
        .filter(|_| f.receiver == Some(Receiver::RefMut));
    width(module, *ret) + changed.map_or(0, |p| width(module, *p))
}

/// Whether the interpreter may call the compiled form of a function: structs
/// live in its heap, which compiled code does not read.
fn enters(params: &[Scalar], ret: Scalar) -> bool {
    !params
        .iter()
        .chain([&ret])
        .any(|t| matches!(t, Scalar::Struct(_)))
}

/// A function being built.
struct Body<'a, 'b> {
    b: FunctionBuilder<'a>,
    calls: &'b HashMap<FuncId, FuncRef>,
    runtime: &'b HashMap<&'static str, FuncId>,
}

impl Body<'_, '_> {
    fn int(&mut self, value: i64) -> Value {
        self.b.ins().iconst(types::I64, value)
    }

    fn index(&mut self, value: usize) -> Value {
        self.int(i64::try_from(value).unwrap_or(-1))
    }

    fn call(&mut self, id: FuncId, args: &[Value]) -> Vec<Value> {
        let inst = self.b.ins().call(self.calls[&id], args);
        self.b.inst_results(inst).to_vec()
    }

    fn rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        self.call(self.runtime[name], args).first().copied()
    }

    /// Continues in a new block when `condition` holds, else in another, which
    /// is returned to be filled.
    fn unless(&mut self, condition: Value) -> Block {
        let (then, other) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(condition, then, &[], other, &[]);
        self.b.switch_to_block(then);
        other
    }
}

impl Gen<'_> {
    fn signature(&self, params: usize, returns: usize) -> Signature {
        let mut s = Signature::new(self.call_conv);
        s.params = vec![AbiParam::new(types::I64); params];
        s.returns = vec![AbiParam::new(types::I64); returns];
        s
    }

    fn declare(&mut self, name: &str, linkage: Linkage, s: &Signature) -> Result<FuncId, String> {
        self.object
            .declare_function(name, linkage, s)
            .map_err(|e| e.to_string())
    }

    /// Builds the body of `id` and adds it to the object.
    fn define(
        &mut self,
        id: FuncId,
        signature: Signature,
        build: impl FnOnce(&mut Body<'_, '_>),
    ) -> Result<(), String> {
        let mut context = self.object.make_context();
        context.func.signature = signature;
        let mut calls = HashMap::new();
        for callee in self
            .runtime
            .values()
            .copied()
            .chain(self.scalar.iter().copied().flatten())
        {
            let local = self.object.declare_func_in_func(callee, &mut context.func);
            calls.insert(callee, local);
        }
        let mut shared = FunctionBuilderContext::new();
        let mut body = Body {
            b: FunctionBuilder::new(&mut context.func, &mut shared),
            calls: &calls,
            runtime: &self.runtime,
        };
        build(&mut body);
        body.b.seal_all_blocks();
        body.b.finalize();
        self.object
            .define_function(id, &mut context)
            .map_err(|e| format!("{e:?}"))
    }

    /// Loads the program, then calls each compiled function the runtime asks
    /// for until it ends.
    fn main(&mut self, payload: &[u8], fingerprint: u64) -> Result<(), String> {
        let mut signature = Signature::new(self.call_conv);
        signature.params = vec![AbiParam::new(types::I32), AbiParam::new(types::I64)];
        signature.returns = vec![AbiParam::new(types::I32)];
        let id = self.declare("main", Linkage::Export, &signature)?;
        let module = self.module;
        // Function, its code, its parameters, the type of the result.
        let compiled: Vec<(usize, FuncId, &[Scalar], u32)> = self
            .scalar
            .iter()
            .enumerate()
            .filter_map(|(at, id)| {
                let (params, ret) = module.functions[at].scalar.as_ref()?;
                // A `&mut self` method takes a struct, so it is left out too.
                enters(params, *ret).then_some((at, (*id)?, params.as_slice(), ret.code()))
            })
            .collect();
        self.define(id, signature, |body| {
            let entry = body.b.create_block();
            body.b.append_block_params_for_function_params(entry);
            body.b.switch_to_block(entry);
            for chunk in payload.chunks(8) {
                let mut word = [0; 8];
                word[..chunk.len()].copy_from_slice(chunk);
                let word = body.int(i64::from_le_bytes(word));
                let len = body.index(chunk.len());
                body.rt("lrt_data", &[word, len]);
            }
            for (at, ..) in &compiled {
                let at = body.index(*at);
                body.rt("lrt_compiled", &[at]);
            }
            let expected = body.int(fingerprint.cast_signed());
            let status = body.rt("lrt_start", &[expected]).unwrap_or(expected);
            let (again, done) = (body.b.create_block(), body.b.create_block());
            let ready = body.b.ins().icmp_imm(IntCC::Equal, status, -1);
            let failed = body.b.create_block();
            body.b.ins().brif(ready, again, &[], failed, &[]);
            body.b.switch_to_block(failed);
            let status = body.b.ins().ireduce(types::I32, status);
            body.b.ins().return_(&[status]);

            body.b.switch_to_block(again);
            let wanted = body.rt("lrt_resume", &[]).unwrap_or(expected);
            let mut switch = Switch::new();
            let arms: Vec<Block> = compiled.iter().map(|_| body.b.create_block()).collect();
            for ((at, ..), arm) in compiled.iter().zip(&arms) {
                switch.set_entry(*at as u128, *arm);
            }
            // -1: the program ended.
            switch.emit(&mut body.b, wanted, done);
            for ((_, callee, params, ret), arm) in compiled.iter().zip(&arms) {
                body.b.switch_to_block(*arm);
                let mut values: Vec<_> = body.rt("lrt_depth", &[]).into_iter().collect();
                values[0] = body.b.ins().iadd_imm(values[0], 1);
                for (n, param) in params.iter().enumerate() {
                    let from_top = body.index(params.len() - 1 - n);
                    if *param == Scalar::Bytes {
                        values.extend(body.rt("lrt_bytes_at", &[from_top]));
                        values.extend(body.rt("lrt_bytes_len", &[from_top]));
                    } else {
                        values.extend(body.rt("lrt_scalar", &[from_top]));
                    }
                }
                let results = body.call(*callee, &values);
                let ok = body.b.ins().icmp_imm(IntCC::Equal, results[1], 0);
                let trapped = body.unless(ok);
                let (args, ret) = (body.index(params.len()), body.int(i64::from(*ret)));
                body.rt("lrt_returned", &[args, ret, results[0]]);
                body.b.ins().jump(again, &[]);
                body.b.switch_to_block(trapped);
                body.rt("lrt_unwind", &[]);
                body.b.ins().jump(again, &[]);
            }
            body.b.switch_to_block(done);
            let status = body.rt("lrt_finish", &[]).unwrap_or(expected);
            let status = body.b.ins().ireduce(types::I32, status);
            body.b.ins().return_(&[status]);
        })
    }
}
