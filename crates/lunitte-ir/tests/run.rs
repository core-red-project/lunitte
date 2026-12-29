//! Programs compiled and run over an in-memory filesystem.

use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Offset, OpenMode, ResourceId, ResourceStat,
};
use lunitte_host_memory::MemoryHost;
use lunitte_ir::files::Files;
use lunitte_ir::vm::Vm;
use lunitte_syntax::{Span, lex, parse};
use lunitte_typecheck::Facts;

/// How a run ended badly.
#[derive(Debug, PartialEq, Eq)]
enum RunError {
    /// `main` was not given what it asks for.
    Usage(String),
    /// `main` returned an error.
    Uncaught(String),
    Trap {
        message: String,
        span: Option<Span>,
    },
}

/// Lowers and runs `program`, collecting before every allocation if `stress`.
fn run(
    program: &lunitte_syntax::Program,
    facts: &Facts,
    host: Box<dyn HostAdapter>,
    args: &[String],
    stress: bool,
) -> (String, Result<(), RunError>) {
    let program = lunitte_ir::lower(program, facts).unwrap_or_else(|e| panic!("{}", e.message));
    let tables = program.tables();
    let files = Files::new(host, args.to_vec(), tables, program.formats.clone());
    let files = match files {
        Ok(files) => files,
        Err(message) => return (String::new(), Err(RunError::Usage(message))),
    };
    let mut out = Vec::new();
    let mut vm = Vm::new(&program, &mut out);
    vm.files(files);
    if stress {
        vm.stress();
    }
    let result = vm.run().map_err(|trap| {
        if trap.uncaught {
            RunError::Uncaught(trap.message)
        } else {
            let span = program.sites[trap.site as usize].span;
            RunError::Trap {
                message: trap.message,
                span,
            }
        }
    });
    (String::from_utf8_lossy(&out).into_owned(), result)
}

fn compiled(source: &str) -> (lunitte_syntax::Program, Facts) {
    let tokens = lex(source).unwrap_or_else(|e| panic!("{e}"));
    let program = parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let facts = lunitte_typecheck::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
    (program, facts)
}

/// Runs `source` over `host`, returning what it emitted.
fn execute(source: &str, host: &mut MemoryHost, args: &[&str]) -> (String, Result<(), RunError>) {
    let (program, facts) = compiled(source);
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let host = Box::new(std::mem::take(host));
    run(&program, &facts, host, &args, true)
}

/// [`execute`] collecting only when the heap is full, for large inputs.
fn execute_once(
    source: &str,
    host: &mut MemoryHost,
    args: &[&str],
) -> (String, Result<(), RunError>) {
    let (program, facts) = compiled(source);
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let host = Box::new(std::mem::take(host));
    run(&program, &facts, host, &args, false)
}

