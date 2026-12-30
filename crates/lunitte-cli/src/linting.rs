//! `lunitte lint`: what is allowed and is still likely a mistake.

use super::{EXIT_INVALID, ExitCode, Loaded, Problem, Span, load, module_file, project, warned};
use lunitte_syntax::ast::Visibility;
use lunitte_syntax::{Item, TokenKind};

pub(super) fn run_lint(path: &str) -> ExitCode {
    let loaded = match load(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let path = loaded.target.entry.as_str();
    let mut found: Vec<Problem> = loaded.facts.lints.iter().map(warned).collect();
    found.extend(unused(&loaded));
    for problem in &mut found {
        if problem.code == "W0101" {
            problem.help = Some("start its name with `_` if that is meant".to_owned());
        }
    }
    // What a dependency does is for its own project to say.
    let root = project(path).0;
    found.retain(|p| p.module.is_empty() || module_file(path, &p.module).starts_with(&root));
    found.sort_by_key(|p| (p.module.clone(), p.span.map(|s| s.start)));
    for problem in &found {
        eprint!("{}", problem.show(path));
    }
    // The warnings were written as the program was read.
    let count = found.len() + loaded.facts.warnings.len();
    if count == 0 {
        say!("ok: {path} has nothing to report");
        ExitCode::SUCCESS
    } else {
        eprintln!("{count} findings");
        ExitCode::from(EXIT_INVALID)
    }
}

/// Private functions and imports that nothing names. A name counts as used
/// wherever it is written again, so this errs towards saying nothing.
fn unused(loaded: &Loaded) -> Vec<Problem> {
    let files: Vec<(String, Vec<(String, Span)>)> = loaded
        .sources
        .iter()
        .enumerate()
        .map(|(n, source)| {
            let module = if n == 0 {
                String::new()
            } else {
                source.module.join("::")
            };
            // It was read to get this far.
            let tokens = lunitte_syntax::lex(&source.text).unwrap_or_default();
            let words = tokens
                .into_iter()
                .map(|t| match t.kind {
                    TokenKind::Ident(word) => (word, t.span),
                    TokenKind::Semi => (";".to_owned(), t.span),
                    TokenKind::Comma => (",".to_owned(), t.span),
                    TokenKind::RBrace => ("}".to_owned(), t.span),
                    _ => (String::new(), t.span),
                })
                .collect();
            (module, words)
        })
        .collect();
    let written = |name: &str| {
        let all = files.iter().flat_map(|f| &f.1);
        all.filter(|w| w.0 == name).count()
    };

    let mut found = Vec::new();
    let program = &loaded.program;
    for (n, item) in program.items.iter().enumerate() {
        let Item::Fn(f) = item else { continue };
        let public =
            program.exported.get(n).copied().unwrap_or(true) || f.visibility == Visibility::Public;
        // Linking may have qualified it with its module.
        let name = f.name.rsplit("::").next().unwrap_or(&f.name);
        if !public
            && f.annotations.is_empty()
            && name != "main"
            && !name.starts_with('_')
            && written(name) == 1
        {
            found.push(Problem::new(
                program.modules.get(n).cloned().unwrap_or_default(),
                program.spans.get(n).copied(),
                "W0104",
                format!("function `{name}` is never used"),
            ));
        }
    }
    for (module, words) in &files {
        let mut importing = false;
        for (at, (word, _)) in words.iter().enumerate() {
            if word == "use" {
                importing = true;
            } else if importing && matches!(word.as_str(), ";" | "," | "}") {
                importing = word != ";";
                let Some((name, span)) = words.get(at.wrapping_sub(1)) else {
                    continue;
                };
                let named = words.iter().filter(|w| &w.0 == name).count();
                if !name.is_empty() && !matches!(name.as_str(), "}" | ";") && named == 1 {
                    found.push(Problem::new(
                        module.clone(),
                        Some(*span),
                        "W0105",
                        format!("`{name}` is imported and never used"),
                    ));
                }
            }
        }
    }
    found
}
