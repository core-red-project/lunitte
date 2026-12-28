//! Compiles checked Lunitte programs to bytecode and runs them.

pub mod bytecode;
mod codec;
mod compiler;
mod fuse;
mod native;
mod natives;
mod value;
mod vm;

pub use bytecode::Module;
pub use codec::UserCodecs;
pub use compiler::{CompileError, compile};
pub use native::{Machine, native_depth};
pub use value::{IntTy, Value};
pub use vm::RunError;

use lunitte_core::{CapSet, HostAdapter};
use std::io::Write;
use value::Obj;

/// Runs `main`, granting exactly what its `with` clause declares over `args`.
pub fn run(
    module: &Module,
    host: &mut dyn HostAdapter,
    args: &[String],
    out: &mut dyn Write,
) -> Result<(), RunError> {
    execute(module, host, args, out, false)
}

/// Like [`run`], collecting garbage before every instruction: any value the
/// collector cannot see is freed at once and reported.
pub fn run_stressed(
    module: &Module,
    host: &mut dyn HostAdapter,
    args: &[String],
    out: &mut dyn Write,
) -> Result<(), RunError> {
    execute(module, host, args, out, true)
}

fn execute(
    module: &Module,
    host: &mut dyn HostAdapter,
    args: &[String],
    out: &mut dyn Write,
    stress: bool,
) -> Result<(), RunError> {
    let (mut machine, main, values) = prepare(module, host, args, out, stress)?;
    machine.run(main, values)
}

/// A machine holding what `main` was granted, and what to call it with.
fn prepare<'a>(
    module: &'a Module,
    host: &'a mut dyn HostAdapter,
    args: &[String],
    out: &'a mut dyn Write,
    stress: bool,
) -> Result<(vm::Vm<'a>, u32, Vec<Value>), RunError> {
    let Some(main) = module.main else {
        return Err(RunError::Usage("there is no `fn main`".to_owned()));
    };
    let mut caps = CapSet::new();
    for (write, index) in &module.grants {
        let paths = match index {
            None => args,
            Some(i) => {
                let one = args.get(*i..=*i);
                one.ok_or_else(|| RunError::Usage(format!("`main` needs argument {}", i + 1)))?
            }
        };
        for path in paths {
            if *write {
                caps.grant_write(path);
            } else {
                caps.grant_read(path);
            }
        }
    }
    let takes_args = module.functions[main as usize].params > 0;
    let mut machine = vm::Vm::new(module, host, caps, out);
    if stress {
        machine.heap.stress();
    }
    let values = if takes_args {
        let paths = args.iter().map(|a| Value::string(a)).collect();
        vec![machine.alloc(Obj::Array(paths))]
    } else {
        Vec::new()
    };
    Ok((machine, main, values))
}
