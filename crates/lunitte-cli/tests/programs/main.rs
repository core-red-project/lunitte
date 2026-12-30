//! `run` and the executable of `build` say the same, and what `expected/` keeps.
//! Both collect before every allocation, so a missed root shows.

mod cases;
mod files;
mod language;
mod tooling;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

type Outcome = (String, String, Option<i32>);

fn outcome(command: &mut Command) -> Outcome {
    // Linux refuses to run a file just written while a process another test is
    // starting still has it open: it is over in an instant.
    let out = loop {
        match command.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now();
            }
            other => break other.unwrap_or_else(|e| panic!("{e}")),
        }
    };
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

fn lunitte(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunitte"));
    command.current_dir(dir).args(args);
    command
}

/// A test run leaves the runtime's library in `deps/`, under a hashed name.
/// Built once: a second `cargo build` replaces the file while a link reads it.
fn runtime_library() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let built = Path::new(env!("CARGO_BIN_EXE_lunitte")).with_file_name("liblunitte_rt.a");
            // Always: a library left from an earlier build would be linked as it is.
            let mut cargo = Command::new(env!("CARGO"));
            cargo.args(["build", "-p", "lunitte-rt"]);
            if !cfg!(debug_assertions) {
                cargo.arg("--release");
            }
            assert!(cargo.status().is_ok_and(|s| s.success()));
            built
        })
        .clone()
}

/// Builds `target` in `dir` as `name`, and again with `--release`, returning
/// both executables. `LUNITTE_NO_CLANG` leaves the second out, on a machine
/// with no `clang`.
fn built(dir: &Path, target: &str, name: &str) -> Vec<PathBuf> {
    let release = format!("{name}-release");
    let mut builds = vec![(name, None)];
    if std::env::var_os("LUNITTE_NO_CLANG").is_none() {
        builds.push((release.as_str(), Some("--release")));
    }
    builds
        .into_iter()
        .map(|(name, flag)| {
            let mut args = vec!["build", target, "-o", name];
            args.extend(flag);
            let said = outcome(lunitte(dir, &args).env("LUNITTE_RT", runtime_library()));
            assert_eq!(said.2, Some(0), "{name}: {}{}", said.0, said.1);
            dir.join(name)
        })
        .collect()
}

/// What the executable `program` must say of what `run` said: all of it, but
/// that `--release` keeps no trace of the calls above a trap.
fn as_built(program: &Path, ran: &Outcome) -> Outcome {
    let mut said = ran.clone();
    if program.to_string_lossy().ends_with("-release") {
        said.1 = said
            .1
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("  called from ") && !line.starts_with("  … "))
            .collect();
    }
    said
}

/// What a program must say, kept in `expected/`. Set `LUNITTE_BLESS` to write
/// it again after a deliberate change.
fn expected(name: &str, said: &impl std::fmt::Debug) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/expected/{name}.txt"));
    let said = format!("{said:?}\n").replace("\\n", "\n");
    if std::env::var_os("LUNITTE_BLESS").is_some() {
        std::fs::write(&file, &said).unwrap_or_else(|e| panic!("{e}"));
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(said, kept, "{name}");
}