fn emits(source: &str, expected: &[&str]) {
    let (out, result) = execute(source, &mut MemoryHost::new(), &[]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(out.lines().collect::<Vec<_>>(), expected);
}

fn traps(source: &str, expected: &str) {
    let (_, result) = execute(source, &mut MemoryHost::new(), &[]);
    let Err(RunError::Trap { message, span, .. }) = result else {
        panic!("expected a trap, got {result:?}");
    };
    assert!(message.contains(expected), "{message}");
    assert!(span.is_some());
}

#[test]
fn arithmetic_loops_and_functions() {
    emits(
        r"
        fn fib(n: u32) -> u64 {
            if n < 2 { return n as u64; }
            return fib(n - 1) + fib(n - 2);
        }
        fn main() {
            let mut total = 0;
            for i in 0..5 { total = total + i; }
            emit total;
            let mut last: u8 = 0;
            for i: u8 in 250..=255 { last = i; }
            emit last;
            let mut n = 0;
            while true {
                n = n + 1;
                if n == 2 { continue; }
                if n > 4 { break; }
                emit n;
            }
            emit fib(15);
            emit 7 / 2 + 7 % 2;
            emit -(3 as i32) * 4;
            emit 1.5 + 2.25;
            emit true && !false || 1 == 2;
            let big: u128 = 18446744073709551615 as u128 * 3;
            emit big;
        }
        ",
        &[
            "10",
            "255",
            "1",
            "3",
            "4",
            "610",
            "4",
            "-12",
            "3.75",
            "true",
            "55340232221128654845",
        ],
    );
}

#[test]
fn faults_stop_with_a_position() {
    traps("fn main() { let a: u8 = 200; emit a + 100; }", "overflow");
    traps(
        "fn main() { let a: u32 = 0; emit 10 / a; }",
        "division by zero",
    );
    traps("fn main() { let a = [1, 2]; emit a[5]; }", "out of bounds");
    traps("fn main() { let a = 300; emit a as u8; }", "does not fit");
    traps("fn main() { assert(1 == 2); }", "assertion");
    traps("fn f() { f(); } fn main() { f(); }", "stack overflow");
}

#[test]
fn structs_are_values_and_references_alias() {
    emits(
        r#"
        struct Point { x: i32, y: i32 }
        struct Line { from: Point, to: Point }
        impl Point {
            fn shift(&mut self, by: i32) { self.x = self.x + by; }
        }
        fn move_it(p: &mut Point) { p.x = 100; }
        fn taken(mut_copy: Point) -> i32 { return mut_copy.x; }
        fn main() {
            let mut a = Point { x: 1, y: 2 };
            let b = a;
            a.shift(5);
            emit a;
            emit b;
            let mut line = Line { from: a, to: b };
            line.from.x = 40;
            emit line.from.x + a.x;
            move_it(&mut a);
            emit a.x;
            let mut n: u32 = 1;
            let r = &n;
            n = 9;
            emit r;
            let mut list = [1, 2, 3];
            let other = list;
            list[0] = 50;
            emit list;
            emit other;
            let mut data = b"abc";
            let before = data;
            data[0] = 122;
            emit data;
            emit before;
            let mut grid = [[0, 0], [0, 0]];
            grid[1][0] = 7;
            emit grid;
        }
        "#,
        &[
            "Point { x: 6, y: 2 }",
            "Point { x: 1, y: 2 }",
            "46",
            "100",
            "9",
            "[50, 2, 3]",
            "[1, 2, 3]",
            "b\"zbc\"",
            "b\"abc\"",
            "[[0, 0], [7, 0]]",
        ],
    );
}

#[test]
fn classes_interfaces_and_generics() {
    emits(
        r#"
        interface Named {
            fn name(&self) -> str;
            fn greet(&self) { emit self.name(); }
        }
        open class Animal implements Named {
            pub let mut legs: u8;
            open fn name(&self) -> str { return "animal"; }
            pub open fn walk(&self) -> u8 { return self.legs; }
        }
        class Dog extends Animal {
            @override
            fn name(&self) -> str { return "dog"; }
            @override
            pub fn walk(&self) -> u8 { return super.walk() * 2; }
        }
        fn largest<T: Ord>(a: T, b: T) -> T {
            if a > b { return a; }
            return b;
        }
        fn show<T: Named>(t: T) { t.greet(); }
        class Node { pub let mut value: i32; pub let mut next: Node?; }
        fn main() {
            let d = Dog { legs: 4 };
            d.greet();
            show(Animal { legs: 2 });
            emit d.walk();
            emit largest(3, 9);
            emit largest("b", "a");
            let mut head = Node { value: 1, next: None };
            let tail = Node { value: 2, next: None };
            head.next = tail;
            let mut alias = head;
            alias.value = 10;
            emit head.value;
            emit head === alias;
            match head.next {
                Some(n) -> emit n.value,
                None -> emit "end",
            }
        }
        "#,
        &["dog", "animal", "8", "9", "b", "10", "true", "2"],
    );
}

#[test]
fn enums_matches_and_errors() {
    emits(
        r#"
        enum Shape { Circle(u32), Rect(u32, u32), Empty }
        enum Bad { Negative, TooBig(u32) }
        fn area(s: Shape) -> u32 {
            match s {
                Circle(r) -> return 3 * r * r,
                Rect(w, h) -> return w * h,
                Empty -> return 0,
            }
        }
        fn check(n: u32) -> u32 ! Bad {
            if n > 10 { return Err(Bad::TooBig(n)); }
            if n == 0 { return Err(Bad::Negative); }
            return n;
        }
        fn twice(n: u32) -> u32 ! Bad {
            let v = try check(n);
            return v * 2;
        }
        fn report(n: u32) {
            match twice(n) {
                Ok(v) -> emit v,
                Err(Negative) -> emit "zero",
                Err(TooBig(x)) -> emit x,
            }
        }
        fn main() {
            emit area(Shape::Rect(2, 5)) + area(Shape::Circle(1)) + area(Shape::Empty);
            emit Shape::Rect(1, 2);
            report(4);
            report(0);
            report(99);
            match (area(Shape::Empty), true) {
                (0, false) -> emit "a",
                (0, flag) -> emit flag,
                (_, _) -> emit "c",
            }
            let maybe: u32? = 5;
            emit maybe;
            emit maybe == 5;
            let nested: u32?? = maybe;
            emit nested;
        }
        "#,
        &[
            "13",
            "Shape::Rect(1, 2)",
            "8",
            "zero",
            "99",
            "true",
            "Some(5)",
            "true",
            "Some(Some(5))",
        ],
    );
}

#[test]
fn defer_runs_on_every_way_out() {
    emits(
        r#"
        enum E { Boom }
        fn say(s: str) { emit s; }
        fn fails() -> void ! E { return Err(E::Boom); }
        fn early(stop: bool) {
            defer say("outer");
            for i in 0..3 {
                defer say("each");
                if i == 1 { break; }
            }
            if stop { defer say("inner"); return; }
            say("end");
        }
        fn unwinds() -> void ! E {
            defer say("first");
            {
                defer say("second");
                defer fails();
                try fails();
            }
            say("not reached");
        }
        fn main() {
            early(true);
            early(false);
            match unwinds() {
                Ok(_) -> emit "ok",
                Err(e) -> emit e,
            }
        }
        "#,
        &[
            "each", "each", "inner", "outer", "each", "each", "end", "outer", "second", "first",
            "E::Boom",
        ],
    );
}

#[test]
fn files_cursors_streams_and_patching() {
    let mut host = MemoryHost::new();
    let mut data = b"MAGC\x00\x02\x01\x00\x00\x00\xacUhello\0".to_vec();
    data.extend(vec![7; 100_000]);
    host.insert_file("in.bin", data);
    let source = r#"
        struct Header { magic: [4]u8, version: u16, flags: u16 }
        fn head(file: &File) -> Header ! ParseError, BoundsError {
            let bin = file.binary();
            let mut c = bin.cursor();
            let magic = try c.read::<[4]u8>();
            let version = try c.read::<u16be>();
            let flags = try c.read::<u16le>();
            let skipped = try c.read::<u16le>();
            let small = try c.read::<u16be>();
            let text = try c.read::<utf8z>();
            emit skipped;
            emit small;
            emit text;
            emit c.position();
            emit try bin[0..4];
            return Header { magic, version, flags };
        }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError
            with cap::read(args[0]), cap::write(args[0])
        {
            let mut file = try File::open(args[0], OpenMode::ReadWrite);
            defer file.close();
            emit try head(&file);
            let mut total: u64 = 0;
            let mut hasher = Digest::sha256();
            for chunk in try file.stream(4096) {
                total = total + chunk.len() as u64;
                hasher.update(chunk);
            }
            emit total;
            emit hasher.finalize().len();
            try file.write_all_at(0 as Offset, b"NEWM");
            try file.flush();
            let bin = file.binary();
            emit try bin[0..4];
            match file.write_all_at(bin.len() as u64 as Offset, b"x") {
                Ok(_) -> emit "grew",
                Err(e) -> emit "refused",
            }
        }
    "#;
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "0",
            "44117",
            "hello",
            "18",
            "b\"MAGC\"",
            "Header { magic: b\"MAGC\", version: 2, flags: 1 }",
            "100018",
            "32",
            "b\"NEWM\"",
            "refused",
        ]
    );
}

