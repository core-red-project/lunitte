//! Reading, linking and checking a program.

use super::{
    EXIT_ERROR, ExitCode, Facts, Item, MANIFEST, Manifest, Mode, Path, PathBuf, Program, Project,
    Span, fs, io, packages, position,
};

// `build`, which WebAssembly lacks, is what reads `name` and `sources`.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) struct Target {
    /// The file to start from.
    pub(super) entry: String,
    /// What `build` calls the executable.
    pub(super) name: String,
}

/// A file as given, or the entry of the project in a directory.
pub(super) fn target(path: &str) -> Result<Target, String> {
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
pub(super) fn project(path: &str) -> (PathBuf, Vec<String>) {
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
pub(super) fn module_file(path: &str, module: &str) -> PathBuf {
    let root = project(path).0;
    let segments: Vec<String> = module.split("::").map(str::to_owned).collect();
    match Project::open(&root, Mode::Offline) {
        Ok(packages) => packages.file(&segments),
        // Already reported: the program does not load.
        Err(_) => root.join(module),
    }
}

/// `file:line:column:` for a position in the root file or an imported module.
pub(super) fn locate(path: &str, module: &str, span: Option<Span>) -> String {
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
pub(super) struct Source {
    pub(super) module: Vec<String>,
    pub(super) path: String,
    pub(super) text: String,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) struct Loaded {
    pub(super) target: Target,
    pub(super) program: Program,
    pub(super) facts: Facts,
    /// Every file read, the root first.
    pub(super) sources: Vec<Source>,
}

pub(super) fn load(path: &str) -> Result<Loaded, ExitCode> {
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
pub(super) struct Problem {
    /// The module it is in, empty for the root file.
    pub(super) module: String,
    pub(super) span: Option<Span>,
    pub(super) label: &'static str,
    pub(super) message: String,
}

pub(super) type Analysed = Result<(Program, Facts), Vec<Problem>>;

/// Parses, links and type checks the program whose root file is `path` and says
/// `source`. `read` gives the text of the other files. The files read are
/// returned even when the program is wrong.
pub(super) fn analyse(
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

pub(super) fn analyse_into(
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
pub(super) fn link(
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
pub(super) fn lowers(program: &Program, facts: &Facts) -> Result<(), Problem> {
    let main =
        program.items.iter().zip(&program.modules).any(
            |(item, module)| matches!(item, Item::Fn(f) if f.name == "main" && module.is_empty()),
        );
    // What `run` would, then what the tests do.
    let root = if main {
        lunitte_ir::lower(program, facts).map(drop)
    } else {
        Ok(())
    };
    root.and_then(|()| lunitte_ir::lower_tests(program, facts).map(drop))
        // Last, so that what a root reaches is reported as `run` would.
        .and_then(|()| lunitte_ir::lower_all(program, facts))
        .map_err(|e| Problem {
            module: e.module,
            span: e.span,
            label: "error",
            message: e.message,
        })
}
