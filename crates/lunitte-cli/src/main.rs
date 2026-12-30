//! Command-line entry point for the Lunitte language toolchain.

/// `println!` that keeps quiet when nothing reads any more, as under `head`.
macro_rules! say {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($text)*);
    }};
}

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
use lunitte_syntax::{Item, Program, Span};
use lunitte_typecheck::Facts;
use packages::{MANIFEST, Manifest, Mode, Project};
use std::env;
use std::fs;
use std::io::{self, Write};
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
        "test" => test_command(args.collect()),
        "check" => one_file("check", args, run_check),
        "build" => {
            let rest: Vec<String> = args.collect();
            match rest
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice()
            {
                [path] => build::run_build(path, None),
                [path, "-o", output] | ["-o", output, path] => build::run_build(path, Some(output)),
                _ => {
                    eprintln!("error: usage: lunitte build <file|directory> [-o <output>]");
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

fn test_command(mut rest: Vec<String>) -> ExitCode {
    let limits = match limits(&mut rest) {
        Ok(limits) => limits,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let before = rest.len();
    rest.retain(|a| a != "--native");
    let native = rest.len() != before;
    let [path] = rest.as_slice() else {
        eprintln!(
            "error: usage: lunitte test <file|directory> [--native] [--max-memory <size>] [--timeout <seconds>]"
        );
        return ExitCode::from(EXIT_ERROR);
    };
    run_tests(path, native, limits)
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
            eprintln!("lex error in `{path}`: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// The `.lun` files under `path`, or `path` itself. Links are not followed, and
/// build output and hidden directories are skipped.
fn sources(path: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if !fs::metadata(path)?.is_dir() {
        found.push(path.to_path_buf());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if kind.is_dir() && name != "target" && !name.to_string_lossy().starts_with('.') {
            sources(&entry.path(), found)?;
        } else if kind.is_file() && Path::new(&name).extension().is_some_and(|e| e == "lun") {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// Gives `path` new text through a second file, so it is never half written.
/// A link stays one: the file it leads to is the one replaced.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    // Only a link needs following, which WASI cannot do.
    let path = if fs::symlink_metadata(path)?.is_symlink() {
        path.canonicalize()?
    } else {
        path.to_path_buf()
    };
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temporary = path.with_extension(format!("lun.{unique}.tmp"));
    // Never one that is already there, which could be a link to anything.
    let mut file = fs::File::create_new(&temporary)?;
    // WASI has no permissions to keep.
    let kept = if cfg!(target_family = "wasm") {
        Ok(())
    } else {
        fs::metadata(&path).and_then(|m| file.set_permissions(m.permissions()))
    };
    let written = kept
        .and_then(|()| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Formats one file in place, and says whether it was not formatted already.
/// `check` leaves it as it is.
fn format_file(path: &Path, check: bool) -> Result<bool, String> {
    let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let tokens = lunitte_syntax::lex(&source).map_err(|e| e.to_string())?;
    // A program that does not parse is left alone.
    lunitte_syntax::parse(&tokens).map_err(|e| e.to_string())?;
    let formatted = lunitte_syntax::format(&source).map_err(|e| e.to_string())?;
    if formatted == source {
        return Ok(false);
    }
    if !check {
        replace(path, &formatted).map_err(|e| e.to_string())?;
    }
    Ok(true)
}

fn run_fmt(paths: &[String], check: bool) -> ExitCode {
    let mut files = Vec::new();
    for path in paths {
        if let Err(err) = sources(Path::new(path), &mut files) {
            eprintln!("error: {path}: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    }
    let (mut unformatted, mut failed) = (false, false);
    for file in files {
        match format_file(&file, check) {
            Ok(changed) => {
                if changed {
                    say!("{}", file.display());
                    unformatted = true;
                }
            }
            Err(err) => {
                eprintln!("error: {}: {err}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::from(EXIT_ERROR)
    } else {
        ExitCode::from(u8::from(check && unformatted))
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
            eprintln!("lex error in `{path}`: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    match lunitte_syntax::parse(&tokens) {
        Ok(program) => {
            say!("ok: {path} ({} top-level items)", program.items.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("parse error in `{path}`: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_check(path: &str) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    if let Err(p) = lowers(&loaded.program, &loaded.facts) {
        let place = locate(&loaded.target.entry, &p.module, p.span);
        eprintln!("{place} {}: {}", p.label, p.message);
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
    let program = match lunitte_ir::lower(&loaded.program, &loaded.facts) {
        Ok(program) => program,
        Err(err) => {
            let place = locate(path, &err.module, err.span);
            eprintln!("{place} error: {}", err.message);
            return ExitCode::from(EXIT_ERROR);
        }
    };
    match execute(path, &program, args) {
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
            Err(Failed::At(format!(
                "{place} runtime error: {}",
                trap.message
            )))
        }
    }
}

/// Runs every `@test` function on its own, in a machine or a process: one that
/// stops does not stop the others.
fn run_tests(path: &str, native: bool, limits: Limits) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let path = loaded.target.entry.as_str();
    let (mut program, tests) = match lunitte_ir::lower_tests(&loaded.program, &loaded.facts) {
        Ok(lowered) => lowered,
        Err(err) => {
            let place = locate(path, &err.module, err.span);
            eprintln!("{place} error: {}", err.message);
            return ExitCode::from(EXIT_ERROR);
        }
    };
    // One executable holds them all.
    let built = match native_tests(&loaded, &program, native && !tests.is_empty()) {
        Ok(built) => built,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let (mut passed, mut failed) = (0, 0);
    for (number, test) in tests.into_iter().enumerate() {
        // Files a test names are beside the file that declares it.
        let file = if test.module.is_empty() {
            PathBuf::from(path)
        } else {
            module_file(path, &test.module)
        };
        let beside = file.parent().unwrap_or_else(|| Path::new(""));
        let args: Vec<String> = test
            .args
            .iter()
            .map(|a| beside.join(a).to_string_lossy().into_owned())
            .collect();
        program.main = test.function;
        program.grants = test.grants;
        let outside = test
            .args
            .iter()
            .zip(&args)
            .find(|(_, at)| !stays_inside(beside, Path::new(at)));
        let done = match (outside, &built) {
            (Some((written, _)), _) => Err(Some(format!(
                "`{written}` leads outside the directory of the test"
            ))),
            (None, Some(executable)) => run_native_test(executable, number, &args, limits),
            // Each test has the limits to itself.
            (None, None) => {
                limits.apply();
                execute(path, &program, args)
            }
            .map_err(|failure| match failure {
                Failed::Stopped => None,
                Failed::Uncaught(message) | Failed::At(message) => Some(message),
            }),
        };
        let name = test.name;
        match done {
            Ok(()) => {
                passed += 1;
                say!("ok      {name}");
            }
            Err(None) => {
                if let Some(executable) = built {
                    let _ = fs::remove_file(executable);
                }
                return ExitCode::from(EXIT_ERROR);
            }
            Err(Some(message)) => {
                failed += 1;
                say!("FAILED  {name}: {message}");
            }
        }
    }
    if let Some(executable) = built {
        let _ = fs::remove_file(executable);
    }
    say!("{passed} passed, {failed} failed");
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_INVALID)
    }
}

/// Whether `file` is really below `dir` once every link is followed. A file
/// that is not there yet is judged by the directory it would be made in.
fn stays_inside(dir: &Path, file: &Path) -> bool {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let mut at = if file.is_relative() {
        Path::new(".").join(file)
    } else {
        file.to_path_buf()
    };
    loop {
        if let Ok(real) = at.canonicalize() {
            return real.starts_with(&dir);
        }
        // A link to nowhere would be written through.
        if at.symlink_metadata().is_ok() || !at.pop() {
            return false;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_tests(
    loaded: &Loaded,
    program: &lunitte_ir::ir::Program,
    native: bool,
) -> Result<Option<PathBuf>, String> {
    native
        .then(|| build::build_tests(loaded, program))
        .transpose()
}

#[cfg(target_arch = "wasm32")]
fn native_tests(
    _: &Loaded,
    _: &lunitte_ir::ir::Program,
    native: bool,
) -> Result<Option<PathBuf>, String> {
    if native {
        Err("there are no native tests on WebAssembly".to_owned())
    } else {
        Ok(None)
    }
}

/// Why the test failed, or `None` when nothing more can be run.
fn run_native_test(
    executable: &Path,
    number: usize,
    args: &[String],
    limits: Limits,
) -> Result<(), Option<String>> {
    let mut command = std::process::Command::new(executable);
    if let Some(memory) = limits.memory {
        command.env(MEMORY_VARIABLE, memory.to_string());
    }
    if let Some(time) = limits.time {
        command.env(TIME_VARIABLE, time.as_secs_f64().to_string());
    }
    let done = command
        .args(args)
        .env("LUNITTE_TEST", number.to_string())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(std::process::Child::wait_with_output);
    match done {
        Ok(done) if done.status.success() => Ok(()),
        Ok(done) if done.stderr.is_empty() => Err(Some(format!("stopped: {}", done.status))),
        Ok(done) => {
            // A program says it of `main`; here the test is already named.
            let message = String::from_utf8_lossy(&done.stderr);
            let message = message.trim_end();
            let prefix = "error: `main` failed with ";
            Err(Some(
                message.strip_prefix(prefix).unwrap_or(message).to_owned(),
            ))
        }
        Err(error) => {
            eprintln!("error: {error}");
            Err(None)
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

// `build`, which WebAssembly lacks, is what reads `name` and `sources`.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Target {
    /// The file to start from.
    entry: String,
    /// What `build` calls the executable.
    name: String,
}

/// A file as given, or the entry of the project in a directory.
fn target(path: &str) -> Result<Target, String> {
    let dir = Path::new(path);
    if !dir.is_dir() {
        let name = dir.file_stem().unwrap_or(dir.as_os_str());
        return Ok(Target {
            entry: path.to_owned(),
            name: name.to_string_lossy().into_owned(),
        });
    }
    let shown = dir.join(MANIFEST);
    let shown = shown.display();
    let Manifest { name, entry, .. } = packages::manifest(dir)?;
    let folder = std::path::absolute(dir).map_err(|e| format!("{shown}: {e}"))?;
    let folder = folder.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.or(folder);
    // It becomes a file name next to where `build` runs.
    let name = name.filter(|n| !n.contains(['/', '\\']) && n != "." && n != "..");
    Ok(Target {
        entry: dir
            .join(entry.as_deref().unwrap_or("main.lun"))
            .to_string_lossy()
            .into_owned(),
        name: name.ok_or_else(|| format!("{shown}: `project.name` is not a file name"))?,
    })
}

/// Where the modules of a program live, and which of them `path` is: the nearest
/// directory above it with a manifest, or else its own.
fn project(path: &str) -> (PathBuf, Vec<String>) {
    let file = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
    let own = file.parent().unwrap_or(Path::new("."));
    let root = own
        .ancestors()
        .find(|dir| dir.join(MANIFEST).is_file())
        .unwrap_or(own);
    let name = file
        .strip_prefix(root)
        .unwrap_or(&file)
        .with_extension("")
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    (root.to_path_buf(), name)
}

/// The file of a module of the program whose root file is `path`.
fn module_file(path: &str, module: &str) -> PathBuf {
    let root = project(path).0;
    let segments: Vec<String> = module.split("::").map(str::to_owned).collect();
    match Project::open(&root, Mode::Offline) {
        Ok(packages) => packages.file(&segments),
        // Already reported: the program does not load.
        Err(_) => root.join(module),
    }
}

/// `file:line:column:` for a position in the root file or an imported module.
fn locate(path: &str, module: &str, span: Option<Span>) -> String {
    let file = if module.is_empty() {
        PathBuf::from(path)
    } else {
        let file = module_file(path, module);
        // Shorter to read when it is below where the command runs.
        std::env::current_dir()
            .ok()
            .and_then(|here| file.strip_prefix(here).ok().map(Path::to_path_buf))
            .unwrap_or(file)
    };
    // Read again only to report an error.
    let text = fs::read_to_string(&file).unwrap_or_default();
    let place = span.map_or_else(String::new, |s| format!("{}:", position(&text, s.start)));
    format!("{}:{place}", file.display())
}

/// A file of a program.
struct Source {
    module: Vec<String>,
    path: String,
    text: String,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Loaded {
    target: Target,
    program: Program,
    facts: Facts,
    /// Every file read, the root first.
    sources: Vec<Source>,
}

fn load(path: &str) -> Result<Loaded, ExitCode> {
    let fail = ExitCode::from(EXIT_ERROR);
    let target = target(path).map_err(|message| {
        eprintln!("error: {message}");
        fail
    })?;
    let path = target.entry.as_str();
    let Ok(source) = fs::read_to_string(path) else {
        eprintln!("error: could not read `{path}`");
        return Err(fail);
    };
    let (sources, analysed) = analyse(path, source, &|file| fs::read_to_string(file));
    let (program, facts) = analysed.map_err(|problems| {
        for p in problems {
            let place = locate(path, &p.module, p.span);
            eprintln!("{place} {}: {}", p.label, p.message);
        }
        fail
    })?;
    for warning in &facts.warnings {
        let place = locate(path, &warning.module, warning.span);
        eprintln!("{place} warning: {}", warning.message);
    }
    Ok(Loaded {
        target,
        program,
        facts,
        sources,
    })
}

/// Something wrong with a program, before it runs.
struct Problem {
    /// The module it is in, empty for the root file.
    module: String,
    span: Option<Span>,
    label: &'static str,
    message: String,
}

type Analysed = Result<(Program, Facts), Vec<Problem>>;

/// Parses, links and type checks the program whose root file is `path` and says
/// `source`. `read` gives the text of the other files. The files read are
/// returned even when the program is wrong.
fn analyse(
    path: &str,
    source: String,
    read: &dyn Fn(&Path) -> io::Result<String>,
) -> (Vec<Source>, Analysed) {
    let (root, name) = project(path);
    let mut sources = vec![Source {
        module: name.clone(),
        path: path.to_owned(),
        text: source,
    }];
    let analysed = analyse_into(&root, &name, read, &mut sources);
    (sources, analysed)
}

fn analyse_into(
    root: &Path,
    name: &[String],
    read: &dyn Fn(&Path) -> io::Result<String>,
    sources: &mut Vec<Source>,
) -> Analysed {
    let program = link(root, name, read, sources)?;
    let facts = lunitte_typecheck::analyze(&program).map_err(|diagnostics| {
        diagnostics
            .into_iter()
            .map(|d| Problem {
                label: "type error",
                message: d.error.to_string(),
                module: d.module,
                span: d.span,
            })
            .collect::<Vec<_>>()
    })?;
    Ok((program, facts))
}

/// The program whose root module is `name`, with what it imports, unchecked.
fn link(
    root: &Path,
    name: &[String],
    read: &dyn Fn(&Path) -> io::Result<String>,
    sources: &mut Vec<Source>,
) -> Result<Program, Vec<Problem>> {
    let one = |label, span, message| {
        vec![Problem {
            module: String::new(),
            span,
            label,
            message,
        }]
    };
    let tokens = lunitte_syntax::lex(&sources[0].text)
        .map_err(|e| one("lex error", Some(e.span), e.message))?;
    let program =
        lunitte_syntax::parse(&tokens).map_err(|e| one("parse error", Some(e.span), e.message))?;
    let packages =
        Project::open(root, Mode::Offline).map_err(|message| one("error", None, message))?;
    let mut find = |module: &[String]| {
        let file = packages.file(module);
        match read(&file) {
            Ok(source) => {
                sources.push(Source {
                    module: module.to_vec(),
                    path: file.display().to_string(),
                    text: source.clone(),
                });
                Ok(Some(source))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("{}: {err}", file.display())),
        }
    };
    lunitte_syntax::link_packages(program, name, &mut find, &|from, path| {
        packages.qualify(from, path)
    })
    .map_err(|e| {
        vec![Problem {
            module: e.module,
            span: e.span,
            label: "error",
            message: e.message,
        }]
    })
}

/// What cannot be compiled, which is found now and not by `run`.
fn lowers(program: &Program, facts: &Facts) -> Result<(), Problem> {
    let main =
        program.items.iter().zip(&program.modules).any(
            |(item, module)| matches!(item, Item::Fn(f) if f.name == "main" && module.is_empty()),
        );
    let lower = if main {
        lunitte_ir::lower
    } else {
        lunitte_ir::lower_codecs
    };
    let tests = || lunitte_ir::lower_tests(program, facts).map(drop);
    lower(program, facts)
        .map(drop)
        .and_then(|()| tests())
        // Last, so that what a root reaches is reported as `run` would.
        .and_then(|()| lunitte_ir::lower_all(program, facts))
        .map_err(|e| Problem {
            module: e.module,
            span: e.span,
            label: "error",
            message: e.message,
        })
}

fn run_inspect(spec_path: &str, format_name: &str, target_path: &str) -> ExitCode {
    let (program, facts) = match load(spec_path) {
        Ok(loaded) => (loaded.program, loaded.facts),
        Err(code) => return code,
    };
    let lowered = match lunitte_ir::lower_codecs(&program, &facts) {
        Ok(lowered) => lowered,
        Err(err) => {
            let place = locate(spec_path, &err.module, err.span);
            eprintln!("{place} error: {}", err.message);
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let codecs = UserCodecs::new(&lowered);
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

    say!("file: {target_path} ({} bytes)", report.size.0);
    say!(
        "identity: format={} matched={}",
        report.identity.format_name,
        report.identity.matched
    );
    say!("structure: ok={}", report.structure.ok);
    if let (Some(err), Some(at)) = (&report.structure.error, &report.structure.failed_at) {
        say!("structure_error: at `{at}`: {err:?}");
    }
    for (key, value) in &report.meta {
        say!("meta.{key}: {}", format_value(value));
    }
    for (key, error) in &report.meta_errors {
        say!("meta.{key}: error: {error:?}");
    }

    let identity_ok = format_decl.sig.is_none() || report.identity.matched;
    if identity_ok && report.structure.ok && report.meta_errors.is_empty() {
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
        Value::Str(s) => printable(s),
        Value::Bool(b) => b.to_string(),
        Value::Bytes(b) if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => {
            format!("\"{}\"", String::from_utf8_lossy(b))
        }
        Value::Bytes(b) => format!("{} bytes", b.len()),
        Value::Blob { len, .. } | Value::Range { len, .. } => format!("{len} bytes"),
        Value::Struct(m) => format!("struct({} fields)", m.len()),
        Value::List(l) => format!("list({} items)", l.len()),
    }
}

/// Text from a file being inspected, which must not command the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            c if c.is_control() => c.escape_default().to_string(),
            c => c.to_string(),
        })
        .collect()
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
    say!("  lunitte run <file> [args...]               Run `main`");
    say!("  lunitte test <file|dir>                    Run the `@test` functions");
    say!("  lunitte build <file|dir> [-o <out>]        Compile to an executable");
    say!("  lunitte inspect <spec> <format> <target>   Inspect a file using a format");
    say!("  lunitte --version                          Print version information");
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
    use super::{MANIFEST, project, target};
    use super::{position, printable};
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
