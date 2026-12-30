//! How a problem of a program is shown.

use super::{Path, PathBuf, Span, fs, module_file, position};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Set once, from the command line: how what is said is written, and how much.
static JSON: AtomicBool = AtomicBool::new(false);
static VERBOSE: AtomicBool = AtomicBool::new(false);

/// Takes `--json` and `--verbose` out of the arguments of `command`. What
/// follows the file of `run` belongs to the program.
pub(super) fn flags(command: &str, args: &mut Vec<String>) {
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "--json" => JSON.store(true, Ordering::Relaxed),
            "--verbose" => VERBOSE.store(true, Ordering::Relaxed),
            limit => {
                if command == "run" {
                    if !limit.starts_with("--") {
                        return;
                    }
                    // Its value.
                    at += 1;
                }
                at += 1;
                continue;
            }
        }
        args.remove(at);
    }
}

/// With `--verbose`, says what `step` did and how long it took since `start`.
pub(super) fn step(start: Instant, step: impl FnOnce() -> String) {
    if VERBOSE.load(Ordering::Relaxed) {
        let taken = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("verbose: {} ({taken:.1} ms)", step());
    }
}

/// One test, and why it failed.
pub(super) fn test(name: &str, failure: Option<&str>) {
    if JSON.load(Ordering::Relaxed) {
        let passed = failure.is_none();
        say!(
            "{}",
            serde_json::json!({"test": name, "passed": passed, "message": failure})
        );
    } else if let Some(failure) = failure {
        say!("FAILED  {name}: {failure}");
    } else {
        say!("ok      {name}");
    }
}

/// One thing `doctor` looked at.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn check(name: &str, state: &str, detail: &str) {
    if JSON.load(Ordering::Relaxed) {
        say!(
            "{}",
            serde_json::json!({"check": name, "state": state, "detail": detail})
        );
    } else {
        say!("{state:<5} {name:<14} {detail}");
    }
}

pub(super) fn totals(passed: usize, failed: usize) {
    if JSON.load(Ordering::Relaxed) {
        say!(
            "{}",
            serde_json::json!({"passed": passed, "failed": failed})
        );
    } else {
        say!("{passed} passed, {failed} failed");
    }
}

/// Something wrong with a program, or worth saying of it.
#[derive(Clone)]
pub(super) struct Problem {
    /// The module it is in, empty for the root file.
    pub(super) module: String,
    pub(super) span: Option<Span>,
    /// `E` and four digits for an error, `W` for a warning.
    pub(super) code: &'static str,
    pub(super) message: String,
    pub(super) note: Option<String>,
    pub(super) help: Option<String>,
}

impl Problem {
    pub(super) fn new(
        module: String,
        span: Option<Span>,
        code: &'static str,
        message: String,
    ) -> Self {
        Self {
            module,
            span,
            code,
            message,
            note: None,
            help: None,
        }
    }

    pub(super) fn severity(&self) -> &'static str {
        if self.code.starts_with('W') {
            "warning"
        } else {
            "error"
        }
    }

    /// The file it is in, of a program whose root file is `path`.
    pub(super) fn file(&self, path: &str) -> PathBuf {
        if self.module.is_empty() {
            return PathBuf::from(path);
        }
        let file = module_file(path, &self.module);
        // Shorter to read when it is below where the command runs.
        std::env::current_dir()
            .ok()
            .and_then(|here| file.strip_prefix(here).ok().map(Path::to_path_buf))
            .unwrap_or(file)
    }

    /// The whole of what is said of it, ending in a line break.
    pub(super) fn show(&self, path: &str) -> String {
        let file = self.file(path);
        // Read again only to report it.
        let text = fs::read_to_string(&file).unwrap_or_default();
        let file = file.display().to_string();
        if JSON.load(Ordering::Relaxed) {
            json(self, &file, &text)
        } else {
            render(self, &file, &text)
        }
    }
}

/// One object on a line. Lines and columns count characters from 1; the end is
/// past the last one.
fn json(problem: &Problem, file: &str, text: &str) -> String {
    let at = |offset: usize| {
        let place = position(text, offset);
        let (line, column) = place.split_once(':')?;
        Some((line.parse::<u64>().ok()?, column.parse::<u64>().ok()?))
    };
    let span = problem.span.filter(|s| s.end <= text.len());
    let start = span.and_then(|s| at(s.start));
    let end = span.and_then(|s| at(s.end));
    let said = serde_json::json!({
        "severity": problem.severity(),
        "code": problem.code,
        "message": problem.message,
        "file": file,
        "line": start.map(|p| p.0),
        "column": start.map(|p| p.1),
        "end_line": end.map(|p| p.0),
        "end_column": end.map(|p| p.1),
        "note": problem.note,
        "help": problem.help,
    });
    format!("{said}\n")
}

/// ```text
/// error[E1004]: undefined identifier `nope`
///   --> main.lun:4:10
///    |
///  4 |     emit nope;
///    |          ^^^^
/// ```
fn render(problem: &Problem, file: &str, text: &str) -> String {
    let mut out = format!(
        "{}[{}]: {}\n",
        problem.severity(),
        problem.code,
        problem.message
    );
    // The number the margin has to hold.
    let mut width = 1;
    let span = problem.span.filter(|s| s.start <= text.len());
    let place = span.map(|s| position(text, s.start));
    if let Some(place) = &place {
        width = place.split(':').next().map_or(1, str::len);
    }
    let margin = " ".repeat(width + 1);
    // Under the space after the number.
    let bar = " ".repeat(width + 2);
    let _ = match &place {
        Some(place) => writeln!(out, "{margin}--> {file}:{place}"),
        None => writeln!(out, "{margin}--> {file}"),
    };
    if let (Some(span), Some(place)) = (span, &place)
        && !text.is_empty()
    {
        let start = text.as_bytes()[..span.start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let line = text[start..].split('\n').next().unwrap_or_default();
        // What is underlined ends with its first line.
        let end = span.end.clamp(span.start, start + line.len());
        // A tab is shown as wide as it is counted.
        let shown = |part: &str| part.replace('\t', "    ");
        let before = shown(text.get(start..span.start).unwrap_or_default());
        let under = shown(text.get(span.start..end).unwrap_or_default());
        let number = place.split(':').next().unwrap_or_default();
        let _ = writeln!(out, "{bar}|");
        let _ = writeln!(out, " {number:>width$} | {}", shown(line).trim_end());
        let _ = writeln!(
            out,
            "{bar}| {}{}",
            " ".repeat(before.chars().count()),
            "^".repeat(under.chars().count().max(1))
        );
    }
    for (label, said) in [("note", &problem.note), ("help", &problem.help)] {
        if let Some(said) = said {
            let _ = writeln!(out, "{bar}= {label}: {said}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Problem, Span, render};

    #[test]
    fn what_is_wrong_is_underlined() {
        let mut problem = Problem::new(
            String::new(),
            Some(Span { start: 18, end: 22 }),
            "E1004",
            "undefined identifier `nope`".to_owned(),
        );
        problem.help = Some("did you mean `note`?".to_owned());
        assert_eq!(
            render(&problem, "a.lun", "fn main() {\n\temit nope;\n}\n"),
            "error[E1004]: undefined identifier `nope`\n  --> a.lun:2:7\n   |\n \
             2 |     emit nope;\n   |          ^^^^\n   = help: did you mean `note`?\n"
        );
    }
}
