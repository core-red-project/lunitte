//! A built executable must do exactly what `lunitte run` does: same output,
//! same messages, same exit status. Needs the system's `cc`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn outcome(command: &mut Command) -> (String, String, Option<i32>) {
    let done = command.output().unwrap_or_else(|e| panic!("{e}"));
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (text(&done.stdout), text(&done.stderr), done.status.code())
}

fn lunitte(dir: &Path, args: &[&str]) -> (String, String, Option<i32>) {
    outcome(
        Command::new(env!("CARGO_BIN_EXE_lunitte"))
            .args(args)
            .env("LUNITTE_RT", runtime_library())
            .current_dir(dir),
    )
}

/// A test run leaves the runtime's library in `deps/`, under a hashed name.
fn runtime_library() -> PathBuf {
    let deps = Path::new(env!("CARGO_BIN_EXE_lunitte")).with_file_name("deps");
    let entries = std::fs::read_dir(&deps).unwrap_or_else(|e| panic!("{e}"));
    let library = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.starts_with("liblunitte_rt") && p.extension().is_some_and(|x| x == "a")
        })
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
    library.unwrap_or_else(|| panic!("no runtime library in {}", deps.display()))
}

/// Builds `source` as `name`, and returns what `build` reported.
fn build(dir: &Path, name: &str, source: &str) -> String {
    std::fs::write(dir.join(format!("{name}.lun")), source).unwrap_or_else(|e| panic!("{e}"));
    let built = lunitte(dir, &["build", &format!("{name}.lun"), "-o", name]);
    assert_eq!(built.2, Some(0), "{name}: {built:?}");
    built.0
}

/// Runs the source and the executable with `args`, which must agree.
fn both(dir: &Path, name: &str, args: &[&str]) -> (String, String, Option<i32>) {
    let file = format!("{name}.lun");
    let interpreted = lunitte(dir, &[&["run", &file], args].concat());
    let native = outcome(Command::new(dir.join(name)).args(args).current_dir(dir));
    assert_eq!(native, interpreted, "{name} {}", args.len());
    interpreted
}

/// Whether the interpreter gets through `call`.
fn succeeds(function: &str, call: &str) -> bool {
    let source = format!("{function}\nfn main() {{ emit {call}; }}");
    let tokens = lunitte_syntax::lex(&source).unwrap_or_else(|e| panic!("{e}"));
    let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let facts = lunitte_typecheck::analyze(&program).unwrap_or_else(|e| panic!("{call}: {e:?}"));
    let module = lunitte_vm::compile(&program, &facts).unwrap_or_else(|e| panic!("{e}"));
    let mut host = lunitte_host_native::NativeHost::new();
    lunitte_vm::run(&module, &mut host, &[], &mut std::io::sink()).is_ok()
}

/// One function per operator and type, called on the edges of the type.
fn arithmetic() -> (String, Vec<String>) {
    let types = [
        ("u8", "0", "255"),
        ("u16", "0", "65535"),
        ("u32", "0", "4294967295"),
        ("u64", "0", "18446744073709551615"),
        ("i8", "-128", "127"),
        ("i16", "-32768", "32767"),
        ("i32", "-2147483648", "2147483647"),
        ("i64", "-9223372036854775808", "9223372036854775807"),
    ];
    let ops = [
        ("add", "+"),
        ("sub", "-"),
        ("mul", "*"),
        ("div", "/"),
        ("rem", "%"),
        ("and", "&"),
        ("or", "|"),
        ("xor", "^"),
        ("shl", "<<"),
        ("shr", ">>"),
    ];
    let mut functions = String::new();
    let mut calls = Vec::new();
    for (ty, low, high) in types {
        let signed = ty.starts_with('i');
        let mut values = vec![low.to_owned(), high.to_owned()];
        values.extend(["0", "1", "3", "7"].map(str::to_owned));
        if signed {
            values.extend(["-1", "-5"].map(str::to_owned));
        }
        for (op, sign) in ops {
            let _ = writeln!(
                functions,
                "fn {op}_{ty}(a: {ty}, b: {ty}) -> {ty} {{ return a {sign} b; }}"
            );
            for a in &values {
                for b in &values {
                    calls.push(format!("{op}_{ty}({a}, {b})"));
                }
            }
        }
        for (op, sign) in [("lt", "<"), ("le", "<="), ("gt", ">"), ("eq", "==")] {
            let _ = writeln!(
                functions,
                "fn {op}_{ty}(a: {ty}, b: {ty}) -> bool {{ return a {sign} b; }}"
            );
            calls.push(format!("{op}_{ty}({low}, {high})"));
            calls.push(format!("{op}_{ty}({high}, {high})"));
        }
        let _ = writeln!(functions, "fn flip_{ty}(a: {ty}) -> {ty} {{ return ~a; }}");
        calls.extend(values.iter().map(|a| format!("flip_{ty}({a})")));
        if signed {
            let _ = writeln!(functions, "fn neg_{ty}(a: {ty}) -> {ty} {{ return -a; }}");
            calls.extend(values.iter().map(|a| format!("neg_{ty}({a})")));
        }
        for (to, ..) in types {
            let _ = writeln!(
                functions,
                "fn cast_{ty}_{to}(a: {ty}) -> {to} {{ return a as {to}; }}"
            );
            calls.extend(values.iter().map(|a| format!("cast_{ty}_{to}({a})")));
        }
    }
    (functions, calls)
}

