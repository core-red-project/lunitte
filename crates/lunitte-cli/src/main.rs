//! Command-line entry point for the Lunitte language toolchain.

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, Value, inspect_with, quad_to_f64};
use lunitte_host_native::NativeHost;
use lunitte_rt::Source;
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
        "build" => {
            let mut rest: Vec<String> = args.collect();
            let typed = rest.first().is_some_and(|a| a == "--ir");
            if typed {
                rest.remove(0);
            }
            match rest
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice()
            {
                [path] => run_build(path, None, typed),
                [path, "-o", output] | ["-o", output, path] => run_build(path, Some(output), typed),
                _ => {
                    eprintln!("error: usage: lunitte build <file|directory> [-o <output>]");
                    ExitCode::from(EXIT_ERROR)
                }
            }
        }
        "run" => {
            let mut path = args.next();
            let typed = path.as_deref() == Some("--ir");
            if typed {
                path = args.next();
            }
            let Some(path) = path else {
                eprintln!("error: usage: lunitte run <file> [args...]");
                return ExitCode::from(EXIT_ERROR);
            };
            if typed {
                run_typed(&path, args.collect())
            } else {
                run_program(&path, &args.collect::<Vec<_>>())
            }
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

fn tables(program: &lunitte_ir::ir::Program) -> lunitte_ir::files::Tables {
    lunitte_ir::files::Tables {
        errors: program.errors.clone(),
        grants: program.grants.clone(),
        wires: program.wires.clone(),
        forms: program.forms.clone(),
    }
}

/// The text of every `format`: the only source a built program carries.
fn format_sources(loaded: &Loaded) -> String {
    let program = &loaded.program;
    let mut out = String::new();
    for (item, module) in program.items.iter().zip(&program.modules) {
        let Item::Format(format) = item else { continue };
        let source = loaded
            .sources
            .iter()
            .enumerate()
            .find(|(n, s)| s.module.join("::") == *module || (*n == 0 && module.is_empty()));
        if let Some(text) = source.and_then(|(_, s)| s.text.get(format.span.start..format.span.end))
        {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

/// `run --ir`: the typed IR and its VM, which do not cover the whole language.
fn run_typed(path: &str, args: Vec<String>) -> ExitCode {
    let (program, facts) = match load_checked(path) {
        Ok(found) => found,
        Err(code) => return code,
    };
    let program = match lunitte_ir::lower(&program, &facts) {
        Ok(program) => program,
        Err(err) => {
            let place = locate(path, &err.module, err.span);
            eprintln!("{place} error: {}", err.message);
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let files = lunitte_ir::files::Files::new(
        Box::new(NativeHost::new()),
        args,
        tables(&program),
        program.formats.clone(),
    );
    let files = match files {
        Ok(files) => files,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let mut vm = lunitte_ir::vm::Vm::new(&program, &mut out);
    vm.files(files);
    if env::var_os("LUNITTE_GC_STRESS").is_some() {
        vm.stress();
    }
    let result = vm.run();
    let flushed = out.flush();
    match result {
        Ok(()) if flushed.is_ok() => ExitCode::SUCCESS,
        Ok(()) => ExitCode::from(EXIT_ERROR),
        Err(trap) if trap.uncaught => {
            eprintln!("error: `main` failed with {}", trap.message);
            ExitCode::from(EXIT_INVALID)
        }
        Err(trap) => {
            let site = &program.sites[trap.site as usize];
            let place = locate(path, &site.module, site.span);
            eprintln!("{place} runtime error: {}", trap.message);
            ExitCode::from(EXIT_ERROR)
        }
    }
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

/// The file that marks the directory `use` paths start from. It may name the
/// project and its entry file:
///
/// ```toml
/// [project]
/// name = "audio"
/// entry = "src/main.lun"
/// ```
const MANIFEST: &str = "lunitte.toml";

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
    let file = dir.join(MANIFEST);
    let shown = file.display();
    let text = fs::read_to_string(&file).map_err(|e| format!("{shown}: {e}"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("{shown}: {e}"))?;
    let (mut name, mut entry) = (None, None);
    for (section, value) in &table {
        let Some(project) = value.as_table().filter(|_| section == "project") else {
            return Err(format!("{shown}: unknown entry `{section}`"));
        };
        for (key, value) in project {
            let slot = match key.as_str() {
                "name" => &mut name,
                "entry" => &mut entry,
                _ => return Err(format!("{shown}: unknown key `project.{key}`")),
            };
            let text = value.as_str().filter(|s| !s.is_empty());
            *slot = Some(text.ok_or_else(|| format!("{shown}: `project.{key}` must be text"))?);
        }
    }
    let folder = std::path::absolute(dir).map_err(|e| format!("{shown}: {e}"))?;
    let folder = folder.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.map(str::to_owned).or(folder);
    // It becomes a file name next to where `build` runs.
    let name = name.filter(|n| !n.contains(['/', '\\']) && n != "." && n != "..");
    Ok(Target {
        entry: dir
            .join(entry.unwrap_or("main.lun"))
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

/// `use a::b::C;` reads `a/b.lun` from the project's root.
fn module_path<'a>(root: &Path, module: impl Iterator<Item = &'a str>) -> PathBuf {
    let mut file = root.to_path_buf();
    file.extend(module);
    file.set_extension("lun");
    file
}

/// `file:line:column:` for a position in the root file or an imported module.
fn locate(path: &str, module: &str, span: Option<Span>) -> String {
    let file = if module.is_empty() {
        PathBuf::from(path)
    } else {
        let file = module_path(&project(path).0, module.split("::"));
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

/// Reads, parses, and statically checks a source file.
fn load_checked(path: &str) -> Result<(Program, Facts), ExitCode> {
    load(path).map(|l| (l.program, l.facts))
}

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
    let (root, name) = project(path);
    let mut sources = vec![Source {
        module: name.clone(),
        path: path.to_owned(),
        text: source.clone(),
    }];
    let program = lunitte_syntax::link(program, &name, &mut |module| {
        let file = module_path(&root, module.iter().map(String::as_str));
        match fs::read_to_string(&file) {
            Ok(source) => {
                sources.push(Source {
                    module: module.to_vec(),
                    path: file.display().to_string(),
                    text: source.clone(),
                });
                Ok(Some(source))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("{}: {err}", file.display())),
        }
    })
    .map_err(|err| {
        let place = locate(path, &err.module, err.span);
        eprintln!("{place} error: {}", err.message);
        fail
    })?;
    let facts = lunitte_typecheck::analyze(&program).map_err(|diagnostics| {
        for d in diagnostics {
            let place = locate(path, &d.module, d.span);
            eprintln!("{place} type error: {}", d.error);
        }
        fail
    })?;
    Ok(Loaded {
        target,
        program,
        facts,
        sources,
    })
}

/// The runtime's library: where `LUNITTE_RT` says, or next to this executable.
fn runtime_library() -> PathBuf {
    env::var_os("LUNITTE_RT").map_or_else(
        || {
            let here = env::current_exe().unwrap_or_default();
            here.with_file_name("liblunitte_rt.a")
        },
        PathBuf::from,
    )
}

/// Links `object` with the runtime using the system's C compiler.
fn link_executable(object: &Path, output: &Path) -> Result<(), String> {
    let library = runtime_library();
    if !library.is_file() {
        return Err(format!(
            "the runtime library is missing: {} (set LUNITTE_RT)",
            library.display()
        ));
    }
    let linker = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let mut command = std::process::Command::new(&linker);
    command.arg(object).arg(&library).arg("-o").arg(output);
    if cfg!(target_os = "macos") {
        // shortcut: room for 10,000 compiled frames of about 6 KiB; Linux keeps
        // the shell's limit, set it there if deep recursion crashes.
        command.args(["-Wl,-dead_strip", "-Wl,-stack_size,0x4000000"]);
    } else {
        command.args(["-Wl,--gc-sections", "-lgcc_s", "-lutil", "-lrt"]);
        command.args(["-lpthread", "-lm", "-ldl", "-lc"]);
    }
    let done = command
        .status()
        .map_err(|e| format!("cannot run `{}`: {e}", linker.to_string_lossy()))?;
    if !done.success() {
        return Err("linking failed".to_owned());
    }
    Ok(())
}

/// The object of the typed IR, which carries no source and no interpreter.
fn typed_object(loaded: &Loaded) -> Result<lunitte_native::Object, String> {
    let entry = &loaded.target.entry;
    let program = lunitte_ir::lower(&loaded.program, &loaded.facts)
        .map_err(|e| format!("{} error: {}", locate(entry, &e.module, e.span), e.message))?;
    let data = lunitte_ir::blob::Data {
        layouts: program.layouts.clone(),
        shapes: program.shapes.clone(),
        bytes: program.bytes.clone(),
        tables: tables(&program),
        formats: format_sources(loaded),
        places: program
            .sites
            .iter()
            .map(|s| locate(entry, &s.module, s.span))
            .collect(),
    };
    lunitte_native::ir::object(&program, &data.encode())
}

fn run_build(path: &str, output: Option<&str>, typed: bool) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    // The bytecode of the program, unless the typed IR builds it.
    let module = if typed {
        None
    } else {
        match lunitte_vm::compile(&loaded.program, &loaded.facts) {
            Ok(module) if module.main.is_some() => Some(module),
            Ok(_) => {
                eprintln!("error: there is no `fn main`");
                return ExitCode::from(EXIT_ERROR);
            }
            Err(err) => {
                let place = locate(&loaded.target.entry, &err.module, err.span);
                eprintln!("{place} error: {}", err.message);
                return ExitCode::from(EXIT_ERROR);
            }
        }
    };
    let output = PathBuf::from(output.unwrap_or(&loaded.target.name));
    let same = |a: &Path, b: &Path| {
        a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
    };
    if loaded
        .sources
        .iter()
        .any(|s| same(Path::new(&s.path), &output))
    {
        eprintln!(
            "error: `{}` is a source of the program; pass -o",
            output.display()
        );
        return ExitCode::from(EXIT_ERROR);
    }
    let object = match &module {
        Some(module) => {
            let payload = lunitte_rt::encode(&loaded.sources);
            lunitte_native::object(module, &payload, lunitte_rt::fingerprint(module))
        }
        None => typed_object(&loaded),
    };
    let built = object.and_then(|object| {
        let file = env::temp_dir().join(format!("lunitte_{}.o", std::process::id()));
        fs::write(&file, &object.bytes).map_err(|e| format!("{}: {e}", file.display()))?;
        let linked = link_executable(&file, &output);
        let _ = fs::remove_file(&file);
        linked.map(|()| object.native.len())
    });
    match built {
        Ok(native) => {
            println!(
                "built {} ({native} of {} functions compiled to machine code)",
                output.display(),
                module.map_or(native, |m| m.functions.len())
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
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
    for (key, error) in &report.meta_errors {
        println!("meta.{key}: error: {error:?}");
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
    println!("  lunitte build <file|dir> [-o <out>]        Compile to an executable");
    println!("  run --ir, build --ir                       The typed IR (part of the language)");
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
    use super::{MANIFEST, project, target};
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
    fn positions_count_characters_not_bytes() {
        assert_eq!(position("a\nñb", 0), "1:1");
        assert_eq!(position("a\nñb", 4), "2:2");
        assert_eq!(position("ab", 99), "1:3");
    }
}
