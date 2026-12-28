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
    inspect_format(&mut host, &mut session, format, &registry)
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

fn layout(fields: &str) -> String {
    format!("format F {{ layout @0 {{ {fields} }} }}")
}

/// Reads `bytes` as a single field of type `ty`.
fn read_one(ty: &str, bytes: &[u8]) -> Result<Value, LunitteError> {
    let report = inspect(&layout(&format!("v: {ty}")), "F", bytes.to_vec())?;
    if let Some(error) = report.structure.error {
        return Err(error);
    }
    let value = report.structure.fields.get("v").cloned();
    value.ok_or_else(|| LunitteError::Spec("no value".to_owned()))
}

#[track_caller]
fn reads(ty: &str, bytes: &[u8], expected: Value) {
    assert_eq!(read_one(ty, bytes), Ok(expected), "{ty}");
}

fn float(v: f64) -> Value {
    Value::Float(v.to_bits())
}

fn text(s: &str) -> Value {
    Value::Str(s.to_owned().into())
}

#[test]
fn every_primitive_decodes_known_bytes() {
    let int = Value::Int;
    reads("u24be", &[1, 2, 3], int(0x01_0203));
    reads("i24le", &[0xFF, 0xFF, 0xFF], int(-1));
    reads("u48be", &[0, 0, 0, 0, 1, 0], int(256));
    reads("u128le", &[0xFF; 16], Value::Wide(u128::MAX));
    reads("i128be", &[0xFF; 16], int(-1));
    reads("f16le", &[0x00, 0x3E], float(1.5));
    reads("bf16be", &[0x3F, 0xC0], float(1.5));
    let one_and_a_half = Value::Quad(0x3FFF_8000 << 96);
    let f80 = [0, 0, 0, 0, 0, 0, 0, 0xC0, 0xFF, 0x3F];
    reads("f80le", &f80, one_and_a_half.clone());
    // The lowest mantissa bit of an f80 survives; an f64 would drop it.
    let precise = Value::Quad((0x3FFF << 112) | (1 << 49));
    reads("f80le", &[1, 0, 0, 0, 0, 0, 0, 0x80, 0xFF, 0x3F], precise);
    let mut quad = [0; 16];
    quad[..2].copy_from_slice(&[0x3F, 0xFF]);
    quad[2] = 0x80;
    reads("f128be", &quad, one_and_a_half);
    reads("fixed<16,16>be", &[0, 1, 0x80, 0], float(1.5));
    reads("fixed<2,14>be", &[0xC0, 0], float(-1.0));
    reads("uleb128", &[0xE5, 0x8E, 0x26], int(624_485));
    reads("vlq", &[0x81, 0x00], int(128));
    reads("zigzag", &[3], int(-2));
    reads("synchsafe", &[0, 0, 2, 1], int(257));
    reads("bool", &[1], Value::Bool(true));
    reads("bcd", &[0x42], int(42));
    reads("unix32le", &[0, 0x5E, 0xD0, 0xB2], int(-1_294_967_296));
    reads(
        "filetime",
        &116_444_736_000_000_000_u64.to_le_bytes(),
        int(0),
    );
    reads("hfs_time", &2_082_844_800_u32.to_be_bytes(), int(0));
    // 2024-03-05 13:30:10 as DOS time then date.
    reads(
        "dos_datetime",
        &[0xC5, 0x6B, 0x65, 0x58],
        int(1_709_645_410),
    );
    reads("[4]utf8", "añ!".as_bytes(), text("añ!"));
    reads("utf8z", b"hi\0tail", text("hi"));
    reads("[4]utf16le", &[b'h', 0, b'i', 0], text("hi"));
    reads("utf16bez", &[0, b'h', 0, 0], text("h"));
    reads("[1]latin1", &[0xF1], text("ñ"));
    let id: Vec<u8> = (0..16).collect();
    reads("uuid", &id, text("00010203-0405-0607-0809-0a0b0c0d0e0f"));
    reads("guid", &id, text("03020100-0504-0706-0809-0a0b0c0d0e0f"));
}

