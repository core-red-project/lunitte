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
    accepts(include_str!("../../../examples/tour.lun"));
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
    rejects("@test fn t(x: u8) -> void {}", "exactly when");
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
        "`Nope` is not a codec",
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

#[test]
fn annotation_arguments_go_by_position_name_or_default() {
    accepts("annotation v(a: u8, b: u8 = 7); @v(1) struct S {} @v(b: 2, a: 1) struct T {}");
    accepts("annotation v; enum E { @v A } fn f(@v x: u8) {} @v format F { layout { a: u8 } }");
    rejects(
        "annotation v(a: u8); @v(b: 1) struct S {}",
        "wrong arguments",
    );
    rejects(
        "annotation v(a: u8, b: u8 = 7); @v(b: 1) struct S {}",
        "wrong arguments",
    );
    rejects(
        "annotation v(a: u8); @v(1, a: 1) struct S {}",
        "wrong arguments",
    );
    rejects("annotation v(a: str = 1);", "wrong default");
    rejects("annotation v; @v @v struct S {}", "written twice");
    rejects("fn f(@test x: u8) {}", "not valid here");
}

#[test]
fn using_what_is_deprecated_warns() {
    let warnings = |src: &str| {
        let tokens = lunitte_syntax::lex(src).unwrap_or_else(|e| panic!("{e}"));
        let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
        let facts = crate::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
        facts
            .warnings
            .into_iter()
            .map(|w| w.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        warnings("@deprecated(\"why\") fn old() {} fn f() { old(); }"),
        ["`old` is deprecated: why"]
    );
    assert_eq!(
        warnings("struct S { @deprecated a: u8 } fn f(s: S) -> u8 { return s.a; }"),
        ["`S::a` is deprecated"]
    );
    assert_eq!(
        warnings("enum E { @deprecated A } fn f() { let e = E::A; }"),
        ["`E::A` is deprecated"]
    );
    assert!(warnings("@deprecated fn a() {} @deprecated fn b() { a(); }").is_empty());
}

#[test]
fn a_target_limits_where_an_annotation_goes() {
    accepts("@target(field, variant) annotation c; struct S { @c a: u8 } enum E { @c A }");
    accepts("@target(struct, format, param) annotation c; @c struct S {} fn f(@c x: u8) {}");
    rejects(
        "@target(field) annotation c; @c struct S {}",
        "cannot annotate a struct",
    );
    rejects(
        "@target(method) annotation c; @c fn f() {}",
        "cannot annotate a function",
    );
    rejects("@target(nothing) annotation c;", "takes some of");
    rejects("@target annotation c;", "takes some of");
    rejects("@target(field) struct S {}", "not valid here");
}

#[test]
fn annotation_arguments_can_be_lists() {
    accepts("annotation t(names: []str, at: []u8 = [1]); @t([\"a\", \"b\"]) struct S {}");
    accepts("annotation n(v: i8); @n(-128) struct S {}");
    rejects(
        "annotation t(v: []u8); @t([1, 300]) struct S {}",
        "wrong arguments",
    );
    rejects(
        "annotation t(v: []u8); @t(1) struct S {}",
        "wrong arguments",
    );
    rejects("annotation n(v: u8); @n(-1) struct S {}", "wrong arguments");
}

#[test]
fn deprecated_layout_fields_and_formats_warn() {
    let warnings = |src: &str| {
        let tokens = lunitte_syntax::lex(src).unwrap_or_else(|e| panic!("{e}"));
        let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
        let facts = crate::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
        facts
            .warnings
            .into_iter()
            .map(|w| w.message)
            .collect::<Vec<_>>()
    };
    let format =
        "format F { layout { @deprecated(\"gone\") a: u8, s: struct { @deprecated b: u8 } } }";
    let read = "fn f(x: F) -> u64 { return x.a as u64 + x.s.b as u64; }";
    assert_eq!(
        warnings(&format!("{format} {read}")),
        ["`a` is deprecated: gone", "`b` is deprecated"]
    );
    assert_eq!(
        warnings("@deprecated format F { layout { a: u8 } } fn f(x: F) {}"),
        ["`F` is deprecated"]
    );
    assert_eq!(
        warnings("@deprecated annotation old; @old struct S {}"),
        ["`old` is deprecated"]
    );
}

#[test]
fn a_bound_is_checked_with_its_type_arguments() {
    let s = "interface Show<T> { fn show(&self) -> T; } struct S {} \
             impl Show<u8> for S { fn show(&self) -> u8 { return 4; } }";
    accepts(&format!(
        "{s} fn a<T, X: Show<T>>(x: X) -> T {{ return x.show(); }} fn f() -> u8 {{ return a(S {{}}); }}"
    ));
    rejects(
        &format!("{s} fn a<X: Show<str>>(x: X) {{}} fn f() {{ a(S {{}}); }}"),
        "does not implement",
    );
    rejects(
        "interface N {} struct B<T: N> { v: T } fn f() { let b = B { v: 1 }; }",
        "does not implement",
    );
    rejects("struct S {} fn f<T: S>(x: T) {}", "is not an interface");
    rejects("struct S {} impl Eq for S {}", "is built in");
    rejects("struct S {} impl Ord for S {}", "missing `Ord::compare`");
}

#[test]
fn inference_does_not_depend_on_the_order_of_literals() {
    accepts(
        "fn pick<T>(a: T, b: T) -> T { return b; } \
         fn f(x: u8) -> u8 { let a = [1, x]; return pick(1, x) + pick(x, 1) + a[0]; }",
    );
}

#[test]
fn names_and_structs_that_cannot_be() {
    rejects("fn f<T, T>() {}", "declared twice");
    rejects("fn f(a: u8, a: str) {}", "declared twice");
    rejects(
        "enum P { Two(u8, u8) } fn f(p: P) { match p { Two(a, a) -> emit a, } }",
        "bound twice",
    );
    rejects("struct N { next: N? }", "cannot contain itself");
    rejects(
        "struct A { b: B } struct B { a: A }",
        "cannot contain itself",
    );
    rejects(
        "struct W<T> { v: T } struct N { n: W<N> }",
        "cannot contain itself",
    );
    accepts("struct W<T> { v: T } struct N { n: W<W<u8>>, rest: []N }");
}

#[test]
fn match_knows_what_is_left_out_and_what_never_runs() {
    accepts("fn f(n: u8) { match n { 0..=127 -> emit 0, 128..=255 -> emit 1, } }");
    accepts("fn f(n: i8) { match n { -128..0 | 0 -> emit 0, 1..=127 -> emit 1, } }");
    rejects(
        "fn f(n: u8) { match n { 0..=100 -> emit 1, 102..=255 -> emit 2, } }",
        "does not cover",
    );
    rejects(
        "enum E { A, B } fn f(e: E) { match e { Aa -> emit 1, } }",
        "has no variant",
    );
    rejects(
        "fn f(o: u8?) { match o { 1 -> emit 1, _ -> emit 2, } }",
        "does not match",
    );
    rejects(
        "fn f(n: u8) { match n { x | 1 -> emit 1, _ -> emit 2, } }",
        "cannot bind",
    );
    let tokens = lunitte_syntax::lex(
        "fn f(n: u8, s: str) { match n { 0..=10 -> emit 1, 3 | 5 -> emit 2, _ -> emit 3, } \
         match s { \"a\" -> emit 1, \"a\" -> emit 2, _ -> emit 3, } }",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let facts = crate::analyze(&program).unwrap_or_else(|e| panic!("{e:?}"));
    let said: Vec<&str> = facts.warnings.iter().map(|w| w.message.as_str()).collect();
    assert_eq!(said, ["arm 2 of this `match` can never run"; 2]);
}

#[test]
fn guards_and_values_of_match() {
    accepts("fn f(n: u8) -> u8 { return match n { x if x > 3 -> x, _ -> 0, }; }");
    accepts(
        "fn f(o: u8?) -> u8 { let v = match o { Some(x) -> x, None -> return 0, }; return v; }",
    );
    rejects(
        "fn f(b: bool) { match b { true -> emit 1, false if b -> emit 2, } }",
        "does not cover",
    );
    rejects(
        "fn f() { match 1 { _ if 3 -> emit 1, _ -> emit 2, } }",
        "expected `bool`",
    );
    rejects(
        "fn f() { let x = match 1 { 1 -> 2, _ -> \"a\", }; }",
        "expected `str`",
    );
    accepts("fn f() { while true { let x = match 1 { 1 -> 2, _ -> break, }; } }");
    // A loop left that way may end, so the function may not have returned.
    rejects(
        "fn f() -> u8 { while true { let x = match 1 { 1 -> 2, _ -> break, }; } }",
        "not every path",
    );
    rejects(
        "fn f() { let x = match 1 { 1 -> 2, _ -> emit 3, }; }",
        "gives one",
    );
}

#[test]
fn self_is_only_taken_from_a_known_type() {
    let k = "interface K { fn same(&self, o: Self) -> u8; } \
             class A implements K { pub fn same(&self, o: A) -> u8 { return 1; } }";
    accepts(&format!(
        "{k} fn f<T: K>(x: T, y: T) -> u8 {{ return x.same(y); }}"
    ));
    rejects(
        &format!("{k} fn f(x: K, y: K) -> u8 {{ return x.same(y); }}"),
        "cannot be called",
    );
    rejects(
        &format!("{k} fn g<T: K>(x: T) {{}} fn f(x: K) {{ g(x); }}"),
        "does not implement",
    );
    rejects(
        "interface K { fn d(&self, o: Self) {} } open class A implements K {} \
         class B extends A { pub fn d(&self, o: B) {} }",
        "does not match",
    );
}

#[test]
fn annotations_name_types_and_answer_for_values() {
    accepts(
        "annotation v(p: type); struct Old {} @v(Old) struct New {} \
         fn f(n: New) -> str { return match v::of(n) { Some(a) -> a.p, None -> \"\", }; }",
    );
    rejects(
        "annotation v(p: type); @v(Nope) struct S {}",
        "is not a type",
    );
    rejects(
        "annotation v(); fn f() { let x = v::of(1); }",
        "takes a `struct`",
    );
}

#[test]
fn a_test_names_only_files_beside_it() {
    accepts("@test(args: [\"fx/a\"]) fn t(args: []Path) {}");
    rejects(
        "@test(args: [\"../a\"]) fn t(args: []Path) {}",
        "without `..`",
    );
    rejects(
        "@test(args: [\"/etc/hosts\"]) fn t(args: []Path) {}",
        "relative",
    );
    rejects("@test fn t(args: []Path) {}", "exactly when");
}

#[test]
fn a_bound_is_asked_of_every_type_written() {
    let b = "interface N {} struct B<T: N> { v: T }";
    rejects(
        &format!("{b} struct H {{ a: B<u8>? }}"),
        "does not implement",
    );
    rejects(&format!("{b} fn f(x: []B<str>) {{}}"), "does not implement");
    rejects(
        &format!("{b} fn f() {{ let y: B<bool>? = None; }}"),
        "does not implement",
    );
}

#[test]
fn generic_code_cannot_grow_without_end() {
    let w = "struct W<T> { v: T }";
    rejects(
        &format!("{w} fn f<T>(x: T) {{ f(W {{ v: x }}); }}"),
        "without end",
    );
    rejects(
        "fn a<T>(x: T) { b([x]); } fn b<U>(x: U) { a(x); }",
        "without end",
    );
    rejects(
        &format!("{w} struct R<T> {{ kids: []R<W<T>> }}"),
        "without end",
    );
    rejects(
        &format!(
            "{w} interface Go {{ fn go(&self); }} class C<T> implements Go {{ pub let v: T; \
             pub fn go(&self) {{ let n: Go = C {{ v: W {{ v: self.v }} }}; n.go(); }} }}"
        ),
        "without end",
    );
    accepts(&format!(
        "{w} fn f<T>(x: T, n: u8) {{ if n > 0 {{ f(x, n - 1); }} f(W {{ v: 1 }}, 0); }} \
         fn s<A, B>(a: A, b: B) {{ s(b, a); }} struct L<T> {{ head: T, tail: []L<T> }}"
    ));
}

#[test]
fn an_annotation_as_an_argument() {
    let a = "annotation r(min: u8 = 0); annotation f(x: r, all: []r = []);";
    accepts(&format!("{a} @f(@r(1), all: [@r()]) struct S {{}}"));
    rejects(&format!("{a} @f(@r(300)) struct S {{}}"), "wrong arguments");
    rejects(
        &format!("{a} annotation o(); @f(@o()) struct S {{}}"),
        "wrong arguments",
    );
    rejects(
        "annotation a(x: a = @a()); fn f() {}",
        "cannot contain itself",
    );
}

#[test]
fn a_result_cannot_be_emitted_however_deep() {
    let f = "fn f() -> u8 ! IoError { return 1; }";
    rejects(&format!("{f} fn g() {{ emit [f()]; }}"), "cannot emit");
    rejects(
        &format!("{f} fn g() {{ emit (1, Some(f())); }}"),
        "cannot emit",
    );
}

#[test]
fn tuples_and_grouping_are_written_types() {
    accepts("fn f() -> (u32, str) { return (1, \"a\"); } fn g(x: ([]u8)?) {}");
    rejects("fn f() -> (u32, str) { return (1, 2); }", "expected");
    rejects("fn f(x: ([]u8)?) -> []u8 { return x; }", "found `([]u8)?`");
    rejects("struct S { a: (S, u8) }", "cannot contain itself");
}

#[test]
fn a_read_record_is_not_an_inspected_one() {
    let format = "format F { layout { n: u8 } meta { twice: layout.n } }";
    // Checked even though nothing calls `g`.
    let g = |body: &str| {
        format!(
            "{format} fn g(file: File, c: &mut Cursor) -> void ! IoError, ParseError, BoundsError \
             with cap::read(file) {{ {body} }}"
        )
    };
    rejects(
        &g(
            "match inspect file using F { Ok(found) -> { let mut a = found; a = try c.read::<F>(); emit a; }, Err(e) -> emit e, }",
        ),
        "has no `meta`",
    );
    // Every way of putting the two together.
    for mix in ["let l = [a, b];", "let mut x = a; x = b;"] {
        rejects(
            &g(&format!(
                "match inspect file using F {{ Ok(a) -> {{ let b = try c.read::<F>(); {mix} }}, Err(e) -> emit e, }}"
            )),
            "has no `meta`",
        );
    }
    rejects(&g("let a = try c.read::<F>(); emit a.meta;"), "meta");
    accepts(&g("let a = try c.read::<F>(); emit a.n;"));
}

#[test]
fn lazy_is_for_bytes_still_in_the_file() {
    accepts("format F { layout { n: u8, @lazy data: [n]u8 } meta { d: layout.data } }");
    for field in [
        "a: u8",
        "a: [4]u16le",
        "a: [4]u8 via Zlib",
        "a: [4]u8 via Deflate",
    ] {
        rejects(
            &format!("format F {{ layout {{ @lazy {field} }} }}"),
            "`@lazy` needs",
        );
    }
    rejects("struct S { @lazy a: u8 }", "`@lazy` is not valid here");
    rejects(
        "format F { layout { @lazy(1) a: [4]u8 } }",
        "`@lazy` is not valid here",
    );
}

#[test]
fn what_cannot_run_is_refused_by_check() {
    rejects(
        "format F { layout { a: u8, b: value (a, a) } }",
        "cannot use this kind of expression",
    );
    for name in ["Format", "Writer"] {
        rejects(
            &format!("struct S {{ x: {name}? }}"),
            "cannot be written as a type",
        );
    }
    accepts("fn f(view: ByteView) -> u64 { return view.len() as u64; }");
    accepts("struct Kept { report: InspectReport?, metas: []Metadata }");
}
