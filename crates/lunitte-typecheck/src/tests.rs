use super::*;

fn errors_of(src: &str) -> Vec<TypeError> {
    let Ok(tokens) = lex(src) else {
        panic!("should lex");
    };
    match parse(&tokens) {
        Ok(program) => check_program(&program).err().unwrap_or_default(),
        Err(err) => panic!("should parse: {err}"),
    }
}

#[track_caller]
fn accepts(src: &str) {
    assert_eq!(errors_of(src), [], "{src}");
}

#[track_caller]
fn rejects(src: &str, needle: &str) {
    let errors = errors_of(src);
    assert!(
        errors.iter().any(|e| e.to_string().contains(needle)),
        "expected `{needle}` in {errors:?}\n{src}"
    );
}

#[test]
fn typechecks_example_baseline_cleanly() {
    accepts(include_str!("../../../example.txt"));
}

#[test]
fn typechecks_the_object_model_tour() {
    accepts(include_str!("../../../examples/audit.lun"));
}

#[test]
fn capabilities() {
    let open = |mode: &str, caps: &str| {
        format!(
            "fn f(p: Path) -> void ! IoError {caps} {{ \
             let file = try File::open(p, {mode}); defer file.close(); }}"
        )
    };
    accepts(&open("OpenMode::ReadOnly", "with cap::read(p)"));
    rejects(&open("OpenMode::ReadOnly", ""), "cap::read(p)");
    rejects(
        &open("OpenMode::ReadWrite", "with cap::read(p)"),
        "cap::write(p)",
    );
    // Capabilities follow arguments through calls.
    let callee = "fn g(x: Path) -> void with cap::read(x) {} ";
    accepts(&format!(
        "{callee} fn f(p: Path) -> void with cap::read(p) {{ g(p); }}"
    ));
    rejects(
        &format!("{callee} fn f(p: Path) -> void {{ g(p); }}"),
        "cap::read(p)",
    );
}

#[test]
fn errors_must_be_handled() {
    let g = "enum E { Bad } fn g() -> u8 ! E { return Err(E::Bad); } ";
    accepts(&format!("{g} fn f() -> u8 ! E {{ return try g(); }}"));
    accepts(&format!(
        "{g} fn f() -> u8 {{ match g() {{ Ok(v) -> return v, Err(e) -> return 0, }} }}"
    ));
    rejects(
        &format!("{g} fn f() -> u8 {{ return try g(); }}"),
        "does not declare",
    );
    rejects(&format!("{g} fn f() -> void {{ g(); }}"), "unhandled error");
    rejects(
        &format!("{g} fn f() -> u8 {{ return g(); }}"),
        "expected `u8`",
    );
}

#[test]
fn values_and_operators() {
    accepts("fn f(a: u8) -> bool { let b = a + 1; return b < 10 && !(a == 0); }");
    rejects("fn f() -> void { let x = 1 + true; }", "cannot combine");
    rejects("fn f() -> void { let x: u8 = 256; }", "does not fit");
    rejects(
        "fn f(a: u8, b: u16) -> u16 { return a + b; }",
        "cannot combine",
    );
    rejects("fn f() -> u8 { while false {} }", "not every path");
    rejects("fn f() -> void { break; }", "inside a loop");
    rejects(
        "fn f() -> void { let x = 1; x = 2; }",
        "immutable binding `x`",
    );
    accepts("fn f() -> void { let mut x = 1; while x < 3 { x = x + 1; } }");
}

#[test]
fn inheritance_rules() {
    let base = "open class A { pub open fn id(&self) -> u8 { return 1; } \
                pub fn closed(&self) -> void {} } ";
    accepts(&format!(
        "{base} class B extends A {{ @override pub fn id(&self) -> u8 {{ return super.id() + 1; }} }} \
         fn f(a: A) -> u8 {{ return a.id(); }} fn g(b: B) -> u8 {{ return f(b); }}"
    ));
    rejects(
        &format!("{base} class B extends A {{ pub fn id(&self) -> u8 {{ return 2; }} }}"),
        "needs `@override`",
    );
    rejects(
        &format!("{base} class B extends A {{ @override pub fn closed(&self) -> void {{}} }}"),
        "not `open` in the base",
    );
    rejects("class A {} class B extends A {}", "not an `open` class");
    rejects(
        "open class A extends B {} open class B extends A {}",
        "cycle",
    );
    rejects(
        "abstract class A { abstract fn x(&self) -> void; } class B extends A {}",
        "missing `A::x`",
    );
    rejects(
        "abstract class A {} fn f() -> void { let a = A {}; }",
        "is abstract",
    );
    rejects(
        "class A { let secret: u8; } fn f(a: A) -> u8 { return a.secret; }",
        "not visible",
    );
    rejects(
        "interface I { fn x(&self) -> u8; } class A implements I {}",
        "missing `I::x`",
    );
}

