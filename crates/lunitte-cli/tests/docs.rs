//! The documentation stays true: links lead somewhere, the programs written in
//! it pass `check`, every example does too, and the reference names the whole
//! standard library.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The files under `dir` with this extension.
fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap_or_else(|e| panic!("{e}")).path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|x| x == extension) {
            out.push(path);
        }
    }
}

fn pages() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for dir in [
        "docs",
        "examples",
        "formats",
        "wasm",
        "fuzz/fuzz_targets",
        "bench",
        "tests",
    ] {
        files(&repo().join(dir), "md", &mut all);
    }
    for page in [
        "README.md",
        "ARCHITECTURE.md",
        "CHANGELOG.md",
        "fuzz/README.md",
    ] {
        all.push(repo().join(page));
    }
    all
}

fn check(file: &Path) -> Result<(), String> {
    let done = Command::new(env!("CARGO_BIN_EXE_lunitte"))
        .arg("check")
        .arg(file)
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    if done.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&done.stderr).into_owned())
}

#[test]
fn links_lead_somewhere() {
    let mut broken = Vec::new();
    for page in pages() {
        let text = read(&page);
        // Code is not Markdown: `a[0](x)` is no link.
        let prose = text.split("```").step_by(2).collect::<String>();
        for part in prose.split("](").skip(1) {
            let link = part.split(')').next().unwrap_or_default();
            let target = link.split('#').next().unwrap_or_default();
            if target.is_empty() || target.contains("://") || target.contains(' ') {
                continue;
            }
            if !page.with_file_name(target).exists() {
                broken.push(format!("{}: {link}", page.display()));
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
}

/// A `lunitte` block with a `main` is a whole program.
#[test]
fn programs_in_the_documentation_check() {
    let scratch = std::env::temp_dir().join(format!("lunitte-docs-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap_or_else(|e| panic!("{e}"));
    let mut wrong = Vec::new();
    let mut count = 0;
    for page in pages() {
        for block in read(&page).split("\n```lunitte\n").skip(1) {
            let code = block.split("\n```").next().unwrap_or_default();
            if !code.contains("fn main(") {
                continue;
            }
            count += 1;
            let file = scratch.join(format!("block{count}.lun"));
            std::fs::write(&file, code).unwrap_or_else(|e| panic!("{e}"));
            if let Err(said) = check(&file) {
                wrong.push(format!("{}:\n{said}", page.display()));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(count > 0, "no program was found");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_example_checks() {
    let mut programs = Vec::new();
    files(&repo().join("examples"), "lun", &mut programs);
    for program in programs {
        // A module of a project is checked through its entry.
        if program.ends_with("shapes/geometry.lun") {
            continue;
        }
        if let Err(said) = check(&program) {
            panic!("{}:\n{said}", program.display());
        }
    }
}

#[test]
fn the_reference_names_the_whole_standard_library() {
    let reference = read(&repo().join("docs/reference/standard-library.md"));
    let std = read(&repo().join("crates/lunitte-typecheck/src/std.lun"));
    let mut words = std
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty());
    while let Some(word) = words.next() {
        if matches!(word, "fn" | "class" | "enum" | "interface" | "let") {
            let name = words.next().unwrap_or_default();
            let found = reference
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == name);
            assert!(found, "`{name}` is not in the reference");
        }
    }
}