#[test]
fn capabilities_are_granted_from_main_only() {
    let mut host = MemoryHost::new();
    host.insert_file("a", b"1".to_vec());
    host.insert_file("b", b"2".to_vec());
    let source = r#"
        fn main(args: []Path) -> void ! IoError with cap::read(args[1]) {
            let file = try File::open(args[1], OpenMode::ReadOnly);
            try file.close();
            emit "opened";
            match file.close() {
                Ok(_) -> emit "twice",
                Err(e) -> emit e,
            }
        }
    "#;
    let (out, result) = execute(source, &mut host, &["a", "b"]);
    assert_eq!(result, Ok(()));
    assert_eq!(out, "opened\nIoError::ClosedResource\n");
    let (_, missing) = execute(source, &mut host, &["a"]);
    assert!(matches!(missing, Err(RunError::Usage(_))), "{missing:?}");
    let (_, absent) = execute(source, &mut host, &["a", "zzz"]);
    assert_eq!(
        absent,
        Err(RunError::Uncaught("IoError::NotFound".to_owned()))
    );
}

const PNG: &[u8] = include_bytes!("../../lunitte-formats/tests/fixtures/image.png");
const ZIPPED: &[u8] = include_bytes!("../../lunitte-formats/tests/fixtures/mixed.zip");

#[test]
fn inspect_and_directories() {
    let mut host = MemoryHost::new();
    let mut broken = PNG.to_vec();
    broken[30] ^= 0xFF;
    host.insert_file("pics/a.png", PNG.to_vec());
    host.insert_file("pics/b.png", broken);
    host.insert_file("pics/c.txt", b"hello".to_vec());
    let source = format!(
        r#"{png}
        fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {{
            let dir = try Directory::open(args[0]);
            defer dir.close();
            for file: File in try dir.walk() {{
                if !file.matches(Png) {{ continue; }}
                emit file.path();
                match inspect file using Png {{
                    Ok(png) -> {{
                        emit png.ihdr.data.width + png.meta.height;
                        emit png.ihdr.kind;
                    }},
                    Err(FormatError::Integrity) -> emit "bad checksum",
                    Err(e) -> emit e,
                }}
                let report = inspect file {{
                    identity,
                    structure using Png,
                    meta using Png,
                }};
                emit report.identity.matches(Png);
                emit report.structure.ok;
                emit report.identity.sig;
            }}
        }}
        "#,
        png = include_str!("../../../formats/png.lun"),
    );
    let (out, result) = execute(&source, &mut host, &["pics/"]);
    assert_eq!(result, Ok(()), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "pics/a.png", "{out}");
    assert_eq!(lines[2], "b\"IHDR\"", "{out}");
    assert_eq!(&lines[3..6], ["true", "true", "{ format: \"Png\" }"]);
    assert_eq!(&lines[6..8], ["pics/b.png", "bad checksum"]);
    assert_eq!(&lines[8..10], ["true", "false"]);
    assert_eq!(lines.len(), 11, "{out}");
}

#[test]
fn archives_list_and_decompress() {
    let mut host = MemoryHost::new();
    host.insert_file("a.zip", ZIPPED.to_vec());
    host.insert_file("no.zip", b"not a zip at all".to_vec());
    let source = r"
        fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
            let archive = try Archive::open(args[0]);
            defer archive.close();
            for entry in archive.entries() {
                emit entry.path();
                let report = inspect entry { meta { size } };
                emit report.meta;
                let mut read: usize = 0;
                for chunk in try entry.stream(8) { read = read + chunk.len(); }
                emit read;
            }
        }
    ";
    let (out, result) = execute(source, &mut host, &["a.zip"]);
    assert_eq!(result, Ok(()), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len() % 3, 0, "{out}");
    assert!(!lines.is_empty());
    for entry in lines.chunks(3) {
        assert_eq!(entry[1], format!("{{ size: {} }}", entry[2]), "{out}");
    }
    let (_, bad) = execute(source, &mut host, &["no.zip"]);
    assert!(matches!(bad, Err(RunError::Uncaught(_))), "{bad:?}");
}

