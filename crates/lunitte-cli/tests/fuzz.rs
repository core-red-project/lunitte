//! Damaged files, sources and manifests must be refused, never crash. The same
//! seed gives the same cases; `LUNITTE_FUZZ=<n>` runs `n` of them.

use std::path::{Path, PathBuf};
use std::process::Command;

const CASES: u64 = 400;

/// xorshift64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n.max(1) as u64).unwrap_or(0)
    }

    fn damage(&mut self, data: &mut Vec<u8>) {
        for _ in 0..1 << self.below(4) {
            let at = self.below(data.len() + 1);
            let end = |n: usize| (at + n).min(data.len());
            match self.below(5) {
                0 => {
                    if let Some(byte) = data.get_mut(at) {
                        *byte ^= 1 << self.below(8);
                    }
                }
                // Lengths and offsets as large, as small or as signed as can be.
                1 => {
                    let value = [[0xFF; 4], [0; 4], [0x7F, 0xFF, 0xFF, 0xFF], [0, 0, 0, 0x80]];
                    data.splice(at..end(4), value[self.below(4)]);
                }
                2 => data.truncate(at),
                3 => {
                    let copy = data[..self.below(32).min(data.len())].to_vec();
                    data.splice(at..at, copy);
                }
                _ => drop(data.splice(at..end(8), [0xFF; 8])),
            }
        }
    }
}

/// The files of `folder` that end in `extension`, in order.
fn files(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("{}: {e}", folder.display()))
        .map(|entry| entry.unwrap_or_else(|e| panic!("{e}")).path())
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .collect();
    found.sort();
    found
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn write(path: &Path, data: &[u8]) {
    std::fs::write(path, data).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// What to damage, and the command that then reads it.
struct Seed {
    data: Vec<u8>,
    /// The damaged file, in the directory of the run.
    file: &'static str,
    args: Vec<String>,
}

/// The valid files of the corpus, the sources of the repository, the programs
/// that read a file and a manifest.
fn seeds(repo: &Path, dir: &Path) -> Vec<Vec<Seed>> {
    let formats = [
        ("aiff", "Aiff"),
        ("elf", "Elf64"),
        ("mp4", "Mp4"),
        ("png", "Png"),
        ("text", "Text"),
        ("wav", "Wave"),
        ("zip", "Zip"),
    ];
    let mut inspected = Vec::new();
    for (folder, name) in formats {
        let valid = repo.join(format!("tests/formats/{folder}/valid"));
        for path in std::fs::read_dir(valid).unwrap_or_else(|e| panic!("{e}")) {
            let path = path.unwrap_or_else(|e| panic!("{e}")).path();
            if path.extension().is_some_and(|e| e == "report") {
                continue;
            }
            let spec = repo.join(format!("formats/{folder}.lun"));
            let spec = spec.display().to_string();
            inspected.push(Seed {
                data: read(&path),
                file: "input",
                args: vec!["inspect".into(), spec, name.into(), "input".into()],
            });
        }
    }

    let mut sources = files(&repo.join("examples"), "lun");
    sources.extend(files(&repo.join("formats"), "lun"));
    sources.extend(files(&repo.join("tests/runtime"), "lun"));
    let sources: Vec<Seed> = sources
        .iter()
        .flat_map(|path| {
            [vec!["check"], vec!["parse"], vec!["fmt", "--check"]].map(|command| {
                let mut args: Vec<String> = command.into_iter().map(Into::into).collect();
                args.push("input.lun".into());
                Seed {
                    data: read(path),
                    file: "input.lun",
                    args,
                }
            })
        })
        .collect();

    // The programs are whole; what they read is damaged.
    let programs: Vec<Seed> = files(&repo.join("tests/runtime"), "input")
        .iter()
        .map(|input| {
            let program = input.with_extension("lun");
            let name = program.file_name().unwrap_or_default().to_string_lossy();
            write(&dir.join(name.as_ref()), &read(&program));
            let args = ["run", "--timeout", "10", "--max-memory", "256M"];
            let mut args: Vec<String> = args.map(Into::into).into();
            args.extend([name.into_owned(), "data".into()]);
            Seed {
                data: read(input),
                file: "data",
                args,
            }
        })
        .collect();

    let manifest = Seed {
        data: b"[project]\nname = \"p\"\nentry = \"main.lun\"\n[dependencies]\n\
                a = { path = \"../a\" }\nb = { git = \"https://example.invalid/b\", tag = \"v1\" }\n"
            .to_vec(),
        file: "lunitte.toml",
        args: vec!["check".into(), "main.lun".into()],
    };
    write(&dir.join("main.lun"), b"fn main() {}\n");
    vec![inspected, sources, programs, vec![manifest]]
}

#[test]
fn damaged_input_is_refused_not_crashed_on() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fuzz");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let groups = seeds(&repo, &dir);
    let cases = std::env::var("LUNITTE_FUZZ")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(CASES);
    for case in 0..cases {
        let mut random = Random(case.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        // Each kind of input gets its share, however many seeds it has.
        let group = &groups[random.below(groups.len())];
        let seed = &group[random.below(group.len())];
        let mut data = seed.data.clone();
        random.damage(&mut data);
        let input = dir.join(seed.file);
        write(&input, &data);
        let done = Command::new(env!("CARGO_BIN_EXE_lunitte"))
            .args(&seed.args)
            .current_dir(&dir)
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        let said = String::from_utf8_lossy(&done.stderr);
        assert!(
            matches!(done.status.code(), Some(0..=2)) && !said.contains("panicked"),
            "case {case}, kept in {}, `{}`: {} {said}",
            input.display(),
            seed.args.join(" "),
            done.status,
        );
        // The manifest of one case is not that of the next.
        let _ = std::fs::remove_file(dir.join("lunitte.toml"));
    }
}
