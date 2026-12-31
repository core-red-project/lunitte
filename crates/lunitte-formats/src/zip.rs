//! The entries of a ZIP file and their bytes, for the two machines.

use crate::{FormatRegistry, NoCodecs, Value, decode_at, inspect_format};
use lunitte_binary::{BinarySession, crc32};
use lunitte_core::{HostAdapter, LunitteError, ResourceId};
use lunitte_syntax::ast::{FieldSpec, TypeExpr};

const ZIP: &str = include_str!("../../../formats/zip.lun");

/// An entry longer than this is not decompressed.
const MAX_ENTRY: u64 = 256 * 1024 * 1024;

/// Where an entry is in its archive, and what it takes to read it.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// The compression method of the archive format.
    pub method: u16,
    /// Whether it is encrypted.
    pub encrypted: bool,
    /// Offset of its bytes in the archive.
    pub position: u64,
    /// The size stored.
    pub packed: u64,
    /// The size once decompressed.
    pub size: u64,
    /// CRC32 of the uncompressed bytes.
    pub crc: u32,
}

#[derive(Debug)]
/// What a file turned out to hold.
pub enum Listing {
    /// A ZIP, with these entries.
    Entries(Vec<(String, Entry)>),
    /// It has the ZIP signature and does not parse.
    Broken,
    /// Not a ZIP.
    NotZip,
}

/// Lists a ZIP file. The directory is decoded one entry at a time: one report
/// holding all of them would hit the evaluator's limit on values.
pub fn list(host: &mut dyn HostAdapter, id: ResourceId) -> Result<Listing, LunitteError> {
    let mut registry = FormatRegistry::new();
    registry.register_source(ZIP).map_err(LunitteError::Spec)?;
    let Some(zip) = registry.get("Zip") else {
        return Err(LunitteError::Spec("the ZIP format is missing".to_owned()));
    };
    let mut end = zip.clone();
    if let Some(layout) = &mut end.layout {
        layout.fields.retain(|f| f.name != "directory");
    }
    end.meta.clear();
    let mut session = BinarySession::new(&*host, id)?;
    let report = inspect_format(host, &mut session, &end, &registry)?;
    let broken = if report.identity.matched {
        Listing::Broken
    } else {
        Listing::NotZip
    };
    let number = |v: Option<&Value>| match v {
        Some(Value::Int(n)) => u64::try_from(*n).unwrap_or(0),
        _ => 0,
    };
    let Some(total) = report.structure.fields.get("total") else {
        return Ok(broken);
    };
    if !report.structure.ok {
        return Ok(broken);
    }
    let spec = FieldSpec::Typed {
        ty: TypeExpr::Path(vec!["ZipEntry".to_owned()]),
        verify: None,
    };
    let mut at = number(total.field("offset"));
    let mut entries = Vec::new();
    // Every entry takes bytes, so a false count ends at the end of the file.
    for _ in 0..number(total.field("count")) {
        let decoded = decode_at(host, &mut session, &spec, at, &registry, &NoCodecs);
        let (item, next) = match decoded {
            Ok(found) => found,
            Err(e @ (LunitteError::Io(_) | LunitteError::Spec(_))) => return Err(e),
            Err(_) => return Ok(broken),
        };
        at = next;
        let Some(Value::Str(name)) = item.field("name") else {
            continue;
        };
        if name.ends_with('/') {
            continue;
        }
        let local = item.field("local");
        let header = |f: &str| number(local.and_then(|l| l.field(f)));
        let entry = Entry {
            method: u16::try_from(number(item.field("compression"))).unwrap_or(u16::MAX),
            encrypted: number(item.field("flags").and_then(|f| f.field("encrypted"))) != 0,
            position: number(item.field("position"))
                + 30
                + header("name_len")
                + header("extra_len"),
            packed: number(item.field("packed_size")),
            size: number(item.field("size")),
            crc: u32::try_from(number(item.field("crc32"))).unwrap_or(0),
        };
        entries.push((name.to_string(), entry));
    }
    session.ensure_unchanged(&*host)?;
    Ok(Listing::Entries(entries))
}

impl Entry {
    /// Whether it is stored or deflated, clear, and not too large.
    #[must_use]
    pub fn readable(&self) -> bool {
        !self.encrypted
            && self.size <= MAX_ENTRY
            && self.packed <= MAX_ENTRY
            && matches!(self.method, 0 | 8)
    }

    /// Its content from the bytes at `position`, if it is what the directory says.
    #[must_use]
    pub fn expand(&self, raw: Vec<u8>) -> Option<Vec<u8>> {
        let limit = usize::try_from(self.size).unwrap_or(0);
        let data = match self.method {
            0 => Some(raw),
            _ => miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, limit).ok(),
        };
        data.filter(|d| d.len() == limit && crc32(d) == self.crc)
    }
}
