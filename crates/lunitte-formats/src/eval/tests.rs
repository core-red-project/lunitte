//! Tests of the evaluator.

use super::*;
use lunitte_binary::crc32;
use lunitte_core::{CapSet, HostAdapter, IoError, OpenMode};
use lunitte_host_memory::MemoryHost;

fn build_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let len = u32::try_from(data.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut covered = Vec::with_capacity(4 + data.len());
    covered.extend_from_slice(&kind);
    covered.extend_from_slice(data);
    out.extend_from_slice(&crc32(&covered).to_be_bytes());
    out
}

fn build_valid_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png.extend_from_slice(&build_chunk(*b"IHDR", &ihdr));
    png.extend_from_slice(&build_chunk(*b"IEND", &[]));
    png
}

#[test]
fn inspects_valid_png_and_extracts_meta() {
    let mut registry = FormatRegistry::new();
    let src = include_str!("../../../../examples/tour.lun");
    let Ok(count) = registry.register_source(src) else {
        panic!("tour.lun should register cleanly");
    };
    assert_eq!(count, 1);
    let Some(png_fmt) = registry.get("Png") else {
        panic!("Png format should be registered");
    };

    let mut host = MemoryHost::new();
    host.insert_file("valid.png", build_valid_png(1920, 1080));
    let mut caps = CapSet::new();
    caps.grant_read("valid.png");
    let Ok(id) = host.open("valid.png", OpenMode::ReadOnly, &caps) else {
        panic!("open should succeed");
    };

    let Ok(mut session) = BinarySession::new(&host, id) else {
        panic!("session should open");
    };
    let Ok(report) = inspect_format(&mut host, &mut session, png_fmt, &registry) else {
        panic!("inspect should succeed");
    };

    assert!(report.identity.matched);
    assert!(report.structure.ok);
    assert_eq!(report.meta.get("width"), Some(&Value::Int(1920)));
    assert_eq!(report.meta.get("height"), Some(&Value::Int(1080)));
    assert_eq!(report.meta.get("bit_depth"), Some(&Value::Int(8)));
}

#[test]
fn separates_valid_signature_from_corrupt_crc() {
    let mut registry = FormatRegistry::new();
    let Ok(_) = registry.register_source(include_str!("../../../../examples/tour.lun")) else {
        panic!("tour.lun should register");
    };
    let Some(png_fmt) = registry.get("Png") else {
        panic!("Png format missing");
    };

    let mut corrupt = build_valid_png(64, 64);
    // Corrupt the last byte of IHDR CRC (offset 8 + 4 + 4 + 13 + 3 = 32)
    corrupt[32] ^= 0xFF;

    let mut host = MemoryHost::new();
    host.insert_file("corrupt.png", corrupt);
    let mut caps = CapSet::new();
    caps.grant_read("corrupt.png");
    let Ok(id) = host.open("corrupt.png", OpenMode::ReadOnly, &caps) else {
        panic!("open should succeed");
    };
    let Ok(mut session) = BinarySession::new(&host, id) else {
        panic!("session should open");
    };
    let Ok(report) = inspect_format(&mut host, &mut session, png_fmt, &registry) else {
        panic!("inspect should return structured report");
    };

    assert!(report.identity.matched);
    assert!(!report.structure.ok);
    assert!(matches!(
        report.structure.error,
        Some(LunitteError::Integrity(_))
    ));
}

#[test]
fn detects_concurrent_modification_during_inspect() {
    let mut host = MemoryHost::new();
    host.insert_file("mutating.png", build_valid_png(10, 10));
    let mut caps = CapSet::new();
    caps.grant_read("mutating.png");
    caps.grant_write("mutating.png");
    let Ok(id) = host.open("mutating.png", OpenMode::ReadWrite, &caps) else {
        panic!("open should succeed");
    };
    let Ok(mut session) = BinarySession::new(&host, id) else {
        panic!("session should open");
    };

    // First read succeeds
    assert!(session.read_view(&mut host, Offset(0), Length(8)).is_ok());

    // External write bumps generation.
    assert_eq!(
        host.write_all_at(id, Offset(8), b"\x00\x00\x00\x00"),
        Ok(())
    );
    // A page already read is still what the file held, and asking the file
    // again, as `inspect` does when it ends, aborts.
    let Ok(cached) = session.read_view(&mut host, Offset(8), Length(4)) else {
        panic!("a cached read should succeed");
    };
    assert_eq!(cached.as_bytes(), [0, 0, 0, 13]);
    assert_eq!(
        session.ensure_unchanged(&host),
        Err(IoError::ConcurrentModification)
    );
    let past = session.read_into(&mut host, Offset(8), &mut [0; 4]);
    assert_eq!(past, Err(LunitteError::Io(IoError::ConcurrentModification)));
}
