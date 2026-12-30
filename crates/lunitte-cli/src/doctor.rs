//! `lunitte doctor`: whether this machine and this project can do what
//! `lunitte` is asked to.

use super::{
    EXIT_INVALID, ExitCode, Limits, MANIFEST, MEMORY_VARIABLE, Mode, Project, TIME_VARIABLE, build,
    env, fs, packages::manifest, report,
};
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ok,
    /// Something is missing that only some commands need.
    Warn,
    Fail,
}

pub(super) fn run_doctor() -> ExitCode {
    let mut failed = false;
    for (name, (state, detail)) in [
        ("compiler", compiler()),
        ("runtime", runtime()),
        ("toolchain", tool("CC", "cc", State::Fail)),
        ("release", tool("CLANG", "clang", State::Warn)),
        ("configuration", configuration()),
        ("dependencies", dependencies()),
        ("environment", environment()),
    ] {
        failed |= state == State::Fail;
        let state = match state {
            State::Ok => "ok",
            State::Warn => "warn",
            State::Fail => "fail",
        };
        report::check(name, state, &detail);
    }
    if failed {
        ExitCode::from(EXIT_INVALID)
    } else {
        ExitCode::SUCCESS
    }
}

fn compiler() -> (State, String) {
    let version = env!("CARGO_PKG_VERSION");
    let (arch, os) = (env::consts::ARCH, env::consts::OS);
    (State::Ok, format!("lunitte {version} ({arch}, {os})"))
}

fn runtime() -> (State, String) {
    let library = build::runtime_library();
    if library.is_file() {
        (State::Ok, library.display().to_string())
    } else {
        let detail = format!(
            "`build` needs {}: put it beside `lunitte` or set LUNITTE_RT",
            library.display()
        );
        (State::Fail, detail)
    }
}

/// The version of the compiler `variable` names, or else `usual`.
fn tool(variable: &str, usual: &str, missing: State) -> (State, String) {
    let name = env::var_os(variable).unwrap_or_else(|| usual.into());
    let shown = name.to_string_lossy().into_owned();
    match Command::new(&name).arg("--version").output() {
        Ok(done) if done.status.success() => {
            let said = String::from_utf8_lossy(&done.stdout);
            let first = said.lines().next().unwrap_or_default();
            (State::Ok, format!("{shown}: {first}"))
        }
        _ => {
            let needs = if usual == "cc" {
                "`build`"
            } else {
                "`build --release`"
            };
            (
                missing,
                format!("{needs} needs `{shown}`, which does not run"),
            )
        }
    }
}

/// The nearest manifest above here, and the limits the environment sets.
fn configuration() -> (State, String) {
    let memory = env::var(MEMORY_VARIABLE).ok();
    let time = env::var(TIME_VARIABLE).ok();
    if let Err(message) = Limits::parse(memory.as_deref(), time.as_deref()) {
        return (State::Fail, message);
    }
    let Some(root) = root() else {
        return (State::Ok, format!("no {MANIFEST} here or above"));
    };
    match manifest(&root) {
        Ok(found) => {
            let entry = found.entry.as_deref().unwrap_or("main.lun");
            if found.entry.is_some() && !root.join(entry).is_file() {
                let detail = format!("{MANIFEST} names `{entry}`, which is not there");
                return (State::Fail, detail);
            }
            let shown = root.join(MANIFEST);
            (State::Ok, shown.display().to_string())
        }
        Err(message) => (State::Fail, message),
    }
}

fn dependencies() -> (State, String) {
    let Some(root) = root() else {
        return (State::Ok, "no project, so none".to_owned());
    };
    let count = manifest(&root).map_or(0, |m| m.dependencies.len());
    match Project::open(&root, Mode::Offline) {
        Ok(_) if count == 0 => (State::Ok, "none".to_owned()),
        Ok(_) => (State::Ok, format!("{count} declared, all here")),
        Err(message) => (State::Fail, message),
    }
}

fn root() -> Option<std::path::PathBuf> {
    let here = env::current_dir().ok()?;
    let root = here.ancestors().find(|dir| dir.join(MANIFEST).is_file());
    root.map(Path::to_path_buf)
}

/// Builds and runs a program: the only proof that the parts fit each other.
fn environment() -> (State, String) {
    let dir = env::temp_dir().join(format!("lunitte-doctor-{}", std::process::id()));
    let done = prove(&dir);
    // Only a scratch directory.
    let _ = fs::remove_dir_all(&dir);
    match done {
        Ok(()) => (State::Ok, "a program builds and runs".to_owned()),
        Err(message) => (State::Fail, message),
    }
}

fn prove(dir: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(failed)?;
    fs::write(dir.join("p.lun"), "fn main() {\n    emit 6 * 7;\n}\n").map_err(failed)?;
    let lunitte = env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(lunitte);
    command.current_dir(dir).args(["build", "p.lun", "-o", "p"]);
    let built = command.output().map_err(failed)?;
    if !built.status.success() {
        let said = String::from_utf8_lossy(&built.stderr);
        return Err(format!("cannot build a program: {}", said.trim()));
    }
    let ran = Command::new(dir.join("p")).output().map_err(failed)?;
    if ran.stdout != b"42\n" {
        return Err("a built program does not run as it should".to_owned());
    }
    Ok(())
}