#[test]
fn defers_run_when_the_program_traps() {
    let source = "
        fn say(n: u32) { emit n; }
        fn deep(n: u32) { defer say(2); emit n / (n - n); }
        fn main() {
            defer say(1);
            defer say(1 / 0);
            deep(5);
            emit 99;
        }
    ";
    let (out, result) = execute(source, &mut MemoryHost::new(), &[]);
    // The `defer` that traps is skipped; the first trap is the one reported.
    assert_eq!(out, "2\n1\n");
    assert!(
        matches!(&result, Err(RunError::Trap { message, .. }) if message == "division by zero"),
        "{result:?}"
    );

    let (out, result) = execute(
        "fn down(n: u64) { down(n + 1); } fn say() { emit 7; }
         fn main() { defer say(); down(0); }",
        &mut MemoryHost::new(),
        &[],
    );
    assert_eq!(out, "7\n");
    assert!(matches!(result, Err(RunError::Trap { .. })));

    // A trap in a byte store leaves the buffer for the `defer` to see.
    let (out, _) = execute(
        "fn main() { let mut b = b\"ab\"; defer assert(b.len() == 2); let i: usize = 9;
         b[i] = 1; }",
        &mut MemoryHost::new(),
        &[],
    );
    assert_eq!(out, "");
}

#[test]
fn a_defer_may_be_a_whole_match_arm() {
    emits(
        r"
        enum E { A, B }
        fn say(n: u32) { emit n; }
        fn main() {
            match E::A {
                A -> defer say(1),
                B -> {},
            }
            say(2);
        }
        ",
        &["1", "2"],
    );
}

#[test]
fn assigning_to_a_mutable_reference_writes_through_it() {
    emits(
        r#"
        struct H { n: u32, data: []u8 }
        fn set(p: &mut u32) { p = 7; }
        fn upper(b: &mut u8) { if b >= 97 { b = b - 32; } }
        fn main() {
            let mut n: u32 = 1;
            set(&mut n);
            emit n;
            let mut list = [1, 2];
            let r = &mut list[0];
            r = 9;
            emit (list, r + 1);

            let mut buf = b"abc";
            let kept = buf;
            upper(&mut buf[1]);
            emit (buf, kept);
            let first = &buf[0];
            buf[0] = 122;
            emit first;

            let mut h = H { n: 0, data: b"xy" };
            upper(&mut h.data[0]);
            set(&mut h.n);
            emit h;
            let mut rows = [b"ab", b"cd"];
            upper(&mut rows[1][1]);
            emit rows;
        }
        "#,
        &[
            "7",
            "([9, 2], 10)",
            "(b\"aBc\", b\"abc\")",
            "122",
            "H { n: 7, data: b\"Xy\" }",
            "[b\"ab\", b\"cD\"]",
        ],
    );
    traps(
        "fn main() { let mut b = b\"a\"; let i: usize = 5; let r = &b[i]; emit r; }",
        "out of bounds",
    );
}

#[test]
fn a_cursor_reads_formats_and_counted_arrays() {
    let mut host = MemoryHost::new();
    host.insert_file(
        "in.bin",
        vec![2, 0, 10, 20, 30, 40, 1, 0, 2, 0, b'h', b'i', 0],
    );
    let source = r#"
        format Pair { layout { a: u16le, b: u16le } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            defer file.close();
            let mut c = file.binary().cursor();
            let count = try c.read::<u16le>();
            emit try c.read::<[count]u8>();
            let pair = try c.read::<Pair>();
            emit (pair.a, pair.b);
            emit try c.read::<[1]u16le>();
            emit try c.read::<utf8z>();
            match c.read::<[count]u32le>() { Ok(v) -> emit v, Err(e) -> emit "short", }
        }
    "#;
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert_eq!(result, Ok(()), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines, ["0a14", "(10270, 1)", "[2]", "hi", "short"], "{out}");
}

#[test]
fn a_user_codec_decodes_a_region_of_a_format() {
    let source = r#"
        class Rle implements Codec<[]u8> {
            pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError {
                let mut out: []u8 = b"";
                while true {
                    match input.read::<u8>() {
                        Ok(count) -> {
                            match input.read::<u8>() {
                                Ok(byte) -> { for i in 0..count { out.push(byte); } },
                                Err(e) -> { return Err(ParseError::Truncated); },
                            }
                        },
                        Err(e) -> { break; },
                    }
                }
                return out;
            }
            pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
        }
        format Packed { layout { len: u8, data: [len]u8 via Rle, after: u8 } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            defer file.close();
            match inspect file using Packed {
                Ok(p) -> emit p.data.len(),
                Err(e) -> emit "bad",
            }
            let mut c = file.binary().cursor();
            let p = try c.read::<Packed>();
            emit (p.data, p.after);
        }
    "#;
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![4, 2, b'a', 3, b'b', 7]);
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(out, "5\n(b\"aabbb\", 7)\n");

    // An odd length leaves the codec with half a pair.
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![1, 2, 7]);
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert!(out.starts_with("bad\n"), "{out}");
    assert!(
        matches!(result, Err(RunError::Uncaught { .. })),
        "{result:?}"
    );
}