#[test]
fn generics_and_interfaces() {
    let max = "fn max<T: Ord>(a: T, b: T) -> T { if a > b { return a; } return b; } ";
    accepts(&format!(
        "{max} fn f(a: u32) -> u32 {{ return max(a, 3); }}"
    ));
    rejects(
        &format!("struct S {{}} {max} fn f(s: S) -> S {{ return max(s, s); }}"),
        "does not implement `Ord`",
    );
    accepts(
        "struct Box<T> { value: T } impl<T> Box<T> { fn get(&self) -> T { return self.value; } } \
         fn f() -> u8 { let b: Box<u8> = Box { value: 4 }; return b.get(); }",
    );
}

#[test]
fn match_must_be_exhaustive() {
    let e = "enum E { A, B(bool) } ";
    accepts(&format!(
        "{e} fn f(e: E) -> u8 {{ match e {{ E::A -> return 0, B(true) -> return 1, B(false) -> return 2, }} }}"
    ));
    rejects(
        &format!("{e} fn f(e: E) -> void {{ match e {{ A -> {{}}, B(true) -> {{}}, }} }}"),
        "does not cover",
    );
    rejects(
        "fn f(x: u8) -> void { match x { 1 -> {}, } }",
        "does not cover",
    );
}

#[test]
fn formats_are_types() {
    let p = "format P { layout { w: u32be, tag: [4]u8 } } ";
    accepts(&format!(
        "{p} fn f(file: File) -> u32 ! FormatError, IoError {{ let v = try inspect file using P; return v.w; }}"
    ));
    rejects(
        &format!(
            "{p} fn f(file: File) -> void ! FormatError, IoError {{ let v = try inspect file using P; emit v.nope; }}"
        ),
        "has no field `nope`",
    );
}

#[test]
fn annotations() {
    accepts("annotation since(v: str); @since(\"1\") struct S {} @test fn t() -> void {}");
    rejects("@nope struct S {}", "unknown annotation");
    rejects("@test fn t(x: u8) -> void {}", "not valid here");
}

#[test]
fn rejects_what_the_runtime_cannot_do() {
    let errors = errors_of("fn f(p: Path) -> void ! IoError { try File::create(p); }");
    assert!(errors.contains(&TypeError::UnsupportedCall("File::create".to_owned())));

    let errors = errors_of("format F { layout { a: u23le, b: [missing]u8 } }");
    assert!(errors.contains(&TypeError::UnknownType("u23le".to_owned())));
    assert!(errors.contains(&TypeError::UnknownField {
        format: "F".to_owned(),
        name: "missing".to_owned(),
    }));
}

#[test]
fn rejects_write_all_at_on_immutable_file() {
    let errors = errors_of(
        "fn bad(path: Path, data: ByteView) -> void ! IoError, BoundsError \
         with cap::read(path), cap::write(path) { \
         let f = try File::open(path, OpenMode::ReadWrite); \
         try f.write_all_at(0 as Offset, data); }",
    );
    assert_eq!(errors, [TypeError::ImmutableMutation("f".to_owned())]);
}

#[test]
fn capabilities_cannot_be_redirected() {
    let open = "let f = try File::open(p, OpenMode::ReadOnly); defer f.close();";
    rejects(
        &format!(
            "fn f(p: Path, q: Path) -> void ! IoError with cap::read(p) {{ let p = q; {open} }}"
        ),
        "capability target",
    );
    // A caller only sees the base signature, so overrides may not ask for more.
    rejects(
        "interface I { fn x(&self, p: Path) -> void; } class A implements I { \
         fn x(&self, p: Path) -> void with cap::read(p) {} }",
        "does not match",
    );
}

#[test]
fn nothing_is_left_unchecked() {
    rejects(
        "class Box<T> { pub let value: T; pub fn of(v: T) -> Box<T> { return Box { value: v }; } } \
         fn f() -> u8 { let b = Box::of(true); return b.value; }",
        "expected `u8`",
    );
    rejects("fn f() -> void { let x = []; }", "type annotation");
    rejects("struct S {} impl S { fn x(&self) -> u8; }", "has no body");
    rejects("fn f<T: u8>(x: T) -> void {}", "not an interface");
    rejects(
        "interface I<T> extends I<I<T>> {} class A implements I<u8> {}",
        "cycle",
    );
}

