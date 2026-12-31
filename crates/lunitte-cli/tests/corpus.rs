//! `tests/formats/`: what `inspect` says of each file must be what is kept next
//! to it. Set `LUNITTE_BLESS` to write the reports again after a deliberate
//! change.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Folder, and the format declared in `formats/<folder>.lun`.
const FORMATS: [(&str, &str); 7] = [
    ("aiff", "Aiff"),
    ("elf", "Elf64"),
    ("mp4", "Mp4"),
    ("png", "Png"),
    ("text", "Text"),
    ("wav", "Wave"),
    ("zip", "Zip"),
];

fn files(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("{}: {e}", folder.display()))
        .map(|entry| entry.unwrap_or_else(|e| panic!("{e}")).path())
        .filter(|path| path.extension().is_none_or(|e| e != "report"))
        .collect();
    files.sort();
    files
}

#[test]
fn every_file_of_the_corpus_is_judged_as_recorded() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut wrong = Vec::new();
    for (folder, format) in FORMATS {
        for (kind, status) in [("valid", 0), ("corrupted", 1), ("malformed", 1)] {
            let found = files(&root.join(format!("tests/formats/{folder}/{kind}")));
            assert!(!found.is_empty(), "no {kind} files for {folder}");
            for path in found {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                // Relative, so that the report is the same on every machine.
                let file = format!("tests/formats/{folder}/{kind}/{name}");
                let done = Command::new(env!("CARGO_BIN_EXE_lunitte"))
                    .args(["inspect", &format!("formats/{folder}.lun"), format, &file])
                    .current_dir(&root)
                    .output()
                    .unwrap_or_else(|e| panic!("{e}"));
                let said = String::from_utf8_lossy(&done.stdout);
                let report = root.join(format!("{file}.report"));
                if std::env::var_os("LUNITTE_BLESS").is_some() {
                    std::fs::write(&report, said.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
                }
                let kept = std::fs::read_to_string(&report).unwrap_or_default();
                if done.status.code() != Some(status) || said != kept {
                    wrong.push(format!("{file}: status {}\n{said}", done.status));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_bundled_format_has_a_corpus() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundled: Vec<String> = files(&root.join("formats"))
        .iter()
        .filter(|p| p.extension().is_some_and(|x| x == "lun"))
        .map(|p| p.file_stem().unwrap_or_default().to_string_lossy().into())
        .collect();
    assert_eq!(bundled, FORMATS.map(|(folder, _)| folder.to_owned()));
}