#[test]
fn push_grows_lists_and_bytes_in_place() {
    emits(
        r#"
        struct H { items: []u32 }
        fn add(list: &mut []u8) { list.push(33); list[0] = 72; }
        fn main() {
            let mut b = b"hi";
            let kept = b;
            add(&mut b);
            b.push(63);
            emit (b, kept);
            let mut h = H { items: [1] };
            h.items.push(2);
            emit h;
        }
        "#,
        &["(b\"Hi!?\", b\"hi\")", "H { items: [1, 2] }"],
    );
}

#[test]
fn annotations_can_be_reflected() {
    emits(
        r#"
        annotation since(version: u32, note: str);
        @since(1, "root") open class Base { @since(2, "a") pub let a: u32; }
        class User extends Base {
            pub let b: u32;
            @since(3, "go") pub fn go(&self) {}
        }
        format F { layout { @since(4, "f") x: u8 } }
        fn main() {
            match since::on(Base) { Some(s) -> emit (s.version, s.note), None -> emit "none", }
            match since::on(User) { Some(s) -> emit s.version, None -> emit "none", }
            match since::on(User, "a") { Some(s) -> emit s.note, None -> emit "none", }
            match since::on(User, "b") { Some(s) -> emit s.note, None -> emit "none", }
            for entry in since::members(User) { match entry { (name, s) -> emit (name, s.version), } }
            emit since::members(F);
        }
        "#,
        &[
            "(1, \"root\")",
            "none",
            "a",
            "none",
            "(\"a\", 2)",
            "(\"go\", 3)",
            "[(\"x\", since { version: 4, note: \"f\" })]",
        ],
    );
}

#[test]
fn codecs_that_nest_without_end_trap() {
    let source = "
        class Again implements Codec<[]u8> {
            pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError {
                match input.read::<Node>() { Ok(n) -> {}, Err(e) -> {}, }
                return b\"\";
            }
            pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
        }
        format Node { layout { rest: [1]u8 via Again } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            let mut c = file.binary().cursor();
            let n = try c.read::<Node>();
        }
    ";
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![0]);
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert!(result.is_err(), "{out} {result:?}");
}

#[test]
fn writing_a_local_element_checks_its_bounds() {
    traps(
        "fn main() { let mut b = b\"a\"; let i: usize = 1; b[i] = 2; }",
        "out of bounds",
    );
    traps(
        "fn main() { let mut l: []u64 = [1]; let i: usize = 1; l[i] = 2; }",
        "out of bounds",
    );
}

#[test]
fn bit_operators_work_at_the_width_of_their_type() {
    emits(
        r"
        fn main() {
            let a: u8 = mask();
            emit (a & 15, a | 1, a ^ 255, ~a);
            emit (a << 1, a >> 3);
            let n: i16 = -16;
            emit (n >> 2, n << 12, ~n);
            let w: u64 = 1;
            emit (w << 63, (w << 63) >> 63);
            let big: u128 = 1;
            emit ((big << 127) >> 126, ~big >> 120);
            // `&` binds tighter than `^`, and `^` than `|`; all above `==`.
            emit 6 | 1 ^ 3 & 2;
            emit 1 << 2 + 1 == 8;
            let mut shift: u32 = 4;
            emit (0x0F << shift) | 1;
        }
        fn mask() -> u8 { return 0xB4; }
        ",
        &[
            "(4, 181, 75, 75)",
            "(104, 22)",
            "(-4, 0, 15)",
            "(9223372036854775808, 1)",
            "(2, 255)",
            "7",
            "true",
            "241",
        ],
    );
    traps(
        "fn main() { let a: u8 = 1; let n: u32 = 8; emit a << n; }",
        "shift by",
    );
    traps(
        "fn main() { let a: i64 = 1; let n: i64 = -1; emit a >> n; }",
        "shift by",
    );
}

#[test]
fn a_zip_entry_that_fails_its_crc_is_corrupted() {
    let mut bytes = ZIPPED.to_vec();
    // Offset 16 of each central directory record is its CRC32.
    for at in 0..bytes.len() - 4 {
        if bytes[at..at + 4] == *b"PK\x01\x02" {
            bytes[at + 16] ^= 0xFF;
        }
    }
    let mut host = MemoryHost::new();
    host.insert_file("bad.zip", bytes);
    let source = r"
        fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
            let archive = try Archive::open(args[0]);
            for entry in archive.entries() {
                for chunk in try entry.stream(64) { emit chunk; }
            }
        }
    ";
    let (out, result) = execute(source, &mut host, &["bad.zip"]);
    assert!(
        matches!(&result, Err(RunError::Uncaught(e)) if e.contains("Corrupted")),
        "{result:?} {out}"
    );
}

