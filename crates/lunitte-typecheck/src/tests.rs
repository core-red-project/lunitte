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

#[test]
fn typechecks_example_baseline_cleanly() {
    accepts(include_str!("../../../examples/tour.lun"));
}

#[test]
fn typechecks_the_object_model_tour() {
    accepts(include_str!("../../../examples/audit.lun"));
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
fn an_annotation_number_must_fit_its_type() {
    let tokens = lunitte_syntax::lex("annotation v(x: u8); @v(300) struct S { a: u8 }")
        .unwrap_or_else(|e| panic!("{e}"));
    let program = lunitte_syntax::parse(&tokens).unwrap_or_else(|e| panic!("{e}"));
    let errors = format!("{:?}", crate::analyze(&program).err());
    assert!(errors.contains("wrong arguments for `@v`"), "{errors}");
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
