//! Command-line entry point for the Lunitte language toolchain.

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, Value, inspect_with, quad_to_f64};
use lunitte_host_native::NativeHost;
use lunitte_syntax::{Item, Program, Span};
use lunitte_typecheck::Facts;
use lunitte_vm::RunError;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EXIT_INVALID: u8 = 1;
const EXIT_ERROR: u8 = 2;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        print_usage();
        return ExitCode::from(EXIT_ERROR);
    };

    match cmd.as_str() {
        "--version" | "-V" => {
            println!("lunitte {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "--help" | "-h" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "lex" => {
            let Some(path) = args.next() else {
                eprintln!("error: missing <file> argument");
                return ExitCode::from(EXIT_ERROR);
            };
            run_lex(&path)
        }
        "parse" => {
            let Some(path) = args.next() else {
                eprintln!("error: missing <file> argument");
                return ExitCode::from(EXIT_ERROR);
            };
            run_parse(&path)
        }
        "check" => {
            let Some(path) = args.next() else {
                eprintln!("error: missing <file> argument");
                return ExitCode::from(EXIT_ERROR);
            };
            run_check(&path)
        }
        "run" => {
            let Some(path) = args.next() else {
                eprintln!("error: usage: lunitte run <file> [args...]");
                return ExitCode::from(EXIT_ERROR);
            };
            run_program(&path, &args.collect::<Vec<_>>())
        }
        "inspect" => {
            let (Some(spec_path), Some(format_name), Some(target_path)) =
                (args.next(), args.next(), args.next())
            else {
                eprintln!("error: usage: lunitte inspect <spec-file> <format> <target-file>");
                return ExitCode::from(EXIT_ERROR);
            };
            run_inspect(&spec_path, &format_name, &target_path)
        }
        other => {
            eprintln!("error: unknown command `{other}`");
            print_usage();
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_lex(path: &str) -> ExitCode {
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return ExitCode::from(EXIT_ERROR);
    };

    match lunitte_syntax::lex(&source) {
        Ok(tokens) => {
            println!("ok: {path} ({} tokens)", tokens.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("lex error in `{path}`: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_parse(path: &str) -> ExitCode {
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return ExitCode::from(EXIT_ERROR);
    };

    let tokens = match lunitte_syntax::lex(&source) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("lex error in `{path}`: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    match lunitte_syntax::parse(&tokens) {
        Ok(program) => {
            println!("ok: {path} ({} top-level items)", program.items.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("parse error in `{path}`: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_check(path: &str) -> ExitCode {
    match load_checked(path) {
        Ok(_) => {
            println!("ok: {path} passed type, capability, and format checks");
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

/// `line:column` of a byte offset, both counted from 1.
fn position(source: &str, offset: usize) -> String {
    let before = &source.as_bytes()[..offset.min(source.len())];
    let line = before.split(|&b| b == b'\n').count();
    let start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let column = String::from_utf8_lossy(&before[start..]).chars().count() + 1;
    format!("{line}:{column}")
}

fn run_program(path: &str, args: &[String]) -> ExitCode {
    let (program, facts) = match load_checked(path) {
        Ok(found) => found,
        Err(code) => return code,
    };
    let module = match lunitte_vm::compile(&program, &facts) {
        Ok(module) => module,
        Err(err) => {
            let place = locate(path, &err.module, err.span);
            eprintln!("{place} error: {}", err.message);
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let mut host = NativeHost::new();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let result = lunitte_vm::run(&module, &mut host, args, &mut out);
    // What the program emitted comes before how it ended.
    let flushed = out.flush();
    match result {
        Ok(()) if flushed.is_ok() => ExitCode::SUCCESS,
        Ok(()) => ExitCode::from(EXIT_ERROR),
        Err(RunError::Usage(message)) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
        Err(RunError::Uncaught(error)) => {
            eprintln!("error: `main` failed with {error}");
            ExitCode::from(EXIT_INVALID)
        }
        Err(RunError::Trap {
            message,
            module,
            span,
        }) => {
            let place = locate(path, &module, span);
            eprintln!("{place} runtime error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// `file:line:column:` for a position in the root file or an imported module.
fn locate(root: &str, module: &str, span: Option<Span>) -> String {
    let file = if module.is_empty() {
        PathBuf::from(root)
    } else {
        module_path(root, module.split("::"))
    };
    // Read again only to report an error.
    let text = fs::read_to_string(&file).unwrap_or_default();
    let place = span.map_or_else(String::new, |s| format!("{}:", position(&text, s.start)));
    format!("{}:{place}", file.display())
}

/// `use a::b::C;` reads `a/b.lun` next to the root file.
fn module_path<'a>(root: &str, module: impl Iterator<Item = &'a str>) -> PathBuf {
    let mut file = Path::new(root)
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    file.extend(module);
    file.set_extension("lun");
    file
}

/// Reads, parses, and statically checks a source file.
fn load_checked(path: &str) -> Result<(Program, Facts), ExitCode> {
    let fail = ExitCode::from(EXIT_ERROR);
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return Err(fail);
    };
    let tokens = lunitte_syntax::lex(&source).map_err(|err| {
        let place = position(&source, err.span.start);
        eprintln!("{path}:{place}: lex error: {}", err.message);
        fail
    })?;
    let program = lunitte_syntax::parse(&tokens).map_err(|err| {
        let place = position(&source, err.span.start);
        eprintln!("{path}:{place}: parse error: {}", err.message);
        fail
    })?;
    let program = lunitte_syntax::link(program, &mut |module| {
        let file = module_path(path, module.iter().map(String::as_str));
        fs::read_to_string(&file).map_err(|err| format!("{}: {err}", file.display()))
    })
    .map_err(|err| {
        eprintln!("error in `{path}`: {err}");
        fail
    })?;
    let facts = lunitte_typecheck::analyze(&program).map_err(|diagnostics| {
        for d in diagnostics {
            let place = locate(path, &d.module, d.span);
            eprintln!("{place} type error: {}", d.error);
        }
        fail
    })?;
    Ok((program, facts))
}

fn run_inspect(spec_path: &str, format_name: &str, target_path: &str) -> ExitCode {
    let (program, facts) = match load_checked(spec_path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    // Compiled for the codecs the spec declares.
    let module = match lunitte_vm::compile(&program, &facts) {
        Ok(module) => module,
        Err(err) => {
            eprintln!("error in `{spec_path}`: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let codecs = lunitte_vm::UserCodecs::new(&module);
    let mut registry = FormatRegistry::new();
    for item in program.items {
        if let Item::Format(decl) = item {
            registry.register(decl);
        }
    }
    let Some(format_decl) = registry.get(format_name) else {
        eprintln!("error: format `{format_name}` not found in `{spec_path}`");
        return ExitCode::from(EXIT_ERROR);
    };

    let mut host = NativeHost::new();
    let mut caps = CapSet::new();
    caps.grant_read(target_path);

    let id = match host.open(target_path, OpenMode::ReadOnly, &caps) {
        Ok(id) => id,
        Err(err) => {
            eprintln!("i/o error opening `{target_path}`: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let report = BinarySession::new(&host, id)
        .map_err(Into::into)
        .and_then(|mut session| {
            inspect_with(&mut host, &mut session, format_decl, &registry, &codecs)
        });
    let _ = host.close(id);
    let _ = std::io::stdout().write_all(&codecs.take_output());
    if let Some(trap) = codecs.take_trap() {
        eprintln!("trap: {trap}");
        return ExitCode::from(EXIT_ERROR);
    }

    let report = match report {
        Ok(report) => report,
        Err(err) => {
            eprintln!("inspect error: {err:?}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    println!("file: {target_path} ({} bytes)", report.size.0);
    println!(
        "identity: format={} matched={}",
        report.identity.format_name, report.identity.matched
    );
    println!("structure: ok={}", report.structure.ok);
    if let (Some(err), Some(at)) = (&report.structure.error, &report.structure.failed_at) {
        println!("structure_error: at `{at}`: {err:?}");
    }
    for (key, value) in &report.meta {
        println!("meta.{key}: {}", format_value(value));
    }

    let identity_ok = format_decl.sig.is_none() || report.identity.matched;
    if identity_ok && report.structure.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_INVALID)
    }
}

fn format_value(val: &Value) -> String {
    match val {
        Value::Int(n) => n.to_string(),
        Value::Wide(n) => n.to_string(),
        Value::Float(bits) => f64::from_bits(*bits).to_string(),
        Value::Quad(bits) => quad_to_f64(*bits).to_string(),
        Value::Str(s) => s.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Bytes(b) if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => {
            format!("\"{}\"", String::from_utf8_lossy(b))
        }
        Value::Bytes(b) => format!("{} bytes", b.len()),
        Value::Blob { len, .. } => format!("{len} bytes"),
        Value::Struct(m) => format!("struct({} fields)", m.len()),
        Value::List(l) => format!("list({} items)", l.len()),
    }
}

fn print_usage() {
    println!("lunitte - File-Oriented Programming Language");
    println!();
    println!("Usage:");
    println!("  lunitte lex <file>                         Tokenize a Lunitte source file");
    println!("  lunitte parse <file>                       Parse a source file into an AST");
    println!("  lunitte check <file>                       Run static checks");
    println!("  lunitte run <file> [args...]               Run `main`");
    println!("  lunitte inspect <spec> <format> <target>   Inspect a file using a format");
    println!("  lunitte --version                          Print version information");
    println!();
    println!(
        "Exit codes: 0 ok, 1 invalid file or uncaught error, 2 usage, spec, i/o, or runtime error"
    );
}

#[cfg(test)]
mod tests {
    use super::position;

    #[test]
    fn positions_count_characters_not_bytes() {
        assert_eq!(position("a\nñb", 0), "1:1");
        assert_eq!(position("a\nñb", 4), "2:2");
        assert_eq!(position("ab", 99), "1:3");
    }
}
