//! Command-line entry point for the Lunitte language toolchain.
//!
//! **Stability:** the command, its flags, output codes and files are public; this
//! code is private (see `docs/reference/api-stability.md`).

/// `println!` that keeps quiet when nothing reads any more, as under `head`.
macro_rules! say {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($text)*);
    }};
}

#[cfg(not(target_arch = "wasm32"))]
mod doctor;
mod formatting;
mod inspecting;
mod linting;
mod program;
mod report;
mod testing;
use formatting::run_fmt;
use inspecting::run_inspect;
use program::{
    Analysed, Loaded, Source, analyse, link, load, locate, lowers, module_file, project, warned,
};
use report::Problem;
use testing::test_command;
#[cfg_attr(target_arch = "wasm32", path = "build_wasm.rs")]
mod build;
mod lsp;
mod packages;

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, Value, inspect_with, quad_to_f64};
use lunitte_host_native::NativeHost;
use lunitte_ir::codecs::UserCodecs;
use lunitte_ir::limits::{Limits, MEMORY_EXCEEDED, MEMORY_VARIABLE, TIME_EXCEEDED, TIME_VARIABLE};
use lunitte_ir::vm::{called_from, traceback};
use lunitte_syntax::{Item, Program, Span};
use lunitte_typecheck::Facts;
use packages::{MANIFEST, Manifest, Mode, Project};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const EXIT_INVALID: u8 = 1;
const EXIT_ERROR: u8 = 2;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        print_usage();
        return ExitCode::from(EXIT_ERROR);
    };

    let mut args: Vec<String> = args.collect();
    report::flags(&cmd, &mut args);
    let args = args.into_iter();

    match cmd.as_str() {
        "--version" | "-V" => {
            say!("lunitte {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "--help" | "-h" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "lex" => one_file("lex", args, run_lex),
        "parse" => one_file("parse", args, run_parse),
        "lsp" => lsp::run(),
        "fetch" => fetch_command("fetch", args.collect(), Mode::Fetch),
        "update" => fetch_command("update", args.collect(), Mode::Update),
        "fmt" => {
            let (flags, paths): (Vec<_>, Vec<_>) = args.partition(|a| a.starts_with('-'));
            if paths.is_empty() || flags.iter().any(|f| f != "--check") {
                eprintln!("error: usage: lunitte fmt <file|directory>... [--check]");
                return ExitCode::from(EXIT_ERROR);
            }
            run_fmt(&paths, !flags.is_empty())
        }
        "doctor" => doctor_command(args.count()),
        "test" => test_command(args.collect()),
        "check" => one_file("check", args, run_check),
        "lint" => one_file("lint", args, linting::run_lint),
        "build" => {
            let (release, rest): (Vec<_>, Vec<_>) = args.partition(|a| a == "--release");
            let release = !release.is_empty();
            match rest
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice()
            {
                [path] => build::run_build(path, None, release),
                [path, "-o", output] | ["-o", output, path] => {
                    build::run_build(path, Some(output), release)
                }
                _ => {
                    eprintln!(
                        "error: usage: lunitte build <file|directory> [-o <output>] [--release]"
                    );
                    ExitCode::from(EXIT_ERROR)
                }
            }
        }
        "run" => run_command(args.collect()),
        "inspect" => inspect_command(&args.collect::<Vec<_>>()),
        other => {
            eprintln!("error: unknown command `{other}`");
            print_usage();
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// A command that takes one file and nothing else.
fn one_file(
    command: &str,
    mut args: impl Iterator<Item = String>,
    run: fn(&str) -> ExitCode,
) -> ExitCode {
    if let (Some(path), None) = (args.next(), args.next()) {
        run(&path)
    } else {
        eprintln!("error: usage: lunitte {command} <file>");
        ExitCode::from(EXIT_ERROR)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn doctor_command(arguments: usize) -> ExitCode {
    if arguments > 0 {
        eprintln!("error: usage: lunitte doctor [--json]");
        return ExitCode::from(EXIT_ERROR);
    }
    doctor::run_doctor()
}

#[cfg(target_arch = "wasm32")]
fn doctor_command(_: usize) -> ExitCode {
    eprintln!("error: there is no toolchain to look at on WebAssembly");
    ExitCode::from(EXIT_ERROR)
}

fn fetch_command(command: &str, mut args: Vec<String>, mode: Mode) -> ExitCode {
    if args.len() > 1 {
        eprintln!("error: usage: lunitte {command} [dir]");
        return ExitCode::from(EXIT_ERROR);
    }
    run_fetch(args.pop(), mode)
}

fn inspect_command(args: &[String]) -> ExitCode {
    let [spec, format, target] = args else {
        eprintln!("error: usage: lunitte inspect <spec-file> <format> <target-file>");
        return ExitCode::from(EXIT_ERROR);
    };
    run_inspect(spec, format, target)
}

fn run_command(mut rest: Vec<String>) -> ExitCode {
    // Only those before the file: what follows it belongs to the program.
    let file = rest
        .chunks(2)
        .take_while(|c| c[0].starts_with("--"))
        .map(<[String]>::len)
        .sum::<usize>();
    let mut flags: Vec<String> = rest.drain(..file).collect();
    let limits = match limits(&mut flags) {
        Ok(limits) if flags.is_empty() && !rest.is_empty() => limits,
        Ok(_) => {
            eprintln!(
                "error: usage: lunitte run [--max-memory <size>] [--timeout <seconds>] <file> [args...]"
            );
            return ExitCode::from(EXIT_ERROR);
        }
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    limits.apply();
    let path = rest.remove(0);
    run_program(&path, rest)
}

fn run_lex(path: &str) -> ExitCode {
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return ExitCode::from(EXIT_ERROR);
    };

    match lunitte_syntax::lex(&source) {
        Ok(tokens) => {
            say!("ok: {path} ({} tokens)", tokens.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            let problem = Problem::new(String::new(), Some(err.span), err.code, err.message);
            eprint!("{}", problem.show(path));
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Downloads the dependencies of the project `path` is in.
fn run_fetch(path: Option<String>, mode: Mode) -> ExitCode {
    let path = path.unwrap_or_else(|| ".".to_owned());
    let fetched = std::path::absolute(&path)
        .map_err(|e| format!("{path}: {e}"))
        .and_then(|from| {
            let root = from.ancestors().find(|dir| dir.join(MANIFEST).is_file());
            let root = root.ok_or_else(|| format!("{path}: there is no {MANIFEST} here"))?;
            Project::open(root, mode)
        });
    match fetched {
        Ok(_) => {
            say!("ok: dependencies are ready");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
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
            let problem = Problem::new(String::new(), Some(err.span), err.code, err.message);
            eprint!("{}", problem.show(path));
            return ExitCode::from(EXIT_ERROR);
        }
    };

    match lunitte_syntax::parse_all(&tokens) {
        Ok(program) => {
            say!("ok: {path} ({} top-level items)", program.items.len());
            ExitCode::SUCCESS
        }
        Err(errors) => {
            for err in errors {
                let problem = Problem::new(String::new(), Some(err.span), err.code, err.message);
                eprint!("{}", problem.show(path));
            }
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_check(path: &str) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let start = Instant::now();
    let lowered = lowers(&loaded.program, &loaded.facts);
    report::step(start, || "checked that it compiles".to_owned());
    if let Err(p) = lowered {
        eprint!("{}", p.show(&loaded.target.entry));
        return ExitCode::from(EXIT_ERROR);
    }
    say!("ok: {path} passed type, capability, and format checks");
    ExitCode::SUCCESS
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

/// Takes the limits out of `args`, over those of the environment.
fn limits(args: &mut Vec<String>) -> Result<Limits, String> {
    let take = |args: &mut Vec<String>, flag: &str, variable: &str| {
        let Some(at) = args.iter().position(|a| a == flag) else {
            return Ok(env::var(variable).ok());
        };
        args.remove(at);
        if at == args.len() {
            return Err(format!("`{flag}` needs a value"));
        }
        Ok(Some(args.remove(at)))
    };
    let memory = take(args, "--max-memory", MEMORY_VARIABLE)?;
    let time = take(args, "--timeout", TIME_VARIABLE)?;
    Limits::parse(memory.as_deref(), time.as_deref())
}

fn run_program(path: &str, args: Vec<String>) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    // Errors are placed in the file the program starts from, which `path` only
    // names when it is not a directory.
    let path = loaded.target.entry.as_str();
    let start = Instant::now();
    let program = match lunitte_ir::lower(&loaded.program, &loaded.facts) {
        Ok(program) => {
            report::step(start, || {
                format!("compiled {} functions", program.functions.len())
            });
            program
        }
        Err(err) => {
            let problem = Problem::new(err.module, err.span, err.code, err.message);
            eprint!("{}", problem.show(path));
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let start = Instant::now();
    let done = execute(path, &program, args);
    report::step(start, || "ran `main`".to_owned());
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed::Stopped) => ExitCode::from(EXIT_ERROR),
        Err(Failed::Uncaught(message)) => {
            eprintln!("error: `main` failed with {message}");
            ExitCode::from(EXIT_INVALID)
        }
        Err(Failed::At(message)) => {
            eprintln!("{message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Why a program did not reach its end.
enum Failed {
    /// `main` returned this error.
    Uncaught(String),
    /// A trap or a runtime that could not start, with its place.
    At(String),
    /// Standard output is gone; there is nothing to say.
    Stopped,
}

fn execute(path: &str, program: &lunitte_ir::ir::Program, args: Vec<String>) -> Result<(), Failed> {
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(Pipe(stdout.lock()));
    let files = lunitte_ir::files::Files::new(
        Box::new(NativeHost::new()),
        args,
        program.tables(),
        program.formats.clone(),
    )
    .map_err(|message| Failed::At(format!("error: {message}")))?;
    let mut vm = lunitte_ir::vm::Vm::new(program, &mut out);
    vm.files(files);
    if env::var_os("LUNITTE_GC_STRESS").is_some() {
        vm.stress();
    }
    let result = vm.run();
    let flushed = out.flush();
    match result {
        Ok(()) if flushed.is_ok() => Ok(()),
        Ok(()) => Err(Failed::Stopped),
        Err(trap) if [MEMORY_EXCEEDED, TIME_EXCEEDED].contains(&trap.message.as_str()) => {
            Err(Failed::At(format!("error: {}", trap.message)))
        }
        Err(trap) if trap.uncaught => Err(Failed::Uncaught(trap.message)),
        Err(trap) => {
            let site = &program.sites[trap.site as usize];
            let place = locate(path, &site.module, site.span);
            let calls: Vec<String> = trap
                .calls
                .iter()
                .map(|at| {
                    let site = &program.sites[*at as usize];
                    let place = locate(path, &site.module, site.span);
                    called_from(&place, &site.function)
                })
                .collect();
            let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
            Err(Failed::At(format!(
                "{place} runtime error: {}{}",
                trap.message,
                traceback(&calls)
            )))
        }
    }
}

/// Standard output that ends the process quietly when nothing reads it any
/// more, as the signal does to a built program.
struct Pipe<W>(W);

impl<W: Write> Pipe<W> {
    fn or_leave<T>(done: std::io::Result<T>) -> std::io::Result<T> {
        if matches!(&done, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe) {
            // What a shell reports for a program the signal ended.
            std::process::exit(141);
        }
        done
    }
}

impl<W: Write> Write for Pipe<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        Self::or_leave(self.0.write(bytes))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Self::or_leave(self.0.flush())
    }
}

fn print_usage() {
    say!("lunitte - File-Oriented Programming Language");
    say!("");
    say!("Usage:");
    say!("  lunitte lex <file>                         Tokenize a Lunitte source file");
    say!("  lunitte parse <file>                       Parse a source file into an AST");
    say!("  lunitte fmt <file|dir>... [--check]        Format source files");
    say!("  lunitte lsp                                Language server, on stdin and stdout");
    say!("  lunitte fetch [dir]                        Download a project's dependencies");
    say!("  lunitte update [dir]                       Move dependencies to their newest commit");
    say!("  lunitte check <file>                       Run static checks");
    say!("  lunitte doctor                             Check the toolchain and the project");
    say!("  lunitte lint <file|dir>                    Report likely mistakes");
    say!("  lunitte run <file> [args...]               Run `main`");
    say!("  lunitte test <file|dir>                    Run the `@test` functions");
    say!("  lunitte build <file|dir> [-o <out>]        Compile to an executable");
    say!("                [--release]                  Optimized by LLVM; needs clang");
    say!("  lunitte inspect <spec> <format> <target>   Inspect a file using a format");
    say!("  lunitte --version                          Print version information");
    say!("");
    say!("--json writes each diagnostic and each test result as an object on a line.");
    say!("--verbose says on standard error what was done and how long it took.");
    say!("");
    say!("Limits of `run` and `test`: --max-memory <size> (as in 64M) and --timeout <seconds>,");
    say!("before the file in `run`. A built program reads {MEMORY_VARIABLE} and {TIME_VARIABLE}.");
    say!("");
    say!(
        "Exit codes: 0 ok, 1 invalid file or uncaught error, 2 usage, spec, i/o, or runtime error"
    );
}

#[cfg(test)]
mod tests {
    use super::MANIFEST;
    use super::inspecting::printable;
    use super::position;
    use super::program::{project, target};
    use std::fs;

    #[test]
    fn a_directory_runs_the_entry_its_manifest_names() {
        let root = std::env::temp_dir().join(format!("lunitte_manifest_{}", std::process::id()));
        assert!(fs::create_dir_all(&root).is_ok());
        let folder = root.to_string_lossy().into_owned();
        let read = |text: &str| {
            assert!(fs::write(root.join(MANIFEST), text).is_ok());
            target(&folder).map(|t| (t.entry, t.name))
        };
        let named = read("[project]\nname = \"audio\"\nentry = \"a.lun\"");
        let plain = read("");
        let wrong = [
            read("[project]\nentyr = \"a\""),
            read("[project]\nname = \"../x\""),
        ];
        let _ = fs::remove_dir_all(&root);
        let entry = |f: &str| root.join(f).to_string_lossy().into_owned();
        assert_eq!(named, Ok((entry("a.lun"), "audio".to_owned())));
        assert_eq!(plain.map(|p| p.0), Ok(entry("main.lun")));
        assert!(wrong.iter().all(Result::is_err), "{wrong:?}");
    }

    #[test]
    fn the_nearest_manifest_marks_the_project_root() {
        let root = std::env::temp_dir().join(format!("lunitte_project_{}", std::process::id()));
        assert!(fs::create_dir_all(root.join("lib/deep")).is_ok());
        let file = root
            .join("lib/deep/leaf.lun")
            .to_string_lossy()
            .into_owned();
        let alone = project(&file);
        assert!(fs::write(root.join(MANIFEST), "").is_ok());
        let inside = project(&file);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(alone, (root.join("lib/deep"), vec!["leaf".to_owned()]));
        let name = ["lib", "deep", "leaf"].map(str::to_owned).to_vec();
        assert_eq!(inside, (root, name));
    }

    #[test]
    fn inspected_text_cannot_command_the_terminal() {
        assert_eq!(printable("ñ\u{1b}[31m\n"), "ñ\\u{1b}[31m\\n");
    }

    #[test]
    fn positions_count_characters_not_bytes() {
        assert_eq!(position("a\nñb", 0), "1:1");
        assert_eq!(position("a\nñb", 4), "2:2");
        assert_eq!(position("ab", 99), "1:3");
    }
}
