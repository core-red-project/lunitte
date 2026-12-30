//! Damaged files and sources must be refused, never crash. The same seed gives
//! the same cases; `LUNITTE_FUZZ=<n>` runs `n` of them.

use lunitte_binary::crc32;
use std::path::Path;
use std::process::Command;

const CASES: u64 = 400;

/// xorshift64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n.max(1) as u64).unwrap_or(0)
    }

    fn damage(&mut self, data: &mut Vec<u8>) {
        for _ in 0..1 << self.below(4) {
            let at = self.below(data.len() + 1);
            let end = |n: usize| (at + n).min(data.len());
            match self.below(5) {
                0 => {
                    if let Some(byte) = data.get_mut(at) {
                        *byte ^= 1 << self.below(8);
                    }
                }
                // Lengths and offsets as large, as small or as signed as can be.
                1 => {
                    let value = [[0xFF; 4], [0; 4], [0x7F, 0xFF, 0xFF, 0xFF], [0, 0, 0, 0x80]];
                    data.splice(at..end(4), value[self.below(4)]);
                }
                2 => data.truncate(at),
                3 => {
                    let copy = data[..self.below(32).min(data.len())].to_vec();
                    data.splice(at..at, copy);
                }
                _ => drop(data.splice(at..end(8), [0xFF; 8])),
            }
        }
    }
}

fn png() -> Vec<u8> {
    let chunk = |kind: &[u8], data: &[u8]| {
        let covered = [kind, data].concat();
        let len = u32::try_from(data.len()).unwrap_or(0).to_be_bytes();
        [&len[..], &covered, &crc32(&covered).to_be_bytes()].concat()
    };
    let header = [0, 0, 0, 2, 0, 0, 0, 2, 8, 0, 0, 0, 0];
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &header),
        chunk(b"IDAT", &[7; 12]),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

/// A ZIP of one stored entry.
fn zip() -> Vec<u8> {
    let data = b"hola";
    let mut common = [20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0].to_vec();
    common.extend(crc32(data).to_le_bytes());
    common.extend([4, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0]);
    let local = [&b"PK\x03\x04"[..], &common, b"a", data].concat();
    let directory = [&b"PK\x01\x02\x14\x03"[..], &common, &[0; 14], b"a"].concat();
    let mut end = b"PK\x05\x06\0\0\0\0\x01\0\x01\0".to_vec();
    for n in [directory.len(), local.len()] {
        end.extend(u32::try_from(n).unwrap_or(0).to_le_bytes());
    }
    end.extend([0, 0]);
    [local, directory, end].concat()
}

#[test]
fn damaged_input_is_refused_not_crashed_on() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |name: &str| std::fs::read(repo.join(name)).unwrap_or_else(|e| panic!("{e}"));
    let wav = b"RIFF\x1c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0";
    let elf = [&b"\x7fELF\x02\x01\x01"[..], &[0; 57], &[0; 64]].concat();
    let aiff = b"FORM\0\0\0\x1eAIFFCOMM\0\0\0\x12\0\x01\0\0\0\x08\0\x08\x40\x0b\xfa\0\0\0\0\0\0\0";
    let formats = [
        ("png", "Png", png()),
        ("zip", "Zip", zip()),
        ("wav", "Wave", wav.to_vec()),
        ("elf", "Elf64", elf),
        ("aiff", "Aiff", aiff.to_vec()),
        (
            "mp4",
            "Mp4",
            b"\0\0\0\x10ftypisom\0\0\x02\0\0\0\0\x08moov".to_vec(),
        ),
        ("text", "Text", b"hola\nmundo\n".to_vec()),
    ];
    let sources = [
        "examples/audit.lun",
        "examples/audit_pngs.lun",
        "examples/list_zip.lun",
        "examples/tour.lun",
        "formats/zip.lun",
    ];

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fuzz");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let input = dir.join("input");
    let cases = std::env::var("LUNITTE_FUZZ")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(CASES);
    // A seed that is refused undamaged would test little.
    for (file, name, seed) in &formats {
        std::fs::write(&input, seed).unwrap_or_else(|e| panic!("{e}"));
        let spec = repo.join(format!("formats/{file}.lun"));
        let done = Command::new(env!("CARGO_BIN_EXE_lunitte"))
            .arg("inspect")
            .arg(spec)
            .arg(name)
            .arg(&input)
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        let out = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success(), "seed of {name}: {out}");
    }
    for case in 0..cases {
        let mut random = Random(case.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut command = Command::new(env!("CARGO_BIN_EXE_lunitte"));
        let mut data = if random.below(3) < 2 {
            let (file, name, seed) = &formats[random.below(formats.len())];
            let spec = repo.join(format!("formats/{file}.lun"));
            command.arg("inspect").arg(spec).arg(name).arg(&input);
            seed.clone()
        } else {
            command.arg("check").arg(&input);
            read(sources[random.below(sources.len())])
        };
        random.damage(&mut data);
        std::fs::write(&input, &data).unwrap_or_else(|e| panic!("{e}"));
        let done = command.output().unwrap_or_else(|e| panic!("{e}"));
        let said = String::from_utf8_lossy(&done.stderr);
        assert!(
            matches!(done.status.code(), Some(0..=2)) && !said.contains("panicked"),
            "case {case}, kept in {}: {} {said}",
            input.display(),
            done.status,
        );
    }
}
