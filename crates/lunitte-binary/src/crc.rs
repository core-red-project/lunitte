//! Checksum calculation and verification primitives.

use lunitte_core::IntegrityError;

/// Slice-by-8 lookup tables for the IEEE 802.3 polynomial.
const TABLES: [[u32; 256]; 8] = {
    let mut t = [[0_u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        #[allow(clippy::cast_possible_truncation)]
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            bit += 1;
        }
        t[0][i] = crc;
        i += 1;
    }
    let mut slice = 1;
    while slice < 8 {
        let mut i = 0;
        while i < 256 {
            let prev = t[slice - 1][i];
            t[slice][i] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            i += 1;
        }
        slice += 1;
    }
    t
};

/// Incremental CRC-32 (used by PNG and ZIP).
#[derive(Debug, Clone, Copy)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Self(u32::MAX)
    }
}

impl Crc32 {
    /// Feeds more bytes into the checksum.
    pub fn update(&mut self, data: &[u8]) {
        let table = |t: usize, v: u32| TABLES[t][(v & 0xFF) as usize];
        let mut crc = self.0;
        let mut words = data.chunks_exact(8);
        for w in &mut words {
            let a = crc ^ u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            let b = u32::from_le_bytes([w[4], w[5], w[6], w[7]]);
            crc = table(7, a)
                ^ table(6, a >> 8)
                ^ table(5, a >> 16)
                ^ table(4, a >> 24)
                ^ table(3, b)
                ^ table(2, b >> 8)
                ^ table(1, b >> 16)
                ^ table(0, b >> 24);
        }
        for &byte in words.remainder() {
            crc = (crc >> 8) ^ table(0, crc ^ u32::from(byte));
        }
        self.0 = crc;
    }

    /// Returns the checksum of everything fed so far.
    #[must_use]
    pub const fn finish(self) -> u32 {
        !self.0
    }

    /// Fails if the checksum differs from `expected`.
    pub fn verify(self, expected: u32) -> Result<(), IntegrityError> {
        let actual = self.finish();
        if actual == expected {
            Ok(())
        } else {
            Err(IntegrityError {
                algorithm: "CRC32",
                expected: u64::from(expected),
                actual: u64::from(actual),
            })
        }
    }
}

/// Computes standard IEEE 802.3 CRC-32.
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = Crc32::default();
    crc.update(data);
    crc.finish()
}

/// Verifies that `crc32(data)` matches `expected`.
pub fn verify_crc32(data: &[u8], expected: u32) -> Result<(), IntegrityError> {
    let mut crc = Crc32::default();
    crc.update(data);
    crc.verify(expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_standard_vector() {
        // Standard IEEE 802.3 test vector: CRC32("123456789") == 0xCBF43926
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(verify_crc32(b"123456789", 0xCBF4_3926), Ok(()));
        assert!(verify_crc32(b"123456789", 0xDEAD_BEEF).is_err());
    }

    #[test]
    fn split_updates_match_one_shot() {
        let data: Vec<u8> = (0..=255).cycle().take(1000).collect();
        let mut crc = Crc32::default();
        for part in data.chunks(13) {
            crc.update(part);
        }
        assert_eq!(crc.finish(), crc32(&data));
    }
}
