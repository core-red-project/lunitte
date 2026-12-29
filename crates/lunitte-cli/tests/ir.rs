//! The typed IR, run by its VM and compiled, says what the bytecode VM says.
//! Both collect before every allocation, so a missed root shows.

use std::path::{Path, PathBuf};
use std::process::Command;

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

fn runtime_library() -> PathBuf {
    let built = Path::new(env!("CARGO_BIN_EXE_lunitte")).with_file_name("liblunitte_rt.a");
    // Always: a library left from an earlier build would be linked as it is.
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "-p", "lunitte-rt"]);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.status().is_ok_and(|s| s.success()));
    built
}

/// What the three ways of running `source` say, which must be the same.
fn agrees(name: &str, source: &str) -> Outcome {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ir-{name}"));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let old = outcome(&mut lunitte(&dir, &["run", "p.lun"]));
    let vm = outcome(lunitte(&dir, &["run", "--ir", "p.lun"]).env("LUNITTE_GC_STRESS", "1"));
    assert_eq!(vm, old, "{name}: the new VM\n{source}");
    let built = outcome(
        lunitte(&dir, &["build", "--ir", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()),
    );
    assert_eq!(built.2, Some(0), "{name}: {}{}", built.0, built.1);
    let native = outcome(Command::new(dir.join("p")).env("LUNITTE_GC_STRESS", "1"));
    assert_eq!(native, old, "{name}: compiled\n{source}");
    old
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
    let old = run(&mut lunitte(&dir, &["run", "p.lun", "data"]));
    let vm = run(&mut lunitte(&dir, &["run", "--ir", "p.lun", "data"]));
    assert_eq!(vm, old, "{name}: the new VM");
    let built = outcome(
        lunitte(&dir, &["build", "--ir", "p.lun", "-o", "p"]).env("LUNITTE_RT", runtime_library()),
    );
    assert_eq!(built.2, Some(0), "{name}: {}{}", built.0, built.1);
    let native = run(Command::new(dir.join("p")).current_dir(&dir).arg("data"));
    assert_eq!(native, old, "{name}: compiled");
    old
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
