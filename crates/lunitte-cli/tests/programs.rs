//! `run` and the executable of `build` say the same, and what `expected/` keeps.
//! Both collect before every allocation, so a missed root shows.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

type Outcome = (String, String, Option<i32>);

fn outcome(command: &mut Command) -> Outcome {
    let out = command.output().unwrap_or_else(|e| panic!("{e}"));
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

fn lunitte(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunitte"));
    command.current_dir(dir).args(args);
    command
}

/// A test run leaves the runtime's library in `deps/`, under a hashed name.
/// Built once: a second `cargo build` replaces the file while a link reads it.
fn runtime_library() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let built = Path::new(env!("CARGO_BIN_EXE_lunitte")).with_file_name("liblunitte_rt.a");
            // Always: a library left from an earlier build would be linked as it is.
            let mut cargo = Command::new(env!("CARGO"));
            cargo.args(["build", "-p", "lunitte-rt"]);
            if !cfg!(debug_assertions) {
                cargo.arg("--release");
            }
            assert!(cargo.status().is_ok_and(|s| s.success()));
            built
        })
        .clone()
}

/// What a program must say, kept in `expected/`. Set `LUNITTE_BLESS` to write
/// it again after a deliberate change.
fn expected(name: &str, said: &impl std::fmt::Debug) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/expected/{name}.txt"));
    let said = format!("{said:?}\n").replace("\\n", "\n");
    if std::env::var_os("LUNITTE_BLESS").is_some() {
        std::fs::write(&file, &said).unwrap_or_else(|e| panic!("{e}"));
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(said, kept, "{name}");
}

/// What `run` and the built program say, which must be the same and expected.
fn agrees(name: &str, source: &str) -> Outcome {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ir-{name}"));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let said = outcome(lunitte(&dir, &["run", "p.lun"]).env("LUNITTE_GC_STRESS", "1"));
    expected(name, &said);
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{name}: {}{}", built.0, built.1);
    let native = outcome(Command::new(dir.join("p")).env("LUNITTE_GC_STRESS", "1"));
    assert_eq!(native, said, "{name}: compiled\n{source}");
    said
}

const OBJECTS: &str = r#"
struct Bag { name: str, items: []u64 }
impl Bag {
    fn add(&mut self, v: u64) { self.items.push(v); }
    fn total(&self) -> u64 { let mut t: u64 = 0; for v in self.items { t = t + v; } return t; }
}
class Node { pub let value: u64; pub let mut next: Node?; }
open class Shape { pub let id: u64; pub open fn area(&self) -> u64 { return 0; } }
class Square extends Shape {
    pub let side: u64;
    @override pub fn area(&self) -> u64 { return self.side * self.side; }
}
interface Named { fn name(&self) -> str; fn hello(&self) { emit ("hello", self.name()); } }
class Dog implements Named { pub fn name(&self) -> str { return "dog"; } }
struct Pair<T> { a: T, b: T }
fn swap<T>(p: Pair<T>) -> Pair<T> { return Pair { a: p.b, b: p.a }; }
fn build(n: u64) -> Node? {
    if n == 0 { return None; }
    let rest = build(n - 1);
    return Some(Node { value: n, next: rest });
}
fn walk(start: Node?) -> u64 {
    let mut total: u64 = 0;
    let mut at = start;
    while true {
        match at { Some(node) -> { total = total + node.value; at = node.next; }, None -> { break; }, }
    }
    return total;
}
fn main() {
    let mut bag = Bag { name: "numbers", items: [] };
    for i: u64 in 0..20 { bag.add(i); }
    let copy = bag;
    bag.add(100);
    emit (bag.total(), copy.total());
    emit copy;
    emit walk(build(30));
    let shapes: []Shape = [Square { id: 1, side: 3 }, Shape { id: 2 }, Square { id: 3, side: 5 }];
    let mut sum: u64 = 0;
    for s in shapes { sum = sum + s.area(); }
    emit sum;
    emit Dog { };
    let d = Dog { };
    d.hello();
    emit swap(Pair { a: "x", b: "y" });
    emit swap(Pair { a: 1, b: 2 });
    let mut grid: [][]u64 = [];
    for i: u64 in 0..5 { let mut row: []u64 = []; row.push(i); row.push(i * i); grid.push(row); }
    let before = grid;
    grid[2][1] = 99;
    emit grid;
    emit before;
    let mut bytes = b"abc";
    let kept = bytes;
    bytes.push(100);
    bytes[0] = 65;
    emit (bytes, kept, bytes == kept, kept == b"abc");
    let three: []u64 = [1, 2, 3];
    let maybe = Some(three);
    emit maybe;
    let pairs = [(1, "one"), (2, "two")];
    emit pairs;
    let signed: i8 = -100;
    emit (signed, signed as i64 / 7, ~5, -(9 % 4), 1 << 3, 200 >> 2);
}
"#;

#[test]
fn objects_generics_and_value_semantics() {
    let (out, ..) = agrees("objects", OBJECTS);
    assert!(out.contains("Bag { name: \"numbers\""), "{out}");
}

