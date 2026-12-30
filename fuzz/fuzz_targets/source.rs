//! Any text goes through the lexer, the formatter, the parser and the checker
//! without a panic.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    let _ = lunitte_syntax::format(source);
    let Ok(tokens) = lunitte_syntax::lex(source) else {
        return;
    };
    if let Ok(program) = lunitte_syntax::parse(&tokens) {
        let _ = lunitte_typecheck::analyze(&program);
    }
});
