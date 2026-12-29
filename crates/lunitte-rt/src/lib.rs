//! The runtime of a compiled program. The generated `main` owns the control
//! flow and calls in here; nothing here calls back, so integers are all that
//! cross the boundary and no `unsafe` block is needed.

mod payload;

pub use payload::{Source, decode, encode, fingerprint};

use lunitte_host_native::NativeHost;
use lunitte_vm::{Machine, Module, RunError};
use std::cell::RefCell;

struct State {
    machine: Machine<'static>,
    sources: Vec<Source>,
}

thread_local! {
    static DATA: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static COMPILED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

macro_rules! export {
    ($($(#[$doc:meta])* fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)? $body:block)*) => {$(
        $(#[$doc])*
        // The symbol is prefixed, so it cannot clash with one of the system's.
        #[allow(unsafe_code)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($arg: $ty),*) $(-> $ret)? $body
    )*};
}

mod ir;

fn with<T>(default: T, run: impl FnOnce(&mut Machine<'static>) -> T) -> T {
    STATE.with_borrow_mut(|s| s.as_mut().map_or(default, |s| run(&mut s.machine)))
}

fn index(at: i64) -> usize {
    usize::try_from(at).unwrap_or(usize::MAX)
}

fn small(at: i64) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

export! {
    /// The next `len` bytes of the program's sources, little end first.
    fn lrt_data(word: i64, len: i64) {
        let bytes = word.to_le_bytes();
        DATA.with_borrow_mut(|d| d.extend(&bytes[..index(len).min(8)]));
    }

    /// Compiles the sources again and gets ready to run `main`. Returns the
    /// exit status when there is nothing to run, or -1.
    fn lrt_start(expected: i64) -> i64 {
        match start(expected.cast_unsigned()) {
            Ok(state) => {
                STATE.set(Some(state));
                -1
            }
            Err(message) => {
                eprintln!("error: {message}");
                2
            }
        }
    }

    /// Whether the program has the function `lrt_compiled` was told about.
    fn lrt_compiled(function: i64) {
        COMPILED.with_borrow_mut(|c| {
            c.resize(c.len().max(index(function) + 1), false);
            c[index(function)] = true;
        });
    }

    /// Runs until a compiled function is wanted, and returns it, or -1 when the
    /// program ended.
    fn lrt_resume() -> i64 {
        with(-1, |m| m.resume().map_or(-1, i64::from))
    }

    fn lrt_scalar(from_top: i64) -> i64 {
        with(0, |m| m.scalar(index(from_top)))
    }

    fn lrt_bytes_at(from_top: i64) -> i64 {
        with(0, |m| i64::try_from(m.bytes(index(from_top)).0).unwrap_or(0))
    }

    fn lrt_bytes_len(from_top: i64) -> i64 {
        with(0, |m| i64::try_from(m.bytes(index(from_top)).1).unwrap_or(0))
    }

    fn lrt_item(code: i64, bits: i64) {
        with((), |m| m.item(small(code), bits));
    }

    /// Writes what `lrt_item` was given. 1 if that failed.
    fn lrt_emit(tuple: i64) -> i64 {
        with(1, |m| i64::from(!m.emit(tuple != 0)))
    }

    fn lrt_returned(args: i64, code: i64, bits: i64) {
        with((), |m| m.returned(index(args), small(code), bits));
    }

    fn lrt_depth() -> i64 {
        with(0, |m| i64::try_from(m.depth()).unwrap_or(i64::MAX))
    }

    fn lrt_fault(function: i64, pc: i64, at: i64, a: i64, bt: i64, b: i64) {
        with((), |m| m.fault(small(function), index(pc), (small(at), a), (small(bt), b)));
    }

    fn lrt_unwind() {
        with((), Machine::unwind);
    }

    /// Reports how the program ended and gives the process's exit status.
    fn lrt_finish() -> i64 {
        STATE.take().map_or(2, finish)
    }
}

fn start(expected: u64) -> Result<State, String> {
    let sources = DATA.with_borrow(|d| decode(d))?;
    let module: &'static Module = Box::leak(Box::new(load(&sources)?));
    if fingerprint(module) != expected {
        return Err(
            "this program was built with another version of the runtime; build it again".to_owned(),
        );
    }
    let host = Box::leak(Box::new(NativeHost::new()));
    let out = Box::leak(Box::new(std::io::BufWriter::new(std::io::stdout())));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let machine = Machine::new(module, COMPILED.take(), host, &args, out).map_err(|e| {
        // `main` has not started: it can only be what it was given.
        match e {
            RunError::Usage(message) => message,
            other => format!("{other:?}"),
        }
    })?;
    Ok(State { machine, sources })
}

/// The same steps `lunitte run` takes, over the sources built into the program.
fn load(sources: &[Source]) -> Result<Module, String> {
    let Some(first) = sources.first() else {
        return Err("the program has no sources".to_owned());
    };
    let parse = |source: &str| {
        let tokens = lunitte_syntax::lex(source).map_err(|e| e.message.clone())?;
        lunitte_syntax::parse(&tokens).map_err(|e| e.message.clone())
    };
    let program = lunitte_syntax::link(parse(&first.text)?, &first.module, &mut |module| {
        let found = sources.iter().find(|s| s.module == module);
        Ok(found.map(|s| s.text.clone()))
    })
    .map_err(|e| e.message)?;
    let facts = lunitte_typecheck::analyze(&program)
        .map_err(|d| d.first().map_or_else(String::new, |d| d.error.to_string()))?;
    lunitte_vm::compile(&program, &facts).map_err(|e| e.message)
}

fn finish(state: State) -> i64 {
    // What the program emitted comes before how it ended.
    let (result, flushed) = state.machine.finish();
    match result {
        Ok(()) if flushed.is_ok() => 0,
        Ok(()) => 2,
        Err(RunError::Usage(message)) => {
            eprintln!("error: {message}");
            2
        }
        Err(RunError::Uncaught(error)) => {
            eprintln!("error: `main` failed with {error}");
            1
        }
        Err(RunError::Trap {
            message,
            module,
            span,
        }) => {
            // The root file's sources carry no label.
            let file = state
                .sources
                .iter()
                .enumerate()
                .find(|(i, s)| {
                    if module.is_empty() {
                        *i == 0
                    } else {
                        s.module.join("::") == module
                    }
                })
                .map(|p| p.1);
            let place = match (file, span) {
                (Some(f), Some(span)) => payload::place(f, span.start),
                _ => String::new(),
            };
            eprintln!("{place} runtime error: {message}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_only_unsafe_is_the_export_attribute() {
        let sources = [
            include_str!("lib.rs"),
            include_str!("payload.rs"),
            include_str!("ir.rs"),
        ];
        // Built in two parts so this test does not find itself.
        let word = ["un", "safe"].concat();
        for text in sources {
            // No block, function, `extern` or `impl`.
            assert_eq!(text.matches(&format!("{word} ")).count(), 0);
            let attribute = format!("{word}(no_mangle)");
            let uses = text.matches(&format!("{word}(")).count();
            assert_eq!(uses, text.matches(&attribute).count());
        }
    }
}
