//! The commands: `check`, `test`, `build`, `fmt`, packages and limits.

use super::*;

/// A directory holding one project, emptied first.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("proj")).unwrap_or_else(|e| panic!("{e}"));
    for (file, source) in files {
        std::fs::write(dir.join(file), source).unwrap_or_else(|e| panic!("{e}"));
    }
    dir
}

#[test]
fn a_trap_in_a_project_is_placed_in_its_own_file() {
    let dir = project(
        "place",
        &[
            ("proj/lunitte.toml", ""),
            (
                "proj/main.lun",
                "use m;\nfn main() {\n    emit m::half(0);\n}\n",
            ),
            (
                "proj/m.lun",
                "pub fn half(by: u32) -> u32 {\n    return 2 / by;\n}\n",
            ),
        ],
    );
    let (_, err, status) = outcome(&mut lunitte(&dir, &["run", "proj"]));
    assert_eq!(status, Some(2), "{err}");
    assert!(err.starts_with("proj/m.lun:2:5:"), "{err}");
}

#[test]
fn check_refuses_what_run_cannot_compile() {
    let dir = project(
        "refused",
        &[(
            "p.lun",
            r"fn f<T>(x: T, n: u64) { if n > 0 { f([x], n - 1); } }
fn main() { f(1 as u64, 3); emit 1; }
",
        )],
    );
    for command in ["check", "run"] {
        let (_, err, status) = outcome(&mut lunitte(&dir, &[command, "p.lun"]));
        assert_eq!(status, Some(2), "{command}: {err}");
        assert!(err.contains("without end"), "{command}: {err}");
    }
}

#[test]
fn a_closed_pipe_ends_run_quietly() {
    let dir = project(
        "pipe",
        &[("p.lun", "fn main() { for i in 0..100000 { emit i; } }\n")],
    );
    let mut child = lunitte(&dir, &["run", "p.lun"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(out.status.code(), Some(141));
}

/// The count of calls does not bound large frames, so a built program looks at
/// the stack it has left, and says so instead of crashing.
#[test]
fn a_built_program_with_large_frames_stops_cleanly() {
    // Read from a list that the call writes to, so each value has to be kept
    // and the frame stays large.
    let locals: Vec<String> = (0..3000).map(|i| format!("let v{i} = a[{i}];\n")).collect();
    let used: Vec<String> = (0..3000).map(|i| format!("s = s + v{i} % 7;\n")).collect();
    let (locals, used) = (locals.concat(), used.concat());
    let source = format!(
        "fn r(a: &mut []u64, n: u64) -> u64 {{
            if n == 0 {{ return 0; }}
            {locals}a[n as usize % 3000] = n;
            let below = r(a, n - 1);
            let mut s: u64 = below % 1000;
            {used}return s;
        }}
        fn main() {{
            let mut a: []u64 = [];
            for i: u64 in 0..3000 {{ a.push(i); }}
            emit r(&mut a, 9000);
        }}"
    );
    let dir = project("frames", &[("p.lun", &source)]);
    for program in built(&dir, "p.lun", "p") {
        let (_, err, status) = outcome(&mut Command::new(program));
        assert_eq!(status, Some(2), "{err}");
        assert!(err.contains("stack overflow"), "{err}");
    }
}

#[test]
fn what_ships_is_formatted() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let said = outcome(&mut lunitte(
        &root,
        &["fmt", "--check", "examples", "formats"],
    ));
    assert_eq!(said, (String::new(), String::new(), Some(0)));
}

