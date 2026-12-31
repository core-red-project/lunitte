//! Every code the sources write is listed in `docs/reference/diagnostics.md`, and only
//! those.

use std::collections::BTreeSet;
use std::path::Path;

/// The codes in `text` that are written between two `quote`s.
fn codes(text: &str, quote: char) -> impl Iterator<Item = String> {
    text.split(quote).map(str::to_owned).filter(|part| {
        part.len() == 5
            && (part.starts_with('E') || part.starts_with('W'))
            && part[1..].bytes().all(|b| b.is_ascii_digit())
    })
}

fn sources(dir: &Path, found: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap_or_else(|e| panic!("{e}")).path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("report.rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
            found.extend(codes(&text, '"'));
        }
    }
}

#[test]
fn every_code_is_listed() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut used = BTreeSet::new();
    for name in ["syntax", "typecheck", "ir", "cli"] {
        sources(&repo.join(format!("crates/lunitte-{name}/src")), &mut used);
    }
    let listed = std::fs::read_to_string(repo.join("docs/reference/diagnostics.md"))
        .unwrap_or_else(|e| panic!("{e}"));
    let listed: BTreeSet<String> = codes(&listed, '`').collect();
    let missing: Vec<_> = used.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&used).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "not listed: {missing:?}; no longer used: {stale:?}"
    );
}