/// More entries than one report can hold.
#[test]
fn a_zip_with_many_entries_lists_all_of_them() {
    const COUNT: u32 = 140_000;
    let mut zip = Vec::new();
    let mut directory = Vec::new();
    for _ in 0..COUNT {
        let position = u32::try_from(zip.len()).unwrap_or(0);
        // Local header: signature, 22 bytes, a one byte name, no extra field.
        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&[0; 22]);
        zip.extend_from_slice(&[1, 0, 0, 0, b'f']);
        directory.extend_from_slice(b"PK\x01\x02");
        directory.extend_from_slice(&[0; 24]);
        directory.extend_from_slice(&[1, 0]);
        directory.extend_from_slice(&[0; 12]);
        directory.extend_from_slice(&position.to_le_bytes());
        directory.push(b'f');
    }
    let offset = zip.len() as u64;
    let size = directory.len() as u64;
    zip.extend(directory);
    let end = zip.len() as u64;
    // ZIP64 end of central directory, its locator, then the classic record.
    zip.extend_from_slice(b"PK\x06\x06");
    zip.extend_from_slice(&44_u64.to_le_bytes());
    zip.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    for value in [u64::from(COUNT), u64::from(COUNT), size, offset] {
        zip.extend_from_slice(&value.to_le_bytes());
    }
    zip.extend_from_slice(b"PK\x06\x07\0\0\0\0");
    zip.extend_from_slice(&end.to_le_bytes());
    zip.extend_from_slice(&[1, 0, 0, 0]);
    zip.extend_from_slice(b"PK\x05\x06\0\0\0\0\xFF\xFF\xFF\xFF");
    zip.extend_from_slice(&[0xFF; 8]);
    zip.extend_from_slice(&[0, 0]);

    let mut host = MemoryHost::new();
    host.insert_file("big.zip", zip);
    // Not stressed: collecting before every allocation would take hours here.
    let (program, facts) = compiled(
        "fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
        let archive = try Archive::open(args[0]);
        emit archive.entries().len();
    }",
    );
    let (out, result) = run(
        &program,
        &facts,
        Box::new(host),
        &["big.zip".to_owned()],
        false,
    );
    assert_eq!(result, Ok(()));
    assert_eq!(out, format!("{COUNT}\n"));
}

/// A memory host where one directory cannot be listed.
struct Locked(MemoryHost);

impl HostAdapter for Locked {
    fn open(&mut self, p: &str, m: OpenMode, c: &CapSet) -> Result<ResourceId, IoError> {
        self.0.open(p, m, c)
    }
    fn read_at(&mut self, i: ResourceId, o: Offset, b: &mut [u8]) -> Result<ByteCount, IoError> {
        self.0.read_at(i, o, b)
    }
    fn write_all_at(&mut self, i: ResourceId, o: Offset, d: &[u8]) -> Result<(), IoError> {
        self.0.write_all_at(i, o, d)
    }
    fn flush(&mut self, i: ResourceId) -> Result<(), IoError> {
        self.0.flush(i)
    }
    fn close(&mut self, i: ResourceId) -> Result<(), IoError> {
        self.0.close(i)
    }
    fn stat(&self, i: ResourceId) -> Result<ResourceStat, IoError> {
        self.0.stat(i)
    }
    fn list_dir(&self, path: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        if path == "d/locked" {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }
        let mut found = self.0.list_dir(path, caps)?;
        found.push(DirEntry {
            path: "d/locked".to_owned(),
            is_dir: true,
        });
        Ok(found)
    }
}

#[test]
fn walk_errors_can_be_caught() {
    let mut host = MemoryHost::new();
    host.insert_file("d/a", b"a".to_vec());
    let source = r#"
        fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
            let dir = try Directory::open(args[0]);
            match dir.walk() { Ok(files) -> emit files.len(), Err(e) -> emit "denied", }
        }
    "#;
    let (program, facts) = compiled(source);
    let host = Box::new(Locked(host));
    let (out, result) = run(&program, &facts, host, &["d".to_owned()], true);
    assert_eq!(result, Ok(()));
    assert_eq!(out, "denied\n");
}

#[test]
fn bytes_inside_a_list_change_in_place() {
    emits(
        r#"
        fn pick(n: &mut u64) -> u64 { n = n + 1; return 0; }
        fn main() {
            let mut rows: [][]u8 = [b"a"];
            let kept = rows[0];
            let mut calls: u64 = 0;
            rows[pick(&mut calls)].push(98);
            rows[pick(&mut calls)][0] = 99;
            emit rows;
            emit kept;
            emit calls;
        }
        "#,
        &["[b\"cb\"]", "b\"a\"", "2"],
    );
}