/// A dependency's `use` is relative to it, in `check`, `run` and `build`.
#[test]
fn packages_build_and_run() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("packages");
    let write = |file: &str, text: &str| {
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap_or(&dir)).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(file, text).unwrap_or_else(|e| panic!("{e}"));
    };
    write(
        "app/lunitte.toml",
        "[project]\nentry = \"main.lun\"\n[dependencies]\nshapes = { path = \"../shapes\" }\n",
    );
    write(
        "app/main.lun",
        "use shapes::area;\nuse shapes::square::Square;\nfn main() { emit area(Square { side: 3 }); }\n",
    );
    write("shapes/lunitte.toml", "");
    write(
        "shapes/main.lun",
        "use square::Square;\npub fn area(s: Square) -> u64 { return s.side * s.side; }\n",
    );
    write("shapes/square.lun", "pub struct Square { pub side: u64 }\n");
    let app = dir.join("app");
    let said = outcome(&mut lunitte(&app, &["run", "."]));
    assert_eq!(said, ("9\n".to_owned(), String::new(), Some(0)));
    for program in built(&app, ".", "p") {
        assert_eq!(outcome(&mut Command::new(program)), said);
    }
    write(
        "shapes/square.lun",
        "pub struct Square { pub side: nope }\n",
    );
    let wrong = outcome(&mut lunitte(&app, &["check", "main.lun"]));
    assert!(wrong.1.contains("square.lun:1:"), "{}", wrong.1);
}

#[test]
fn each_test_function_runs_on_its_own() {
    let file = std::env::temp_dir().join(format!("lunitte_tests_{}.lun", std::process::id()));
    let source = "@test fn breaks() { assert(1 == 2); }\n@test fn holds() { assert(true); }\n\
                  fn main() { emit \"not run\"; }\n";
    std::fs::write(&file, source).unwrap_or_else(|e| panic!("{e}"));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lunitte"))
        .arg("test")
        .arg(&file)
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let _ = std::fs::remove_file(&file);
    let said = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("FAILED  breaks"), "{said}");
    assert!(
        said.ends_with("ok      holds\n1 passed, 1 failed\n"),
        "{said}"
    );
}

