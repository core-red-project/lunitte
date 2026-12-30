//! Files, formats, codecs and archives.

use super::*;

#[test]
fn files_read_write_and_stream() {
    let ((out, err, code), left) = agrees_on_file(
        "files",
        r#"
use std::File;

fn size(path: Path) -> u64 ! IoError, BoundsError with cap::read(path) {
    let file = try File::open(path, OpenMode::ReadOnly);
    defer file.close();
    let mut n: u64 = 0;
    for chunk in try file.stream(7) {
        emit chunk;
        n = n + chunk.len() as u64;
    }
    return n;
}

fn main(args: []Path) -> void ! IoError, BoundsError
    with cap::read(args[0]), cap::write(args[0])
{
    emit try size(args[0]);
    let mut file = try File::open(args[0], OpenMode::ReadWrite);
    defer file.close();
    let bytes = file.binary();
    emit (bytes.len(), try bytes[2..6], try bytes[0..=1] == b"01");
    try file.write_all_at(2 as Offset, b"XY");
    try file.flush();
    emit try bytes[0..8];
    match bytes[10..40] { Ok(_) -> emit 1, Err(e) -> emit e, }
    try file.write_all_at(19 as Offset, b"too long");
}
"#,
        b"0123456789abcdefghij",
    );
    assert_eq!(code, Some(1), "{out}{err}");
    assert_eq!(left, b"01XY456789abcdefghij", "{out}{err}");
}

#[test]
fn cursors_and_formats() {
    let png = include_str!("../../../../formats/png.lun");
    let source = format!(
        r#"use std::File;
format Pair {{ layout {{ a: u16be, b: u8, }} }}
{png}
struct Header {{ magic: []u8, version: u16 }}
fn head(file: &File) -> Header ! ParseError, BoundsError {{
    let mut c = file.binary().cursor();
    let magic = try c.read::<[4]u8>();
    let version = try c.read::<u16be>();
    emit (c.position(), c.remaining());
    try c.seek(0 as Offset);
    emit try c.peek::<u8>();
    try c.skip(2 as Length);
    try c.align(8 as Length);
    emit c.position();
    let count = try c.read::<u8>();
    emit try c.read::<[count]u8>();
    let pair = try c.read::<Pair>();
    emit (pair.a, pair.b);
    emit pair;
    match c.read::<[9000]u32le>() {{ Ok(v) -> emit v, Err(e) -> emit e, }}
    match c.seek(100000 as Offset) {{ Ok(_) -> emit 1, Err(e) -> emit e, }}
    return Header {{ magic: magic, version: version }};
}}
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {{
    let file = try File::open(args[0], OpenMode::ReadOnly);
    defer file.close();
    emit try head(&file);
    emit file.matches(Png);
    match inspect file using Png {{
        Ok(png) -> {{
            emit png.ihdr.data.width + png.meta.height;
            emit png.ihdr.kind;
            emit png.ihdr.data;
            emit png.chunks.len();
            for chunk in png.chunks {{ emit chunk.kind; }}
        }},
        Err(FormatError::Integrity) -> emit "bad checksum",
        Err(e) -> emit e,
    }}
}}
"#
    );
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDAT\x08\xd7c\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82";
    let ((out, err, code), _) = agrees_on_file("formats", &source, png);
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(out.contains("b\"IHDR\""), "{out}");
    let mut broken = png.to_vec();
    broken[29] ^= 0xFF;
    let ((out, ..), _) = agrees_on_file("formats-broken", &source, &broken);
    assert!(out.contains("bad checksum"), "{out}");
    let mut other = png.to_vec();
    other[1] = b'Q';
    let ((out, ..), _) = agrees_on_file("formats-other", &source, &other);
    assert!(out.contains("false\nFormatError::Signature"), "{out}");
}

