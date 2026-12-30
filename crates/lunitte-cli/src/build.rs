//! `lunitte build`: the object file, and its link with the runtime.

use crate::{EXIT_ERROR, Loaded, load, locate};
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
        // shortcut: room for 10,000 compiled frames of about 6 KiB, and larger
        // ones look at what is left (`lir_deep`). Linux keeps the shell's limit,
        // set it there if deep recursion stops too early.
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

/// A new file in the temporary directory that runs the tests of `program`, one
/// per run, as `LUNITTE_TEST` says.
pub fn build_tests(loaded: &Loaded, program: &lunitte_ir::ir::Program) -> Result<PathBuf, String> {
    let object = write_object(&object_of(loaded, program)?.bytes)?;
    let output = object.with_extension("test");
    let linked = link_executable(&object, &output);
    let _ = fs::remove_file(&object);
    linked.map(|()| output)
}

/// The object of a program, which carries no source and no interpreter.
fn compile_object(loaded: &Loaded) -> Result<lunitte_native::Object, String> {
    let entry = &loaded.target.entry;
    let program = lunitte_ir::lower(&loaded.program, &loaded.facts)
        .map_err(|e| format!("{} error: {}", locate(entry, &e.module, e.span), e.message))?;
    object_of(loaded, &program)
}

fn object_of(
    loaded: &Loaded,
    program: &lunitte_ir::ir::Program,
) -> Result<lunitte_native::Object, String> {
    let entry = &loaded.target.entry;
    let data = lunitte_ir::blob::Data {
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
        tests: program.tests.iter().map(|t| t.1.clone()).collect(),
    };
    lunitte_native::object(program, &data.encode())
}

/// Writes the object to a new file: one that is already there, or a link put in
/// its place, is never written through.
fn write_object(bytes: &[u8]) -> Result<PathBuf, String> {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = format!("lunitte_{}_{unique}.o", std::process::id());
    let file = env::temp_dir().join(name);
    fs::File::options()
        .write(true)
        .create_new(true)
        .open(&file)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

pub fn run_build(path: &str, output: Option<&str>) -> ExitCode {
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
    let object = compile_object(&loaded);
    let built = object.and_then(|object| {
        let file = write_object(&object.bytes)?;
        let linked = link_executable(&file, &output);
        let _ = fs::remove_file(&file);
        linked
    });
    match built {
        Ok(()) => {
            println!("built {}", output.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}