/// `until end` and codecs see the whole file, not a first window of it.
#[test]
fn a_cursor_reads_a_format_once_and_whole() {
    let mut data = vec![1];
    data.resize(10_001, 7);
    let mut host = MemoryHost::new();
    host.insert_file("long", data);
    let source = r#"
        class Loud implements Codec<[]u8> {
            pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError { emit "decoding"; match input.read::<u8>() { Ok(b) -> {}, Err(e) -> {}, } return b""; }
            pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
        }
        format Rest { layout { first: [1]u8 via Loud, items: repeat u8 until end } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            let mut cursor = file.binary().cursor();
            let rest = try cursor.read::<Rest>();
            emit rest.items.len();
        }
    "#;
    let (out, result) = execute(source, &mut host, &["long"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(out, "decoding\n10000\n");
}

/// Types keep their short name, whichever module declares them.
#[test]
fn modules_share_types_and_impls() {
    let files = [
        (
            "shapes",
            "pub struct P { pub x: u8 } pub enum E { A(u8) }
             fn twice(n: u8) -> u8 { return n * 2; }
             impl P { pub fn double(&self) -> u8 { return twice(self.x); } }",
        ),
        (
            "extra",
            "use shapes::P; impl P { pub fn next(&self) -> u8 { return self.x + 1; } }",
        ),
    ];
    let root = "use shapes::{P, E as Kind}; use extra;
        fn twice() -> u8 { return 0; }
        fn main() {
            let p = P { x: 4 };
            emit p.double(); emit p.next(); emit twice(); emit p;
            match Kind::A(7) { Kind::A(n) -> emit n, }
        }";
    let tokens = lex(root).unwrap_or_else(|e| panic!("{e}"));
    let program = parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let program = lunitte_syntax::link(program, &["main".to_owned()], &mut |module| {
        let name = module.join("/");
        Ok(files.iter().find(|f| f.0 == name).map(|f| f.1.to_owned()))
    })
    .unwrap_or_else(|e| panic!("{e}"));
    let facts = lunitte_typecheck::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
    let (out, result) = run(&program, &facts, Box::new(MemoryHost::new()), &[], true);
    assert_eq!(result, Ok(()));
    assert_eq!(out, "8\n5\n0\nP { x: 4 }\n7\n");
}

/// A `for` copies the list it walks only when the body names it.
#[test]
fn a_list_is_walked_as_it_was() {
    emits(
        r"
        fn main() {
            let mut a: []u64 = [1, 2, 3];
            let mut seen: []u64 = [];
            for x in a { a[2] = 9; a.push(x); seen.push(x); }
            emit (seen, a);
            for x in a { if x == 1 { a = [7]; } }
            emit a;
            for x in seen { seen = [x]; }
            emit seen;
            let mut b: []u64 = [4, 5];
            for x in b { b[1] = 0; emit x; }
            for x in b { let r = &mut b; r[1] = 8; emit x; }
        }
        ",
        &[
            "([1, 2, 3], [1, 2, 9, 1, 2, 3])",
            "[7]",
            "[3]",
            "4",
            "5",
            "4",
            "0",
        ],
    );
}

/// Calls every method the standard library and the built-in types offer, so
/// that one which checks but cannot be compiled does not go unnoticed.
#[test]
fn every_library_method_compiles_and_runs() {
    let source = r#"
        format Pair { layout { a: u8 } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]), cap::write(args[0]), cap::read(args[1]), cap::read(args[2]) {
            let mut file = try File::open(args[0], OpenMode::ReadWrite);
            try file.write_all_at(0, b"h");
            try file.flush();
            emit file.path();
            emit file.matches(Pair);
            let binary = file.binary();
            emit binary.len();
            for chunk in try file.stream(64) { emit chunk.len() + chunk.count(); }
            let mut c = binary.cursor();
            let a = try c.peek::<Pair>();
            let b = try c.read::<Pair>();
            emit a.a == b.a;
            try c.seek(0);
            try c.skip(1);
            try c.align(2);
            emit (c.position(), c.remaining());
            let mut hash = Digest::sha256();
            hash.update(b"a");
            emit hash.finalize().len();
            let seen = inspect file { identity, };
            emit seen.identity.matches(Pair);
            let text = "ab";
            let mut list: []i64 = [1];
            list.push(2);
            emit (text.len(), text.count(), list.len(), list.count());
            emit (b"a".len(), b"a".count(), b"a".encode(Encoding::Hex));
            try file.close();
            let dir = try Directory::open(args[1]);
            for f in try dir.walk() { emit f.path(); }
            try dir.close();
            let zip = try Archive::open(args[2]);
            emit zip.entries().len();
            try zip.close();
        }
    "#;
    // A method added to the library has to be added above.
    for line in lunitte_typecheck::PRELUDE.lines() {
        let Some((_, rest)) = line.trim().split_once("pub fn ") else {
            continue;
        };
        let name = rest.split(['(', '<']).next().unwrap_or_default();
        assert!(
            [".", "::"].iter().any(|dot| {
                source.contains(&format!("{dot}{name}("))
                    || source.contains(&format!("{dot}{name}::<"))
            }),
            "`{name}` is not called"
        );
    }
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![b'x', b'y']);
    host.insert_file("d/one", vec![1]);
    host.insert_file("a.zip", ZIPPED.to_vec());
    let (out, result) = execute(source, &mut host, &["in.bin", "d", "a.zip"]);
    assert_eq!(result, Ok(()), "{out}");
}

#[test]
fn an_object_that_reaches_itself_equals_itself() {
    emits(
        "class N { pub let mut next: N?; }
         fn main() { let mut n = N { next: None }; n.next = n; emit n == n; }",
        &["true"],
    );
}