#[test]
fn archives_and_digests() {
    let ((out, err, code), _) = agrees_on_file(
        "zip",
        r"use std::{Archive, Digest};

fn main(args: []Path) -> void ! IoError, BoundsError with cap::read(args[0]) {
    let archive = try Archive::open(args[0]);
    defer archive.close();
    let all = archive.entries();
    for i in 0..2 {
        for entry in all {
            let mut size: usize = 0;
            let mut hasher = Digest::sha256();
            for chunk in try entry.stream(100) {
                size = size + chunk.len();
                hasher.update(chunk);
            }
            let digest = hasher.finalize();
            emit (entry.path(), size, digest.encode(Encoding::Hex), digest.encode(Encoding::Base64));
            if i == 0 && size == 14 {
                let part = try entry.binary()[0..4];
                emit (entry.binary().len(), part.encode(Encoding::Utf8));
            }
            if size == 1024 && i == 1 {
                for c in try all[0].stream(64) { emit c.len(); }
                break;
            }
        }
    }
    match File::open(args[0], OpenMode::ReadOnly) {
        Ok(f) -> { emit f.path(); try f.close(); },
        Err(e) -> emit e,
    }
    for entry in all {
        for chunk in try entry.stream(8) { emit chunk.len(); }
    }
}
",
        b"\x50\x4b\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x21\x50\x47\xee\x08\x5a\x0e\x00\x00\x00\x0e\x00\x00\x00\x05\x00\x00\x00\x61\x2e\x74\x78\x74\x68\x6f\x6c\x61\x20\x68\x6f\x6c\x61\x20\x68\x6f\x6c\x61\x50\x4b\x03\x04\x14\x00\x00\x00\x08\x00\x00\x00\x21\x50\x26\x4c\x0b\xb7\x18\x01\x00\x00\x00\x04\x00\x00\x09\x00\x00\x00\x64\x69\x72\x2f\x62\x2e\x62\x69\x6e\x63\x60\x64\x62\x66\x61\x65\x63\xe7\xe0\xe4\xe2\xe6\xe1\xe5\xe3\x17\x10\x14\x12\x16\x11\x15\x13\x97\x90\x94\x92\x96\x91\x95\x93\x57\x50\x54\x52\x56\x51\x55\x53\xd7\xd0\xd4\xd2\xd6\xd1\xd5\xd3\x37\x30\x34\x32\x36\x31\x35\x33\xb7\xb0\xb4\xb2\xb6\xb1\xb5\xb3\x77\x70\x74\x72\x76\x71\x75\x73\xf7\xf0\xf4\xf2\xf6\xf1\xf5\xf3\x0f\x08\x0c\x0a\x0e\x09\x0d\x0b\x8f\x88\x8c\x8a\x8e\x89\x8d\x8b\x4f\x48\x4c\x4a\x4e\x49\x4d\x4b\xcf\xc8\xcc\xca\xce\xc9\xcd\xcb\x2f\x28\x2c\x2a\x2e\x29\x2d\x2b\xaf\xa8\xac\xaa\xae\xa9\xad\xab\x6f\x68\x6c\x6a\x6e\x69\x6d\x6b\xef\xe8\xec\xea\xee\xe9\xed\xeb\x9f\x30\x71\xd2\xe4\x29\x53\xa7\x4d\x9f\x31\x73\xd6\xec\x39\x73\xe7\xcd\x5f\xb0\x70\xd1\xe2\x25\x4b\x97\x2d\x5f\xb1\x72\xd5\xea\x35\x6b\xd7\xad\xdf\xb0\x71\xd3\xe6\x2d\x5b\xb7\x6d\xdf\xb1\x73\xd7\xee\x3d\x7b\xf7\xed\x3f\x70\xf0\xd0\xe1\x23\x47\x8f\x1d\x3f\x71\xf2\xd4\xe9\x33\x67\xcf\x9d\xbf\x70\xf1\xd2\xe5\x2b\x57\xaf\x5d\xbf\x71\xf3\xd6\xed\x3b\x77\xef\xdd\x7f\xf0\xf0\xd1\xe3\x27\x4f\x9f\x3d\x7f\xf1\xf2\xd5\xeb\x37\x6f\xdf\xbd\xff\xf0\xf1\xd3\xe7\x2f\x5f\xbf\x7d\xff\xf1\xf3\xd7\xef\x3f\x7f\xff\xfd\x67\x18\xf5\xff\xa8\xff\x47\xb0\xff\x01\x50\x4b\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x21\x50\xfb\x48\x1a\x05\x07\x00\x00\x00\x07\x00\x00\x00\x03\x00\x00\x00\x62\x61\x64\x72\x70\x6f\x69\x6c\x65\x64\x50\x4b\x01\x02\x14\x03\x14\x00\x00\x00\x00\x00\x00\x00\x21\x50\x47\xee\x08\x5a\x0e\x00\x00\x00\x0e\x00\x00\x00\x05\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x80\x01\x00\x00\x00\x00\x61\x2e\x74\x78\x74\x50\x4b\x01\x02\x14\x03\x14\x00\x00\x00\x08\x00\x00\x00\x21\x50\x26\x4c\x0b\xb7\x18\x01\x00\x00\x00\x04\x00\x00\x09\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x80\x01\x31\x00\x00\x00\x64\x69\x72\x2f\x62\x2e\x62\x69\x6e\x50\x4b\x01\x02\x14\x03\x14\x00\x00\x00\x00\x00\x00\x00\x21\x50\xfb\x48\x1a\x05\x07\x00\x00\x00\x07\x00\x00\x00\x03\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x80\x01\x70\x01\x00\x00\x62\x61\x64\x50\x4b\x05\x06\x00\x00\x00\x00\x03\x00\x03\x00\x9b\x00\x00\x00\x98\x01\x00\x00\x00\x00",
    );
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(err.contains("IoError::Corrupted"), "{err}");
}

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
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{}{}", built.0, built.1);
    let native = env(Command::new(dir.join("p")).current_dir(&dir).arg("tree"));
    assert_eq!(native, said);
    assert!(said.1.contains("ClosedResource"), "{said:?}");
}

