//! End-to-end inspection of the bundled formats and hostile inputs.

use lunitte_binary::{BinarySession, crc32};
use lunitte_core::{CapSet, HostAdapter, LunitteError, OpenMode, ParseError};
use lunitte_formats::{FormatRegistry, InspectReport, Value, inspect_format};
use lunitte_host_memory::MemoryHost;

fn inspect(spec: &str, format: &str, bytes: Vec<u8>) -> Result<InspectReport, LunitteError> {
    let mut registry = FormatRegistry::new();
    assert!(registry.register_source(spec).is_ok(), "spec should parse");
    let Some(format) = registry.get(format) else {
        panic!("format missing");
    };
    let mut host = MemoryHost::new();
    host.insert_file("f", bytes);
    let mut caps = CapSet::new();
    caps.grant_read("f");
    let id = host.open("f", OpenMode::ReadOnly, &caps)?;
    let mut session = BinarySession::new(&host, id)?;
    inspect_format(&mut host, &mut session, format)
}

fn error_of(spec: &str, bytes: &[u8]) -> Option<LunitteError> {
    inspect(spec, "F", bytes.to_vec())
        .ok()
        .and_then(|r| r.structure.error)
}

fn le(out: &mut Vec<u8>, value: u64, width: usize) {
    out.extend_from_slice(&value.to_le_bytes()[..width]);
}

fn png_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let mut covered = kind.to_vec();
    covered.extend_from_slice(data);
    let mut out = u32::try_from(data.len())
        .unwrap_or(0)
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(&covered);
    out.extend_from_slice(&crc32(&covered).to_be_bytes());
    out
}

#[test]
fn png_with_chunks_spanning_many_pages() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(
        *b"IHDR",
        &[0, 0, 0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0],
    ));
    let pixels: Vec<u8> = (0..=250).cycle().take(1_500_000).collect();
    png.extend(png_chunk(*b"IDAT", &pixels));
    png.extend(png_chunk(*b"IEND", &[]));

    let spec = include_str!("../../../formats/png.lun");
    let Ok(report) = inspect(spec, "Png", png.clone()) else {
        panic!("inspect");
    };
    assert_eq!(report.structure.error, None);
    assert_eq!(report.meta.get("height"), Some(&Value::Int(3)));

    png[700_000] ^= 1;
    let Ok(report) = inspect(spec, "Png", png) else {
        panic!("inspect");
    };
    assert!(matches!(
        report.structure.error,
        Some(LunitteError::Integrity(_))
    ));
    assert_eq!(report.structure.failed_at.as_deref(), Some("chunks.crc"));
}

#[test]
fn zip_stops_before_the_central_directory() {
    let mut zip = Vec::new();
    for name in ["a.txt", "b.txt"] {
        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&[0; 14]);
        le(&mut zip, 4, 4); // comp_size
        le(&mut zip, 4, 4);
        le(&mut zip, name.len() as u64, 2);
        le(&mut zip, 0, 2);
        zip.extend_from_slice(name.as_bytes());
        zip.extend_from_slice(b"data");
    }
    zip.extend_from_slice(b"PK\x01\x02");

    let spec = include_str!("../../../formats/zip.lun");
    let Ok(report) = inspect(spec, "Zip", zip) else {
        panic!("inspect");
    };
    assert_eq!(report.structure.error, None);
    let Some(Value::List(entries)) = report.structure.fields.get("entries") else {
        panic!("entries");
    };
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[1].field("name"),
        Some(&Value::Bytes(b"b.txt".to_vec()))
    );
}

#[test]
fn elf_follows_the_section_table_offset() {
    let mut elf = b"\x7FELF\x02\x01\x01\x00".to_vec();
    elf.extend_from_slice(&[0; 8]);
    for (value, width) in [(2, 2), (62, 2), (1, 4), (0x1000, 8), (0, 8), (72, 8)] {
        le(&mut elf, value, width);
    }
    // flags, ehsize, phentsize, phnum, shentsize, shnum, shstrndx
    for (value, width) in [(0, 4), (64, 2), (0, 2), (0, 2), (64, 2), (1, 2), (0, 2)] {
        le(&mut elf, value, width);
    }
    elf.extend_from_slice(&[0; 8]); // gap before the table at 72
    elf.extend_from_slice(&[0; 64]);

    let spec = include_str!("../../../formats/elf.lun");
    let Ok(report) = inspect(spec, "Elf64", elf.clone()) else {
        panic!("inspect");
    };
    assert_eq!(report.structure.error, None);
    assert_eq!(report.meta.get("entry"), Some(&Value::Int(0x1000)));

    elf.truncate(100);
    let Ok(report) = inspect(spec, "Elf64", elf) else {
        panic!("inspect");
    };
    assert!(matches!(
        report.structure.error,
        Some(LunitteError::Bounds(_))
    ));
}

#[test]
fn verify_works_outside_chunks() {
    let spec = "format F { layout { a: [4]u8, c: u32be verify CRC32 { covers: a } } }";
    assert!(matches!(
        error_of(spec, b"AAAAZZZZ"),
        Some(LunitteError::Integrity(_))
    ));
    let mut good = b"AAAA".to_vec();
    good.extend_from_slice(&crc32(b"AAAA").to_be_bytes());
    assert_eq!(error_of(spec, &good), None);
}

#[test]
fn primitives_decode_with_sign_and_order() {
    let spec = "format F { layout { a: u16le, b: i16be, c: sleb128, d: uleb128, e: f32le } }";
    let mut bytes = vec![0x34, 0x12, 0xFF, 0xFE, 0x7F, 0xE5, 0x8E, 0x26];
    bytes.extend_from_slice(&1.5_f32.to_le_bytes());
    let Ok(report) = inspect(spec, "F", bytes) else {
        panic!("inspect");
    };
    let get = |name: &str| report.structure.fields.get(name).cloned();
    assert_eq!(get("a"), Some(Value::Int(0x1234)));
    assert_eq!(get("b"), Some(Value::Int(-2)));
    assert_eq!(get("c"), Some(Value::Int(-1)));
    assert_eq!(get("d"), Some(Value::Int(624_485)));
    assert_eq!(get("e"), Some(Value::Float(1.5_f64.to_bits())));
}

#[test]
fn hostile_input_ends_in_an_error() {
    let endless = "format F { layout { xs: repeat struct {} until 1 == 2 } }";
    assert_eq!(error_of(endless, b"x"), Some(ParseError::NoProgress.into()));

    let huge = "format F { layout { n: u64le, xs: [n]u32le } }";
    assert!(matches!(
        error_of(huge, &[0xFF; 16]),
        Some(LunitteError::Bounds(_))
    ));

    let wrong = "format F { layout { a: u8 == 7 } }";
    assert_eq!(
        error_of(wrong, b"x"),
        Some(ParseError::ConstraintFailed.into())
    );
}

#[test]
fn a_wrong_format_is_not_blamed_on_the_file() {
    let spec = "format F { layout { a: [nope]u8 } }";
    assert!(matches!(
        inspect(spec, "F", Vec::new()),
        Err(LunitteError::Spec(_))
    ));
}
