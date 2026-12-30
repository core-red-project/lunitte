//! `lunitte build`: the code of the program, and its link with the runtime.

use crate::{EXIT_ERROR, Loaded, Problem, load, locate};
use lunitte_ir::vm::called_from;
use lunitte_syntax::Item;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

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

/// The runtime's library: where `LUNITTE_RT` says, or next to this executable.
pub(crate) fn runtime_library() -> PathBuf {
    env::var_os("LUNITTE_RT").map_or_else(
        || {
            let here = env::current_exe().unwrap_or_default();
            here.with_file_name("liblunitte_rt.a")
        },
        PathBuf::from,
    )
}

/// Which compiler makes the code of a program.
enum Backend {
    /// Cranelift makes the object here; the system's C compiler links it.
    Cranelift,
    /// LLVM IR, which `clang` compiles and links.
    Llvm,
}

/// Links `code` with the runtime. `clang` also compiles it, when it is LLVM IR.
fn link_executable(code: &Path, output: &Path, backend: &Backend) -> Result<(), String> {
    let library = runtime_library();
    if !library.is_file() {
        return Err(format!(
            "the runtime library is missing: {} (set LUNITTE_RT)",
            library.display()
        ));
    }
    let (variable, usual) = match backend {
        Backend::Cranelift => ("CC", "cc"),
        Backend::Llvm => ("CLANG", "clang"),
    };
    let linker = env::var_os(variable).unwrap_or_else(|| usual.into());
    let mut command = std::process::Command::new(&linker);
    if matches!(backend, Backend::Llvm) {
        // The module names no target: `clang` fills in this machine's. Fusing
        // a multiply and an add would round unlike `run`.
        command.args(["-O2", "-Wno-override-module", "-ffp-contract=off"]);
    }
    command.arg(code).arg(&library).arg("-o").arg(output);
    if cfg!(target_os = "macos") {
        command.arg("-Wl,-dead_strip");
    } else {
        command.args(["-Wl,--gc-sections", "-lgcc_s", "-lutil", "-lrt"]);
        command.args(["-lpthread", "-lm", "-ldl", "-lc"]);
    }
    let start = std::time::Instant::now();
    let done = command.status();
    crate::report::step(start, || format!("ran {command:?}"));
    let done = done.map_err(|e| {
        let name = linker.to_string_lossy();
        match backend {
            Backend::Cranelift => format!("cannot run `{name}`: {e}"),
            Backend::Llvm => format!("`--release` needs clang: cannot run `{name}`: {e}"),
        }
    })?;
    if !done.success() {
        return Err("linking failed".to_owned());
    }
    Ok(())
}

/// A new file in the temporary directory that runs the tests of `program`, one
/// per run, as `LUNITTE_TEST` says.
pub fn build_tests(loaded: &Loaded, program: &lunitte_ir::ir::Program) -> Result<PathBuf, String> {
    let data = data_of(loaded, program);
    let object = write_temporary(&lunitte_native::object(program, &data)?.bytes, "o")?;
    let output = object.with_extension("test");
    let linked = link_executable(&object, &output, &Backend::Cranelift);
    let _ = fs::remove_file(&object);
    linked.map(|()| output)
}

/// What a built program carries for the runtime: no source and no interpreter.
fn data_of(loaded: &Loaded, program: &lunitte_ir::ir::Program) -> Vec<u8> {
    let entry = &loaded.target.entry;
    lunitte_ir::blob::Data {
        layouts: program.layouts.clone(),
        shapes: program.shapes.clone(),
        bytes: program.bytes.clone(),
        tables: program.tables(),
        formats: format_sources(loaded),
        places: program
            .sites
            .iter()
            .map(|s| locate(entry, &s.module, s.span))
            .collect(),
        callers: program
            .sites
            .iter()
            .map(|s| called_from(&locate(entry, &s.module, s.span), &s.function))
            .collect(),
        tests: program.tests.iter().map(|t| t.1.clone()).collect(),
    }
    .encode()
}

/// Compiles the loaded program and links it as `output`.
fn compile(loaded: &Loaded, output: &Path, backend: &Backend) -> Result<(), String> {
    let entry = &loaded.target.entry;
    let program = lunitte_ir::lower(&loaded.program, &loaded.facts)
        .map_err(|e| Problem::new(e.module, e.span, e.code, e.message).show(entry))?;
    let data = data_of(loaded, &program);
    let file = match backend {
        Backend::Cranelift => {
            write_temporary(&lunitte_native::object(&program, &data)?.bytes, "o")?
        }
        Backend::Llvm => write_temporary(lunitte_native::llvm(&program, &data).as_bytes(), "ll")?,
    };
    let linked = link_executable(&file, output, backend);
    let _ = fs::remove_file(&file);
    linked
}

/// Writes `bytes` to a new file: one that is already there, or a link put in
/// its place, is never written through.
fn write_temporary(bytes: &[u8], extension: &str) -> Result<PathBuf, String> {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = format!("lunitte_{}_{unique}.{extension}", std::process::id());
    let file = env::temp_dir().join(name);
    fs::File::options()
        .write(true)
        .create_new(true)
        .open(&file)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

pub fn run_build(path: &str, output: Option<&str>, release: bool) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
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
    let backend = if release {
        Backend::Llvm
    } else {
        Backend::Cranelift
    };
    let built = compile(&loaded, &output, &backend);
    match built {
        Ok(()) => {
            say!("built {}", output.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}