#[test]
fn invalid_values_are_rejected() {
    for (ty, bytes) in [
        ("bool", &[2][..]),
        ("bcd", &[0x1A]),
        ("synchsafe", &[0x80, 0, 0, 0]),
        ("[2]ascii", &[0xC3, 0xB1]),
        ("[1]utf16le", &[0]),
        ("asciiz", b"unterminated"),
        ("vlq", &[0x80; 12]),
    ] {
        assert!(read_one(ty, bytes).is_err(), "{ty}");
    }
}

#[test]
fn bits_variants_codecs_and_positions() {
    let spec = "
        format Point { layout { x: u8, y: u8 } }
        format F {
            layout @0 {
                high: bits { a: u3, b: u5 },
                low: bits lsb { a: u3, b: u5 },
                body: match high.a { 5 -> Point, _ -> [2]u8 },
                packed_len: u8,
                raw_len: u8 derive len(text),
                text: [packed_len]u8 via Deflate,
                zipped_len: u8,
                zipped: [zipped_len]u8 via Zlib,
                sub: [2]u8 via Point,
                base: struct { skip: u8, here @self: u8, next @self + 1: u8 },
            }
        }";
    let deflated = miniz_oxide::deflate::compress_to_vec(b"hola hola hola", 6);
    let zlibbed = miniz_oxide::deflate::compress_to_vec_zlib(b"zz", 6);
    let mut bytes = vec![0b1010_0011, 0b1010_0011, 7, 9];
    bytes.push(u8::try_from(deflated.len()).unwrap_or(0));
    bytes.push(14);
    bytes.extend(&deflated);
    bytes.push(u8::try_from(zlibbed.len()).unwrap_or(0));
    bytes.extend(&zlibbed);
    bytes.extend([1, 2, 44, 55]);

    let report = inspect(spec, "F", bytes.clone());
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert_eq!(report.structure.error, None, "{:?}", report.structure);
    let get = |path: &str| {
        let mut parts = path.split('.');
        let mut value = report.structure.fields.get(parts.next()?)?;
        for part in parts {
            value = value.field(part)?;
        }
        Some(value.clone())
    };
    assert_eq!(get("high.a"), Some(Value::Int(5)));
    assert_eq!(get("high.b"), Some(Value::Int(3)));
    assert_eq!(get("low.a"), Some(Value::Int(3)));
    assert_eq!(get("low.b"), Some(Value::Int(20)));
    assert_eq!(get("body.y"), Some(Value::Int(9)));
    assert_eq!(
        get("text"),
        Some(Value::Bytes(std::sync::Arc::new(
            b"hola hola hola".to_vec()
        )))
    );
    assert_eq!(
        get("zipped"),
        Some(Value::Bytes(std::sync::Arc::new(b"zz".to_vec())))
    );
    assert_eq!(get("sub.x"), Some(Value::Int(1)));
    assert_eq!(get("base.here"), Some(Value::Int(44)));
    assert_eq!(get("base.next"), Some(Value::Int(55)));

    // A wrong derived value is a structural error.
    bytes[5] = 13;
    assert!(matches!(
        inspect(spec, "F", bytes).map(|r| r.structure.error),
        Ok(Some(_))
    ));
}

#[test]
fn recursion_is_bounded_and_repeat_fills_its_region() {
    let spec = "
        format Node { layout { len: u8, children: [len]u8 via Tree } }
        format Tree { layout { nodes: repeat Node until end } }
        format F { layout { root: repeat Node until end } }";
    let report = inspect(spec, "F", vec![2, 1, 0, 0]);
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert_eq!(report.structure.error, None, "{:?}", report.structure);

    // Each level wraps the previous one: far deeper than the limit.
    let deep: Vec<u8> = (0..200).rev().collect();
    let error = inspect(spec, "F", deep).map(|r| r.structure.error);
    assert_eq!(error, Ok(Some(ParseError::LimitExceeded.into())));
}

