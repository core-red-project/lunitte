//! Programs compiled and run over an in-memory filesystem.

use lunitte_host_memory::MemoryHost;
use lunitte_syntax::{lex, parse};
use lunitte_vm::{RunError, compile, run_stressed};

/// Compiles and runs `source`, returning what it emitted.
fn execute(source: &str, host: &mut MemoryHost, args: &[&str]) -> (String, Result<(), RunError>) {
    let tokens = lex(source).unwrap_or_else(|e| panic!("{e}"));
    let program = parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let facts = lunitte_typecheck::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
    let module = compile(&program, &facts).unwrap_or_else(|e| panic!("{e}"));
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let mut out = Vec::new();
    let result = run_stressed(&module, host, &args, &mut out);
    (String::from_utf8_lossy(&out).into_owned(), result)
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
            for file: File in dir.walk() {{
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
