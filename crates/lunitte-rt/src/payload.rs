//! What a compiled program carries about its sources.

use lunitte_vm::Module;
use std::hash::{DefaultHasher, Hasher};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub module: Vec<String>,
    /// Where it was, for the messages of traps.
    pub path: String,
    pub text: String,
}

/// Three length-prefixed fields per source, the root file first.
#[must_use]
pub fn encode(sources: &[Source]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in sources {
        for field in [&s.module.join("::"), &s.path, &s.text] {
            out.extend((field.len() as u64).to_le_bytes());
            out.extend(field.as_bytes());
        }
    }
    out
}

pub fn decode(mut bytes: &[u8]) -> Result<Vec<Source>, String> {
    let bad = || "the program's sources are damaged".to_owned();
    let field = |bytes: &mut &[u8]| {
        let (len, rest) = bytes.split_at_checked(8).ok_or_else(bad)?;
        let len = u64::from_le_bytes(len.try_into().map_err(|_| bad())?);
        let len = usize::try_from(len).map_err(|_| bad())?;
        let (text, rest) = rest.split_at_checked(len).ok_or_else(bad)?;
        *bytes = rest;
        String::from_utf8(text.to_vec()).map_err(|_| bad())
    };
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let module = field(&mut bytes)?;
        out.push(Source {
            module: module.split("::").map(str::to_owned).collect(),
            path: field(&mut bytes)?,
            text: field(&mut bytes)?,
        });
    }
    Ok(out)
}

/// Native code names functions and instructions by number, so the runtime has
/// to compile exactly what the compiler saw.
#[must_use]
pub fn fingerprint(module: &Module) -> u64 {
    let mut hash = DefaultHasher::new();
    for f in &module.functions {
        hash.write(format!("{:?}{:?}", f.code, f.scalar).as_bytes());
    }
    hash.write(format!("{:?}", module.consts).as_bytes());
    hash.finish()
}

/// `file:line:column:`, counting characters.
#[must_use]
pub(crate) fn place(source: &Source, offset: usize) -> String {
    let before = &source.text.as_bytes()[..offset.min(source.text.len())];
    let line = before.split(|&b| b == b'\n').count();
    let start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let column = String::from_utf8_lossy(&before[start..]).chars().count() + 1;
    format!("{}:{line}:{column}:", source.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_survive_the_trip_and_damage_is_reported() {
        let sources = vec![Source {
            module: vec!["a".to_owned(), "b".to_owned()],
            path: "a/b.lun".to_owned(),
            text: "fn main() { emit \"é\\0\"; }".to_owned(),
        }];
        let bytes = encode(&sources);
        assert_eq!(decode(&bytes), Ok(sources));
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    }
}