#[test]
fn extends_keeps_the_base_and_adds_conditions() {
    let spec = "
        format Base { layout @0 { open kind: u8, size: u8 } meta { size: layout.size } }
        format F extends Base { require { layout.size > 3 } }";
    let report = inspect(spec, "F", vec![1, 9]);
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert_eq!(report.structure.error, None);
    assert_eq!(report.meta.get("size"), Some(&Value::Int(9)));
    assert!(error_of(spec, &[1, 2]).is_some());

    let mut registry = FormatRegistry::new();
    for bad in [
        "format A { layout { x: u8 } } format F extends A { layout { x: u16le } }",
        "format F extends Missing {}",
        "format F extends F {}",
    ] {
        assert!(registry.register_source(bad).is_err(), "{bad}");
    }
}

#[test]
fn find_last_crosses_pages_and_reports_absence() {
    let spec = layout("tail @find_last(b\"END!\"): struct { magic: [4]u8, n: u8 }");
    let mut bytes = vec![0_u8; 200_000];
    // Straddles a 64 KiB window boundary counted from the end.
    let at = 200_000 - 65_536 - 2;
    bytes[at..at + 4].copy_from_slice(b"END!");
    bytes[at + 4] = 7;
    let report = inspect(&spec, "F", bytes);
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    let n = report
        .structure
        .fields
        .get("tail")
        .and_then(|t| t.field("n"));
    assert_eq!(n, Some(&Value::Int(7)), "{:?}", report.structure);
    assert!(error_of(&spec, b"nothing here").is_some());
}

#[test]
fn zip_central_directory() {
    let mut zip = Vec::new();
    zip.extend_from_slice(b"PK\x03\x04");
    for (value, width) in [
        (20, 2),
        (0, 2),
        (0, 2),
        (0, 4),
        (0, 4),
        (2, 4),
        (2, 4),
        (1, 2),
        (0, 2),
    ] {
        le(&mut zip, value, width);
    }
    zip.extend_from_slice(b"ahi");
    let directory = zip.len() as u64;
    zip.extend_from_slice(b"PK\x01\x02");
    for (value, width) in [
        (20, 2),
        (20, 2),
        (0, 2),
        (0, 2),
        (0, 4),
        (0, 4),
        (2, 4),
        (2, 4),
        (1, 2),
        (0, 2),
        (0, 2),
        (0, 2),
        (0, 2),
        (0, 4),
        (0, 4),
    ] {
        le(&mut zip, value, width);
    }
    zip.push(b'a');
    let size = zip.len() as u64 - directory;
    zip.extend_from_slice(b"PK\x05\x06");
    for (value, width) in [
        (0, 2),
        (0, 2),
        (1, 2),
        (1, 2),
        (size, 4),
        (directory, 4),
        (0, 2),
    ] {
        le(&mut zip, value, width);
    }

    let spec = include_str!("../../../formats/zip.lun");
    let report = inspect(spec, "Zip", zip);
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert_eq!(report.structure.error, None, "{:?}", report.structure);
    assert_eq!(report.meta.get("entries"), Some(&Value::Int(1)));
}

#[test]
fn decompression_stops_at_the_limit() {
    let spec = layout("n: u32le, data: [n]u8 via Deflate");
    let mut bytes = Vec::new();
    // 257 MiB of zeros packs into about 260 KiB.
    let packed = miniz_oxide::deflate::compress_to_vec(&vec![0; 257 << 20], 6);
    le(&mut bytes, packed.len() as u64, 4);
    bytes.extend(packed);
    assert_eq!(
        error_of(&spec, &bytes),
        Some(ParseError::LimitExceeded.into())
    );
}

#[test]
fn a_meta_key_that_fails_keeps_the_rest_of_the_report() {
    let spec = "format F {
        layout { count: u8, items: [count]u32le }
        meta { count: layout.count, first: layout.items[0] }
    }";
    let Ok(report) = inspect(spec, "F", vec![0]) else {
        panic!("a failing key is not a failing inspection");
    };
    assert!(report.structure.ok);
    assert_eq!(report.meta.get("count"), Some(&Value::Int(0)));
    assert!(report.meta_errors.contains_key("first"));
}