/// A read is left at each codec and resumed, at every depth of containers.
#[test]
fn a_read_resumes_where_each_codec_left_it() {
    let source = r#"
        class Sum implements Codec<[]u8> {
            pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError {
                let mut total: u8 = 0;
                while true { match input.read::<u8>() { Ok(x) -> { total = total + x; }, Err(e) -> { break; }, } }
                let mut out: []u8 = b"";
                out.push(total);
                return out;
            }
            pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
        }
        format Row { layout { len: u8, a: [len]u8 via Sum, b: [1]u8 via Sum, tail: u8 == 9 } }
        format Table {
            layout {
                magic: u8 == 7,
                first: [2]u8 via Sum,
                rows: repeat Row until end,
                last @1: [1]u8 via Sum,
            }
        }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            let mut c = file.binary().cursor();
            let t = try c.read::<Table>();
            emit (t.first, t.last);
            for row in t.rows { emit (row.len, row.a, row.b, row.tail); }
        }
    "#;
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![7, 1, 2, 2, 3, 4, 5, 9, 0, 6, 9]);
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["(03, 01)", "(2, 07, 05, 9)", "(0, 00, 06, 9)",]
    );
}

/// Cursors keep the pages of a file between reads, but not past a change.
#[test]
fn a_read_after_a_write_sees_the_new_bytes() {
    let source = r#"
        format R { layout { a: u8, b @1: u8 } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]), cap::write(args[0]) {
            let mut file = try File::open(args[0], OpenMode::ReadWrite);
            let mut c = file.binary().cursor();
            try c.skip(1);
            emit try c.peek::<R>();
            try file.write_all_at(2, b"\x09");
            emit try c.peek::<R>();
        }
    "#;
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![1, 2, 3]);
    let (out, result) = execute(source, &mut host, &["in.bin"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["{ a: 2, b: 3 }", "{ a: 2, b: 9 }"]
    );
}

#[test]
fn a_position_of_128_bits_is_not_cut_short() {
    const PAST: &str = "let h: u128 = (18446744073709551615 as u128) + 1;";
    for body in [
        "let a = [1, 2]; emit a[h];",
        "let mut a = [1, 2]; a[h + 1] = 9;",
        "let a = b\"abc\"; emit a[h..h + 2];",
    ] {
        traps(
            &format!("fn main() {{ {PAST} {body} }}"),
            "is not a valid position",
        );
    }
    traps(
        "fn main() { let a = [1]; let i: i128 = -1; emit a[i]; }",
        "`-1` is not a valid position",
    );
    emits(
        "fn main() { let a = [1, 2]; let i: u128 = 1; let j: i128 = 0; emit a[i] + a[j]; }",
        &["3"],
    );
}

/// The ways out that `try`s in `defer`s share run each pending one once, and
/// return the error of the last that failed.
#[test]
fn failing_defers_share_one_way_out() {
    let many = "    defer try bad(2);\n".repeat(100);
    let source = format!(
        "enum E {{ A(u32) }}
        fn bad(n: u32) -> void ! E {{ emit n; return Err(E::A(n)); }}
        fn between() {{ emit \"between\"; }}
        fn g() -> u64 ! E {{
            defer try bad(1);
            defer between();
        {many}            return 7;
        }}
        fn main() {{ match g() {{ Ok(v) -> emit v, Err(e) -> emit e, }} }}"
    );
    let mut expected = vec!["2"; 100];
    expected.extend(["between", "1", "E::A(1)"]);
    emits(&source, &expected);
}

#[test]
fn reading_past_the_limit_of_values_is_named() {
    let source = "
        format R { layout { a: u8 } }
        format Many { layout { items: repeat R until end } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            let mut c = file.binary().cursor();
            let m = try c.read::<Many>();
        }
    ";
    let mut host = MemoryHost::new();
    host.insert_file("in.bin", vec![0; 2_100_000]);
    let (_, result) = execute_once(source, &mut host, &["in.bin"]);
    let Err(RunError::Uncaught(message)) = result else {
        panic!("{result:?}");
    };
    assert!(message.contains("ParseError::LimitExceeded"), "{message}");
}

/// Codecs run inside one another up to 64 deep, and no further.
#[test]
fn codecs_nest_sixty_four_deep() {
    let source = "
        class Deep implements Codec<[]u8> {
            pub fn decode(&self, input: &mut Cursor) -> []u8 ! ParseError {
                if input.remaining() > 0 {
                    match input.read::<Node>() { Ok(n) -> {}, Err(e) -> { return Err(ParseError::Truncated); }, }
                }
                return b\"\";
            }
            pub fn encode(&self, value: []u8, out: &mut Writer) -> void ! IoError {}
        }
        format Node { layout { n: u8, body: [n]u8 via Deep } }
        fn main(args: []Path) -> void ! IoError, ParseError, BoundsError with cap::read(args[0]) {
            let file = try File::open(args[0], OpenMode::ReadOnly);
            let mut c = file.binary().cursor();
            let n = try c.read::<Node>();
            emit n.n;
        }
    ";
    for (depth, fits) in [(64_u8, true), (65, false)] {
        let mut host = MemoryHost::new();
        host.insert_file("in.bin", (0..depth).rev().collect());
        let (out, result) = execute(source, &mut host, &["in.bin"]);
        if fits {
            assert_eq!(result, Ok(()), "{out}");
        } else {
            let Err(RunError::Trap { message, .. }) = result else {
                panic!("{result:?}");
            };
            assert!(message.contains("nested too deeply"), "{message}");
        }
    }
}