#[test]
fn format_constructs_are_typed() {
    let spec = "
        format P { layout { x: u8 } }
        format F {
            layout {
                flags: bits { a: u1, b: u7 },
                body: match flags.a { 0 -> struct { n: u8, a: u8 }, _ -> struct { n: u8 } },
                sub: [1]u8 via P,
                raw: [2]u8 via Deflate,
                name: [3]utf8,
                big: u128le,
            }
        } ";
    let use_it = |expr: &str| {
        format!(
            "{spec} fn f(file: File) -> void ! FormatError, IoError {{ \
             let v = try inspect file using F; {expr} }}"
        )
    };
    accepts(&use_it(
        "let a: u8 = v.flags.b; let b: u8 = v.body.n; let c: u8 = v.sub.x; \
         let d: []u8 = v.raw; let e: str = v.name; let g: u128 = v.big;",
    ));
    // Only what every variant has is reachable.
    rejects(&use_it("emit v.body.a;"), "has no field `a`");
    rejects(
        "format F { layout { a: [1]u8 via Nope } }",
        "unknown type `Nope`",
    );
    rejects("format F { layout { n: u8 via Deflate } }", "via on a non");
    rejects("format F { layout { n: u8 derive open(1) } }", "open(..)");
}

#[test]
fn field_annotations_are_checked() {
    accepts(
        "format F { layout { @deprecated(\"old\") a: u8 } } \
         struct S { @deprecated a: u8 } class C { @deprecated let b: u8; }",
    );
    for bad in [
        "format F { layout { @nope a: u8 } }",
        "format F { layout { s: struct { @test a: u8 } } }",
        "struct S { @nope a: u8 }",
        "class C { @nope let b: u8; }",
    ] {
        assert!(!errors_of(bad).is_empty(), "{bad}");
    }
}

#[test]
fn nested_format_types_are_not_expanded_exponentially() {
    // Each level mentions the previous one twice: 2^40 if expanded naively.
    let mut src = "format F0 { layout { x: u8 } } ".to_owned();
    for i in 1..=40 {
        let p = i - 1;
        let level = format!("format F{i} {{ layout {{ a: F{p}, b: F{p} }} }} ");
        src.push_str(&level);
    }
    accepts(&src);
    accepts("format Tree { layout { l: Tree, r: Tree } }");
}

#[test]
fn errors_point_at_their_statement() {
    let src =
        "struct S { a: Nope }\nfn f() -> void {\n  let x = 1;\n  if true {\n    emit y;\n  }\n}";
    let program = lex(src).ok().and_then(|t| parse(&t).ok());
    let Some(Err(errors)) = program.map(|p| check_located(&p)) else {
        panic!("should fail");
    };
    let at: Vec<&str> = errors
        .iter()
        .filter_map(|d| d.span.map(|s| &src[s.start..s.end]))
        .collect();
    assert_eq!(at, ["struct", "emit"], "{errors:?}");
}

#[test]
fn inference_cases_the_compiler_depends_on() {
    // A generic argument written as a literal decides the callee's parameter.
    accepts(
        "struct P<T> { a: T } fn id<T>(p: P<T>) -> P<T> { return p; } \
         fn f() { let x = id(P { a: 1 }); emit x.a; }",
    );
    // A literal under `as` takes the target's width.
    accepts("fn f() { emit 18446744073709551615 as u128; }");
    // A call with several errors hands over one value that can be returned.
    accepts(
        "fn g() -> void ! IoError, BoundsError {} \
         fn f() -> void ! IoError, BoundsError { \
             match g() { Ok(_) -> {}, Err(e) -> return Err(e), } }",
    );
}

#[test]
fn an_annotation_number_must_fit_its_type() {
    let tokens = lunitte_syntax::lex("annotation v(x: u8); @v(300) struct S { a: u8 }")
        .unwrap_or_else(|e| panic!("{e}"));
    let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let errors = format!("{:?}", crate::analyze(&program).err());
    assert!(errors.contains("wrong arguments for `@v`"), "{errors}");
}

/// A literal that reaches a name is an `i64`: left open, it would pass for a
/// `u64` and skip the checks of one.
#[test]
fn a_name_holds_one_integer_width() {
    let f = "fn f(n: u64) {}";
    for body in [
        "for i in 0..1 { f(i); }",
        "for x in [0] { f(x); }",
        "let a = [0]; f(a[0]);",
        "let o = Some(0); match o { Some(v) -> { f(v); }, None -> {}, }",
    ] {
        rejects(&format!("{f} fn g() {{ {body} }}"), "i64");
    }
    rejects("fn g() { for i in 0..1 { let s: str = i; } }", "str");
    accepts(&format!("{f} fn g() {{ for i: u64 in 0..1 {{ f(i); }} }}"));
    accepts(&format!("{f} fn g(n: u64) {{ for i in 0..n {{ f(i); }} }}"));
}

/// What passes `check` has a type for every expression.
#[test]
fn no_expression_is_left_without_a_type() {
    for body in [
        "emit None;",
        "emit [];",
        "emit (1, None);",
        "for x in [] { emit x; }",
        "let n = [].len(); emit n;",
        "emit 0..3;",
    ] {
        rejects(&format!("fn f() {{ {body} }}"), "cannot be told");
    }
    accepts(
        "fn f(x: i64?) { emit x == None; emit None == x; emit [1] == []; \
         let a: []u8 = []; emit a; }",
    );
}
