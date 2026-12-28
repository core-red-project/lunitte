//! Command-line entry point for the Lunitte language toolchain.

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, Value, inspect_format};
use lunitte_host_native::NativeHost;
use lunitte_syntax::{Item, Program};
use std::env;
use std::fs;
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
            println!("ok: {path} passed format, name, and capability checks");
            println!("note: function bodies are not type-checked yet");
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

/// Reads, parses, and statically checks a source file.
fn load_checked(path: &str) -> Result<Program, ExitCode> {
    let fail = ExitCode::from(EXIT_ERROR);
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return Err(fail);
    };
    let tokens = lunitte_syntax::lex(&source).map_err(|err| {
        eprintln!("lex error in `{path}`: {err}");
        fail
    })?;
    let program = lunitte_syntax::parse(&tokens).map_err(|err| {
        eprintln!("parse error in `{path}`: {err}");
        fail
    })?;
    lunitte_typecheck::check_program(&program).map_err(|errors| {
        for err in errors {
            eprintln!("type error in `{path}`: {err}");
        }
        fail
    })?;
    Ok(program)
}

fn run_inspect(spec_path: &str, format_name: &str, target_path: &str) -> ExitCode {
    let program = match load_checked(spec_path) {
        Ok(program) => program,
        Err(code) => return code,
    };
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
        .and_then(|mut session| inspect_format(&mut host, &mut session, format_decl));
    let _ = host.close(id);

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
        Value::Float(bits) => f64::from_bits(*bits).to_string(),
        Value::Str(s) => s.clone(),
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
    println!("  lunitte inspect <spec> <format> <target>   Inspect a file using a format");
    println!("  lunitte --version                          Print version information");
    println!();
    println!("Exit codes: 0 ok, 1 inspected file is invalid, 2 usage, spec, or i/o error");
}
