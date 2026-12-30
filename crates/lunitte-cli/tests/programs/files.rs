//! Files, formats, codecs and archives.

use super::*;

#[test]
fn directories() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir-walk");
    std::fs::create_dir_all(dir.join("tree/sub")).unwrap_or_else(|e| panic!("{e}"));
    for name in ["tree/b", "tree/a", "tree/sub/c"] {
        std::fs::write(dir.join(name), name).unwrap_or_else(|e| panic!("{e}"));
    }
    std::fs::write(
        dir.join("p.lun"),
        r"use std::Directory;

fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
    let root = try Directory::open(args[0]);
    for file in try root.walk() {
        emit (file.path(), file.binary().len());
        for chunk in try file.stream(64) { emit chunk; }
    }
    try root.close();
    let again = try root.walk();
    emit again.len();
}
",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let env = |command: &mut Command| outcome(command.env("LUNITTE_GC_STRESS", "1"));
    let said = env(&mut lunitte(&dir, &["run", "p.lun", "tree"]));
    expected("directories", &said);
    for program in built(&dir, "p.lun", "p") {
        let native = env(Command::new(program).current_dir(&dir).arg("tree"));
        assert_eq!(native, said);
    }
    assert!(said.1.contains("ClosedResource"), "{said:?}");
}

#[test]
fn a_cursor_read_and_a_report_do_not_mix() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir-mix");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let source = r#"format T { sig @0 { b"AB" } layout { magic: [2]u8, n: u8 } meta { count: layout.n } }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let mut c = file.binary().cursor();
    let t = try c.read::<T>();
    match inspect file using T {
        Ok(found) -> { let mut a = found; a = t; emit a; },
        Err(e) -> emit e,
    }
}
"#;
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let (out, err, code) = outcome(&mut lunitte(&dir, &["run", "p.lun", "x"]));
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("cannot be held with what"), "{err}");
}

/// `inspect` has no program to run: the codecs a `format` names run on their own.
#[test]
fn inspect_runs_codecs_without_a_main() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir-inspect-codecs");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let spec = |body: &str| {
        format!(
            "class Ten implements Codec<u64> {{
                pub fn decode(&self, input: &mut Cursor) -> u64 ! ParseError {{ {body} }}
                pub fn encode(&self, value: u64, out: &mut Writer) -> void ! IoError {{}}
            }}
            format Magic {{ layout {{ size: [1]u8 via Ten }} meta {{ size: layout.size, }} }}"
        )
    };
    std::fs::write(dir.join("data"), [3]).unwrap_or_else(|e| panic!("{e}"));
    let reads = "emit \"decoding\"; let mut n: u64 = 0;
        match input.read::<u8>() { Ok(b) -> { n = b as u64 * 10; }, Err(e) -> {}, } return n;";
    std::fs::write(dir.join("ok.lun"), spec(reads)).unwrap_or_else(|e| panic!("{e}"));
    let (out, err, code) = outcome(&mut lunitte(&dir, &["inspect", "ok.lun", "Magic", "data"]));
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(
        out.starts_with("decoding\n") && out.contains("meta.size: 30"),
        "{out}"
    );
    let fails = "let z: u64 = 0; return 1 / z;";
    std::fs::write(dir.join("bad.lun"), spec(fails)).unwrap_or_else(|e| panic!("{e}"));
    let (out, err, code) = outcome(&mut lunitte(&dir, &["inspect", "bad.lun", "Magic", "data"]));
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(
        err.contains("trap: in codec `Ten`: division by zero"),
        "{err}"
    );
}
