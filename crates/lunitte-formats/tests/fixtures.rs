//! The bundled formats against files written by other tools (`ffmpeg`, Python).

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, InspectReport, Value, inspect_format, quad_to_f64};
use lunitte_host_memory::MemoryHost;

fn inspect(spec: &str, format: &str, bytes: &[u8]) -> InspectReport {
    let mut registry = FormatRegistry::new();
    assert!(registry.register_source(spec).is_ok(), "spec should parse");
    let Some(decl) = registry.get(format) else {
        panic!("format missing");
    };
    let mut host = MemoryHost::new();
    host.insert_file("f", bytes.to_vec());
    let mut caps = CapSet::new();
    caps.grant_read("f");
    let Ok(id) = host.open("f", OpenMode::ReadOnly, &caps) else {
        panic!("open");
    };
    let Ok(mut session) = BinarySession::new(&host, id) else {
        panic!("session");
    };
    let report = inspect_format(&mut host, &mut session, decl, &registry);
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert_eq!(report.structure.error, None, "{:?}", report.structure);
    report
}

/// The `body` of the chunk tagged `id`.
fn chunk(report: &InspectReport, id: [u8; 4]) -> &Value {
    let Some(Value::List(chunks)) = report.structure.fields.get("chunks") else {
        panic!("no chunks");
    };
    let tag = Value::Bytes(id.to_vec().into());
    let found = chunks.iter().find(|c| c.field("id") == Some(&tag));
    let Some(body) = found.and_then(|c| c.field("body")) else {
        panic!("no chunk {id:?}");
    };
    body
}

macro_rules! format_and_fixture {
    ($format:literal, $file:literal, $name:literal) => {
        inspect(
            include_str!(concat!("../../../formats/", $format)),
            $name,
            include_bytes!(concat!("fixtures/", $file)),
        )
    };
}

#[test]
fn wav() {
    let report = format_and_fixture!("wav.lun", "tone.wav", "Wave");
    let format = chunk(&report, *b"fmt ");
    assert_eq!(format.field("sample_rate"), Some(&Value::Int(8000)));
    assert_eq!(format.field("channels"), Some(&Value::Int(1)));
}

#[test]
fn aiff_sample_rate_is_exact() {
    let report = format_and_fixture!("aiff.lun", "tone.aiff", "Aiff");
    let Some(Value::Quad(rate)) = chunk(&report, *b"COMM").field("sample_rate") else {
        panic!("sample rate");
    };
    assert_eq!(quad_to_f64(*rate).to_bits(), 44_100_f64.to_bits());
}

#[test]
fn mp4_video() {
    let report = format_and_fixture!("mp4.lun", "clip.mp4", "Mp4");
    let Some(Value::List(boxes)) = report.structure.fields.get("boxes") else {
        panic!("boxes");
    };
    let moov = Value::Bytes(b"moov".to_vec().into());
    let tracks = boxes
        .iter()
        .find(|b| b.field("kind") == Some(&moov))
        .and_then(|b| b.field("body")?.field("items"));
    let Some(Value::List(items)) = tracks else {
        panic!("moov was not parsed");
    };
    let trak = Value::Bytes(b"trak".to_vec().into());
    let both = items.iter().filter(|b| b.field("kind") == Some(&trak));
    assert_eq!(both.count(), 2, "video and audio");
}

#[test]
fn zip64_with_non_ascii_names() {
    let report = format_and_fixture!("zip.lun", "mixed.zip", "Zip");
    let Some(Value::List(entries)) = report.structure.fields.get("directory") else {
        panic!("directory");
    };
    assert_eq!(entries[0].field("size"), Some(&Value::Int(100)));
    let name = Value::Str("año.txt".to_owned().into());
    assert_eq!(entries[1].field("name"), Some(&name));
}

#[test]
fn png_and_markdown() {
    let png = format_and_fixture!("png.lun", "image.png", "Png");
    assert_eq!(png.meta.get("width"), Some(&Value::Int(17)));
    let text = format_and_fixture!("text.lun", "notes.md", "Text");
    let Some(Value::Str(body)) = text.structure.fields.get("body") else {
        panic!("body");
    };
    assert!(body.contains("漢字, 🌙"));
}
