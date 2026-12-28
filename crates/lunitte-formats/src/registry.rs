//! In-memory registry of parsed `FormatDecl` definitions.

use lunitte_syntax::{FormatDecl, Item, ParseSyntaxError, lex, parse};
use std::collections::BTreeMap;

/// Registry mapping format names to their declarative AST definitions.
#[derive(Debug, Default)]
pub struct FormatRegistry {
    formats: BTreeMap<String, FormatDecl>,
}

impl FormatRegistry {
    /// Creates an empty format registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a parsed `FormatDecl`.
    pub fn register(&mut self, decl: FormatDecl) {
        self.formats.insert(decl.name.clone(), decl);
    }

    /// Lexes, parses, and registers all `format` declarations found in `source`.
    pub fn register_source(&mut self, source: &str) -> Result<usize, String> {
        let tokens = lex(source).map_err(|e| e.to_string())?;
        let program = parse(&tokens).map_err(|e: ParseSyntaxError| e.to_string())?;
        let mut count = 0;
        for item in program.items {
            if let Item::Format(fmt_decl) = item {
                self.register(fmt_decl);
                count += 1;
            }
        }
        Ok(count)
    }

    /// Looks up a registered format by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&FormatDecl> {
        self.formats.get(name)
    }
}