#[test]
fn layered_inspect() {
    let ((out, err, code), _) = agrees_on_file(
        "layers",
        r#"format T { sig @0 { b"AB" } layout { magic: [2]u8, n: u8 } meta { count: layout.n } }
format U { sig @0 { b"ZZ" } layout { magic: [2]u8, big: u32le } meta { big: layout.big } }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let r = inspect file { identity, structure using T, meta using T, meta { size } };
    emit r;
    emit (r.structure, r.structure.ok, r.identity, r.identity.sig, r.identity.matches(T));
    emit r.meta;
    let s = inspect file { structure using U };
    emit s;
    emit s.structure.err;
    emit s.structure.err == FormatError::Bounds;
    let mut c = file.binary().cursor();
    let t = try c.read::<T>();
    emit t;
    emit s.identity;
}
"#,
        b"AB\x03",
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("there is no `identity` here"), "{err}");
}

#[test]
fn user_codecs() {
    let ((out, err, code), _) = agrees_on_file(
        "codecs",
        r#"class Sum implements Codec<u32> {
    pub fn decode(&self, input: &mut Cursor) -> u32 ! ParseError {
        emit "summing";
        let mut total: u32 = 0;
        while input.remaining() > 0 {
            match input.read::<u8>() {
                Ok(b) -> { total = total + b as u32; },
                Err(e) -> { return Err(ParseError::Truncated); },
            }
        }
        return total;
    }
    pub fn encode(&self, value: u32, out: &mut Writer) -> void ! IoError {}
}
class Word implements Codec<str> {
    pub fn decode(&self, input: &mut Cursor) -> str ! ParseError {
        match input.read::<Inner>() {
            Ok(inner) -> {
                if inner.value > 100 { return "big"; }
                return "small";
            },
            Err(e) -> { return Err(ParseError::Truncated); },
        }
    }
    pub fn encode(&self, value: str, out: &mut Writer) -> void ! IoError {}
}
class Lazy implements Codec<[]u8> {
    pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError { return b"x"; }
    pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
}
format Inner { layout { value: [2]u8 via Sum } }
format Outer { layout { a: [2]u8 via Sum, w: [2]u8 via Word, rest: [2]u8 via Sum } }
format Short { layout { a: [2]u8 via Lazy } }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let mut c = file.binary().cursor();
    emit try c.peek::<Outer>();
    let o = try c.read::<Outer>();
    emit (o.a, o.w, o.rest, c.position());
    match inspect file using Outer {
        Ok(found) -> emit found.rest,
        Err(e) -> emit e,
    }
    try c.seek(0);
    match c.read::<Short>() {
        Ok(s) -> emit s.a,
        Err(e) -> emit e,
    }
    match inspect file using Short {
        Ok(s) -> emit s.a,
        Err(e) -> emit e,
    }
}
"#,
        b"\x01\x02\x60\x07\x05\x05",
    );
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(out.contains("big"), "{out}");
}

#[test]
fn showing_what_holds_files() {
    let ((out, err, code), _) = agrees_on_file(
        "handles",
        r"class H {
    let f: File;
    let n: u32;
    pub fn of(f: File) -> H { return H { f: f, n: 1 }; }
}
struct S { b: Binary, c: Cursor }
fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
    let f = try File::open(args[0], OpenMode::ReadOnly);
    emit H::of(f);
    emit f;
    emit (f.binary(), f.binary().cursor(), f.stream(2));
    emit S { b: f.binary(), c: f.binary().cursor() };
    emit Digest::sha256();
}
",
        b"abc",
    );
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(out.starts_with("H { f: data, n: 1 }"), "{out}");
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