#[test]
fn built_programs_behave_like_interpreted_ones() {
    let dir = std::env::temp_dir().join(format!("lunitte_native_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));

    // Every call that succeeds is printed by one program. A trap ends the
    // program, so one per function is kept, chosen by the number of arguments.
    let (functions, calls) = arithmetic();
    let by_name: BTreeMap<&str, &str> = functions
        .lines()
        .filter_map(|f| Some((f.strip_prefix("fn ")?.split('(').next()?, f)))
        .collect();
    let mut fine = Vec::new();
    let mut traps = BTreeMap::new();
    for call in &calls {
        let name = call.split('(').next().unwrap_or_default();
        if succeeds(by_name[name], call) {
            fine.push(format!("emit {call};"));
        } else {
            traps.entry(name).or_insert(call);
        }
    }
    let program = format!("{functions}\nfn main() {{ {} }}", fine.join("\n"));
    let report = build(&dir, "values", &program);
    assert!(!report.contains("(0 of"), "{report}");
    let (out, err, status) = both(&dir, "values", &[]);
    assert_eq!((status, err.as_str()), (Some(0), ""));
    assert_eq!(out.lines().count(), fine.len());

    let mut cases = String::new();
    for (i, call) in traps.values().enumerate() {
        let _ = writeln!(cases, "if args.len() == {i} {{ emit {call}; }}");
    }
    build(
        &dir,
        "traps",
        &format!("{functions}\nfn main(args: []Path) {{ {cases} }}"),
    );
    for (i, call) in traps.values().enumerate() {
        let (out, err, status) = both(&dir, "traps", &vec!["x"; i]);
        assert_eq!((out.as_str(), status), ("", Some(2)), "{call}: {err}");
    }

    let loops = "fn sum(n: u64) -> u64 { let mut s: u64 = 0; let mut i: u64 = 0;
            while i < n { if i % 3 == 0 || i > 90 { s = s + i; } i = i + 1; } return s; }
        fn fib(n: u32) -> u64 { if n < 2 { return n as u64; } return fib(n - 1) + fib(n - 2); }
        fn even(n: u32) -> bool { if n == 0 { return true; } return odd(n - 1); }
        fn odd(n: u32) -> bool { if n == 0 { return false; } return even(n - 1); }
        fn main() { emit sum(100); emit fib(20); emit even(9000); emit [fib(5), sum(7)]; }";
    let report = build(&dir, "loops", loops);
    let (out, ..) = both(&dir, "loops", &[]);
    assert!(out.contains("6765"), "{out}");
    assert!(report.contains("(4 of 5"), "{report}");

    // Traps of compiled code run the `defer`s of those who called it.
    let trapping = "fn halve(a: u8, b: u8) -> u8 { return a / b; }
        fn deep(n: u64) -> u64 { return deep(n + 1) + 1; }
        fn note(n: u8) { emit n; }
        fn work(b: u8) { defer note(1); defer note(halve(8, 2)); emit halve(8, b); }
        fn main() { defer note(9); work(2); work(0); }";
    build(&dir, "defers", trapping);
    let (out, err, status) = both(&dir, "defers", &[]);
    assert_eq!(
        (out.as_str(), status),
        ("4\n4\n1\n4\n1\n9\n", Some(2)),
        "{err}"
    );
    let endless = "fn deep(n: u64) -> u64 { return deep(n + 1) + 1; }
        fn main() { defer emit_one(); emit deep(0); }
        fn emit_one() { emit 1; }";
    build(&dir, "endless", endless);
    let (_, err, status) = both(&dir, "endless", &[]);
    assert!(err.contains("stack overflow") && status == Some(2), "{err}");

    // Deleting what was built is only for tidiness.
    let _ = std::fs::remove_dir_all(&dir);
}

/// Byte strings and lists held in machine code: growth, views, bounds.
#[test]
fn built_buffers_behave_like_interpreted_ones() {
    let dir = std::env::temp_dir().join(format!("lunitte_buffers_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let native = |name: &str, source: &str, count: &str| {
        let report = build(&dir, name, source);
        assert!(report.contains(count), "{name}: {report}");
        both(&dir, name, &[])
    };

    let helpers = "fn total(d: []u8) -> u64 { let mut s: u64 = 0; for x in d { s = s + x as u64; }
            let mut i: usize = 0; while i < d.len() { s = s + d[i] as u64; i = i + 1; } return s; }
        fn last(d: []u8, n: u64) -> u8 { if n == 0 { return d[d.len() - 1]; } return last(d, n - 1); }
        fn say(n: u64) { emit n; }";
    let program = format!(
        "{helpers}
        fn main() {{
            let mut b = b\"\"; for i in 0..1000 {{ b.push((i % 251) as u8); }}
            b[0] = 7; b[999] = b[0] + b[1];
            emit (b.len(), total(b), last(b, 3), b[0], b[998 + 1]);
            let mut v: []i32 = []; for i in 0..100 {{ v.push(0 - i as i32); }}
            v[99] = 5; let mut s: i64 = 0; for x in v {{ s = s + x as i64; }}
            emit (s, v.len(), v[99], v[1]);
            let mut n: u64 = 0;
            while n < 50 {{ let mut t = b\"abc\"; t.push(100); let w = [n, n + 1]; say(total(t) + w[1]); n = n + 7; }}
            let mut e: []u64 = []; for x in e {{ emit x; }} emit e.len(); e.push(3); emit e[0];
            let f = [true, false]; emit (f[0], f[1]);
        }}"
    );
    let (out, err, status) = native("buffers", &program, "(4 of 4");
    assert_eq!((status, err.as_str()), (Some(0), ""), "{out}");

    // The interpreter calls these with bytes it holds.
    let passed = format!(
        "{helpers}\nfn main() {{ let s = \"text\"; let mut b = b\"xyz\"; b.push(1); emit s; emit total(b); emit total(b\"\"); }}"
    );
    let (out, ..) = native("passed", &passed, "(3 of 4");
    assert_eq!(out, "text\n728\n0\n");

    // Each stops the program where the interpreter does, after the same output.
    let traps = [
        "let b = b\"ab\"; emit 1; emit b[2];",
        "let b = b\"ab\"; let i: i64 = 0 - 1; emit b[i];",
        "let mut b = b\"ab\"; b[2] = 1;",
        "let mut v = [1, 2]; let i: u64 = 9; v[i] = 1;",
        "let v: []u64 = []; emit v[0];",
        "let b = b\"ab\"; let i: u64 = 1; emit b[i + 1];",
    ];
    for (i, body) in traps.iter().enumerate() {
        let source = format!("fn main() {{ {body} }}");
        let found = build(&dir, &format!("trap{i}"), &source);
        let (_, err, status) = both(&dir, &format!("trap{i}"), &[]);
        assert_eq!(status, Some(2), "{body}: {err} {found}");
    }
    // A trap below compiled frames that take bytes.
    let deep = "fn read(d: []u8, i: u64) -> u8 { return d[i]; }
        fn main() { let b = b\"ab\"; emit read(b, 1); emit read(b, 5); }";
    let (out, _, status) = native("below", deep, "(2 of 2");
    assert_eq!((out.as_str(), status), ("98\n", Some(2)));

    // A region a `format` left on disk is not in memory: interpreted.
    std::fs::write(
        dir.join("big.bin"),
        [b"BIG!".as_slice(), &[b'a'; 1000]].concat(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let blob = "use std::{File, OpenMode};
        format Big { mime: \"x/big\", ext: [\"bin\"], sig @0 { b\"BIG!\" } layout @4 { body: [1000]u8, } }
        fn count(d: []u8) -> u64 { let mut s: u64 = 0; for x in d { s = s + x as u64; } return s; }
        fn main(args: []Path) with cap::read(args[0]) {
            match File::open(args[0], OpenMode::ReadOnly) { Ok(file) -> {
                match inspect file using Big { Ok(big) -> { emit count(big.body); }, Err(e) -> { emit e; }, }
            }, Err(e) -> { emit e; }, } }";
    let report = build(&dir, "blob", blob);
    assert!(report.contains("(1 of 2"), "{report}");
    let (out, ..) = both(&dir, "blob", &["big.bin"]);
    assert_eq!(out, "97000\n");

    // A second name must not see what changes: these stay interpreted, or agree.
    let views = [
        "let mut a = b\"ab\"; let c = a; a.push(1); emit (a.len(), c.len());",
        "let mut a = [1, 2]; let c = a; a[0] = 9; emit (a[0], c[0]);",
        "let mut a: []u64 = [1, 2]; let mut n: u64 = 0; for x in a { if n < 3 { a.push(x); } n = n + 1; } emit (n, a.len());",
        "let mut a = b\"ab\"; for x in a { a.push(x); } emit a.len();",
    ];
    for (i, body) in views.iter().enumerate() {
        let source = format!("fn main() {{ {body} }}");
        build(&dir, &format!("view{i}"), &source);
        both(&dir, &format!("view{i}"), &[]);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Structs held in registers: copies, `&mut self` and returning them.
#[test]
fn built_structs_behave_like_interpreted_ones() {
    let dir = std::env::temp_dir().join(format!("lunitte_structs_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let native = |name: &str, source: &str, count: &str| {
        let report = build(&dir, name, source);
        assert!(report.contains(count), "{name}: {report}");
        both(&dir, name, &[])
    };

    let types = "struct P { x: u64, y: u8, on: bool }
        impl P {
            fn new(x: u64) -> P { return P { x: x, y: 1, on: true }; }
            fn sum(&self) -> u64 { return self.x + self.y as u64; }
            fn taken(self) -> u64 { let mut n = self; n.x = 100; return n.x; }
            fn bump(&mut self, n: u64) -> u64 { self.x = self.x + n; self.y = self.y + 1; return self.x; }
            fn twice(&mut self) { self.bump(1); self.bump(self.x); }
        }
        fn moved(p: P, by: u64) -> P { let mut n = p; n.x = n.x + by; return n; }";
    let body = "let mut p = P::new(3); let q = p; let mut r = P::new(0); r = p;
        emit p.bump(4); emit (p.x, p.y, q.x, q.y, r.x, p.on);
        p.twice(); emit (p.x, p.y);
        emit p.taken(); emit p.x;
        let m = moved(p, 10); emit (m.x, p.x);
        let a: u64 = 0; let b: u64 = 50; let mut c = P::new(0);
        for i in a..b { let t = moved(c, i); c = t; c.bump(t.sum()); c.y = 0; }
        emit (c.x, c.sum()); P::new(9); P::new(1).bump(2); emit P::new(7).sum();";
    let program = format!("{types}\nfn main() {{ {body} }}");
    let (out, err, status) = native("structs", &program, "(7 of 7");
    assert_eq!((status, err.as_str()), (Some(0), ""), "{out}");

    // Wider than the return registers, both ways.
    let fields: Vec<String> = (0..16).map(|i| format!("f{i}")).collect();
    let declared: Vec<String> = fields.iter().map(|f| format!("{f}: u32")).collect();
    let given: Vec<String> = (0..16).map(|i| format!("f{i}: {i}")).collect();
    let shown: Vec<String> = fields.iter().map(|f| format!("w.{f}")).collect();
    let wide = format!(
        "struct W {{ {} }}
        impl W {{ fn next(&mut self) -> W {{ self.f0 = self.f0 + 100; self.f15 = self.f15 + 1; return W {{ {} }}; }} }}
        fn main() {{ let mut v = W {{ {} }}; let w = v.next(); emit ({}); emit (v.f0, v.f15); }}",
        declared.join(", "),
        given.join(", "),
        given.join(", "),
        shown.join(", "),
    );
    native("wide", &wide, "(2 of 2");

    // A trap inside a method.
    let trapping = format!(
        "{types}\nfn main() {{ let mut p = P::new(0); let a: u64 = 0; let b: u64 = 300; for i in a..b {{ emit p.bump(i); }} }}"
    );
    let (_, _, status) = native("overflow", &trapping, "of 7");
    assert_eq!(status, Some(2));

    // The interpreter keeps its structs: these calls are not handed over.
    let kept = format!(
        "{types}\nfn main() {{ let mut p = P::new(3); let s = \"kept\"; emit s; p.bump(1); emit (p.sum(), moved(p, 2).x); }}"
    );
    let (out, ..) = native("kept", &kept, "of 7");
    assert_eq!(out, "kept\n(6, 6)\n");

    let _ = std::fs::remove_dir_all(&dir);
}
