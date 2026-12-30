//! `tests/`: each `.lun` file is a case, and `<name>.out` next to it what
//! `lunitte` must say of it. Those of `compiler/` and `security/` are only
//! checked. The others, when `check` accepts them, also run in the three ways,
//! which must agree. `<name>.input` is a file the program is given as its
//! argument, and `<name>.left` what it leaves there, when it changes it. Set
//! `LUNITTE_BLESS` to write both again after a deliberate change.

use super::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHECKED: [&str; 2] = ["compiler", "security"];
const EXECUTED: [&str; 3] = ["runtime", "conformance", "regression"];

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(folder).unwrap_or_else(|e| panic!("{}: {e}", folder.display()));
    for entry in entries {
        let path = entry.unwrap_or_else(|e| panic!("{e}")).path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "lun") {
            found.push(path);
        }
    }
}

fn report((out, err, code): &Outcome) -> String {
    let mut said = out.clone();
    if !err.is_empty() {
        said.push_str("--- stderr\n");
        said.push_str(err);
    }
    let code = code.map_or_else(|| "none".to_owned(), |c| c.to_string());
    format!("{said}--- exit {code}\n")
}

/// Keeps `bytes` as `file` when blessing, and returns what is kept there.
fn kept(file: &Path, bytes: Option<&[u8]>) -> Option<Vec<u8>> {
    if std::env::var_os("LUNITTE_BLESS").is_some() {
        match bytes {
            Some(bytes) => std::fs::write(file, bytes).unwrap_or_else(|e| panic!("{e}")),
            None => drop(std::fs::remove_file(file)),
        }
    }
    std::fs::read(file).ok()
}

/// What is wrong with the case at `source`, if anything.
fn judge(tests: &Path, source: &Path) -> Option<String> {
    let relative = source.strip_prefix(tests).unwrap_or(source);
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cases")
        .join(relative.with_extension(""));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::copy(source, dir.join(name.as_ref())).unwrap_or_else(|e| panic!("{e}"));
    let input = std::fs::read(source.with_extension("input")).ok();

    let fresh = || {
        if let Some(input) = &input {
            std::fs::write(dir.join("data"), input).unwrap_or_else(|e| panic!("{e}"));
        }
    };
    let execute = |command: &mut Command| {
        fresh();
        command.current_dir(&dir).env("LUNITTE_GC_STRESS", "1");
        if input.is_some() {
            command.arg("data");
        }
        let said = outcome(command);
        let left = input
            .as_ref()
            .map(|_| std::fs::read(dir.join("data")).unwrap_or_else(|e| panic!("{e}")));
        (said, left)
    };

    let checked = outcome(&mut lunitte(&dir, &["check", &name]));
    let only_checked = CHECKED.iter().any(|folder| relative.starts_with(folder));
    let (said, left) = if only_checked || checked.2 != Some(0) {
        (checked, None)
    } else {
        let mut ran = execute(&mut lunitte(&dir, &["run", &name]));
        // `run` prints what `check` warns of; a built program never does.
        let warnings = checked.1;
        let warned = ran.0.1.starts_with(&warnings);
        if warned {
            ran.0.1.drain(..warnings.len());
        }
        for program in built(&dir, &name, "p") {
            let native = execute(&mut Command::new(&program));
            if native != (as_built(&program, &ran.0), ran.1.clone()) {
                let relative = relative.display();
                return Some(format!(
                    "{relative}: {} differs from `run`\n{}",
                    program.display(),
                    report(&native.0)
                ));
            }
        }
        if warned {
            ran.0.1.insert_str(0, &warnings);
        }
        ran
    };

    let said = report(&said);
    let changed = left.filter(|left| Some(left) != input.as_ref());
    let expected = kept(&source.with_extension("out"), Some(said.as_bytes()));
    let kept_left = kept(&source.with_extension("left"), changed.as_deref());
    (expected.as_deref() != Some(said.as_bytes()) || kept_left != changed)
        .then(|| format!("{}:\n{said}", relative.display()))
}

#[test]
fn every_case_says_what_is_recorded() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let mut cases = Vec::new();
    for folder in CHECKED.iter().chain(&EXECUTED) {
        sources(&tests.join(folder), &mut cases);
    }
    cases.sort();
    let next = AtomicUsize::new(0);
    let wrong = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Some(found) = judge(&tests, case) {
                        wrong.lock().unwrap_or_else(|e| panic!("{e}")).push(found);
                    }
                }
            });
        }
    });
    let mut wrong = wrong.into_inner().unwrap_or_else(|e| panic!("{e}"));
    wrong.sort();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
