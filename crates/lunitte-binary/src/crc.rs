//! Checksum calculation and verification primitives.

use lunitte_core::IntegrityError;

/// Incremental CRC-32 (used by PNG and ZIP), hardware accelerated.
#[derive(Debug, Clone, Default)]
pub struct Crc32(crc32fast::Hasher);

impl Crc32 {
    /// Feeds more bytes into the checksum.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Returns the checksum of everything fed so far.
    #[must_use]
    pub fn finish(self) -> u32 {
        self.0.finalize()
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