#[test]
fn enums_and_match() {
    agrees(
        "enums",
        r#"
enum Tree { Leaf, Node(Tree, u64, Tree) }
enum Kind { Text(str), Data([]u8), Empty }
impl Kind {
    fn size(&self) -> usize {
        match self { Text(_) -> return 1, Data(d) -> return d.len(), Empty -> return 0, }
    }
}
fn build(d: u64) -> Tree {
    if d == 0 { return Tree::Leaf; }
    return Tree::Node(build(d - 1), d, build(d - 1));
}
fn sum(t: Tree) -> u64 {
    match t { Leaf -> return 0, Node(l, v, r) -> return sum(l) + v + sum(r), }
}
fn main() {
    emit sum(build(8));
    let all = [Kind::Text("hi"), Kind::Data(b"abc"), Kind::Empty];
    for k in all { emit (k, k.size()); }
    emit Some(Kind::Empty);
    emit build(1);
}
"#,
    );
}

#[test]
fn every_trap_matches() {
    for (name, body) in [
        ("overflow", "let a: u8 = 200; emit a + 100;"),
        ("wide", "let a: i64 = 9223372036854775807; emit a * 2;"),
        ("division", "let a: u32 = 0; emit 10 / a;"),
        ("shift", "let a: u32 = 40; let one: u32 = 1; emit one << a;"),
        ("cast", "let a: i64 = -1; emit a as u64;"),
        ("assert", "assert(1 == 2);"),
        ("bounds", "let a = [1, 2]; let i: usize = 5; emit a[i];"),
        ("depth", "emit down(0);"),
    ] {
        let source = format!(
            "fn down(n: u64) -> u64 {{ return down(n + 1) + 1; }}\nfn main() {{ emit 1; {body} }}"
        );
        let (out, _, code) = agrees(name, &source);
        assert_eq!((out.as_str(), code), ("1\n", Some(2)), "{name}");
    }
}

#[test]
fn errors_travel_with_try_and_match() {
    let (out, err, code) = agrees(
        "errors",
        r#"
enum Bad { Negative, TooBig(u64) }
enum Other { Nope }
struct Log { seen: []u64 }
impl Log {
    fn add(&mut self, n: u64) -> void ! Bad {
        self.seen.push(n);
        if n > 3 { return Err(Bad::TooBig(n)); }
    }
}
fn check(n: u64) -> u64 ! Bad {
    if n > 10 { return Err(Bad::TooBig(n)); }
    if n == 0 { return Err(Bad::Negative); }
    return n * 2;
}
fn twice(n: u64) -> u64 ! Bad, Other {
    if n == 7 { return Err(Other::Nope); }
    let v = try check(n);
    return Ok(try check(v));
}
fn main() ! Bad, Other {
    for n: u64 in [0, 2, 6, 11] {
        match check(n) {
            Ok(v) -> emit v,
            Err(Negative) -> emit "zero",
            Err(TooBig(x)) -> emit ("big", x),
        }
    }
    match twice(7) { Ok(_) -> emit 1, Err(Bad::Negative) -> emit 2, Err(Other::Nope) -> emit "nope", Err(e) -> emit 3, }
    let mut log = Log { seen: [] };
    match log.add(9) { Ok(_) -> emit 0, Err(e) -> emit e, }
    emit log;
    emit try twice(2);
    emit try twice(6);
}
"#,
    );
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(err.contains("Bad::TooBig(12)"), "{out}{err}");
}

#[test]
fn defer_runs_on_every_way_out() {
    let (out, err, code) = agrees(
        "defer",
        r#"
enum E { Boom }
fn say(what: str) { emit what; }
fn print(v: []u64) { emit v; }
fn number(v: u64) { emit v; }
fn fails() -> u64 ! E {
    defer say("error");
    return Err(E::Boom);
}
fn passes() -> u64 ! E {
    defer say("after try");
    return try fails();
}
fn scopes() -> []u64 {
    let mut order: []u64 = [];
    defer say("function");
    for i: u64 in 0..3 {
        defer say("loop");
        if i == 1 { continue; }
        if i == 2 { break; }
    }
    match order.len() {
        0 -> emit 0,
        _ -> defer say("arm"),
    }
    let mut last: u64 = 1;
    { defer order.push(last); defer order.push(9); last = 2; }
    return order;
}
fn crash(d: u64) -> u64 {
    let mut here: []u64 = [d];
    defer print(here);
    defer say("unwinding");
    if d == 0 {
        defer say("innermost");
        defer number(1 / d);
        let a: u64 = d - 1;
        return a;
    }
    here.push(crash(d - 1));
    return 0;
}
fn main() {
    match passes() { Ok(v) -> emit v, Err(e) -> emit e, }
    emit scopes();
    emit crash(3);
}
"#,
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("arithmetic overflow"), "{out}{err}");
}

#[test]
fn defer_runs_when_the_stack_overflows() {
    let (out, ..) = agrees(
        "defer-depth",
        r"
fn number(v: u64) { emit v; }
fn down(n: u64) -> u64 {
    if n % 1000 == 0 { defer number(n); return down(n + 1); }
    return down(n + 1) + 1;
}
fn main() { emit down(0); }
",
    );
    assert!(out.starts_with("9000\n"), "{out}");
}