#[test]
fn codecs_of_every_type() {
    let ((out, err, code), _) = agrees_on_file(
        "codec-types",
        r#"class Big implements Codec<u128> {
    pub fn decode(&self, input: &mut Cursor) -> u128 ! ParseError { match input.read::<u8>() { Ok(b) -> return 18446744073709551615 - b as u128, Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: u128, out: &mut Writer) -> void ! IoError {}
}
class Neg implements Codec<i128> {
    pub fn decode(&self, input: &mut Cursor) -> i128 ! ParseError { match input.read::<u8>() { Ok(b) -> return -(b as i128), Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: i128, out: &mut Writer) -> void ! IoError {}
}
class Half implements Codec<f64> {
    pub fn decode(&self, input: &mut Cursor) -> f64 ! ParseError { match input.read::<u8>() { Ok(b) -> return b as f64 / 2.0, Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: f64, out: &mut Writer) -> void ! IoError {}
}
class Q implements Codec<f128> {
    pub fn decode(&self, input: &mut Cursor) -> f128 ! ParseError { match input.read::<u8>() { Ok(b) -> return b as f128, Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: f128, out: &mut Writer) -> void ! IoError {}
}
class Words implements Codec<[]str> {
    pub fn decode(&self, input: &mut Cursor) -> []str ! ParseError { match input.read::<u8>() { Ok(b) -> return ["a", "b"], Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: []str, out: &mut Writer) -> void ! IoError {}
}
class Grid implements Codec<[][]u128> {
    pub fn decode(&self, input: &mut Cursor) -> [][]u128 ! ParseError { match input.read::<u8>() { Ok(b) -> return [[1, b as u128], []], Err(e) -> return Err(ParseError::Truncated), } }
    pub fn encode(&self, value: [][]u128, out: &mut Writer) -> void ! IoError {}
}
format F { layout { a: [1]u8 via Big, b: [1]u8 via Neg, c: [1]u8 via Half, d: [1]u8 via Q, e: [1]u8 via Words, f: [1]u8 via Grid } }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let mut c = file.binary().cursor();
    let f = try c.read::<F>();
    emit f;
    emit (f.a - 1, f.b * 3, f.c + 0.25, f.e.len(), f.f[0][1]);
}
"#,
        &[1, 2, 3, 4, 5, 6, 7, 8],
    );
    assert_eq!(code, Some(0), "{out}{err}");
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

#[test]
fn a_codec_that_cannot_fail_and_reads_without_meta() {
    let ((out, err, code), _) = agrees_on_file(
        "codec-infallible",
        r"class Seven implements Codec<u32> {
    pub fn decode(&self, input: &mut Cursor) -> u32 {
        match input.read::<u16le>() { Ok(v) -> return v as u32, Err(_) -> return 0, }
    }
    pub fn encode(&self, value: u32, out: &mut Writer) -> void ! IoError {}
}
format F { layout { x: [2]u8 via Seven } }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let mut c = file.binary().cursor();
    emit try c.read::<F>();
    match inspect file using F {
        Ok(found) -> {
            let mut a = found;
            c = file.binary().cursor();
            a = try c.read::<F>();
            emit a;
        },
        Err(e) -> emit e,
    }
}
",
        b"ab",
    );
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(out, "{ x: 25185 }\n{ x: 25185 }\n");
}

/// A ZIP of stored entries, the `n`th being 10 bytes of value `n`.
fn stored_zip(entries: u8) -> Vec<u8> {
    let crc = |data: &[u8]| {
        !data.iter().fold(!0_u32, |crc, b| {
            (0..8).fold(crc ^ u32::from(*b), |c, _| {
                (c >> 1) ^ (0xEDB8_8320 & 0_u32.wrapping_sub(c & 1))
            })
        })
    };
    let (mut zip, mut directory) = (Vec::new(), Vec::new());
    for n in 0..entries {
        let (name, data) = (format!("e{n:02}"), [n; 10]);
        let at = u32::try_from(zip.len()).unwrap_or_else(|e| panic!("{e}"));
        // Version, flags, method, time and date, then CRC, sizes and name length.
        let mut common = [20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0].to_vec();
        common.extend(crc(&data).to_le_bytes());
        common.extend([10, 0, 0, 0, 10, 0, 0, 0, 3, 0, 0, 0]);
        zip.extend(b"PK\x03\x04");
        zip.extend(&common);
        zip.extend(name.bytes().chain(data));
        directory.extend(b"PK\x01\x02\x14\x03");
        directory.extend(&common);
        directory.extend([0; 10]);
        directory.extend(at.to_le_bytes());
        directory.extend(name.bytes());
    }
    let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
    end.extend([entries, 0, entries, 0]);
    for n in [directory.len(), zip.len()] {
        end.extend(
            u32::try_from(n)
                .unwrap_or_else(|e| panic!("{e}"))
                .to_le_bytes(),
        );
    }
    end.extend([0, 0]);
    [zip, directory, end].concat()
}

/// More entries than stay decompressed, read in turns.
#[test]
fn many_archive_entries_in_turns() {
    let ((out, err, code), _) = agrees_on_file(
        "zip-turns",
        r"use std::Archive;

fn main(args: []Path) -> void ! IoError, BoundsError with cap::read(args[0]) {
    let archive = try Archive::open(args[0]);
    let all = archive.entries();
    let mut sum: u64 = 0;
    for i in 0..3 {
        for entry in all {
            let part = try entry.binary()[0..1];
            for byte in part { sum = sum + byte as u64; }
            let again = try all[0].binary()[9..10];
            for byte in again { sum = sum + byte as u64; }
        }
    }
    emit sum;
    try archive.close();
    for entry in all { emit (try entry.binary()[0..1]).len(); }
}
",
        &stored_zip(20),
    );
    assert!(out.starts_with("570\n"), "{out}{err}");
    assert_ne!(code, Some(0), "{out}{err}");
}

#[test]
fn lazy_fields_stay_in_the_file() {
    let ((out, err, code), _) = agrees_on_file(
        "lazy",
        r"use std::Digest;

format Blob {
    layout {
        size: u8,
        @lazy data: [size]u8,
    }
    meta { body: layout.data, length: len(layout.data) }
}

format Outer {
    layout { size: u8, @lazy inner: [size]u8 }
}

fn main(args: []Path) -> void ! IoError, FormatError, BoundsError, ParseError with cap::read(args[0]), cap::write(args[0]) {
    let mut file = try File::open(args[0], OpenMode::ReadWrite);
    let b = try inspect file using Blob;
    emit (b.data.len(), b.meta.body.len(), b.meta.length, b.data);
    emit (try b.data[0..4]).encode(Encoding::Utf8);
    let mut c = b.data.cursor();
    emit (try c.read::<[5]u8>()).encode(Encoding::Utf8);
    emit (c.position(), c.remaining());
    let mut hasher = Digest::sha256();
    for chunk in try b.data.stream(3) { hasher.update(chunk); }
    emit hasher.finalize().encode(Encoding::Hex);

    // A range of a range.
    let mut inside = b.data.cursor();
    let nested = try inside.read::<Outer>();
    emit (nested.inner.len(), (try nested.inner[0..3]).encode(Encoding::Utf8));

    // What was inspected is no longer what the file holds.
    let patch = try b.data[0..1];
    try file.write_all_at(2 as Offset, patch);
    emit b.data.len();
    emit (try b.data[0..1]).len();
}
",
        b"\x0c\x0bhello world",
    );
    assert_ne!(code, Some(0), "{out}{err}");
}

#[test]
fn lazy_fields_are_not_read_from_a_codec_input() {
    let ((out, err, code), _) = agrees_on_file(
        "lazy-codec",
        r"format Inner { layout { @lazy data: [2]u8 } }

class Peeks implements Codec<u64> {
    pub fn decode(&self, input: &mut Cursor) -> u64 ! ParseError {
        match input.read::<Inner>() {
            Ok(inner) -> { return inner.data.len() as u64; },
            Err(e) -> { return 0; },
        }
    }
    pub fn encode(&self, value: u64, out: &mut Writer) -> void ! IoError {}
}

format Outer { layout { n: [2]u8 via Peeks } }

fn main(args: []Path) -> void ! IoError, FormatError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    emit (try inspect file using Outer).n;
}
",
        b"ab",
    );
    assert_ne!(code, Some(0), "{out}{err}");
    assert!(err.contains("input of a codec"), "{out}{err}");
}

/// Handles that are dropped give their numbers away; those still held keep
/// naming what they named. Every collection here frees something.
#[test]
fn dropped_handles_are_freed_and_held_ones_keep_their_own() {
    let ((out, err, code), _) = agrees_on_file(
        "handles-freed",
        r"use std::{Archive, Digest};

format Blob {
    layout { size: u8, @lazy data: [size]u8 }
}

struct Kept { digest: Digest, cursor: Cursor, body: Binary }

fn digest_of(data: []u8) -> Digest {
    let mut digest = Digest::sha256();
    digest.update(data);
    return digest;
}

fn keep(path: Path) -> Kept ! IoError, FormatError, ParseError, BoundsError with cap::read(path) {
    // The file is closed, and only its range and cursor are kept.
    let file = try File::open(path, OpenMode::ReadOnly);
    let blob = try inspect file using Blob;
    let mut cursor = blob.data.cursor();
    emit (try cursor.read::<u8>());
    return Kept { digest: digest_of(try blob.data[0..2]), cursor: cursor, body: blob.data };
}

fn main(args: []Path) -> void ! IoError, FormatError, ParseError, BoundsError with cap::read(args[0]) {
    let mut kept = try keep(args[0]);
    let archive_of = try File::open(args[0], OpenMode::ReadOnly);
    let mut sizes: []usize = [];
    for i in 0..40 {
        let file = try File::open(args[0], OpenMode::ReadOnly);
        let blob = try inspect file using Blob;
        let mut cursor = blob.data.cursor();
        try cursor.skip(1 as Length);
        for chunk in try blob.data.stream(3) { sizes.push(chunk.len()); }
        let digest = digest_of(try blob.data[0..1]).finalize();
        if i == 39 {
            emit (try cursor.read::<u8>(), digest.encode(Encoding::Hex), sizes.len());
        }
        try file.close();
    }
    emit (try kept.cursor.read::<u8>(), kept.body.len(), (try kept.body[0..3]).len());
    emit kept.digest.finalize().encode(Encoding::Hex);
    emit archive_of.path();
    try archive_of.close();
}
",
        b"\x05hello",
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn a_format_computes_meta_or_says_it_cannot() {
    let ((out, err, code), _) = agrees_on_file(
        "meta",
        r#"
use std::File;

format Good {
    layout { n: u8, d: [n]u8 }
    meta { first: layout.d[0], even: !(layout.n % 2 == 1), mask: ~layout.n & 7 }
}
format Short { layout { n: u8, d: [n]u8 } meta { tenth: layout.d[9] } }
format Refused { sig @0 { b"XX" } layout { n: u8 } meta { n: layout.n } }

fn main(args: []Path) -> void ! IoError, FormatError with cap::read(args[0]) {
    let file = try File::open(args[0], OpenMode::ReadOnly);
    defer file.close();
    let good = try inspect file using Good;
    emit good.meta;
    let refused = inspect file { structure using Refused, meta using Refused };
    emit (refused.structure.ok, refused.meta);
    let short = inspect file { structure using Short, meta using Short };
    emit (short.structure.ok, short.meta);
    let typed = try inspect file using Short;
    emit typed.meta;
}
"#,
        b"\x02ab",
    );
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(err.contains("FormatError"), "{err}");
}

#[test]
fn a_report_and_its_meta_are_values() {
    let ((out, err, code), _) = agrees_on_file(
        "reports",
        r"
use std::File;

format Sized { layout { n: u8, d: [n]u8 } meta { n: layout.n, tenth: layout.d[9] } }
format Other { layout { z: u8 } meta { z: layout.z } }

struct Kept { report: InspectReport, older: []Metadata }

fn id<T>(x: T) -> T { return x; }

fn look(path: Path) -> InspectReport ! IoError with cap::read(path) {
    let file = try File::open(path, OpenMode::ReadOnly);
    defer file.close();
    return inspect file { structure using Sized, meta using Sized, meta using Other };
}

fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
    let report = try look(args[0]);
    let file = try File::open(args[0], OpenMode::ReadOnly);
    let sized = inspect file { meta { size } };
    emit Kept { report: report, older: [report.meta, sized.meta] };
    emit (id(report.meta) == report.meta, report.meta == sized.meta);
    emit [report, id(try look(args[0]))][1].structure.ok;
    emit sized.structure;
}
",
        b"\x02ab",
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("there is no `structure` here"), "{err}");
}