#[test]
fn a_test_reads_the_files_it_names_and_runs_built_too() {
    let dir = std::env::temp_dir().join(format!("lunitte-native-tests-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("fx")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("fx/a.txt"), "hello").unwrap_or_else(|e| panic!("{e}"));
    let source = dir.join("t.lun");
    std::fs::write(
        &source,
        r#"use std::File;

fn size(path: Path) -> u64 ! IoError
    with cap::read(path)
{
    let file = try File::open(path, OpenMode::ReadOnly);
    return file.binary().len() as u64;
}

fn main() {}

@test
fn plain() { emit "from a test"; assert(1 + 1 == 2); }

@test(args: ["fx/a.txt"])
fn reads(args: []Path) -> void ! IoError
    with cap::read(args[0])
{
    assert((try size(args[0])) == 5);
}

@test(args: ["fx/missing"])
fn absent(args: []Path) -> void ! IoError
    with cap::read(args[0])
{
    let n = try size(args[0]);
}

@test
fn fails() { assert(false); }
"#,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let report = |native: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lunitte"));
        command.env("LUNITTE_RT", runtime_library());
        command.arg("test").arg(&source);
        if native {
            command.arg("--native");
        }
        let done = command.output().unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8_lossy(&done.stdout).into_owned();
        (
            done.status.code(),
            text.replace(&dir.display().to_string(), ""),
        )
    };
    let ran = report(false);
    assert!(ran.1.contains("ok      reads"), "{ran:?}");
    assert!(ran.1.contains("2 passed, 2 failed"), "{ran:?}");
    let built = report(true);
    assert_eq!(ran.0, built.0);
    assert_eq!(ran.1.lines().last(), built.1.lines().last(), "{built:?}");
    // A link that leaves the directory is not followed, there or not.
    #[cfg(unix)]
    {
        for (link, to) in [
            ("fx/a.txt", "/etc/hosts"),
            ("fx/missing", "/nowhere/at/all"),
        ] {
            let _ = std::fs::remove_file(dir.join(link));
            std::os::unix::fs::symlink(to, dir.join(link)).unwrap_or_else(|e| panic!("{e}"));
        }
        let linked = report(false);
        assert_eq!(linked.1.matches("leads outside").count(), 2, "{linked:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The limits end a program the same way run and built, after what it emitted.
#[test]
fn a_program_is_stopped_at_its_limits() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("limits");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let grows = "let mut all: []str = [];\n while true { all.push(\"0123456789012345678\"); }";
    let spins = "let mut n: u64 = 0;\n while true { n = n ^ 1; }";
    let cases = [
        (
            "grows",
            grows,
            "--max-memory",
            "8M",
            "LUNITTE_MAX_MEMORY",
            "memory limit exceeded",
        ),
        (
            "spins",
            spins,
            "--timeout",
            "0.3",
            "LUNITTE_TIMEOUT",
            "time limit exceeded",
        ),
    ];
    for (name, body, flag, value, variable, message) in cases {
        let file = format!("{name}.lun");
        let source = format!("fn main() -> void {{\n emit 1;\n {body}\n}}\n");
        std::fs::write(dir.join(&file), &source).unwrap_or_else(|e| panic!("{e}"));
        let wanted = ("1\n".to_owned(), format!("error: {message}\n"), Some(2));
        let run = outcome(&mut lunitte(&dir, &["run", flag, value, &file]));
        assert_eq!(run, wanted, "{name}");
        for program in built(&dir, &file, name) {
            let native = outcome(Command::new(&program).env(variable, value));
            assert_eq!(native, wanted, "{}", program.display());
        }

        // In `test` each test has the limits to itself: the next one runs.
        let tests = format!("@test\nfn stopped() {{\n {body}\n}}\n@test\nfn after() {{}}\n");
        std::fs::write(dir.join(&file), tests).unwrap_or_else(|e| panic!("{e}"));
        for native in [false, true] {
            let mut args = vec!["test", file.as_str(), flag, value];
            if native {
                args.push("--native");
            }
            let tested = outcome(lunitte(&dir, &args).env("LUNITTE_RT", runtime_library()));
            assert_eq!(tested.2, Some(1), "{name}: {}{}", tested.0, tested.1);
            assert!(tested.0.contains(message), "{name}: {}", tested.0);
            assert!(
                tested.0.contains("1 passed, 1 failed"),
                "{name}: {}",
                tested.0
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn formatting_writes_only_the_file_it_was_given() {
    use std::os::unix::fs::symlink;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fmt-links");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let untidy = "fn main() {\nemit 1;\n}\n";
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    std::fs::write(dir.join("a.lun"), untidy).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("victim"), "kept").unwrap_or_else(|e| panic!("{e}"));
    // What a downloaded project could leave where a temporary file would go.
    symlink("victim", dir.join("a.lun.tmp")).unwrap_or_else(|e| panic!("{e}"));
    symlink("a.lun", dir.join("link.lun")).unwrap_or_else(|e| panic!("{e}"));
    let said = outcome(&mut lunitte(&dir, &["fmt", "link.lun"]));
    assert_eq!(said.2, Some(0), "{}", said.1);
    assert_eq!(read("victim"), "kept");
    assert!(read("a.lun").contains("    emit 1;"));
    assert!(dir.join("link.lun").is_symlink());
    assert!(!dir.join("a.lun").is_symlink());
}

#[test]
fn a_command_of_one_file_refuses_a_second() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for command in ["lex", "parse", "check", "fetch", "update"] {
        let said = outcome(&mut lunitte(dir, &[command, "a.lun", "b.lun"]));
        assert_eq!(said.2, Some(2), "{command}: {}{}", said.0, said.1);
        assert!(said.1.contains("usage"), "{command}: {}", said.1);
    }
}

#[test]
fn a_reader_that_left_is_not_a_crash() {
    let mut child = lunitte(Path::new("."), &["--help"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    drop(child.stdout.take());
    let done = child.wait_with_output().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(String::from_utf8_lossy(&done.stderr), "");
}

#[test]
fn the_examples_pass_their_tests_and_the_tour_runs_both_ways() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for example in ["examples/audit.lun", "examples/tour.lun"] {
        for native in [None, Some("--native")] {
            let mut args = vec!["test", example];
            args.extend(native);
            let done = outcome(lunitte(&repo, &args).env("LUNITTE_RT", runtime_library()));
            assert_eq!(done.2, Some(0), "{example} {native:?}: {done:?}");
        }
    }
    let fixtures = repo.join("examples/fixtures");
    let args = ["run", "../tour.lun", "tiny.png", "hello.zip", "../fixtures"];
    let ran = outcome(&mut lunitte(&fixtures, &args));
    assert_eq!(ran.2, Some(0), "{ran:?}");
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tour");
    let exe_name = exe.to_string_lossy();
    let built = outcome(
        lunitte(&fixtures, &["build", "../tour.lun", "-o", &exe_name])
            .env("LUNITTE_RT", runtime_library()),
    );
    assert_eq!(built.2, Some(0), "{built:?}");
    let native = outcome(Command::new(&exe).current_dir(&fixtures).args(&args[2..]));
    assert_eq!(native, ran);
    expected("tour", &ran);
}

#[test]
fn check_compiles_what_nothing_calls() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("uncalled");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let deep = format!("{}u8", "[]".repeat(40));
    let source = format!("fn never(x: {deep}) {{ emit x; }}\n");
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let (_, err, code) = outcome(&mut lunitte(&dir, &["check", "p.lun"]));
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("a type this deep"), "{err}");
}

/// Calls all of the standard library. A method is called on a variable named
/// after its class, so that the test below can tell which were.
const ALL_OF_STD: &str = r#"
use std::{Archive, Digest, Directory, File};

format Byte { sig @0 { b"ab" } layout { a: u8 } meta { a: layout.a } }

fn main(args: []Path) -> void ! IoError, BoundsError, ParseError
    with cap::read(args[0]), cap::write(args[0]), cap::read(args[1]), cap::read(args[2])
{
    let mut file = try File::open(args[0], OpenMode::ReadWrite);
    try file.write_all_at(0 as Offset, b"abcd");
    try file.flush();
    emit (file.path(), file.matches(Byte));
    for chunk in try file.stream(3) { emit chunk; }

    let binary = file.binary();
    emit binary.len();
    for chunk in try binary.stream(3) { emit chunk; }

    let mut cursor = binary.cursor();
    try cursor.seek(0 as Offset);
    try cursor.skip(1 as Length);
    try cursor.align(2 as Length);
    emit (cursor.position(), cursor.remaining());
    emit (try cursor.peek::<u8>(), try cursor.read::<u8>());

    let mut digest = Digest::sha256();
    digest.update(b"abc");
    emit digest.finalize().encode(Encoding::Hex);

    let directory = try Directory::open(args[1]);
    for found in try directory.walk() { emit found.path(); }
    try directory.close();

    let archive = try Archive::open(args[2]);
    for entry in archive.entries() { emit entry.path(); }
    try archive.close();

    let report = inspect file { path, identity, structure using Byte, meta using Byte };
    emit (report.path, report.meta);
    let identity = report.identity;
    emit (identity.sig, identity.matches(Byte));
    let structure = report.structure;
    emit structure.ok;
    emit "a".compare("b");
    try file.close();
    emit structure.err;
}
"#;

#[test]
fn every_member_of_the_standard_library_runs() {
    // What `std.lun` declares is called above, so none can be left without code.
    let std = include_str!("../../../lunitte-typecheck/src/std.lun");
    let tokens = lunitte_syntax::lex(std).unwrap_or_else(|e| panic!("{e}"));
    let std = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    for item in &std.items {
        let lunitte_syntax::Item::Class(class) = item else {
            continue;
        };
        let of = if class.name == "InspectReport" {
            "report".to_owned()
        } else {
            class.name.to_lowercase()
        };
        for method in &class.methods {
            let name = &method.name;
            let called = if method.receiver.is_some() {
                [format!("{of}.{name}("), format!("{of}.{name}::<")]
            } else {
                [format!("{}::{name}(", class.name), format!("{of}::{name}(")]
            };
            assert!(
                called.iter().any(|call| ALL_OF_STD.contains(call.as_str())),
                "{}::{name} is not called",
                class.name
            );
        }
        for field in &class.fields {
            let read = format!("{of}.{}", field.name);
            assert!(ALL_OF_STD.contains(&read), "{read} is not read");
        }
    }

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("std");
    std::fs::create_dir_all(dir.join("folder")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), ALL_OF_STD).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("folder/one"), "1").unwrap_or_else(|e| panic!("{e}"));
    let zip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fixtures/hello.zip");
    std::fs::copy(zip, dir.join("a.zip")).unwrap_or_else(|e| panic!("{e}"));
    let args = ["data", "folder", "a.zip"];
    let fresh = || std::fs::write(dir.join("data"), "xxxx").unwrap_or_else(|e| panic!("{e}"));

    fresh();
    let mut run = vec!["run", "p.lun"];
    run.extend(args);
    let ran = outcome(lunitte(&dir, &run).env("LUNITTE_GC_STRESS", "1"));
    expected("std", &ran);
    for program in built(&dir, "p.lun", "p") {
        fresh();
        let native = outcome(
            Command::new(program)
                .current_dir(&dir)
                .args(args)
                .env("LUNITTE_GC_STRESS", "1"),
        );
        assert_eq!(native, ran);
    }
}

#[test]
fn what_is_said_can_be_read_by_a_machine() {
    let dir = std::env::temp_dir().join(format!("lunitte-json-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let write = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).unwrap_or_else(|e| panic!("{e}"));
    };
    write("bad.lun", "fn main() {\n    emit nope;\n}\n");
    let said = outcome(&mut lunitte(&dir, &["check", "--json", "bad.lun"]));
    let first: serde_json::Value =
        serde_json::from_str(&said.1).unwrap_or_else(|e| panic!("{e}: {}", said.1));
    assert_eq!(first["code"], "E1004");
    assert_eq!((&first["line"], &first["column"]), (&2.into(), &10.into()));

    write("t.lun", "@test\nfn holds() {}\n");
    let said = outcome(&mut lunitte(&dir, &["test", "t.lun", "--json"]));
    assert_eq!(said.0.lines().count(), 2, "{}", said.0);
    assert!(said.0.contains("\"passed\":true"), "{}", said.0);

    // What follows the file of `run` is the program's.
    write("a.lun", "fn main(args: []str) {\n    emit args;\n}\n");
    let said = outcome(&mut lunitte(&dir, &["run", "a.lun", "--json"]));
    assert!(said.0.contains("--json"), "{said:?}");
}

#[test]
fn lint_says_what_is_likely_a_mistake() {
    let dir = std::env::temp_dir().join(format!("lunitte-lint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let write = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).unwrap_or_else(|e| panic!("{e}"));
    };
    write(
        "bad.lun",
        "fn lost() {}\n\nfn main() {\n    let unused = 1;\n    let mut fixed = 2;\n    \
         emit fixed;\n    return;\n    emit 3;\n}\n",
    );
    let said = outcome(&mut lunitte(&dir, &["lint", "bad.lun"]));
    assert_eq!(said.2, Some(1), "{}", said.1);
    for code in ["W0101", "W0102", "W0103", "W0104"] {
        assert!(said.1.contains(code), "{code}: {}", said.1);
    }

    write(
        "good.lun",
        "fn main() {\n    let mut n = 1;\n    n = n + 1;\n    let _kept = 0;\n    emit n;\n}\n",
    );
    let said = outcome(&mut lunitte(&dir, &["lint", "good.lun"]));
    assert_eq!(said.2, Some(0), "{}", said.1);
}

#[test]
fn doctor_says_what_is_missing() {
    let dir = std::env::temp_dir().join(format!("lunitte-doctor-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let mut command = lunitte(&dir, &["doctor"]);
    command.env("LUNITTE_RT", runtime_library());
    let said = outcome(&mut command);
    assert_eq!(said.2, Some(0), "{}{}", said.0, said.1);

    std::fs::write(
        dir.join("lunitte.toml"),
        "[project]\nentry = \"gone.lun\"\n",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let said = outcome(command.env("CC", "no-such-compiler"));
    assert_eq!(said.2, Some(1), "{}", said.0);
    for check in ["toolchain", "configuration", "environment"] {
        let line = said.0.lines().find(|l| l.contains(check));
        assert!(
            line.is_some_and(|l| l.starts_with("fail")),
            "{check}: {}",
            said.0
        );
    }
}
