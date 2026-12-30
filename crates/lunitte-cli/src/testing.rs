//! `lunitte test`.

use super::{
    EXIT_ERROR, EXIT_INVALID, ExitCode, Failed, Limits, Loaded, MEMORY_VARIABLE, Path, PathBuf,
    Problem, TIME_VARIABLE, execute, fs, limits, load, module_file, report,
};

pub(super) fn test_command(mut rest: Vec<String>) -> ExitCode {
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

/// Runs every `@test` function on its own, in a machine or a process: one that
/// stops does not stop the others.
pub(super) fn run_tests(path: &str, native: bool, limits: Limits) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let path = loaded.target.entry.as_str();
    let (mut program, tests) = match lunitte_ir::lower_tests(&loaded.program, &loaded.facts) {
        Ok(lowered) => lowered,
        Err(err) => {
            let problem = Problem::new(err.module, err.span, err.code, err.message);
            eprint!("{}", problem.show(path));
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
                report::test(&name, None);
            }
            Err(None) => {
                if let Some(executable) = built {
                    let _ = fs::remove_file(executable);
                }
                return ExitCode::from(EXIT_ERROR);
            }
            Err(Some(message)) => {
                failed += 1;
                report::test(&name, Some(&message));
            }
        }
    }
    if let Some(executable) = built {
        let _ = fs::remove_file(executable);
    }
    report::totals(passed, failed);
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_INVALID)
    }
}

/// Whether `file` is really below `dir` once every link is followed. A file
/// that is not there yet is judged by the directory it would be made in.
pub(super) fn stays_inside(dir: &Path, file: &Path) -> bool {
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
pub(super) fn native_tests(
    loaded: &Loaded,
    program: &lunitte_ir::ir::Program,
    native: bool,
) -> Result<Option<PathBuf>, String> {
    native
        .then(|| super::build::build_tests(loaded, program))
        .transpose()
}

#[cfg(target_arch = "wasm32")]
pub(super) fn native_tests(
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
pub(super) fn run_native_test(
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