#[test]
fn floats() {
    let (out, ..) = agrees(
        "floats",
        r"
struct P { x: f64, y: f32 }
fn half(v: f64) -> f64 { return v / 2.0; }
fn main() {
    let a: f64 = 7.5;
    let b: f32 = 0.1;
    let n: i64 = -3;
    emit (a + 1.0, a * a, a - 10.0, a % 2.0, half(a), -a);
    emit (b, b + b, b * 3.0, b as f64);
    emit (a as u8, n as f64, n as f32, -2.9 as i64, 1.0 / 0.0);
    let nan = 0.0 / 0.0;
    emit (nan == nan, nan != nan, nan < 1.0, nan >= 1.0, a > 7.0, a <= 7.5);
    emit P { x: 1.5, y: b };
    let mut total: f64 = 0.0;
    let all: []f64 = [1.25, 2.5, 3.75];
    for v in all { total = total + v; }
    emit (total, 0 - n);
    emit 300.0 as u8;
}
",
    );
    assert!(out.contains("0.1"), "{out}");
}

/// Like `agrees`, over a file that each way of running finds anew. Returns
/// what they said and what they left in the file.
fn agrees_on_file(name: &str, source: &str, content: &[u8]) -> (Outcome, Vec<u8>) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ir-{name}"));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let run = |command: &mut Command| {
        std::fs::write(dir.join("data"), content).unwrap_or_else(|e| panic!("{e}"));
        let said = outcome(command.env("LUNITTE_GC_STRESS", "1"));
        let left = std::fs::read(dir.join("data")).unwrap_or_else(|e| panic!("{e}"));
        (said, left)
    };
    let said = run(&mut lunitte(&dir, &["run", "p.lun", "data"]));
    expected(&format!("{name}-on-file"), &said);
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{name}: {}{}", built.0, built.1);
    let native = run(Command::new(dir.join("p")).current_dir(&dir).arg("data"));
    assert_eq!(native, said, "{name}: compiled");
    said
}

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
    let png = include_str!("../../../formats/png.lun");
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
fn references_to_values() {
    let ((out, err, code), _) = agrees_on_file(
        "references",
        r#"struct P { x: i32, y: i32 }
struct H { n: u32, data: []u8, at: P }
class C { pub let mut n: u32; }
impl P { fn shift(&mut self, by: i32) { self.x = self.x + by; } }
fn move_it(p: &mut P) { p.x = 100; p.shift(1); }
fn set(p: &mut u32) { p = 7; }
fn upper(b: &mut u8) { if b >= 97 { b = b - 32; } }
fn add(list: &mut []u8) { list.push(33); list[0] = 72; }
fn first(h: &mut H) -> &mut u32 { return &mut h.n; }
fn main() {
    let mut a = P { x: 1, y: 2 };
    a.shift(5);
    emit a;
    move_it(&mut a);
    emit a;
    let r = &mut a.y;
    r = 40;
    emit (a.x, r + 1);
    let mut h = H { n: 0, data: b"xy", at: P { x: 0, y: 0 } };
    upper(&mut h.data[0]);
    set(&mut h.n);
    emit h.n;
    let n = first(&mut h);
    n = 9;
    move_it(&mut h.at);
    emit h;
    let mut rows = [b"ab", b"cd"];
    upper(&mut rows[1][1]);
    add(&mut rows[0]);
    emit rows;
    let mut ps: []P = [P { x: 1, y: 1 }, P { x: 2, y: 2 }];
    move_it(&mut ps[1]);
    let second = &ps[1];
    for i in 0 as i32..100 { ps.push(P { x: i, y: i }); }
    emit (second.x, second.y);
    let mut c = C { n: 1 };
    set(&mut c.n);
    emit c;
    let mut t: u32 = 1;
    let mut p = &mut t;
    let mut u: u32 = 2;
    p = &mut u;
    p = 5;
    emit (t, u);
    let mut i: u32 = 0;
    while i < 3 { set(&mut t); i = i + 1; emit t + i; }
}
"#,
        b"",
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn comparisons_nested_patterns_and_reflection() {
    let ((out, err, code), _) = agrees_on_file(
        "compare",
        r#"struct P { x: i32, y: str }
class N { pub let next: N?; pub let v: u8; }
enum E { A(u32, u32), B(str), C }
annotation since(version: u32, note: str);
@since(1, "root") open class Base { @since(2, "a") pub let a: u32; }
class User extends Base { pub let b: u32; @since(3, "go") pub fn go(&self) {} }
format F { layout { @since(4, "f") x: u8 } }
fn main() {
    let a = P { x: -1, y: "b" };
    let b = P { x: 1, y: "a" };
    emit (a == b, a != b, a == a, "ab" < "b", "b" >= "b", "c" <= "b", -5 < 3);
    let l: []P = [a, b];
    let m: []P = [a, b];
    emit (l == m, (1, "x") == (1, "x"), Some(1) == Some(2), 1.5 == 1.5);
    emit (E::A(1, 2) == E::A(1, 2), E::B("x") == E::C, N { next: None, v: 1 } == N { next: None, v: 1 });
    let pair = Some((1 as u32, E::A(2, 3)));
    match pair {
        Some((0, _)) -> emit "zero",
        Some((n, A(2, y))) -> emit n + y,
        Some(_) -> emit "other",
        None -> emit "none",
    }
    match ("k", E::B("v")) {
        ("j", _) -> emit 1,
        ("k", B("w")) -> emit 2,
        ("k", B(t)) -> emit t,
        (_, _) -> emit 4,
    }
    match since::on(Base) { Some(s) -> emit (s.version, s.note), None -> emit "none", }
    match since::on(User) { Some(s) -> emit s.version, None -> emit "none", }
    match since::on(User, "a") { Some(s) -> emit s.note, None -> emit "none", }
    for entry in since::members(User) { match entry { (name, s) -> emit (name, s.version, s), } }
    emit since::members(F);
}
"#,
        b"",
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn wide_numbers() {
    let ((out, err, code), _) = agrees_on_file(
        "wide",
        r#"struct W { a: u128, b: i128 }
fn add(a: u128, b: u128) -> u128 { return a + b; }
fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
    let big: u128 = 18446744073709551615;
    let mut n = add(big, big) * 1000;
    emit n;
    n = n / 7 % 1000000007;
    emit (n, n << 100, n >> 3, n & 255, n | 256, n ^ 255, ~n);
    let m: i128 = -5;
    emit (m, -m, m * m, m / 2, m % 2, m >> 1, m < 0, m == -5, big > 1);
    emit (m as i8, n as u64, big as i128, 300 as u128, -1 as i128);
    emit (n as f64, m as f32, 10000000000.0 as u128, -2.5 as i128);
    let q = 0.1 as f128;
    emit (q, big as f128, q as f64, m as f128);
    let w = W { a: big, b: m };
    let l: []u128 = [big, 1];
    emit (w, l, w.a + l[1], l == l, w == w);
    match m { 5 -> emit "five", _ -> emit "other", }
    match n { 0 -> emit "zero", _ -> emit "not zero", }
    let file = try File::open(args[0], OpenMode::ReadOnly);
    defer file.close();
    let mut c = file.binary().cursor();
    let x = try c.read::<u128le>();
    let y = try c.read::<i128be>();
    let z = try c.read::<f128be>();
    emit (x, y, z, z as f64);
    emit x * x;
}
"#,
        b"\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x10\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\x9c\x40\x00\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("overflow"), "{err}");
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
fn slices_and_structs_as_interfaces() {
    let (out, err, code) = agrees(
        "iface",
        r#"interface Show { fn show(&self) -> str; fn bump(&mut self); }
struct P { n: u32, l: []u32 }
impl Show for P {
    fn show(&self) -> str { emit (self.n, self.l); return "p"; }
    fn bump(&mut self) { self.n = self.n + 1; self.l.push(self.n); }
}
struct H { all: []Show }
fn f(s: &Show) -> str { return s.show(); }
fn up(s: &mut Show) { s.bump(); }
fn main() {
    let mut p = P { n: 1, l: [] };
    emit f(&p);
    up(&mut p);
    up(&mut p);
    emit p;
    let mut all: []Show = [p];
    all.push(P { n: 40, l: [7] });
    p.bump();
    for s in all { s.show(); }
    let h = H { all: all };
    emit h;
    let b = b"hello";
    emit (b[1..3], b[0..0], b[1..=4]);
    let mut lists: [][]u32 = [[1], [2], [3], [4]];
    let part = lists[1..=2];
    lists[1].push(9);
    emit (part, lists);
    let mut end: usize = 9;
    emit b[2..end];
}
"#,
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("range 2..9 is out of bounds"), "{err}");
}

#[test]
fn modules() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir-modules");
    std::fs::create_dir_all(dir.join("shapes")).unwrap_or_else(|e| panic!("{e}"));
    for (path, source) in [
        ("lunitte.toml", ""),
        (
            "shapes/base.lun",
            r#"pub interface Named { fn name(&self) -> str; fn hello(&self) -> str { return self.name(); } }
pub struct Box<T> { pub item: T }
pub enum Side { Left, Right }
pub format Tag { sig @0 { b"AB" } layout { magic: [2]u8, n: u8 } meta { n: layout.n } }
pub class Codec3 implements Codec<u32> {
    pub fn decode(&self, input: &mut Cursor) -> u32 ! ParseError { return 3; }
    pub fn encode(&self, value: u32, out: &mut Writer) -> void ! IoError {}
}
fn twice(n: u32) -> u32 { return n * 2; }
pub fn four(n: u32) -> u32 { return twice(twice(n)); }
"#,
        ),
        (
            "things.lun",
            r#"use shapes::base::{Named, Box, four};
pub struct Thing { pub id: u32 }
impl Named for Thing { fn name(&self) -> str { emit four(self.id); return "thing"; } }
pub fn boxed(id: u32) -> Box<Thing> { return Box { item: Thing { id: id } }; }
"#,
        ),
        (
            "p.lun",
            r"use things::{Thing, boxed};
use shapes::base;
use shapes::base::{Named, Side, Tag};
fn say(n: &Named) -> str { return n.hello(); }
fn twice(n: u32) -> u32 { return n + 1; }
fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
    let b = boxed(3);
    emit b;
    emit say(&b.item);
    emit (base::four(2), twice(2), Side::Left, Thing { id: 9 });
    let file = try File::open(args[0], OpenMode::ReadOnly);
    match inspect file using Tag {
        Ok(t) -> emit t.meta.n,
        Err(e) -> emit e,
    }
}
",
        ),
    ] {
        std::fs::write(dir.join(path), source).unwrap_or_else(|e| panic!("{e}"));
    }
    std::fs::write(dir.join("data"), b"AB\x07").unwrap_or_else(|e| panic!("{e}"));
    let env = |command: &mut Command| outcome(command.env("LUNITTE_GC_STRESS", "1"));
    let said = env(&mut lunitte(&dir, &["run", "p.lun", "data"]));
    expected("modules", &said);
    assert_eq!(said.2, Some(0), "{said:?}");
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{}{}", built.0, built.1);
    let native = env(Command::new(dir.join("p")).current_dir(&dir).arg("data"));
    assert_eq!(native, said);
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
fn tables_and_super() {
    let (out, err, code) = agrees(
        "tables",
        r#"interface Show { fn show(&self) -> str; }
enum E { A, B(u32) }
impl Show for E { fn show(&self) -> str { match self { A -> return "a", B(n) -> return "b", } } }
fn f(s: &Show) -> str { return s.show(); }
interface Id { fn id<T>(&self, x: T) -> T; }
class P implements Id { pub fn id<T>(&self, x: T) -> T { return x; } }
struct Q { n: u32 }
impl Id for Q { fn id<T>(&self, x: T) -> T { emit self.n; return x; } }
fn g(s: &Id) { emit s.id(2); emit s.id("x"); }
open class A { pub open fn name(&self) -> str { return "A"; } pub open fn v(&self) -> u32 ! Oops { return 1; } }
open class B extends A { @override pub open fn name(&self) -> str { emit super.name(); return "B"; } @override pub open fn v(&self) -> u32 { return 2; } }
class C extends B { @override pub fn name(&self) -> str { emit super.name(); return "C"; } @override pub fn v(&self) -> u32 { return 3; } }
enum Oops { X }
fn va(a: &A) -> u32 ! Oops { return try a.v(); }
fn vb(b: &B) -> u32 { return b.v(); }
fn main() -> void ! Oops {
    let e = E::B(2); emit f(&e); let all: []Show = [e, E::A]; emit all; for s in all { emit s.show(); }
    let p = P {}; g(&p); let q = Q { n: 7 }; g(&q);
    let c = C {}; emit c.name(); let b = B {}; emit b.name();
    emit try va(&c); emit try va(&b); emit vb(&c); emit vb(&b); let a = A {}; emit try va(&a);
}
"#,
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn defer_with_try() {
    let (out, err, code) = agrees(
        "defer-try",
        r#"enum E { X, Y, Z }
fn bad(e: E) -> void ! E { emit "bad"; emit e; return Err(e); }
fn a() -> void ! E { defer bad(E::Z); defer try bad(E::X); defer try bad(E::Y); emit "body"; }
fn b() -> u32 ! E { defer try bad(E::Y); emit "body"; return Err(E::X); }
fn c() -> void ! E { defer show("outer"); defer try bad(E::X); let l = [1]; emit l[5]; }
fn d() -> u32 ! E { for i in 0..2 { defer try bad(E::Z); emit i; } return Ok(1); }
fn show(r: str) { emit r; }
fn main() {
    match a() { Ok(v) -> emit "ok", Err(e) -> emit e }
    match b() { Ok(v) -> emit v, Err(e) -> emit e }
    match d() { Ok(v) -> emit v, Err(e) -> emit e }
    match c() { Ok(v) -> emit "ok", Err(e) -> emit e }
}
"#,
    );
    assert_eq!(code, Some(2), "{out}{err}");
}

#[test]
fn references_into_self() {
    let (out, err, code) = agrees(
        "self-refs",
        r#"struct P { n: u32, m: u32 }
struct Line { a: Pt, label: str }
struct Pt { x: u32 }
fn bump(x: &mut u32) { x = x + 1; }
impl P {
    fn go(&mut self) { bump(&mut self.n); emit self; bump(&mut self.m); emit self.n; self.n = 40; emit self; }
    fn get(&mut self) -> &mut u32 { return &mut self.n; }
    fn peek(&self) -> &u32 { return &self.m; }
    fn twice(&mut self) { self.go(); let r = self.get(); r = r + 1; self.go(); }
}
impl Line { fn shift(&mut self) { bump(&mut self.a.x); emit self; } }
fn main() {
    let mut p = P { n: 1, m: 5 }; p.go(); emit p;
    let r = p.get(); r = 9; emit p;
    let s = p.peek(); p.m = 100; emit s;
    p.twice(); emit p;
    let mut l = Line { a: Pt { x: 1 }, label: "k" }; l.shift(); emit l;
    emit P { n: 3, m: 4 }.peek();
}
"#,
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn showing_references() {
    let (out, err, code) = agrees(
        "show-refs",
        r#"struct P { n: u32, s: str }
struct H { r: &u32, q: &P }
fn main() {
    let mut n: u32 = 1; let mut p = P { n: 2, s: "x" }; emit &n; let t = (&n, 2); emit t; let h = H { r: &n, q: &p };
    n = 7; p.s = "y"; emit t; emit h;
    let mut l: []u32 = [10, 20]; let ps = [P { n: 1, s: "a" }, P { n: 2, s: "b" }];
    emit [&l[1], &n]; emit &ps[1]; emit (&ps[1].s, &l[0]); emit h == H { r: &n, q: &p };
}
"#,
    );
    assert_eq!(code, Some(0), "{out}{err}");
}

#[test]
fn wide_ranges() {
    let (out, err, code) = agrees(
        "wide-ranges",
        r"fn main() {
    let a: u128 = 18446744073709551615; for i in a..a+3 { emit i; } let b: i128 = -2; for i in b..=1 { if i == 0 { continue; } emit i; }
    let m: i128 = 1701411834604692317; for i in m*1000000000000000000..=m*1000000000000000000+1 { emit i; }
    for i in 3..6 { emit i; } let top: u8 = 254; for i in top..=255 { emit i; }
}
",
    );
    assert_eq!(code, Some(0), "{out}{err}");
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

#[test]
fn methods_that_refer_into_self() {
    let (out, err, code) = agrees(
        "lent-self",
        r#"interface Bump { fn go(&mut self); fn peek(&self) -> &u32; }
struct P { n: u32, m: u32 }
impl Bump for P { fn go(&mut self) { let r = &mut self.n; r = r + 1; emit self; } fn peek(&self) -> &u32 { return &self.m; } }
struct H { p: P, tag: str }
class C { pub let mut p: P; pub fn of() -> C { return C { p: P { n: 50, m: 51 } }; } }
fn via(p: &mut P) { p.go(); p.go(); }
fn any(b: &mut Bump) { b.go(); emit b.peek(); }
fn main() {
    let mut h = H { p: P { n: 1, m: 2 }, tag: "t" }; h.p.go(); via(&mut h.p); emit h;
    let mut l = [P { n: 10, m: 11 }, P { n: 20, m: 21 }]; l[1].go(); any(&mut l[1]); emit l; emit l[0].peek();
    let mut c = C::of(); c.p.go(); emit c.p;
    let mut p = P { n: 7, m: 8 }; any(&mut p); emit p;
}
"#,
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
    let locals: Vec<String> = (0..3000)
        // A product is kept, not worked out again, so the frame stays large.
        .map(|i| format!("let v{i} = n * {i};\n"))
        .collect();
    let used: Vec<String> = (0..3000).map(|i| format!("s = s + v{i} % 7;\n")).collect();
    let (locals, used) = (locals.concat(), used.concat());
    let source = format!(
        "fn r(n: u64) -> u64 {{
            if n == 0 {{ return 0; }}
            {locals}let below = r(n - 1);
            let mut s: u64 = below % 1000;
            {used}return s;
        }}
        fn main() {{ emit r(9000); }}"
    );
    let dir = project("frames", &[("p.lun", &source)]);
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{built:?}");
    let (_, err, status) = outcome(&mut Command::new(dir.join("p")));
    assert_eq!(status, Some(2), "{err}");
    assert!(err.contains("stack overflow"), "{err}");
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
    let built =
        outcome(lunitte(&app, &["build", ".", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{}{}", built.0, built.1);
    assert_eq!(outcome(&mut Command::new(app.join("p"))), said);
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
fn patterns_of_ranges_and_alternatives() {
    agrees(
        "patterns",
        r#"enum E { A, B, C }
fn kind(n: i16) -> str {
    match n {
        -32768..=-1 -> return "negative",
        0 -> return "zero",
        1 | 3 | 5..=9 -> return "odd",
        10..100 -> return "two digits",
        _ -> return "other",
    }
}
fn full(n: u8) -> u8 { match n { 0..=127 -> return 0, 128..=255 -> return 1, } }
fn pair(a: u8?, e: E) -> u8 {
    match (a, e) {
        (Some(0 | 1), A | B) -> return 1,
        (Some(_), _) -> return 2,
        (None, C) -> return 3,
        (None, A | B) -> return 4,
    }
}
fn wide(n: u128) -> bool { match n { 5..=18446744073709551615 -> return true, _ -> return false, } }
fn main() {
    for n in [-5, 0, 3, 4, 7, 10, 99, 100] { emit kind(n as i16); }
    emit full(127); emit full(128);
    emit pair(Some(1), E::B); emit pair(Some(9), E::A); emit pair(None, E::C); emit pair(None, E::A);
    emit wide(4); emit wide(5);
}
"#,
    );
}

#[test]
fn a_generic_taken_from_an_interface() {
    agrees(
        "generic-interfaces",
        r#"interface Show<T> { fn show(&self) -> T; }
struct S {}
impl Show<u8> for S { fn show(&self) -> u8 { return 4; } }
fn a<T>(x: Show<T>) -> T { return x.show(); }
fn b<T, X: Show<T>>(x: X) -> T { return x.show(); }
class C implements Show<str> { pub fn show(&self) -> str { return "c"; } }
fn main() { emit a(S {}) + 1; emit b(S {}) + 2; emit a(C {}); emit b(C {}); }
"#,
    );
}

#[test]
fn guards_and_match_as_a_value() {
    agrees(
        "match-values",
        r#"enum Shape { Dot, Line(u32), Box(u32, u32) }
struct P { x: u8 }
class C { let v: u8; }
fn area(s: Shape) -> u32 {
    return match s {
        Dot -> 0,
        Line(n) if n > 10 -> 10,
        Line(n) -> n,
        Box(w, h) if w == h -> w * w,
        Box(w, h) -> w * h,
    };
}
fn pick(o: u8?) -> u8 {
    let v = match o { Some(x) if x > 3 -> x, Some(_) -> 1, None -> return 99, };
    return v + 1;
}
fn main() {
    for s in [Shape::Dot, Shape::Line(4), Shape::Line(40), Shape::Box(3, 3), Shape::Box(2, 5)] { emit area(s); }
    emit pick(Some(7)); emit pick(Some(2)); emit pick(None);
    let name = match 2 { 1 -> "one", 2 -> "two", _ -> "many", };
    emit name;
    let p = match true { true -> P { x: 1 }, false -> P { x: 2 }, };
    emit p;
    let c: u8? = match p.x { 1 -> Some(5), _ -> None, };
    emit c;
    let l = match p.x { 1 -> [1, 2, 3], _ -> [], };
    emit l;
    emit match match 1 { 1 -> 2, _ -> 3, } { 2 -> "nested", _ -> "no", };
    let wide = match c { Some(n) -> n as u128 * 100, None -> 0, };
    emit wide;
    let mut i = 0;
    while i < 3 { match i { n if n == 1 -> emit "one", _ -> emit i, } i = i + 1; }
}
"#,
    );
}

#[test]
fn types_that_order_themselves() {
    agrees(
        "ordering",
        r#"struct V { major: u8, minor: u8 }
impl Ord for V {
    fn compare(&self, other: V) -> i64 {
        if self.major != other.major { return self.major.compare(other.major); }
        return self.minor.compare(other.minor);
    }
}
open class A implements Ord {
    pub let n: u64;
    pub fn compare(&self, o: A) -> i64 { return self.n.compare(o.n); }
}
class B extends A {}
fn max<T: Ord>(a: T, b: T) -> T { if a < b { return b; } return a; }
fn main() {
    let a = V { major: 1, minor: 2 };
    let b = V { major: 1, minor: 3 };
    emit a < b; emit a > b; emit a <= a; emit a >= b;
    emit max(a, b);
    emit max(3, 9); emit max("b", "a"); emit max(1.5, 0.5);
    emit max(A { n: 4 }, A { n: 2 }).n;
    emit max(B { n: 4 }, B { n: 8 }).n;
    emit 3.compare(4);
}
"#,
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

#[test]
fn annotations_of_values_and_of_types() {
    agrees(
        "annotations-of",
        r#"annotation title(text: str);
annotation versioned(previous: type, all: []type = []);

struct HeaderV1 { a: u8 }
@title("header")
@versioned(previous: HeaderV1, all: [HeaderV1, Header])
struct Header { a: u8, b: u8 }

interface Shape { fn sides(&self) -> u8; }
@title("square")
class Square implements Shape { pub fn sides(&self) -> u8 { return 4; } }
class Blob implements Shape { pub fn sides(&self) -> u8 { return 0; } }
@title("tri")
struct Tri { n: u8 }
impl Shape for Tri { fn sides(&self) -> u8 { return 3; } }
@title("base")
open class Base {}
@title("derived")
class Derived extends Base {}
@title("kind")
enum Kind { K }

fn name(s: Shape) -> str { return match title::of(s) { Some(t) -> t.text, None -> "untitled", }; }
fn of_base(b: Base) -> str { return match title::of(b) { Some(t) -> t.text, None -> "untitled", }; }

fn main() {
    match versioned::on(Header) { Some(v) -> emit (v.previous, v.all), None -> emit "none", }
    let all: []Shape = [Square {}, Blob {}, Tri { n: 1 }];
    for s in all { emit name(s); }
    emit of_base(Base {}); emit of_base(Derived {});
    emit title::of(Header { a: 1, b: 2 });
    emit title::of(Kind::K);
    emit title::of(HeaderV1 { a: 1 });
    emit title::of(Square {});
}
"#,
    );
}

#[test]
fn a_loop_left_from_a_value_of_match() {
    agrees(
        "match-break",
        r#"struct S { v: []u8 }
fn first(limit: u8) -> u8 {
    let mut total: u8 = 0;
    let mut i: u8 = 0;
    while true {
        defer say();
        i = i + 1;
        let step = match i > limit { true -> break, false -> i, };
        total = total + step;
    }
    return total;
}
fn main() {
    emit first(3);
    let mut n = 0;
    for x in [1, 2, 3, 4] {
        let s = S { v: [x as u8] };
        emit (s, match x { 2 -> continue, 4 -> break, _ -> x * 10, });
    }
    while true { n = n + match n { 3 -> break, _ -> 1, }; }
    emit n;
}
fn say() { emit "leaving"; }
"#,
    );
}

#[test]
fn annotations_nested_and_inherited() {
    agrees(
        "annotations-nested",
        r#"annotation range(min: i64, max: i64 = 100, big: u128 = 5);
annotation field(limit: range = @range(0), all: []range = [], bytes: []u8 = [], old: type = Old);
struct Old {}
@inherited
annotation table(name: str);
annotation own(name: str);

@field(limit: @range(min: -5), all: [@range(1, 2), @range(3)], bytes: [1, 255])
struct S { a: u8 }
@field()
struct D {}

@table("users") @own("base")
open class Base {}
open class Mid extends Base {}
@table("admins")
class Top extends Mid {}

struct Seen { table: str, own: str }
fn title(b: Base) -> Seen {
    let t = match table::of(b) { Some(t) -> t.name, None -> "-", };
    let o = match own::of(b) { Some(o) -> o.name, None -> "-", };
    return Seen { table: t, own: o };
}

fn main() {
    emit field::on(S);
    emit field::on(D);
    emit title(Base {}); emit title(Mid {}); emit title(Top {});
    emit table::on(Mid); emit own::on(Mid);
}
"#,
    );
}

#[test]
fn equality_has_no_depth_and_ends_on_cycles() {
    agrees(
        "equality-deep",
        r"class Node { pub let value: u64; pub let mut next: Node?; }
fn chain(n: u64, first: u64) -> Node {
    let mut head = Node { value: first, next: None };
    for i in 1..n { head = Node { value: i as u64, next: Some(head) }; }
    return head;
}
fn ring(n: u64) -> Node {
    let mut first = Node { value: 0, next: None };
    let mut head = first;
    for i in 1..n { head = Node { value: i as u64 % 2, next: Some(head) }; }
    first.next = Some(head);
    return head;
}
fn main() {
    emit (chain(300, 0) == chain(300, 0), chain(300, 0) == chain(300, 1));
    let one = ring(2);
    emit (one == one, ring(2) == ring(2), ring(2) == ring(4), ring(2) == ring(3));
    emit [chain(3, 0)] == [chain(3, 0)];
}
",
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

#[test]
fn tuple_types_and_grouped_ones() {
    agrees(
        "tuple-types",
        r#"struct Pair { both: (u32, str), rest: ([]u8)? }
fn swap<A, B>(p: (A, B)) -> (B, A) {
    match p { (a, b) -> return (b, a), }
}
fn first(all: [](u32, str)) -> ((u32, str))? {
    for x in all { return Some(x); }
    return None;
}
fn main() {
    let p = Pair { both: (1, "one"), rest: None };
    emit p;
    emit swap(p.both);
    emit (first([(2, "two")]), first([]));
    let some: ([]u8)? = Some([1, 2]);
    emit some;
}
"#,
    );
}

/// Thousands of references held across calls, so that where compiled code keeps
/// them has to grow while it is in use.
#[test]
fn many_references_held_across_calls() {
    agrees(
        "many-roots",
        r"class N { pub let v: u64; }
fn down(d: u64) -> u64 {
    let a = N { v: d };
    let b = N { v: 1 };
    let c = N { v: 2 };
    if d == 0 { return a.v; }
    let below = down(d - 1);
    return below + a.v + b.v + c.v;
}
fn main() { emit down(2000); }
",
    );
}

/// A loop over bytes finds where they start once, unless its body could move
/// or grow them.
#[test]
fn loops_over_bytes() {
    agrees(
        "byte-loops",
        r"class N { pub let v: u64; }
fn still(data: []u8) -> u64 {
    let mut s: u64 = 0;
    for a in data { for b in data { s = s + a as u64 * b as u64; } }
    return s;
}
fn grows(data: []u8) -> u64 {
    let mut other = data;
    let mut s: u64 = 0;
    for b in data {
        let n = N { v: b as u64 };
        other.push(b);
        s = s + n.v;
    }
    return s;
}
fn main() {
    let mut data: []u8 = [];
    for i in 0..300 { data.push((i % 251) as u8); }
    emit still(data);
    emit grows(data);
    emit data.len();
}
",
    );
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
        let compile = ["build", &file, "-o", name];
        let built = outcome(lunitte(&dir, &compile).env("LUNITTE_RT", runtime_library()));
        assert_eq!(built.2, Some(0), "{name}: {}{}", built.0, built.1);
        let native = outcome(Command::new(dir.join(name)).env(variable, value));
        assert_eq!(native, wanted, "{name}: compiled");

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
    let std = include_str!("../../lunitte-typecheck/src/std.lun");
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
    let built =
        outcome(lunitte(&dir, &["build", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()));
    assert_eq!(built.2, Some(0), "{}{}", built.0, built.1);
    fresh();
    let native = outcome(
        Command::new(dir.join("p"))
            .current_dir(&dir)
            .args(args)
            .env("LUNITTE_GC_STRESS", "1"),
    );
    assert_eq!(native, ran);
}
