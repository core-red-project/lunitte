//! Any bytes are inspected as one of the bundled formats without a panic. The
//! first byte says which.

#![no_main]

use lunitte_binary::BinarySession;
use lunitte_core::{CapSet, HostAdapter, OpenMode};
use lunitte_formats::{FormatRegistry, inspect_format};
use lunitte_host_memory::MemoryHost;

macro_rules! bundled {
    ($($file:literal $name:literal),*) => {
        [$((include_str!(concat!("../../formats/", $file, ".lun")), $name)),*]
    };
}

const FORMATS: [(&str, &str); 7] = bundled!(
    "aiff" "Aiff", "elf" "Elf64", "mp4" "Mp4", "png" "Png", "text" "Text", "wav" "Wave", "zip" "Zip"
);

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Some((which, bytes)) = data.split_first() else {
        return;
    };
    let (source, name) = FORMATS[usize::from(*which) % FORMATS.len()];
    let mut registry = FormatRegistry::new();
    registry.register_source(source).expect("a bundled format");
    let format = registry.get(name).expect("a bundled format");
    let mut host = MemoryHost::new();
    host.insert_file("f", bytes.to_vec());
    let mut caps = CapSet::new();
    caps.grant_read("f");
    let id = host.open("f", OpenMode::ReadOnly, &caps).expect("open");
    let mut session = BinarySession::new(&host, id).expect("session");
    let _ = inspect_format(&mut host, &mut session, format, &registry);
});
