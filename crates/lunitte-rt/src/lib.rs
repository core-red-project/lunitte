//! The runtime of a compiled program. The generated code owns the control flow
//! and calls in here; nothing here calls back, so integers are all that cross
//! the boundary and no `unsafe` block is needed.
//!
//! **Stability: Private** (see `docs/reference/api-stability.md`). Only programs built by `lunitte build` link it; its symbols have no stable form.

macro_rules! export {
    ($($(#[$doc:meta])* fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)? $body:block)*) => {$(
        $(#[$doc])*
        // The symbol is prefixed, so it cannot clash with one of the system's.
        #[allow(unsafe_code)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($arg: $ty),*) $(-> $ret)? $body
    )*};
}

/// The exports that a trap leaves through: it unwinds the frames of the program.
macro_rules! export_unwinding {
    ($($(#[$doc:meta])* fn $name:ident($($arg:ident: $ty:ty),*) $body:block)*) => {$(
        $(#[$doc])*
        #[allow(unsafe_code)]
        #[unsafe(no_mangle)]
        pub extern "C-unwind" fn $name($($arg: $ty),*) $body
    )*};
}

mod ir;

#[cfg(test)]
mod tests {
    #[test]
    fn the_only_unsafe_is_the_export_attribute() {
        let sources = [include_str!("lib.rs"), include_str!("ir.rs")];
        // Built in two parts so this test does not find itself.
        let word = ["un", "safe"].concat();
        for text in sources {
            // No block, function, `extern` or `impl`.
            assert_eq!(text.matches(&format!("{word} ")).count(), 0);
            let attribute = format!("{word}(no_mangle)");
            let uses = text.matches(&format!("{word}(")).count();
            assert_eq!(uses, text.matches(&attribute).count());
        }
    }
}
