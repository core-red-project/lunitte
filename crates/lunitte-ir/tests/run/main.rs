//! Programs compiled and run over an in-memory filesystem.

mod files;
mod language;

use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Offset, OpenMode, ResourceId, ResourceStat,
};
use lunitte_host_memory::MemoryHost;
use lunitte_ir::files::Files;
use lunitte_ir::vm::Vm;
use lunitte_syntax::{Span, lex, parse};
use lunitte_typecheck::Facts;

/// How a run ended badly.
#[derive(Debug, PartialEq, Eq)]
enum RunError {
    /// `main` was not given what it asks for.
    Usage(String),
    /// `main` returned an error.
    Uncaught(String),
    Trap {
        message: String,
        span: Option<Span>,
    },
}

/// Lowers and runs `program`, collecting before every allocation if `stress`.
fn run(
    program: &lunitte_syntax::Program,
    facts: &Facts,
    host: Box<dyn HostAdapter>,
    args: &[String],
    stress: bool,
) -> (String, Result<(), RunError>) {
    let program = lunitte_ir::lower(program, facts).unwrap_or_else(|e| panic!("{}", e.message));
    let tables = program.tables();
    let files = Files::new(host, args.to_vec(), tables, program.formats.clone());
    let files = match files {
        Ok(files) => files,
        Err(message) => return (String::new(), Err(RunError::Usage(message))),
    };
    let mut out = Vec::new();
    let mut vm = Vm::new(&program, &mut out);
    vm.files(files);
    if stress {
        vm.stress();
    }
    let result = vm.run().map_err(|trap| {
        if trap.uncaught {
            RunError::Uncaught(trap.message)
        } else {
            let span = program.sites[trap.site as usize].span;
            RunError::Trap {
                message: trap.message,
                span,
            }
        }
    });
    (String::from_utf8_lossy(&out).into_owned(), result)
}

fn compiled(source: &str) -> (lunitte_syntax::Program, Facts) {
    let tokens = lex(source).unwrap_or_else(|e| panic!("{e}"));
    let program = parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let facts = lunitte_typecheck::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
    (program, facts)
}

/// Runs `source` over `host`, returning what it emitted.
fn execute(source: &str, host: &mut MemoryHost, args: &[&str]) -> (String, Result<(), RunError>) {
    let (program, facts) = compiled(source);
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let host = Box::new(std::mem::take(host));
    run(&program, &facts, host, &args, true)
}

/// [`execute`] collecting only when the heap is full, for large inputs.
fn execute_once(
    source: &str,
    host: &mut MemoryHost,
    args: &[&str],
) -> (String, Result<(), RunError>) {
    let (program, facts) = compiled(source);
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let host = Box::new(std::mem::take(host));
    run(&program, &facts, host, &args, false)
}

fn emits(source: &str, expected: &[&str]) {
    let (out, result) = execute(source, &mut MemoryHost::new(), &[]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(out.lines().collect::<Vec<_>>(), expected);
}

fn traps(source: &str, expected: &str) {
    let (_, result) = execute(source, &mut MemoryHost::new(), &[]);
    let Err(RunError::Trap { message, span, .. }) = result else {
        panic!("expected a trap, got {result:?}");
    };
    assert!(message.contains(expected), "{message}");
    assert!(span.is_some());
}
