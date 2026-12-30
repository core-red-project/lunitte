//! The language, with `run` and `build` agreeing.

use super::*;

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
        (
            "overflow-i64",
            "let a: i64 = 9223372036854775807; emit a * 2;",
        ),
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
    for program in built(&dir, "p.lun", "p") {
        let native = env(Command::new(program).current_dir(&dir).arg("data"));
        assert_eq!(native, said);
    }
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

#[test]
fn sum_count_and_find_go_through_a_list_of_integers() {
    let (out, err, code) = agrees(
        "scan",
        r#"
fn show(b: []u8) { emit (b.sum(), b.count(7), b.find(7), b.find(9)); }
fn main() {
    let mut b = b"";
    show(b);
    for i in 0..11 { b.push((i % 8) as u8); }
    show(b);
    b.push(9);
    show(b);
    // The unused end of the last word holds zeros, which are not in the list.
    emit (b.count(0), b"a".count(0), b"a".find(0), b.find(0));
    let signed: []i32 = [5, -7, -7, 0 - 1];
    emit (signed.sum(), signed.count(-7), signed.find(-1), signed.find(2));
    let empty: []u16 = [];
    emit (empty.sum(), empty.count(0), empty.find(0));
    let wide: []u64 = [18446744073709551615, 0];
    emit (wide.sum(), wide.find(18446744073709551615), wide.find(1) == None);
    match b.find(3) { Some(at) -> { emit b[at]; }, None -> { emit "absent"; }, }
    let over: []u64 = [18446744073709551615, 1];
    emit over.sum();
}
"#,
    );
    assert_eq!(code, Some(2), "{out}{err}");
    assert!(err.contains("arithmetic overflow"), "{err}");
}

/// A trap in a method reached through an interface goes up past the caller.
#[test]
fn a_trap_in_a_virtual_call_stops_the_caller() {
    let (out, err, code) = agrees(
        "virtual-trap",
        r#"interface Get { fn get(&self, n: u64) -> u64; }
class A implements Get { pub fn get(&self, n: u64) -> u64 { return 10 / n; } }
fn bye() { emit "deferred"; }
fn main() {
    defer bye();
    let g: &Get = A { };
    emit ("after", g.get(0));
}
"#,
    );
    assert_eq!(code, Some(2), "{out}{err}");
}
